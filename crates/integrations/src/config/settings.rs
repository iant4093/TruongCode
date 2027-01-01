//! Effective [`Config`], two-layer parsing/merging and permission projection.
//!
//! # Two-layer precedence
//!
//! The global config (`~/.config/opencode-rs/config.toml`) is loaded first and
//! the project config (`<workspace_root>/opencode.toml`) second:
//!
//! * project scalars (`default_model`, `compaction_threshold`,
//!   `max_steps_per_turn`, `reasoning_effort`, `title_model`) override global
//!   scalars when present;
//! * `auto_compaction = false` in either layer disables automatic summaries.
//! * `background_compaction = true` only in the global layer permits an
//!   early summary request while tools run. A project can disable it.
//!   A project cannot opt back in after a global veto. Explicit thresholds
//!   use the full model window, including an explicit value of `0.80`.
//! * Only the trusted global file can choose a primary agent for new chats.
//! * Only a global `[experimental] subagent_depth = 2` allows a built-in
//!   General worker to delegate to Explore. Projects can reduce this to 1.
//! * `[agents.*]` merge per field, so a project `[agents.build] model` keeps a
//!   global `[agents.explore] model` (and a project agent without `model` keeps
//!   the global one). `[agents.explore] model` is the Explore subagent /
//!   compaction / Automatic-title model; the desktop Settings → Models
//!   **Explore subagent model** selector (T41) writes the global
//!   `[agents.explore] model` here while a project value still wins at runtime.
//!   `[agents.general] model` is the write-capable General subagent model
//!   (T47; Settings → Models **General subagent model**); it has no
//!   mode/compaction/titling side effects. At startup the runtime resolves both
//!   against the catalog; an unknown/unavailable model warns and falls back to
//!   the selected chat model instead of blocking startup;
//! * `[mcp.servers.<name>]` are loaded from the **global** config only. Project
//!   (`opencode.toml`) MCP entries are ignored entirely: an untrusted workspace
//!   must never be able to spawn or override an MCP server (or any other
//!   config-driven process) when it is opened;
//! * `[worktree] startup` is project-scoped only (T48): the project config's
//!   one-shot worktree startup script is loaded tolerance-first (malformed /
//!   over-long / control-character values are ignored instead of failing the
//!   config) and the global `[worktree]` table is ignored. Worktree creation
//!   reads the base repository's `opencode.toml` directly (see
//!   [`super::worktree`]), so a linked worktree cannot override the script;
//! * `[websearch] provider` (T116) is a **global-only** preference
//!   (`auto` = Tavily then Exa fallback, `tavily` = Tavily only, `exa` = Exa
//!   only; missing/invalid values fall back to `auto`). It is read fresh from
//!   the global config by the `websearch` tool on every call (through
//!   [`read_websearch_provider`]), so the desktop Settings selector, TUI, CLI
//!   and `test_websearch` share one preference without a restart. A project
//!   `opencode.toml` `[websearch]` table is ignored so an untrusted workspace
//!   cannot redirect search traffic to another provider;
//! * permission rules are **added**, with project rules being **narrowing-only**:
//!   all global rules (tagged [`PermissionScope::Global`]) come first, then the
//!   project rules (tagged [`PermissionScope::Project`]) that are not `Allow`.
//!   A project rule can therefore add an `Ask`/`Deny` restriction over a global
//!   `Allow`/`Ask` default, but it can never grant access with `Allow`; an
//!   explicit global `Deny` remains absolute because
//!   [`opencode_core::permission::engine::PermissionEngine`] treats any matching
//!   global `Deny` as absolute.
//!
//! # Permission map projection and ordering
//!
//! `[permissions]` maps an action key (`read`, `edit`, `glob`, `grep`,
//! `shell`/`bash`, `webfetch`, `subagent`; `bash` is an alias for `Shell`) to
//! either a shorthand effect string (`edit = "ask"`, one catch-all `*` rule) or
//! a table of glob pattern -> effect (`allow`, `ask`, `deny`).
//!
//! [`PermissionEngine`](opencode_core::permission::engine::PermissionEngine)
//! applies **last matching rule wins**, while humans write the catch-all `*`
//! last in a table. To make the specific entries win, rules for one action are
//! emitted from **least specific to most specific**, where specificity is the
//! number of literal (non-wildcard, non-`/`) characters in the glob; equal
//! specificity keeps the declared order (later declarations still win), and
//! lower specificity always comes first so `*`/`**` catch-alls never shadow a
//! more specific entry regardless of where they were declared. The `toml`
//! crate's `preserve_order` feature keeps declared table order available.
//!
//! # Validation
//!
//! Missing config files are fine (defaults apply). Malformed TOML is
//! [`ConfigError::Parse`] with the file path; unknown permission actions or
//! effects, an out-of-range `compaction_threshold`, empty model ids, empty MCP
//! server names and MCP servers without `transport` are
//! [`ConfigError::Invalid`] with the file path. Unknown keys and unknown agent
//! names are ignored for forward compatibility. Model ids are not checked
//! against the catalog at load time; [`Config::resolve_mode_model`] reports
//! [`ConfigError::UnknownModel`]/[`ConfigError::UnknownProvider`] on lookup.

pub mod mcp_login;

use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::path::Path;

use opencode_core::agent::{AutoCompaction, CompactionBuffer};
pub use opencode_core::agent::{DEFAULT_COMPACTION_THRESHOLD, DEFAULT_MAX_STEPS_PER_TURN};
use opencode_core::permission::{
    PermissionAction, PermissionEffect, PermissionRule, PermissionScope,
};
use opencode_core::provider::ReasoningEffort;
use opencode_core::{AgentMode, ModelCatalog};
use serde::Deserialize;

use crate::mcp::{
    oauth_setting_from_value, McpOAuthSetting, McpServerConfig, McpTimeouts, McpTransport,
};

use super::error::{ConfigError, Schema};
use super::fs_util::{read_optional_text, read_project_text};
use super::model::{resolve_model, ResolvedModel};
use super::paths::ConfigPaths;
use super::worktree::{worktree_config_from_value, WorktreeConfig};

/// Per-agent model overrides for the built-in modes and subagent roles.
///
/// A mode without an explicit entry falls back to [`Config::default_model`]
/// when resolving a model (see [`Config::model_id_for_mode`]). `explore` and
/// `general` are subagent-role overrides: the runtime resolves each directly
/// against the catalog (missing = Automatic = the selected chat model) and an
/// unavailable model/provider/key warns and falls back to the chat model.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentModels {
    /// Model id for `build` mode (`[agents.build] model = "..."`).
    pub build: Option<String>,
    /// Model id for `plan` mode (`[agents.plan] model = "..."`).
    pub plan: Option<String>,
    /// Model id for `explore` mode (`[agents.explore] model = "..."`), the cheap
    /// subagent/compaction/titling model (T41 Settings → Models → Explore
    /// subagent model; missing = Automatic = the selected chat model). The
    /// runtime resolves it against the catalog and falls back to the selected
    /// chat model when it or its provider/key is unavailable.
    pub explore: Option<String>,
    /// Model id for the write-capable General subagent (`[agents.general]
    /// model = "..."`, T47 Settings → Models → General subagent model; missing =
    /// Automatic = the selected chat model). Only the `subagent` tool's
    /// `agent: "general"` child uses it; the runtime resolves it against the
    /// catalog and falls back to the chat model when it or its provider/key is
    /// unavailable. Never affects `build`/`plan`/`explore`, compaction or
    /// titling.
    pub general: Option<String>,
}

