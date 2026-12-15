//! Built-in `subagent` tool: read-only Explore child runs.
//!
//! [`SubagentConfig`] wires the cheap explore provider/model into an
//! [`AgentRunnerConfig`](super::AgentRunnerConfig) with
//! [`AgentRunnerConfig::with_subagent`](super::AgentRunnerConfig::with_subagent);
//! [`AgentRunner::new`](super::AgentRunner::new) then registers the built-in
//! `subagent` tool automatically (unless a tool named `subagent` is already in
//! the registry). The same cheap provider/model is reused as the summarizer for
//! automatic compaction and as the title model for detached session titling.
//!
//! Calling the tool inside the normal model tool-call loop:
//!
//! 1. validates `prompt` (required string) and `agent` (optional, only
//!    `"explore"` accepted) — malformed arguments and unsupported agents are
//!    [`ToolError::InvalidArguments`];
//! 2. asks the permission system for [`PermissionAction::Subagent`] on the
//!    prompt — a denial never creates a child session or spawns a runner;
//! 3. creates a real child session through
//!    [`MessageStore::create_session`](super::MessageStore::create_session) with
//!    `parent_id = ctx.session_id`, `mode = AgentMode::Explore`, the explore
//!    model id and the same normalized workspace, and emits
//!    [`AgentEvent::SessionCreated`];
//! 4. runs a real child [`AgentRunner`] in [`AgentMode::Explore`] with the
//!    configured explore provider/`ModelSpec`, a concise read-only explore
//!    system prompt, only the parent's read-only tools (**never** `subagent`),
//!    a child [`CancellationToken`] from `ctx.cancel.child_token()` (parent
//!    cancellation propagates), and the same event bus, permission requester,
//!    snapshots, file tracker, store and workspace;
//! 5. returns **only** the child's final assistant text as
//!    [`ToolOutput::content`] — never the child transcript. A child
//!    [`TurnStopReason::Cancelled`] becomes [`ToolError::Cancelled`]; any other
//!    child failure becomes a clear [`ToolError::Other`].
//!
//! Child events carry the child session id; the parent's `ToolCallStarted` /
//! `ToolCallCompleted` events stay on the parent session. No JSON sidecar or
//! network is involved.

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

/// Tool name of the built-in subagent tool.
pub const SUBAGENT_TOOL_NAME: &str = "subagent";

/// The only `agent` argument value accepted by the built-in subagent tool.
pub const EXPLORE_AGENT: &str = "explore";

/// Concise read-only system prompt used for Explore child sessions unless
/// [`SubagentConfig::with_system_prompt`] overrides it.
pub const DEFAULT_EXPLORE_SYSTEM_PROMPT: &str = "You are a read-only Explore subagent. Investigate the workspace to \
answer the parent agent's request, using only the read-only tools you are given. You cannot modify files or run \
shell commands. Be efficient: search and read what you need, then finish with a concise summary of your findings. \
Do not ask the user questions; the parent agent will act on your summary.";

/// Configuration for the cheap explore model/provider.
///
/// Pass it to [`AgentRunnerConfig::with_subagent`](super::AgentRunnerConfig::with_subagent).
/// It both registers the built-in `subagent` tool (Explore child runs use this
/// provider and [`ModelSpec`]) and supplies the cheap model for compaction
/// summaries and detached session titling.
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
    /// Provider used for Explore child sessions (and compaction / titling when
    /// no separate model is wired).
    pub provider: Arc<dyn Provider>,
    /// Cheap model catalog entry used for Explore child sessions.
    pub model: ModelSpec,
    /// Optional override for the child system prompt; `None` uses
    /// [`DEFAULT_EXPLORE_SYSTEM_PROMPT`].
    pub system_prompt: Option<String>,
    /// Optional step budget for Explore child runs; `None` inherits the
    /// parent runner's [`AgentRunnerConfig::max_steps_per_turn`].
    pub max_steps_per_turn: Option<usize>,
}

impl SubagentConfig {
    /// Configure the cheap explore provider and model.
    pub fn new(provider: Arc<dyn Provider>, model: ModelSpec) -> Self {
        Self {
            provider,
            model,
            system_prompt: None,
            max_steps_per_turn: None,
        }
    }

    /// Override the Explore child system prompt.
    pub fn with_system_prompt(mut self, system_prompt: impl Into<String>) -> Self {
        self.system_prompt = Some(system_prompt.into());
        self
    }

    /// Override the Explore child step budget.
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

/// Everything the built-in `subagent` tool needs to spawn Explore child runs.
///
/// Built by [`AgentRunner::new`](super::AgentRunner::new) from the final
/// [`AgentRunnerConfig`], so read-only tools registered via
/// `with_tools` before or after `with_subagent` are all included.
pub(crate) struct SubagentRuntime {
    pub(crate) provider: Arc<dyn Provider>,
    pub(crate) model: ModelSpec,
    pub(crate) system_prompt: String,
    pub(crate) max_steps_per_turn: usize,
    pub(crate) compaction_threshold: f64,
    pub(crate) title_timeout: Duration,
    pub(crate) temperature: Option<f32>,
    pub(crate) reasoning_effort: Option<ReasoningEffort>,
    pub(crate) tool_output_dir: Option<PathBuf>,
    pub(crate) read_only_tools: Vec<Arc<dyn Tool>>,
    pub(crate) store: Arc<dyn MessageStore>,
    pub(crate) events: EventBus,
    pub(crate) permission_requester: Arc<dyn PermissionRequester>,
    pub(crate) file_tracker: Arc<dyn FileTracker>,
    pub(crate) snapshots: Arc<dyn SnapshotManager>,
    pub(crate) lsp_client: Option<Arc<dyn LspClient>>,
}

/// The built-in read-only `subagent` tool.
pub(crate) struct SubagentTool {
    runtime: SubagentRuntime,
}

impl SubagentTool {
    pub(crate) fn new(runtime: SubagentRuntime) -> Self {
        Self { runtime }
    }

