//! [`AgentRunner`]: the provider ↔ tool loop for one user turn.
//!
//! # Turn semantics
//!
//! One call to [`AgentRunner::run_turn`] performs:
//!
//! 1. Load the session history from [`MessageStore`], append the new user
//!    `Message { role: User, parts: [Text(prompt)] }` and save it.
//! 2. Loop up to [`AgentRunnerConfig::max_steps_per_turn`] provider calls
//!    (**steps**). Each step builds a [`CompletionRequest`] from the full
//!    history, streams the provider response while racing the cancellation
//!    token, persists the assistant message (content parts + `StepMeta`) and
//!    publishes `StepFinished`.
//! 3. If the assistant message contained tool calls, execute them (read-only
//!    calls concurrently, mutating calls under per-path locks), apply
//!    LLM-bound spillover, persist **one** `Role::Tool` message containing one
//!    `ToolResult` part per call in call order, and continue to the next step.
//! 4. If a step produced no tool calls, the turn is complete.
//!
//! Grouping: all tool results of one assistant message are stored in a single
//! `Role::Tool` message whose parts follow the assistant message's tool-call
//! order. Every `ToolCall` gets a matching `ToolResult` in the next message —
//! including malformed-argument, unknown-tool, cancelled and failed calls —
//! so strict providers (such as Anthropic) always see a valid transcript.
//!
//! # Steps
//!
//! `steps` counts **provider calls attempted**, including a call interrupted by
//! cancellation or a provider error. `StepFinished.step` is 1-based. If the
//! budget is exhausted after a step's tool results were persisted, the runner
//! stops without another provider call and reports
//! [`TurnStopReason::MaxSteps`]. A budget of `0` therefore makes no provider
//! call at all.
//!
//! # Cancellation
//!
//! The shared [`CancellationToken`] is observed while waiting for the provider
//! to open a stream, while consuming the stream, and while tools execute. A
//! pre-cancelled token makes no provider call and persists nothing; the runner
//! emits `TurnFinished { steps: 0, reason: Cancelled }`. Mid-stream
//! cancellation persists the partial assistant message (plus `StepMeta` when
//! any usage chunk was seen) and appends synthetic
//! [`crate::MessagePart::ToolResult`] parts with output
//! [`CANCELLED_BY_USER_OUTPUT`] for every tool call in that partial message.
//! During tool execution, calls without a real result become the same
//! synthetic `"Cancelled by user"` results. Cancellation is **not** an error:
//! `run_turn` returns `Ok(TurnOutcome { reason: TurnStopReason::Cancelled, .. })`
//! and always emits exactly one `TurnFinished { reason: Cancelled }`.
//!
//! A [`CancellationToken`] stays cancelled once fired, so a runner whose token
//! was cancelled reports every later `run_turn` as pre-cancelled too. To run
//! another turn after a cancellation, build a new runner (or a new config with
//! a fresh token) for the same session; the persisted history is already
//! coherent.
//!
//! # Provider errors
//!
//! A provider failure (including a stream that ends without `Done`) emits
//! `AgentEvent::Error { session_id: Some(id), message, fatal: true }`, persists
//! whatever partial assistant content was collected together with synthetic
//! tool results for any emitted tool calls, emits
//! `TurnFinished { reason: Error }` and returns [`AgentError::Provider`].
//! Malformed tool arguments and tool failures are normal `is_error: true` tool
//! results, never fatal errors.
//!
//! # Store failures
//!
//! A [`MessageStore`] failure is reported as [`AgentError::Storage`] after
//! emitting `Error { fatal: true }` and the single `TurnFinished { reason:
//! Error }`. The runner never panics and does not attempt to repair a failing
//! store; if the failure happens after an assistant tool-call message was
//! saved, that partial transcript may remain until the store is writable
//! again. Store failures are the only way an already-saved `ToolCall` can be
//! left without a persisted `ToolResult`.
//!
//! # Events
//!
//! Every event is published on the configured [`EventBus`]. Exactly one
//! `TurnFinished` is emitted on every path (`Completed`, `MaxSteps`,
//! `Cancelled`, `Error`). `ToolCallStarted` is emitted for every tool call in
//! call order before execution; `ToolCallCompleted` is emitted for every call
//! in call order after the tool-result message has been saved. Mid-stream
//! cancellation happens before tool execution, so calls that never started do
//! not produce `ToolCallStarted`/`ToolCallCompleted` events — only their
//! synthetic persisted results.
//!
//! # Cost
//!
//! Every `StepMeta` and `StepFinished` carries
//! `cost_usd = (input_tokens * input_cost_per_mtok + output_tokens *
//! output_cost_per_mtok) / 1_000_000`; see [`compute_cost_usd`].

