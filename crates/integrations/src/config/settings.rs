//! Effective [`Config`], two-layer parsing/merging and permission projection.
//!
//! # Two-layer precedence
//!
//! The global config (`~/.config/opencode-rs/config.toml`) is loaded first and
//! the project config (`<workspace_root>/opencode.toml`) second:
//!
//! * project scalars (`default_model`, `compaction_threshold`,
//!   `max_steps_per_turn`) override global scalars when present;
//! * `[agents.*]` merge per field, so a project `[agents.build] model` keeps a
//!   global `[agents.explore] model` (and a project agent without `model` keeps
//!   the global one);
//! * `[mcp.servers.<name>]` merge per server: a same-name project server
//!   overrides global fields, `args`/`command`/`url`/`cwd`/`transport`/`enabled`
//!   are replaced by the project value when present, and `env`/`headers` merge
//!   key-by-key (project wins); new project servers are added;
//! * permission rules are **added**: all global rules (tagged
//!   [`PermissionScope::Global`]) come first, then all project rules (tagged
//!   [`PermissionScope::Project`]). A project rule can therefore override a
//!   global default (`allow`/`ask`), but it can never weaken an explicit global
//!   `Deny` because [`opencode_core::permission::engine::PermissionEngine`]
//!   treats any matching global `Deny` as absolute.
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

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub use opencode_core::agent::{DEFAULT_COMPACTION_THRESHOLD, DEFAULT_MAX_STEPS_PER_TURN};
use opencode_core::permission::{
    PermissionAction, PermissionEffect, PermissionRule, PermissionScope,
};
use opencode_core::{AgentMode, ModelCatalog};
use serde::Deserialize;

use crate::mcp::{McpServerConfig, McpTransport};

use super::error::ConfigError;
use super::fs_util::read_optional_text;
use super::model::{resolve_model, ResolvedModel};
use super::paths::ConfigPaths;

