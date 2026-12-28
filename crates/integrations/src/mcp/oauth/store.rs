//! MCP account storage. Keep the lease inside the synchronous store operation
//! so discovery, refresh, user consent and revocation never block other writers.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use super::{
    canonical_resource, canonical_resource_from_str, changed_sign_in, normalize_server_url,
    OAuthError, OAuthErrorKind, StoredServerAuth, MCP_OAUTH_FILE_NAME,
};
use crate::config::{store_guard::StoreGuard, ConfigError, ConfigPaths};

#[derive(Default, Serialize, Deserialize)]
struct StoreFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    servers: BTreeMap<String, StoredServerAuth>,
    // Never part of StoredServerAuth, protocol requests, or account listings.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    labels: BTreeMap<String, LocalLabel>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LocalLabel {
    name: String,
    binding: String,
}

// Match the refresh path's resource normalization. Store a local comparison
// value so the optional annotation does not duplicate a URL with a query.
fn binding(server: &str, auth: &StoredServerAuth) -> Option<String> {
    let endpoint = normalize_server_url(&auth.server_url).ok()?;
    if !endpoint.username().is_empty()
        || endpoint.password().is_some()
        || auth.tokens.access_token.trim().is_empty()
    {
        return None;
    }
    let resource = auth
        .resource
        .as_deref()
        .map(canonical_resource_from_str)
        .transpose()
        .ok()?
        .unwrap_or_else(|| canonical_resource(&endpoint));
    if let Some(discovered) = auth.discovery.as_ref().and_then(|d| d.resource.as_deref()) {
        if canonical_resource_from_str(discovered).ok()? != resource {
            return None;
        }
    }
    let mut hash = Sha256::new();
    for part in [server, endpoint.as_str(), &resource] {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part.as_bytes());
    }
    Some(format!("{:x}", hash.finalize()))
}

fn invalid_label() -> OAuthError {
    OAuthError::new(
        OAuthErrorKind::Config,
        "Choose a short, plain local label without credential material.",
    )
}

/// `0600` JSON token store for MCP OAuth credentials.
///
/// Cooperating writers share a bounded directory lease, even across processes.
/// Reads need no lease and do not create files. A malformed file returns a
/// [`OAuthErrorKind::Storage`] error and is never silently overwritten. Writes
/// use a private, synced staging file and atomic rename. Removing the last
/// server deletes the file.
#[derive(Debug, Clone)]
pub struct OAuthTokenStore {
    path: PathBuf,
}

impl OAuthTokenStore {
    /// Bind a store to an explicit path (tests/embedders).
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Default token file: `<data_dir>/mcp-oauth.json` from the environment
    /// (`$XDG_DATA_HOME/opencode-rs` on Unix, `%LOCALAPPDATA%\opencode-rs` on
    /// Windows — the same directory as `auth.toml`).
    pub fn default_store() -> Option<Self> {
        default_store_path().map(Self::new)
    }

    /// Bind to the same absolute data root that supplied this runtime's
    /// other accounts, even when its paths were injected by an embedder.
    pub fn for_paths(paths: &ConfigPaths) -> Result<Self, ConfigError> {
        paths.validate_global_roots()?;
        Ok(Self::new(paths.data_dir.join(MCP_OAUTH_FILE_NAME)))
    }

    /// Path of the token file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Read one server entry (`None` when the file or entry is absent).
    pub fn read_server(&self, server: &str) -> Result<Option<StoredServerAuth>, OAuthError> {
        Ok(self.load()?.servers.remove(server))
    }