use std::collections::HashSet;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::event::{AgentEvent, EventBus, TurnStopReason};
use crate::file_tracker::FileTracker;
use crate::lsp::LspClient;
use crate::message::{Message, MessagePart, Role, TokenUsage};
use crate::mode::AgentMode;
use crate::model::ModelSpec;
use crate::now_millis;
use crate::permission::PermissionRequester;
use crate::provider::{Provider, ReasoningEffort};
use crate::snapshot::SnapshotManager;
use crate::tool::{Tool, ToolDefinition};

use super::call::ParsedCall;
use super::dispatch::MutationLocks;
use super::request::{build_completion_request, compute_cost_usd};
use super::store::MessageStore;
use super::stream::{consume_provider_stream, StepAccumulator, StreamStop};
use super::support::{DenyAllPermissionRequester, NoopFileTracker, NoopSnapshotManager};
use super::{AgentError, CANCELLED_BY_USER_OUTPUT};

/// Default maximum number of provider calls per user turn
/// ([`AgentRunnerConfig::max_steps_per_turn`]).
pub const DEFAULT_MAX_STEPS_PER_TURN: usize = 50;

/// Complete configuration for one [`AgentRunner`].
///
/// Every field is public so callers can build the configuration with a struct
/// literal; [`AgentRunnerConfig::new`] provides the required wiring with safe
/// inert defaults for the optional collaborators, and the `with_*` methods
/// refine it. The configuration is retained by the runner (including the
/// shared `Arc` trait objects and the [`CancellationToken`]) for its lifetime.
///
/// Build with [`AgentRunnerConfig::new`]:
///
/// ```no_run
/// # use std::sync::Arc;
/// # use opencode_core::agent::{AgentRunnerConfig, InMemoryMessageStore};
/// # use opencode_core::model::ModelSpec;
/// # use opencode_core::provider::Provider;
/// # fn build(provider: Arc<dyn Provider>, model: ModelSpec) -> AgentRunnerConfig {
/// let store = Arc::new(InMemoryMessageStore::new());
/// AgentRunnerConfig::new(
///     uuid::Uuid::new_v4(),
///     provider,
///     model,
///     "You are a helpful coding agent.",
///     store,
/// )
/// .with_max_steps_per_turn(25)
/// # }
/// ```
pub struct AgentRunnerConfig {
    /// Session whose history is loaded and saved and which is reported on every
    /// emitted event.
    pub session_id: Uuid,
    /// Provider adapter used for every provider call of the turn.
    pub provider: Arc<dyn Provider>,
    /// Catalog entry describing the model: id, output limit, feature flags and
    /// per-million-token pricing.
    pub model: ModelSpec,
    /// System prompt sent with every completion request.
    pub system_prompt: String,
    /// Tool registry. Definitions are sent to the provider in this order and
    /// calls are dispatched by [`Tool::name`]; duplicate names are rejected at
    /// the start of a turn.
    pub tools: Vec<Arc<dyn Tool>>,
    /// Workspace root passed to every [`crate::ToolContext`].
    pub workspace_root: PathBuf,
    /// Working directory passed to every [`crate::ToolContext`] and used to
    /// resolve relative lock keys returned by [`Tool::affected_paths`].
    pub working_dir: PathBuf,
    /// Agent mode passed to every [`crate::ToolContext`] (tools enforce
    /// read-only modes themselves through `ensure_writable`).
    pub mode: AgentMode,
    /// Maximum number of provider calls allowed in one [`AgentRunner::run_turn`]
    /// call. Defaults to [`DEFAULT_MAX_STEPS_PER_TURN`] (`50`); `0` means no
    /// provider call is made and the turn ends with
    /// [`TurnStopReason::MaxSteps`].
    pub max_steps_per_turn: usize,
    /// Event bus for every [`AgentEvent`] published by the runner.
    pub events: EventBus,
    /// Shared cancellation token. Cloning it (or calling
    /// [`AgentRunner::cancel_token`] / [`AgentRunner::cancel`]) lets a UI or
    /// CLI interrupt the turn; the same token is handed to every tool through
    /// `ToolContext::cancel`.
    pub cancel: CancellationToken,
    /// File freshness tracker passed to every tool context.
    pub file_tracker: Arc<dyn FileTracker>,
    /// Snapshot manager passed to every tool context.
    pub snapshots: Arc<dyn SnapshotManager>,
    /// Optional LSP client passed to every tool context.
    pub lsp_client: Option<Arc<dyn LspClient>>,
    /// Permission requester passed to every tool context; tools call
    /// `ToolContext::check_permission` before side effects.
    pub permission_requester: Arc<dyn PermissionRequester>,
    /// Conversation persistence boundary (SQLite adapter or in-memory store).
    pub store: Arc<dyn MessageStore>,
    /// Optional sampling temperature. Forced to `None` when
    /// [`ModelSpec::supports_thinking`] is `true`.
    pub temperature: Option<f32>,
    /// Optional reasoning effort; forwarded only when configured.
    pub reasoning_effort: Option<ReasoningEffort>,
    /// Optional override for the tool-output spillover directory. `None` uses
    /// [`super::default_tool_output_dir`] (`${TMPDIR}/opencode-rs/outputs`).
    /// Tests point this at a per-test temp directory so no state leaks.
    pub tool_output_dir: Option<PathBuf>,
}