/// Per-agent model overrides for the three built-in modes.
///
/// A mode without an explicit entry falls back to [`Config::default_model`]
/// when resolving a model (see [`Config::model_id_for_mode`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentModels {
    /// Model id for `build` mode (`[agents.build] model = "..."`).
    pub build: Option<String>,
    /// Model id for `plan` mode (`[agents.plan] model = "..."`).
    pub plan: Option<String>,
    /// Model id for `explore` mode (`[agents.explore] model = "..."`), the cheap
    /// subagent/compaction/titling model.
    pub explore: Option<String>,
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
/// `compaction_threshold: 0.80`, `max_steps_per_turn: 50`, no agent overrides,
/// no permission rules and no MCP servers.
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    /// Model id used when a mode has no explicit `[agents.<mode>] model`.
    pub default_model: Option<String>,
    /// Context-usage fraction at or above which the runner compacts. Default `0.80`.
    pub compaction_threshold: f64,
    /// Maximum provider calls per turn. Default `50`.
    pub max_steps_per_turn: usize,
    /// Per-agent model overrides for `build`, `plan` and `explore`.
    pub agents: AgentModels,
    /// Ordered permission rules: every global rule first, then every project
    /// rule. Within one action, less-specific globs precede more-specific ones
    /// so the engine's last-match-wins evaluation lets specific entries win.
    pub permissions: Vec<PermissionRule>,
    /// MCP servers keyed by config name; `name` inside each value equals the map key.
    pub mcp_servers: BTreeMap<String, McpServerConfig>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            default_model: None,
            compaction_threshold: DEFAULT_COMPACTION_THRESHOLD,
            max_steps_per_turn: DEFAULT_MAX_STEPS_PER_TURN,
            agents: AgentModels::default(),
            permissions: Vec::new(),
            mcp_servers: BTreeMap::new(),
        }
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
    let global = load_layer(&paths.global_config, PermissionScope::Global)?;
    let project = load_layer(&paths.project_config, PermissionScope::Project)?;
    merge_layers(global, project, &paths.global_config, &paths.project_config)
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawConfig {
    default_model: Option<String>,
    compaction_threshold: Option<f64>,
    max_steps_per_turn: Option<usize>,
    agents: BTreeMap<String, RawAgent>,
    permissions: Option<toml::Table>,
    mcp: Option<RawMcp>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawAgent {
    model: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawMcp {
    servers: BTreeMap<String, RawMcpServer>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawMcpServer {
    transport: Option<McpTransport>,
    command: Option<String>,
    args: Option<Vec<String>>,
    env: Option<BTreeMap<String, String>>,
    cwd: Option<String>,
    url: Option<String>,
    headers: Option<BTreeMap<String, String>>,
    enabled: Option<bool>,
}

struct ConfigLayer {
    default_model: Option<String>,
    compaction_threshold: Option<f64>,
    max_steps_per_turn: Option<usize>,
    agents: AgentModels,
    permissions: Vec<PermissionRule>,
    mcp_servers: BTreeMap<String, RawMcpServer>,
}

fn load_layer(path: &Path, scope: PermissionScope) -> Result<ConfigLayer, ConfigError> {
    let Some(source) = read_optional_text(path)? else {
        return Ok(ConfigLayer {
            default_model: None,
            compaction_threshold: None,
            max_steps_per_turn: None,
            agents: AgentModels::default(),
            permissions: Vec::new(),
            mcp_servers: BTreeMap::new(),
        });
    };
    parse_layer(&source, path, scope)
}

fn parse_layer(
    source: &str,
    path: &Path,
    scope: PermissionScope,
) -> Result<ConfigLayer, ConfigError> {
    let raw: RawConfig = toml::from_str(source).map_err(|error| ConfigError::Parse {
        path: path.to_path_buf(),
        message: error.to_string(),
    })?;

    let default_model = raw
        .default_model
        .map(|value| validate_model_id(value, "default_model", path))
        .transpose()?;
    let compaction_threshold = raw
        .compaction_threshold
        .map(|value| validate_threshold(value, path))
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
            // Unknown agent names are ignored for forward compatibility.
            _ => {}
        }
    }

    let permissions = match raw.permissions {
        Some(table) => parse_permissions(&table, scope, path)?,
        None => Vec::new(),
    };

    let mcp_servers = raw.mcp.map(|mcp| mcp.servers).unwrap_or_default();
    for name in mcp_servers.keys() {
        if name.trim().is_empty() {
            return Err(ConfigError::Invalid {
                path: path.to_path_buf(),
                message: "MCP server names must not be empty".to_owned(),
            });
        }
    }

    Ok(ConfigLayer {
        default_model,
        compaction_threshold,
        max_steps_per_turn: raw.max_steps_per_turn,
        agents,
        permissions,
        mcp_servers,
    })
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
                "unknown permission action `{key}`: expected one of `read`, `edit`, `glob`, `grep`, `shell`/`bash`, `webfetch`, `subagent`"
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
    project_path: &Path,
) -> Result<Config, ConfigError> {
    let default_model = project.default_model.or(global.default_model);
    let compaction_threshold = project
        .compaction_threshold
        .or(global.compaction_threshold)
        .unwrap_or(DEFAULT_COMPACTION_THRESHOLD);
    let max_steps_per_turn = project
        .max_steps_per_turn
        .or(global.max_steps_per_turn)
        .unwrap_or(DEFAULT_MAX_STEPS_PER_TURN);
    let agents = AgentModels {
        build: project.agents.build.or(global.agents.build),
        plan: project.agents.plan.or(global.agents.plan),
        explore: project.agents.explore.or(global.agents.explore),
    };

    let mut permissions = global.permissions;
    permissions.extend(project.permissions);

    let mcp_servers = merge_mcp_servers(
        global.mcp_servers,
        project.mcp_servers,
        global_path,
        project_path,
    )?;

    Ok(Config {
        default_model,
        compaction_threshold,
        max_steps_per_turn,
        agents,
        permissions,
        mcp_servers,
    })
}

struct SourcedMcpServer {
    raw: RawMcpServer,
    source: PathBuf,
}

fn merge_mcp_servers(
    global: BTreeMap<String, RawMcpServer>,
    project: BTreeMap<String, RawMcpServer>,
    global_path: &Path,
    project_path: &Path,
) -> Result<BTreeMap<String, McpServerConfig>, ConfigError> {
    let mut merged: BTreeMap<String, SourcedMcpServer> = BTreeMap::new();
    for (name, raw) in global {
        merged.insert(
            name,
            SourcedMcpServer {
                raw,
                source: global_path.to_path_buf(),
            },
        );
    }
    for (name, raw) in project {
        match merged.get_mut(&name) {
            Some(existing) => {
                existing.raw.merge_from(raw);
                existing.source = project_path.to_path_buf();
            }
            None => {
                merged.insert(
                    name,
                    SourcedMcpServer {
                        raw,
                        source: project_path.to_path_buf(),
                    },
                );
            }
        }
    }

    let mut servers = BTreeMap::new();
    for (name, sourced) in merged {
        let server = sourced.raw.finish(name, &sourced.source)?;
        servers.insert(server.name.clone(), server);
    }
    Ok(servers)
}

impl RawMcpServer {
    fn merge_from(&mut self, overlay: RawMcpServer) {
        if overlay.transport.is_some() {
            self.transport = overlay.transport;
        }
        if overlay.command.is_some() {
            self.command = overlay.command;
        }
        if overlay.args.is_some() {
            self.args = overlay.args;
        }
        if let Some(env) = overlay.env {
            let mut merged = self.env.take().unwrap_or_default();
            merged.extend(env);
            self.env = Some(merged);
        }
        if overlay.cwd.is_some() {
            self.cwd = overlay.cwd;
        }
        if overlay.url.is_some() {
            self.url = overlay.url;
        }
        if let Some(headers) = overlay.headers {
            let mut merged = self.headers.take().unwrap_or_default();
            merged.extend(headers);
            self.headers = Some(merged);
        }
        if overlay.enabled.is_some() {
            self.enabled = overlay.enabled;
        }
    }

    fn finish(self, name: String, source: &Path) -> Result<McpServerConfig, ConfigError> {
        let Some(transport) = self.transport else {
            return Err(ConfigError::Invalid {
                path: source.to_path_buf(),
                message: format!(
                    "[mcp.servers.{name}] is missing the required `transport` field (`stdio`, `streamable_http` or `http`)"
                ),
            });
        };
        Ok(McpServerConfig {
            name,
            transport,
            command: self.command,
            args: self.args.unwrap_or_default(),
            env: self.env.unwrap_or_default(),
            cwd: self.cwd,
            url: self.url,
            headers: self.headers.unwrap_or_default(),
            enabled: self.enabled.unwrap_or(true),
        })
    }
}
