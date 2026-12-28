//! `ConfigPaths`: resolved locations of every config, auth and instruction source.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use super::auth::AuthStore;
use super::error::ConfigError;

mod history;
pub use history::HistoryProfile;

/// Application directory name appended below the platform config/data roots.
pub const APP_DIR: &str = "opencode-rs";

/// All filesystem locations used by the config, auth and instruction loaders.
///
/// Defaults (see [`ConfigPaths::from_env`]):
///
/// | Item | Unix (XDG) | Windows |
/// | :--- | :--- | :--- |
/// | global config | `$XDG_CONFIG_HOME/opencode-rs/config.toml` (default `~/.config/opencode-rs/config.toml`) | `%APPDATA%\opencode-rs\config.toml` |
/// | auth file | `$XDG_DATA_HOME/opencode-rs/auth.toml` (default `~/.local/share/opencode-rs/auth.toml`) | `%LOCALAPPDATA%\opencode-rs\auth.toml` |
/// | project config | `<workspace_root>/opencode.toml` | `<workspace_root>/opencode.toml` |
/// | project overlay | `<workspace_root>/.opencode` | `<workspace_root>/.opencode` |
/// | bundled catalog | compiled-in `config/models.toml` (optionally overridden by [`ConfigPaths::model_catalog`]) | same |
///
/// Every loader accepts an explicit [`ConfigPaths`], so tests and embedders
/// never need to touch the real home directory. Build paths with
/// [`ConfigPaths::from_roots`] (explicit temp roots),
/// [`ConfigPaths::from_env_lookup`] (injected environment) or
/// [`ConfigPaths::from_env`] (process environment).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigPaths {
    /// Global config directory (`.../opencode-rs`).
    pub global_config_dir: PathBuf,
    /// Global config file: `<global_config_dir>/config.toml`.
    pub global_config: PathBuf,
    /// Global instruction file: `<global_config_dir>/AGENTS.md`.
    pub global_instructions: PathBuf,
    /// Global commands directory: `<global_config_dir>/commands`.
    pub global_commands_dir: PathBuf,
    /// Global skills directory: `<global_config_dir>/skills`.
    pub global_skills_dir: PathBuf,
    /// Global custom agents directory: `<global_config_dir>/agents`.
    pub global_agents_dir: PathBuf,
    /// Global custom agents alias directory: `<global_config_dir>/agent`
    /// (OpenCode accepts both spellings; `agents/` wins on a name collision).
    pub global_agent_alias_dir: PathBuf,
    /// Global system prompt override: `<global_config_dir>/system_prompt.md`.
    pub global_system_prompt: PathBuf,
    /// Data directory (`.../opencode-rs`), holding `auth.toml`.
    pub data_dir: PathBuf,
    /// Explicitly selected local conversation history, if any. Approvals
    /// always belong to the original database in the data directory.
    pub history_profile: Option<HistoryProfile>,
    /// Auth credentials file: `<data_dir>/auth.toml`.
    pub auth_file: PathBuf,
    /// Workspace/project root.
    pub workspace_root: PathBuf,
    /// Project config file: `<workspace_root>/opencode.toml`.
    pub project_config: PathBuf,
    /// Project overlay directory: `<workspace_root>/.opencode`.
    pub project_opencode_dir: PathBuf,
    /// Project commands directory: `<workspace_root>/.opencode/commands`.
    pub project_commands_dir: PathBuf,
    /// Project skills directory: `<workspace_root>/.opencode/skills`.
    pub project_skills_dir: PathBuf,
    /// Project custom agents directory: `<workspace_root>/.opencode/agents`.
    pub project_agents_dir: PathBuf,
    /// Project custom agents alias directory:
    /// `<workspace_root>/.opencode/agent` (`agents/` wins on a collision).
    pub project_agent_alias_dir: PathBuf,
    /// Project system prompt override: `<workspace_root>/.opencode/system_prompt.md`.
    pub project_system_prompt: PathBuf,
    /// Optional external model catalog with the `config/models.toml` shape.
    /// `None` uses the compiled-in [`crate::config::BUNDLED_MODELS_TOML`].
    pub model_catalog: Option<PathBuf>,
}

