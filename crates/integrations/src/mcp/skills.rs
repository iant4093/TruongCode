//! Immutable, server-scoped MCP Skills manifests. An entry is a claim by a
//! server, never a grant. Verification checks consistency, not trust. These
//! helpers perform no I/O and do not authorize or activate a skill.

mod frontmatter;
mod ids;
pub use ids::listed_ids;
mod uri;

#[cfg(test)]
mod tests;

use super::{images, limits, protocol::assistant_content, resources::app_part, McpError};
use frontmatter::Header;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fmt};

const MANIFEST: &str = "SKILL.md";
const MAX_RESOURCES: usize = 512;
const MAX_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, PartialEq, Eq)]
struct Resource {
    uri: String,
    digest: String,
    size: usize,
}

/// A static listing from one MCP server. Treat all metadata as untrusted.
/// The URI is unique only within the originating server.
#[derive(Clone, PartialEq, Eq)]
pub struct McpSkill {
    server: String,
    uri: String,
    header: Header,
    resources: BTreeMap<String, Resource>,
    version: String,
}

impl fmt::Debug for McpSkill {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("McpSkill")
            .field("resources", &self.resources.len())
            .finish_non_exhaustive()
    }
}

fn invalid(reason: &'static str) -> McpError {
    McpError::Protocol(format!("MCP skill {reason}"))
}

// Ignore transport metadata only after applying the same audience and
// model-only visibility rules as ordinary resource reads. Unknown payload
// fields (including partial results, errors or mixed bodies) fail closed.
pub(super) fn visible(value: &Value, fields: &[&str]) -> bool {
    value.as_object().is_some_and(|object| {
        !app_part(object)
            && assistant_content(value)
            && object.keys().all(|key| {
                matches!(key.as_str(), "_meta" | "annotations") || fields.contains(&key.as_str())
            })
    })
}

impl McpSkill {
    /// Parse one skills/list entry or the skill object from skills/get.
    /// Never salvage a subset of an ambiguous or incomplete manifest.
    pub fn parse(server: &str, entry: &Value) -> Result<Self, McpError> {
        if limits::valid_identifier(server, limits::MAX_NAME_CHARS) != Some(server)
            || !frontmatter::safe_label(server)
            || !visible(entry, &["uri", "frontmatter", "resources"])
        {
            return Err(invalid("entry is unavailable"));
        }
        let uri = entry["uri"]
            .as_str()
            .ok_or_else(|| invalid("URI is missing"))?;
        let root = uri::root(uri).ok_or_else(|| invalid("URI is invalid"))?;
        let header = Header::parse(&entry["frontmatter"])
            .filter(|h| root.rsplit('/').next() == Some(h.name.as_str()))
            .ok_or_else(|| invalid("frontmatter is unsupported or inconsistent"))?;
        let entries = entry["resources"]
            .as_array()
            .ok_or_else(|| invalid("requires a static resource list"))?;
        if entries.len() > MAX_RESOURCES {
            return Err(invalid("exceeds 512 resources"));
        }
        let mut resources = BTreeMap::new();
        let mut total = 0;
        for entry in entries {
            let (path, file) = Resource::parse(root, entry)
                .ok_or_else(|| invalid("resource descriptor is invalid"))?;
            if file.size > MAX_BYTES - total {
                return Err(invalid("exceeds 16 MiB"));
            }
            total += file.size;
            if resources.insert(path.to_owned(), file).is_some() {
                return Err(invalid("resource path is duplicated"));
            }
        }
        if !resources.contains_key(MANIFEST) {
            return Err(invalid("does not list SKILL.md"));
        }
        // No resource can be both a file and a directory. A range lookup
        // also catches collisions separated by an intervening sibling.
        for key in resources.keys() {
            let prefix = format!("{key}/");
            if resources
                .range(prefix.clone()..)
                .next()
                .is_some_and(|(next, _)| next.starts_with(&prefix))
            {
                return Err(invalid("resource path is ambiguous"));
            }
        }
        let version = version(server, uri, &header, &resources)?;
        Ok(Self {
            server: server.into(),
            uri: uri.into(),
            header,
            resources,
            version,
        })
    }

    /// Validate a root SKILL.md identifier without inferring that it exists.
    pub fn valid_uri(uri: &str) -> bool {
        uri::root(uri).is_some()
    }

    /// The exact server identity supplied by the host.
    pub fn server(&self) -> &str {
        &self.server
    }

    /// The exact server-scoped SKILL.md resource identifier.
    pub fn uri(&self) -> &str {
        &self.uri
    }

    /// Stable host ID for a skill confirmed by URI but absent from the list.
    /// Do not let a confirmed skill displace an existing entry.
    pub fn unlisted_id(&self) -> String {
        ids::full(self)
    }

