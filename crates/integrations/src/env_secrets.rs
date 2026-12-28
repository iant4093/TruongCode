//! T107: write-only env-secret store (project + global scopes).
//!
//! Named environment secrets such as `ELEVENLABS_API_KEY` or `DEPLOY_TOKEN`
//! can be stored here and are injected into shell commands (`bash` foreground
//! and background) for the matching workspace. Values are **write-only**: the
//! list/resolve metadata APIs never return a stored value, its length or a
//! hash of it, and errors never include value bytes.
//!
//! # Location and format
//!
//! `$XDG_DATA_HOME/opencode-rs/secrets.json` (default
//! `~/.local/share/opencode-rs/secrets.json`; `%LOCALAPPDATA%\opencode-rs\secrets.json`
//! on Windows) — the same data directory as `auth.toml`
//! ([`ConfigPaths::secrets_file`]). The JSON document is versioned:
//!
//! ```json
//! {
//!   "version": 1,
//!   "global": { "NAME": { "value": "…", "updated_at": 1700000000000 } },
//!   "projects": {
//!     "/canonical/normalized/workspace": { "NAME": { "value": "…", "updated_at": 1700000000000 } }
//!   }
//! }
//! ```
//!
//! Project scope is keyed by the **canonical, normalized workspace path**
//! (`canonicalize` then [`opencode_core::normalize_path`]), so symlinked or
//! `..`-containing workspace spellings share one bucket. Project entries
//! override global entries of the same name at resolution time; both scopes
//! are injected.
//!
//! # Security properties
//!
//! * The data directory is created `0700` and the store file is written with
//!   mode `0600` (Unix). Permissions are set explicitly, independent of umask.
//! * Writes are atomic: a fresh temp file in the same directory (exclusive
//!   create, `O_NOFOLLOW`), `fsync`, then `rename` over the target, then a
//!   best-effort directory `fsync`. A failure never truncates the old store.
//! * Symlinks and non-regular files at the store path (and a symlinked or
//!   non-directory data directory) are refused, not followed.
//! * A corrupt/unsupported store is reported as a clean [`EnvSecretError`]
//!   and is never silently wiped or overwritten. Hand-edit mistakes surface
//!   with the path and a reason, without value bytes.
//! * Reads/writes are serialized in-process by a mutex; atomic rename means
//!   concurrent readers never observe a torn file. Cross-process writers are
//!   last-writer-wins (no advisory file lock) — documented limit.
//! * Local at-rest storage is a `0600` JSON file, **not** an OS keychain and
//!   not encrypted at rest; anyone running as the same OS user can read it.
//!   Values are also present in process memory while resolved (not zeroized).
//!
//! # Validation
//!
//! * Names match `[A-Z][A-Z0-9_]{0,63}`. Dangerous/reserved names (`PATH`,
//!   `HOME`, `SHELL`, `IFS`, `LD_*`, `DYLD_*`, `NODE_OPTIONS`, `XDG_*`,
//!   `OPENCODE_*`, `TRUONGCODE_*`, …) are rejected; ordinary
//!   `*_API_KEY`/`*_TOKEN`/`*_SECRET` names are allowed. Provider-key
//!   scrubbing still runs before injection, so a user-defined
//!   `ELEVENLABS_API_KEY` or even `OPENAI_API_KEY` is injected only because
//!   the user explicitly stored it.
//! * Values must be non-empty, not all whitespace, at most 16 KiB, and contain
//!   no NUL byte. The exact bytes are preserved (no trimming); surrounding
//!   whitespace is stored as entered.
//! * At most 100 secrets per scope (global, and each project bucket).
//!
//! [`ConfigPaths::secrets_file`]: crate::config::ConfigPaths::secrets_file

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::config::ConfigPaths;

/// File name of the secrets store inside the app data directory.
pub const SECRETS_FILE_NAME: &str = "secrets.json";

/// Current on-disk store format version.
pub const ENV_SECRETS_VERSION: u32 = 1;

/// Maximum secrets stored per scope (global, and each project bucket).
pub const MAX_ENV_SECRETS_PER_SCOPE: usize = 100;

/// Maximum name length in bytes (the regex `[A-Z][A-Z0-9_]{0,63}`).
pub const MAX_ENV_SECRET_NAME_LEN: usize = 64;

/// Maximum secret value size in bytes (16 KiB).
pub const MAX_ENV_SECRET_VALUE_BYTES: usize = 16 * 1024;

/// Reserved environment variable names that may never be stored as secrets.
///
/// The list covers process/runtime control variables whose injection into a
/// shell would change how the shell or its children execute (loader paths,
/// startup hooks, prompts, temp dirs, toolchain options) plus the app's own
/// `OPENCODE_*` / `TRUONGCODE_*` / `XDG_*` namespaces. Ordinary
/// `*_API_KEY`, `*_TOKEN`, `*_SECRET`, `*_PASSWORD` names are **not** reserved.
pub const RESERVED_ENV_SECRET_NAMES: &[&str] = &[
    "PATH",
    "HOME",
    "SHELL",
    "USER",
    "LOGNAME",
    "PWD",
    "OLDPWD",
    "IFS",
    "ENV",
    "BASH_ENV",
    "BASHOPTS",
    "SHELLOPTS",
    "BASH_XTRACEFD",
    "BASH_COMPAT",
    "PROMPT_COMMAND",
    "PROMPT_DIRTRIM",
    "PS1",
    "PS2",
    "PS3",
    "PS4",
    "TMPDIR",
    "TMP",
    "TEMP",
    "TERM",
    "SHLVL",
    "CDPATH",
    "GLOBIGNORE",
    "HISTFILE",
    "HISTSIZE",
    "HISTFILESIZE",
    "MAIL",
    "MAILPATH",
    "ZDOTDIR",
    "NODE_OPTIONS",
    "NODE_PATH",
    "NODE_EXTRA_CA_CERTS",
    "PYTHONSTARTUP",
    "PYTHONPATH",
    "PYTHONHOME",
    "PYTHONINSPECT",
    "PERL5OPT",
    "PERL5LIB",
    "RUBYOPT",
    "RUBYLIB",
    "GIT_SSH_COMMAND",
    "GIT_SSH",
    "GIT_EXEC_PATH",
    "GIT_CONFIG_GLOBAL",
    "GIT_CONFIG_SYSTEM",
    "GIT_CONFIG_NOSYSTEM",
    "LESSOPEN",
    "LESSCLOSE",
    "OPENCODE_SESSION_ID",
    "OPENCODE_PASSWORD",
    "OPENCODE_FLAGS",
    "OPENCODE_CONFIG",
];

/// Prefixes of reserved environment variable names.
pub const RESERVED_ENV_SECRET_PREFIXES: &[&str] = &[
    "LD_",
    "DYLD_",
    "XDG_",
    "OPENCODE_",
    "TRUONGCODE_",
    "BASH_FUNC_",
];

/// Scope a secret is stored in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnvSecretScope {
    /// Shared by every workspace.
    Global,
    /// Keyed by canonical workspace path; overrides a global secret of the
    /// same name.
    Project,
}

impl EnvSecretScope {
    /// Wire/on-disk spelling (`global` / `project`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Project => "project",
        }
    }

    /// Parse the wire spelling.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "global" => Some(Self::Global),
            "project" => Some(Self::Project),
            _ => None,
        }
    }
}

