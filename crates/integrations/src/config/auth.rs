//! API-key resolution and `auth.toml` persistence.
//!
//! Resolution order, first hit wins:
//!
//! 1. the process environment variable named by [`ProviderSpec::api_key_env`];
//! 2. `auth.toml` at the configured path, with the format
//!    `[providers.<id>] api_key = "..."`;
//! 3. the OS keychain — **only** when explicitly opted in with
//!    [`AuthStore::with_keychain`] (read-only fallback; disabled by default so
//!    tests and headless runs never block on a platform keychain).
//!
//! If all three miss, resolution returns a typed [`MissingApiKey`] error (as
//! [`ConfigError::MissingApiKey`]) whose `Display` message names the expected
//! environment variable, the auth file path and the
//! `opencode-rs auth set <provider>` command.
//!
//! [`AuthStore::save_api_key`] creates missing parent directories, writes a
//! temporary file in the same directory and renames it over `auth.toml`
//! (atomic on the same filesystem), and sets mode `0600` on Unix. Key material
//! is never logged and is redacted from `Debug` output (use
//! [`AuthProvider::api_key`] explicitly when the raw value is needed).
//!
//! `auth.toml` is owned by this store: unknown keys are ignored on read and are
//! not preserved when the file is rewritten by [`AuthStore::save_api_key`] or
//! [`AuthStore::remove_api_key`].

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use opencode_core::{ModelCatalog, ProviderSpec};
use serde::{Deserialize, Serialize};

use super::error::{ConfigError, MissingApiKey};
use super::fs_util::read_optional_text;

/// Additional environment variables accepted for a provider (T7). The catalog
/// carries one canonical `api_key_env`; Google's Gemini key is commonly set as
/// `GOOGLE_API_KEY` as well as `GEMINI_API_KEY`, and Meta's console uses
/// `META_MODEL_API_KEY` alongside `META_API_KEY`.
pub fn provider_key_env_aliases(provider_id: &str) -> &'static [&'static str] {
    match provider_id {
        "google" => &["GOOGLE_API_KEY"],
        "meta" => &["META_MODEL_API_KEY"],
        _ => &[],
    }
}

/// Keychain service name used by the optional, explicit opt-in OS keychain
/// fallback.
pub const KEYCHAIN_SERVICE: &str = "opencode-rs";

/// One provider entry in `auth.toml`.
///
/// `Debug` is redacted so accidental logging never prints API-key material.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthProvider {
    /// Provider API key.
    pub api_key: String,
}

impl fmt::Debug for AuthProvider {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AuthProvider")
            .field("api_key", &"<redacted>")
            .finish()
    }
}

/// Deserialized `auth.toml`: `[providers.<id>] api_key = "..."`.
///
/// `Debug` is derived over [`AuthProvider`], whose implementation redacts the
/// key, so printing an `AuthFile` never exposes key material.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthFile {
    /// Provider entries keyed by provider id.
    #[serde(default)]
    pub providers: BTreeMap<String, AuthProvider>,
}

/// Provider id for OpenCode's public inference gateway (T16).
pub const OPENCODE_PROVIDER_ID: &str = "opencode";
/// Key OpenCode's public gateway accepts for free models when signed out.
pub const OPENCODE_PUBLIC_API_KEY: &str = "public";

/// Handle to an auth file plus its resolution policy.
///
/// Build one with [`AuthStore::new`], [`ConfigPaths::auth_store`](super::ConfigPaths::auth_store)
/// or [`LoadedConfig::auth_store`](super::LoadedConfig::auth_store). Tests should
/// point it at a temp file and use the `*_with_env` methods instead of mutating
/// process environment variables.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthStore {
    path: PathBuf,
    keychain: bool,
}