impl AgentRunnerConfig {
    /// Start a configuration with the required wiring and inert defaults.
    ///
    /// Required: the session id, provider, model catalog entry, system prompt
    /// and message store. Defaults: no tools, `workspace_root`/`working_dir` of
    /// `.`, [`AgentMode::Build`], [`DEFAULT_MAX_STEPS_PER_TURN`] steps, a fresh
    /// [`EventBus`] (capacity [`EventBus::DEFAULT_CAPACITY`]), a fresh
    /// cancellation token, [`NoopFileTracker`], [`NoopSnapshotManager`], no LSP
    /// client, [`DenyAllPermissionRequester`], no temperature, no reasoning
    /// effort and the default spillover directory.
    ///
    /// Use the `with_*` methods to replace any default.
    pub fn new(
        session_id: Uuid,
        provider: Arc<dyn Provider>,
        model: ModelSpec,
        system_prompt: impl Into<String>,
        store: Arc<dyn MessageStore>,
    ) -> Self {
        Self {
            session_id,
            provider,
            model,
            system_prompt: system_prompt.into(),
            tools: Vec::new(),
            workspace_root: PathBuf::from("."),
            working_dir: PathBuf::from("."),
            mode: AgentMode::Build,
            max_steps_per_turn: DEFAULT_MAX_STEPS_PER_TURN,
            events: EventBus::default(),
            cancel: CancellationToken::new(),
            file_tracker: Arc::new(NoopFileTracker),
            snapshots: Arc::new(NoopSnapshotManager),
            lsp_client: None,
            permission_requester: Arc::new(DenyAllPermissionRequester),
            store,
            temperature: None,
            reasoning_effort: None,
            tool_output_dir: None,
        }
    }

    /// Replace the tool registry.
    pub fn with_tools(mut self, tools: Vec<Arc<dyn Tool>>) -> Self {
        self.tools = tools;
        self
    }

    /// Set both the workspace root and the working directory.
    pub fn with_workspace(mut self, workspace_root: PathBuf, working_dir: PathBuf) -> Self {
        self.workspace_root = workspace_root;
        self.working_dir = working_dir;
        self
    }

