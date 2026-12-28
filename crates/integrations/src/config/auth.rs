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
//! With [`ProviderSpec::env_only`], resolution stops after step 1 including any
//! configured aliases. A typed [`ConfigError::MissingApiKey`] names only the
//! applicable ways to supply a key.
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

mod backup;
#[cfg(test)]
mod reviewed_removal;
mod writer;

use writer::Writer;

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use opencode_core::{ModelCatalog, ProviderKind, ProviderSpec};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use super::error::{ConfigError, MissingApiKey};
use super::fs_util::read_optional_text;

fn bindings(provider_id: &str) -> Option<(&'static str, &'static [&'static str])> {
    match provider_id {
        "google" => Some(("GEMINI_API_KEY", &["GOOGLE_API_KEY"])),
        "meta" => Some(("META_API_KEY", &["META_MODEL_API_KEY"])),
        _ => None,
    }
}

/// All known aliases for this ID, including those kept reserved for collision
/// checks and secret redaction. Use [`provider_auth_env_aliases`] for credentials.
pub fn provider_key_env_aliases(provider_id: &str) -> &'static [&'static str] {
    bindings(provider_id).map_or(&[], |(_, aliases)| aliases)
}

/// Alternate keys for the credential binding selected in the catalog.
/// A gateway can retain a familiar provider ID while explicitly naming its
/// own key. Missing gateway credentials must not fall back to the original
/// provider's environment. The URL does not select a credential.
pub fn provider_auth_env_aliases(provider: &ProviderSpec) -> &'static [&'static str] {
    match bindings(&provider.id) {
        Some((primary, aliases))
            if provider.kind == ProviderKind::OpenAiCompat && provider.api_key_env == primary =>
        {
            aliases
        }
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    active_profile: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    inactive_profiles: BTreeMap<String, String>,
}

/// Opaque, in-memory version of the active profile and its alternatives.
/// It is never persisted, displayed or accepted as a credential.
#[derive(Clone, PartialEq, Eq)]
pub struct AuthRevision([u8; 32]);

impl fmt::Debug for AuthRevision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AuthRevision(<redacted>)")
    }
}

impl AuthProvider {
    /// Capture a review token without retaining a copy of any account key.
    pub fn revision(&self) -> AuthRevision {
        let mut digest = Sha256::new();
        let active = (self.active_profile(), self.api_key.as_str());
        for (name, key) in std::iter::once(active).chain(
            self.inactive_profiles
                .iter()
                .map(|(name, key)| (name.as_str(), key.as_str())),
        ) {
            for value in [name, key] {
                digest.update((value.len() as u64).to_le_bytes());
                digest.update(value.as_bytes());
            }
        }
        AuthRevision(digest.finalize().into())
    }

    /// Construct a single-key entry compatible with existing auth files.
    pub fn new(api_key: impl Into<String>) -> Self {
        Self {
            api_key: api_key.into(),
            ..Self::default()
        }
    }

    /// Legacy single-key entries remain addressable as default.
    pub fn active_profile(&self) -> &str {
        self.active_profile.as_deref().unwrap_or("default")
    }

    /// Return labels only. Never expose inactive key material to the caller.
    pub fn profile_names(&self) -> Vec<&str> {
        std::iter::once(self.active_profile())
            .chain(self.inactive_profiles.keys().map(String::as_str))
            .collect()
    }

    fn profile_key(&self, name: &str) -> Option<&str> {
        if name == self.active_profile() {
            Some(&self.api_key)
        } else {
            self.inactive_profiles.get(name).map(String::as_str)
        }
    }

    /// Check presence without returning the key. A nonempty but malformed
    /// credential must remain available for removal or replacement.
    pub fn has_profile_key(&self, name: &str) -> bool {
        self.profile_key(name)
            .is_some_and(|key| !key.trim().is_empty())
    }

    /// Check only the destination, using the same key rules as backup review.
    /// A broken current account must not prevent switching to a usable one.
    pub fn has_usable_profile_key(&self, name: &str) -> bool {
        self.profile_key(name).is_some_and(usable_profile_key)
    }

    fn activate(&mut self, name: &str, key: &str) {
        if name != self.active_profile() && !self.api_key.is_empty() {
            self.inactive_profiles.insert(
                self.active_profile().to_owned(),
                std::mem::take(&mut self.api_key),
            );
        }
        self.inactive_profiles.remove(name);
        self.active_profile = (name != "default").then(|| name.to_owned());
        self.api_key = key.to_owned();
    }
}