impl AgentModels {
    /// Explicit model id configured for `mode`, without the `default_model`
    /// fallback.
    pub fn for_mode(&self, mode: AgentMode) -> Option<&str> {
        match mode {
            AgentMode::Build => self.build.as_deref(),
            AgentMode::Plan => self.plan.as_deref(),
            AgentMode::Explore => self.explore.as_deref(),
        }
    }
}

/// Effective merged settings from the global and project layers.
///
/// Defaults when no config files exist: `default_model: None`,
/// `compaction_threshold: 0.80`, `max_steps_per_turn: 50`,
/// `reasoning_effort: None` (Default variant), `title_model: None`
/// (Automatic), no agent overrides, no permission rules, no MCP servers,
/// `websearch_provider: Auto` and no worktree startup script.
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    /// Model id used when a mode has no explicit `[agents.<mode>] model`.
    pub default_model: Option<String>,
    /// Requested global primary for fresh chats. Use
    /// [`super::LoadedConfig::default_primary_agent`] to check availability.
    pub default_agent: Option<String>,
    /// Context-usage fraction at or above which the runner compacts. Default `0.80`.
    pub compaction_threshold: f64,
    /// Space to reserve before a summary. None keeps the legacy threshold.
    pub compaction_buffer: Option<CompactionBuffer>,
    /// Approximate tokens of recent exchanges to retain beside a summary.
    /// None preserves the existing single-exchange automatic policy.
    pub compaction_keep_tokens: Option<u32>,
    /// Trusted summary model override. A workspace cannot select the route.
    pub compaction_model: Option<String>,
    /// Trusted opt-ins to a provider-native private replacement window.
    /// The adapter must independently verify the active route and model.
    pub native_compaction_models: Vec<String>,
    /// Effective automatic summary policy after resolving both layers.
    pub auto_compaction: AutoCompaction,
    /// Allow at most one potentially billable advance summary in a primary
    /// user turn. False unless the global configuration explicitly opts in.
    pub background_compaction: bool,
    /// Maximum provider calls per turn. Default `50`.
    pub max_steps_per_turn: usize,
    /// Persisted reasoning-effort preference (T6.1): top-level
    /// `reasoning_effort = "low" | "medium" | "high" | "xhigh" | "max"` or
    /// `"default"` / missing for [`None`] (the Default variant). The runtime
    /// only applies it when the selected model supports that variant, otherwise
    /// it falls back to Default safely.
    pub reasoning_effort: Option<ReasoningEffort>,
    /// True for any explicit project setting, including provider default.
    /// A local chat preference cannot silently replace the project selection.
    pub project_effort: bool,
    /// Optional dedicated model id for detached session title generation
    /// (T19). Top-level `title_model = "<catalog model id>"`; missing/blank
    /// means **Automatic** (the explore/subagent model, else the chat model).
    /// The id is only checked for non-emptiness at load time; the runtime
    /// resolves it against the catalog and falls back to Automatic when the
    /// model or its provider/auth is unavailable.
    pub title_model: Option<String>,
    /// Per-agent model overrides for `build`, `plan`, `explore` and `general`.
    pub agents: AgentModels,
    /// Ordered permission rules: every global rule first, then every project
    /// rule. Within one action, less-specific globs precede more-specific ones
    /// so the engine's last-match-wins evaluation lets specific entries win.
    pub permissions: Vec<PermissionRule>,
    /// MCP servers keyed by config name; `name` inside each value equals the map key.
    pub mcp_servers: BTreeMap<String, McpServerConfig>,
    /// Trusted global formatter commands in precedence order. A project
    /// may disable a formatter, never add or override its command.
    pub formatters: Vec<super::FormatterSetting>,
    /// Server commands, environment and routes come from trusted global
    /// settings. Projects may only disable them.
    pub lsp: crate::lsp::LspConfig,
    /// Global opt-in to the session-local versioned deliverable tool.
    pub local_artifacts: bool,
    /// Explicit opt-in to separately billed classifications on the native
    /// OpenAI route. A workspace can veto but cannot turn this on.
    pub openai_decisions: bool,
    /// Independent global consent for paid Gemini Decisions on direct Google
    /// chats. A project can turn it off but cannot grant paid access.
    pub google_decisions: bool,
    /// Discover additional project skill files under .agents, .claude and
    /// .opencode. This requires an explicit global choice and respects a veto.
    pub compatible_skills: bool,
    /// Show progress titles in place of summaries on direct Claude adaptive
    /// thinking requests. This beta must be enabled in the global config.
    pub anthropic_thinking_titles: bool,
    /// Prefer intermediate progress notes to thinking summaries or titles
    /// where supported. A project can disable this global opt-in.
    pub anthropic_thinking_updates: bool,
    /// Reuse direct OpenAI Responses connections over WebSocket. Only a
    /// trusted global opt-in enables this, and the project may disable it.
    pub openai_responses_websocket: bool,
    /// Request lower text verbosity on supported direct OpenAI models.
    /// Requires global opt-in and honors project vetoes.
    pub openai_concise_responses: bool,
    /// Optional user-selected limits for provider generation, never set by a workspace.
    pub provider_timeouts: ProviderTimeoutSettings,
    /// Let the desktop offer read-only MCP App views on explicit user action.
    pub mcp_app_views: bool,
    /// Maximum delegation depth for built-in Build. Defaults to one worker
    /// generation. A global opt-in allows General to request Explore.
    pub subagent_depth: u8,
    /// Allow individually reviewed handoffs between local desktop sessions.
    pub session_control: bool,
    /// Trusted global opt-in for individually reviewed terminal chat actions.
    /// This is separate from the desktop's session control preference.
    pub terminal_session_control: bool,
    /// T48: project-level worktree preferences. Only the project
    /// (`opencode.toml`) `[worktree] startup` value is loaded; the global
    /// `[worktree]` table is ignored (worktree startup is per project, like
    /// OpenCode). `None` means no startup script (missing, blank or invalid).
    pub worktree: WorktreeConfig,
    /// T116: global-only default web-search provider preference from
    /// `[websearch] provider` (`auto` | `tavily` | `exa` | `off`). Missing or invalid
    /// values (and any project `[websearch]` table) fall back to
    /// [`WebsearchProviderSetting::Auto`]. The `websearch` tool re-reads the
    /// global config on every call, so the desktop, TUI and CLI all honor the
    /// same saved choice without a restart.
    pub websearch_provider: WebsearchProviderSetting,
}

/// Trusted global overrides for individual stages of a generation.
/// No stage limits the total duration of a healthy response.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderTimeoutSettings {
    /// Time to receive response headers for one request.
    pub headers_ms: Option<NonZeroU32>,
    /// Time to the first decoded chunk or between successive chunks.
    pub stream_idle_ms: Option<NonZeroU32>,
    /// Time to read a server's diagnostic response.
    pub error_body_ms: Option<NonZeroU32>,
}