    /// Set the agent mode passed to tool contexts.
    pub fn with_mode(mut self, mode: AgentMode) -> Self {
        self.mode = mode;
        self
    }

    /// Set the per-turn provider-call budget.
    pub fn with_max_steps_per_turn(mut self, max_steps_per_turn: usize) -> Self {
        self.max_steps_per_turn = max_steps_per_turn;
        self
    }

    /// Replace the event bus.
    pub fn with_events(mut self, events: EventBus) -> Self {
        self.events = events;
        self
    }

    /// Replace the shared cancellation token.
    pub fn with_cancel(mut self, cancel: CancellationToken) -> Self {
        self.cancel = cancel;
        self
    }

    /// Replace the file tracker passed to tools.
    pub fn with_file_tracker(mut self, file_tracker: Arc<dyn FileTracker>) -> Self {
        self.file_tracker = file_tracker;
        self
    }

    /// Replace the snapshot manager passed to tools.
    pub fn with_snapshots(mut self, snapshots: Arc<dyn SnapshotManager>) -> Self {
        self.snapshots = snapshots;
        self
    }

    /// Set the optional LSP client passed to tools.
    pub fn with_lsp_client(mut self, lsp_client: Option<Arc<dyn LspClient>>) -> Self {
        self.lsp_client = lsp_client;
        self
    }

    /// Replace the permission requester passed to tools.
    pub fn with_permission_requester(
        mut self,
        permission_requester: Arc<dyn PermissionRequester>,
    ) -> Self {
        self.permission_requester = permission_requester;
        self
    }

    /// Set the sampling temperature (ignored by thinking models).
    pub fn with_temperature(mut self, temperature: Option<f32>) -> Self {
        self.temperature = temperature;
        self
    }

    /// Set the reasoning effort forwarded to the provider.
    pub fn with_reasoning_effort(mut self, reasoning_effort: Option<ReasoningEffort>) -> Self {
        self.reasoning_effort = reasoning_effort;
        self
    }

    /// Override the tool-output spillover directory.
    pub fn with_tool_output_dir(mut self, tool_output_dir: Option<PathBuf>) -> Self {
        self.tool_output_dir = tool_output_dir;
        self
    }
}

impl fmt::Debug for AgentRunnerConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AgentRunnerConfig")
            .field("session_id", &self.session_id)
            .field("provider", &self.provider.name())
            .field("model", &self.model.id)
            .field("tools", &self.tools.len())
            .field("workspace_root", &self.workspace_root)
            .field("working_dir", &self.working_dir)
            .field("mode", &self.mode)
            .field("max_steps_per_turn", &self.max_steps_per_turn)
            .field("lsp_enabled", &self.lsp_client.is_some())
            .field("temperature", &self.temperature)
            .field("reasoning_effort", &self.reasoning_effort)
            .field("tool_output_dir", &self.tool_output_dir)
            .finish_non_exhaustive()
    }
}

impl Clone for AgentRunnerConfig {
    fn clone(&self) -> Self {
        Self {
            session_id: self.session_id,
            provider: Arc::clone(&self.provider),
            model: self.model.clone(),
            system_prompt: self.system_prompt.clone(),
            tools: self.tools.clone(),
            workspace_root: self.workspace_root.clone(),
            working_dir: self.working_dir.clone(),
            mode: self.mode,
            max_steps_per_turn: self.max_steps_per_turn,
            events: self.events.clone(),
            cancel: self.cancel.clone(),
            file_tracker: Arc::clone(&self.file_tracker),
            snapshots: Arc::clone(&self.snapshots),
            lsp_client: self.lsp_client.clone(),
            permission_requester: Arc::clone(&self.permission_requester),
            store: Arc::clone(&self.store),
            temperature: self.temperature,
            reasoning_effort: self.reasoning_effort,
            tool_output_dir: self.tool_output_dir.clone(),
        }
    }
}

