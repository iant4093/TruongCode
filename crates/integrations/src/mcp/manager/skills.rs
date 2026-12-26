//! Match skills to the configured server, live connection and catalog
//! that supplied them. No on-disk file or unverified model input here.
use super::{
    call_with_timeout, CatalogTarget, McpClient, McpError, McpManager, RefreshTarget,
    ServerCapabilities, ServerEntry,
};
use crate::mcp::{
    limits::{MAX_CURSOR_CHARS, MAX_LIST_PAGES, MAX_WIRE_BYTES},
    skills::McpSkill,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
    time::Duration,
};
use uuid::Uuid;

const MAX_SKILLS: usize = 256;
const CACHE_BYTES: usize = 2 * 1024 * 1024;
const CACHE_ENTRIES: usize = 32;
const MAX_RESERVED_PATHS: usize = 4096;

/// Skill files must never become ordinary resources when the skill cache
/// evicts bytes or a server temporarily omits a manifest. Retain only bounded
/// fingerprints of additional supporting URIs for the connection's lifetime.
#[derive(Default)]
struct Reservations {
    paths: BTreeSet<[u8; 32]>,
    overflow: bool,
}

fn reserved_uri_scheme(uri: &str) -> bool {
    uri.split_once(':')
        .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("skill"))
}

fn resource_path(uri: &str) -> &str {
    uri.split(['?', '#'])
        .next()
        .unwrap_or_default()
        .trim_end_matches('/')
}

fn reserved_uri(uri: &str) -> bool {
    reserved_uri_scheme(uri)
        || resource_path(uri)
            .rsplit('/')
            .next()
            .is_some_and(|name| name.eq_ignore_ascii_case("SKILL.md"))
}

impl Reservations {
    fn extend(&mut self, paths: impl IntoIterator<Item = [u8; 32]>) {
        if self.overflow {
            return;
        }
        for path in paths {
            self.paths.insert(path);
            if self.paths.len() > MAX_RESERVED_PATHS {
                // Forgetting an old path could release previously protected
                // instructions. Refuse generic reads until a fresh connection.
                self.overflow = true;
                self.paths.clear();
                break;
            }
        }
    }

    fn reserve(&mut self, skill: &McpSkill) {
        if reserved_uri_scheme(skill.uri()) {
            return;
        }
        self.extend(
            skill
                .files()
                .filter_map(|path| skill.file_uri(Some(path)))
                .map(|uri| Sha256::digest(uri.as_bytes()).into()),
        );
    }

    fn contains(&self, uri: &str) -> bool {
        self.overflow
            || reserved_uri(uri)
            || (!self.paths.is_empty()
                && self
                    .paths
                    .contains(&<[u8; 32]>::from(Sha256::digest(resource_path(uri)))))
    }
}

/// An opaque handle to a negotiated source of skills. Never recreate a
/// handle from the server's own display name or an advertised URI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpSkillSource {
    server: String,
    connection: Uuid,
    generation: u64,
    catalog: Uuid,
}

impl McpSkillSource {
    /// Server key from trusted local configuration.
    pub fn server(&self) -> &str {
        &self.server
    }

    fn matches(&self, entry: &ServerEntry) -> bool {
        entry.connection == self.connection
            && entry.info.name == self.server
            && entry
                .skills
                .as_ref()
                .is_some_and(|c| c.revision == self.catalog)
            && entry.client.supports_skills(self.generation)
    }
}

/// Verified metadata provenance. File contents require a separate,
/// explicitly authorized call to [McpManager::read_skill_file].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpSkillBinding {
    source: McpSkillSource,
    entry: Arc<McpSkill>,
}

impl McpSkillBinding {
    /// Origin to display and to retain across user review.
    pub fn source(&self) -> &McpSkillSource {
        &self.source
    }
    /// Held entry for all file reads, including supporting files.
    pub fn entry(&self) -> &McpSkill {
        &self.entry
    }
}