impl AuthStore {
    /// Create a store bound to `path`. The OS keychain fallback is disabled.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            keychain: false,
        }
    }

    /// Enable or disable the optional OS keychain fallback (explicit opt-in).
    ///
    /// Disabled by default: no keychain API is called, so tests and headless
    /// runs never prompt, hang or depend on a session keychain. When enabled,
    /// the keychain is consulted only after both the environment variable and
    /// `auth.toml` miss; it is a read-only fallback, and [`Self::save_api_key`]
    /// still persists to `auth.toml` (mode `0600` on Unix).
    pub fn with_keychain(mut self, enabled: bool) -> Self {
        self.keychain = enabled;
        self
    }

    /// Whether the opt-in keychain fallback is enabled.
    pub fn keychain_enabled(&self) -> bool {
        self.keychain
    }

    /// Path of the `auth.toml` file managed by this store.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Read and parse the auth file; a missing file is an empty [`AuthFile`].
    pub fn load(&self) -> Result<AuthFile, ConfigError> {
        load_auth_file(&self.path)
    }

    /// Read the stored key for `provider_id` from `auth.toml` only, without
    /// environment or keychain lookup. Empty keys count as absent.
    pub fn stored_api_key(&self, provider_id: &str) -> Result<Option<String>, ConfigError> {
        let auth = self.load()?;
        Ok(auth
            .providers
            .get(provider_id)
            .map(|provider| provider.api_key.trim().to_owned())
            .filter(|key| !key.is_empty()))
    }

    /// Resolve a provider's API key using the process environment, then
    /// `auth.toml`, then (only when explicitly enabled) the OS keychain.
    pub fn resolve_api_key(&self, provider: &ProviderSpec) -> Result<String, ConfigError> {
        self.resolve_api_key_with_env(provider, |name| std::env::var(name).ok())
    }

    /// Injected-environment variant of [`AuthStore::resolve_api_key`].
    ///
    /// `env` receives the provider's `api_key_env` name and returns its value,
    /// keeping tests parallel-safe without mutating process environment.
    pub fn resolve_api_key_with_env<F>(
        &self,
        provider: &ProviderSpec,
        env: F,
    ) -> Result<String, ConfigError>
    where
        F: Fn(&str) -> Option<String>,
    {
        if let Some(key) = env(&provider.api_key_env)
            .map(|value| value.trim().to_owned())
            .filter(|key| !key.is_empty())
        {
            return Ok(key);
        }
        for alias in provider_key_env_aliases(&provider.id) {
            if let Some(key) = env(alias)
                .map(|value| value.trim().to_owned())
                .filter(|key| !key.is_empty())
            {
                return Ok(key);
            }
        }
        if let Some(key) = self.stored_api_key(&provider.id)? {
            return Ok(key);
        }
        if self.keychain {
            if let Some(key) = keychain_lookup(&provider.id) {
                return Ok(key);
            }
        }
        // T16: OpenCode's public gateway accepts the literal key `public` for
        // its free models when the user has not configured OPENCODE_API_KEY or
        // a stored key (mirrors OpenCode itself). Real env/stored keys above
        // always take precedence; no other provider gets a fallback key.
        if provider.id == OPENCODE_PROVIDER_ID {
            return Ok(OPENCODE_PUBLIC_API_KEY.to_owned());
        }
        Err(MissingApiKey {
            provider_id: provider.id.clone(),
            env_var: provider.api_key_env.clone(),
            auth_path: self.path.clone(),
        }
        .into())
    }

    /// Resolve a key for `provider_id`, looked up in `catalog` (process env →
    /// `auth.toml` → opt-in keychain).
    ///
    /// Unknown provider ids return [`ConfigError::UnknownProvider`].
    pub fn resolve_provider_key(
        &self,
        catalog: &ModelCatalog,
        provider_id: &str,
    ) -> Result<String, ConfigError> {
        self.resolve_provider_key_with_env(catalog, provider_id, |name| std::env::var(name).ok())
    }

    /// Injected-environment variant of [`AuthStore::resolve_provider_key`].
    pub fn resolve_provider_key_with_env<F>(
        &self,
        catalog: &ModelCatalog,
        provider_id: &str,
        env: F,
    ) -> Result<String, ConfigError>
    where
        F: Fn(&str) -> Option<String>,
    {
        let provider =
            catalog
                .provider(provider_id)
                .ok_or_else(|| ConfigError::UnknownProvider {
                    provider: provider_id.to_owned(),
                })?;
        self.resolve_api_key_with_env(provider, env)
    }

    /// Whether a key is available for `provider` without returning it.
    ///
    /// Uses the same order as [`AuthStore::resolve_api_key`]; a missing key is
    /// `Ok(false)`, while malformed auth files and I/O errors still surface.
    pub fn has_api_key(&self, provider: &ProviderSpec) -> Result<bool, ConfigError> {
        self.has_api_key_with_env(provider, |name| std::env::var(name).ok())
    }

    /// Injected-environment variant of [`AuthStore::has_api_key`].
    pub fn has_api_key_with_env<F>(
        &self,
        provider: &ProviderSpec,
        env: F,
    ) -> Result<bool, ConfigError>
    where
        F: Fn(&str) -> Option<String>,
    {
        match self.resolve_api_key_with_env(provider, env) {
            Ok(_) => Ok(true),
            Err(ConfigError::MissingApiKey(_)) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Persist `key` for `provider_id` in `auth.toml` atomically, creating
    /// parent directories and setting mode `0600` on Unix.
    ///
    /// Surrounding whitespace is trimmed from the provider id and key; empty
    /// ids or keys are rejected with [`ConfigError::Invalid`]. Other stored
    /// providers are preserved.
    pub fn save_api_key(&self, provider_id: &str, key: &str) -> Result<(), ConfigError> {
        save_api_key(&self.path, provider_id, key)
    }

    /// Remove a stored provider entry from `auth.toml`.
    ///
    /// Returns `true` when an entry was removed and `false` when the file or
    /// provider was absent (in which case the file is not created/rewritten).
    pub fn remove_api_key(&self, provider_id: &str) -> Result<bool, ConfigError> {
        let mut auth = self.load()?;
        if auth.providers.remove(provider_id).is_none() {
            return Ok(false);
        }
        write_auth_file(&self.path, &auth)?;
        Ok(true)
    }
}

/// Read `auth.toml`; a missing file is an empty [`AuthFile`].
pub fn load_auth_file(path: &Path) -> Result<AuthFile, ConfigError> {
    let Some(source) = read_optional_text(path)? else {
        return Ok(AuthFile::default());
    };
    toml::from_str(&source).map_err(|error| ConfigError::Parse {
        path: path.to_path_buf(),
        message: error.to_string(),
    })
}

/// Resolve a provider key using the process environment then `auth_path`.
///
/// Convenience wrapper around [`AuthStore::resolve_api_key`]; use
/// [`resolve_api_key_with_env`] for an injected environment.
pub fn resolve_api_key(auth_path: &Path, provider: &ProviderSpec) -> Result<String, ConfigError> {
    AuthStore::new(auth_path).resolve_api_key(provider)
}

/// Injected-environment variant of [`resolve_api_key`].
pub fn resolve_api_key_with_env<F>(
    auth_path: &Path,
    provider: &ProviderSpec,
    env: F,
) -> Result<String, ConfigError>
where
    F: Fn(&str) -> Option<String>,
{
    AuthStore::new(auth_path).resolve_api_key_with_env(provider, env)
}

/// Persist `key` for `provider_id` in `auth_path` atomically.
///
/// Creates parent directories, writes a temporary file in the same directory,
/// sets mode `0600` on Unix and renames it over `auth_path`. Existing provider
/// entries are preserved; an invalid TOML auth file is reported as
/// [`ConfigError::Parse`] rather than overwritten.
pub fn save_api_key(auth_path: &Path, provider_id: &str, key: &str) -> Result<(), ConfigError> {
    let provider_id = provider_id.trim();
    if provider_id.is_empty() {
        return Err(ConfigError::Invalid {
            path: auth_path.to_path_buf(),
            message: "provider id must not be empty".to_owned(),
        });
    }
    let key = key.trim();
    if key.is_empty() {
        return Err(ConfigError::Invalid {
            path: auth_path.to_path_buf(),
            message: format!("API key for provider `{provider_id}` must not be empty"),
        });
    }
    let mut auth = load_auth_file(auth_path)?;
    auth.providers.insert(
        provider_id.to_owned(),
        AuthProvider {
            api_key: key.to_owned(),
        },
    );
    write_auth_file(auth_path, &auth)
}

fn write_auth_file(path: &Path, auth: &AuthFile) -> Result<(), ConfigError> {
    let serialized = toml::to_string_pretty(auth).map_err(|error| ConfigError::Serialize {
        path: path.to_path_buf(),
        message: error.to_string(),
    })?;
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent).map_err(|source| ConfigError::Write {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    let temporary_path = temporary_path_for(path);
    let result = write_temporary_and_rename(&temporary_path, path, serialized.as_bytes());
    if result.is_err() {
        let _ = fs::remove_file(&temporary_path);
    }
    result
}

fn write_temporary_and_rename(
    temporary_path: &Path,
    target_path: &Path,
    bytes: &[u8],
) -> Result<(), ConfigError> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(temporary_path)
        .map_err(|source| ConfigError::Write {
            path: temporary_path.to_path_buf(),
            source,
        })?;
    file.write_all(bytes).map_err(|source| ConfigError::Write {
        path: temporary_path.to_path_buf(),
        source,
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|source| ConfigError::Write {
                path: temporary_path.to_path_buf(),
                source,
            })?;
    }
    file.sync_all().map_err(|source| ConfigError::Write {
        path: temporary_path.to_path_buf(),
        source,
    })?;
    drop(file);
    fs::rename(temporary_path, target_path).map_err(|source| ConfigError::Write {
        path: target_path.to_path_buf(),
        source,
    })
}

fn temporary_path_for(path: &Path) -> PathBuf {
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "auth.toml".to_owned());
    path.with_file_name(format!(".{file_name}.tmp-{}", uuid::Uuid::new_v4()))
}

fn keychain_lookup(provider_id: &str) -> Option<String> {
    let entry = keyring::Entry::new(KEYCHAIN_SERVICE, provider_id).ok()?;
    match entry.get_password() {
        Ok(secret) => {
            let secret = secret.trim().to_owned();
            if secret.is_empty() {
                None
            } else {
                Some(secret)
            }
        }
        Err(error) => {
            tracing::debug!(
                provider = provider_id,
                %error,
                "OS keychain lookup did not return an API key"
            );
            None
        }
    }
}
