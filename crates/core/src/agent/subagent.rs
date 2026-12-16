//! Built-in `subagent` tool: read-only Explore, write-capable General and
//! custom (`.opencode/agents/*.md`, T52) child runs (T1.D2, T47).
//!
//! [`SubagentConfig`] wires a subagent provider/model into an
//! [`AgentRunnerConfig`](super::AgentRunnerConfig) with
//! [`AgentRunnerConfig::with_subagent`](super::AgentRunnerConfig::with_subagent)
//! (Explore) and
//! [`AgentRunnerConfig::with_general_subagent`](super::AgentRunnerConfig::with_general_subagent)
//! (General); [`AgentRunner::new`](super::AgentRunner::new) then registers the
//! built-in `subagent` tool automatically (unless a tool named `subagent` is
//! already in the registry). The Explore provider/model is also reused as the
//! summarizer for automatic compaction and as the title model for detached
//! session titling.
//!
//! Calling the tool inside the normal model tool-call loop:
//!
//! 1. validates `prompt` (required string) and `agent` (optional, `"explore"`
//!    default, `"general"`, or the name of a custom subagent wired through
//!    [`AgentRunnerConfig::with_custom_subagent`](super::AgentRunnerConfig::with_custom_subagent))
//!    — malformed arguments and unknown agents are [`ToolError::InvalidArguments`];
//! 2. refuses write-capable agents (`general` and custom agents whose child
//!    toolset is not entirely read-only) when the parent runs in
//!    [`AgentMode::Plan`] (read-only custom agents and Explore stay available)
//!    and refuses any call from an Explore child context;
//! 3. asks the permission system for [`PermissionAction::Subagent`] on
//!    `"<agent>: <prompt>"` — a denial never creates a child session or spawns
//!    a runner;
//! 4. creates a real child session through
//!    [`MessageStore::create_session`](super::MessageStore::create_session) with
//!    `parent_id = ctx.session_id` and the same normalized workspace, and emits
//!    [`AgentEvent::SessionCreated`];
//! 5. runs a real child [`AgentRunner`]:
//!    * **Explore** — [`AgentMode::Explore`], the configured explore
//!      provider/`ModelSpec`, a concise read-only explore system prompt, only
//!      the parent's read-only tools (**never** `subagent`);
//!    * **General** — [`AgentMode::Build`], the configured general
//!      provider/`ModelSpec`, a concise write-capable system prompt, every
//!      parent tool except `subagent` (built-in read/write/edit/apply_patch/
//!      glob/grep/list/bash/webfetch/todowrite, skills and MCP tools) so real
//!      edits go through the same tools, file tracker, snapshots and permission
//!      requester as the parent, and the session title is the first-prompt
//!      label;
//!    * **Custom** — a child named after the loaded definition: the custom
//!      system prompt (the Markdown body verbatim), the definition's
//!      provider/model when wired, its tool policy applied on top of the
//!      parent's live toolset (allowlist intersected with parent tools; never
//!      `subagent`), the definition's temperature when set, and
//!      [`AgentMode::Explore`] when every resulting child tool is read-only or
//!      [`AgentMode::Build`] otherwise; the session title is the first-prompt
//!      label. T85: a custom agent's own `permission` map is applied through
//!      [`CustomSubagentConfig::with_permission_requester`] — when wired, the
//!      child uses **its own** agent-aware requester (not the parent's), so a
//!      parent's permissions never leak into a custom child and vice versa;
//!      without one it keeps the parent's requester (pre-T85 behavior);
//!    * all derive a child [`CancellationToken`] from `ctx.cancel.child_token()`
//!      (parent cancellation propagates) and share the event bus, snapshots,
//!      file tracker, store and workspace. Explore/General keep the parent's
//!      permission requester; a custom child gets the per-agent requester
//!      above when configured;
//! 6. returns **only** the child's final assistant text as
//!    [`ToolOutput::content`] — never the child transcript. A child
//!    [`TurnStopReason::Cancelled`] becomes [`ToolError::Cancelled`]; any other
//!    child failure becomes a clear [`ToolError::Other`].
//!
//! Child events carry the child session id; the parent's `ToolCallStarted` /
//! `ToolCallCompleted` events stay on the parent session. No JSON sidecar or
//! network is involved. Children never receive the `subagent` tool and always
//! run with `subagent: None` / `general_subagent: None` / no custom agents, so
//! General, Explore and custom children can never recurse.

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::event::{AgentEvent, EventBus, TurnStopReason};
use crate::file_tracker::FileTracker;
use crate::lsp::LspClient;
use crate::mode::AgentMode;
use crate::model::ModelSpec;
use crate::permission::{PermissionAction, PermissionRequester};
use crate::provider::{Provider, ReasoningEffort};
use crate::snapshot::SnapshotManager;
use crate::tool::{Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};