struct Cached {
    version: String,
    uri: String,
    bytes: Arc<[u8]>,
}

pub(super) struct Inventory {
    revision: Uuid,
    listed: Vec<Arc<McpSkill>>,
    cached: VecDeque<Cached>,
    reservations: Reservations,
}

impl Inventory {
    fn new(listed: Vec<Arc<McpSkill>>) -> Self {
        let mut reservations = Reservations::default();
        for skill in &listed {
            reservations.reserve(skill);
        }
        Self {
            revision: Uuid::new_v4(),
            listed,
            cached: VecDeque::new(),
            reservations,
        }
    }

    fn remember(&mut self, version: &str, uri: &str, bytes: &Arc<[u8]>) {
        if bytes.len() > CACHE_BYTES {
            return;
        }
        self.cached
            .retain(|item| item.version != version || item.uri != uri);
        let mut size = self
            .cached
            .iter()
            .map(|item| item.bytes.len())
            .sum::<usize>()
            + bytes.len();
        while size > CACHE_BYTES || self.cached.len() >= CACHE_ENTRIES {
            let Some(old) = self.cached.pop_front() else {
                break;
            };
            size = size.saturating_sub(old.bytes.len());
        }
        self.cached.push_back(Cached {
            version: version.to_owned(),
            uri: uri.to_owned(),
            bytes: Arc::clone(bytes),
        });
    }
}

fn expired() -> McpError {
    McpError::Protocol(
        "The MCP skill or its source changed. Review the current skill again.".into(),
    )
}

fn invalid() -> McpError {
    McpError::Protocol("The MCP skill catalog is incomplete, ambiguous or too large.".into())
}

// Never surface a remote error string, URI or document in a diagnostic.
fn unavailable() -> McpError {
    McpError::Protocol("The MCP skill could not be confirmed on its original connection.".into())
}

fn capable(client: &McpClient, generation: u64) -> Result<(), McpError> {
    client
        .supports_skills(generation)
        .then_some(())
        .ok_or_else(expired)
}

fn complete(result: &Value, fields: &[&str]) -> Result<(), McpError> {
    if !crate::mcp::skills::visible(result, fields)
        || result
            .get("resultType")
            .is_some_and(|kind| kind != "complete")
        || result.get("ttlMs").is_some_and(|value| !value.is_u64())
        || result
            .get("cacheScope")
            .is_some_and(|scope| !matches!(scope.as_str(), Some("public" | "private")))
    {
        return Err(invalid());
    }
    Ok(())
}

async fn listing(
    client: &McpClient,
    server: &str,
    generation: u64,
) -> Result<Vec<Arc<McpSkill>>, McpError> {
    let mut collected = BTreeMap::new();
    let mut seen = BTreeSet::new();
    let mut identities = BTreeSet::new();
    let mut remaining = MAX_WIRE_BYTES;
    let mut entries = MAX_SKILLS;
    let mut params = json!({});
    for _ in 0..MAX_LIST_PAGES {
        capable(client, generation)?;
        let page = client
            .request("skills/list", params, None)
            .await
            .map_err(|_| unavailable())?;
        capable(client, generation)?;
        complete(
            &page,
            &["skills", "resultType", "ttlMs", "cacheScope", "nextCursor"],
        )?;
        let items = page
            .get("skills")
            .and_then(Value::as_array)
            .ok_or_else(invalid)?;
        entries = entries.checked_sub(items.len()).ok_or_else(invalid)?;
        for item in items {
            remaining = remaining
                .checked_sub(serde_json::to_vec(item).map_err(|_| invalid())?.len())
                .ok_or_else(invalid)?;
            // Reject a repeated URI even if one copy has malformed
            // metadata or is not visible to the model.
            if let Some(uri) = item.get("uri").and_then(Value::as_str) {
                if !identities.insert(uri.to_owned()) {
                    return Err(invalid());
                }
            }
            let Ok(skill) = McpSkill::parse(server, item) else {
                continue;
            };
            collected.insert(skill.uri().to_owned(), Arc::new(skill));
        }
        let Some(cursor) = page.get("nextCursor") else {
            return Ok(collected.into_values().collect());
        };
        let cursor = cursor
            .as_str()
            .filter(|s| {
                !s.is_empty()
                    && s.chars().count() <= MAX_CURSOR_CHARS
                    && !s.chars().any(char::is_control)
            })
            .ok_or_else(invalid)?;
        if !seen.insert(cursor.to_owned()) {
            return Err(invalid());
        }
        params = json!({"cursor":cursor});
    }
    Err(invalid())
}

