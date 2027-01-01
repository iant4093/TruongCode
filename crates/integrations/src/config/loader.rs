//! `ConfigLoader`, `LoadedConfig` and the top-level [`load`] entry point.

use std::collections::BTreeMap;
use std::path::Path;

use opencode_core::{AgentMode, ModelCatalog};

use super::agents::{load_custom_agents, CustomAgentDefinition};
use super::auth::AuthStore;
use super::commands::{load_commands, CommandDefinition};
use super::error::ConfigError;
use super::instructions::{load_instructions_for, DirectoryPolicy, Instructions, RootInstructions};
use super::model::{catalog_for, resolve_model, ResolvedModel};
use super::paths::ConfigPaths;
use super::prompt::{load_system_prompt, SystemPrompt};
use super::settings::{load_config, Config};
use super::skills::{load_skills_with_compatibility, SkillDefinition};

/// Everything loaded for one workspace by [`ConfigLoader::load`].
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedConfig {
    /// Effective merged config (global layer + project layer).
    pub config: Config,
    /// Parsed model catalog: the bundled `config/models.toml` unless
    /// [`ConfigPaths::model_catalog`] points at an external file.
    pub catalog: ModelCatalog,
    /// Paths the loader read from.
    pub paths: ConfigPaths,
    /// Layered `AGENTS.md` instructions (global first, then project root and
    /// nested working-directory ancestors).
    pub instructions: Instructions,
    root_instructions: Option<RootInstructions>,
    /// Slash commands keyed by command name; project entries override global
    /// entries with the same name.
    pub commands: BTreeMap<String, CommandDefinition>,
    /// Skills keyed by skill id (directory name); project entries override
    /// global entries with the same id.
    pub skills: BTreeMap<String, SkillDefinition>,
    /// Custom agent definitions (primary, subagent and all modes) keyed by agent
    /// name (`[a-z0-9][a-z0-9_-]{0,31}`); project definitions override global
    /// definitions with the same name and `agents/` wins over the `agent/`
    /// alias within a layer.
    pub custom_agents: BTreeMap<String, CustomAgentDefinition>,
    /// Whether the agent scan encountered a plan.md file, even if inactive.
    pub plan_file_present: bool,
    /// Non-fatal notices from custom-agent loading (skipped invalid/hidden/
    /// disabled definitions and ignored OpenCode fields).
    pub custom_agent_notices: Vec<String>,
    /// Effective system prompt (project override > global override > bundled).
    pub system_prompt: SystemPrompt,
}

impl Config {
    /// Resolve the fresh-chat preference without loading unrelated services.
    /// Supply the layered definitions from [`load_custom_agents`] so a
    /// workspace shadow cannot activate a global agent. Built-ins need no files.
    pub fn default_primary_agent(
        &self,
        agents: &BTreeMap<String, CustomAgentDefinition>,
    ) -> Option<(AgentMode, &str)> {
        match self.default_agent.as_deref()? {
            "build" => Some((AgentMode::Build, "build")),
            "plan" => Some((AgentMode::Plan, "build")),
            name => {
                let definition = agents.get(name)?;
                (definition.name == name && definition.can_be_default_primary())
                    .then_some((AgentMode::Build, name))
            }
        }
    }
}