use super::runner::{AgentRunner, AgentRunnerConfig};
use super::store::{MessageStore, SessionSpec};
use super::title::fallback_title;

/// Tool name of the built-in subagent tool.
pub const SUBAGENT_TOOL_NAME: &str = "subagent";

/// The read-only research `agent` argument value (the default).
pub const EXPLORE_AGENT: &str = "explore";

/// The write-capable multi-step `agent` argument value (T47).
pub const GENERAL_AGENT: &str = "general";

/// Concise read-only system prompt used for Explore child sessions unless
/// [`SubagentConfig::with_system_prompt`] overrides it.
pub const DEFAULT_EXPLORE_SYSTEM_PROMPT: &str = "You are a read-only Explore subagent. Investigate the workspace to \
answer the parent agent's request, using only the read-only tools you are given. You cannot modify files or run \
shell commands. Be efficient: search and read what you need, then finish with a concise summary of your findings. \
Do not ask the user questions; the parent agent will act on your summary.";

/// Concise write-capable system prompt used for General child sessions unless
/// [`SubagentConfig::with_system_prompt`] overrides it.
pub const DEFAULT_GENERAL_SYSTEM_PROMPT: &str = "You are a General subagent. Complete the parent agent's task end \
to end using the tools you are given, including reading, searching, editing files and running shell commands when \
needed. When you start a long-running command with `bash` `background: true`, use `bash_output` to read its tail, \
`bash_wait` to block for it, and `bash_kill` to stop it instead of polling or sleeping. Work autonomously, keep \
changes minimal and inside the workspace, and never spawn further subagents. Finish with a concise summary of what \
you changed and anything the parent agent should verify. Do not ask the user questions; the parent agent will act \
on your summary.";

/// Configuration for one subagent role's provider/model wiring.
///
/// Pass it to
/// [`AgentRunnerConfig::with_subagent`](super::AgentRunnerConfig::with_subagent)
/// for the read-only Explore role or
/// [`AgentRunnerConfig::with_general_subagent`](super::AgentRunnerConfig::with_general_subagent)
/// for the write-capable General role. The Explore wiring also supplies the
/// model for compaction summaries and detached session titling.
///
/// ```no_run
/// # use std::sync::Arc;
/// # use opencode_core::agent::{AgentRunnerConfig, SubagentConfig};
/// # use opencode_core::model::ModelSpec;
/// # use opencode_core::provider::Provider;
/// # fn wire(provider: Arc<dyn Provider>, cheap_model: ModelSpec, config: AgentRunnerConfig) -> AgentRunnerConfig {
/// config.with_subagent(SubagentConfig::new(provider, cheap_model))
/// # }
/// ```
#[derive(Clone)]
pub struct SubagentConfig {
    /// Provider used for the child sessions (and, for Explore, compaction /
    /// Automatic titling when no separate model is wired).
    pub provider: Arc<dyn Provider>,
    /// Model catalog entry used for the child sessions.
    pub model: ModelSpec,
    /// Optional override for the child system prompt; `None` uses
    /// [`DEFAULT_EXPLORE_SYSTEM_PROMPT`] (Explore) or
    /// [`DEFAULT_GENERAL_SYSTEM_PROMPT`] (General).
    pub system_prompt: Option<String>,
    /// Optional step budget for child runs; `None` inherits the parent runner's
    /// [`AgentRunnerConfig::max_steps_per_turn`].
    pub max_steps_per_turn: Option<usize>,
}

impl SubagentConfig {
    /// Configure a subagent provider and model.
    pub fn new(provider: Arc<dyn Provider>, model: ModelSpec) -> Self {
        Self {
            provider,
            model,
            system_prompt: None,
            max_steps_per_turn: None,
        }
    }

    /// Override the child system prompt.
    pub fn with_system_prompt(mut self, system_prompt: impl Into<String>) -> Self {
        self.system_prompt = Some(system_prompt.into());
        self
    }