pub(super) async fn discover(
    client: &McpClient,
    server: &str,
    capabilities: ServerCapabilities,
    budget: Duration,
) -> Option<Inventory> {
    let generation = client.session_generation();
    if !capabilities.skills || !capabilities.resources || !client.supports_skills(generation) {
        return None;
    }
    // A missing or partial listing is not evidence that a known URI is
    // unsupported. Retain a source for an explicit skills/get request.
    let listed = match call_with_timeout(
        budget,
        server,
        "skills/list",
        listing(client, server, generation),
    )
    .await
    {
        Ok(items) => items,
        Err(_) => {
            tracing::debug!(target:"opencode_integrations::mcp", "MCP skill list unavailable");
            Vec::new()
        }
    };
    client
        .supports_skills(generation)
        .then(|| Inventory::new(listed))
}

fn source(entries: &[ServerEntry], entry: &ServerEntry) -> Option<McpSkillSource> {
    let inventory = entry.skills.as_ref()?;
    let generation = entry.client.session_generation();
    if !entry.client.supports_skills(generation) || !unique(entries, &entry.info.name) {
        return None;
    }
    Some(McpSkillSource {
        server: entry.info.name.clone(),
        connection: entry.connection,
        generation,
        catalog: inventory.revision,
    })
}

fn unique(entries: &[ServerEntry], name: &str) -> bool {
    entries
        .iter()
        .filter(|entry| entry.info.name == name)
        .take(2)
        .count()
        == 1
}

impl McpManager {
    /// Validate the destination both before and after waiting for consent,
    /// and again for every resource returned by a skill-capable server.
    pub(in crate::mcp) fn resource_review(
        &self,
        target: &CatalogTarget,
        uri: &str,
        automatic: bool,
        reviewed: bool,
        result: Option<&Value>,
    ) -> Result<Option<(u64, Option<Uuid>)>, McpError> {
        let state = self.lock_state();
        let entries = &state.entries;
        let registered = entries
            .iter()
            .any(|e| e.info.name == target.server && e.client.skills_enabled());
        if !reviewed && !registered {
            return Ok(None);
        }
        if !unique(entries, &target.server) {
            return Err(expired());
        }
        let entry = entries
            .iter()
            .find(|e| {
                e.info.name == target.server
                    && e.capabilities.resources
                    && Arc::ptr_eq(&e.client, &target.client)
            })
            .ok_or_else(expired)?;
        if automatic
            && entries
                .iter()
                .filter(|e| e.capabilities.resources)
                .take(2)
                .count()
                > 1
        {
            let mut owners = entries
                .iter()
                .filter(|e| e.capabilities.resources && e.resources.iter().any(|r| r.uri == uri));
            if owners
                .next()
                .is_none_or(|e| !Arc::ptr_eq(&e.client, &target.client))
                || owners.next().is_some()
            {
                return Err(expired());
            }
        }
        let inventory = entry.skills.as_ref();
        let generation = entry.client.session_generation();
        if entry.capabilities.skills
            && (inventory.is_none() || !entry.client.supports_skills(generation))
        {
            return Err(expired());
        }
        let blocked = |uri: &str| {
            registered
                && inventory.map_or_else(|| reserved_uri(uri), |inv| inv.reservations.contains(uri))
        };
        if blocked(uri)
            || registered
                && result
                    .and_then(|r| r["contents"].as_array())
                    .is_some_and(|items| {
                        items
                            .iter()
                            .filter_map(|part| part["uri"].as_str())
                            .any(|item| blocked(item.trim()))
                    })
        {
            return Err(McpError::Protocol(
                "Use explicit MCP skill activation to read skill files.".into(),
            ));
        }
        Ok(Some((generation, inventory.map(|inv| inv.revision))))
    }