impl LoadedConfig {
    /// Freeze all startup layers except the workspace root. The returned
    /// source runs on a blocking thread once per explicit primary turn. Its
    /// policy receives both logical and physical paths, and only Allow may
    /// fetch bytes. Ambiguous replacements fail the turn without stale text.
    pub fn turn_instructions(
        &self,
        workspace: &Path,
        policy: impl Fn(&Path, &Path) -> opencode_core::PermissionEffect + Send + Sync + 'static,
    ) -> impl Fn() -> Option<String> + Send + Sync + 'static {
        let instructions = self.root_instructions(workspace);
        move || instructions(&policy)
    }

    /// Reuse the pinned startup sources while each turn supplies its own
    /// read policy. Only explicit grants may fetch new project bytes.
    pub fn root_instructions(
        &self,
        workspace: &Path,
    ) -> impl Fn(&DirectoryPolicy<'_>) -> Option<String> + Send + Sync + 'static {
        let root = self.root_instructions.clone();
        let files = self.instructions.files.clone();
        let workspace = workspace.to_owned();
        move |policy| root.as_ref()?.refresh(&workspace, &files, &policy)
    }

    /// Read bounded instructions for one selected workspace subdirectory.
    /// Missing or disallowed files yield no additional guidance. Both the
    /// directory and file require an explicit current read grant.
    pub fn directory_instructions(
        &self,
        workspace: &Path,
    ) -> impl Fn(&Path, &DirectoryPolicy<'_>) -> Option<String> + Send + Sync + 'static {
        let root = self.root_instructions.clone();
        let workspace = workspace.to_owned();
        move |folder, policy| root.as_ref()?.directory(&workspace, folder, policy)
    }

    /// An optional trusted (mode, primary) pair for a new, unconfigured chat.
    /// Callers retain saved and explicit choices, including saved Build chats
    /// that have no custom agent sidecar. Plan always means read-only mode
    /// with the built-in primary, even if this workspace defines `plan.md`.
    /// Never implicitly start an agent supplied or shadowed by a workspace.
    pub fn default_primary_agent(&self) -> Option<(AgentMode, &str)> {
        self.config.default_primary_agent(&self.custom_agents)
    }

    /// An [`AuthStore`] bound to [`ConfigPaths::auth_file`].
    pub fn auth_store(&self) -> AuthStore {
        self.paths.auth_store()
    }

    /// Resolve a model and provider by explicit model id.
    pub fn resolve_model(&self, model_id: &str) -> Result<ResolvedModel<'_>, ConfigError> {
        resolve_model(&self.catalog, model_id)
    }

    /// Resolve the model and provider configured for `mode`.
    pub fn resolve_mode_model(&self, mode: AgentMode) -> Result<ResolvedModel<'_>, ConfigError> {
        self.config.resolve_mode_model(mode, &self.catalog)
    }

    /// Resolve the API key for `provider_id` using the process environment then
    /// `auth.toml` (and the opt-in keychain, which is off by default).
    pub fn resolve_api_key_for_provider(&self, provider_id: &str) -> Result<String, ConfigError> {
        self.auth_store()
            .resolve_provider_key(&self.catalog, provider_id)
    }

    /// Injected-environment variant of [`Self::resolve_api_key_for_provider`].
    pub fn resolve_api_key_for_provider_with_env<F>(
        &self,
        provider_id: &str,
        env: F,
    ) -> Result<String, ConfigError>
    where
        F: Fn(&str) -> Option<String>,
    {
        self.auth_store()
            .resolve_provider_key_with_env(&self.catalog, provider_id, env)
    }

    /// Resolve the API key for the provider configured for `mode` using the
    /// process environment then `auth.toml`.
    pub fn resolve_api_key_for_mode(&self, mode: AgentMode) -> Result<String, ConfigError> {
        let provider_id = self.resolve_mode_model(mode)?.provider.id.clone();
        self.resolve_api_key_for_provider(&provider_id)
    }

    /// Injected-environment variant of [`Self::resolve_api_key_for_mode`].
    pub fn resolve_api_key_for_mode_with_env<F>(
        &self,
        mode: AgentMode,
        env: F,
    ) -> Result<String, ConfigError>
    where
        F: Fn(&str) -> Option<String>,
    {
        let provider_id = self.resolve_mode_model(mode)?.provider.id.clone();
        self.resolve_api_key_for_provider_with_env(&provider_id, env)
    }

    /// Look up one loaded command by name.
    pub fn command(&self, name: &str) -> Option<&CommandDefinition> {
        self.commands.get(name)
    }

    /// Look up one loaded skill by id.
    pub fn skill(&self, id: &str) -> Option<&SkillDefinition> {
        self.skills.get(id)
    }

    /// Look up one loaded custom subagent definition by name.
    pub fn custom_agent(&self, name: &str) -> Option<&CustomAgentDefinition> {
        self.custom_agents.get(name)
    }
}