/// Result of one [`AgentRunner::run_turn`] call.
///
/// A cancelled turn is a successful call with
/// [`reason`](TurnOutcome::reason) == [`TurnStopReason::Cancelled`]; a provider
/// or store failure returns `Err(AgentError)` instead.
#[derive(Debug, Clone, PartialEq)]
pub struct TurnOutcome {
    /// Session the turn ran in.
    pub session_id: Uuid,
    /// Number of provider calls attempted in this turn (including a call
    /// interrupted by cancellation or a provider error).
    pub steps: u32,
    /// Why the turn ended.
    pub reason: TurnStopReason,
    /// Id of the last assistant message persisted during this turn, if any.
    ///
    /// For a completed turn this is the final assistant message; for a
    /// cancelled or `MaxSteps` turn it is the last partial/tool-call message.
    /// `None` when no assistant message was persisted (for example a
    /// pre-cancelled turn).
    pub final_message_id: Option<Uuid>,
    /// Concatenated `Text` parts of the last assistant message persisted during
    /// this turn. `None` when the turn persisted no assistant message or when
    /// that message has no `Text` part.
    pub final_text: Option<String>,
}

impl TurnOutcome {
    /// Whether the turn ended because it was cancelled (CLI exit code `130`).
    pub fn is_cancelled(&self) -> bool {
        self.reason == TurnStopReason::Cancelled
    }
}

/// Drives the provider ↔ tool loop for one session.
///
/// The runner owns the [`AgentRunnerConfig`] and a set of per-path mutation
/// locks shared across its turns. It is cheaply cloneable (`Arc` handles
/// inside), `Send + Sync`, and [`AgentRunner::run_turn`] takes `&self`, so a
/// UI/CLI can hold the runner, clone it into a task and cancel it through its
/// [`CancellationToken`].
///
/// Turns on one runner are serialized through an internal async lock so two
/// concurrent `run_turn` callers cannot interleave user prompts and assistant
/// steps in the same session history. Different sessions use different
/// runners.
#[derive(Clone)]
pub struct AgentRunner {
    pub(crate) config: AgentRunnerConfig,
    pub(crate) locks: Arc<MutationLocks>,
    turn_lock: Arc<Mutex<()>>,
}

impl fmt::Debug for AgentRunner {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AgentRunner")
            .field("session_id", &self.config.session_id)
            .field("model", &self.config.model.id)
            .field("mode", &self.config.mode)
            .field("max_steps_per_turn", &self.config.max_steps_per_turn)
            .field("tools", &self.config.tools.len())
            .finish_non_exhaustive()
    }
}

impl AgentRunner {
    /// Create a runner from a complete configuration.
    pub fn new(config: AgentRunnerConfig) -> Self {
        Self {
            config,
            locks: Arc::new(MutationLocks::new()),
            turn_lock: Arc::new(Mutex::new(())),
        }
    }

    /// The configuration this runner was built with.
    pub fn config(&self) -> &AgentRunnerConfig {
        &self.config
    }

    /// The session id used for history and events.
    pub fn session_id(&self) -> Uuid {
        self.config.session_id
    }

    /// A clone of the shared cancellation token.
    ///
    /// Calling [`CancellationToken::cancel`] on it interrupts the current turn
    /// at the next await point (provider stream, tool execution).
    pub fn cancel_token(&self) -> CancellationToken {
        self.config.cancel.clone()
    }

    /// Request cancellation of the current turn through the shared token.
    pub fn cancel(&self) {
        self.config.cancel.cancel();
    }

    /// Whether the shared cancellation token has been cancelled.
    pub fn is_cancelled(&self) -> bool {
        self.config.cancel.is_cancelled()
    }