impl fmt::Display for EnvSecretScope {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Metadata for one stored secret. **Never** contains the value, its length
/// or a hash of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvSecretMeta {
    /// Environment variable name (`[A-Z][A-Z0-9_]{0,63}`).
    pub name: String,
    /// Scope the secret lives in.
    pub scope: EnvSecretScope,
    /// Unix epoch milliseconds when the value was last set/rotated.
    pub updated_at: i64,
}

/// Error type for the env-secret store. Messages never include secret values.
#[derive(Debug, thiserror::Error)]
pub enum EnvSecretError {
    /// The variable name is not a valid uppercase POSIX identifier.
    #[error(
        "invalid secret name `{name}`: expected 1-64 characters matching [A-Z][A-Z0-9_]* (uppercase letters, digits and underscores, starting with a letter)"
    )]
    InvalidName {
        /// The rejected name.
        name: String,
    },
    /// The name is reserved for the process/runtime environment.
    #[error(
        "`{name}` is reserved and cannot be stored as an env secret; choose a dedicated name such as {suggestion}"
    )]
    ReservedName {
        /// The rejected name.
        name: String,
        /// A safe example name for the same purpose.
        suggestion: &'static str,
    },
    /// The value failed validation (empty, whitespace-only, NUL, or too large).
    #[error("invalid value for secret `{name}`: {reason}")]
    InvalidValue {
        /// Name being set (never the value).
        name: String,
        /// Human-readable reason; never includes the value.
        reason: String,
    },
    /// The scope already holds the maximum number of secrets.
    #[error(
        "the {scope} secret scope already holds the maximum of {limit} secrets; remove one before adding another"
    )]
    TooMany {
        /// The full scope (global / project).
        scope: String,
        /// Maximum entries per scope.
        limit: usize,
    },
    /// The workspace path could not be resolved to an existing directory.
    #[error("cannot use workspace `{path}` for project secrets: {reason}")]
    InvalidWorkspace {
        /// The rejected path.
        path: String,
        /// Why the path is unusable.
        reason: String,
    },
    /// The store path is a symlink; it is never followed.
    #[error("refusing to use env secret store `{path}`: it is a symbolic link")]
    SymlinkRefused {
        /// Offending path.
        path: String,
    },
    /// The store path exists but is not a regular file.
    #[error("refusing to use env secret store `{path}`: it is not a regular file")]
    NotRegularFile {
        /// Offending path.
        path: String,
    },
    /// The store directory path exists but is not a directory.
    #[error("refusing to use env secret directory `{path}`: it is not a directory")]
    NotDirectory {
        /// Offending path.
        path: String,
    },
    /// The store is corrupt or from an unsupported version. Never silently
    /// wiped; value bytes are never included in the reason.
    #[error(
        "env secret store `{path}` is unreadable or corrupt ({reason}); fix or remove the file — it was not modified"
    )]
    Corrupt {
        /// Store file path.
        path: String,
        /// What is wrong (never contains value bytes).
        reason: String,
    },
    /// An I/O failure while reading or writing the store.
    #[error("env secret store I/O error at `{path}`: {source}")]
    Io {
        /// Offending path.
        path: String,
        /// Underlying OS error.
        #[source]
        source: std::io::Error,
    },
}

/// On-disk record for one secret.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SecretRecord {
    value: String,
    updated_at: i64,
}

impl fmt::Debug for SecretRecord {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SecretRecord")
            .field("value", &"<redacted>")
            .field("updated_at", &self.updated_at)
            .finish()
    }
}

/// On-disk document. `Debug` redacts every value.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SecretsFile {
    version: u32,
    #[serde(default)]
    global: BTreeMap<String, SecretRecord>,
    #[serde(default)]
    projects: BTreeMap<String, BTreeMap<String, SecretRecord>>,
}

impl fmt::Debug for SecretsFile {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let global_names: Vec<&str> = self.global.keys().map(String::as_str).collect();
        let project_names: Vec<(&str, Vec<&str>)> = self
            .projects
            .iter()
            .map(|(workspace, entries)| {
                (
                    workspace.as_str(),
                    entries.keys().map(String::as_str).collect(),
                )
            })
            .collect();
        formatter
            .debug_struct("SecretsFile")
            .field("version", &self.version)
            .field("global", &global_names)
            .field("projects", &project_names)
            .finish()
    }
}

impl SecretsFile {
    fn empty() -> Self {
        Self {
            version: ENV_SECRETS_VERSION,
            global: BTreeMap::new(),
            projects: BTreeMap::new(),
        }
    }
}

/// In-process serialization of store read-modify-write cycles. Reads do not
/// take it (renames are atomic); `set`/`remove` hold it from load to save so
/// two concurrent tool/UI writes cannot lose each other's update.
static STORE_LOCK: Mutex<()> = Mutex::new(());

/// File-backed env-secret store bound to one `secrets.json` path.
#[derive(Debug, Clone)]
pub struct EnvSecretStore {
    path: PathBuf,
}

impl EnvSecretStore {
    /// Create a store bound to an explicit `secrets.json` path.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Create a store at `<data_dir>/secrets.json`.
    pub fn for_data_dir(data_dir: &Path) -> Self {
        Self::new(data_dir.join(SECRETS_FILE_NAME))
    }

    /// Create a store at [`ConfigPaths::secrets_file`].
    pub fn from_paths(paths: &ConfigPaths) -> Self {
        Self::new(paths.secrets_file())
    }

    /// Path of the backing store file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// List metadata for the global scope and the project scope of
    /// `workspace` (global first, then project, each sorted by name).
    ///
    /// Metadata only: name, scope and `updated_at`. No value, length or hash is
    /// ever returned.
    pub fn list(&self, workspace: &Path) -> Result<Vec<EnvSecretMeta>, EnvSecretError> {
        let file = self.load()?;
        let workspace_key = canonical_workspace_key(workspace)?;
        let mut rows = Vec::new();
        for (name, record) in &file.global {
            rows.push(EnvSecretMeta {
                name: name.clone(),
                scope: EnvSecretScope::Global,
                updated_at: record.updated_at,
            });
        }
        if let Some(entries) = file.projects.get(&workspace_key) {
            for (name, record) in entries {
                rows.push(EnvSecretMeta {
                    name: name.clone(),
                    scope: EnvSecretScope::Project,
                    updated_at: record.updated_at,
                });
            }
        }
        Ok(rows)
    }

    /// List only the **global** scope metadata (no workspace needed).
    pub fn list_global(&self) -> Result<Vec<EnvSecretMeta>, EnvSecretError> {
        let file = self.load()?;
        Ok(file
            .global
            .iter()
            .map(|(name, record)| EnvSecretMeta {
                name: name.clone(),
                scope: EnvSecretScope::Global,
                updated_at: record.updated_at,
            })
            .collect())
    }