    /// Override the child step budget.
    pub fn with_max_steps_per_turn(mut self, max_steps_per_turn: usize) -> Self {
        self.max_steps_per_turn = Some(max_steps_per_turn);
        self
    }
}

/// How a custom subagent's child toolset is derived from the parent's live
/// tool registry (T52).
///
/// Every policy removes the `subagent` tool, and no policy can add a tool the
/// parent does not have: the parent registry is the ceiling. Unknown names in
/// an allowlist simply match nothing. The name `bash` also covers the
/// background-shell family (`bash_output`, `bash_wait`, `bash_kill`), so an
/// agent denied `bash` cannot reach a parent's background shells either.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CustomSubagentTools {
    /// Every parent tool except `subagent` (the write-capable default).
    All,
    /// Strict allowlist intersected with the parent's tools, minus `subagent`.
    Allow(Vec<String>),
    /// Every parent tool except the listed names (and `subagent`).
    Except(Vec<String>),
}

/// Provider/model/prompt/tool wiring for one custom subagent definition (T52).
///
/// Built by the TUI/desktop runtime from loaded `.opencode/agents/*.md`
/// definitions and attached to [`AgentRunnerConfig`] with
/// [`AgentRunnerConfig::with_custom_subagent`](super::AgentRunnerConfig::with_custom_subagent)
/// (or [`with_custom_subagents`](super::AgentRunnerConfig::with_custom_subagents)).
/// The runtime resolves each definition's optional model override and falls
/// back to Automatic (the selected chat model) before building this config, so
/// the core only ever sees a usable provider/model pair. A custom agent never
/// affects the parent turn, compaction or titling.
#[derive(Clone)]
pub struct CustomSubagentConfig {
    /// Agent name advertised in the `subagent` tool `agent` enum and accepted
    /// as `agent: "<name>"`.
    pub name: String,
    /// Short description shown to the model (tool description) and in
    /// Settings; must be non-empty.
    pub description: String,
    /// Provider used for the child session.
    pub provider: Arc<dyn Provider>,
    /// Model catalog entry used for the child session.
    pub model: ModelSpec,
    /// Child system prompt (the custom agent Markdown body, verbatim).
    pub system_prompt: String,
    /// Tool policy applied on top of the parent's live tool registry.
    pub tools: CustomSubagentTools,
    /// Optional step budget for the child; `None` inherits the parent runner's
    /// [`AgentRunnerConfig::max_steps_per_turn`].
    pub max_steps_per_turn: Option<usize>,
    /// Optional sampling temperature for the child; `None` inherits the
    /// parent runner's configured temperature.
    pub temperature: Option<f32>,
    /// Optional per-agent permission requester for this child (T85).
    ///
    /// The runtime builds it from the custom agent definition's `permission`
    /// map on top of the base permission engine (and the shared denial
    /// tracker). When `Some`, the child uses it instead of the parent runner's
    /// requester, so the child's own map — not the parent agent's — governs
    /// its tool calls. `None` keeps the parent's requester (existing behavior
    /// for callers that do not wire per-agent permissions).
    pub permission_requester: Option<Arc<dyn PermissionRequester>>,
}

impl CustomSubagentConfig {
    /// Wire a custom subagent with the full parent toolset minus `subagent`
    /// (the write-capable default).
    pub fn new(
        name: impl Into<String>,
        description: impl Into<String>,
        provider: Arc<dyn Provider>,
        model: ModelSpec,
        system_prompt: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            provider,
            model,
            system_prompt: system_prompt.into(),
            tools: CustomSubagentTools::All,
            max_steps_per_turn: None,
            temperature: None,
            permission_requester: None,
        }
    }

    /// Apply a tool policy on top of the parent's live tool registry.
    pub fn with_tools(mut self, tools: CustomSubagentTools) -> Self {
        self.tools = tools;
        self
    }

    /// Override the child step budget.
    pub fn with_max_steps_per_turn(mut self, max_steps_per_turn: usize) -> Self {
        self.max_steps_per_turn = Some(max_steps_per_turn);
        self
    }

    /// Set the child sampling temperature.
    pub fn with_temperature(mut self, temperature: f32) -> Self {
        self.temperature = Some(temperature);
        self
    }

    /// Use `requester` for the child's tool-call permissions (T85).
    pub fn with_permission_requester(mut self, requester: Arc<dyn PermissionRequester>) -> Self {
        self.permission_requester = Some(requester);
        self
    }
}