    /// Run one user turn: persist `prompt`, loop provider ↔ tools until the
    /// model answers without tool calls, the step budget is exhausted, the turn
    /// is cancelled, or a provider/store failure aborts it.
    ///
    /// See the [`crate::agent`] module documentation for the full state
    /// machine, cancellation and error semantics and the exact event contract.
    ///
    /// # Errors
    ///
    /// * [`AgentError::Config`] — the tool registry is invalid (duplicate
    ///   names or a definition name that differs from `Tool::name`). Returned
    ///   before any provider call, after emitting `Error` and `TurnFinished`.
    /// * [`AgentError::Storage`] — the [`MessageStore`] failed to load or save
    ///   a message.
    /// * [`AgentError::Provider`] — the provider failed to start or stream a
    ///   completion, or a stream ended without `Done`.
    ///
    /// Cancellation is not an error: it returns
    /// `Ok(TurnOutcome { reason: TurnStopReason::Cancelled, .. })`.
    pub async fn run_turn(&self, prompt: &str) -> Result<TurnOutcome, AgentError> {
        let config = &self.config;
        let session_id = config.session_id;

        // A pre-cancelled turn must not call the provider and persists nothing.
        if config.cancel.is_cancelled() {
            return Ok(self.finish_turn(0, TurnStopReason::Cancelled, None));
        }

        // Serialize turns on this runner: one turn at a time keeps concurrent
        // callers from interleaving prompts/steps in the same session history.
        let _turn = self.turn_lock.lock().await;
        if config.cancel.is_cancelled() {
            return Ok(self.finish_turn(0, TurnStopReason::Cancelled, None));
        }

        let tool_definitions = match self.tool_definitions() {
            Ok(definitions) => definitions,
            Err(error) => return Err(self.abort_turn(0, error)),
        };

        let mut history = match config.store.load_messages(session_id) {
            Ok(messages) => messages,
            Err(error) => return Err(self.abort_turn(0, error)),
        };
        let user_message = Message::text(session_id, Role::User, prompt, now_millis());
        if let Err(error) = config.store.save_message(&user_message) {
            return Err(self.abort_turn(0, error));
        }
        history.push(user_message);

        let max_steps = u32::try_from(config.max_steps_per_turn).unwrap_or(u32::MAX);
        let mut steps: u32 = 0;
        let mut last_assistant: Option<Message> = None;

        loop {
            if config.cancel.is_cancelled() {
                return Ok(self.finish_turn(
                    steps,
                    TurnStopReason::Cancelled,
                    last_assistant.as_ref(),
                ));
            }
            if steps >= max_steps {
                return Ok(self.finish_turn(
                    steps,
                    TurnStopReason::MaxSteps,
                    last_assistant.as_ref(),
                ));
            }

            steps = steps.saturating_add(1);
            let step_number = steps;
            let assistant_id = Uuid::new_v4();
            let request = build_completion_request(config, &tool_definitions, &history);

            // Open the provider stream, racing cancellation so a stalled
            // provider cannot delay a cancelled turn.
            let provider_result = tokio::select! {
                biased;
                _ = config.cancel.cancelled() => {
                    return Ok(self.finish_turn(steps, TurnStopReason::Cancelled, last_assistant.as_ref()));
                }
                result = config.provider.stream(request) => result,
            };

            let mut stream = match provider_result {
                Ok(stream) => stream,
                Err(error) => {
                    // The stream never opened: there is no partial content to
                    // persist. History ends with the user message, which is
                    // valid for the next turn.
                    self.emit(AgentEvent::Error {
                        session_id: Some(session_id),
                        message: error.to_string(),
                        fatal: true,
                    });
                    self.emit(AgentEvent::TurnFinished {
                        session_id,
                        steps,
                        reason: TurnStopReason::Error,
                    });
                    return Err(AgentError::Provider(error));
                }
            };

            let mut accumulator = StepAccumulator::new();
            let stop = consume_provider_stream(
                &mut stream,
                &config.cancel,
                &mut accumulator,
                session_id,
                assistant_id,
                &config.events,
            )
            .await;
            // Dropping the stream ends the in-flight provider request.
            drop(stream);

            match stop {
                StreamStop::Cancelled => {
                    let calls = accumulator.finish_pending();
                    let saved = self.persist_interrupted_message(
                        assistant_id,
                        accumulator.parts,
                        &calls,
                        CANCELLED_BY_USER_OUTPUT,
                        accumulator.usage,
                        accumulator.saw_usage,
                    );
                    match saved {
                        Ok(message) => {
                            if let Some(message) = message {
                                last_assistant = Some(message);
                            }
                            return Ok(self.finish_turn(
                                steps,
                                TurnStopReason::Cancelled,
                                last_assistant.as_ref(),
                            ));
                        }
                        Err(error) => return Err(self.abort_turn(steps, error)),
                    }
                }
                StreamStop::Failed(error) => {
                    let calls = accumulator.finish_pending();
                    let synthetic =
                        format!("Tool not executed because the provider stream failed: {error}");
                    self.emit(AgentEvent::Error {
                        session_id: Some(session_id),
                        message: error.to_string(),
                        fatal: true,
                    });
                    let saved = self.persist_interrupted_message(
                        assistant_id,
                        accumulator.parts,
                        &calls,
                        &synthetic,
                        accumulator.usage,
                        accumulator.saw_usage,
                    );
                    self.emit(AgentEvent::TurnFinished {
                        session_id,
                        steps,
                        reason: TurnStopReason::Error,
                    });
                    return match saved {
                        Ok(_) => Err(AgentError::Provider(error)),
                        Err(store_error) => Err(store_error),
                    };
                }
                StreamStop::Done => {
                    let calls = accumulator.finish_pending();
                    let usage = accumulator.usage;
                    let cost_usd = compute_cost_usd(&config.model, &usage);
                    let mut parts = accumulator.parts;
                    parts.push(step_meta_part(&config.model, usage, cost_usd));
                    let assistant = Message {
                        id: assistant_id,
                        session_id,
                        role: Role::Assistant,
                        parts,
                        created_at: now_millis(),
                    };
                    if let Err(error) = config.store.save_message(&assistant) {
                        return Err(self.abort_turn(steps, error));
                    }
                    self.emit(AgentEvent::StepFinished {
                        session_id,
                        message_id: assistant_id,
                        step: step_number,
                        model_id: config.model.id.clone(),
                        usage,
                        cost_usd,
                    });
                    last_assistant = Some(assistant.clone());
                    history.push(assistant);

                    if calls.is_empty() {
                        return Ok(self.finish_turn(
                            steps,
                            TurnStopReason::Completed,
                            last_assistant.as_ref(),
                        ));
                    }

                    let outcomes = self.execute_tool_calls(assistant_id, &calls).await;
                    let result_parts: Vec<MessagePart> = outcomes
                        .iter()
                        .map(|outcome| {
                            MessagePart::tool_result(
                                outcome.call_id.clone(),
                                outcome.name.clone(),
                                outcome.output.clone(),
                                outcome.is_error,
                                outcome.truncated,
                            )
                        })
                        .collect();
                    let tool_message =
                        Message::new(session_id, Role::Tool, result_parts, now_millis());
                    if let Err(error) = config.store.save_message(&tool_message) {
                        return Err(self.abort_turn(steps, error));
                    }
                    for outcome in &outcomes {
                        self.emit(AgentEvent::ToolCallCompleted {
                            session_id,
                            message_id: assistant_id,
                            call_id: outcome.call_id.clone(),
                            name: outcome.name.clone(),
                            output: outcome.output.clone(),
                            is_error: outcome.is_error,
                            truncated: outcome.truncated,
                            diff: outcome.diff.clone(),
                        });
                    }
                    let cancelled = config.cancel.is_cancelled()
                        || outcomes.iter().any(|outcome| outcome.cancelled);
                    if cancelled {
                        return Ok(self.finish_turn(
                            steps,
                            TurnStopReason::Cancelled,
                            last_assistant.as_ref(),
                        ));
                    }
                    history.push(tool_message);
                }
            }
        }
    }