impl ConfigPaths {
    /// Path of the user model-catalog overlay (T7): `<global_config_dir>/models.toml`.
    ///
    /// The overlay is merged over the bundled catalog (providers overridden by
    /// id, models merged by id) unless [`ConfigPaths::model_catalog`] points at
    /// an explicit external catalog, in which case that file replaces everything.
    pub fn user_model_catalog(&self) -> PathBuf {
        self.global_config_dir.join("models.toml")
    }

    /// Build every path from explicit roots.
    ///
    /// `config_home` and `data_home` play the roles of `$XDG_CONFIG_HOME` and
    /// `$XDG_DATA_HOME` (or `%APPDATA%` / `%LOCALAPPDATA%` on Windows): the
    /// [`APP_DIR`] (`opencode-rs`) directory is appended below each.
    /// `workspace_root` is used verbatim for the project config and
    /// `.opencode/` paths.
    pub fn from_roots(
        config_home: impl AsRef<Path>,
        data_home: impl AsRef<Path>,
        workspace_root: impl AsRef<Path>,
    ) -> Self {
        let global_config_dir = config_home.as_ref().join(APP_DIR);
        let data_dir = data_home.as_ref().join(APP_DIR);
        let workspace_root = workspace_root.as_ref().to_path_buf();
        let project_opencode_dir = workspace_root.join(".opencode");

        Self {
            global_config: global_config_dir.join("config.toml"),
            global_instructions: global_config_dir.join("AGENTS.md"),
            global_commands_dir: global_config_dir.join("commands"),
            global_skills_dir: global_config_dir.join("skills"),
            global_agents_dir: global_config_dir.join("agents"),
            global_agent_alias_dir: global_config_dir.join("agent"),
            global_system_prompt: global_config_dir.join("system_prompt.md"),
            auth_file: data_dir.join("auth.toml"),
            project_config: workspace_root.join("opencode.toml"),
            project_commands_dir: project_opencode_dir.join("commands"),
            project_skills_dir: project_opencode_dir.join("skills"),
            project_agents_dir: project_opencode_dir.join("agents"),
            project_agent_alias_dir: project_opencode_dir.join("agent"),
            project_system_prompt: project_opencode_dir.join("system_prompt.md"),
            global_config_dir,
            data_dir,
            history_profile: None,
            workspace_root,
            project_opencode_dir,
            model_catalog: None,
        }
    }

    /// Resolve default paths from the process environment.
    ///
    /// On Unix `XDG_CONFIG_HOME` / `XDG_DATA_HOME` are honoured (defaults
    /// `~/.config` / `~/.local/share`); on Windows `APPDATA` / `LOCALAPPDATA`
    /// are used. See [`ConfigPaths::from_host_env_lookup`] for the injectable form.
    pub fn from_env(workspace_root: impl AsRef<Path>) -> Result<Self, ConfigError> {
        Self::from_host_env_lookup(workspace_root, |name| std::env::var_os(name))
    }

    /// Resolve the trusted host's directories and optional named native history.
    /// Never open an upstream OpenCode database from `OPENCODE_DB`. Supplied
    /// selectors must validate even when empty. Invalid input cannot fall back
    /// to the default history.
    pub fn from_host_env_lookup<F>(
        workspace_root: impl AsRef<Path>,
        lookup: F,
    ) -> Result<Self, ConfigError>
    where
        F: Fn(&str) -> Option<OsString>,
    {
        let paths = Self::from_env_lookup(workspace_root, &lookup)?;
        match lookup("OPENCODE_RS_DB") {
            Some(value) => paths.with_history_database(&value),
            None => Ok(paths),
        }
    }