impl fmt::Debug for CustomSubagentConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CustomSubagentConfig")
            .field("name", &self.name)
            .field("description_len", &self.description.len())
            .field("provider", &self.provider.name())
            .field("model", &self.model.id)
            .field("system_prompt_len", &self.system_prompt.len())
            .field("tools", &self.tools)
            .field("max_steps_per_turn", &self.max_steps_per_turn)
            .field("temperature", &self.temperature)
            .field("permission_requester", &self.permission_requester.is_some())
            .finish()
    }
}

impl fmt::Debug for SubagentConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SubagentConfig")
            .field("provider", &self.provider.name())
            .field("model", &self.model.id)
            .field(
                "system_prompt",
                &self.system_prompt.as_ref().map(String::len),
            )
            .field("max_steps_per_turn", &self.max_steps_per_turn)
            .finish()
    }
}

/// Fully resolved Explore child wiring owned by the built-in tool.
pub(crate) struct ExploreRuntime {
    pub(crate) provider: Arc<dyn Provider>,
    pub(crate) model: ModelSpec,
    pub(crate) system_prompt: String,
    pub(crate) max_steps_per_turn: usize,
    pub(crate) tools: Vec<Arc<dyn Tool>>,
}

/// Fully resolved General child wiring owned by the built-in tool.
pub(crate) struct GeneralRuntime {
    pub(crate) provider: Arc<dyn Provider>,
    pub(crate) model: ModelSpec,
    pub(crate) system_prompt: String,
    pub(crate) max_steps_per_turn: usize,
    /// Every parent tool except `subagent` (built-in mutating + read-only
    /// tools, skills and MCP tools) — never `subagent`, so no recursion.
    pub(crate) tools: Vec<Arc<dyn Tool>>,
}

/// Fully resolved custom child wiring owned by the built-in tool (T52).
pub(crate) struct CustomRuntime {
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) provider: Arc<dyn Provider>,
    pub(crate) model: ModelSpec,
    pub(crate) system_prompt: String,
    pub(crate) max_steps_per_turn: usize,
    /// Custom temperature override merged with the parent runner's temperature.
    pub(crate) temperature: Option<f32>,
    /// Parent tools selected by the definition's policy (never `subagent`).
    pub(crate) tools: Vec<Arc<dyn Tool>>,
    /// True only when every resulting child tool reports `is_read_only()`.
    /// Read-only custom agents may run from a Plan parent and use Explore mode.
    pub(crate) read_only: bool,
    /// Per-agent permission requester for this child (T85); `None` inherits the
    /// parent runner's requester.
    pub(crate) permission_requester: Option<Arc<dyn PermissionRequester>>,
}

/// Everything the built-in `subagent` tool needs to spawn Explore/General/custom
/// child runs.
///
/// Built by [`AgentRunner::new`](super::AgentRunner::new) from the final
/// [`AgentRunnerConfig`], so tools registered via `with_tools` before or after
/// `with_subagent` / `with_general_subagent` / `with_custom_subagent` are all
/// included.
pub(crate) struct SubagentRuntime {
    pub(crate) explore: ExploreRuntime,
    pub(crate) general: Option<GeneralRuntime>,
    /// Custom agents sorted by name (deterministic schema order).
    pub(crate) custom: Vec<CustomRuntime>,
    pub(crate) compaction_threshold: f64,
    pub(crate) title_timeout: Duration,
    pub(crate) temperature: Option<f32>,
    pub(crate) reasoning_effort: Option<ReasoningEffort>,
    pub(crate) tool_output_dir: Option<PathBuf>,
    pub(crate) store: Arc<dyn MessageStore>,
    pub(crate) events: EventBus,
    pub(crate) permission_requester: Arc<dyn PermissionRequester>,
    pub(crate) file_tracker: Arc<dyn FileTracker>,
    pub(crate) snapshots: Arc<dyn SnapshotManager>,
    pub(crate) lsp_client: Option<Arc<dyn LspClient>>,
}

/// Which subagent a call targets: a built-in role or a loaded custom agent.
#[derive(Debug, Clone, PartialEq, Eq)]
enum AgentTarget {
    Explore,
    General,
    Custom(String),
}

impl AgentTarget {
    fn name(&self) -> &str {
        match self {
            Self::Explore => EXPLORE_AGENT,
            Self::General => GENERAL_AGENT,
            Self::Custom(name) => name.as_str(),
        }
    }
}