    /// Read only the requested registrations from one consistent file image.
    pub fn read_servers<'a>(
        &self,
        names: impl IntoIterator<Item = &'a str>,
    ) -> Result<BTreeMap<String, StoredServerAuth>, OAuthError> {
        let mut servers = self.load()?.servers;
        Ok(names
            .into_iter()
            .filter_map(|name| servers.remove_entry(name))
            .collect())
    }

    /// Read one consistent image, including former registrations, for local
    /// account review. This contains credentials. Never serialize or display
    /// the returned map. Use read_servers for a known set of registrations.
    pub fn read_all_servers(&self) -> Result<BTreeMap<String, StoredServerAuth>, OAuthError> {
        Ok(self.load()?.servers)
    }

    /// A bounded, read-only credential snapshot for local label checks.
    /// No server, OAuth or keychain interaction. Never serialize the result.
    pub fn inspect_servers(&self) -> Option<BTreeMap<String, StoredServerAuth>> {
        let text = crate::config::inspection_text(&self.path, 1024 * 1024).ok()?;
        Some(StoreFile::parse(text).ok()?.servers)
    }

    /// Names of every server with a stored entry.
    pub fn servers(&self) -> Result<Vec<String>, OAuthError> {
        Ok(self.read_all_servers()?.into_keys().collect())
    }

    /// Read only the local nickname of a reviewed, current sign-in. The caller
    /// must additionally verify the trusted server config and provider keys.
    pub fn server_label(
        &self,
        server: &str,
        reviewed: &StoredServerAuth,
    ) -> Result<Option<String>, OAuthError> {
        Ok(self
            .load()?
            .checked_label(server, reviewed)?
            .map(str::to_owned))
    }

    /// Update or clear a nickname without changing the credential revision.
    /// Check both snapshots after obtaining the same lease as token writers.
    pub fn write_server_label_if_current(
        &self,
        server: &str,
        reviewed: &StoredServerAuth,
        previous: Option<&str>,
        name: Option<&str>,
    ) -> Result<(), OAuthError> {
        if !StoreGuard::has_parent(&self.path).map_err(storage)? {
            return Err(changed_sign_in());
        }
        let (guard, mut file) = self.begin()?;
        if file.checked_label(server, reviewed)? != previous {
            return Err(changed_sign_in());
        }
        if let Some(name) = name {
            file.validate_label(name)?;
            file.labels.insert(
                server.into(),
                LocalLabel {
                    name: name.into(),
                    binding: binding(server, reviewed).ok_or_else(changed_sign_in)?,
                },
            );
        } else {
            file.labels.remove(server);
        }
        file.save(&guard)
    }

    /// Insert/replace one server entry and persist atomically (`0600`).
    pub fn write_server(&self, server: &str, auth: &StoredServerAuth) -> Result<(), OAuthError> {
        let (guard, mut file) = self.begin()?;
        file.replace(server, auth);
        file.save(&guard)
    }

    /// Save only if the selected entry still matches the one reviewed before
    /// starting sign-in. `None` requires that the entry is still absent.
    /// The comparison and replacement share a single writer lease.
    pub fn write_server_if_current(
        &self,
        server: &str,
        previous: Option<&StoredServerAuth>,
        auth: &StoredServerAuth,
    ) -> Result<(), OAuthError> {
        if previous.is_some() && !StoreGuard::has_parent(&self.path).map_err(storage)? {
            return Err(changed_sign_in());
        }
        let (guard, mut file) = self.begin()?;
        if previous != file.servers.get(server) {
            return Err(changed_sign_in());
        }
        file.replace(server, auth);
        file.save(&guard)
    }

    /// Remove one server entry (sign-out). Returns true when something was
    /// removed. The file is deleted once no entries remain.
    pub fn remove_server(&self, server: &str) -> Result<bool, OAuthError> {
        self.remove_matching(server, None)
    }

    /// After a prompt or a best-effort revocation, remove only the entry
    /// reviewed before that operation, under the shared writer lease.
    pub fn remove_server_if_current(
        &self,
        server: &str,
        reviewed: &StoredServerAuth,
    ) -> Result<(), OAuthError> {
        self.remove_matching(server, Some(reviewed)).map(|_| ())
    }

    pub(super) fn remove_matching(
        &self,
        server: &str,
        previous: Option<&StoredServerAuth>,
    ) -> Result<bool, OAuthError> {
        if !StoreGuard::has_parent(&self.path).map_err(storage)? {
            return if previous.is_some() {
                Err(changed_sign_in())
            } else {
                Ok(false)
            };
        }
        let (guard, mut file) = self.begin()?;
        if previous.is_some() && previous != file.servers.get(server) {
            return Err(changed_sign_in());
        }
        if file.servers.remove(server).is_none() {
            return Ok(false);
        }
        file.labels.remove(server);
        if file.servers.is_empty() {
            guard.remove().map_err(storage)?;
        } else {
            file.save(&guard)?;
        }
        Ok(true)
    }

    fn load(&self) -> Result<StoreFile, OAuthError> {
        StoreFile::parse(StoreGuard::snapshot(&self.path).map_err(storage)?)
    }

    fn begin(&self) -> Result<(StoreGuard<'_>, StoreFile), OAuthError> {
        let (guard, text) = StoreGuard::begin(&self.path).map_err(storage)?;
        Ok((guard, StoreFile::parse(text)?))
    }
}