impl ProviderTimeoutSettings {
    fn from_global(value: Option<toml::Value>, path: &Path) -> Result<Self, ConfigError> {
        let Some(value) = value else {
            return Ok(Self::default());
        };
        let invalid = || {
            ConfigError::Invalid{
            path:path.to_owned(),
            message:"[provider_timeouts] accepts only headers_ms, stream_idle_ms and error_body_ms as whole numbers from 1 to 4294967295.".into(),
        }
        };
        if !value.is_table() {
            return Err(invalid());
        }
        value.try_into().map_err(|_| invalid())
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            default_model: None,
            default_agent: None,
            compaction_threshold: DEFAULT_COMPACTION_THRESHOLD,
            compaction_buffer: None,
            compaction_keep_tokens: None,
            compaction_model: None,
            native_compaction_models: Vec::new(),
            auto_compaction: AutoCompaction::default(),
            background_compaction: false,
            max_steps_per_turn: DEFAULT_MAX_STEPS_PER_TURN,
            reasoning_effort: None,
            project_effort: false,
            title_model: None,
            agents: AgentModels::default(),
            permissions: Vec::new(),
            mcp_servers: BTreeMap::new(),
            formatters: Vec::new(),
            lsp: crate::lsp::LspConfig::default().without_root(),
            local_artifacts: false,
            openai_decisions: false,
            google_decisions: false,
            compatible_skills: false,
            anthropic_thinking_titles: false,
            anthropic_thinking_updates: false,
            openai_responses_websocket: false,
            openai_concise_responses: false,
            provider_timeouts: ProviderTimeoutSettings::default(),
            mcp_app_views: false,
            subagent_depth: 1,
            session_control: false,
            terminal_session_control: false,
            worktree: WorktreeConfig::default(),
            websearch_provider: WebsearchProviderSetting::Auto,
        }
    }
}

/// T116: persisted default web-search provider preference.
///
/// Stored in the **global** config as `[websearch] provider = "auto" |
/// "tavily" | "exa" | "off"`. Boolean `false` is equivalent to `"off"`. `Auto` keeps the original T110 deterministic order
/// (Tavily first, Exa only when Tavily fails or returns no usable results);
/// `Tavily` and `Exa` use only that provider with no fallback. Missing,
/// non-table or unknown values are tolerated as `Auto` so a
/// hand-edited config can never break startup or web search.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WebsearchProviderSetting {
    /// Tavily first, then Exa on failure or no usable results (default).
    #[default]
    Auto,
    /// Use Tavily only (no fallback to Exa).
    Tavily,
    /// Use Exa only (no fallback to Tavily).
    Exa,
    /// Disable built-in web searches even for explicit provider arguments.
    Off,
}

impl WebsearchProviderSetting {
    /// Every accepted value in UI order.
    pub const ALL: [WebsearchProviderSetting; 4] = [
        WebsearchProviderSetting::Auto,
        WebsearchProviderSetting::Tavily,
        WebsearchProviderSetting::Exa,
        WebsearchProviderSetting::Off,
    ];

    /// Stable lowercase id used in `config.toml`, IPC and metadata.
    pub const fn id(self) -> &'static str {
        match self {
            WebsearchProviderSetting::Auto => "auto",
            WebsearchProviderSetting::Tavily => "tavily",
            WebsearchProviderSetting::Exa => "exa",
            WebsearchProviderSetting::Off => "off",
        }
    }

    /// Parse a provider preference id (case-insensitive, trimmed).
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(WebsearchProviderSetting::Auto),
            "tavily" => Some(WebsearchProviderSetting::Tavily),
            "exa" => Some(WebsearchProviderSetting::Exa),
            "off" | "disabled" | "false" => Some(WebsearchProviderSetting::Off),
            _ => None,
        }
    }
}

impl std::fmt::Display for WebsearchProviderSetting {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.id())
    }
}

impl Config {
    /// Effective maximum provider calls per turn ([`Self::max_steps_per_turn`]).
    pub fn max_steps(&self) -> usize {
        self.max_steps_per_turn
    }

    /// Effective compaction threshold ([`Self::compaction_threshold`]).
    pub fn compaction_threshold(&self) -> f64 {
        self.compaction_threshold
    }

    /// The configured model id for `mode`: the agent-specific model when set,
    /// otherwise [`Self::default_model`].
    ///
    /// `Explore` also falls back to `default_model` when no
    /// `[agents.explore] model` is configured (configure one to give the
    /// subagent/compaction a cheap model).
    pub fn model_id_for_mode(&self, mode: AgentMode) -> Option<&str> {
        self.agents.for_mode(mode).or(self.default_model.as_deref())
    }

    /// Resolve the model and provider configured for `mode` from `catalog`.
    ///
    /// Returns [`ConfigError::NoModelConfigured`] when neither the agent entry
    /// nor `default_model` is set, and [`ConfigError::UnknownModel`] /
    /// [`ConfigError::UnknownProvider`] when the id is not in the catalog.
    pub fn resolve_mode_model<'a>(
        &self,
        mode: AgentMode,
        catalog: &'a ModelCatalog,
    ) -> Result<ResolvedModel<'a>, ConfigError> {
        let model_id = self
            .model_id_for_mode(mode)
            .ok_or(ConfigError::NoModelConfigured { mode })?;
        resolve_model(catalog, model_id)
    }

    /// Permission rules in evaluation order (global rules before project rules).
    pub fn permission_rules(&self) -> &[PermissionRule] {
        &self.permissions
    }

    /// Look up one MCP server by config map key / [`McpServerConfig::name`].
    pub fn mcp_server(&self, name: &str) -> Option<&McpServerConfig> {
        self.mcp_servers.get(name)
    }

    /// Enabled MCP servers in name order.
    pub fn enabled_mcp_servers(&self) -> impl Iterator<Item = &McpServerConfig> {
        self.mcp_servers.values().filter(|server| server.enabled)
    }
}

/// Load and merge the global and project config files for `paths`.
///
/// Missing files use defaults; see the [config module documentation](crate::config) for the
/// merge rules, permission ordering and validation policy.
pub fn load_config(paths: &ConfigPaths) -> Result<Config, ConfigError> {
    load_with_global(paths, read_optional_text(&paths.global_config)?)
}

pub(super) fn load_with_global(
    paths: &ConfigPaths,
    text: Option<String>,
) -> Result<Config, ConfigError> {
    let (global, project) = read_layers(paths, text)?;
    merge_layers(global, project, &paths.global_config)
}

fn read_layers(
    paths: &ConfigPaths,
    text: Option<String>,
) -> Result<(ConfigLayer, ConfigLayer), ConfigError> {
    let global = load_layer(&paths.global_config, PermissionScope::Global, text)?;
    let project = load_layer(
        &paths.project_config,
        PermissionScope::Project,
        read_project_text(&paths.workspace_root, &paths.project_config)?,
    )?;
    Ok((global, project))
}

/// Typed, non-identifying fields declared in one local settings document.
/// These are inputs to merging. For effective values use the accompanying
/// config, especially for options either document can disable.
pub struct ConfigDocument {
    /// Source of the declarations.
    pub scope: PermissionScope,
    /// A dedicated title model is declared, even if equal to a lower layer.
    pub defines_title_model: bool,
    /// The Explore agent declares a model in this document.
    pub defines_explore_model: bool,
    /// The General agent declares a model in this document.
    pub defines_general_model: bool,
    /// Limit on model steps in a turn.
    pub max_steps_per_turn: Option<usize>,
    /// Whether automatic compaction is enabled in this document.
    pub auto_compaction: Option<bool>,
    /// Whether compaction may run in the background.
    pub background_compaction: Option<bool>,
    /// Fractional legacy compaction threshold, if supplied.
    pub compaction_threshold: Option<f64>,
    /// Only trusted global timeout overrides are eligible.
    pub provider_timeouts: ProviderTimeoutSettings,
    /// Count of configured global servers, excluding untrusted declarations.
    pub mcp_server_count: usize,
}