/// The built-in `subagent` tool.
pub(crate) struct SubagentTool {
    runtime: SubagentRuntime,
}

impl SubagentTool {
    pub(crate) fn new(runtime: SubagentRuntime) -> Self {
        Self { runtime }
    }

    /// Human-readable list of selectable agents for error messages.
    fn available_agents(&self) -> String {
        let mut names = vec![format!("`{EXPLORE_AGENT}`"), format!("`{GENERAL_AGENT}`")];
        for custom in &self.runtime.custom {
            names.push(format!("`{}`", custom.name));
        }
        names.join(", ")
    }

    /// Create and run one child session, returning only its final assistant
    /// text.
    async fn run_child(
        &self,
        agent: &AgentTarget,
        prompt: &str,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let runtime = &self.runtime;
        let (provider, model, system_prompt, tools, mode, max_steps_per_turn, title, temperature) =
            match agent {
                AgentTarget::Explore => (
                    &runtime.explore.provider,
                    &runtime.explore.model,
                    runtime.explore.system_prompt.as_str(),
                    runtime.explore.tools.as_slice(),
                    AgentMode::Explore,
                    runtime.explore.max_steps_per_turn,
                    // Explore children stay untitled (unchanged from T1.D2).
                    String::new(),
                    runtime.temperature,
                ),
                AgentTarget::General => {
                    let Some(general) = runtime.general.as_ref() else {
                        return Err(ToolError::Other(format!(
                            "the `{GENERAL_AGENT}` subagent is not configured for this runtime"
                        )));
                    };
                    (
                        &general.provider,
                        &general.model,
                        general.system_prompt.as_str(),
                        general.tools.as_slice(),
                        // General is write-capable: it runs in Build mode so every
                        // built-in mutating tool (and MCP tool) is callable.
                        AgentMode::Build,
                        general.max_steps_per_turn,
                        // General sessions get a task label from the first prompt.
                        fallback_title(prompt),
                        runtime.temperature,
                    )
                }
                AgentTarget::Custom(name) => {
                    let Some(custom) = runtime.custom.iter().find(|entry| entry.name == *name)
                    else {
                        return Err(ToolError::InvalidArguments(format!(
                            "unsupported agent `{name}`; available agents are {}",
                            self.available_agents()
                        )));
                    };
                    (
                        &custom.provider,
                        &custom.model,
                        custom.system_prompt.as_str(),
                        custom.tools.as_slice(),
                        // A custom agent whose resulting tools are all read-only
                        // runs in Explore mode (defense in depth for Plan parents);
                        // anything else gets Build mode and is refused from Plan.
                        if custom.read_only {
                            AgentMode::Explore
                        } else {
                            AgentMode::Build
                        },
                        custom.max_steps_per_turn,
                        // Custom sessions get a task label from the first prompt.
                        fallback_title(prompt),
                        custom.temperature.or(runtime.temperature),
                    )
                }
            };
        let agent_name = agent.name();
        // T85: a custom child applies its own agent permission map (not the
        // parent's) when the runtime wired a per-agent requester for it.
        // Explore/General keep the parent's requester (current behavior).
        let agent_permission_requester = match agent {
            AgentTarget::Custom(name) => runtime
                .custom
                .iter()
                .find(|entry| entry.name == *name)
                .and_then(|custom| custom.permission_requester.clone()),
            AgentTarget::Explore | AgentTarget::General => None,
        };
        let workspace_path = crate::normalize_path(&ctx.workspace_root);
        let spec = SessionSpec::new(workspace_path.clone(), model.id.clone())
            .with_parent_id(ctx.session_id)
            .with_mode(mode)
            .with_title(title);
        let created = runtime.store.create_session(&spec).map_err(|error| {
            ToolError::Other(format!(
                "failed to create {agent_name} child session: {error}"
            ))
        })?;

        runtime.events.publish(AgentEvent::SessionCreated {
            session_id: created.id,
            parent_id: Some(ctx.session_id),
            title: created.title.clone(),
            workspace_path: created.workspace_path.clone(),
            mode,
            model_id: model.id.clone(),
            created_at: created.created_at,
        });

        // The child token is derived from the parent's: cancelling the parent
        // turn propagates to the child runner (and its provider stream).
        let child_cancel = ctx.cancel.child_token();
        let child_config = AgentRunnerConfig {
            session_id: created.id,
            provider: Arc::clone(provider),
            model: model.clone(),
            system_prompt: system_prompt.to_owned(),
            tools: tools.to_vec(),
            workspace_root: ctx.workspace_root.clone(),
            working_dir: ctx.working_dir.clone(),
            mode,
            max_steps_per_turn,
            events: runtime.events.clone(),
            cancel: child_cancel.clone(),
            // Same tracker / snapshots / LSP / permission requester / store as
            // the parent runner (captured when the tool was registered).
            file_tracker: Arc::clone(&runtime.file_tracker),
            snapshots: Arc::clone(&runtime.snapshots),
            lsp_client: runtime.lsp_client.clone(),
            permission_requester: agent_permission_requester
                .unwrap_or_else(|| Arc::clone(&runtime.permission_requester)),
            store: Arc::clone(&runtime.store),
            temperature,
            reasoning_effort: runtime.reasoning_effort,
            tool_output_dir: runtime.tool_output_dir.clone(),
            compaction_threshold: runtime.compaction_threshold,
            title_timeout: runtime.title_timeout,
            // The detached titler only runs for the top-level session; a child
            // never titles (and never inherits a title override).
            title_model: None,
            // Never recursive: a child has no subagent configuration and no
            // `subagent` tool in its registry.
            subagent: None,
            general_subagent: None,
            custom_subagents: Vec::new(),
            // No subagent wiring exists on a child; also never auto-register.
            subagent_tool_enabled: false,
        };
        let child = AgentRunner::new(child_config);

        // Run the child in its own task so a parent tool-future drop still lets
        // the already-cancelled child finish its cancellation path cleanly.
        let child_prompt = prompt.to_owned();
        let join = tokio::spawn(async move { child.run_turn(&child_prompt).await });
        let outcome = match join.await {
            Ok(Ok(outcome)) => outcome,
            Ok(Err(error)) => {
                return if child_cancel.is_cancelled() || ctx.cancel.is_cancelled() {
                    Err(ToolError::Cancelled)
                } else {
                    Err(ToolError::Other(format!(
                        "{agent_name} subagent failed: {error}"
                    )))
                };
            }
            Err(join_error) => {
                return if child_cancel.is_cancelled() || ctx.cancel.is_cancelled() {
                    Err(ToolError::Cancelled)
                } else {
                    Err(ToolError::Other(format!(
                        "{agent_name} subagent task failed: {join_error}"
                    )))
                };
            }
        };

        match outcome.reason {
            TurnStopReason::Completed => {
                let Some(text) = outcome.final_text else {
                    return Err(ToolError::Other(format!(
                        "{agent_name} subagent finished without a final answer"
                    )));
                };
                if text.trim().is_empty() {
                    return Err(ToolError::Other(format!(
                        "{agent_name} subagent returned an empty answer"
                    )));
                }
                Ok(ToolOutput {
                    content: text,
                    diff: None,
                    metadata: json!({
                        "session_id": created.id.to_string(),
                        "agent": agent_name,
                        "model_id": model.id,
                    }),
                    truncated: false,
                    images: Vec::new(),
                })
            }
            TurnStopReason::Cancelled => Err(ToolError::Cancelled),
            TurnStopReason::MaxSteps => Err(ToolError::Other(format!(
                "{agent_name} subagent did not finish within {max_steps_per_turn} step(s)"
            ))),
            TurnStopReason::Error => Err(ToolError::Other(format!(
                "{agent_name} subagent ended with an error"
            ))),
        }
    }
}

