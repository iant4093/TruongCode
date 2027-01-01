//! Two-layer config, API-key resolution and instructions/commands/skills
//! loading (T2.G1).
//!
//! This module is the single configuration layer for the CLI/TUI/desktop
//! frontends. It owns:
//!
//! * [`ConfigPaths`] — every location the loaders read (global config, project
//!   config, auth file, `AGENTS.md`, commands, skills, system prompt, optional
//!   model-catalog override), with XDG/AppData defaults and explicit injected
//!   roots for tests;
//! * [`Config`] + [`ConfigLoader`]/[`LoadedConfig`] — the effective merged
//!   settings, the parsed [`opencode_core::ModelCatalog`], and the loaded
//!   instructions, commands, skills and system prompt;
//! * [`AuthStore`] — API-key resolution (environment → `auth.toml` → explicit
//!   opt-in OS keychain) and atomic, `0600` `auth.toml` persistence;
//! * [`load_instructions`], [`load_commands`], [`load_skills`],
//!   [`load_custom_agents`], [`load_system_prompt`], [`load_model_catalog`] —
//!   individual loaders.
//!
//! # Paths
//!
//! | Item | Unix (XDG) | Windows |
//! | :--- | :--- | :--- |
//! | global config | `$XDG_CONFIG_HOME/opencode-rs/config.toml` (default `~/.config/opencode-rs/config.toml`) | `%APPDATA%\opencode-rs\config.toml` |
//! | global instructions | `$XDG_CONFIG_HOME/opencode-rs/AGENTS.md` | `%APPDATA%\opencode-rs\AGENTS.md` |
//! | global commands | `$XDG_CONFIG_HOME/opencode-rs/commands/*.md` | `%APPDATA%\opencode-rs\commands\*.md` |
//! | global skills | `$XDG_CONFIG_HOME/opencode-rs/skills/<name>/SKILL.md` | `%APPDATA%\opencode-rs\skills\<name>\SKILL.md` |
//! | global custom agents | `$XDG_CONFIG_HOME/opencode-rs/agents/*.md` (alias `agent/*.md`) | `%APPDATA%\opencode-rs\agents\*.md` |
//! | global system prompt | `$XDG_CONFIG_HOME/opencode-rs/system_prompt.md` | `%APPDATA%\opencode-rs\system_prompt.md` |
//! | auth file | `$XDG_DATA_HOME/opencode-rs/auth.toml` (default `~/.local/share/opencode-rs/auth.toml`) | `%LOCALAPPDATA%\opencode-rs\auth.toml` |
//! | project config | `<workspace_root>/opencode.toml` | same |
//! | project overlay | `<workspace_root>/.opencode/` (`commands/`, `skills/`, `agents/`, `system_prompt.md`, `AGENTS.md` is at the workspace root) | same |
//! | model catalog | bundled `config/models.toml` (or [`ConfigPaths::model_catalog`] override) | same |
//!
//! [`ConfigPaths::from_env`] resolves these from the process environment;
//! [`ConfigPaths::from_env_lookup`] accepts an injected environment lookup and
//! [`ConfigPaths::from_roots`] accepts explicit temp roots, so every loader is
//! testable without touching the real home directory.
//!
//! # Two-layer precedence
//!
//! The global layer is loaded first and the project layer second:
//!
//! * Project scalars (`default_model`, `compaction_threshold`,
//!   `max_steps_per_turn`) override global scalars when present.
//! * `[agents.*]` merge per field: a project `[agents.build] model` keeps a
//!   global `[agents.explore] model`; an empty project `[agents.build]` keeps
//!   the global `build` model.
//! * `[mcp.servers.<name>]` are **global-only trust**: only the global config
//!   may define MCP servers. Project (`opencode.toml`) MCP entries are ignored
//!   entirely so opening an untrusted workspace can never spawn or override an
//!   MCP server. `name` is filled from the map key; `transport` is required
//!   (values use the shared [`McpTransport`]/[`McpServerConfig`] contract from
//!   [`crate::mcp`]).
//! * Permission rules are **added** with their [`opencode_core::PermissionScope`]:
//!   every global rule ([`opencode_core::PermissionScope::Global`]) comes first,
//!   then the project rules ([`opencode_core::PermissionScope::Project`]) that
//!   are not `Allow`. Project rules are **narrowing-only**: a project `Ask` or
//!   `Deny` can restrict a global `Allow`/`Ask` default, but a project `Allow`
//!   is dropped and can never grant access. An explicit global `Deny` remains
//!   absolute because [`opencode_core::permission::engine::PermissionEngine`]
//!   treats any matching global `Deny` as absolute.
//!
//! Per-mode model lookup: [`Config::model_id_for_mode`] returns the
//! `[agents.<mode>] model` entry when set and otherwise falls back to
//! `default_model` for all three modes (`build`, `plan`, `explore`).
//! [`Config::resolve_mode_model`], [`LoadedConfig::resolve_mode_model`] and the
//! [`resolve_model`] free function resolve the model and its provider against
//! the catalog, reporting typed [`ConfigError::NoModelConfigured`],
//! [`ConfigError::UnknownModel`] and [`ConfigError::UnknownProvider`] errors.
//!
//! # Permission map projection and ordering
//!
//! `[permissions]` maps an action key to either a shorthand effect string or a
//! table of glob pattern → effect:
//!
//! ```toml
//! [permissions]
//! edit = "ask"
//! bash = { "git status*" = "allow", "git push*" = "ask", "*" = "ask" }
//! read = { "**/.env*" = "ask", "**/.ssh/*" = "deny", "*" = "allow" }
//! mcp = { "qastdio_*" = "allow", "qastdio_danger" = "deny", "*" = "ask" }
//! ```
//!
//! Action keys are `read`, `edit`, `glob`, `grep`, `shell` (with `bash` accepted
//! as an alias for `Shell`), `webfetch`, `subagent` and `mcp` (the target for
//! `mcp` is the namespaced MCP tool name, for example `qastdio_get-Token`)
//! ([`opencode_core::PermissionAction::from_key`]). Effects are `allow`, `ask`
//! and `deny` (matched case-insensitively).
//!
//! [`opencode_core::permission::engine::PermissionEngine`] uses **last matching
//! rule wins**, while the catch-all `*` is naturally declared last. This loader
//! therefore emits rules for one action from **least specific to most
//! specific**, where specificity is the number of literal (non-wildcard,
//! non-`/`) characters in the glob; equal specificity keeps declared order
//! (later declarations still win) and lower specificity always comes first.
//! Consequently the catch-all `*`/`**` never shadows a more specific entry no
//! matter where it was declared, and the sample above evaluates as: `git status
//! -s` → allow, `git push origin main` → ask, `.env.local` → ask,
//! `.ssh/id_rsa` → deny, any other read → allow. A shorthand `edit = "ask"`
//! becomes one catch-all `*` rule. `toml`'s `preserve_order` feature keeps
//! declared table order available.
//!
//! # API keys and `auth.toml`
//!
//! [`AuthStore::resolve_api_key`] resolves a provider's key in this order:
//!
//! 1. the process environment variable named by
//!    [`ProviderSpec::api_key_env`](opencode_core::ProviderSpec::api_key_env);
//! 2. `auth.toml` at [`ConfigPaths::auth_file`], using
//!    `[providers.<id>] api_key = "..."`;
//! 3. the OS keychain — **only** when explicitly opted in via
//!    [`AuthStore::with_keychain`] (a read-only fallback, disabled by default so
//!    tests and headless runs never prompt or hang).
//!
//! [`ProviderSpec::env_only`](opencode_core::ProviderSpec::env_only) limits
//! resolution to step 1, including permitted aliases. A miss returns the typed
//! [`ConfigError::MissingApiKey`] with guidance for that provider.
//!
//! [`AuthStore::save_api_key`] (and
//! the free [`save_api_key`]) writes `auth.toml` atomically, creates parent
//! directories, preserves other provider entries and sets mode `0600` on Unix.
//! Key material is never logged and is redacted from `Debug` output.
//!
//! `resolve_api_key_with_env`, `resolve_provider_key_with_env`,
//! `has_api_key_with_env` and the matching [`LoadedConfig`] helpers accept an
//! injected environment lookup so tests stay parallel-safe without mutating
//! process environment variables.
//!
//! # Instructions, commands, skills and system prompt
//!
//! * **`AGENTS.md`**: global `~/.config/opencode-rs/AGENTS.md` first, then the
//!   workspace root `AGENTS.md`, then nested `AGENTS.md` files along the
//!   ancestor chain from the workspace root down to the working directory
//!   (outermost first). [`Instructions::files`] keeps source paths and scopes;
//!   [`Instructions::text`] renders each file as
//!   `Instructions from: <path>\n<trimmed content>` separated by blank lines.
//!   [`load_instructions`] uses the workspace root as working directory;
//!   [`load_instructions_for`] and [`ConfigLoader::load_with_working_dir`]
//!   accept a nested working directory.
//! * **Commands**: `.opencode/commands/*.md` (project) and
//!   `<global config dir>/commands/*.md` (global). The name is the filename
//!   stem; optional simple frontmatter may set `description` and
//!   `argument-hint` (also accepted as `argument_hint`); the trimmed Markdown
//!   body is the prompt template ([`CommandDefinition::body`] /
//!   [`CommandDefinition::template`]). Project commands override global
//!   commands with the same name.
//! * **Skills**: `.opencode/skills/<name>/SKILL.md` and
//!   `<global config dir>/skills/<name>/SKILL.md`. The id is the directory name;
//!   optional simple frontmatter may set `name` (display name, defaults to the
//!   id) and `description`; the trimmed Markdown body follows. Project skills
//!   override global skills with the same id.
//! * **System prompt**: project `.opencode/system_prompt.md` overrides global
//!   `~/.config/opencode-rs/system_prompt.md`, which overrides the bundled
//!   `config/system_prompt.md` ([`BUNDLED_SYSTEM_PROMPT`]); the winning source
//!   and path are reported in [`SystemPrompt`].
//!
//! **Error policy.** Missing config files, directories and optional Markdown
//! files are fine (defaults/empty maps apply; directories without `SKILL.md`
//! are ignored). Malformed TOML, invalid config values and malformed
//! frontmatter are typed [`ConfigError`] values carrying the offending file
//! path; before returning, every I/O failure other than "not found" is surfaced
//! the same way (including a directory where a file was expected). Frontmatter
//! is deliberately a flat `key: value` subset (no YAML parser dependency):
//! nested collections are rejected with a readable error, unknown keys are
//! ignored, and surrounding whitespace is trimmed from bodies.
//!
//! # Example
//!
//! ```no_run
//! use opencode_integrations::config::{ConfigLoader, ConfigPaths};
//!
//! fn main() -> Result<(), Box<dyn std::error::Error>> {
//!     let paths = ConfigPaths::from_roots("/home/me/.config", "/home/me/.local/share", "/work/project");
//!     let loaded = ConfigLoader::new(paths).load()?;
//!     println!("system prompt: {} bytes", loaded.system_prompt.content.len());
//!     println!("instructions: {}", loaded.instructions.text);
//!     Ok(())
//! }
//! ```