    /// Validate the tool registry and snapshot its definitions for the turn.
    ///
    /// Contract: `Tool::definition().name == Tool::name()` and names are
    /// unique; a violation is a configuration error rather than a provider
    /// request with an ambiguous tool list.
    fn tool_definitions(&self) -> Result<Vec<ToolDefinition>, AgentError> {
        let mut definitions = Vec::with_capacity(self.config.tools.len());
        let mut seen: HashSet<&str> = HashSet::with_capacity(self.config.tools.len());
        for tool in &self.config.tools {
            let name = tool.name();
            let definition = tool.definition();
            if definition.name != name {
                return Err(AgentError::Config(format!(
                    "tool `{name}` returned definition name `{}`; `Tool::definition().name` must equal `Tool::name()`",
                    definition.name
                )));
            }
            if !seen.insert(name) {
                return Err(AgentError::Config(format!(
                    "duplicate tool name `{name}` in the tool registry"
                )));
            }
            definitions.push(definition);
        }
        Ok(definitions)
    }

    /// Publish an event on the configured bus.
    pub(crate) fn emit(&self, event: AgentEvent) {
        self.config.events.publish(event);
    }

    /// Build an outcome, emit the single `TurnFinished` event, and return.
    fn finish_turn(
        &self,
        steps: u32,
        reason: TurnStopReason,
        last_assistant: Option<&Message>,
    ) -> TurnOutcome {
        let session_id = self.config.session_id;
        self.emit(AgentEvent::TurnFinished {
            session_id,
            steps,
            reason,
        });
        TurnOutcome {
            session_id,
            steps,
            reason,
            final_message_id: last_assistant.map(|message| message.id),
            final_text: last_assistant.and_then(assistant_text),
        }
    }