    /// Create and run the Explore child session, returning only its final
    /// assistant text.
    async fn run_explore(&self, prompt: &str, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let runtime = &self.runtime;
        let workspace_path = crate::normalize_path(&ctx.workspace_root);
        let spec = SessionSpec::new(workspace_path.clone(), runtime.model.id.clone())
            .with_parent_id(ctx.session_id)
            .with_mode(AgentMode::Explore)
            .with_title(String::new());
        let created = runtime.store.create_session(&spec).map_err(|error| {
            ToolError::Other(format!("failed to create explore child session: {error}"))
        })?;

        runtime.events.publish(AgentEvent::SessionCreated {
            session_id: created.id,
            parent_id: Some(ctx.session_id),
            title: created.title.clone(),
            workspace_path: created.workspace_path.clone(),
            mode: AgentMode::Explore,
            model_id: runtime.model.id.clone(),
            created_at: created.created_at,
        });

        // The child token is derived from the parent's: cancelling the parent
        // turn propagates to the child runner (and its provider stream).
        let child_cancel = ctx.cancel.child_token();
        let child_config = AgentRunnerConfig {
            session_id: created.id,
            provider: Arc::clone(&runtime.provider),
            model: runtime.model.clone(),
            system_prompt: runtime.system_prompt.clone(),
            tools: runtime.read_only_tools.clone(),
            workspace_root: ctx.workspace_root.clone(),
            working_dir: ctx.working_dir.clone(),
            mode: AgentMode::Explore,
            max_steps_per_turn: runtime.max_steps_per_turn,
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
            // The detached titler only runs for the top-level session; an
            // Explore child never titles (and never inherits a title override).
            title_model: None,
            // Never recursive: an Explore child has no subagent configuration
            // and no `subagent` tool in its registry.
            subagent: None,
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
                        "explore subagent failed: {error}"
                    )))
                };
            }
            Err(join_error) => {
                return if child_cancel.is_cancelled() || ctx.cancel.is_cancelled() {
                    Err(ToolError::Cancelled)
                } else {
                    Err(ToolError::Other(format!(
                        "explore subagent task failed: {join_error}"
                    )))
                };
            }
        };

        match outcome.reason {
            TurnStopReason::Completed => {
                let Some(text) = outcome.final_text else {
                    return Err(ToolError::Other(
                        "explore subagent finished without a final answer".to_owned(),
                    ));
                };
                if text.trim().is_empty() {
                    return Err(ToolError::Other(
                        "explore subagent returned an empty answer".to_owned(),
                    ));
                }
                Ok(ToolOutput {
                    content: text,
                    diff: None,
                    metadata: json!({
                        "session_id": created.id.to_string(),
                        "agent": EXPLORE_AGENT,
                        "model_id": runtime.model.id,
                    }),
                    truncated: false,
                })
            }
            TurnStopReason::Cancelled => Err(ToolError::Cancelled),
            TurnStopReason::MaxSteps => Err(ToolError::Other(format!(
                "explore subagent did not finish within {} step(s)",
                runtime.max_steps_per_turn
            ))),
            TurnStopReason::Error => Err(ToolError::Other(
                "explore subagent ended with an error".to_owned(),
            )),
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
            "Run a read-only Explore subagent in a fresh child session and return only its final summary. \
             Use it to investigate the codebase (search, read, inspect structure) without polluting the main \
             context. The Explore subagent cannot modify files, run shell commands or spawn further subagents.",
            json!({
                "type": "object",
                "properties": {
                    "prompt": {
                        "type": "string",
                        "description": "The task for the Explore subagent. Include all context it needs; it starts with a fresh conversation."
                    },
                    "agent": {
                        "type": "string",
                        "enum": [EXPLORE_AGENT],
                        "description": "Agent to run. Defaults to `explore`, the only supported value."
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
        match args.agent.as_deref() {
            None | Some(EXPLORE_AGENT) => {}
            Some(other) => {
                return Err(ToolError::InvalidArguments(format!(
                    "unsupported agent `{other}`; only `{EXPLORE_AGENT}` is available"
                )))
            }
        }
        // Recursion guard: Explore children never advertise `subagent`, and a
        // direct call from an Explore tool context is rejected before any
        // permission prompt or session creation.
        if ctx.agent_mode == AgentMode::Explore {
            return Err(ToolError::Other(format!(
                "the `{SUBAGENT_TOOL_NAME}` tool cannot be invoked from explore mode"
            )));
        }
        ctx.check_permission(PermissionAction::Subagent, args.prompt.clone())
            .await?;
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        self.run_explore(&args.prompt, ctx).await
    }
}