    pub(in crate::mcp) async fn read_reviewed_resource(
        &self,
        target: &CatalogTarget,
        uri: &str,
        generation: u64,
    ) -> Result<Value, McpError> {
        call_with_timeout(
            self.execution_timeout(&target.client),
            &target.server,
            "resources/read",
            target.client.read_resource_once(uri, generation),
        )
        .await
    }

    /// Locally authorized, connected and unambiguous skill servers, including
    /// those exposing only unlisted skills. Never issues requests.
    pub fn skill_sources(&self) -> Vec<McpSkillSource> {
        let state = self.lock_state();
        state
            .entries
            .iter()
            .filter_map(|entry| source(&state.entries, entry))
            .collect()
    }

    /// Immutable metadata from the current listing. No skill body is read.
    pub fn listed_skills(&self) -> Vec<McpSkillBinding> {
        let state = self.lock_state();
        let mut result = Vec::new();
        for entry in &state.entries {
            let Some(origin) = source(&state.entries, entry) else {
                continue;
            };
            if let Some(inventory) = &entry.skills {
                result.extend(inventory.listed.iter().map(|skill| McpSkillBinding {
                    source: origin.clone(),
                    entry: Arc::clone(skill),
                }));
            }
        }
        result
    }

    fn skill_client(&self, origin: &McpSkillSource) -> Result<Arc<McpClient>, McpError> {
        let state = self.lock_state();
        if !unique(&state.entries, &origin.server) {
            return Err(expired());
        }
        state
            .entries
            .iter()
            .find(|e| origin.matches(e))
            .map(|e| Arc::clone(&e.client))
            .ok_or_else(expired)
    }

    /// Revalidate an issued handle after displaying a review or awaiting a
    /// permission. An identically named replacement never inherits it.
    pub fn current_skill_source(&self, origin: &McpSkillSource) -> bool {
        self.skill_client(origin).is_ok()
    }

    /// Ask only the specified server to confirm a skill URI. No resource
    /// is retrieved. The caller must authorize sending an unlisted URI.
    pub async fn resolve_skill(
        &self,
        origin: &McpSkillSource,
        uri: &str,
    ) -> Result<McpSkillBinding, McpError> {
        if !McpSkill::valid_uri(uri) {
            return Err(invalid());
        }
        let client = self.skill_client(origin)?;
        let raw = call_with_timeout(
            self.catalog_timeout(&client),
            origin.server(),
            "skills/get",
            client.request("skills/get", json!({"uri":uri}), None),
        )
        .await
        .map_err(|_| unavailable())?;
        self.skill_client(origin)?;
        complete(&raw, &["skill", "resultType", "ttlMs", "cacheScope"])?;
        let entry = McpSkill::parse(origin.server(), &raw["skill"])?;
        if entry.uri() != uri {
            return Err(expired());
        }
        {
            let mut state = self.lock_state();
            if !unique(&state.entries, origin.server()) {
                return Err(expired());
            }
            let inventory = state
                .entries
                .iter_mut()
                .find(|e| origin.matches(e))
                .and_then(|e| e.skills.as_mut())
                .ok_or_else(expired)?;
            inventory.reservations.reserve(&entry);
        }
        Ok(McpSkillBinding {
            source: origin.clone(),
            entry: Arc::new(entry),
        })
    }

