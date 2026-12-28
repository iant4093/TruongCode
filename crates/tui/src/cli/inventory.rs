//! Read-only inventory commands: `agents list`, `commands list` and `mcp list`.
//!
//! All three reuse the real loaders and manager from `opencode-integrations`:
//!
//! * `agents list` combines the built-in `build` / `explore` / `general` roles
//!   with the effective custom-agent map from [`load_custom_agents`] (project
//!   overrides global, `agents/` wins over `agent/`), plus the loader's
//!   non-fatal notices;
//! * `commands list` combines the TUI's built-in slash commands with the T79
//!   manager view from [`load_custom_commands`] (every valid project/global
//!   file, including shadowed entries and template bodies), plus notices;
//! * `mcp list` loads the merged config, connects the **enabled** servers
//!   through [`McpManager::connect_all`] (bounded by the startup timeout) to
//!   report real tool/prompt/resource counts and connection errors, and reads
//!   the manager's OAuth auth status. Disabled entries are listed without
//!   spawning; project-scoped MCP servers remain ignored by the config loader.
//!   Server `env`, `headers`, commands and URLs are never printed, so tokens
//!   cannot leak through this listing.
//!
//! None of these commands needs a provider API key or starts an agent turn.

use std::collections::BTreeMap;
use std::io::{self, IsTerminal, Write};

use serde::Serialize;

use opencode_integrations::config::{
    load_config, load_custom_agents, load_custom_commands, ConfigError, ConfigPaths, ConfigScope,
    CustomAgentMode, LoadedCustomAgents, LoadedCustomCommands,
};
use opencode_integrations::mcp::{
    McpAuthState, McpAuthStatus, McpManager, McpServerConfig, McpServerOutcome, McpTransport,
    OAuthTokenStore,
};

use super::stats::layout::{cells, columns, wrap};
use super::{display, render_table};
use crate::tui::completions::builtin_commands;

/// A terminal can display labelled records when a table is too wide. Reuse
/// the projected cells, including model rates, in their original order.
pub(super) fn write_table(
    out: &mut impl Write,
    width: Option<usize>,
    headers: &[&str],
    rows: &[Vec<String>],
) -> io::Result<()> {
    let Some(width) = width else {
        return write!(out, "{}", render_table(headers, rows));
    };
    // Avoid padding an entire page out to a single long ID or tool policy.
    if rows
        .iter()
        .flatten()
        .all(|value| value.chars().count() <= width && cells(&display::label(value)) <= width)
    {
        let table = render_table(headers, rows);
        if table.lines().all(|row| cells(row) <= width) {
            return write!(out, "{table}");
        }
    }
    let indent = if width >= 20 { "  " } else { "" };
    for (i, row) in rows.iter().enumerate() {
        if i > 0 {
            writeln!(out)?;
        }
        let mut padding = "";
        let mut pending = String::new();
        for (heading, value) in headers.iter().zip(row) {
            // Only the model default marker can be empty.
            if value.is_empty() {
                continue;
            }
            let field = format!("{heading} {}", display::label(value));
            if !pending.is_empty() {
                if padding.len() + cells(&pending) + cells(" · ") + cells(&field) > width {
                    wrap(out, width, padding, &pending)?;
                    pending.clear();
                    padding = indent;
                } else {
                    pending.push_str(" · ");
                }
            }
            pending.push_str(&field);
        }
        wrap(out, width, padding, &pending)?;
    }
    Ok(())
}

pub(super) fn print_notices(notices: &[String]) {
    if notices.is_empty() {
        return;
    }
    let width = columns().filter(|_| io::stderr().is_terminal());
    let mut err = io::stderr().lock();
    for notice in notices {
        let result = if let Some(width) = width {
            wrap(
                &mut err,
                width,
                "",
                &format!("warning: {}", display::label(notice)),
            )
        } else {
            writeln!(err, "warning: {notice}")
        };
        if result.is_err() {
            break;
        }
    }
}

// ---------------------------------------------------------------------------
// `agents list`
// ---------------------------------------------------------------------------

/// One row of `agents list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AgentRow {
    /// Built-in or custom agent name.
    pub name: String,
    /// One-line description.
    pub description: String,
    /// `primary`, `subagent` or `all`.
    pub mode: String,
    /// `builtin`, `global` or `project`.
    pub scope: String,
    /// True for the built-in `build`, `explore` and `general` roles.
    pub built_in: bool,
    /// Configured model id; `null` means Automatic (the selected chat model).
    pub model: Option<String>,
    /// Human-readable tool policy summary.
    pub tools: String,
}