    /// Return only verified root instructions. Declarative frontmatter
    /// (including allowed-tools) never becomes permission or model guidance.
    pub fn instructions<'a>(&self, bytes: &'a [u8]) -> Result<&'a str, McpError> {
        self.resource(None)
            .ok_or_else(|| invalid("missing SKILL.md"))?
            .check(bytes)?;
        if !self.header.matches(bytes) {
            return Err(invalid("SKILL.md frontmatter failed verification"));
        }
        let text = std::str::from_utf8(bytes).map_err(|_| invalid("invalid text"))?;
        // Matching above requires the two standalone delimiters. Keep the
        // body byte-for-byte, including its original line endings.
        let mut end = 0;
        for (index, line) in text.split_inclusive('\n').enumerate() {
            end += line.len();
            if index > 0 && line.trim_end_matches(['\n', '\r']) == "---" {
                return Ok(&text[end..]);
            }
        }
        Err(invalid("missing frontmatter delimiter"))
    }

    /// Frontmatter name. Different skills may have the same label.
    pub fn name(&self) -> &str {
        &self.header.name
    }

    /// The listed description. This is server-provided data.
    pub fn description(&self) -> &str {
        &self.header.description
    }

    /// Stable content binding including origin, metadata and every resource.
    pub fn version(&self) -> &str {
        &self.version
    }

    /// Exact, relative supporting paths in deterministic order.
    pub fn files(&self) -> impl Iterator<Item = &str> {
        self.resources
            .keys()
            .map(String::as_str)
            .filter(|path| *path != MANIFEST)
    }

    fn resource(&self, file: Option<&str>) -> Option<&Resource> {
        if file == Some(MANIFEST) {
            return None;
        }
        self.resources.get(file.unwrap_or(MANIFEST))
    }

    /// A listed resource URI, without joining or resolving user input.
    /// None selects the root. Some selects only a listed supporting file.
    pub fn file_uri(&self, file: Option<&str>) -> Option<&str> {
        self.resource(file).map(|file| file.uri.as_str())
    }

    /// Check the unmodified resources/read result returned by this server.
    /// Callers must bind the request to self.server() and self.file_uri().
    /// The returned bytes include the original verified frontmatter on a
    /// root read. Nested SKILL.md files are ordinary supporting data.
    pub fn verify(&self, file: Option<&str>, response: &Value) -> Result<Vec<u8>, McpError> {
        let resource = self
            .resource(file)
            .ok_or_else(|| invalid("file is not listed"))?;
        let part = read_part(response)
            .filter(|item| item["uri"] == resource.uri)
            .ok_or_else(|| invalid("read result does not match its resource"))?;
        let bytes = resource.bytes(part)?;
        if file.is_none() && !self.header.matches(&bytes) {
            return Err(invalid("SKILL.md frontmatter failed verification"));
        }
        Ok(bytes)
    }
}

impl Resource {
    fn parse<'a>(root: &str, entry: &'a Value) -> Option<(&'a str, Self)> {
        if !visible(entry, &["uri", "digest", "size"]) {
            return None;
        }
        let uri = entry["uri"].as_str()?;
        let path = uri::relative(root, uri)?;
        let digest = entry["digest"].as_str()?;
        let hex = digest.strip_prefix("sha256:")?;
        if hex.len() != 64 || !hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return None;
        }
        let size = usize::try_from(entry["size"].as_u64()?).ok()?;
        Some((
            path,
            Self {
                uri: uri.into(),
                digest: digest.into(),
                size,
            },
        ))
    }

    fn bytes(&self, part: &Value) -> Result<Vec<u8>, McpError> {
        let size_error = || invalid("resource size mismatch");
        let bytes = match (part.get("text"), part.get("blob")) {
            (Some(Value::String(text)), None) if text.len() == self.size => {
                text.as_bytes().to_vec()
            }
            (None, Some(Value::String(blob))) if blob.len() == self.size.div_ceil(3) * 4 => {
                if blob.is_empty() {
                    Vec::new()
                } else {
                    opencode_core::image::decode_base64(blob)
                        .map_err(|_| invalid("resource encoding is invalid"))?
                }
            }
            (Some(Value::String(_)), None) | (None, Some(Value::String(_))) => {
                return Err(size_error())
            }
            _ => return Err(invalid("requires one text or blob payload")),
        };
        self.check(&bytes)?;
        Ok(bytes)
    }

    fn check(&self, bytes: &[u8]) -> Result<(), McpError> {
        if bytes.len() != self.size {
            return Err(invalid("resource size mismatch"));
        }
        if format!("sha256:{:x}", Sha256::digest(bytes)) != self.digest {
            return Err(invalid("resource digest mismatch"));
        }
        Ok(())
    }
}

fn read_part(response: &Value) -> Option<&Value> {
    if !visible(response, &["contents", "resultType", "ttlMs", "cacheScope"])
        || response
            .get("resultType")
            .is_some_and(|kind| kind != "complete")
        || response.get("ttlMs").is_some_and(|ttl| !ttl.is_u64())
        || response
            .get("cacheScope")
            .is_some_and(|scope| !matches!(scope.as_str(), Some("public" | "private")))
    {
        return None;
    }
    let [part] = response["contents"].as_array()?.as_slice() else {
        return None;
    };
    if !visible(part, &["uri", "mimeType", "text", "blob"]) {
        return None;
    }
    if let Some(mime) = part.get("mimeType") {
        let (kind, subtype) = images::bare_mime(mime.as_str()?)?.split_once('/')?;
        for token in [kind, subtype] {
            if token.is_empty()
                || !token
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"!#$&^_.+-".contains(&b))
            {
                return None;
            }
        }
    }
    Some(part)
}

fn version(
    server: &str,
    uri: &str,
    header: &Header,
    files: &BTreeMap<String, Resource>,
) -> Result<String, McpError> {
    // Length framing and sorted keys make separators and wire ordering
    // irrelevant. Sizes are fixed-width regardless of the local architecture.
    let mut hash = Sha256::new();
    hash.update(b"mcp-skill-v1\0");
    let mut field = |bytes: &[u8]| {
        hash.update((bytes.len() as u64).to_be_bytes());
        hash.update(bytes);
    };
    field(server.as_bytes());
    field(uri.as_bytes());
    field(&serde_json::to_vec(header).map_err(|_| invalid("metadata encoding failed"))?);
    for file in files.values() {
        field(file.uri.as_bytes());
        field(file.digest.as_bytes());
        field(&(file.size as u64).to_be_bytes());
    }
    Ok(format!("sha256:{:x}", hash.finalize()))
}
