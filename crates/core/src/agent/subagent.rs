//! Built-in `subagent` tool: read-only Explore and write-capable General child
//! runs (T1.D2, T47).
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
//!    default or `"general"`) — malformed arguments and unsupported agents are
//!    [`ToolError::InvalidArguments`];
//! 2. refuses the write-capable `general` agent when the parent runs in
//!    [`AgentMode::Plan`] (read-only parent; Explore stays available) and
//!    refuses any call from an Explore child context;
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
//!    * both derive a child [`CancellationToken`] from `ctx.cancel.child_token()`
//!      (parent cancellation propagates) and share the event bus, permission
//!      requester, snapshots, file tracker, store and workspace;
//! 6. returns **only** the child's final assistant text as
//!    [`ToolOutput::content`] — never the child transcript. A child
//!    [`TurnStopReason::Cancelled`] becomes [`ToolError::Cancelled`]; any other
//!    child failure becomes a clear [`ToolError::Other`].
//!
//! Child events carry the child session id; the parent's `ToolCallStarted` /
//! `ToolCallCompleted` events stay on the parent session. No JSON sidecar or
//! network is involved. Children never receive the `subagent` tool and always
//! run with `subagent: None` / `general_subagent: None`, so General and Explore
//! children can never recurse.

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
needed. Work autonomously, keep changes minimal and inside the workspace, and never spawn further subagents. \
Finish with a concise summary of what you changed and anything the parent agent should verify. Do not ask the \
user questions; the parent agent will act on your summary.";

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

/// Everything the built-in `subagent` tool needs to spawn Explore/General child
/// runs.
///
/// Built by [`AgentRunner::new`](super::AgentRunner::new) from the final
/// [`AgentRunnerConfig`], so tools registered via `with_tools` before or after
/// `with_subagent` / `with_general_subagent` are all included.
pub(crate) struct SubagentRuntime {
    pub(crate) explore: ExploreRuntime,
    pub(crate) general: Option<GeneralRuntime>,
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

/// Which built-in subagent role a call targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AgentKind {
    Explore,
    General,
}

impl AgentKind {
    fn name(self) -> &'static str {
        match self {
            Self::Explore => EXPLORE_AGENT,
            Self::General => GENERAL_AGENT,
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

    /// Create and run one child session, returning only its final assistant
    /// text.
    async fn run_child(
        &self,
        agent: AgentKind,
        prompt: &str,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let runtime = &self.runtime;
        let (provider, model, system_prompt, tools, mode, max_steps_per_turn, title) = match agent {
            AgentKind::Explore => (
                &runtime.explore.provider,
                &runtime.explore.model,
                runtime.explore.system_prompt.as_str(),
                runtime.explore.tools.as_slice(),
                AgentMode::Explore,
                runtime.explore.max_steps_per_turn,
                // Explore children stay untitled (unchanged from T1.D2).
                String::new(),
            ),
            AgentKind::General => {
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
                )
            }
        };
        let agent_name = agent.name();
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
            permission_requester: Arc::clone(&runtime.permission_requester),
            store: Arc::clone(&runtime.store),
            temperature: runtime.temperature,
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
        ToolDefinition::new(
            SUBAGENT_TOOL_NAME,
            "Run a subagent in a fresh child session and return only its final summary. \
             `explore` (default) is a fast read-only researcher: it can search, read and inspect the workspace \
             but cannot modify files, run shell commands or spawn further subagents. `general` is a write-capable \
             agent for delegated multi-step tasks: it has the full built-in toolset (including file edits and \
             shell), works in the same workspace and cannot spawn further subagents. Use `explore` to investigate \
             without polluting the main context, and `general` to hand off implementation work.",
            json!({
                "type": "object",
                "properties": {
                    "prompt": {
                        "type": "string",
                        "description": "The task for the subagent. Include all context it needs; it starts with a fresh conversation."
                    },
                    "agent": {
                        "type": "string",
                        "enum": [EXPLORE_AGENT, GENERAL_AGENT],
                        "description": "Agent to run: `explore` (read-only research, the default) or `general` (write-capable multi-step tasks)."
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
    /// the Explore subagent available; a `general` call from a Plan parent is
    /// refused at execution time (before any permission prompt or child
    /// session) because a write-capable child must not run under a read-only
    /// parent. Build parents allow both agents.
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
            None | Some(EXPLORE_AGENT) => AgentKind::Explore,
            Some(GENERAL_AGENT) => AgentKind::General,
            Some(other) => {
                return Err(ToolError::InvalidArguments(format!(
                    "unsupported agent `{other}`; available agents are `{EXPLORE_AGENT}` and `{GENERAL_AGENT}`"
                )))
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
        // Explore stays available. No permission prompt or session is created.
        if agent == AgentKind::General && ctx.agent_mode == AgentMode::Plan {
            return Err(ToolError::Other(format!(
                "the `{GENERAL_AGENT}` subagent is write-capable and cannot be invoked from plan mode; only the read-only `{EXPLORE_AGENT}` subagent is available in plan mode. Switch to Build to run a general subagent."
            )));
        }
        if agent == AgentKind::General && self.runtime.general.is_none() {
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
        self.run_child(agent, &args.prompt, ctx).await
    }
}