/// Arguments accepted by the built-in `subagent` tool.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SubagentArgs {
    prompt: String,
    #[serde(default)]
    agent: Option<String>,
}

#[async_trait]
impl Tool for SubagentTool {
    fn name(&self) -> &str {
        SUBAGENT_TOOL_NAME
    }

    fn definition(&self) -> ToolDefinition {
        let mut agent_names: Vec<String> = vec![EXPLORE_AGENT.to_owned(), GENERAL_AGENT.to_owned()];
        for custom in &self.runtime.custom {
            agent_names.push(custom.name.clone());
        }
        let mut description = String::from(
            "Run a subagent in a fresh child session and return only its final summary. \
             `explore` (default) is a fast read-only researcher: it can search, read and inspect the workspace \
             but cannot modify files, run shell commands or spawn further subagents. `general` is a write-capable \
             agent for delegated multi-step tasks: it has the full built-in toolset (including file edits and \
             shell), works in the same workspace and cannot spawn further subagents. Use `explore` to investigate \
             without polluting the main context, and `general` to hand off implementation work.",
        );
        let agent_description = if self.runtime.custom.is_empty() {
            "Agent to run: `explore` (read-only research, the default) or `general` (write-capable multi-step tasks)."
                .to_owned()
        } else {
            description.push_str(" Custom subagents:");
            for (index, custom) in self.runtime.custom.iter().enumerate() {
                if index > 0 {
                    description.push(';');
                }
                description.push_str(&format!(" `{}` — {}", custom.name, custom.description));
            }
            description.push_str(
                ". Custom subagents run in the same workspace with their own prompt and tool restrictions, \
                 and cannot spawn further subagents.",
            );
            "Agent to run: `explore` (read-only research, the default), `general` (write-capable multi-step tasks), \
             or one of the custom subagents listed in the tool description."
                .to_owned()
        };
        ToolDefinition::new(
            SUBAGENT_TOOL_NAME,
            description,
            json!({
                "type": "object",
                "properties": {
                    "prompt": {
                        "type": "string",
                        "description": "The task for the subagent. Include all context it needs; it starts with a fresh conversation."
                    },
                    "agent": {
                        "type": "string",
                        "enum": agent_names,
                        "description": agent_description
                    }
                },
                "required": ["prompt"],
                "additionalProperties": false
            }),
        )
    }