fn usable_profile_key(key: &str) -> bool {
    !key.trim().is_empty() && !key.chars().any(char::is_control)
}

// Strip input framing only at the save boundary. Never repair a malformed
// stored key in place or open a writer for a value that cannot be selected.
fn key_for_save<'a>(
    path: &Path,
    key: &'a str,
    empty_message: impl FnOnce() -> String,
) -> Result<&'a str, ConfigError> {
    let key = key.trim();
    if usable_profile_key(key) {
        return Ok(key);
    }
    Err(ConfigError::Invalid {
        path: path.to_path_buf(),
        message: if key.is_empty() {
            empty_message()
        } else {
            "API keys cannot contain control characters.".to_owned()
        },
    })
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

impl AuthFile {
    /// Protect outbound text before slicing, searching or persisting results.
    /// Inactive credential values stay private to this module. This only uses
    /// the already loaded file. It never prompts for keychain access.
    pub fn output_redactor(
        &self,
        additional: &[String],
    ) -> opencode_core::secret_redaction::Redactor {
        let saved = self
            .providers
            .values()
            .flat_map(|entry| {
                std::iter::once(&entry.api_key).chain(entry.inactive_profiles.values())
            })
            .map(|key| key.trim());
        opencode_core::secret_redaction::Redactor::new(
            additional.iter().map(String::as_str).chain(saved),
        )
    }

    /// Whether a proposed export contains any saved provider key, including
    /// inactive profiles. Only the decision leaves the store.
    pub fn contains_saved_key(&self, text: &str) -> bool {
        self.providers.values().any(|provider| {
            std::iter::once(&provider.api_key)
                .chain(provider.inactive_profiles.values())
                .map(|value| value.trim())
                .any(|key| !key.is_empty() && text.contains(key))
        })
    }
}

/// Read a single private snapshot without creating a directory, following a
/// link, taking a writer lease, or tightening an existing file's permissions.
pub(crate) fn inspection_text(path: &Path, limit: u64) -> Result<Option<Zeroizing<String>>, ()> {
    // macOS exposes its temporary roots through these two system aliases.
    // Resolve just that first component, never any user-controlled directory.
    #[cfg(target_os = "macos")]
    let resolved = [Path::new("/var"), Path::new("/tmp")]
        .into_iter()
        .find_map(|base| path.strip_prefix(base).ok().map(|rest| (base, rest)))
        .map(|(base, rest)| base.canonicalize().map(|root| root.join(rest)))
        .transpose()
        .map_err(|_| ())?;
    #[cfg(target_os = "macos")]
    let path = resolved.as_deref().unwrap_or(path);

    if !Writer::has_parent(path).map_err(|_| ())? {
        return Ok(None);
    }
    match path.symlink_metadata() {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Ok(meta) if meta.is_file() && !super::fs_util::linked(&meta) => {}
        _ => return Err(()),
    }
    super::fs_util::definition::read_trust_file(path, limit)
        .map(|(_, text)| Some(Zeroizing::new(text)))
        .map_err(|_| ())
}

// An offline names-only diagnostic may still be useful with an unrelated
// fragment such as "unfinished [". Never accept assignment syntax, a large
// document, or a name copied from or containing any of its candidate words.
fn unrelated_fragment(text: &str, names: &[&str]) -> bool {
    text.len() <= 4096
        && text.chars().all(|ch| {
            ch.is_ascii_alphanumeric()
                || ch.is_ascii_whitespace()
                || matches!(ch, '-' | '_' | '[' | ']')
        })
        && names.iter().all(|name| !text.contains(name))
        && text
            .split(|ch: char| ch.is_ascii_whitespace() || matches!(ch, '[' | ']'))
            .filter(|word| !word.is_empty())
            .all(|word| names.iter().all(|name| !name.contains(word)))
}

impl super::ConfigPaths {
    /// Check one complete offline agent projection against active, inactive
    /// and environment credentials. No store contents or errors escape.
    /// Only a names-only diagnostic may tolerate unrelated, assignment-free
    /// malformed text in an otherwise readable auth file.
    pub fn agent_labels_safe(
        &self,
        labels: &[&str],
        provider_keys: Vec<String>,
        diagnostic_names_only: bool,
    ) -> bool {
        let diagnostic = diagnostic_names_only.then_some(labels);
        self.inspection_check(provider_keys, diagnostic)
            .is_some_and(|safe| labels.iter().all(|label| safe(label)))
    }