/// JSON/human payload of `agents list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AgentsList {
    /// Built-ins first (`build`, `explore`, `general`), then customs by name.
    pub agents: Vec<AgentRow>,
    /// Non-fatal loader notices (skipped invalid definitions, ignored fields).
    pub notices: Vec<String>,
}

/// Load built-in and custom agents for `paths` without touching providers.
pub fn agents_list(paths: &ConfigPaths) -> Result<AgentsList, ConfigError> {
    let (list, _) = load_agent_inventory(paths)?;
    if !list.safe_to_display(paths, AgentProjection::Full) {
        return Err(ConfigError::Invalid {
            path: "<agent inventory>".into(),
            message: PRIVATE_INVENTORY.into(),
        });
    }
    Ok(list)
}

const PRIVATE_INVENTORY: &str =
    "Cannot safely display agent labels. Check your local agent definitions and credential stores.";

pub(super) enum AgentProjection {
    Full,
    DiagnosticNames,
}

impl AgentsList {
    fn safe_to_display(&self, paths: &ConfigPaths, projection: AgentProjection) -> bool {
        let names_only = matches!(projection, AgentProjection::DiagnosticNames);
        let mut labels = Vec::new();
        if !names_only {
            for row in &self.agents {
                labels.extend([
                    row.description.as_str(),
                    row.mode.as_str(),
                    row.scope.as_str(),
                    row.tools.as_str(),
                ]);
                labels.extend(row.model.as_deref());
            }
            labels.extend(self.notices.iter().map(String::as_str));
            if !labels
                .iter()
                .all(|value| super::auth_picker::public_name(value))
            {
                return false;
            }
        }
        // Unlike free-form metadata the loader has already restricted IDs
        // to lowercase ASCII, digits, hyphens and underscores. Check key
        // prefixes at the start so roles such as "task-guide" remain usable.
        for row in &self.agents {
            if ["sk-", "ghp_", "github_pat_"]
                .iter()
                .any(|p| row.name.starts_with(p))
            {
                return false;
            }
            labels.push(row.name.as_str());
        }
        crate::runtime::agent_labels_safe(paths, &labels, names_only)
    }
}

// Refuse the whole projection before emitting anything. Dropping a row or
// replacing its ID could imply a different agent is selectable.
pub(super) fn agent_inventory(
    paths: &ConfigPaths,
    projection: AgentProjection,
) -> Result<(AgentsList, PlanSelection), super::CliError> {
    let (list, plan) =
        load_agent_inventory(paths).map_err(|error| super::debug::config_error(paths, &error))?;
    if !list.safe_to_display(paths, projection) {
        return Err(super::CliError::Message(PRIVATE_INVENTORY.into()));
    }
    Ok((list, plan))
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum PlanSelection {
    BuiltinAlias,
    CustomPrimary,
    Unavailable,
}

impl PlanSelection {
    pub(super) fn guidance(self) -> &'static str {
        match self {
            Self::BuiltinAlias => "--agent plan uses the built-in build agent in read-only Plan mode.",
            Self::CustomPrimary => "--agent plan uses the custom plan agent in read-only Plan mode.",
            Self::Unavailable => "--agent plan is unavailable. Check plan.md or use --agent build --mode plan for read-only planning.",
        }
    }
}

// A plan.md entry reserves this spelling even if its definition was skipped.
// Resolve it from the same scan as the rows without adding a fourth built-in.
fn load_agent_inventory(paths: &ConfigPaths) -> Result<(AgentsList, PlanSelection), ConfigError> {
    let config = load_config(paths)?;
    let loaded: LoadedCustomAgents = load_custom_agents(paths)?;
    let plan = if !loaded.plan_file_present {
        PlanSelection::BuiltinAlias
    } else if loaded
        .agents
        .get("plan")
        .is_some_and(|agent| agent.mode.is_primary_selectable())
    {
        PlanSelection::CustomPrimary
    } else {
        PlanSelection::Unavailable
    };
    let mut agents = vec![
        AgentRow {
            name: "build".to_owned(),
            description: "Built-in primary for the selected chat model. Access depends on mode and permissions."
                .to_owned(),
            mode: "primary".to_owned(),
            scope: "builtin".to_owned(),
            built_in: true,
            model: None,
            tools: "Full toolset (built-in, skill and MCP tools)".to_owned(),
        },
        AgentRow {
            name: "explore".to_owned(),
            description:
                "Read-only research agent selected by the `subagent` tool when no role is specified."
                    .to_owned(),
            mode: "subagent".to_owned(),
            scope: "builtin".to_owned(),
            built_in: true,
            model: config.agents.explore.clone(),
            tools: "Read-only tools only (read, glob, grep, list, webfetch, websearch, …); no edits or shell"
                .to_owned(),
        },
        AgentRow {
            name: "general".to_owned(),
            description: "Write-capable subagent for end-to-end tasks used by the `subagent` tool."
                .to_owned(),
            mode: "subagent".to_owned(),
            scope: "builtin".to_owned(),
            built_in: true,
            model: config.agents.general.clone(),
            tools: "Full toolset except subagent".to_owned(),
        },
    ];
    for definition in loaded.agents.values() {
        agents.push(AgentRow {
            name: definition.name.clone(),
            description: definition
                .display_description()
                .unwrap_or("Custom agent")
                .to_owned(),
            mode: custom_agent_mode_label(definition.mode).to_owned(),
            scope: scope_label(definition.scope).to_owned(),
            built_in: false,
            model: definition.model.clone(),
            tools: definition.tools.summary(),
        });
    }
    Ok((
        AgentsList {
            agents,
            notices: loaded.notices,
        },
        plan,
    ))
}