    /// Resolve directories only, for deterministic embedders. To opt into a
    /// named history use [`Self::with_history_database`] on the result.
    ///
    /// `lookup` returns the raw value of an environment variable:
    ///
    /// * Unix: `XDG_CONFIG_HOME` else `$HOME/.config`; `XDG_DATA_HOME` else
    ///   `$HOME/.local/share`.
    /// * Windows: `APPDATA` else `%USERPROFILE%\AppData\Roaming`;
    ///   `LOCALAPPDATA` else `%USERPROFILE%\AppData\Local`.
    ///
    /// Relative config or data roots are rejected before they can resolve
    /// against a project or a later working directory.
    ///
    /// When an environment variable is missing, `directories::BaseDirs` supplies
    /// the home directory as a last resort (tests should always inject `HOME` /
    /// `USERPROFILE` or the XDG variables so the real home is never read).
    pub fn from_env_lookup<F>(
        workspace_root: impl AsRef<Path>,
        lookup: F,
    ) -> Result<Self, ConfigError>
    where
        F: Fn(&str) -> Option<OsString>,
    {
        #[cfg(windows)]
        {
            let config_home = env_path(&lookup, "APPDATA")
                .or_else(|| home_dir(&lookup).map(|home| home.join("AppData").join("Roaming")))
                .ok_or_else(|| {
                    ConfigError::Environment(
                        "set APPDATA or USERPROFILE to locate the global config directory"
                            .to_owned(),
                    )
                })?;
            let data_home = env_path(&lookup, "LOCALAPPDATA")
                .or_else(|| home_dir(&lookup).map(|home| home.join("AppData").join("Local")))
                .ok_or_else(|| {
                    ConfigError::Environment(
                        "set LOCALAPPDATA or USERPROFILE to locate the auth file".to_owned(),
                    )
                })?;
            let paths = Self::from_roots(config_home, data_home, workspace_root);
            paths.validate_global_roots()?;
            Ok(paths)
        }
        #[cfg(not(windows))]
        {
            let home = home_dir(&lookup);
            let config_home = env_path(&lookup, "XDG_CONFIG_HOME")
                .or_else(|| home.as_ref().map(|home| home.join(".config")))
                .ok_or_else(|| {
                    ConfigError::Environment(
                        "set XDG_CONFIG_HOME or HOME to locate the global config directory"
                            .to_owned(),
                    )
                })?;
            let data_home = env_path(&lookup, "XDG_DATA_HOME")
                .or_else(|| home.as_ref().map(|home| home.join(".local").join("share")))
                .ok_or_else(|| {
                    ConfigError::Environment(
                        "set XDG_DATA_HOME or HOME to locate the auth file".to_owned(),
                    )
                })?;
            let paths = Self::from_roots(config_home, data_home, workspace_root);
            paths.validate_global_roots()?;
            Ok(paths)
        }
    }

    /// Verify that platform settings and accounts cannot move with the
    /// current working directory. Also used for explicitly supplied runtimes.
    pub fn validate_global_roots(&self) -> Result<(), ConfigError> {
        if !self.global_config_dir.is_absolute() || !self.global_config.is_absolute() {
            return Err(ConfigError::Environment(
                "The global config directory must be absolute.".into(),
            ));
        }
        if !self.data_dir.is_absolute() {
            return Err(ConfigError::Environment(
                "The global data directory must be absolute.".into(),
            ));
        }
        Ok(())
    }

    /// Override the model catalog path (useful for tests and custom builds).
    pub fn with_model_catalog(mut self, path: impl AsRef<Path>) -> Self {
        self.model_catalog = Some(path.as_ref().to_path_buf());
        self
    }

    /// Override the auth file path.
    pub fn with_auth_file(mut self, path: impl AsRef<Path>) -> Self {
        self.auth_file = path.as_ref().to_path_buf();
        self
    }

    /// An [`AuthStore`] bound to [`ConfigPaths::auth_file`].
    pub fn auth_store(&self) -> AuthStore {
        AuthStore::new(self.auth_file.clone())
    }

    /// T107: path of the write-only env-secret store inside the app data
    /// directory: `<data_dir>/secrets.json` (for example
    /// `~/.local/share/opencode-rs/secrets.json`).
    pub fn secrets_file(&self) -> PathBuf {
        self.data_dir.join(crate::env_secrets::SECRETS_FILE_NAME)
    }
}

fn env_path<F>(lookup: &F, name: &str) -> Option<PathBuf>
where
    F: Fn(&str) -> Option<OsString>,
{
    lookup(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn home_dir<F>(lookup: &F) -> Option<PathBuf>
where
    F: Fn(&str) -> Option<OsString>,
{
    #[cfg(windows)]
    let direct = env_path(lookup, "USERPROFILE");
    #[cfg(not(windows))]
    let direct = env_path(lookup, "HOME");

    direct.or_else(|| directories::BaseDirs::new().map(|base| base.home_dir().to_path_buf()))
}