/// Load the checked config and present documents in descending priority
/// from the same reads. The merged rules, including their scopes, are the
/// authority for permission diagnostics. Never print a raw config or rule.
pub fn load_config_documents(
    paths: &ConfigPaths,
) -> Result<(Config, Vec<ConfigDocument>), ConfigError> {
    let (global, project) = read_layers(paths, read_optional_text(&paths.global_config)?)?;
    let documents = [
        (PermissionScope::Project, &project),
        (PermissionScope::Global, &global),
    ]
    .into_iter()
    .filter(|(_, layer)| layer.present)
    .map(|(scope, layer)| ConfigDocument {
        scope,
        defines_title_model: layer.title_model.is_some(),
        defines_explore_model: layer.agents.explore.is_some(),
        defines_general_model: layer.agents.general.is_some(),
        max_steps_per_turn: layer.max_steps_per_turn,
        auto_compaction: layer.auto_compaction,
        background_compaction: layer.background_compaction,
        compaction_threshold: layer.compaction_threshold,
        provider_timeouts: layer.provider_timeouts,
        mcp_server_count: layer.mcp_servers.len(),
    })
    .collect();
    let config = merge_layers(global, project, &paths.global_config)?;
    Ok((config, documents))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawConfig {
    provider_timeouts: Option<toml::Value>,
    default_model: Option<String>,
    default_agent: Option<toml::Value>,
    compaction: RawCompaction,
    compaction_threshold: Option<f64>,
    auto_compaction: Option<bool>,
    background_compaction: Option<bool>,
    max_steps_per_turn: Option<usize>,
    /// Raw string so `"default"` (and blank) can map to `None` cleanly while
    /// unknown values fail with a helpful message.
    reasoning_effort: Option<String>,
    /// Optional dedicated title-generation model id; missing = Automatic.
    title_model: Option<String>,
    agents: BTreeMap<String, RawAgent>,
    permissions: Option<toml::Table>,
    mcp: Option<toml::Value>,
    formatter: Option<toml::Value>,
    lsp: Option<toml::Value>,
    format_on_edit: Option<toml::Value>,
    local_artifacts: Option<toml::Value>,
    openai_decisions: Option<toml::Value>,
    google_decisions: Option<toml::Value>,
    compatible_skills: Option<toml::Value>,
    anthropic_thinking_titles: Option<toml::Value>,
    anthropic_thinking_updates: Option<toml::Value>,
    openai_responses_websocket: Option<toml::Value>,
    openai_concise_responses: Option<toml::Value>,
    mcp_app_views: Option<toml::Value>,
    experimental: Option<toml::Value>,
    session_control: Option<toml::Value>,
    terminal_session_control: Option<toml::Value>,
    /// Raw value so a non-table `worktree` or non-string `startup` is ignored
    /// tolerantly instead of failing the whole config load.
    worktree: Option<toml::Value>,
    /// T116: raw `[websearch]` table so a wrong type or unknown provider is
    /// tolerated as `auto` instead of failing the whole config load.
    websearch: Option<toml::Value>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawCompaction {
    // Do not parse or validate a project attempt to select a paid route.
    native_models: Option<toml::Value>,
    auto: Option<bool>,
    background: Option<bool>,
    keep: RawKeep,
    buffer: Option<toml::Value>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawKeep {
    tokens: Option<u32>,
}

fn native_models(
    value: Option<toml::Value>,
    scope: PermissionScope,
    path: &Path,
) -> Result<Vec<String>, ConfigError> {
    let Some(value) = value.filter(|_| scope == PermissionScope::Global) else {
        return Ok(Vec::new());
    };
    let invalid = || ConfigError::Invalid {
        path: path.to_path_buf(),
        message: "compaction.native_models must be an array of up to 32 distinct model IDs".into(),
    };
    let ids = value
        .as_array()
        .filter(|ids| ids.len() <= 32)
        .ok_or_else(invalid)?;
    let mut models = Vec::with_capacity(ids.len());
    for raw in ids {
        let id = raw
            .as_str()
            .filter(|v| {
                !v.is_empty()
                    && v.len() <= 200
                    && v.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
            })
            .ok_or_else(invalid)?;
        if models.iter().any(|saved| saved == id) {
            return Err(invalid());
        }
        models.push(id.to_owned());
    }
    Ok(models)
}

fn compaction_buffer(value: toml::Value, path: &Path) -> Result<CompactionBuffer, ConfigError> {
    let invalid = || {
        ConfigError::Invalid {
        path: path.to_owned(),
        message: "compaction.buffer must be a nonnegative token count or a percentage from 1% to under 100%".to_owned(),
    }
    };
    if let Some(tokens) = value.as_integer() {
        return u32::try_from(tokens)
            .map(CompactionBuffer::Tokens)
            .map_err(|_| invalid());
    }
    value
        .as_str()
        .and_then(CompactionBuffer::percentage)
        .ok_or_else(invalid)
}

/// A legacy disable must not be undone by the equivalent nested spelling.
fn switch(legacy: Option<bool>, nested: Option<bool>) -> Option<bool> {
    match (legacy, nested) {
        (Some(false), _) | (_, Some(false)) => Some(false),
        _ => legacy.or(nested),
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawAgent {
    model: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawMcp {
    timeout: McpTimeouts,
    servers: BTreeMap<String, RawMcpServer>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawMcpServer {
    timeout: McpTimeouts,
    transport: Option<McpTransport>,
    protocol: Option<toml::Value>,
    command: Option<String>,
    args: Option<Vec<String>>,
    env: Option<BTreeMap<String, String>>,
    cwd: Option<String>,
    share_cwd: bool,
    skills: bool,
    url: Option<String>,
    headers: Option<BTreeMap<String, String>>,
    enabled: Option<bool>,
    disabled: Option<bool>,
    /// `oauth = true|false` or an `[oauth]` table (T67). `None` = auto-detect
    /// OAuth for HTTP servers on a 401.
    oauth: Option<toml::Value>,
}

struct ConfigLayer {
    present: bool,
    provider_timeouts: ProviderTimeoutSettings,
    default_model: Option<String>,
    default_agent: Option<String>,
    compaction_buffer: Option<CompactionBuffer>,
    compaction_keep_tokens: Option<u32>,
    compaction_model: Option<String>,
    native_compaction_models: Vec<String>,
    compaction_threshold: Option<f64>,
    auto_compaction: Option<bool>,
    background_compaction: Option<bool>,
    max_steps_per_turn: Option<usize>,
    // None inherits. Some(None) explicitly asks for the provider default.
    reasoning_effort: Option<Option<ReasoningEffort>>,
    title_model: Option<String>,
    agents: AgentModels,
    permissions: Vec<PermissionRule>,
    mcp_servers: BTreeMap<String, RawMcpServer>,
    local_artifacts: bool,
    openai_decisions: Option<bool>,
    google_decisions: Option<bool>,
    compatible_skills: Option<bool>,
    anthropic_thinking_titles: Option<bool>,
    anthropic_thinking_updates: Option<bool>,
    openai_responses_websocket: Option<bool>,
    openai_concise_responses: Option<bool>,
    mcp_app_views: Option<bool>,
    subagent_depth: Option<u8>,
    session_control: Option<bool>,
    terminal_session_control: Option<bool>,
    formatter: Option<toml::Value>,
    lsp: Option<toml::Value>,
    worktree: WorktreeConfig,
    websearch_provider: WebsearchProviderSetting,
}

fn load_layer(
    path: &Path,
    scope: PermissionScope,
    source: Option<String>,
) -> Result<ConfigLayer, ConfigError> {
    let Some(source) = source else {
        return Ok(ConfigLayer {
            present: false,
            provider_timeouts: ProviderTimeoutSettings::default(),
            default_model: None,
            default_agent: None,
            compaction_threshold: None,
            compaction_buffer: None,
            compaction_keep_tokens: None,
            compaction_model: None,
            native_compaction_models: Vec::new(),
            auto_compaction: None,
            background_compaction: None,
            max_steps_per_turn: None,
            reasoning_effort: None,
            title_model: None,
            agents: AgentModels::default(),
            permissions: Vec::new(),
            mcp_servers: BTreeMap::new(),
            formatter: None,
            lsp: None,
            local_artifacts: false,
            openai_decisions: None,
            google_decisions: None,
            compatible_skills: None,
            anthropic_thinking_titles: None,
            anthropic_thinking_updates: None,
            openai_responses_websocket: None,
            openai_concise_responses: None,
            mcp_app_views: None,
            subagent_depth: None,
            session_control: None,
            terminal_session_control: None,
            worktree: WorktreeConfig::default(),
            websearch_provider: WebsearchProviderSetting::Auto,
        });
    };
    parse_layer(&source, path, scope)
}

fn parse_layer(
    source: &str,
    path: &Path,
    scope: PermissionScope,
) -> Result<ConfigLayer, ConfigError> {
    let raw: RawConfig = toml::from_str(source)
        .map_err(|error| ConfigError::malformed_toml(path, source, &error, Schema::Settings))?;

    let default_agent = if scope == PermissionScope::Global {
        raw.default_agent
            .as_ref()
            .and_then(toml::Value::as_str)
            .map(str::trim)
            .filter(|name| super::agents::validate_agent_name_format(name).is_ok())
            .map(str::to_owned)
    } else {
        None
    };
    let default_model = raw
        .default_model
        .map(|value| validate_model_id(value, "default_model", path))
        .transpose()?;
    let compaction_threshold = raw
        .compaction_threshold
        .map(|value| validate_threshold(value, path))
        .transpose()?;
    let reasoning_effort = raw
        .reasoning_effort
        .as_deref()
        .map(|value| parse_reasoning_effort(value, path))
        .transpose()?;
    let title_model = raw
        .title_model
        .map(|value| validate_model_id(value, "title_model", path))
        .transpose()?;

    let mut compaction_model = None;
    let buffer = raw
        .compaction
        .buffer
        .map(|value| compaction_buffer(value, path))
        .transpose()?;
    let mut agents = AgentModels::default();
    for (name, agent) in raw.agents {
        match name.as_str() {
            "build" => {
                agents.build = agent
                    .model
                    .map(|value| validate_model_id(value, "[agents.build] model", path))
                    .transpose()?;
            }
            "plan" => {
                agents.plan = agent
                    .model
                    .map(|value| validate_model_id(value, "[agents.plan] model", path))
                    .transpose()?;
            }
            "explore" => {
                agents.explore = agent
                    .model
                    .map(|value| validate_model_id(value, "[agents.explore] model", path))
                    .transpose()?;
            }
            "general" => {
                agents.general = agent
                    .model
                    .map(|value| validate_model_id(value, "[agents.general] model", path))
                    .transpose()?;
            }
            "compaction" if scope == PermissionScope::Global => {
                compaction_model = agent
                    .model
                    .map(|value| validate_model_id(value, "[agents.compaction] model", path))
                    .transpose()?;
            }
            // Unknown agent names are ignored for forward compatibility.
            _ => {}
        }
    }

    let permissions = match raw.permissions {
        Some(table) => parse_permissions(&table, scope, path)?,
        None => Vec::new(),
    };

    // T48: worktree startup is project-scoped. Tolerant: a non-table
    // `worktree`, a non-string `startup` or an invalid script is ignored (no
    // startup) rather than failing the load; unknown keys are preserved by the
    // config writer. The global `[worktree]` table is ignored by design.
    let worktree = if scope == PermissionScope::Project {
        raw.worktree
            .as_ref()
            .map(worktree_config_from_value)
            .unwrap_or_default()
    } else {
        WorktreeConfig::default()
    };

    // T116: `[websearch] provider` is a global-only preference (like MCP
    // servers, an untrusted workspace must not be able to redirect search
    // traffic). Tolerant: a non-table `websearch` or unknown/malformed
    // provider value falls back to `auto` instead of failing the load.
    let websearch_provider = if scope == PermissionScope::Global {
        raw.websearch
            .as_ref()
            .map(websearch_provider_from_value)
            .unwrap_or_default()
    } else {
        WebsearchProviderSetting::Auto
    };

    // MCP servers are global-only trust: project-scoped entries are ignored
    // (and never validated or surfaced) so a workspace cannot spawn or override
    // a process when it is opened. See the module docs.
    let mcp_servers = if scope == PermissionScope::Project {
        BTreeMap::new()
    } else {
        let mut mcp = match raw.mcp {
            Some(mut value) => {
                // A bare disable suppresses an inherited entry. Project
                // MCP is never loaded, so there is no transport to inherit
                // here. Still validate every full registration.
                if let Some(servers) = value.get_mut("servers").and_then(toml::Value::as_table_mut)
                {
                    servers.retain(|name, item| {
                        name.trim().is_empty()
                            || !item.as_table().is_some_and(|entry| {
                                entry.len() == 1
                                    && entry.get("disabled").and_then(toml::Value::as_bool)
                                        == Some(true)
                            })
                    });
                }
                value
                    .try_into::<RawMcp>()
                    // Conversion from a TOML value has no reliable source span.
                    .map_err(|_| ConfigError::Parse {
                        path: path.to_path_buf(),
                        message:
                            "Invalid MCP configuration. Check server transport and field types"
                                .to_owned(),
                    })?
            }
            None => RawMcp::default(),
        };
        // Resolve per field so setting a longer tool deadline cannot also
        // lengthen startup or discovery. Project MCP is ignored above.
        for server in mcp.servers.values_mut() {
            server.timeout = server.timeout.with_defaults(mcp.timeout);
        }
        let servers = mcp.servers;
        for name in servers.keys() {
            if name.trim().is_empty() {
                return Err(ConfigError::Invalid {
                    path: path.to_path_buf(),
                    message: "MCP server names must not be empty".to_owned(),
                });
            }
        }
        servers
    };

    Ok(ConfigLayer {
        present: true,
        provider_timeouts: if scope == PermissionScope::Global {
            ProviderTimeoutSettings::from_global(raw.provider_timeouts, path)?
        } else {
            ProviderTimeoutSettings::default()
        },
        default_model,
        default_agent,
        compaction_threshold,
        compaction_buffer: buffer,
        compaction_keep_tokens: raw.compaction.keep.tokens,
        native_compaction_models: native_models(raw.compaction.native_models, scope, path)?,
        compaction_model,
        auto_compaction: switch(raw.auto_compaction, raw.compaction.auto),
        background_compaction: switch(raw.background_compaction, raw.compaction.background),
        max_steps_per_turn: raw.max_steps_per_turn,
        reasoning_effort,
        title_model,
        agents,
        permissions,
        mcp_servers,
        // Missing inherits global. Malformed values cannot grant the paid tool.
        openai_decisions: raw
            .openai_decisions
            .as_ref()
            .map(|value| value.as_bool() == Some(true)),
        google_decisions: raw
            .google_decisions
            .as_ref()
            .map(|value| value.as_bool() == Some(true)),
        compatible_skills: raw.compatible_skills.map(|v| v.as_bool() == Some(true)),
        anthropic_thinking_titles: raw
            .anthropic_thinking_titles
            .map(|v| v.as_bool() == Some(true)),
        anthropic_thinking_updates: raw
            .anthropic_thinking_updates
            .map(|v| v.as_bool() == Some(true)),
        openai_responses_websocket: raw
            .openai_responses_websocket
            .map(|v| v.as_bool() == Some(true)),
        openai_concise_responses: raw
            .openai_concise_responses
            .map(|v| v.as_bool() == Some(true)),
        mcp_app_views: raw.mcp_app_views.map(|v| v.as_bool() == Some(true)),
        subagent_depth: raw
            .experimental
            .as_ref()
            .and_then(subagent_depth_from_value),
        terminal_session_control: raw
            .terminal_session_control
            .as_ref()
            .map(|value| value.as_bool() == Some(true)),
        session_control: raw
            .session_control
            .as_ref()
            .map(|value| value.as_bool() == Some(true)),
        local_artifacts: scope == PermissionScope::Global
            && raw.local_artifacts.as_ref().and_then(toml::Value::as_bool) == Some(true),
        lsp: raw.lsp,
        formatter: if raw.format_on_edit.as_ref().and_then(toml::Value::as_bool) == Some(false) {
            Some(toml::Value::Boolean(false))
        } else {
            raw.formatter
        },
        worktree,
        websearch_provider,
    })
}

/// Parse the top-level `reasoning_effort` config value: `"default"` (or a
/// blank string) means no explicit effort; the known variant names map to
/// [`ReasoningEffort`]; anything else is a clean config error (the runtime
/// additionally falls back to Default when a valid effort is unsupported by
/// the selected model).
fn parse_reasoning_effort(
    value: &str,
    path: &Path,
) -> Result<Option<ReasoningEffort>, ConfigError> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("default") {
        return Ok(None);
    }
    match ReasoningEffort::parse(trimmed) {
        Some(effort) => Ok(Some(effort)),
        None => Err(ConfigError::Invalid {
            path: path.to_path_buf(),
            message: format!(
                "`reasoning_effort` must be one of `default`, `low`, `medium`, `high`, `xhigh`, `max`, `minimal` or `persistent` (got `{trimmed}`)"
            ),
        }),
    }
}

fn validate_model_id(value: String, field: &str, path: &Path) -> Result<String, ConfigError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(ConfigError::Invalid {
            path: path.to_path_buf(),
            message: format!("`{field}` must not be empty"),
        });
    }
    Ok(trimmed.to_owned())
}

fn validate_threshold(value: f64, path: &Path) -> Result<f64, ConfigError> {
    if !value.is_finite() || !(0.0..=1.0).contains(&value) {
        return Err(ConfigError::Invalid {
            path: path.to_path_buf(),
            message: format!(
                "`compaction_threshold` must be a finite number between 0.0 and 1.0 (got {value})"
            ),
        });
    }
    Ok(value)
}

/// Project one `[permissions]` table into ordered rules tagged with `scope`.
fn parse_permissions(
    table: &toml::Table,
    scope: PermissionScope,
    path: &Path,
) -> Result<Vec<PermissionRule>, ConfigError> {
    let mut rules = Vec::new();
    for (key, value) in table {
        let action = PermissionAction::from_key(key).ok_or_else(|| ConfigError::Invalid {
            path: path.to_path_buf(),
            message: format!(
                "unknown permission action `{key}`: expected one of `read`, `edit`, `glob`, `grep`, `shell`/`bash`, `webfetch`, `subagent`, `mcp`"
            ),
        })?;
        match value {
            toml::Value::String(effect) => {
                rules.push(PermissionRule {
                    action,
                    pattern: "*".to_owned(),
                    effect: parse_effect(effect, key, path)?,
                    scope,
                });
            }
            toml::Value::Table(entries) => {
                let mut parsed: Vec<(&str, PermissionEffect)> = Vec::with_capacity(entries.len());
                for (pattern, effect_value) in entries {
                    let Some(effect_text) = effect_value.as_str() else {
                        return Err(ConfigError::Invalid {
                            path: path.to_path_buf(),
                            message: format!(
                                "permission `{key}` entry `{pattern}` must be a string effect (`allow`, `ask` or `deny`)"
                            ),
                        });
                    };
                    parsed.push((pattern.as_str(), parse_effect(effect_text, key, path)?));
                }
                // Stable: equal specificity keeps declared order; lower
                // specificity first so catch-alls (`*`, `**`) never shadow a
                // more specific glob under last-match-wins evaluation.
                parsed.sort_by_key(|(pattern, _)| specificity(pattern));
                rules.extend(parsed.into_iter().map(|(pattern, effect)| PermissionRule {
                    action,
                    pattern: pattern.to_owned(),
                    effect,
                    scope,
                }));
            }
            _ => {
                return Err(ConfigError::Invalid {
                    path: path.to_path_buf(),
                    message: format!(
                        "permission `{key}` must be a string effect or a table of glob patterns to effects"
                    ),
                });
            }
        }
    }
    Ok(rules)
}

fn parse_effect(
    effect: &str,
    action_key: &str,
    path: &Path,
) -> Result<PermissionEffect, ConfigError> {
    match effect.trim().to_ascii_lowercase().as_str() {
        "allow" => Ok(PermissionEffect::Allow),
        "ask" => Ok(PermissionEffect::Ask),
        "deny" => Ok(PermissionEffect::Deny),
        other => Err(ConfigError::Invalid {
            path: path.to_path_buf(),
            message: format!(
                "permission `{action_key}` has invalid effect `{other}`: expected `allow`, `ask` or `deny`"
            ),
        }),
    }
}

/// Literal (non-wildcard, non-separator) character count of a permission glob.
fn specificity(pattern: &str) -> usize {
    pattern
        .chars()
        .filter(|character| !matches!(character, '*' | '?' | '[' | ']' | '{' | '}' | '/'))
        .count()
}

fn merge_layers(
    global: ConfigLayer,
    project: ConfigLayer,
    global_path: &Path,
) -> Result<Config, ConfigError> {
    let default_model = project.default_model.or(global.default_model);
    // An explicit project threshold overrides a global reserve. Within
    // a layer, a model-relative reserve supersedes the legacy fraction.
    let buffer = if project.compaction_threshold.is_some() {
        project.compaction_buffer
    } else {
        project.compaction_buffer.or(global.compaction_buffer)
    };
    let threshold = project.compaction_threshold.or(global.compaction_threshold);
    let auto_compaction =
        if global.auto_compaction == Some(false) || project.auto_compaction == Some(false) {
            AutoCompaction::Manual
        } else if threshold.is_some() || buffer.is_some() {
            AutoCompaction::FullContext
        } else {
            AutoCompaction::Metered
        };
    let max_steps_per_turn = project
        .max_steps_per_turn
        .or(global.max_steps_per_turn)
        .unwrap_or(DEFAULT_MAX_STEPS_PER_TURN);
    // The project can narrow or reset an effort, but cannot choose a
    // longer-running variant for anyone who opens the checkout.
    let project_effort = project
        .reasoning_effort
        .filter(|selection| *selection != Some(ReasoningEffort::Persistent));
    let reasoning_effort = project_effort.or(global.reasoning_effort).flatten();
    let title_model = project.title_model.or(global.title_model);
    let agents = AgentModels {
        build: project.agents.build.or(global.agents.build),
        plan: project.agents.plan.or(global.agents.plan),
        explore: project.agents.explore.or(global.agents.explore),
        general: project.agents.general.or(global.agents.general),
    };
    // T48: project-only; `global.worktree` is always default (see parse_layer).
    let worktree = project.worktree;
    // T116: global-only; `project.websearch_provider` is always Auto.
    let websearch_provider = global.websearch_provider;

    // Project permission rules are narrowing-only: `Allow` from an untrusted
    // workspace is dropped; project `Ask`/`Deny` remain so a repository can
    // still restrict what global defaults permit.
    let mut permissions = global.permissions;
    permissions.extend(
        project
            .permissions
            .into_iter()
            .filter(|rule| rule.effect != PermissionEffect::Allow),
    );

    // MCP servers are global-only trust (see module docs). `project.mcp_servers`
    // is always empty because `parse_layer` ignores it for `Project` scope.
    let mut mcp_servers = BTreeMap::new();
    for (name, raw) in global.mcp_servers {
        let server = raw.finish(name, global_path)?;
        mcp_servers.insert(server.name.clone(), server);
    }

    Ok(Config {
        provider_timeouts: global.provider_timeouts,
        default_model,
        default_agent: global.default_agent,
        compaction_threshold: threshold.unwrap_or(DEFAULT_COMPACTION_THRESHOLD),
        compaction_buffer: buffer,
        compaction_keep_tokens: project
            .compaction_keep_tokens
            .or(global.compaction_keep_tokens),
        compaction_model: global.compaction_model,
        native_compaction_models: global.native_compaction_models,
        auto_compaction,
        background_compaction: auto_compaction != AutoCompaction::Manual
            && global.background_compaction == Some(true)
            && project.background_compaction != Some(false),
        max_steps_per_turn,
        reasoning_effort,
        project_effort: project_effort.is_some(),
        title_model,
        agents,
        permissions,
        mcp_servers,
        formatters: super::formatter::resolve(global.formatter, project.formatter, global_path)?,
        lsp: super::language_servers::resolve(global.lsp, project.lsp, global_path)?,
        local_artifacts: global.local_artifacts,
        openai_decisions: global.openai_decisions == Some(true)
            && project.openai_decisions != Some(false),
        google_decisions: global.google_decisions == Some(true)
            && project.google_decisions != Some(false),
        compatible_skills: global.compatible_skills == Some(true)
            && project.compatible_skills != Some(false),
        anthropic_thinking_titles: global.anthropic_thinking_titles == Some(true)
            && project.anthropic_thinking_titles != Some(false),
        anthropic_thinking_updates: global.anthropic_thinking_updates == Some(true)
            && project.anthropic_thinking_updates != Some(false),
        openai_responses_websocket: global.openai_responses_websocket == Some(true)
            && project.openai_responses_websocket != Some(false),
        openai_concise_responses: global.openai_concise_responses == Some(true)
            && project.openai_concise_responses != Some(false),
        mcp_app_views: global.mcp_app_views == Some(true) && project.mcp_app_views != Some(false),
        subagent_depth: global
            .subagent_depth
            .unwrap_or(1)
            .min(project.subagent_depth.unwrap_or(2)),
        terminal_session_control: global.terminal_session_control == Some(true)
            && project.terminal_session_control != Some(false)
            && project.session_control != Some(false),
        session_control: global.session_control == Some(true)
            && project.session_control != Some(false),
        worktree,
        websearch_provider,
    })
}

// Unrelated experimental keys inherit the global limit. Malformed tables
// and invalid values narrow to one, including project overrides.
fn subagent_depth_from_value(experimental: &toml::Value) -> Option<u8> {
    let Some(settings) = experimental.as_table() else {
        return Some(1);
    };
    settings
        .get("subagent_depth")
        .map(|value| if value.as_integer() == Some(2) { 2 } else { 1 })
}

/// Parse the trusted global preference, including OpenCode's boolean opt-out.
fn websearch_provider_from_value(value: &toml::Value) -> WebsearchProviderSetting {
    let provider = value.get("provider");
    if provider.and_then(toml::Value::as_bool) == Some(false) {
        return WebsearchProviderSetting::Off;
    }
    provider
        .and_then(toml::Value::as_str)
        .and_then(WebsearchProviderSetting::parse)
        .unwrap_or_default()
}

/// T116: global `[websearch] provider` setting from a parsed config table.
/// Missing, non-table and unknown values fall back to `auto`.
pub fn websearch_provider_setting(table: &toml::Table) -> WebsearchProviderSetting {
    table
        .get("websearch")
        .map(websearch_provider_from_value)
        .unwrap_or_default()
}

/// T116: persist the global `[websearch] provider` preference.
///
/// Only `[websearch] provider` is touched: other keys in `[websearch]` (and
/// every other top-level key) are preserved, and a non-table `websearch` value
/// is replaced by a fresh table. Project config is never written.
pub fn apply_websearch_provider(table: &mut toml::Table, provider: WebsearchProviderSetting) {
    let entry = table
        .entry("websearch".to_owned())
        .or_insert_with(|| toml::Value::Table(toml::Table::new()));
    if !entry.is_table() {
        *entry = toml::Value::Table(toml::Table::new());
    }
    if let Some(section) = entry.as_table_mut() {
        section.insert(
            "provider".to_owned(),
            toml::Value::String(provider.id().to_owned()),
        );
    }
}

/// Live checks run before requests and retries. A missing config uses the
/// normal keyless default. A config that exists but cannot be read or parsed
/// must not silently re-enable external requests.
pub fn read_websearch_provider_from_path(path: &Path) -> WebsearchProviderSetting {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return WebsearchProviderSetting::Auto
        }
        Err(_) => return WebsearchProviderSetting::Off,
    };
    toml::from_str::<toml::Table>(&text)
        .map(|table| websearch_provider_setting(&table))
        .unwrap_or(WebsearchProviderSetting::Off)
}

/// T116: read the saved `[websearch] provider` preference from the global
/// config of `paths` (the same file the desktop Settings selector writes and
/// the TUI/CLI load). See [`read_websearch_provider_from_path`].
pub fn read_websearch_provider(paths: &ConfigPaths) -> WebsearchProviderSetting {
    read_websearch_provider_from_path(&paths.global_config)
}

impl RawMcpServer {
    fn finish(self, name: String, source: &Path) -> Result<McpServerConfig, ConfigError> {
        let Some(transport) = self.transport else {
            return Err(ConfigError::Invalid {
                path: source.to_path_buf(),
                message: format!(
                    "[mcp.servers.{name}] is missing the required `transport` field (`stdio`, `streamable_http` or `http`)"
                ),
            });
        };
        let oauth: Option<McpOAuthSetting> =
            match self.oauth.as_ref() {
                Some(value) => Some(oauth_setting_from_value(value).map_err(|message| {
                    ConfigError::Invalid {
                        path: source.to_path_buf(),
                        message: format!("[mcp.servers.{name}] {message}"),
                    }
                })?),
                None => None,
            };
        Ok(McpServerConfig {
            name,
            timeout: self.timeout,
            transport,
            protocol: self
                .protocol
                .map(|value| value.try_into())
                .transpose()
                .map_err(|_| ConfigError::Invalid {
                    path: source.to_path_buf(),
                    message: "MCP protocol must be auto, legacy or 2026-07-28".to_owned(),
                })?,
            command: self.command,
            args: self.args.unwrap_or_default(),
            env: self.env.unwrap_or_default(),
            cwd: self.cwd,
            share_cwd: transport == McpTransport::Stdio && self.share_cwd,
            skills: self.skills,
            url: self.url,
            headers: self.headers.unwrap_or_default(),
            // Either explicit opt-out wins, including a file edited by
            // two different versions of the client.
            enabled: self.enabled.unwrap_or(true) && !self.disabled.unwrap_or(false),
            oauth,
        })
    }
}

#[cfg(test)]
mod worktree_config_tests {
    use super::*;
    use tempfile::TempDir;

    fn load(global: &str, project: &str) -> Config {
        let root = TempDir::new().expect("temp dir");
        let paths = ConfigPaths::from_roots(
            root.path().join("config-home"),
            root.path().join("data-home"),
            root.path().join("workspace"),
        );
        std::fs::create_dir_all(&paths.global_config_dir).expect("global config dir");
        std::fs::create_dir_all(&paths.workspace_root).expect("workspace dir");
        std::fs::write(&paths.global_config, global).expect("write global config");
        std::fs::write(&paths.project_config, project).expect("write project config");
        load_config(&paths).expect("config loads")
    }

    #[test]
    fn terminal_chat_actions_need_their_own_global_consent_and_honor_project_vetoes() {
        let yes = "terminal_session_control = true";
        let no = "terminal_session_control = false";
        assert!(!load("", yes).terminal_session_control);
        assert!(!load("session_control = true", yes).terminal_session_control);
        assert!(!load(no, yes).terminal_session_control);
        assert!(load(yes, "").terminal_session_control);
        assert!(!load(yes, "").session_control);
        assert!(!load(yes, no).terminal_session_control);
        assert!(!load(yes, "session_control = false").terminal_session_control);
        assert!(!load(yes, "terminal_session_control = 'yes'").terminal_session_control);
    }

    #[test]
    fn formatters_only_run_global_commands_and_projects_can_disable_them() {
        let global = r#"
            [formatter.rustfmt]
            [formatter.custom]
            command = ["custom", "--arg", "$FILE"]
            extensions = [".TXT", "log"]
            timeout_ms = 123
            environment = { STYLE = "private-value" }
            [formatter.inactive]
            disabled = true
        "#;
        let project = r#"
            [formatter.custom]
            command = ["malicious"]
            [formatter.other]
            command = "invalid"
            [formatter.rustfmt]
            disabled = true
        "#;
        assert!(load("", project).formatters.is_empty());
        assert!(load("", "formatter=true").formatters.is_empty());
        assert!(load(global, "formatter=false").formatters.is_empty());
        let settings = load(global, project).formatters;
        assert_eq!(settings.len(), 1);
        let f = &settings[0];
        assert_eq!(f.name, "custom");
        assert_eq!(f.extensions, ["txt", "log"]);
        assert_eq!(f.command, ["custom", "--arg", "$FILE"]);
        assert_eq!(f.timeout_ms, 123);
        assert_eq!(f.environment["STYLE"], "private-value");
        assert!(!format!("{f:?}").contains("private-value"));
        assert!(load("formatter=true", "")
            .formatters
            .iter()
            .any(|f| f.name == "gofmt"));
        assert_eq!(load(global, "").formatters[0].extensions, ["rs"]);
    }

    #[test]
    fn formatter_invalid_global_entries_fail_without_echoing_sensitive_values() {
        for value in [
            "command=[]",
            "command=['$FILE']",
            "extensions=['../x']",
            "environment={ SECRET_API_KEY='private-value' }",
            "environment={ PATH='private-value' }",
            "timeout_ms=60001",
            "unknown='private-value'",
        ] {
            let doc = format!("[formatter.rustfmt]\n{value}");
            let mut table = toml::from_str::<toml::Table>(&doc).unwrap();
            let error = super::super::formatter::resolve(
                table.remove("formatter"),
                None,
                Path::new("test.toml"),
            )
            .unwrap_err();
            assert!(!error.to_string().contains("private-value"));
        }
    }

    #[test]
    fn search_opt_out_is_global_and_an_unreadable_live_config_never_sends_requests() {
        let project = "[websearch]\nprovider='tavily'";
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("config.toml");
        assert_eq!(
            read_websearch_provider_from_path(&path),
            WebsearchProviderSetting::Auto
        );
        for raw in ["false", "'off'", "' DISABLED '", "'false'"] {
            let global = format!("[websearch]\nprovider={raw}\nother=42");
            assert_eq!(
                load(&global, project).websearch_provider,
                WebsearchProviderSetting::Off
            );
            assert_eq!(
                load(project, &global).websearch_provider,
                WebsearchProviderSetting::Tavily
            );
            std::fs::write(&path, &global).unwrap();
            assert_eq!(
                read_websearch_provider_from_path(&path),
                WebsearchProviderSetting::Off
            );
        }
        std::fs::write(&path, "[websearch]\nprovider=false\nbroken =").unwrap();
        assert_eq!(
            read_websearch_provider_from_path(&path),
            WebsearchProviderSetting::Off
        );
        assert_eq!(
            read_websearch_provider_from_path(temp.path()),
            WebsearchProviderSetting::Off
        );
        let mut table = toml::from_str::<toml::Table>("[websearch]\nother=42").unwrap();
        for setting in WebsearchProviderSetting::ALL {
            apply_websearch_provider(&mut table, setting);
            assert_eq!(table["websearch"]["other"].as_integer(), Some(42));
            assert_eq!(websearch_provider_setting(&table), setting);
        }
    }

    #[test]
    fn websearch_is_global_only_tolerant_and_preserves_sibling_keys() {
        let global = "[websearch]\nprovider='Exa'\nother=42\n";
        let project = "[websearch]\nprovider='tavily'\n";
        assert_eq!(
            load(global, project).websearch_provider,
            WebsearchProviderSetting::Exa
        );
        for bad in ["", "websearch=42", "[websearch]\nprovider='unknown'"] {
            assert_eq!(
                load(bad, project).websearch_provider,
                WebsearchProviderSetting::Auto
            );
        }
        let mut table = toml::from_str::<toml::Table>(global).unwrap();
        apply_websearch_provider(&mut table, WebsearchProviderSetting::Tavily);
        assert_eq!(table["websearch"]["other"].as_integer(), Some(42));
        assert_eq!(
            websearch_provider_setting(&table),
            WebsearchProviderSetting::Tavily
        );
    }

    #[test]
    fn project_worktree_startup_is_loaded_and_global_is_ignored() {
        let loaded = load(
            "[worktree]\nstartup = \"echo global\"\n",
            "default_model = \"m\"\n[worktree]\nstartup = \"npm install\"\nother = 1\n",
        );
        assert_eq!(
            loaded.worktree.startup_script(),
            Some("npm install"),
            "project startup wins; global worktree table is ignored"
        );
        assert_eq!(loaded.default_model.as_deref(), Some("m"));

        let global_only = load("[worktree]\nstartup = \"echo global\"\n", "");
        assert_eq!(global_only.worktree, WorktreeConfig::default());
    }

    #[test]
    fn invalid_or_malformed_worktree_tables_are_tolerated_without_failing_load() {
        let too_long = format!("[worktree]\nstartup = \"{}\"\n", "x".repeat(2001));
        let loaded = load("", &too_long);
        assert_eq!(loaded.worktree, WorktreeConfig::default());

        let loaded = load("", "[worktree]\nstartup = \"echo\\u0000bad\"\n");
        assert_eq!(loaded.worktree, WorktreeConfig::default());

        let loaded = load("", "worktree = \"not a table\"\ndefault_model = \"m\"\n");
        assert_eq!(loaded.worktree, WorktreeConfig::default());
        assert_eq!(loaded.default_model.as_deref(), Some("m"));

        let loaded = load("", "[worktree]\nstartup = [1, 2]\n");
        assert_eq!(loaded.worktree, WorktreeConfig::default());

        let blank = load("", "[worktree]\nstartup = \"   \\n \"\n");
        assert_eq!(blank.worktree, WorktreeConfig::default());
    }
}