fn custom_agent_mode_label(mode: CustomAgentMode) -> &'static str {
    match mode {
        CustomAgentMode::Primary => "primary",
        CustomAgentMode::Subagent => "subagent",
        CustomAgentMode::All => "all",
    }
}

fn scope_label(scope: ConfigScope) -> &'static str {
    match scope {
        ConfigScope::Global => "global",
        ConfigScope::Project => "project",
    }
}

// ---------------------------------------------------------------------------
// `commands list`
// ---------------------------------------------------------------------------

/// One row of `commands list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CommandRow {
    /// Command name without the leading slash.
    pub name: String,
    /// One-line description; `null` when a hand-written custom command omits it.
    pub description: Option<String>,
    /// `builtin`, `global` or `project`.
    pub scope: String,
    /// True for TUI built-in slash commands.
    pub built_in: bool,
    /// Custom argument hint, when configured.
    pub hint: Option<String>,
    /// Custom prompt-template body (custom commands only).
    pub template: Option<String>,
    /// True when a same-named project command hides this global file (T79).
    pub shadowed: bool,
    /// True when this project command overrides a same-named global command.
    pub overrides_global: bool,
    /// T91: optional `agent` frontmatter value (desktop execution).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// T91: optional `model` frontmatter value (desktop execution).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// T91: `subtask` frontmatter boolean (omitted when false).
    #[serde(skip_serializing_if = "is_false")]
    pub subtask: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// JSON/human payload of `commands list`.
///
/// Built-ins are the eight config-level slash commands (the reserved
/// `RESERVED_COMMAND_NAMES` set) from the shared [`builtin_commands`] list;
/// the TUI-only `/agent` primary-agent picker (T98) is not part of this
/// published inventory, so its shape is unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CommandsList {
    /// Built-ins in palette order, then custom files (project before shadowed global).
    pub commands: Vec<CommandRow>,
    /// Non-fatal loader notices for skipped malformed/symlinked files.
    pub notices: Vec<String>,
}

/// Load built-in and custom slash commands for `paths`.
pub fn commands_list(paths: &ConfigPaths) -> Result<CommandsList, ConfigError> {
    let loaded: LoadedCustomCommands = load_custom_commands(paths)?;
    let mut commands: Vec<CommandRow> = builtin_commands()
        .into_iter()
        .map(|command| CommandRow {
            name: command.name,
            description: Some(command.description),
            scope: "builtin".to_owned(),
            built_in: true,
            hint: None,
            template: None,
            shadowed: false,
            overrides_global: false,
            agent: None,
            model: None,
            subtask: false,
        })
        .collect();
    for entry in &loaded.entries {
        let definition = &entry.definition;
        commands.push(CommandRow {
            name: definition.name.clone(),
            description: definition.description.clone(),
            scope: scope_label(definition.scope).to_owned(),
            built_in: false,
            hint: definition.argument_hint.clone(),
            template: Some(definition.body.clone()),
            shadowed: entry.shadowed,
            overrides_global: entry.overrides_global,
            agent: definition.agent.clone(),
            model: definition.model.clone(),
            subtask: definition.subtask,
        });
    }
    Ok(CommandsList {
        commands,
        notices: loaded.notices,
    })
}

// ---------------------------------------------------------------------------
// `mcp list`
// ---------------------------------------------------------------------------