    /// Read one file after an external permission check scoped to this
    /// server, URI and complete version. Never expands a path or switches
    /// origins. Even cache hits must match the current server manifest.
    pub async fn read_skill_file(
        &self,
        binding: &McpSkillBinding,
        file: Option<&str>,
    ) -> Result<Arc<[u8]>, McpError> {
        let entry = binding.entry();
        let uri = entry.file_uri(file).ok_or_else(invalid)?;
        let origin = binding.source();
        let current = self.resolve_skill(origin, entry.uri()).await?;
        if current != *binding {
            return Err(expired());
        }
        let client = self.skill_client(origin)?;
        if let Some(bytes) = self.cached_skill_file(binding, uri)? {
            return Ok(bytes);
        }
        let raw = call_with_timeout(
            self.execution_timeout(&client),
            origin.server(),
            "resources/read",
            client.read_resource(uri),
        )
        .await
        .map_err(|_| unavailable())?;
        self.skill_client(origin)?;
        let bytes: Arc<[u8]> = entry.verify(file, &raw)?.into();
        let mut state = self.lock_state();
        if !unique(&state.entries, &origin.server) {
            return Err(expired());
        }
        let inventory = state
            .entries
            .iter_mut()
            .find(|e| origin.matches(e))
            .and_then(|entry| entry.skills.as_mut())
            .ok_or_else(expired)?;
        inventory.remember(entry.version(), uri, &bytes);
        Ok(bytes)
    }

    fn cached_skill_file(
        &self,
        binding: &McpSkillBinding,
        uri: &str,
    ) -> Result<Option<Arc<[u8]>>, McpError> {
        let state = self.lock_state();
        let origin = binding.source();
        if !unique(&state.entries, &origin.server) {
            return Err(expired());
        }
        let inventory = state
            .entries
            .iter()
            .find(|e| origin.matches(e))
            .and_then(|e| e.skills.as_ref())
            .ok_or_else(expired)?;
        Ok(inventory
            .cached
            .iter()
            .find(|c| c.version == binding.entry().version() && c.uri == uri)
            .map(|c| Arc::clone(&c.bytes)))
    }

    pub(super) async fn refresh_skills(&self, server: &str, target: &RefreshTarget) -> bool {
        if !target.capabilities.skills {
            return false;
        }
        let previous = {
            let mut state = self.lock_state();
            let Some(entry) = state
                .entries
                .iter_mut()
                .find(|e| Arc::ptr_eq(&e.client, &target.client))
            else {
                return false;
            };
            // Retire old handles now, not after a slow listing completes.
            entry.skills.take().map(|inventory| inventory.reservations)
        };
        let mut updated = discover(
            &target.client,
            server,
            target.capabilities,
            self.catalog_timeout(&target.client),
        )
        .await;
        let mut state = self.lock_state();
        let Some(entry) = state
            .entries
            .iter_mut()
            .find(|e| Arc::ptr_eq(&e.client, &target.client))
        else {
            return false;
        };
        if let (Some(inventory), Some(previous)) = (&mut updated, previous) {
            inventory.reservations.overflow |= previous.overflow;
            inventory.reservations.extend(previous.paths);
        }
        entry.skills = updated;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reservation_overflow_stays_closed_until_a_fresh_connection() {
        let mut paths = Reservations::default();
        paths.extend((0..MAX_RESERVED_PATHS).map(|n| Sha256::digest(n.to_le_bytes()).into()));
        assert_eq!(paths.paths.len(), MAX_RESERVED_PATHS);
        assert!(!paths.contains("file:///ordinary"));
        paths.extend([Sha256::digest("last").into()]);
        assert!(paths.paths.is_empty());
        assert!(paths.contains("file:///ordinary"));
        paths.extend([Sha256::digest("next").into()]);
        assert!(paths.paths.is_empty());
        assert!(paths.contains("file:///ordinary"));
        assert!(!Reservations::default().contains("file:///ordinary"));
    }
}