mod agents;
mod auth;
mod commands;
pub mod discovery;
mod error;
mod formatter;
mod frontmatter;
mod fs_util;
pub mod gateway_models;
pub(crate) use fs_util::DirectoryPin;
mod instructions;
mod language_servers;
mod loader;
mod mcp_replace;
mod model;
mod opencode_import;
pub mod opencode_settings;
mod paths;
mod prompt;
pub mod provider_roots;
mod references;
mod settings;
mod skills;
pub(crate) mod store_guard;
mod worktree;

pub use crate::child_command::scrub_history_env;
pub use crate::mcp::{McpProtocol, McpServerConfig, McpTransport};
pub use agents::{
    agent_prompt_byte_len, delete_custom_agent, load_custom_agent_manager, load_custom_agents,
    save_custom_agent, validate_agent_description, validate_agent_name, validate_agent_name_format,
    validate_agent_prompt, AgentStoreError, CustomAgentDefinition, CustomAgentFileEntry,
    CustomAgentInput, CustomAgentMode, CustomAgentToolPolicy, LoadedCustomAgentManager,
    LoadedCustomAgents, CUSTOM_AGENT_DESCRIPTION_MAX_CHARS, CUSTOM_AGENT_MAX_BYTES,
    CUSTOM_AGENT_MAX_COUNT, CUSTOM_AGENT_MAX_STEPS, CUSTOM_AGENT_MODEL_MAX_CHARS,
    CUSTOM_AGENT_NAME_MAX_CHARS, CUSTOM_AGENT_TEMPERATURE_MAX, CUSTOM_AGENT_TEMPERATURE_MIN,
    CUSTOM_AGENT_TOOLS_MAX_COUNT, CUSTOM_AGENT_TOOL_NAME_MAX_CHARS, RESERVED_AGENT_NAMES,
    RESERVED_MANAGER_AGENT_NAMES, RESERVED_PRIMARY_AGENT_NAMES,
};
pub(crate) use auth::inspection_text;
pub use auth::{
    load_auth_file, provider_auth_env_aliases, provider_key_env_aliases, resolve_api_key,
    resolve_api_key_with_env, save_api_key, AuthFile, AuthProvider, AuthRevision, AuthStore,
    SetupKeyReceipt, KEYCHAIN_SERVICE,
};
pub use commands::{
    delete_custom_command, expand_command_template, load_commands, load_custom_commands,
    parse_command_arguments, parse_command_draft, parse_reviewed_prompt_arguments,
    save_custom_command, validate_argument_hint, validate_command_agent, validate_command_body,
    validate_command_model, validate_command_name, validate_command_name_format,
    validate_description, CommandDefinition, CommandDraft, CommandFileEntry, CommandStoreError,
    CustomCommandInput, LoadedCustomCommands, BUILTIN_AGENT_NAMES, COMMAND_AGENT_MAX_CHARS,
    COMMAND_ARGUMENT_HINT_MAX_CHARS, COMMAND_BODY_MAX_BYTES, COMMAND_DESCRIPTION_MAX_CHARS,
    COMMAND_MODEL_MAX_CHARS, COMMAND_NAME_MAX_CHARS, RESERVED_COMMAND_NAMES,
};
pub use error::{ConfigError, MissingApiKey};
pub use formatter::{apply_format_on_edit, format_on_edit_setting, FormatterSetting};
pub use fs_util::replacement::{wait_for_busy_rename, StagedConfigFile};
pub use instructions::{
    load_instructions, load_instructions_for, ConfigScope, InstructionFile, Instructions,
    AGENTS_FILENAME,
};
pub use loader::{load, load_with_working_dir, ConfigLoader, LoadedConfig};
pub use mcp_replace::replace_mcp_registration;
pub use model::{
    catalog_for, catalog_from_source, load_model_catalog, merge_model_catalogs,
    model_pricing_known, parse_model_catalog, resolve_model, selectable_model_routes,
    ResolvedModel, BUNDLED_MODELS_TOML,
};
pub use opencode_import::{
    load_opencode_mcp_import, load_opencode_mcp_import_with_digest, parse_opencode_mcp_import,
    sanitize_url_for_display, strip_jsonc, summarize_imported_server, ImportOutcome,
    ImportedMcpServer, LoadedOpenCodeImport, OpenCodeImportError, OPENCODE_MCP_IMPORT_MAX_BYTES,
};
pub use paths::{ConfigPaths, HistoryProfile, APP_DIR};
pub use prompt::{
    bundled_system_prompt, load_system_prompt, SystemPrompt, SystemPromptSource,
    BUNDLED_SYSTEM_PROMPT,
};
pub use references::{
    load_references, LocalReference, ReferenceCatalog, ReferenceError, ReferenceInfo,
    ReferenceList, ReferenceRevision,
};
pub use settings::mcp_login::{McpLogin, McpLoginError, McpLoginField};
pub use settings::{
    apply_websearch_provider, load_config, load_config_documents, read_websearch_provider,
    read_websearch_provider_from_path, websearch_provider_setting, AgentModels, Config,
    ConfigDocument, ProviderTimeoutSettings, WebsearchProviderSetting,
    DEFAULT_COMPACTION_THRESHOLD, DEFAULT_MAX_STEPS_PER_TURN,
};
pub use skills::{
    delete_custom_skill, load_custom_skill_manager, load_skills, save_custom_skill,
    valid_skill_mention_id, validate_skill_body, validate_skill_description,
    validate_skill_display_name, validate_skill_id, validate_skill_id_format, CustomSkillInput,
    LoadedCustomSkillManager, SkillDefinition, SkillFileEntry, SkillStoreError,
    CUSTOM_SKILL_BODY_MAX_BYTES, CUSTOM_SKILL_DESCRIPTION_MAX_CHARS,
    CUSTOM_SKILL_DISPLAY_NAME_MAX_CHARS, CUSTOM_SKILL_NAME_MAX_CHARS, RESERVED_SKILL_NAMES,
    SKILL_FILENAME,
};
pub use worktree::{
    apply_worktree_startup, raw_worktree_startup, validate_worktree_startup,
    worktree_config_from_table, WorktreeConfig, WorktreeConfigError, WorktreeStartupError,
    WORKTREE_STARTUP_MAX_CHARS,
};