/// Secret-free auth state of one MCP server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct McpAuthRow {
    /// `none`, `needs_auth`, `pending`, `authorized` or `error`.
    pub state: String,
    /// Clean detail from the manager (never a token or client secret).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl From<McpAuthStatus> for McpAuthRow {
    fn from(status: McpAuthStatus) -> Self {
        Self {
            state: match status.state {
                McpAuthState::None => "none",
                McpAuthState::NeedsAuth => "needs_auth",
                McpAuthState::Pending => "pending",
                McpAuthState::Authorized => "authorized",
                McpAuthState::Error => "error",
            }
            .to_owned(),
            message: status.message,
        }
    }
}

/// One configured MCP server with its live connection outcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct McpServerRow {
    /// Configured server name.
    pub name: String,
    /// `stdio` or `streamable_http`.
    pub transport: String,
    /// Whether the config entry is enabled (`enabled = false` entries are never spawned).
    pub enabled: bool,
    /// True only when the server completed startup and its tools were registered.
    pub connected: bool,
    /// `connected`, `disabled` or `failed`.
    pub status: String,
    /// OAuth auth state reported by the manager (never tokens).
    pub auth: McpAuthRow,
    /// Number of tools registered from this server (0 unless connected).
    pub tools: usize,
    /// Number of prompts cached at connect time (0 unless connected).
    pub prompts: usize,
    /// Number of resources cached at connect time (0 unless connected).
    pub resources: usize,
    /// Number of resource templates cached at connect time (0 unless connected).
    pub resource_templates: usize,
    /// Clean failure diagnostic for `failed` entries; never secrets.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// JSON/human payload of `mcp list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct McpList {
    /// Every configured server in config (name) order.
    pub servers: Vec<McpServerRow>,
}

/// List configured MCP servers, connecting enabled ones for live counts.
///
/// Connections are concurrent and bounded by the manager's startup timeout.
/// Disabled entries are never spawned. `manager.shutdown()` is always called
/// before returning so stdio children are reaped.
pub async fn mcp_list(paths: &ConfigPaths) -> Result<McpList, ConfigError> {
    paths.validate_global_roots()?;
    let config = load_config(paths)?;
    mcp_inventory(&config, paths, false).await
}

pub(super) async fn mcp_inventory(
    config: &opencode_integrations::config::Config,
    paths: &ConfigPaths,
    progress: bool,
) -> Result<McpList, ConfigError> {
    let manager = McpManager::new().with_oauth_store(OAuthTokenStore::for_paths(paths)?);
    let enabled: Vec<McpServerConfig> = config.enabled_mcp_servers().cloned().collect();
    let outcomes = if enabled.is_empty() {
        Vec::new()
    } else if progress {
        super::mcp_list::progress::connect(&manager, &enabled, &config.mcp_servers, paths).await
    } else {
        manager.connect_all(&enabled).await
    };
    let mut by_name: BTreeMap<String, McpServerOutcome> = outcomes
        .into_iter()
        .map(|outcome| (outcome.name().to_owned(), outcome))
        .collect();

    let mut rows: Vec<McpServerRow> = Vec::with_capacity(config.mcp_servers.len());
    for (name, server) in &config.mcp_servers {
        let outcome = by_name
            .remove(name)
            .unwrap_or_else(|| McpServerOutcome::Disabled { name: name.clone() });
        let auth = McpAuthRow::from(manager.auth_status(name));
        let transport = transport_label(server.transport).to_owned();
        let row = match outcome {
            McpServerOutcome::Connected(info) => McpServerRow {
                name: name.clone(),
                transport,
                enabled: true,
                connected: true,
                status: "connected".to_owned(),
                auth,
                tools: info.tool_count,
                prompts: info.prompt_count,
                resources: info.resource_count,
                resource_templates: info.resource_template_count,
                error: None,
            },
            McpServerOutcome::Disabled { .. } => McpServerRow {
                name: name.clone(),
                transport,
                enabled: false,
                connected: false,
                status: "disabled".to_owned(),
                auth,
                tools: 0,
                prompts: 0,
                resources: 0,
                resource_templates: 0,
                error: None,
            },
            McpServerOutcome::Failed { error, .. } => McpServerRow {
                name: name.clone(),
                transport,
                enabled: true,
                connected: false,
                status: "failed".to_owned(),
                auth,
                tools: 0,
                prompts: 0,
                resources: 0,
                resource_templates: 0,
                error: Some(error),
            },
        };
        rows.push(row);
    }
    manager.shutdown().await;
    Ok(McpList { servers: rows })
}

pub(super) fn transport_label(transport: McpTransport) -> &'static str {
    match transport {
        McpTransport::Stdio => "stdio",
        McpTransport::StreamableHttp => "streamable_http",
    }
}