    /// Abort the turn for a non-provider fatal error: emit `Error` then the
    /// single `TurnFinished { reason: Error }`, and hand the error back.
    fn abort_turn(&self, steps: u32, error: AgentError) -> AgentError {
        let session_id = self.config.session_id;
        self.emit(AgentEvent::Error {
            session_id: Some(session_id),
            message: error.to_string(),
            fatal: true,
        });
        self.emit(AgentEvent::TurnFinished {
            session_id,
            steps,
            reason: TurnStopReason::Error,
        });
        error
    }

    /// Persist the partial assistant message of a cancelled/failed step and
    /// synthetic tool results for every tool call it contains.
    ///
    /// Returns `Ok(None)` when the step produced no content at all (nothing is
    /// persisted). `StepMeta` is appended only when at least one usage chunk
    /// was seen. All tool results are synthetic with `is_error: true`,
    /// `truncated: false` and `synthetic_output` as content.
    fn persist_interrupted_message(
        &self,
        assistant_id: Uuid,
        mut parts: Vec<MessagePart>,
        calls: &[ParsedCall],
        synthetic_output: &str,
        usage: TokenUsage,
        saw_usage: bool,
    ) -> Result<Option<Message>, AgentError> {
        if parts.is_empty() {
            return Ok(None);
        }
        if saw_usage {
            let cost_usd = compute_cost_usd(&self.config.model, &usage);
            parts.push(step_meta_part(&self.config.model, usage, cost_usd));
        }
        let session_id = self.config.session_id;
        let assistant = Message {
            id: assistant_id,
            session_id,
            role: Role::Assistant,
            parts,
            created_at: now_millis(),
        };
        self.config.store.save_message(&assistant)?;
        if !calls.is_empty() {
            let result_parts: Vec<MessagePart> = calls
                .iter()
                .map(|call| {
                    MessagePart::tool_result(
                        call.call_id.clone(),
                        call.name.clone(),
                        synthetic_output,
                        true,
                        false,
                    )
                })
                .collect();
            let results = Message::new(session_id, Role::Tool, result_parts, now_millis());
            self.config.store.save_message(&results)?;
        }
        Ok(Some(assistant))
    }
}

/// Build a `StepMeta` part with the documented cost formula applied.
fn step_meta_part(model: &ModelSpec, usage: TokenUsage, cost_usd: f64) -> MessagePart {
    MessagePart::step_meta(
        model.id.clone(),
        usage.input_tokens,
        usage.output_tokens,
        usage.cache_read_tokens,
        usage.cache_write_tokens,
        cost_usd,
    )
}

/// Concatenated `Text` parts of `message`, or `None` when it has no text part.
fn assistant_text(message: &Message) -> Option<String> {
    let mut text = String::new();
    let mut found = false;
    for part in &message.parts {
        if let MessagePart::Text { text: chunk } = part {
            found = true;
            text.push_str(chunk);
        }
    }
    found.then_some(text)
}