/// Loads the complete configuration bundle for one workspace.
///
/// The loader holds no cache: every [`load`](Self::load) re-reads all files, so
/// callers can reload after editing config, instructions, commands or skills.
#[derive(Debug, Clone)]
pub struct ConfigLoader {
    paths: ConfigPaths,
}

impl ConfigLoader {
    /// Create a loader for explicit paths (for example
    /// [`ConfigPaths::from_roots`] or [`ConfigPaths::from_env`]).
    pub fn new(paths: ConfigPaths) -> Self {
        Self { paths }
    }

    /// The paths this loader reads from.
    pub fn paths(&self) -> &ConfigPaths {
        &self.paths
    }

    /// Load everything using `paths.workspace_root` as the working directory for
    /// nested `AGENTS.md` layering.
    pub fn load(&self) -> Result<LoadedConfig, ConfigError> {
        self.load_with_working_dir(&self.paths.workspace_root)
    }

    /// Like [`load`](Self::load), but layers nested `AGENTS.md` ancestors from
    /// the workspace root down to `working_dir`.
    pub fn load_with_working_dir(
        &self,
        working_dir: impl AsRef<Path>,
    ) -> Result<LoadedConfig, ConfigError> {
        let paths = &self.paths;
        let config = load_config(paths)?;
        let catalog = catalog_for(paths)?;
        let root_instructions = RootInstructions::capture(&paths.workspace_root);
        let instructions = load_instructions_for(paths, working_dir.as_ref())?;
        let root_instructions = root_instructions.filter(|initial| {
            RootInstructions::capture(&paths.workspace_root).as_ref() == Some(initial)
        });
        let commands = load_commands(paths)?;
        let skills = load_skills_with_compatibility(paths, config.compatible_skills)?;
        let custom_agents = load_custom_agents(paths)?;
        let system_prompt = load_system_prompt(paths)?;
        let mut loaded = LoadedConfig {
            config,
            catalog,
            paths: paths.clone(),
            instructions,
            root_instructions,
            commands,
            skills,
            custom_agents: custom_agents.agents,
            plan_file_present: custom_agents.plan_file_present,
            custom_agent_notices: custom_agents.notices,
            system_prompt,
        };
        if loaded.config.default_agent.is_some() && loaded.default_primary_agent().is_none() {
            loaded.custom_agent_notices.push(
                "Default agent unavailable. New chats use Build. Choose an enabled global primary without Allow or Ask overrides, or select the agent explicitly.".into(),
            );
        }
        Ok(loaded)
    }
}

/// Load configuration for `workspace_root` using environment-resolved paths.
///
/// Resolves [`ConfigPaths::from_env`] and runs [`ConfigLoader::load`]. Global
/// config comes from `$XDG_CONFIG_HOME/opencode-rs` (default
/// `~/.config/opencode-rs`) on Unix or `%APPDATA%\opencode-rs` on Windows; the
/// auth file from `$XDG_DATA_HOME/opencode-rs/auth.toml` (default
/// `~/.local/share/opencode-rs/auth.toml`) on Unix or
/// `%LOCALAPPDATA%\opencode-rs\auth.toml` on Windows. Tests should use
/// [`ConfigPaths::from_roots`] plus [`ConfigLoader`] instead.
pub fn load(workspace_root: impl AsRef<Path>) -> Result<LoadedConfig, ConfigError> {
    let paths = ConfigPaths::from_env(workspace_root)?;
    ConfigLoader::new(paths).load()
}

/// Load configuration for `workspace_root` with a separate `working_dir` for
/// nested `AGENTS.md` layering.
pub fn load_with_working_dir(
    workspace_root: impl AsRef<Path>,
    working_dir: impl AsRef<Path>,
) -> Result<LoadedConfig, ConfigError> {
    let paths = ConfigPaths::from_env(workspace_root)?;
    ConfigLoader::new(paths).load_with_working_dir(working_dir)
}