fn storage(error: ConfigError) -> OAuthError {
    OAuthError::new(
        OAuthErrorKind::Storage,
        format!("Could not access the OAuth token file: {error}"),
    )
}

impl StoreFile {
    fn replace(&mut self, server: &str, auth: &StoredServerAuth) {
        let old = self.servers.insert(server.to_owned(), auth.clone());
        if let Some(label) = self.labels.get(server) {
            let expected = Some(&label.binding);
            if old
                .as_ref()
                .and_then(|entry| binding(server, entry))
                .as_ref()
                != expected
                || binding(server, auth).as_ref() != expected
                || self.validate_label(&label.name).is_err()
            {
                self.labels.remove(server);
            }
        }
    }

    fn checked_label(
        &self,
        server: &str,
        reviewed: &StoredServerAuth,
    ) -> Result<Option<&str>, OAuthError> {
        if self.servers.get(server) != Some(reviewed)
            || !reviewed.authorized_for(&reviewed.server_url)
        {
            return Err(changed_sign_in());
        }
        let scope = binding(server, reviewed).ok_or_else(changed_sign_in)?;
        let Some(label) = self.labels.get(server) else {
            return Ok(None);
        };
        if label.binding != scope {
            return Err(changed_sign_in());
        }
        self.validate_label(&label.name)?;
        Ok(Some(&label.name))
    }

    fn validate_label(&self, name: &str) -> Result<(), OAuthError> {
        if name.len() > 64
            || name.trim() != name
            || name.starts_with('-')
            || name.contains(['\u{115f}', '\u{1160}', '\u{3164}', '\u{ffa0}'])
            || !name.chars().any(char::is_alphanumeric)
            || !name
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '.' | '-' | '_'))
            || self.servers.values().any(|entry| {
                [
                    Some(entry.tokens.access_token.as_str()),
                    entry.tokens.refresh_token.as_deref(),
                    entry
                        .client
                        .as_ref()
                        .and_then(|client| client.client_secret.as_deref()),
                ]
                .into_iter()
                .flatten()
                .map(str::trim)
                .any(|value| !value.is_empty() && name.contains(value))
            })
        {
            return Err(invalid_label());
        }
        Ok(())
    }

    fn parse(text: Option<Zeroizing<String>>) -> Result<Self, OAuthError> {
        let Some(text) = text.filter(|text| !text.trim().is_empty()) else {
            return Ok(Self::default());
        };
        // JSON errors for a wrong field type can include its actual contents.
        serde_json::from_str(&text).map_err(|error| {
            OAuthError::new(
                OAuthErrorKind::Storage,
                format!(
                    "The OAuth token file is not valid JSON at line {}, column {}.",
                    error.line(),
                    error.column()
                ),
            )
        })
    }

    fn save(mut self, guard: &StoreGuard<'_>) -> Result<(), OAuthError> {
        self.version = 1;
        let text = serde_json::to_string_pretty(&self)
            .map(Zeroizing::new)
            .map_err(|_| {
                OAuthError::new(
                    OAuthErrorKind::Storage,
                    "Could not serialize the OAuth token file.",
                )
            })?;
        guard.replace(&text).map_err(storage)
    }
}

/// Default token path from the environment (same data dir as `auth.toml`).
pub fn default_store_path() -> Option<PathBuf> {
    ConfigPaths::from_env(".")
        .ok()
        .map(|paths| paths.data_dir.join(MCP_OAUTH_FILE_NAME))
}
