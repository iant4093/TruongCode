//! MCP account storage. Keep the lease inside the synchronous store operation
//! so discovery, refresh, user consent and revocation never block other writers.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::{changed_sign_in, OAuthError, OAuthErrorKind, StoredServerAuth, MCP_OAUTH_FILE_NAME};
use crate::config::{store_guard::StoreGuard, ConfigError, ConfigPaths};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct StoreFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    servers: BTreeMap<String, StoredServerAuth>,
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

    /// Names of every server with a stored entry.
    pub fn servers(&self) -> Result<Vec<String>, OAuthError> {
        Ok(self.read_all_servers()?.into_keys().collect())
    }

    /// Insert/replace one server entry and persist atomically (`0600`).
    pub fn write_server(&self, server: &str, auth: &StoredServerAuth) -> Result<(), OAuthError> {
        let (guard, mut file) = self.begin()?;
        file.servers.insert(server.to_owned(), auth.clone());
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
        file.servers.insert(server.to_owned(), auth.clone());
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