    /// List only the **project** scope metadata for `workspace`.
    pub fn list_project(&self, workspace: &Path) -> Result<Vec<EnvSecretMeta>, EnvSecretError> {
        let file = self.load()?;
        let workspace_key = canonical_workspace_key(workspace)?;
        Ok(file
            .projects
            .get(&workspace_key)
            .map(|entries| {
                entries
                    .iter()
                    .map(|(name, record)| EnvSecretMeta {
                        name: name.clone(),
                        scope: EnvSecretScope::Project,
                        updated_at: record.updated_at,
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    /// Create or rotate (set) one secret. Rotating an existing name in the
    /// same scope replaces its value and `updated_at`.
    ///
    /// `workspace` is only consulted for [`EnvSecretScope::Project`]; a global
    /// secret does not require an existing workspace.
    pub fn set(
        &self,
        workspace: &Path,
        name: &str,
        value: &str,
        scope: EnvSecretScope,
    ) -> Result<EnvSecretMeta, EnvSecretError> {
        validate_env_secret_name(name)?;
        validate_env_secret_value(name, value)?;
        let workspace_key = match scope {
            EnvSecretScope::Project => Some(canonical_workspace_key(workspace)?),
            EnvSecretScope::Global => None,
        };
        let _guard = store_lock();
        let mut file = self.load()?;
        let now = opencode_core::now_millis();
        let record = SecretRecord {
            value: value.to_owned(),
            updated_at: now,
        };
        match scope {
            EnvSecretScope::Global => {
                if !file.global.contains_key(name) && file.global.len() >= MAX_ENV_SECRETS_PER_SCOPE
                {
                    return Err(EnvSecretError::TooMany {
                        scope: "global".to_owned(),
                        limit: MAX_ENV_SECRETS_PER_SCOPE,
                    });
                }
                file.global.insert(name.to_owned(), record);
            }
            EnvSecretScope::Project => {
                let key = workspace_key.unwrap_or_default();
                let entries = file.projects.entry(key).or_default();
                if !entries.contains_key(name) && entries.len() >= MAX_ENV_SECRETS_PER_SCOPE {
                    return Err(EnvSecretError::TooMany {
                        scope: "project".to_owned(),
                        limit: MAX_ENV_SECRETS_PER_SCOPE,
                    });
                }
                entries.insert(name.to_owned(), record);
            }
        }
        self.save(&file)?;
        Ok(EnvSecretMeta {
            name: name.to_owned(),
            scope,
            updated_at: now,
        })
    }

    /// Remove one secret from a scope. Returns `true` when an entry was
    /// removed and the store was rewritten; removing a missing name is an
    /// idempotent `Ok(false)`.
    pub fn remove(
        &self,
        workspace: &Path,
        name: &str,
        scope: EnvSecretScope,
    ) -> Result<bool, EnvSecretError> {
        validate_env_secret_name(name)?;
        let workspace_key = match scope {
            EnvSecretScope::Project => Some(canonical_workspace_key(workspace)?),
            EnvSecretScope::Global => None,
        };
        let _guard = store_lock();
        let mut file = self.load()?;
        let removed = match scope {
            EnvSecretScope::Global => file.global.remove(name).is_some(),
            EnvSecretScope::Project => {
                let key = workspace_key.unwrap_or_default();
                let removed = file
                    .projects
                    .get_mut(&key)
                    .and_then(|entries| entries.remove(name))
                    .is_some();
                if file
                    .projects
                    .get(&key)
                    .is_some_and(|entries| entries.is_empty())
                {
                    file.projects.remove(&key);
                }
                removed
            }
        };
        if removed {
            self.save(&file)?;
        }
        Ok(removed)
    }

    /// Internal resolver for shell injection: the effective environment map for
    /// `workspace` — every global secret, with project secrets overriding the
    /// same name.
    ///
    /// Callers must never log, serialize to the model or return this map over
    /// IPC. It exists for the shell-injection path and the redaction snapshot.
    pub fn resolve(&self, workspace: &Path) -> Result<BTreeMap<String, String>, EnvSecretError> {
        let file = self.load()?;
        let workspace_key = canonical_workspace_key(workspace)?;
        let mut resolved: BTreeMap<String, String> = file
            .global
            .iter()
            .map(|(name, record)| (name.clone(), record.value.clone()))
            .collect();
        if let Some(entries) = file.projects.get(&workspace_key) {
            for (name, record) in entries {
                resolved.insert(name.clone(), record.value.clone());
            }
        }
        Ok(resolved)
    }

    /// The values that must be redacted from model-facing output for
    /// `workspace`: the global scope plus the project scope, **including**
    /// global values that the project overrides (the overridden global value
    /// can still be printed by a command that read the environment before the
    /// override took effect).
    pub fn redaction_values(&self, workspace: &Path) -> Result<Vec<String>, EnvSecretError> {
        Self::projected_values(workspace, self.load()?)
    }

    /// Inspect already bounded, non-following input without invoking the
    /// normal store read's best-effort permission repair.
    pub(crate) fn inspection_values(
        &self,
        workspace: &Path,
        text: &str,
    ) -> Result<Vec<String>, EnvSecretError> {
        Self::projected_values(workspace, self.parse(text)?)
    }

    fn projected_values(
        workspace: &Path,
        file: SecretsFile,
    ) -> Result<Vec<String>, EnvSecretError> {
        let workspace_key = canonical_workspace_key(workspace)?;
        Ok(file.redactions_for(&workspace_key, cfg!(windows)))
    }

    /// Read and validate the store document. A missing file is an empty store.
    fn load(&self) -> Result<SecretsFile, EnvSecretError> {
        let metadata = match fs::symlink_metadata(&self.path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(SecretsFile::empty());
            }
            Err(source) => return Err(self.io_error(source)),
        };
        if metadata.file_type().is_symlink() {
            return Err(EnvSecretError::SymlinkRefused {
                path: self.path.display().to_string(),
            });
        }
        if !metadata.is_file() {
            return Err(EnvSecretError::NotRegularFile {
                path: self.path.display().to_string(),
            });
        }
        let mut options = OpenOptions::new();
        options.read(true);
        // The symlink/non-regular checks above run on `symlink_metadata`
        // before the open; the store lives in a `0700` directory owned by the
        // user, so a swap between check and open requires same-user access.
        let mut file = options
            .open(&self.path)
            .map_err(|source| self.io_error(source))?;
        // Best-effort tighten a loosened file after opening (never fails the
        // read; newly written stores are always 0600).
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if metadata.permissions().mode() & 0o077 != 0 {
                let _ = fs::set_permissions(&self.path, fs::Permissions::from_mode(0o600));
            }
        }
        let mut text = String::new();
        file.read_to_string(&mut text)
            .map_err(|source| self.io_error(source))?;
        self.parse(&text)
    }

    fn parse(&self, text: &str) -> Result<SecretsFile, EnvSecretError> {
        let document: SecretsFile =
            serde_json::from_str(text).map_err(|error| EnvSecretError::Corrupt {
                path: self.path.display().to_string(),
                reason: format!("invalid JSON: {error}"),
            })?;
        if document.version != ENV_SECRETS_VERSION {
            return Err(EnvSecretError::Corrupt {
                path: self.path.display().to_string(),
                reason: format!(
                    "unsupported store version {} (expected {ENV_SECRETS_VERSION})",
                    document.version
                ),
            });
        }
        for (name, record) in &document.global {
            validate_stored_entry(name, record).map_err(|reason| EnvSecretError::Corrupt {
                path: self.path.display().to_string(),
                reason,
            })?;
        }
        for (workspace, entries) in &document.projects {
            if workspace.is_empty() {
                return Err(EnvSecretError::Corrupt {
                    path: self.path.display().to_string(),
                    reason: "project scope has an empty workspace key".to_owned(),
                });
            }
            for (name, record) in entries {
                validate_stored_entry(name, record).map_err(|reason| EnvSecretError::Corrupt {
                    path: self.path.display().to_string(),
                    reason: format!("project `{workspace}`: {reason}"),
                })?;
            }
        }
        Ok(document)
    }

    /// Serialize and atomically replace the store file.
    fn save(&self, document: &SecretsFile) -> Result<(), EnvSecretError> {
        let parent = self
            .path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        ensure_private_dir(&parent)?;
        // Refuse to replace a symlink, directory or other non-regular target.
        match fs::symlink_metadata(&self.path) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() {
                    return Err(EnvSecretError::SymlinkRefused {
                        path: self.path.display().to_string(),
                    });
                }
                if !metadata.is_file() {
                    return Err(EnvSecretError::NotRegularFile {
                        path: self.path.display().to_string(),
                    });
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(source) => return Err(self.io_error(source)),
        }
        let mut bytes =
            serde_json::to_vec_pretty(document).map_err(|error| EnvSecretError::Corrupt {
                path: self.path.display().to_string(),
                reason: format!("could not serialize store: {error}"),
            })?;
        bytes.push(b'\n');
        let file_name = self
            .path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| SECRETS_FILE_NAME.to_owned());
        let temporary = self
            .path
            .with_file_name(format!(".{file_name}.tmp-{}", uuid::Uuid::new_v4()));
        let result = write_temporary_and_rename(&temporary, &self.path, &bytes);
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        result
    }

    fn io_error(&self, source: std::io::Error) -> EnvSecretError {
        EnvSecretError::Io {
            path: self.path.display().to_string(),
            source,
        }
    }
}

fn store_lock() -> std::sync::MutexGuard<'static, ()> {
    STORE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl SecretsFile {
    fn redactions_for(&self, key: &str, windows: bool) -> Vec<String> {
        let mut values: Vec<_> = self.global.values().map(|row| row.value.clone()).collect();
        let mut include = |scope: &str| {
            if let Some(entries) = self.projects.get(scope) {
                values.extend(entries.values().map(|row| row.value.clone()));
            }
        };
        include(key);
        // Windows canonicalization normally returns a verbatim path. CLI
        // workspaces and older local data can use its ordinary spelling.
        // Hide both sets of values, including overrides of the same name.
        // Never use an alternate key for resolving, editing or listing.
        if windows {
            if let Some(path) = key.strip_prefix("//?/") {
                if let Some(unc) = path.strip_prefix("UNC/") {
                    if unc.split_once('/').is_some_and(|(host, share)| {
                        !host.is_empty() && !share.is_empty() && !share.starts_with('/')
                    }) {
                        include(&format!("//{unc}"));
                    }
                } else if matches!(path.as_bytes(), [letter, b':', b'/', ..] if letter.is_ascii_alphabetic())
                {
                    include(path);
                }
            }
        }
        values
    }
}

/// Canonical, normalized project-scope key for `workspace`.
fn canonical_workspace_key(workspace: &Path) -> Result<String, EnvSecretError> {
    let canonical =
        fs::canonicalize(workspace).map_err(|error| EnvSecretError::InvalidWorkspace {
            path: workspace.display().to_string(),
            reason: error.to_string(),
        })?;
    if !canonical.is_dir() {
        return Err(EnvSecretError::InvalidWorkspace {
            path: workspace.display().to_string(),
            reason: "not a directory".to_owned(),
        });
    }
    Ok(opencode_core::normalize_path(&canonical))
}

/// Validate a stored entry while loading the file. Returns a reason string
/// that never includes value bytes.
fn validate_stored_entry(name: &str, record: &SecretRecord) -> Result<(), String> {
    if let Err(error) = validate_env_secret_name(name) {
        return Err(format!("invalid entry name: {error}"));
    }
    validate_env_secret_value(name, &record.value).map_err(|error| error.to_string())
}

/// Whether `name` is a reserved/dangerous environment variable name.
pub fn is_reserved_env_secret_name(name: &str) -> bool {
    RESERVED_ENV_SECRET_NAMES.contains(&name)
        || RESERVED_ENV_SECRET_PREFIXES
            .iter()
            .any(|prefix| name.starts_with(prefix))
}

/// Validate a secret name: uppercase POSIX identifier, at most 64 bytes, and
/// not reserved. Error messages contain the name only (never a value).
pub fn validate_env_secret_name(name: &str) -> Result<(), EnvSecretError> {
    let valid = {
        let mut bytes = name.bytes();
        match bytes.next() {
            Some(first) if first.is_ascii_uppercase() => {
                name.len() <= MAX_ENV_SECRET_NAME_LEN
                    && bytes.all(|byte| {
                        byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_'
                    })
            }
            _ => false,
        }
    };
    if !valid {
        return Err(EnvSecretError::InvalidName {
            name: name.to_owned(),
        });
    }
    if is_reserved_env_secret_name(name) {
        let suggestion = if name.starts_with("LD_") || name.starts_with("DYLD_") {
            "APP_LD_PRELOAD"
        } else if name.starts_with("OPENCODE_") {
            "OPENCODE_APP_TOKEN"
        } else if name.starts_with("TRUONGCODE_") {
            "TRUONGCODE_APP_TOKEN"
        } else if name.starts_with("XDG_") {
            "XDG_APP_SETTING"
        } else {
            "APP_API_KEY"
        };
        return Err(EnvSecretError::ReservedName {
            name: name.to_owned(),
            suggestion,
        });
    }
    Ok(())
}

/// Validate a secret value: non-empty, not all whitespace, at most 16 KiB, no
/// NUL. The value is preserved exactly (never trimmed). Error text never
/// contains value bytes.
pub fn validate_env_secret_value(name: &str, value: &str) -> Result<(), EnvSecretError> {
    let invalid = |reason: &str| EnvSecretError::InvalidValue {
        name: name.to_owned(),
        reason: reason.to_owned(),
    };
    if value.is_empty() {
        return Err(invalid("value must not be empty"));
    }
    if value.trim().is_empty() {
        return Err(invalid("value must not be only whitespace"));
    }
    if value.len() > MAX_ENV_SECRET_VALUE_BYTES {
        return Err(invalid("value is too large (max 16 KiB)"));
    }
    if value.contains('\0') {
        return Err(invalid("value must not contain a NUL byte"));
    }
    Ok(())
}

/// Create `dir` (and parents) owner-only (`0700`); refuse a symlink or
/// non-directory at the final component. The data root's own parents are
/// trusted (same policy as `auth.toml`).
fn ensure_private_dir(dir: &Path) -> Result<(), EnvSecretError> {
    let display = || dir.display().to_string();
    match fs::symlink_metadata(dir) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() {
                return Err(EnvSecretError::SymlinkRefused { path: display() });
            }
            if !metadata.is_dir() {
                return Err(EnvSecretError::NotDirectory { path: display() });
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder.create(dir).map_err(|source| EnvSecretError::Io {
                path: display(),
                source,
            })?;
            let created = fs::symlink_metadata(dir).map_err(|source| EnvSecretError::Io {
                path: display(),
                source,
            })?;
            if created.file_type().is_symlink() {
                return Err(EnvSecretError::SymlinkRefused { path: display() });
            }
            if !created.is_dir() {
                return Err(EnvSecretError::NotDirectory { path: display() });
            }
        }
        Err(source) => {
            return Err(EnvSecretError::Io {
                path: display(),
                source,
            });
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).map_err(|source| {
            EnvSecretError::Io {
                path: display(),
                source,
            }
        })?;
    }
    Ok(())
}

/// Write `bytes` to `temporary` (exclusive create, `0600`, `O_NOFOLLOW`),
/// fsync it, rename it over `target`, then fsync the directory best-effort.
fn write_temporary_and_rename(
    temporary: &Path,
    target: &Path,
    bytes: &[u8],
) -> Result<(), EnvSecretError> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(temporary)
        .map_err(|source| EnvSecretError::Io {
            path: temporary.display().to_string(),
            source,
        })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|source| EnvSecretError::Io {
                path: temporary.display().to_string(),
                source,
            })?;
    }
    file.write_all(bytes).map_err(|source| EnvSecretError::Io {
        path: temporary.display().to_string(),
        source,
    })?;
    file.sync_all().map_err(|source| EnvSecretError::Io {
        path: temporary.display().to_string(),
        source,
    })?;
    drop(file);
    fs::rename(temporary, target).map_err(|source| EnvSecretError::Io {
        path: target.display().to_string(),
        source,
    })?;
    // Best-effort directory fsync so the rename itself is durable.
    if let Some(parent) = target
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        if let Ok(directory) = File::open(parent) {
            let _ = directory.sync_all();
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn setup() -> (TempDir, PathBuf, EnvSecretStore) {
        let temp = TempDir::new().expect("temp dir");
        let workspace = temp.path().join("workspace");
        fs::create_dir_all(&workspace).expect("workspace");
        let store = EnvSecretStore::for_data_dir(&temp.path().join("data"));
        (temp, workspace, store)
    }

    #[test]
    fn set_list_resolve_and_remove_round_trip() {
        let (_temp, workspace, store) = setup();
        assert!(store.list(&workspace).expect("list").is_empty());
        assert!(store.resolve(&workspace).expect("resolve").is_empty());

        let meta = store
            .set(
                &workspace,
                "DEPLOY_TOKEN",
                "tok-123456",
                EnvSecretScope::Project,
            )
            .expect("set project");
        assert_eq!(meta.name, "DEPLOY_TOKEN");
        assert_eq!(meta.scope, EnvSecretScope::Project);
        assert!(meta.updated_at > 0);

        let global = store
            .set(
                &workspace,
                "GLOBAL_API_KEY",
                "global-123456",
                EnvSecretScope::Global,
            )
            .expect("set global");
        assert_eq!(global.scope, EnvSecretScope::Global);

        let listed = store.list(&workspace).expect("list");
        assert_eq!(
            listed
                .iter()
                .map(|row| (row.name.as_str(), row.scope))
                .collect::<Vec<_>>(),
            vec![
                ("GLOBAL_API_KEY", EnvSecretScope::Global),
                ("DEPLOY_TOKEN", EnvSecretScope::Project),
            ]
        );

        let resolved = store.resolve(&workspace).expect("resolve");
        assert_eq!(
            resolved.get("DEPLOY_TOKEN").map(String::as_str),
            Some("tok-123456")
        );
        assert_eq!(
            resolved.get("GLOBAL_API_KEY").map(String::as_str),
            Some("global-123456")
        );

        assert!(store
            .remove(&workspace, "DEPLOY_TOKEN", EnvSecretScope::Project)
            .expect("remove"));
        assert!(!store
            .remove(&workspace, "DEPLOY_TOKEN", EnvSecretScope::Project)
            .expect("idempotent remove"));
        let resolved = store.resolve(&workspace).expect("resolve after remove");
        assert!(!resolved.contains_key("DEPLOY_TOKEN"));
        assert_eq!(
            resolved.get("GLOBAL_API_KEY").map(String::as_str),
            Some("global-123456")
        );
    }

    #[test]
    fn windows_project_redaction_includes_ordinary_and_verbatim_keys_without_merging_other_workspaces(
    ) {
        let scope = |value: &str| {
            BTreeMap::from([(
                "LOCAL_DEPLOY".to_owned(),
                SecretRecord {
                    value: value.to_owned(),
                    updated_at: 1,
                },
            )])
        };
        for (canonical, ordinary) in [
            ("//?/C:/Users/Lab/test", "C:/Users/Lab/test"),
            ("//?/D:/", "D:/"),
            ("//?/UNC/files/share/猫", "//files/share/猫"),
        ] {
            let mut file = SecretsFile::empty();
            file.global = scope("global");
            file.projects.insert(canonical.into(), scope("exact"));
            file.projects.insert(ordinary.into(), scope("display"));
            file.projects
                .insert(format!("{ordinary}-other"), scope("unrelated"));
            assert_eq!(
                file.redactions_for(canonical, true),
                ["global", "exact", "display"]
            );
            assert_eq!(file.redactions_for(canonical, false), ["global", "exact"]);
            file.projects.remove(canonical);
            assert_eq!(file.redactions_for(canonical, true), ["global", "display"]);
            assert_eq!(file.redactions_for(ordinary, true), ["global", "display"]);
        }
        for (canonical, unrelated) in [
            ("//?/Volume{test}/file", "Volume{test}/file"),
            ("//?/GLOBALROOT/Device/Foo", "GLOBALROOT/Device/Foo"),
            ("//?/UNC//share", "///share"),
            ("//?/C:relative", "C:relative"),
            ("//./C:/lab", "C:/lab"),
        ] {
            let mut file = SecretsFile::empty();
            file.projects.insert(unrelated.into(), scope("other"));
            assert!(file.redactions_for(canonical, true).is_empty());
        }
    }

    #[cfg(windows)]
    #[test]
    fn ordinary_project_spelling_is_redaction_only_and_cannot_supply_a_child_environment() {
        let (_temp, workspace, store) = setup();
        let canonical = canonical_workspace_key(&workspace).unwrap();
        let display = canonical.strip_prefix("//?/").unwrap();
        let contents = serde_json::json!({
            "version":1,
            "projects":{(display): {"OTHER_LABEL":{"value":"display-fixture","updated_at":1}}}
        })
        .to_string();
        std::fs::create_dir_all(store.path().parent().unwrap()).unwrap();
        std::fs::write(store.path(), &contents).unwrap();
        assert_eq!(
            store.inspection_values(&workspace, &contents).unwrap(),
            ["display-fixture"]
        );
        assert_eq!(
            store.redaction_values(&workspace).unwrap(),
            ["display-fixture"]
        );
        assert!(store.resolve(&workspace).unwrap().is_empty());
        assert!(store.list_project(&workspace).unwrap().is_empty());
        assert!(!store
            .remove(&workspace, "OTHER_LABEL", EnvSecretScope::Project)
            .unwrap());
        assert_eq!(std::fs::read_to_string(store.path()).unwrap(), contents);
    }

    #[test]
    fn project_overrides_global_but_both_are_redacted() {
        let (_temp, workspace, store) = setup();
        store
            .set(
                &workspace,
                "SHARED_KEY",
                "global-value-1",
                EnvSecretScope::Global,
            )
            .expect("global");
        store
            .set(
                &workspace,
                "SHARED_KEY",
                "project-value-1",
                EnvSecretScope::Project,
            )
            .expect("project");
        let resolved = store.resolve(&workspace).expect("resolve");
        assert_eq!(
            resolved.get("SHARED_KEY").map(String::as_str),
            Some("project-value-1")
        );
        let values = store
            .redaction_values(&workspace)
            .expect("redaction values");
        assert!(values.contains(&"global-value-1".to_owned()));
        assert!(values.contains(&"project-value-1".to_owned()));
        // Both metadata rows are listed; the project one shadows the global one.
        let rows = store.list(&workspace).expect("list");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].scope, EnvSecretScope::Global);
        assert_eq!(rows[1].scope, EnvSecretScope::Project);
    }

    #[test]
    fn workspace_isolation_keeps_project_secrets_apart_but_shares_global() {
        let (temp, workspace_a, store) = setup();
        let workspace_b = temp.path().join("workspace-b");
        fs::create_dir_all(&workspace_b).expect("workspace b");
        store
            .set(
                &workspace_a,
                "A_ONLY_TOKEN",
                "a-secret-123456",
                EnvSecretScope::Project,
            )
            .expect("a project");
        store
            .set(
                &workspace_b,
                "B_ONLY_TOKEN",
                "b-secret-123456",
                EnvSecretScope::Project,
            )
            .expect("b project");
        store
            .set(
                &workspace_a,
                "SHARED_GLOBAL",
                "global-secret-1",
                EnvSecretScope::Global,
            )
            .expect("global");

        let a = store.resolve(&workspace_a).expect("resolve a");
        let b = store.resolve(&workspace_b).expect("resolve b");
        assert!(a.contains_key("A_ONLY_TOKEN"));
        assert!(!a.contains_key("B_ONLY_TOKEN"));
        assert!(b.contains_key("B_ONLY_TOKEN"));
        assert!(!b.contains_key("A_ONLY_TOKEN"));
        assert!(a.contains_key("SHARED_GLOBAL"));
        assert!(b.contains_key("SHARED_GLOBAL"));

        let a_meta = store.list(&workspace_a).expect("list a");
        assert_eq!(
            a_meta
                .iter()
                .map(|row| row.name.as_str())
                .collect::<Vec<_>>(),
            vec!["SHARED_GLOBAL", "A_ONLY_TOKEN"]
        );
        let b_meta = store.list(&workspace_b).expect("list b");
        assert_eq!(
            b_meta
                .iter()
                .map(|row| row.name.as_str())
                .collect::<Vec<_>>(),
            vec!["SHARED_GLOBAL", "B_ONLY_TOKEN"]
        );
    }

    #[test]
    fn symlinked_or_dotted_workspace_spellings_share_one_bucket() {
        let (_temp, workspace, store) = setup();
        store
            .set(
                &workspace,
                "PROJECT_TOKEN",
                "project-secret-1",
                EnvSecretScope::Project,
            )
            .expect("set");
        let dotted = workspace.join("sub").join("..");
        fs::create_dir_all(workspace.join("sub")).expect("sub");
        #[cfg(unix)]
        {
            let link = _temp.path().join("workspace-link");
            std::os::unix::fs::symlink(&workspace, &link).expect("symlink");
            let via_link = store.resolve(&link).expect("resolve via link");
            assert_eq!(
                via_link.get("PROJECT_TOKEN").map(String::as_str),
                Some("project-secret-1")
            );
            assert_eq!(store.list(&link).expect("list via link").len(), 1);
        }
        let via_dotted = store.resolve(&dotted).expect("resolve dotted");
        assert_eq!(
            via_dotted.get("PROJECT_TOKEN").map(String::as_str),
            Some("project-secret-1")
        );
    }

    #[test]
    fn rotating_updates_value_and_timestamp_without_duplicating_rows() {
        let (_temp, workspace, store) = setup();
        let first = store
            .set(
                &workspace,
                "ROTATE_ME",
                "first-secret-1",
                EnvSecretScope::Project,
            )
            .expect("first");
        let second = store
            .set(
                &workspace,
                "ROTATE_ME",
                "second-secret-2",
                EnvSecretScope::Project,
            )
            .expect("second");
        assert!(second.updated_at >= first.updated_at);
        assert_eq!(store.list(&workspace).expect("list").len(), 1);
        assert_eq!(
            store
                .resolve(&workspace)
                .expect("resolve")
                .get("ROTATE_ME")
                .map(String::as_str),
            Some("second-secret-2")
        );
        let raw = fs::read_to_string(store.path()).expect("read store");
        assert!(!raw.contains("first-secret-1"));
        assert!(raw.contains("second-secret-2"));
    }

    #[test]
    fn rejects_invalid_names() {
        let (_temp, workspace, store) = setup();
        for name in [
            "",
            "lowercase",
            "1LEADING_DIGIT",
            "HAS-DASH",
            "HAS SPACE",
            "HAS.DOT",
            "LOWER_api_KEY",
            &"A".repeat(MAX_ENV_SECRET_NAME_LEN + 1),
        ] {
            let error = store
                .set(&workspace, name, "valid-secret-1", EnvSecretScope::Project)
                .expect_err("invalid name must fail");
            assert!(
                matches!(error, EnvSecretError::InvalidName { .. }),
                "name {name:?} gave {error:?}"
            );
        }
        // Exactly 64 characters is accepted.
        let longest = format!("A{}", "B".repeat(MAX_ENV_SECRET_NAME_LEN - 1));
        assert!(store
            .set(
                &workspace,
                &longest,
                "valid-secret-1",
                EnvSecretScope::Global
            )
            .is_ok());
    }

    #[test]
    fn rejects_reserved_names_but_allows_api_keys_and_tokens() {
        let (_temp, workspace, store) = setup();
        for name in [
            "PATH",
            "HOME",
            "SHELL",
            "USER",
            "LOGNAME",
            "PWD",
            "OLDPWD",
            "IFS",
            "ENV",
            "BASH_ENV",
            "PROMPT_COMMAND",
            "LD_PRELOAD",
            "LD_LIBRARY_PATH",
            "DYLD_INSERT_LIBRARIES",
            "DYLD_LIBRARY_PATH",
            "NODE_OPTIONS",
            "PYTHONSTARTUP",
            "TMPDIR",
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
            "OPENCODE_SESSION_ID",
            "OPENCODE_PASSWORD",
            "TRUONGCODE_ANYTHING",
            "BASH_FUNC_ECHO",
        ] {
            let error = store
                .set(&workspace, name, "valid-secret-1", EnvSecretScope::Project)
                .expect_err("reserved name must fail");
            assert!(
                matches!(error, EnvSecretError::ReservedName { .. }),
                "name {name} gave {error:?}"
            );
        }
        for name in [
            "ELEVENLABS_API_KEY",
            "DEPLOY_TOKEN",
            "MY_SECRET",
            "DB_PASSWORD",
            "OPENAI_API_KEY",
            "ANTHROPIC_API_KEY",
            "CUSTOM_API_KEY",
            "NPM_TOKEN",
        ] {
            assert!(
                store
                    .set(&workspace, name, "valid-secret-1", EnvSecretScope::Project)
                    .is_ok(),
                "ordinary name {name} must be allowed"
            );
        }
    }

    #[test]
    fn rejects_invalid_values_and_preserves_exact_bytes() {
        let (_temp, workspace, store) = setup();
        for value in [
            "",
            "   ",
            "\t\n ",
            &"x".repeat(MAX_ENV_SECRET_VALUE_BYTES + 1),
        ] {
            let error = store
                .set(&workspace, "VALUE_CHECK", value, EnvSecretScope::Project)
                .expect_err("invalid value must fail");
            assert!(matches!(error, EnvSecretError::InvalidValue { .. }));
            // The error must never echo the value.
            assert!(!error.to_string().contains(value) || value.trim().is_empty());
        }
        let nul = store
            .set(
                &workspace,
                "VALUE_CHECK",
                "has\0nul",
                EnvSecretScope::Project,
            )
            .expect_err("NUL must fail");
        assert!(matches!(nul, EnvSecretError::InvalidValue { .. }));

        // Exact 16 KiB is accepted; surrounding whitespace and newlines are preserved.
        let exact = "z".repeat(MAX_ENV_SECRET_VALUE_BYTES);
        assert!(store
            .set(&workspace, "EXACT_MAX", &exact, EnvSecretScope::Project)
            .is_ok());
        let padded = "  padded value with\nnewline  ";
        assert!(store
            .set(&workspace, "PADDED", padded, EnvSecretScope::Project)
            .is_ok());
        assert_eq!(
            store
                .resolve(&workspace)
                .expect("resolve")
                .get("PADDED")
                .map(String::as_str),
            Some(padded)
        );
    }

    #[test]
    fn enforces_the_per_scope_cap_of_100() {
        let (_temp, workspace, store) = setup();
        for index in 0..MAX_ENV_SECRETS_PER_SCOPE {
            store
                .set(
                    &workspace,
                    &format!("CAP_SECRET_{index}"),
                    &format!("value-{index:04}-secret"),
                    EnvSecretScope::Global,
                )
                .expect("within cap");
        }
        let error = store
            .set(
                &workspace,
                "CAP_SECRET_OVERFLOW",
                "extra-secret-1",
                EnvSecretScope::Global,
            )
            .expect_err("cap must be enforced");
        assert!(matches!(error, EnvSecretError::TooMany { limit: 100, .. }));
        // Rotating an existing name still works at the cap.
        assert!(store
            .set(
                &workspace,
                "CAP_SECRET_0",
                "rotated-secret-1",
                EnvSecretScope::Global
            )
            .is_ok());
        // Project scope has its own budget.
        for index in 0..MAX_ENV_SECRETS_PER_SCOPE {
            store
                .set(
                    &workspace,
                    &format!("PROJECT_CAP_{index}"),
                    &format!("value-{index:04}-secret"),
                    EnvSecretScope::Project,
                )
                .expect("project within cap");
        }
        assert!(matches!(
            store
                .set(
                    &workspace,
                    "PROJECT_CAP_OVERFLOW",
                    "extra-secret-1",
                    EnvSecretScope::Project
                )
                .expect_err("project cap"),
            EnvSecretError::TooMany { .. }
        ));
    }

    #[test]
    fn list_returns_metadata_only_never_values_or_lengths() {
        let (_temp, workspace, store) = setup();
        let value = "super-unique-secret-value-987654321";
        store
            .set(
                &workspace,
                "META_ONLY_TOKEN",
                value,
                EnvSecretScope::Project,
            )
            .expect("set");
        let listed = store.list(&workspace).expect("list");
        let serialized = serde_json::to_string(&listed).expect("serialize");
        assert!(!serialized.contains(value));
        let debug = format!("{listed:?}");
        assert!(!debug.contains(value));
        // Every field of the metadata is name/scope/updated_at.
        let json: serde_json::Value = serde_json::to_value(&listed).expect("json");
        let object = json[0].as_object().expect("object");
        let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, vec!["name", "scope", "updated_at"]);
    }

    #[test]
    fn debug_output_never_contains_secret_values() {
        let (_temp, workspace, store) = setup();
        let value = "debug-must-not-show-this-123";
        store
            .set(&workspace, "DEBUG_TOKEN", value, EnvSecretScope::Project)
            .expect("set");
        store
            .set(&workspace, "DEBUG_GLOBAL", value, EnvSecretScope::Global)
            .expect("set global");
        let file = store.load().expect("load");
        let debug = format!("{file:?}");
        assert!(!debug.contains(value), "Debug leaked a secret: {debug}");
        let store_debug = format!("{store:?}");
        assert!(!store_debug.contains(value));
        let error_text = store
            .set(&workspace, "BAD NAME", value, EnvSecretScope::Project)
            .expect_err("bad name")
            .to_string();
        assert!(!error_text.contains(value));
        let error_text = store
            .set(
                &workspace,
                "GOOD_NAME",
                &format!("{value}\0"),
                EnvSecretScope::Project,
            )
            .expect_err("nul value")
            .to_string();
        assert!(!error_text.contains(value));
    }

    #[cfg(unix)]
    #[test]
    fn creates_private_directory_and_0600_file() {
        use std::os::unix::fs::PermissionsExt;
        let (temp, workspace, store) = setup();
        store
            .set(
                &workspace,
                "PERM_TOKEN",
                "perm-secret-123",
                EnvSecretScope::Project,
            )
            .expect("set");
        let file_mode = fs::metadata(store.path())
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(file_mode, 0o600, "store file mode");
        let dir_mode = fs::metadata(store.path().parent().expect("parent"))
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dir_mode, 0o700, "data directory mode");
        // Rotation rewrites through a temp file and keeps 0600.
        store
            .set(
                &workspace,
                "PERM_TOKEN",
                "rotated-secret-456",
                EnvSecretScope::Project,
            )
            .expect("rotate");
        let file_mode = fs::metadata(store.path())
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(file_mode, 0o600);
        // A loosened file is tightened again on access.
        fs::set_permissions(store.path(), fs::Permissions::from_mode(0o644)).expect("loosen");
        let _ = store.list(&workspace).expect("list");
        let file_mode = fs::metadata(store.path())
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(file_mode, 0o600);
        // No temp files left behind.
        let names: Vec<String> = fs::read_dir(temp.path().join("data"))
            .expect("read dir")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(names, vec!["secrets.json".to_owned()]);
    }

    #[cfg(unix)]
    #[test]
    fn refuses_a_symlinked_store_file_and_symlinked_data_dir() {
        let (temp, workspace, store) = setup();
        let data_dir = temp.path().join("data");
        fs::create_dir_all(&data_dir).expect("data dir");
        let target = temp.path().join("target.json");
        fs::write(&target, "{}").expect("target");
        std::os::unix::fs::symlink(&target, store.path()).expect("symlink store");
        let error = store
            .set(
                &workspace,
                "SYMLINK_TOKEN",
                "symlink-secret-1",
                EnvSecretScope::Project,
            )
            .expect_err("symlink refused");
        assert!(
            matches!(error, EnvSecretError::SymlinkRefused { .. }),
            "{error:?}"
        );
        let error = store.list(&workspace).expect_err("list refuses symlink");
        assert!(
            matches!(error, EnvSecretError::SymlinkRefused { .. }),
            "{error:?}"
        );
        // The symlink target was not written through.
        assert_eq!(fs::read_to_string(&target).expect("target"), "{}");

        // A symlinked data directory is refused as well.
        let other = temp.path().join("real-data");
        fs::create_dir_all(&other).expect("real data");
        let linked = temp.path().join("linked-data");
        std::os::unix::fs::symlink(&other, &linked).expect("symlink dir");
        let via_link = EnvSecretStore::for_data_dir(&linked);
        let error = via_link
            .set(
                &workspace,
                "DIR_TOKEN",
                "dir-secret-1234",
                EnvSecretScope::Project,
            )
            .expect_err("symlinked dir refused");
        assert!(
            matches!(error, EnvSecretError::SymlinkRefused { .. }),
            "{error:?}"
        );
        assert!(!other.join("secrets.json").exists());
    }

    #[test]
    fn refuses_a_directory_or_non_regular_store() {
        let (temp, workspace, store) = setup();
        fs::create_dir_all(store.path()).expect("store as dir");
        let error = store.list(&workspace).expect_err("directory refused");
        assert!(
            matches!(error, EnvSecretError::NotRegularFile { .. }),
            "{error:?}"
        );
        let error = store
            .set(
                &workspace,
                "DIR_TOKEN",
                "dir-secret-1234",
                EnvSecretScope::Project,
            )
            .expect_err("directory refused on write");
        assert!(
            matches!(error, EnvSecretError::NotRegularFile { .. }),
            "{error:?}"
        );
        assert!(temp.path().join("data").is_dir());
    }

    #[test]
    fn corrupt_stores_return_clean_errors_and_are_never_wiped() {
        let (temp, workspace, store) = setup();
        let data_dir = temp.path().join("data");
        fs::create_dir_all(&data_dir).expect("data dir");
        for (label, contents) in [
            ("not-json", "{not json at all"),
            (
                "wrong-version",
                r#"{"version":2,"global":{},"projects":{}}"#,
            ),
            ("bad-shape", r#"{"version":1,"global":[],"projects":{}}"#),
            (
                "bad-name",
                r#"{"version":1,"global":{"lowercase":{"value":"valid-secret-1","updated_at":1}},"projects":{}}"#,
            ),
            (
                "reserved-name",
                r#"{"version":1,"global":{"PATH":{"value":"valid-secret-1","updated_at":1}},"projects":{}}"#,
            ),
            (
                "empty-value",
                r#"{"version":1,"global":{"GOOD_NAME":{"value":"","updated_at":1}},"projects":{}}"#,
            ),
            (
                "missing-timestamp",
                r#"{"version":1,"global":{"GOOD_NAME":{"value":"valid-secret-1"}},"projects":{}}"#,
            ),
        ] {
            fs::write(store.path(), contents).expect("write corrupt store");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(store.path(), fs::Permissions::from_mode(0o600))
                    .expect("0600 corrupt");
            }
            let list_error = store.list(&workspace).expect_err("corrupt list must fail");
            assert!(
                matches!(list_error, EnvSecretError::Corrupt { .. }),
                "{label}: {list_error:?}"
            );
            let set_error = store
                .set(
                    &workspace,
                    "GOOD_NAME",
                    "valid-secret-1",
                    EnvSecretScope::Global,
                )
                .expect_err("corrupt set must fail");
            assert!(
                matches!(set_error, EnvSecretError::Corrupt { .. }),
                "{label}: {set_error:?}"
            );
            let resolve_error = store
                .resolve(&workspace)
                .expect_err("corrupt resolve must fail");
            assert!(matches!(resolve_error, EnvSecretError::Corrupt { .. }));
            // The file is untouched: no silent wipe or overwrite.
            assert_eq!(
                fs::read_to_string(store.path()).expect("still there"),
                contents
            );
            // Errors never echo value bytes.
            assert!(!set_error.to_string().contains("valid-secret-1") || label == "empty-value");
        }
    }

    #[test]
    fn corrupt_store_error_does_not_leak_values() {
        let (_temp, workspace, store) = setup();
        let data_dir = store.path().parent().expect("parent").to_path_buf();
        fs::create_dir_all(&data_dir).expect("data dir");
        let contents = r#"{"version":1,"global":{"GOOD_NAME":{"value":"leak-me-not-12345","updated_at":1}},"projects":{"x":{"PATH":{"value":"leak-me-not-12345","updated_at":1}}}}"#;
        fs::write(store.path(), contents).expect("write");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(store.path(), fs::Permissions::from_mode(0o600)).expect("0600");
        }
        let error = store.list(&workspace).expect_err("corrupt");
        assert!(matches!(error, EnvSecretError::Corrupt { .. }));
        assert!(!error.to_string().contains("leak-me-not-12345"));
        assert!(!format!("{error:?}").contains("leak-me-not-12345"));
    }

    #[test]
    fn missing_store_is_empty_and_creates_nothing_until_first_write() {
        let (temp, workspace, store) = setup();
        assert!(store.list(&workspace).expect("list").is_empty());
        assert!(store.resolve(&workspace).expect("resolve").is_empty());
        assert!(store
            .redaction_values(&workspace)
            .expect("values")
            .is_empty());
        assert!(!temp.path().join("data").exists());
    }

    #[test]
    fn global_set_works_without_an_existing_workspace_but_project_does_not() {
        let (temp, _workspace, store) = setup();
        let missing = temp.path().join("does-not-exist");
        assert!(store
            .set(
                &missing,
                "GLOBAL_OK",
                "global-secret-1",
                EnvSecretScope::Global
            )
            .is_ok());
        let error = store
            .set(
                &missing,
                "PROJECT_NO",
                "project-secret-1",
                EnvSecretScope::Project,
            )
            .expect_err("missing workspace");
        assert!(matches!(error, EnvSecretError::InvalidWorkspace { .. }));
        // A file is not a workspace directory either.
        let file = temp.path().join("a-file");
        fs::write(&file, "x").expect("file");
        let error = store
            .set(
                &file,
                "PROJECT_NO",
                "project-secret-1",
                EnvSecretScope::Project,
            )
            .expect_err("file workspace");
        assert!(matches!(error, EnvSecretError::InvalidWorkspace { .. }));
    }

    #[test]
    fn persisted_layout_is_versioned_and_canonical() {
        let (temp, workspace, store) = setup();
        store
            .set(
                &workspace,
                "LAYOUT_TOKEN",
                "layout-secret-1",
                EnvSecretScope::Project,
            )
            .expect("project");
        store
            .set(
                &workspace,
                "LAYOUT_GLOBAL",
                "layout-secret-2",
                EnvSecretScope::Global,
            )
            .expect("global");
        let raw = fs::read_to_string(store.path()).expect("read");
        let json: serde_json::Value = serde_json::from_str(&raw).expect("json");
        assert_eq!(json["version"], 1);
        assert_eq!(json["global"]["LAYOUT_GLOBAL"]["value"], "layout-secret-2");
        let canonical = fs::canonicalize(&workspace).expect("canonical");
        let key = opencode_core::normalize_path(&canonical);
        assert_eq!(
            json["projects"][key]["LAYOUT_TOKEN"]["value"],
            "layout-secret-1"
        );
        // No temp files left in the data dir.
        let names: Vec<String> = fs::read_dir(temp.path().join("data"))
            .expect("read dir")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(names, vec!["secrets.json".to_owned()]);
    }

    #[test]
    fn concurrent_in_process_writers_do_not_lose_updates() {
        let (temp, workspace, store) = setup();
        let mut handles = Vec::new();
        for index in 0..8 {
            let store = store.clone();
            let workspace = workspace.clone();
            handles.push(std::thread::spawn(move || {
                store
                    .set(
                        &workspace,
                        &format!("THREAD_{index}"),
                        &format!("thread-secret-{index}"),
                        EnvSecretScope::Project,
                    )
                    .expect("concurrent set");
            }));
        }
        for handle in handles {
            handle.join().expect("join");
        }
        let resolved = store.resolve(&workspace).expect("resolve");
        for index in 0..8 {
            assert_eq!(
                resolved.get(&format!("THREAD_{index}")).map(String::as_str),
                Some(format!("thread-secret-{index}").as_str())
            );
        }
        assert!(!temp.path().join("data").join("secrets.json.tmp").exists());
    }

    #[test]
    fn empty_project_bucket_is_removed_on_last_delete() {
        let (_temp, workspace, store) = setup();
        store
            .set(
                &workspace,
                "ONLY_ONE",
                "only-secret-123",
                EnvSecretScope::Project,
            )
            .expect("set");
        assert!(store
            .remove(&workspace, "ONLY_ONE", EnvSecretScope::Project)
            .expect("remove"));
        let file = store.load().expect("load");
        assert!(file.projects.is_empty());
        assert!(store.list(&workspace).expect("list").is_empty());
    }

    #[test]
    fn scope_parse_and_display_round_trip() {
        assert_eq!(
            EnvSecretScope::parse("project"),
            Some(EnvSecretScope::Project)
        );
        assert_eq!(
            EnvSecretScope::parse("global"),
            Some(EnvSecretScope::Global)
        );
        assert_eq!(EnvSecretScope::parse("PROJECT"), None);
        assert_eq!(EnvSecretScope::parse("other"), None);
        assert_eq!(EnvSecretScope::Project.to_string(), "project");
        assert_eq!(EnvSecretScope::Global.as_str(), "global");
    }
}