    fn permission_action(&self) -> Option<PermissionAction> {
        Some(PermissionAction::Subagent)
    }

    /// The tool itself is classified read-only so read-only Plan parents keep
    /// the Explore subagent available; `general` and write-capable custom
    /// calls from a Plan parent are refused at execution time (before any
    /// permission prompt or child session) because a write-capable child must
    /// not run under a read-only parent. Read-only custom agents (every
    /// resulting child tool reports `is_read_only()`) stay available in Plan.
    fn is_read_only(&self) -> bool {
        true
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let args: SubagentArgs = serde_json::from_value(args)
            .map_err(|error| ToolError::InvalidArguments(error.to_string()))?;
        if args.prompt.trim().is_empty() {
            return Err(ToolError::InvalidArguments(
                "`prompt` must not be empty".to_owned(),
            ));
        }
        let agent = match args.agent.as_deref() {
            None | Some(EXPLORE_AGENT) => AgentTarget::Explore,
            Some(GENERAL_AGENT) => AgentTarget::General,
            Some(other) => {
                if self
                    .runtime
                    .custom
                    .iter()
                    .any(|custom| custom.name == other)
                {
                    AgentTarget::Custom(other.to_owned())
                } else {
                    return Err(ToolError::InvalidArguments(format!(
                        "unsupported agent `{other}`; available agents are {}",
                        self.available_agents()
                    )));
                }
            }
        };
        // Recursion guard: children never advertise `subagent`, and a direct
        // call from an Explore tool context is rejected before any permission
        // prompt or session creation.
        if ctx.agent_mode == AgentMode::Explore {
            return Err(ToolError::Other(format!(
                "the `{SUBAGENT_TOOL_NAME}` tool cannot be invoked from explore mode"
            )));
        }
        // A write-capable child must not run under a read-only Plan parent;
        // read-only subagents stay available. No permission prompt or session
        // is created.
        let write_capable = match &agent {
            AgentTarget::Explore => false,
            AgentTarget::General => true,
            AgentTarget::Custom(name) => self
                .runtime
                .custom
                .iter()
                .find(|custom| custom.name == *name)
                .is_some_and(|custom| !custom.read_only),
        };
        if write_capable && ctx.agent_mode == AgentMode::Plan {
            let name = agent.name();
            return Err(ToolError::Other(format!(
                "the `{name}` subagent is write-capable and cannot be invoked from plan mode; only read-only subagents are available in plan mode. Switch to Build to run the `{name}` subagent."
            )));
        }
        if agent == AgentTarget::General && self.runtime.general.is_none() {
            return Err(ToolError::Other(format!(
                "the `{GENERAL_AGENT}` subagent is not configured for this runtime"
            )));
        }
        // Permission target identifies both the agent and its purpose, so
        // `subagent` glob rules can allow/deny e.g. `general: *` or
        // `explore: *` separately.
        let target = format!("{}: {}", agent.name(), args.prompt);
        ctx.check_permission(PermissionAction::Subagent, target)
            .await?;
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        self.run_child(&agent, &args.prompt, ctx).await
    }
}