    /// Create a read-only display check for a single operation. This strict
    /// path never accepts partial stores. Refresh it before each disclosure.
    pub fn reference_check(
        &self,
        provider_keys: Vec<String>,
    ) -> Option<opencode_core::agent::TaskTextCheck> {
        self.inspection_check(provider_keys, None)
    }

    fn inspection_check(
        &self,
        provider_keys: Vec<String>,
        diagnostic_names: Option<&[&str]>,
    ) -> Option<opencode_core::agent::TaskTextCheck> {
        let values = Zeroizing::new(provider_keys);
        let source = inspection_text(&self.auth_file, AuthStore::BACKUP_MAX_BYTES as u64).ok()?;
        let auth = match source.as_deref() {
            None => AuthFile::default(),
            Some(text) => match parse_auth_file(&self.auth_file, text) {
                Ok(auth) => auth,
                Err(_) if diagnostic_names.is_some_and(|names| unrelated_fragment(text, names)) => {
                    AuthFile::default()
                }
                Err(_) => return None,
            },
        };
        Some(Box::new(
            self.label_check(std::borrow::Cow::Owned(auth), values)?,
        ))
    }

    /// Check labels against the same local account snapshot that supplied
    /// the names and against the current workspace secrets. The calling
    /// picker separately checks its own provider environment snapshot.
    pub fn profile_label_check<'a>(
        &self,
        auth: &'a AuthFile,
    ) -> Option<impl Fn(&str) -> bool + 'a> {
        self.label_check(std::borrow::Cow::Borrowed(auth), Zeroizing::new(Vec::new()))
    }

    fn label_check<'a>(
        &self,
        auth: std::borrow::Cow<'a, AuthFile>,
        mut values: Zeroizing<Vec<String>>,
    ) -> Option<impl Fn(&str) -> bool + Send + Sync + 'a> {
        let store = crate::env_secrets::EnvSecretStore::from_paths(self);
        if let Some(text) = inspection_text(store.path(), 8 * 1024 * 1024).ok()? {
            values.extend(store.inspection_values(&self.workspace_root, &text).ok()?);
        }
        let redactor = auth.output_redactor(&values);
        Some(move |text: &str| {
            !auth.contains_saved_key(text)
                && values
                    .iter()
                    .all(|value| value.is_empty() || !text.contains(value.as_str()))
                && (!redactor.is_active() || redactor.redact(text) == text)
        })
    }
}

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

    /// Inspect one bounded, non-linked local account file without requesting
    /// keychain access, acquiring a writer lease or creating any files.
    /// Invalid or unreadable stores cannot authorize a profile chooser.
    pub fn inspect(&self) -> Option<AuthFile> {
        let source = inspection_text(&self.path, Self::BACKUP_MAX_BYTES as u64).ok()??;
        parse_auth_file(&self.path, &source).ok()
    }

    /// Check all names and key slots of this snapshot, including inactive
    /// profiles, without returning any alternative credentials.
    pub fn valid_saved_profiles(&self, id: &str, profiles: &AuthProvider) -> bool {
        self.check_profiles(id, profiles).is_ok()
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
        for alias in provider_auth_env_aliases(provider) {
            if let Some(key) = env(alias)
                .map(|value| value.trim().to_owned())
                .filter(|key| !key.is_empty())
            {
                return Ok(key);
            }
        }
        if !provider.env_only {
            if let Some(key) = self.stored_api_key(&provider.id)? {
                return Ok(key);
            }
            if self.keychain {
                if let Some(key) = keychain_lookup(&provider.id) {
                    return Ok(key);
                }
            }
        }
        // Every bundled hosted provider (including OpenCode) requires a real
        // API key. OpenCode's free models are only free inside OpenCode; this
        // app must never silently authenticate with the shared `public` key.
        Err(MissingApiKey {
            provider_id: provider.id.clone(),
            env_var: provider.api_key_env.clone(),
            env_only: provider.env_only,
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
        let provider = super::model::resolve_provider(catalog, provider_id)?;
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
    /// ids, empty keys and keys with embedded control characters are rejected
    /// with [`ConfigError::Invalid`]. Other stored providers are preserved.
    pub fn save_api_key(&self, provider_id: &str, key: &str) -> Result<(), ConfigError> {
        save_api_key(&self.path, provider_id, key)
    }

    /// Save to the reviewed profile only. A missing revision requires that
    /// no profile for this provider has appeared since review.
    pub fn save_api_key_if_current(
        &self,
        provider: &str,
        key: &str,
        expected: Option<&AuthRevision>,
    ) -> Result<(), ConfigError> {
        save_key(&self.path, provider, key, Expected::Reviewed(expected))
    }

    /// Save one reviewed provider during setup. Keep the rollback data
    /// private, with no external keychain operation or credential in errors.
    pub fn save_setup_key(
        &self,
        provider: &str,
        key: &str,
        expected: Option<&AuthRevision>,
    ) -> Result<SetupKeyReceipt, ConfigError> {
        let (writer, auth) = prepare_key(&self.path, provider, key, Expected::Reviewed(expected))?;
        let previous = writer.read()?;
        let text = encode_auth(&writer, &auth)?;
        let written = Sha256::digest(text.as_bytes()).into();
        writer.replace(&text)?;
        Ok(SetupKeyReceipt {
            requested: self.path.clone(),
            destination: writer.path.clone(),
            previous,
            written,
        })
    }

    fn invalid(&self, message: &str) -> ConfigError {
        ConfigError::Invalid {
            path: self.path.clone(),
            message: message.to_owned(),
        }
    }

    /// Profile names are displayed as plain text in local pickers.
    /// Check the provider and label before prompting for a key. This does
    /// not open the store or select a profile.
    pub fn validate_profile(&self, provider: &str, name: &str) -> Result<(), ConfigError> {
        if provider.trim().is_empty()
            || name.is_empty()
            || name.len() > 64
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        {
            return Err(self.invalid("Choose a provider and a profile name of 1–64 letters, numbers, dashes, underscores or dots."));
        }
        Ok(())
    }

    /// Save and select a named local API key in one atomic auth file replacement.
    pub fn save_profile(&self, provider: &str, name: &str, key: &str) -> Result<(), ConfigError> {
        self.save_named(provider, name, key, Expected::Any)
    }

    /// Require the same provider account that was reviewed before secret entry.
    /// A missing revision means the entire provider must still be absent.
    pub fn save_profile_if_current(
        &self,
        provider: &str,
        name: &str,
        key: &str,
        expected: Option<&AuthRevision>,
    ) -> Result<(), ConfigError> {
        self.save_named(provider, name, key, Expected::Reviewed(expected))
    }

    fn save_named(
        &self,
        provider: &str,
        name: &str,
        key: &str,
        expected: Expected<'_>,
    ) -> Result<(), ConfigError> {
        self.validate_profile(provider, name)?;
        let key = key_for_save(&self.path, key, || "API key must not be empty.".to_owned())?;
        let (writer, mut auth) = Writer::open(&self.path)?;
        let reviewed = matches!(expected, Expected::Reviewed(_));
        expected.check(&self.path, auth.providers.get(provider.trim()))?;
        // Another provider may have saved a matching key since the label
        // was reviewed. Check the full current file under this writer lease.
        if reviewed && (auth.contains_saved_key(name) || name.contains(key)) {
            return Err(self.invalid("Choose a public profile name without credential material."));
        }
        auth.providers
            .entry(provider.trim().to_owned())
            .or_default()
            .activate(name, key);
        write_auth_file(&writer, &auth)
    }

    /// Select a stored profile. Environment overrides remain in effect.
    pub fn switch_profile(&self, provider: &str, name: &str) -> Result<(), ConfigError> {
        self.switch(provider, name, Expected::Any)
    }

    /// Select a reviewed profile only while the account names, current
    /// selection and all stored keys for that provider are unchanged.
    pub fn switch_profile_if_current(
        &self,
        provider: &str,
        name: &str,
        expected: &AuthRevision,
    ) -> Result<(), ConfigError> {
        self.switch(provider, name, Expected::Reviewed(Some(expected)))
    }

    fn switch(
        &self,
        provider: &str,
        name: &str,
        expected: Expected<'_>,
    ) -> Result<(), ConfigError> {
        self.validate_profile(provider, name)?;
        let (writer, mut auth) = Writer::open(&self.path)?;
        expected.check(&self.path, auth.providers.get(provider.trim()))?;
        self.select_saved_profile(&writer, &mut auth, provider.trim(), name)
    }

    /// Select an exact, reviewed profile and return the resulting provider revision.
    /// To undo the selection, pass the previous name and this revision back to
    /// this method. A concurrent edit to any profile for the provider prevents
    /// that rollback. A validated no-op leaves the file intact.
    pub fn switch_profile_reviewed(
        &self,
        provider: &str,
        name: &str,
        expected: &AuthRevision,
    ) -> Result<AuthRevision, ConfigError> {
        self.validate_profile(provider, name)?;
        if provider != provider.trim() || provider.chars().any(char::is_control) {
            return Err(self.invalid("Choose an exact saved provider."));
        }
        let (writer, mut auth) = Writer::open(&self.path)?;
        let current = auth.providers.get(provider);
        Expected::Reviewed(Some(expected)).check(&self.path, current)?;
        let invalid =
            || self.invalid("Cannot switch these saved profiles. Check the provider accounts.");
        // A reversible selection needs a usable previous account and no
        // duplicate active label that could overwrite an inactive key.
        self.check_profiles(provider, current.ok_or_else(invalid)?)
            .map_err(|_| invalid())?;
        self.select_saved_profile(&writer, &mut auth, provider, name)?;
        // Use the state just committed under this lease. Reopening the store
        // could accidentally authorize rollback across someone else's update.
        auth.providers
            .get(provider)
            .map(AuthProvider::revision)
            .ok_or_else(invalid)
    }

    fn select_saved_profile(
        &self,
        writer: &Writer<'_>,
        auth: &mut AuthFile,
        provider: &str,
        name: &str,
    ) -> Result<(), ConfigError> {
        let missing = || self.invalid("No such saved profile. See auth list.");
        let entry = auth.providers.get_mut(provider).ok_or_else(missing)?;
        // Check the writer's current snapshot even for an apparent no-op.
        if !usable_profile_key(entry.profile_key(name).ok_or_else(missing)?) {
            return Err(self.invalid("Choose a saved profile with a valid API key."));
        }
        if name == entry.active_profile() {
            return Ok(());
        }
        let key = entry.inactive_profiles.remove(name).ok_or_else(missing)?;
        entry.activate(name, &key);
        write_auth_file(writer, auth)
    }

    /// Never silently select a different account when signing out.
    pub fn remove_profile(&self, provider: &str, name: &str) -> Result<(), ConfigError> {
        self.remove_named(provider, name, Expected::Any)
    }

    /// Remove one profile only if the provider still matches the selected
    /// account and alternatives that were shown to the caller.
    pub fn remove_profile_if_current(
        &self,
        provider: &str,
        name: &str,
        expected: &AuthRevision,
    ) -> Result<(), ConfigError> {
        self.remove_named(provider, name, Expected::Reviewed(Some(expected)))
    }

    fn remove_named(
        &self,
        provider: &str,
        name: &str,
        expected: Expected<'_>,
    ) -> Result<(), ConfigError> {
        let provider = provider.trim();
        self.validate_profile(provider, name)?;
        let (writer, mut auth) = Writer::open(&self.path)?;
        expected.check(&self.path, auth.providers.get(provider))?;
        let missing = || self.invalid("No such saved profile. See auth list.");
        let entry = auth.providers.get_mut(provider).ok_or_else(missing)?;
        if name == entry.active_profile() {
            if !entry.inactive_profiles.is_empty() {
                return Err(
                    self.invalid("Switch to another profile before removing the active one.")
                );
            }
            auth.providers.remove(provider);
        } else {
            entry.inactive_profiles.remove(name).ok_or_else(missing)?;
        }
        write_auth_file(&writer, &auth)
    }

    /// Remove a stored provider entry from `auth.toml`.
    ///
    /// Returns `true` when an entry was removed and `false` when the file or
    /// provider was absent (in which case the file is not created/rewritten).
    pub fn remove_api_key(&self, provider_id: &str) -> Result<bool, ConfigError> {
        self.remove_provider(provider_id, Expected::Any)
    }

    /// Explicitly remove all profiles for a provider, failing if any
    /// selection, stored value or profile name changed after review.
    pub fn remove_api_key_if_current(
        &self,
        provider_id: &str,
        expected: &AuthRevision,
    ) -> Result<bool, ConfigError> {
        self.remove_provider(provider_id, Expected::Reviewed(Some(expected)))
    }

    fn remove_provider(
        &self,
        provider_id: &str,
        expected: Expected<'_>,
    ) -> Result<bool, ConfigError> {
        if self
            .path
            .symlink_metadata()
            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
        {
            expected.check(&self.path, None)?;
            return Ok(false);
        }
        let (writer, mut auth) = Writer::open(&self.path)?;
        expected.check(&self.path, auth.providers.get(provider_id))?;
        if auth.providers.remove(provider_id).is_none() {
            return Ok(false);
        }
        write_auth_file(&writer, &auth)?;
        Ok(true)
    }
}

/// Read `auth.toml`; a missing file is an empty [`AuthFile`].
pub fn load_auth_file(path: &Path) -> Result<AuthFile, ConfigError> {
    let Some(source) = read_optional_text(path)? else {
        return Ok(AuthFile::default());
    };
    parse_auth_file(path, &source)
}

fn parse_auth_file(path: &Path, source: &str) -> Result<AuthFile, ConfigError> {
    // TOML diagnostics quote the offending line, which can contain a key.
    toml::from_str(source).map_err(|_| ConfigError::Parse {
        path: path.to_path_buf(),
        message: "Invalid credential file. Check the TOML syntax and provider entries.".to_owned(),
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
    save_key(auth_path, provider_id, key, Expected::Any)
}

enum Expected<'a> {
    Any,
    Reviewed(Option<&'a AuthRevision>),
}

impl Expected<'_> {
    fn check(self, path: &Path, entry: Option<&AuthProvider>) -> Result<(), ConfigError> {
        if let Self::Reviewed(revision) = self {
            if entry.map(AuthProvider::revision).as_ref() != revision {
                return Err(ConfigError::Invalid {
                    path: path.to_owned(),
                    message: "The saved provider profile changed. Review it again.".into(),
                });
            }
        }
        Ok(())
    }
}

fn save_key(
    auth_path: &Path,
    provider_id: &str,
    key: &str,
    expected: Expected<'_>,
) -> Result<(), ConfigError> {
    let (writer, auth) = prepare_key(auth_path, provider_id, key, expected)?;
    write_auth_file(&writer, &auth)
}

fn prepare_key<'a>(
    auth_path: &'a Path,
    provider_id: &str,
    key: &str,
    expected: Expected<'_>,
) -> Result<(Writer<'a>, AuthFile), ConfigError> {
    let provider_id = provider_id.trim();
    if provider_id.is_empty() {
        return Err(ConfigError::Invalid {
            path: auth_path.to_path_buf(),
            message: "provider id must not be empty".to_owned(),
        });
    }
    let key = key_for_save(auth_path, key, || {
        format!("API key for provider `{provider_id}` must not be empty")
    })?;
    let (writer, mut auth) = Writer::open(auth_path)?;
    expected.check(auth_path, auth.providers.get(provider_id))?;
    // An ordinary save rotates the selected key without discarding other profiles.
    auth.providers
        .entry(provider_id.to_owned())
        .or_default()
        .api_key = key.to_owned();
    Ok((writer, auth))
}

/// One private onboarding write. Dropping a receipt keeps the saved key.
/// Only its owner can explicitly request restoration after a failed startup.
#[must_use]
pub struct SetupKeyReceipt {
    requested: PathBuf,
    destination: PathBuf,
    previous: Option<Zeroizing<String>>,
    written: [u8; 32],
}

impl SetupKeyReceipt {
    fn current_writer(&self) -> Result<Option<Writer<'_>>, ConfigError> {
        let (writer, _) = Writer::open(&self.requested)?;
        if writer.path != self.destination {
            return Ok(None);
        }
        let Some(current) = writer.read()? else {
            return Ok(None);
        };
        Ok(
            (<[u8; 32]>::from(Sha256::digest(current.as_bytes())) == self.written)
                .then_some(writer),
        )
    }

    /// Has this exact save survived a runtime rebuild? Never transfer a
    /// review to a concurrent replacement of the destination or its bytes.
    pub fn is_current(&self) -> Result<bool, ConfigError> {
        Ok(self.current_writer()?.is_some())
    }

    /// Return false if another edit now owns the credential store.
    pub fn rollback(self) -> Result<bool, ConfigError> {
        let Some(writer) = self.current_writer()? else {
            return Ok(false);
        };
        match self.previous.as_deref() {
            Some(original) => writer.replace(original)?,
            None => writer.remove()?,
        }
        Ok(true)
    }
}

fn encode_auth(writer: &Writer<'_>, auth: &AuthFile) -> Result<Zeroizing<String>, ConfigError> {
    toml::to_string_pretty(auth)
        .map(Zeroizing::new)
        .map_err(|_| ConfigError::Serialize {
            path: writer.path.clone(),
            message: "Cannot encode the local credential store.".to_owned(),
        })
}

fn write_auth_file(writer: &Writer<'_>, auth: &AuthFile) -> Result<(), ConfigError> {
    writer.replace(&encode_auth(writer, auth)?)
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
