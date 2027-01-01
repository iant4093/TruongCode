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
//! [`super::CANCELLED_BY_USER_OUTPUT`] for every tool call in that partial message.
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
//! Verified direct API routes include applicable cache rates, speed tiers
//! and long-context pricing, even for models without a speed selector.
//! Other models use
//! `cost_usd = (input_tokens * input_cost_per_mtok + output_tokens *
//! output_cost_per_mtok) / 1_000_000`; see [`compute_cost_usd`].
//!
//! # Modes
//!
//! Each step snapshots the runner's live [`AgentMode`] (see
//! [`AgentRunner::mode`] / [`AgentRunner::set_mode`]) and advertises only the
//! tools that mode allows:
//!
//! * [`AgentMode::Build`] — registered tools with the selected editing
//!   interface (including the built-in
//!   `subagent` tool when a [`super::SubagentConfig`] is configured);
//! * [`AgentMode::Plan`] — read-only tools only (`Tool::is_read_only()`);
//! * [`AgentMode::Explore`] — read-only tools only, **never** `subagent`.
//!   (The built-in `subagent` tool stays advertised in Plan so Explore works
//!   from a read-only parent; a `general` call from Plan is refused before any
//!   permission prompt or child session because General is write-capable.)
//!
//! A provider tool call for a tool withheld by the current mode is rejected
//! with an `is_error: true` `ToolResult` stating that the tool is not available
//! in the current mode, and it is never executed; the
//! `ToolContext.agent_mode` handed to tools of a step is that step's mode. A
//! runtime [`AgentRunner::set_mode`] therefore changes the tool list and tool
//! contexts on the **next** step without rebuilding the runner.
//!
//! # Auto-compaction
//!
//! After every step the runner estimates context usage from the latest usage
//! report (prompt, including cached tokens once, plus output) against
//! its [working window](AgentRunner::compaction_budget). At or above
//! [`AgentRunnerConfig::compaction_threshold`] (default `0.80`) it summarizes
//! the provider-visible conversation before the next provider request — after
//! executing and persisting the step's tool results — persists a new
//! `Role::User` [`MessagePart::Compaction`] message, emits
//! `AgentEvent::ContextCompacted`, and appends the newest todo list as a
//! `## Current todo list` section. Old message rows stay in the store; the
//! provider view keeps only the summary and messages after the cutoff (see
//! [`super::view`]). Summarizer failure is non-fatal (`Error { fatal: false }`)
//! and is attempted at most once per turn. [`AgentRunner::compact_now`] exposes
//! full compaction for `/compact`. Automatic compaction preserves the
//! newest exchange when it fits. A context rejection before streaming can
//! compact earlier exchanges and retry once within the step budget.
//!
//! # Async titling
//!
//! The first time a turn completes (`Completed`) on a runner whose store
//! reports a known but empty session title, the runner spawns a **detached**
//! `tokio::spawn` task that names the session with the configured cheap model
//! (or the first 60 normalized characters of the first user prompt as a
//! fallback), persists it through `MessageStore::update_session_title` and
//! emits `AgentEvent::SessionUpdated`. `run_turn` never awaits it, the title
//! is attempted once per runner, and a failure never changes the outcome or
//! emits a fatal error. Stores without session metadata
//! (`MessageStore::session_title` → `Ok(None)`) skip titling.

use std::collections::HashSet;
use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::sync::RwLock;
use std::time::Duration;

use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::background_shells::{self, BackgroundNotice};
use crate::event::{AgentEvent, EventBus, TurnStopReason};
use crate::file_tracker::FileTracker;
use crate::lsp::LspClient;
use crate::message::{Message, MessagePart, Role, TokenUsage};
use crate::mode::AgentMode;
use crate::model::ModelSpec;
use crate::now_millis;
use crate::permission::{PermissionAction, PermissionRequester};
use crate::provider::{Provider, ReasoningEffort};
use crate::snapshot::SnapshotManager;
use crate::todo::TodoItem;
use crate::tool::{Tool, ToolDefinition};

use super::call::ParsedCall;

mod catalog;
mod mentions;
use super::compaction::{
    context_tokens, is_context_overflow, AutoCompaction, CompactionAttempt, CompactionTrigger,
    DEFAULT_COMPACTION_THRESHOLD,
};
use super::continuation::{Continuation, Finish};
use super::delegation::Report;
use super::dispatch::MutationLocks;
use super::request::{build_completion_request, compute_cost_usd};
use super::steer::{SteerChannel, SteerError, SteerMessage, SteerReceipt, SteerTurnGuard};
use super::store::MessageStore;
use super::stream::{consume_provider_stream, StepAccumulator, StreamStop};
use super::subagent::{
    CustomRuntime, CustomSubagentConfig, CustomSubagentTools, ExploreRuntime, GeneralRuntime,
    SubagentConfig, SubagentRuntime, SubagentTool, DEFAULT_EXPLORE_SYSTEM_PROMPT,
    DEFAULT_GENERAL_SYSTEM_PROMPT, SUBAGENT_TOOL_NAME,
};
use super::support::{DenyAllPermissionRequester, NoopFileTracker, NoopSnapshotManager};
use super::title::{self, DEFAULT_TITLE_TIMEOUT};
use super::view::latest_step_usage;
use super::AgentError;
pub(super) use catalog::NAME as SELECTOR;

enum Interruption<'a> {
    Cancelled,
    ProviderFailure(&'a str),
}

/// Default maximum number of provider calls per user turn
/// ([`AgentRunnerConfig::max_steps_per_turn`]).
pub const DEFAULT_MAX_STEPS_PER_TURN: usize = 50;

/// One user-supplied image attachment for [`AgentRunner::run_turn_with_images`].
///
/// `media_type` is an image MIME type (for example `image/png`), `data` is raw
/// base64 (no `data:` URL prefix) and `name` is a display filename hint only,
/// never a filesystem path. The runner maps every attachment to a
/// [`MessagePart::Image`] on the persisted user message. Validation and size
/// limits live in the caller (the desktop host), because this module is
/// transport-agnostic and simply carries already-validated parts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageAttachment {
    pub media_type: String,
    pub data: String,
    pub name: Option<String>,
}

/// One inline PDF document. User attachments are accepted by
/// [`AgentRunner::run_turn_with_attachments`].
///
/// `media_type` is `application/pdf`, `data` is raw standard padded base64 (no
/// `data:` URL prefix) and `name` is a display filename hint only, never a
/// filesystem path. Tool documents are validated separately, retained only
/// in the active request context and excluded from persistence and UI events.
/// The runner maps each user document to a
/// [`MessagePart::Document`] on the persisted user message. Validation and
/// size limits live in the caller (the desktop host / CLI importer), because
/// this module is transport-agnostic and simply carries already-validated
/// parts.
#[derive(Clone, PartialEq, Eq)]
pub struct DocumentAttachment {
    pub media_type: String,
    pub data: String,
    pub name: Option<String>,
}

impl fmt::Debug for DocumentAttachment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DocumentAttachment")
            .field("encoded_len", &self.data.len())
            .finish_non_exhaustive()
    }
}

/// A validated recording from a user prompt or a live tool result.
#[derive(Clone, PartialEq, Eq)]
pub struct RecordingAttachment {
    pub media_type: String,
    pub data: String,
    pub name: Option<String>,
}

impl fmt::Debug for RecordingAttachment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RecordingAttachment")
            .field("encoded_len", &self.data.len())
            .finish_non_exhaustive()
    }
}

/// One ordered user attachment for
/// [`AgentRunner::run_turn_with_attachments`].
///
/// The variant order is preserved on the persisted user message (after the
/// prompt `Text` part) and therefore on the provider wire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UserAttachment {
    Image(ImageAttachment),
    Document(DocumentAttachment),
    Recording(RecordingAttachment),
}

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
    /// Usage fraction of the working input window at or above which the
    /// runner automatically compacts the conversation before the next provider
    /// request. Defaults to [`DEFAULT_COMPACTION_THRESHOLD`] (`0.80`); values
    /// are clamped to `0.0..=1.0` (non-finite values use the default). See
    /// [`AgentRunner::compact_now`] for explicit compaction.
    pub compaction_threshold: f64,
    /// Automatic compaction policy. Defaults to [`AutoCompaction::Metered`].
    pub auto_compaction: AutoCompaction,
    /// Timeout for one detached title-generation provider call. Defaults to
    /// [`DEFAULT_TITLE_TIMEOUT`] (30 seconds); the call is detached, and when
    /// the cheap model does not answer in time the title falls back to the
    /// first 60 characters of the first user prompt.
    pub title_timeout: Duration,
    /// Optional provider/model override used **only** for detached session
    /// titling.
    ///
    /// When set, the detached title task asks this provider/model for the
    /// title instead of the [`Self::subagent`] explore wiring. The main turn,
    /// compaction summaries and the `subagent` tool keep using
    /// [`Self::provider`]/[`Self::model`] and [`Self::subagent`]. When `None`
    /// (the default), titling falls back to the `subagent` provider/model, or
    /// to the first-prompt fallback when no subagent is configured.
    pub title_model: Option<(Arc<dyn Provider>, ModelSpec)>,
    /// Optional cheap explore provider/model wiring.
    ///
    /// When set, [`AgentRunner::new`] registers the built-in read-only
    /// `subagent` tool in the runner's tool registry (unless a tool named
    /// `subagent` is already registered), and the same provider/model is used
    /// for automatic compaction summaries and detached session titling. When
    /// `None`, no `subagent` tool is registered, compaction uses this runner's
    /// own provider/model, and titling uses the prompt fallback.
    pub subagent: Option<SubagentConfig>,
    /// Optional write-capable General subagent provider/model wiring (T47).
    ///
    /// When set **together with** [`Self::subagent`] (or on its own: the
    /// built-in `subagent` tool is registered when either wiring is present),
    /// the tool's `agent: "general"` option runs a real child
    /// [`AgentRunner`] in [`AgentMode::Build`] with every registered parent
    /// tool except `subagent`, `classify` and `session_control` (subject to its own model editing
    /// policy, including read/write/edit/apply_patch/glob/grep/
    /// list/bash/webfetch/todowrite, skills and MCP tools) and returns only the
    /// child's final summary. A project `[agents.general] model` becomes this
    /// provider/model. `None` (and no general wiring) keeps `agent: "general"`
    /// a clean error while Explore is unchanged; General is refused from a
    /// read-only Plan parent. General receives no delegation tool by default.
    /// See [`AgentRunner::with_subagent_depth`] for the read-only exception.
    pub general_subagent: Option<SubagentConfig>,
    /// Custom subagent definitions (T52), loaded from `.opencode/agents/*.md`
    /// (project) / `agents/*.md` (global) and wired by the TUI/desktop runtime.
    ///
    /// When non-empty, [`AgentRunner::new`] registers the built-in `subagent`
    /// tool (unless a tool named `subagent` is already registered), advertises
    /// each custom agent's name in the tool schema `agent` enum plus its
    /// description, and runs a real child [`AgentRunner`] for
    /// `agent: "<name>"` using the custom system prompt, provider/model, tool
    /// policy and optional temperature/step budget. A custom child always
    /// loses the `subagent` tool and never receives custom-agent wiring, so it
    /// cannot recurse. Custom agents with only read-only resulting tools run
    /// in [`AgentMode::Explore`] and stay available from a read-only Plan
    /// parent; write-capable ones run in [`AgentMode::Build`] and are refused
    /// from Plan. `custom_subagents` never affects the parent turn, compaction
    /// or titling.
    pub custom_subagents: Vec<CustomSubagentConfig>,
    /// Whether [`AgentRunner::new`] may register the built-in `subagent` tool
    /// from the subagent wiring above (default `true`).
    ///
    /// T65 custom primary agents can restrict their main-chat toolset with a
    /// `tools` allowlist/except policy. When that policy excludes `subagent`
    /// the runtime clears this flag so the tool is not auto-registered, while
    /// the Explore/General/custom-child wiring and compaction/titling keep
    /// working unchanged. `false` never removes a `subagent` tool the caller
    /// explicitly placed in [`Self::tools`].
    pub subagent_tool_enabled: bool,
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
    /// effort, the default spillover directory,
    /// [`DEFAULT_COMPACTION_THRESHOLD`] (`0.80`), [`DEFAULT_TITLE_TIMEOUT`] and
    /// no `subagent` wiring.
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
            compaction_threshold: DEFAULT_COMPACTION_THRESHOLD,
            auto_compaction: AutoCompaction::default(),
            title_timeout: DEFAULT_TITLE_TIMEOUT,
            title_model: None,
            subagent: None,
            general_subagent: None,
            custom_subagents: Vec::new(),
            subagent_tool_enabled: true,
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

    /// Set the automatic compaction threshold (a fraction of
    /// `model.input_window()`). An explicit threshold keeps the full input
    /// window even when set to 0.80. It never enables a disabled policy.
    ///
    /// Finite values are clamped to `0.0..=1.0`; non-finite values fall back to
    /// [`DEFAULT_COMPACTION_THRESHOLD`] (`0.80`). The threshold is checked
    /// against every step's usage report, at or above.
    pub fn with_compaction_threshold(mut self, compaction_threshold: f64) -> Self {
        self.compaction_threshold = super::compaction::normalize_threshold(compaction_threshold);
        if self.auto_compaction != AutoCompaction::Manual {
            self.auto_compaction = AutoCompaction::FullContext;
        }
        self
    }

    /// Select automatic compaction behavior. Use after setting a threshold
    /// when restoring both fields from the merged application configuration.
    pub fn with_auto_compaction(mut self, policy: AutoCompaction) -> Self {
        self.auto_compaction = policy;
        self
    }

    /// Set the timeout for one detached title-generation provider call.
    pub fn with_title_timeout(mut self, title_timeout: Duration) -> Self {
        self.title_timeout = title_timeout;
        self
    }

    /// Use a dedicated provider/model for detached session titling only.
    ///
    /// The main chat turn, compaction summaries and the `subagent` tool are
    /// unaffected: only the detached title task calls `provider` with `model`.
    /// The override is ignored for a model without a usable provider; callers
    /// resolve catalog/auth availability and simply leave the override unset
    /// to fall back to the `subagent` explore wiring (Automatic).
    pub fn with_title_model(mut self, provider: Arc<dyn Provider>, model: ModelSpec) -> Self {
        self.title_model = Some((provider, model));
        self
    }

    /// Configure the cheap explore provider/model and register the built-in
    /// `subagent` tool automatically.
    ///
    /// [`AgentRunner::new`] builds the `subagent` tool from the **final**
    /// configuration (so read-only tools added with
    /// [`with_tools`](Self::with_tools) before or after this call are visible
    /// to Explore children) and appends it to the registry unless a tool named
    /// `subagent` is already present. The same provider/model is used for
    /// compaction summaries and session titling.
    pub fn with_subagent(mut self, subagent: SubagentConfig) -> Self {
        self.subagent = Some(subagent);
        self
    }

    /// Configure the write-capable General provider/model and enable
    /// `agent: "general"` on the built-in `subagent` tool (T47).
    ///
    /// [`AgentRunner::new`] builds the tool from the **final** configuration
    /// (so every parent tool added with [`with_tools`](Self::with_tools) before
    /// or after this call is visible to General children, except for tools
    /// excluded by [`AgentRunner::reserved_worker_tool`]) and appends it to
    /// the registry unless a tool named `subagent` is
    /// already present. When [`Self::subagent`] is not set, the Explore wiring
    /// falls back to this provider/model with
    /// [`DEFAULT_EXPLORE_SYSTEM_PROMPT`](super::DEFAULT_EXPLORE_SYSTEM_PROMPT);
    /// the runtime always configures both explicitly. This wiring never
    /// affects the main turn, compaction or titling.
    pub fn with_general_subagent(mut self, general_subagent: SubagentConfig) -> Self {
        self.general_subagent = Some(general_subagent);
        self
    }

    /// Add one custom subagent definition (T52) and enable
    /// `agent: "<name>"` on the built-in `subagent` tool.
    ///
    /// [`AgentRunner::new`] builds the tool from the **final** configuration
    /// (so every parent tool added with [`with_tools`](Self::with_tools) is
    /// visible to custom children, filtered by the definition's
    /// [`CustomSubagentTools`] policy and never including `subagent` itself)
    /// and appends it to the registry unless a tool named `subagent` is
    /// already present. Custom wiring never affects the parent turn,
    /// compaction or titling.
    pub fn with_custom_subagent(mut self, custom_subagent: CustomSubagentConfig) -> Self {
        self.custom_subagents.push(custom_subagent);
        self
    }

    /// Replace the custom subagent definitions (T52) in one call.
    pub fn with_custom_subagents(mut self, custom_subagents: Vec<CustomSubagentConfig>) -> Self {
        self.custom_subagents = custom_subagents;
        self
    }

    /// Control whether [`AgentRunner::new`] auto-registers the built-in
    /// `subagent` tool from the subagent wiring (default `true`).
    ///
    /// T65 custom primary agents whose `tools` policy excludes `subagent` clear
    /// this flag; Explore/General/custom children and compaction/titling stay
    /// wired. An explicitly registered tool named `subagent` is never removed.
    pub fn with_subagent_tool_enabled(mut self, enabled: bool) -> Self {
        self.subagent_tool_enabled = enabled;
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
            .field("compaction_threshold", &self.compaction_threshold)
            .field("auto_compaction", &self.auto_compaction)
            .field("title_timeout", &self.title_timeout)
            .field(
                "title_model",
                &self
                    .title_model
                    .as_ref()
                    .map(|(_, model)| model.id.as_str()),
            )
            .field(
                "subagent_model",
                &self
                    .subagent
                    .as_ref()
                    .map(|subagent| subagent.model.id.as_str()),
            )
            .field(
                "general_subagent_model",
                &self
                    .general_subagent
                    .as_ref()
                    .map(|general| general.model.id.as_str()),
            )
            .field(
                "custom_subagents",
                &self
                    .custom_subagents
                    .iter()
                    .map(|custom| custom.name.as_str())
                    .collect::<Vec<_>>(),
            )
            .field("subagent_tool_enabled", &self.subagent_tool_enabled)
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
            compaction_threshold: self.compaction_threshold,
            auto_compaction: self.auto_compaction,
            title_timeout: self.title_timeout,
            title_model: self
                .title_model
                .as_ref()
                .map(|(provider, model)| (Arc::clone(provider), model.clone())),
            subagent: self.subagent.clone(),
            general_subagent: self.general_subagent.clone(),
            custom_subagents: self.custom_subagents.clone(),
            subagent_tool_enabled: self.subagent_tool_enabled,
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
    /// this turn. A successfully continued final answer includes its earlier
    /// output-limited text fragments as well. `None` when the turn persisted no assistant message or when
    /// that message has no `Text` part.
    pub final_text: Option<String>,
}

impl TurnOutcome {
    /// Whether the turn ended because it was cancelled (CLI exit code `130`).
    pub fn is_cancelled(&self) -> bool {
        self.reason == TurnStopReason::Cancelled
    }
}

// Borrow each committed row only for the synchronous receipt. An observer
// belongs to a consumed runner, never its shared config or child registry.
type SavedMessage = dyn Fn(&Message) + Send + Sync;
type SkillMentions = dyn Fn(&str) -> Vec<String> + Send + Sync;
type TurnSystemPrompt = dyn Fn() -> Option<String> + Send + Sync;

fn excluding_skill_mentions(
    resolve: Arc<SkillMentions>,
    prompt: &str,
    mut occupied: Vec<std::ops::Range<usize>>,
) -> Arc<SkillMentions> {
    // Work in byte offsets from the original prompt. Ignore ranges crossing
    // a UTF-8 boundary and visit overlapping intervals only once.
    occupied.retain(|range| prompt.get(range.clone()).is_some());
    occupied.sort_unstable_by_key(|range| range.start);
    let mut until = 0;
    let mut masked = None;
    for range in occupied {
        let start = range.start.max(until);
        if start >= range.end {
            continue;
        }
        let part = &prompt[start..range.end];
        if part.contains('@') {
            // A non-space sentinel cannot turn the rest of a token into
            // a new mention. The provider and storage keep the original.
            masked
                .get_or_insert_with(|| prompt.to_owned())
                .replace_range(start..range.end, &part.replace('@', "#"));
        }
        until = range.end;
    }
    let Some(masked) = masked else { return resolve };
    let expected = prompt.to_owned();
    Arc::new(move |text| resolve(if text == expected { &masked } else { text }))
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
///
/// Cloneable runners share their live [`AgentMode`], mutation locks, turn lock,
/// captured todo list and one-shot titling guard, so
/// [`AgentRunner::set_mode`] on a clone is visible to the original and vice
/// versa. (The `AgentRunnerConfig::mode` field records the mode the runner was
/// constructed with; use [`AgentRunner::mode`] for the live value.)
#[derive(Clone)]
pub struct AgentRunner {
    pub(crate) config: AgentRunnerConfig,
    pub(crate) locks: Arc<MutationLocks>,
    pub(super) directory: super::cwd::DirectorySource,
    pub(super) tasks: super::task_list::TaskPolicy,
    pub(crate) turn_lock: Arc<Mutex<()>>,
    /// Live agent mode; starts as `config.mode` and is changed by
    /// [`AgentRunner::set_mode`].
    pub(crate) mode: Arc<RwLock<AgentMode>>,
    /// Newest todo list captured from `todowrite` results (shared by clones).
    pub(crate) todos: Arc<std::sync::Mutex<Option<Vec<TodoItem>>>>,
    /// One-shot guard: titling is attempted at most once per runner.
    pub(crate) title_attempted: Arc<AtomicBool>,
    turn_system_prompt: Option<Arc<TurnSystemPrompt>>,
    directory_guidance: Option<Arc<super::cwd::DirectoryGuidance>>,
    saved_message: Option<Arc<SavedMessage>>,
    // Only names, never executable handles or schemas for denied tools.
    pub(super) denied_mcp: Arc<HashSet<String>>,
    skill_mentions: Option<Arc<SkillMentions>>,
    worker_mentions: Option<Arc<mentions::Selection>>,
    one_shot_titles: bool,
    retry_interrupted_text: bool,
    pub(super) job_wait: Option<super::foreground_wait::Policy>,
    output_schema: Option<serde_json::Value>,
    primary_mode_hint: bool,
    context_estimates: bool,
    background_compaction: bool,
    pub(super) compaction: super::CompactionOptions,
    /// T55: mid-turn steering channel shared by clones of this runner.
    pub(crate) steer: Arc<SteerChannel>,
    pub(super) active_children: super::threads::ActiveChildren,
    delegation: super::delegation::Delegation,
    /// The same instance as the registered tool, for read-only checkpoint
    /// lookups. Never infer ownership from a tool name or a transcript.
    pub(super) checkpoint_workers: Option<Arc<SubagentTool>>,
    nested_explore_steps: u32,
    pub(super) reserve_final_step: bool,
    pub(super) recover_empty_answer: bool,
    pub(super) explore_budget: Option<Arc<super::delegation::ExploreBudget>>,
}

impl fmt::Debug for AgentRunner {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AgentRunner")
            .field("session_id", &self.config.session_id)
            .field("model", &self.config.model.id)
            .field("mode", &self.mode())
            .field("max_steps_per_turn", &self.config.max_steps_per_turn)
            .field("tools", &self.config.tools.len())
            .field("compaction_threshold", &self.config.compaction_threshold)
            .field("auto_compaction", &self.config.auto_compaction)
            .finish_non_exhaustive()
    }
}

// The first prompt may require an atomic compare-and-append. Calling a
// reviewer before locking the turn or loading history leaves a stale-send
// window. All subsequent writes use the regular message store.
enum PromptWrite<'a> {
    Normal,
    Goal(&'a dyn super::TurnGoal),
    Receipt(&'a (dyn Fn(Uuid) + Sync)),
    Reviewed(&'a (dyn Fn(&Message) -> Result<(), AgentError> + Sync)),
}

impl PromptWrite<'_> {
    fn save(self, store: &dyn MessageStore, prompt: &Message) -> Result<(), AgentError> {
        match self {
            Self::Normal => store.save_message(prompt),
            Self::Receipt(report) => {
                store.save_message(prompt)?;
                report(prompt.id);
                Ok(())
            }
            Self::Reviewed(commit) => commit(prompt),
            Self::Goal(goal) => goal.append_prompt(prompt),
        }
    }
}

impl AgentRunner {
    /// Create a runner from a complete configuration.
    ///
    /// When [`AgentRunnerConfig::subagent`] or
    /// [`AgentRunnerConfig::general_subagent`] is set and the registry does not
    /// already contain a tool named `subagent`, the built-in `subagent` tool is
    /// registered here from the final configuration: read-only parent tools
    /// become available to Explore children. General inherits all eligible
    /// parent tools. Both exclude [`Self::reserved_worker_tool`] capabilities.
    /// Delegation is limited to one generation by default.
    pub fn new(config: AgentRunnerConfig) -> Self {
        Self::new_with_compaction(config, super::CompactionOptions::default())
    }

    /// Build a standalone runner with host-selected summary settings.
    pub fn new_with_compaction(
        config: AgentRunnerConfig,
        options: super::CompactionOptions,
    ) -> Self {
        Self::build(config, None, None, None, options)
    }

    /// Construct a runner with parent-local named child sessions that can
    /// survive a new runner or a host restart.
    pub fn new_with_child_threads(
        config: AgentRunnerConfig,
        resolver: Arc<dyn super::ChildThreadResolver>,
    ) -> Self {
        Self::build(
            config,
            Some(resolver),
            None,
            None,
            super::CompactionOptions::default(),
        )
    }

    /// Build with host-scoped named threads and explicit child model selection.
    pub fn new_with_child_options(
        config: AgentRunnerConfig,
        resolver: Arc<dyn super::ChildThreadResolver>,
        models: Arc<dyn super::ChildModelResolver>,
        new_tracker: fn() -> Arc<dyn FileTracker>,
    ) -> Self {
        Self::new_with_children_and_compaction(
            config,
            resolver,
            models,
            new_tracker,
            super::CompactionOptions::default(),
        )
    }

    /// Set summary preferences before constructing the tool registry so
    /// children use the same policy with their own model windows.
    pub fn new_with_children_and_compaction(
        config: AgentRunnerConfig,
        resolver: Arc<dyn super::ChildThreadResolver>,
        models: Arc<dyn super::ChildModelResolver>,
        new_tracker: fn() -> Arc<dyn FileTracker>,
        compaction: super::CompactionOptions,
    ) -> Self {
        Self::build(
            config,
            Some(resolver),
            Some(models),
            Some(new_tracker),
            compaction,
        )
    }

    /// Return whether this foreground tool must be removed before preparing
    /// a worker. Filtering by action as well as name closes delegation aliases.
    /// The opt-in Explore helper is installed separately after this filter.
    pub fn reserved_worker_tool(tool: &dyn Tool) -> bool {
        tool.permission_action() == Some(PermissionAction::Subagent)
            || [SUBAGENT_TOOL_NAME, "classify", "session_control"]
                .iter()
                .any(|name| tool.name().trim().eq_ignore_ascii_case(name))
    }

    /// Permit a built-in General worker to request a fresh, foreground,
    /// read-only Explore session. The default is one generation. Only the
    /// explicit value 2 on a Build runner with both roles configured opts in.
    ///
    /// Hosts must call this only for a top-level session and a trusted user
    /// setting. An untrusted workspace may narrow that setting. A child never
    /// inherits this builder option or a general delegation registry.
    #[must_use]
    pub fn with_subagent_depth(mut self, depth: u8) -> Self {
        let config = &self.config;
        self.nested_explore_steps = match (&config.general_subagent, &config.subagent) {
            (Some(general), Some(explore))
                if depth == 2
                    && config.subagent_tool_enabled
                    && self.mode() == AgentMode::Build =>
            {
                let max = config.max_steps_per_turn;
                u32::try_from(
                    max.min(general.max_steps_per_turn.unwrap_or(max))
                        .min(explore.max_steps_per_turn.unwrap_or(max)),
                )
                .unwrap_or(u32::MAX)
            }
            _ => 0,
        };
        self
    }

    /// Supply the primary system prompt once per validated explicit turn.
    /// The source runs on a blocking worker before persistence. Returning
    /// None refuses the turn instead of substituting an older prompt.
    /// Resumes without input and separately built children never invoke it.
    pub fn with_turn_system_prompt(
        mut self,
        source: impl Fn() -> Option<String> + Send + Sync + 'static,
    ) -> Self {
        self.turn_system_prompt = Some(Arc::new(source));
        self
    }

    /// Supply optional local instructions for the selected subdirectory.
    /// Runs on a blocking worker for explicit steps offering read. The
    /// host owns selection, authorization, bounds and redaction. Nothing
    /// from the source is persisted in a message or inherited by a child.
    pub fn with_directory_guidance(
        mut self,
        source: impl Fn(&std::path::Path) -> Option<String> + Send + Sync + 'static,
    ) -> Self {
        self.directory_guidance = Some(Arc::new(source));
        self
    }

    /// Identify skill IDs explicitly named in the new prompt. The resolver is
    /// local to this runner. These labels never grant access or affect
    /// stored user text, and child runners never inherit it.
    pub fn with_skill_mentions(
        mut self,
        resolve: impl Fn(&str) -> Vec<String> + Send + Sync + 'static,
    ) -> Self {
        self.skill_mentions = Some(Arc::new(resolve));
        self
    }

    /// Suppress skill hints from text inserted by a file picker. Apply to
    /// the per-turn clone after installing the resolver, using UTF-8 byte
    /// ranges in the submitted prompt. A later, different prompt cannot
    /// inherit these ranges. This does not change tool access or user text.
    pub fn with_skill_mention_exclusions(
        mut self,
        prompt: &str,
        occupied: Vec<std::ops::Range<usize>>,
    ) -> Self {
        if let Some(resolve) = self.skill_mentions.take() {
            self.skill_mentions = Some(excluding_skill_mentions(resolve, prompt, occupied));
        }
        self
    }

    /// Apply a reviewed answer schema only to this foreground runner.
    /// The caller must also validate the final text against the schema.
    pub fn with_output_schema(mut self, schema: serde_json::Value) -> Self {
        self.output_schema = Some(schema);
        self
    }

    /// Keep a foreground run open to incorporate its background shell
    /// completions. The time budget covers implicit waits for this prompt's
    /// jobs, including workers, across all steps. It never adds model steps
    /// or grants permissions. Child runners keep their own shell deadlines.
    #[must_use]
    pub fn with_job_wait(mut self, budget: Duration) -> Self {
        self.job_wait = Some(super::foreground_wait::Policy::Foreground(budget));
        self
    }

    /// Explicitly authorize one additional step after an unmetered text
    /// stream disconnects. The host must disclose possible extra charges
    /// and publish only the verified answer, never intermediate deltas.
    pub fn with_interrupted_text_retry(mut self) -> Self {
        self.retry_interrupted_text = true;
        self
    }

    /// Finish titling before a one-shot host exits. Automatic titles use
    /// the local prompt fallback. Only an explicit title model uses the network.
    pub fn with_one_shot_titles(mut self) -> Self {
        self.one_shot_titles = true;
        self
    }

    /// Allow one optional summary before a multi-step user turn reaches
    /// its automatic threshold. This may incur provider charges even if
    /// the summary is not used. Disabled by default and never inherited
    /// by delegated runners.
    pub fn with_background_compaction(mut self, enabled: bool) -> Self {
        self.background_compaction = enabled;
        self
    }

    /// Reserve the last available model response for a textual report.
    /// This includes worker turns and never increases the provider-call budget.
    /// An ignored instruction results in paired tool errors, not execution.
    /// Library callers keep the original literal tool budget unless opted in.
    pub fn with_reserved_final_step(mut self) -> Self {
        self.reserve_final_step = true;
        self
    }

    /// Lower the model step limit on this runner only. Worker budgets were
    /// resolved when the runner was built. Retries and auxiliary requests
    /// remain outside the turn's normal step counter.
    #[must_use]
    pub fn with_parent_step_limit(mut self, limit: std::num::NonZeroU32) -> Self {
        self.config.max_steps_per_turn = self.config.max_steps_per_turn.min(limit.get() as usize);
        self
    }

    /// Install the host's directory resolver once, before running any turns.
    /// All children share it but resolve their own session identifiers.
    pub fn with_working_directory(self, resolve: Arc<super::WorkingDirectoryResolver>) -> Self {
        let _ = self.directory.set(resolve);
        self
    }

    /// True while this runner is awaiting the child, including a resumed
    /// child for which no new session creation event is emitted.
    pub fn is_active_child(&self, child: Uuid) -> bool {
        self.active_children.contains(child)
    }

    /// Check the exact parent that started a live worker. A saved history
    /// edge alone cannot associate an active helper with a different branch.
    /// This is display evidence only and grants no control over a job.
    pub fn is_active_child_of(&self, parent: Uuid, child: Uuid) -> bool {
        self.active_children.contains_edge(parent, child)
    }

    /// Install optional host resource factories once before running. Hold the
    /// respective resources for the lifetime of each child (parent and child
    /// IDs, and whether they run concurrently), each executing tool after lock
    /// acquisition, and each suspended worker join (calling session ID). No
    /// callback receives conversation, command or permission content.
    pub fn install_execution_resources<T: Send + Sync + 'static>(
        &self,
        child: impl Fn(Uuid, Uuid, bool) -> T + Send + Sync + 'static,
        call: impl Fn(Uuid) -> T + Send + Sync + 'static,
        join: impl Fn(Uuid) -> T + Send + Sync + 'static,
    ) -> bool {
        self.active_children.install(child, call, join)
    }

    pub(super) fn waiting_workers(&self, report: Report) -> Vec<Uuid> {
        self.delegation
            .waiting(self.session_id(), &self.config.workspace_root, report)
    }

    pub(super) async fn collect_workers(&self, report: Report) -> Option<SteerMessage> {
        self.active_children
            .joining(
                self.session_id(),
                self.delegation.finish_pending(&self.config.cancel, report),
            )
            .await
    }

    /// Parent message and provider call IDs of the direct background jobs
    /// still working in this turn. A successful launch result alone does not
    /// establish liveness. Returns no labels, child IDs or control handles.
    pub fn active_worker_launches(&self) -> Vec<(Uuid, String)> {
        if self.is_cancelled() {
            return Vec::new();
        }
        let mut launches = self
            .delegation
            .launches(self.session_id(), &self.config.workspace_root)
            .into_iter()
            .filter(|(child, _, _)| self.is_active_child(*child))
            .map(|(_, message, call)| (message, call))
            .collect::<Vec<_>>();
        launches.sort_unstable();
        launches
    }

    /// Capture a one-use cancellation request for a currently running direct
    /// background worker. A child can be resumed under the same session UUID
    /// while a host displays its confirmation. This request only ever signals
    /// the original job. It returns `false` after replacement, completion,
    /// cancellation or loss of Build mode. Calling it does not collect output.
    pub fn background_worker_cancel(
        &self,
        child: Uuid,
    ) -> Option<impl Fn() -> bool + Send + Sync + 'static> {
        if self.is_cancelled() || self.mode().is_read_only() || !self.is_active_child(child) {
            return None;
        }
        let request = self.delegation.worker_cancel(
            self.session_id(),
            self.config.workspace_root.clone(),
            child,
        )?;
        let mode = self.mode.clone();
        let parent = self.cancel_token();
        let active = self.active_children.clone();
        Some(move || {
            let Ok(current) = mode.read() else {
                return false;
            };
            !current.is_read_only() && !parent.is_cancelled() && active.contains(child) && request()
        })
    }

    fn build(
        mut config: AgentRunnerConfig,
        resolver: Option<Arc<dyn super::ChildThreadResolver>>,
        models: Option<Arc<dyn super::ChildModelResolver>>,
        new_tracker: Option<fn() -> Arc<dyn FileTracker>>,
        compaction: super::CompactionOptions,
    ) -> Self {
        let directory = super::cwd::DirectorySource::default();
        let tasks = super::task_list::TaskPolicy::default();
        let locks = Arc::new(MutationLocks::new());
        let active_children = super::threads::ActiveChildren::default();
        let delegation = super::delegation::Delegation::default();
        let mut checkpoint_workers = None;
        // The built-in `subagent` tool is registered when Explore, General or
        // any custom subagent wiring is present. Explore keeps its own
        // provider/model; General gets the full parent toolset minus
        // `subagent`; custom agents get the parent toolset filtered by their
        // definition's policy (never recursive).
        let explore_config = config
            .subagent
            .clone()
            .or_else(|| config.general_subagent.clone());
        let has_custom = !config.custom_subagents.is_empty();
        if (explore_config.is_some() || has_custom) && config.subagent_tool_enabled {
            let already_registered = config
                .tools
                .iter()
                .any(|tool| tool.name() == SUBAGENT_TOOL_NAME);
            if !already_registered {
                // Workers may have a different provider. Neither nested
                // delegation nor a separately billed decision model should
                // be inherited from a foreground chat.
                let general_tools: Vec<Arc<dyn Tool>> = config
                    .tools
                    .iter()
                    .filter(|tool| !Self::reserved_worker_tool(tool.as_ref()))
                    .cloned()
                    .collect();
                let read_only_tools: Vec<Arc<dyn Tool>> = general_tools
                    .iter()
                    .filter(|tool| tool.is_read_only())
                    .cloned()
                    .collect();
                let general = config
                    .general_subagent
                    .as_ref()
                    .map(|general| GeneralRuntime {
                        provider: Arc::clone(&general.provider),
                        model: general.model.clone(),
                        system_prompt: general
                            .system_prompt
                            .clone()
                            .unwrap_or_else(|| DEFAULT_GENERAL_SYSTEM_PROMPT.to_owned()),
                        max_steps_per_turn: general
                            .max_steps_per_turn
                            .unwrap_or(config.max_steps_per_turn),
                        tools: general_tools.clone(),
                    });
                // Custom agents (T52): apply each definition's tool policy on
                // top of the parent's live toolset. The policy can only remove
                // tools; `subagent` is always removed so children cannot
                // recurse; the read-only flag is derived from the resulting
                // child tools (Plan gate + Explore mode for read-only agents).
                let mut custom: Vec<CustomRuntime> = config
                    .custom_subagents
                    .iter()
                    .map(|custom| {
                        let mut tools: Vec<Arc<dyn Tool>> = match &custom.tools {
                            CustomSubagentTools::All => general_tools.clone(),
                            CustomSubagentTools::Allow(names) => general_tools
                                .iter()
                                .filter(|tool| {
                                    names.iter().any(|name| {
                                        background_shells::policy_name_matches(name, tool.name())
                                    })
                                })
                                .cloned()
                                .collect(),
                            CustomSubagentTools::Except(names) => general_tools
                                .iter()
                                .filter(|tool| {
                                    !names.iter().any(|name| {
                                        background_shells::policy_name_matches(name, tool.name())
                                    })
                                })
                                .cloned()
                                .collect(),
                        };
                        tools.retain(|tool| tool.name() != SUBAGENT_TOOL_NAME);
                        let read_only = tools.iter().all(|tool| tool.is_read_only());
                        CustomRuntime {
                            name: custom.name.clone(),
                            description: custom.description.clone(),
                            provider: Arc::clone(&custom.provider),
                            model: custom.model.clone(),
                            system_prompt: custom.system_prompt.clone(),
                            max_steps_per_turn: custom
                                .max_steps_per_turn
                                .unwrap_or(config.max_steps_per_turn),
                            temperature: custom.temperature,
                            tools,
                            read_only,
                            permission_requester: custom.permission_requester.clone(),
                        }
                    })
                    .collect();
                custom.sort_by(|left, right| left.name.cmp(&right.name));
                let explore = match explore_config {
                    Some(explore) => ExploreRuntime {
                        provider: Arc::clone(&explore.provider),
                        model: explore.model.clone(),
                        system_prompt: explore
                            .system_prompt
                            .clone()
                            .unwrap_or_else(|| DEFAULT_EXPLORE_SYSTEM_PROMPT.to_owned()),
                        max_steps_per_turn: explore
                            .max_steps_per_turn
                            .unwrap_or(config.max_steps_per_turn),
                        tools: read_only_tools,
                    },
                    None => {
                        // Custom-only wiring: Explore falls back to the first
                        // custom definition's provider/model (the runtime
                        // always configures Explore explicitly).
                        let (provider, model, max_steps_per_turn) =
                            match config.custom_subagents.first() {
                                Some(first) => (
                                    Arc::clone(&first.provider),
                                    first.model.clone(),
                                    first
                                        .max_steps_per_turn
                                        .unwrap_or(config.max_steps_per_turn),
                                ),
                                None => (
                                    Arc::clone(&config.provider),
                                    config.model.clone(),
                                    config.max_steps_per_turn,
                                ),
                            };
                        ExploreRuntime {
                            provider,
                            model,
                            system_prompt: DEFAULT_EXPLORE_SYSTEM_PROMPT.to_owned(),
                            max_steps_per_turn,
                            tools: read_only_tools,
                        }
                    }
                };
                let runtime = SubagentRuntime {
                    new_tracker,
                    models,
                    locks: locks.clone(),
                    directory: directory.clone(),
                    tasks: tasks.clone(),
                    shell_wait: config.tools.iter().any(|t| t.name() == "bash_wait"),
                    shell_kill: config.tools.iter().any(|t| t.name() == "bash_kill"),
                    explore,
                    general,
                    custom,
                    compaction: compaction.clone(),
                    compaction_threshold: config.compaction_threshold,
                    auto_compaction: config.auto_compaction,
                    title_timeout: config.title_timeout,
                    temperature: config.temperature,
                    reasoning_effort: config.reasoning_effort,
                    tool_output_dir: config.tool_output_dir.clone(),
                    store: Arc::clone(&config.store),
                    events: config.events.clone(),
                    permission_requester: Arc::clone(&config.permission_requester),
                    file_tracker: Arc::clone(&config.file_tracker),
                    snapshots: Arc::clone(&config.snapshots),
                    lsp_client: config.lsp_client.clone(),
                };
                let workers = Arc::new(SubagentTool::new(
                    runtime,
                    resolver,
                    active_children.clone(),
                    delegation.clone(),
                ));
                checkpoint_workers = Some(Arc::clone(&workers));
                config.tools.push(workers);
            }
        }
        let mode = config.mode;
        Self {
            config,
            locks,
            directory,
            tasks,
            turn_lock: Arc::new(Mutex::new(())),
            mode: Arc::new(RwLock::new(mode)),
            todos: Arc::new(std::sync::Mutex::new(None)),
            title_attempted: Arc::new(AtomicBool::new(false)),
            turn_system_prompt: None,
            directory_guidance: None,
            saved_message: None,
            denied_mcp: Arc::default(),
            skill_mentions: None,
            worker_mentions: None,
            one_shot_titles: false,
            retry_interrupted_text: false,
            job_wait: None,
            output_schema: None,
            primary_mode_hint: false,
            context_estimates: false,
            background_compaction: false,
            compaction,
            steer: Arc::new(SteerChannel::new()),
            active_children,
            delegation,
            checkpoint_workers,
            nested_explore_steps: 0,
            reserve_final_step: false,
            recover_empty_answer: true,
            explore_budget: None,
        }
    }

    /// Opt this runner into ephemeral, per-step input estimates. Off by
    /// default, including on independently constructed child runners.
    #[must_use]
    pub fn with_context_estimates(mut self, enabled: bool) -> Self {
        self.context_estimates = enabled;
        self
    }

    /// Identify a verified primary chat for the live Explore mode reminder.
    /// This changes only the provider prompt. Child runners retain their
    /// separate prompts, and all mode and permission checks stay independent.
    #[must_use]
    pub fn with_primary_mode_hint(mut self, primary: bool) -> Self {
        self.primary_mode_hint = primary;
        self
    }

    /// Override only this primary chat's effort. Child tools have already
    /// captured the host's default and can resolve their own model variants.
    /// Passing `None` explicitly restores the provider default for this chat.
    pub fn with_primary_effort(mut self, effort: Option<ReasoningEffort>) -> Self {
        self.config.reasoning_effort = effort;
        self
    }

    /// The configuration this runner was built with.
    ///
    /// Note that [`AgentRunnerConfig::mode`] is the initial mode; the live
    /// mode after a runtime [`AgentRunner::set_mode`] switch is
    /// [`AgentRunner::mode`].
    pub fn config(&self) -> &AgentRunnerConfig {
        &self.config
    }

    /// Recognize denied MCP names in replayed or guessed calls without
    /// offering the tools to the provider. The active policy still decides
    /// whether an attempted call is a denial.
    pub fn with_denied_mcp_names(mut self, names: HashSet<String>) -> Self {
        self.denied_mcp = Arc::new(names);
        self
    }

    /// The session id used for history and events.
    pub fn session_id(&self) -> Uuid {
        self.config.session_id
    }

    /// The live [`AgentMode`] that the next step will run under.
    pub fn mode(&self) -> AgentMode {
        match self.mode.read() {
            Ok(guard) => *guard,
            Err(poisoned) => *poisoned.into_inner(),
        }
    }

    /// Whether a picker can offer this built-in worker role in the live mode.
    ///
    /// This checks the same registration, role filters and prompt prefix used by
    /// the delegation tool. It neither prompts nor grants access. A real call must
    /// still check the full task, optional model and any requested write access.
    pub fn can_mention_worker(&self, name: &str) -> bool {
        self.worker_visible_in(name, self.mode())
    }

    fn worker_visible_in(&self, name: &str, mode: AgentMode) -> bool {
        mode != AgentMode::Explore
            && self.config.model.supports_tools != Some(false)
            && self
                .checkpoint_workers
                .as_ref()
                .is_some_and(|workers| workers.role_visible(name, mode))
            && !self
                .config
                .permission_requester
                .is_explicitly_denied(PermissionAction::Subagent, &format!("{name}: "))
    }

    /// Switch the agent mode at runtime (for example Build ↔ Plan) on the same
    /// runner/session without rebuilding it.
    ///
    /// The switch is visible immediately to [`AgentRunner::mode`] and takes
    /// effect on the **next step**: the runner re-filters the tool definitions
    /// advertised to the provider and the [`crate::ToolContext::agent_mode`]
    /// handed to tools for that step. Calls already dispatched from the current
    /// step keep the mode they started with. A delegated writer has its
    /// own step loop. Leaving Build withdraws its permission to continue,
    /// including any launch still waiting for a decision.
    ///
    /// The switch is persisted best-effort through
    /// [`MessageStore::update_session_mode`] (a no-op for stores without
    /// session metadata; `SqliteRepository` updates the session row). A
    /// persistence failure is reported as a non-fatal [`AgentEvent::Error`]
    /// and does not undo the in-memory switch.
    pub fn set_mode(&self, mode: AgentMode) {
        self.set_live_mode(mode);
        if let Err(error) = self
            .config
            .store
            .update_session_mode(self.config.session_id, mode)
        {
            self.emit(AgentEvent::Error {
                session_id: Some(self.config.session_id),
                message: format!("failed to persist session mode: {error}"),
                fatal: false,
            });
        }
    }

    /// Apply an already persisted mode or withdraw write access locally.
    ///
    /// Shares the immediate mode change and delegated writer cancellation
    /// of [Self::set_mode] across clones without another store write. Hosts
    /// that admit a mode change atomically must never write through a stale
    /// session handle after the transaction commits.
    pub fn set_live_mode(&self, mode: AgentMode) {
        let mut current = self
            .mode
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *current = mode;
        if mode.is_read_only() {
            self.delegation.stop_writers();
        }
    }

    /// The newest todo list captured from `todowrite` tool results, if any.
    ///
    /// Captured from `ToolOutput.metadata["todos"]` in tool dispatch, kept in
    /// shared runner state and included in every compaction summary so a todo
    /// list is never lost when older messages are compacted away.
    pub fn latest_todos(&self) -> Option<Vec<TodoItem>> {
        match self.todos.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// Capture a `todowrite` result's `metadata["todos"]` array into runner
    /// state. Malformed metadata is ignored (the tool call itself already
    /// succeeded).
    pub(crate) fn capture_todos(&self, metadata: &serde_json::Value) {
        let Some(value) = metadata.get("todos") else {
            return;
        };
        let Ok(todos) = serde_json::from_value::<Vec<TodoItem>>(value.clone()) else {
            return;
        };
        match self.todos.lock() {
            Ok(mut guard) => *guard = Some(todos),
            Err(poisoned) => *poisoned.into_inner() = Some(todos),
        }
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

    /// Submit a mid-turn steer prompt for the running turn.
    ///
    /// The prompt is **not** persisted here: it is queued on the runner and
    /// injected at the next step boundary (after the current step's tool
    /// results, or after a step that produced no tool calls) where it becomes
    /// a normal `Role::User` message in the session history and the next
    /// provider request. The returned [`SteerReceipt::message_id`] is the id
    /// that message will carry; the runner emits
    /// [`crate::AgentEvent::SteerInjected`] when it is actually persisted.
    ///
    /// # Errors
    ///
    /// * [`SteerError::NotRunning`] — no turn is running (idle, already
    ///   finished, or the turn is between the final boundary and its task
    ///   exit). Callers can queue the prompt as a follow-up without loss.
    /// * [`SteerError::Stopping`] — the running turn has been cancelled.
    /// * [`SteerError::Empty`] — the prompt is empty or whitespace-only.
    /// * [`SteerError::TooLong`] — the prompt exceeds
    ///   [`super::MAX_STEER_PROMPT_LENGTH`] characters.
    /// * [`SteerError::TooMany`] — [`super::MAX_PENDING_STEERS`] steers are
    ///   already waiting for the next step boundary.
    /// * [`SteerError::NoStepsRemaining`] — the turn's step budget is spent, so
    ///   the steer could never be carried by a provider call.
    ///
    /// Steers are text-only; images are not accepted by this channel.
    pub fn steer(&self, prompt: &str) -> Result<SteerReceipt, SteerError> {
        if self.config.cancel.is_cancelled() {
            let accepting = self.steer.with(|state| state.is_accepting());
            return Err(if accepting {
                SteerError::Stopping
            } else {
                SteerError::NotRunning
            });
        }
        let message = self.steer.submit(prompt)?;
        Ok(SteerReceipt {
            session_id: self.config.session_id,
            message_id: message.id,
        })
    }

    /// Withdraw this exact pending prompt before the turn claims it.
    ///
    /// A successful withdrawal guarantees this runner will neither persist
    /// nor inject that prompt. The current step may already have observed
    /// the interruption. A false result gives no delivery guarantee. Check
    /// the original receipt before offering any replay.
    pub fn withdraw_pending_steer(&self, receipt: SteerReceipt) -> bool {
        self.steer.with(|state| {
            self.session_id() == receipt.session_id
                && !self.is_cancelled()
                && state.withdraw(receipt.message_id)
        })
    }

    /// Number of accepted steers still waiting for the next step boundary.
    pub fn pending_steers(&self) -> usize {
        self.steer.with(|state| state.pending())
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
        self.run_turn_with_images(prompt, Vec::new()).await
    }

    /// Run a text turn and report its assigned user message ID exactly once,
    /// immediately after a successful save and before starting the provider.
    /// A turn cancelled before persistence produces no receipt.
    pub async fn run_turn_with_receipt(
        &self,
        prompt: &str,
        on_persisted: &(dyn Fn(Uuid) + Sync),
    ) -> Result<TurnOutcome, AgentError> {
        self.run_turn_inner(
            Some(prompt),
            Vec::new(),
            false,
            PromptWrite::Receipt(on_persisted),
        )
        .await
    }

    /// Run one text turn and observe durable rows in save order. This
    /// consumes the supplied runner clone. Other turns and delegated sessions
    /// never inherit its callback. No message is copied onto the event bus.
    ///
    /// A receipt proves only a successful save, including one before a later
    /// failure. Callers must check the outcome before accepting a whole turn.
    /// Keep callbacks short. They run after persistence while the turn is held.
    pub async fn run_turn_with_saved_messages(
        mut self,
        prompt: &str,
        saved: impl Fn(&Message) + Send + Sync + 'static,
    ) -> Result<TurnOutcome, AgentError> {
        self.saved_message = Some(Arc::new(saved));
        self.run_turn(prompt).await
    }

    /// Observe the exact durable rows from one submitted attachment turn.
    /// As with [Self::run_turn_with_saved_messages], this consumes the runner
    /// clone and never enables observation on the session's other turns.
    /// Set `fast` only after the user approved Fast processing for this turn.
    pub async fn run_turn_with_observed_attachments(
        mut self,
        prompt: &str,
        attachments: Vec<UserAttachment>,
        fast: bool,
        saved: impl Fn(&Message) + Send + Sync + 'static,
    ) -> Result<TurnOutcome, AgentError> {
        self.saved_message = Some(Arc::new(saved));
        self.run_turn_inner(Some(prompt), attachments, fast, PromptWrite::Normal)
            .await
    }

    pub(super) fn observe_saved(&self, message: &Message) {
        if let Some(saved) = &self.saved_message {
            if message.session_id == self.config.session_id {
                saved(message);
            }
        }
    }

    pub(super) fn save_turn_message(&self, message: &Message) -> Result<(), AgentError> {
        self.config.store.save_message(message)?;
        self.observe_saved(message);
        Ok(())
    }

    fn save_step_results(
        &self,
        assistant: Option<&Message>,
        result: &Message,
        outcomes: &[super::dispatch::CallOutcome],
    ) -> Result<(), AgentError> {
        let Some(assistant) = assistant else {
            return self.save_turn_message(result);
        };
        let changes: Vec<_> = outcomes
            .iter()
            .enumerate()
            .filter(|(_, outcome)| {
                !outcome.is_error
                    && !outcome.truncated
                    && !outcome.cancelled
                    && matches!(outcome.name.as_str(), "write" | "edit" | "apply_patch")
            })
            .filter_map(|(index, outcome)| {
                let diff = outcome.diff.as_deref()?;
                (!diff.is_empty()).then_some((index, diff))
            })
            .collect();
        if changes.is_empty() {
            return self.save_turn_message(result);
        }
        self.config
            .store
            .save_tool_message(assistant, result, &changes)?;
        self.observe_saved(result);
        Ok(())
    }

    /// Run one text turn on an explicitly reviewed conversation.
    ///
    /// After loading the replay, invoke the caller's compare-and-append
    /// operation in place of the initial message store write. It must save
    /// this user message to the runner's store exactly once, or return an
    /// error without saving it when the review no longer matches. A failed
    /// commit finishes the turn without contacting the provider.
    pub async fn run_reviewed_turn(
        &self,
        prompt: &str,
        commit: &(dyn Fn(&Message) -> Result<(), AgentError> + Sync),
    ) -> Result<TurnOutcome, AgentError> {
        self.run_turn_inner(
            Some(prompt),
            Vec::new(),
            false,
            PromptWrite::Reviewed(commit),
        )
        .await
    }

    /// Submit one reviewed text or attachment turn on a runner clone.
    ///
    /// As in [Self::run_reviewed_turn], `commit` must atomically compare
    /// the reviewed conversation and append exactly this user message, or
    /// fail without saving it. This happens after acquiring the turn lock
    /// and loading history. The observer receives only successfully stored
    /// messages for this turn. Enable `fast` only after explicit approval.
    pub async fn run_reviewed_submission(
        mut self,
        prompt: &str,
        attachments: Vec<UserAttachment>,
        fast: bool,
        saved: impl Fn(&Message) + Send + Sync + 'static,
        commit: &(dyn Fn(&Message) -> Result<(), AgentError> + Sync),
    ) -> Result<TurnOutcome, AgentError> {
        self.saved_message = Some(Arc::new(saved));
        self.run_turn_inner(
            Some(prompt),
            attachments,
            fast,
            PromptWrite::Reviewed(commit),
        )
        .await
    }

    /// Run a single explicitly approved goal. The turn lock, tool checks,
    /// step budget and stop token cover the entire operation. Only this
    /// entry point can perform extra billed goal verification.
    pub async fn run_goal_turn(
        &self,
        goal: &dyn super::TurnGoal,
    ) -> Result<TurnOutcome, AgentError> {
        self.run_turn_inner(
            Some(goal.objective()),
            Vec::new(),
            false,
            PromptWrite::Goal(goal),
        )
        .await
    }

    /// Run one user turn that may also carry image attachments.
    ///
    /// Identical to [`AgentRunner::run_turn`] except that the persisted user
    /// message contains one [`MessagePart::Image`] per attachment after the
    /// prompt text. Text-only calls behave exactly like `run_turn` (a single
    /// `Text` part). When `prompt` is empty and at least one image is supplied
    /// the user message omits the `Text` part entirely, which is how an
    /// image-only prompt is represented in history and on the provider wire.
    ///
    /// Image parts are included in provider requests, prompt-cache breakpoint
    /// computation treats them as non-cacheable (they never receive a cache
    /// marker), and the compaction summarizer receives a short text placeholder
    /// instead of the bytes so cheap text-only summarizer models still work.
    pub async fn run_turn_with_images(
        &self,
        prompt: &str,
        images: Vec<ImageAttachment>,
    ) -> Result<TurnOutcome, AgentError> {
        let attachments = images
            .into_iter()
            .map(UserAttachment::Image)
            .collect::<Vec<_>>();
        self.run_turn_inner(Some(prompt), attachments, false, PromptWrite::Normal)
            .await
    }

    /// T115: run one user turn that may carry ordered image and PDF document
    /// attachments.
    ///
    /// Identical to [`AgentRunner::run_turn_with_images`] except that the
    /// persisted user message contains one [`MessagePart::Image`] or
    /// [`MessagePart::Document`] or [`MessagePart::Recording`] per attachment, **in the order supplied**,
    /// after the prompt text. When `prompt` is empty and at least one
    /// attachment is supplied, the user message omits the `Text` part
    /// entirely (attachment-only prompts are represented that way in history
    /// and on the provider wire).
    ///
    /// Documents are included in provider requests, prompt-cache breakpoint
    /// computation treats them as non-cacheable (they never receive a cache
    /// marker), and the compaction summarizer receives a short
    /// `[PDF attachment: <name>]` placeholder instead of the bytes so cheap
    /// text-only summarizer models still work. Title generation only reads
    /// text parts (with a short `PDF: <name>` hint for document-only prompts).
    pub async fn run_turn_with_attachments(
        &self,
        prompt: &str,
        attachments: Vec<UserAttachment>,
    ) -> Result<TurnOutcome, AgentError> {
        self.run_turn_inner(Some(prompt), attachments, false, PromptWrite::Normal)
            .await
    }

    /// Whether this runner can request paid Fast processing for its exact model.
    pub fn supports_fast_mode(&self) -> bool {
        self.config
            .provider
            .supports_fast_mode(&self.config.model.id)
    }

    /// The user explicitly requested Fast processing for this single turn.
    /// Subagents, title/summary generation and automatic follow-ups use their
    /// ordinary provider path and never inherit this choice.
    pub async fn run_turn_with_fast_mode(
        &self,
        prompt: &str,
        attachments: Vec<UserAttachment>,
    ) -> Result<TurnOutcome, AgentError> {
        self.run_turn_inner(Some(prompt), attachments, true, PromptWrite::Normal)
            .await
    }

    /// T90: run a **background-resume turn** for this runner's session.
    ///
    /// Identical to [`AgentRunner::run_turn`] except that it persists **no
    /// new user prompt**: the turn exists only to deliver pending
    /// background-shell completion notices (claimed at the first step boundary
    /// through the normal [`crate::background_shells::BackgroundShells`]
    /// pipeline, persisted as synthetic `Role::User` messages and announced
    /// with [`AgentEvent::SteerInjected`]) and to let the model react to them.
    /// The desktop `AppRuntime` starts such a turn when a background shell
    /// finishes while its session is idle; `run` CLI callers never do.
    ///
    /// If no notice is pending when the turn reaches its first step boundary
    /// (for example the session was deleted or an inline `bash_wait`/`bash_kill`
    /// claimed the only notice in the meantime), the turn finishes cleanly with
    /// [`TurnStopReason::Completed`] and zero steps **without calling the
    /// provider** and without persisting anything: a resume turn is never a
    /// duplicate answer to the previous prompt.
    ///
    /// Cancellation is not an error: a pre-cancelled turn persists nothing and
    /// leaves pending notices unclaimed; a cancel after the first boundary
    /// keeps whatever notice was already persisted (at-most-once claim).
    pub async fn run_background_resume_turn(&self) -> Result<TurnOutcome, AgentError> {
        self.run_turn_inner(None, Vec::new(), false, PromptWrite::Normal)
            .await
    }

    /// Shared implementation of user turns (`prompt = Some`) and T90
    /// background-resume turns (`prompt = None`). A resume turn skips the
    /// initial user message and must have claimed at least one completion
    /// notice at its first step boundary before calling the provider.
    async fn run_turn_inner(
        &self,
        prompt: Option<&str>,
        attachments: Vec<UserAttachment>,
        fast: bool,
        write: PromptWrite<'_>,
    ) -> Result<TurnOutcome, AgentError> {
        let config = &self.config;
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

        if let Some(message) = config.model.retirement_notice() {
            return Err(self.abort_turn(
                0,
                AgentError::Provider(crate::ProviderError::Unsupported { message }),
            ));
        }
        if let Err(error) = super::validate_model_attachments(&config.model, &attachments) {
            return Err(self.abort_turn(0, AgentError::Provider(error)));
        }
        let goal = if let PromptWrite::Goal(approved) = &write {
            match super::goal::ActiveGoal::new(*approved, self) {
                Ok(active) => Some(active),
                Err(error) => return Err(self.abort_turn(0, error)),
            }
        } else {
            None
        };
        let supports_fast = self.supports_fast_mode();
        if fast && attachments.is_empty() && prompt.is_none_or(|s| s.trim().is_empty()) {
            return Err(self.abort_turn(
                0,
                AgentError::Unsupported("Fast mode requires a prompt or attachment.".into()),
            ));
        }
        if fast && !supports_fast {
            return Err(self.abort_turn(
                0,
                AgentError::Provider(crate::ProviderError::Unsupported {
                    message: "Fast mode is unavailable on this model and provider.".into(),
                }),
            ));
        }
        // Validate the whole registry before touching history or the provider:
        // an invalid configuration must not leave a prompt persisted.
        if let Err(error) = self.validate_tools() {
            return Err(self.abort_turn(0, error));
        }

        // Keep the idle runner unchanged. Only this turn owns its bound store
        // and instruction snapshot. Clones share locks, steering and children.
        let mut active = Box::new(self.clone());
        if let (Some(_), Some(source)) = (prompt, &self.turn_system_prompt) {
            let source = Arc::clone(source);
            let cancel = config.cancel.clone();
            let result = tokio::task::spawn_blocking(move || {
                if cancel.is_cancelled() {
                    None
                } else {
                    source()
                }
            })
            .await;
            if config.cancel.is_cancelled() {
                return Ok(self.finish_turn(0, TurnStopReason::Cancelled, None));
            }
            let Ok(Some(system_prompt)) = result else {
                return Err(self.abort_turn(
                    0,
                    AgentError::Unsupported(
                        "Could not verify project instructions. Check the workspace and try again."
                            .into(),
                    ),
                ));
            };
            // A config shadow alone would leave native compaction reading
            // the original instructions via self.config(). A runner clone
            // shares this turn's locks, control channels and child registry.
            active.config.system_prompt = system_prompt;
        }
        active
            .run_validated_turn(prompt, attachments, fast, write, goal, supports_fast)
            .await
    }

    pub(super) fn generation_history(&self) -> Result<Vec<Message>, AgentError> {
        let config = self.config();
        // A native checkpoint authenticates all covered rows and may need
        // the originals again after rejection. Never project those rows.
        if self.compaction.native_models.contains(&config.model.id) {
            config.store.load_messages(config.session_id)
        } else {
            config.store.load_generation_history(config.session_id)
        }
    }

    async fn run_validated_turn(
        &mut self,
        prompt: Option<&str>,
        attachments: Vec<UserAttachment>,
        fast: bool,
        write: PromptWrite<'_>,
        mut goal: Option<super::goal::ActiveGoal<'_>>,
        supports_fast: bool,
    ) -> Result<TurnOutcome, AgentError> {
        let config = &self.config;
        let session_id = config.session_id;
        let max_steps = u32::try_from(config.max_steps_per_turn).unwrap_or(u32::MAX);
        // T55: open the steering channel for this turn. The RAII guard closes
        // it (and drops any un-injected steer) on every exit path: completion,
        // MaxSteps, cancellation, provider/store failure or panic.
        let _steer_guard = SteerTurnGuard::begin(Arc::clone(&self.steer), max_steps);

        let _children = self.delegation.begin_with_depth(
            session_id,
            config.workspace_root.clone(),
            self.steer.clone(),
            self.reserve_final_step,
            if self.mode() == AgentMode::Build {
                self.nested_explore_steps
            } else {
                0
            },
            &config.cancel,
        );
        let mut history = match self.generation_history() {
            Ok(messages) => messages,
            Err(error) => return Err(self.abort_turn(0, error)),
        };
        // SQLite and transfers use serde's skip rule. An in-memory store
        // can also hand us Rust values directly, bypassing deserialization.
        super::tool_documents::strip_saved(&mut history);
        self.restore_tasks(&mut history);
        self.restore_native_context(&mut history);
        // Freeze the set before persisting this turn's prompt. Steers and
        // screenshots returned by tools in this turn are protected as well.
        let mut media = super::media::MediaWindow::new(&history, config);
        let mut tool_documents = super::tool_documents::ToolDocuments::default();
        // `prompt = None` is the T90 background-resume turn: no user prompt is
        // persisted (the only user-role messages it may add are the synthetic
        // shell completion notices claimed at the first step boundary).
        let mut submitted = None;
        if let Some(prompt) = prompt {
            let mut parts = Vec::with_capacity(1 + attachments.len());
            // A text-only prompt keeps its single `Text` part exactly as before
            // (including an empty string, which direct callers may pass). With
            // attachments, an empty prompt means "attachments only": omit the
            // Text part.
            if !prompt.is_empty() || attachments.is_empty() {
                parts.push(MessagePart::text(prompt));
            }
            parts.extend(attachments.into_iter().map(|attachment| match attachment {
                UserAttachment::Image(image) => MessagePart::Image {
                    media_type: image.media_type,
                    data: image.data,
                    name: image.name,
                },
                UserAttachment::Recording(file) => {
                    let name = crate::recording::sanitize_recording_name(
                        &file.media_type,
                        file.name.as_deref(),
                    );
                    MessagePart::recording(file.media_type, file.data, Some(name))
                }
                UserAttachment::Document(document) => MessagePart::Document {
                    media_type: document.media_type,
                    data: document.data,
                    name: document.name,
                },
            }));
            let user_message = Message::new(session_id, Role::User, parts, now_millis());
            if let Err(error) = write.save(config.store.as_ref(), &user_message) {
                return Err(self.abort_turn(0, error));
            }
            self.observe_saved(&user_message);
            // Reviewed and goal writes bypass MessageStore::save_message.
            // Bind only after their compare-and-append has succeeded.
            match config.store.bind_submitted_turn(&user_message) {
                Ok(Some(bound)) => self.config.store = bound,
                Ok(None) => {}
                Err(error) => return Err(self.abort_turn(0, error)),
            }
            submitted = Some(user_message.id);
            history.push(user_message);
        } else {
            // A resume turn has no initial prompt. Isolate its eventual
            // notices or racing steer without binding the idle runner.
            match config.store.bind_background_turn(session_id) {
                Ok(Some(bound)) => self.config.store = bound,
                Ok(None) => {}
                Err(error) => return Err(self.abort_turn(0, error)),
            }
        }

        let config = &self.config;
        // Only a final provider refusal of this precise prompt can mark it.
        // A retry, background wake, steer or subsequent tool step must never
        // attach a failure to an older question.
        let rejected = |history: &[Message], error: &crate::ProviderError| {
            if let (Some(request), Some(kind)) = (
                history
                    .last()
                    .filter(|m| Some(m.id) == submitted && m.role == Role::User),
                super::PromptFailure::from_provider(error),
            ) {
                config.store.record_prompt_failure(request, kind);
            }
        };

        // First user prompt of the session, used for the title fallback.
        let first_user_prompt = first_user_prompt(&history);
        // Never derive references from replay, attachments, tool results or
        // an automatic worker wakeup. Keep provider tool metadata stable
        // through retries and subsequent steps in this turn.
        let worker_mentions = self
            .worker_mentions
            .as_deref()
            .filter(|selected| selected.claim(prompt) && goal.is_none());
        let skill_ids = match (prompt, &self.skill_mentions) {
            (Some(text), Some(resolve)) if text.contains('@') => resolve(text),
            _ => Vec::new(),
        };
        let mut jobs = super::foreground_wait::Wait::new(if prompt.is_some() {
            self.job_wait.clone()
        } else {
            None
        });
        let mut steps: u32 = 0;
        let persistent_start =
            (config.reasoning_effort == Some(ReasoningEffort::Persistent)).then(now_millis);
        let mut last_assistant: Option<Message> = None;
        let mut previous_header = None;
        // After a summarizer failure, automatic compaction is attempted at most
        // once per turn: the turn continues with the uncompacted context.
        let mut compaction_failed = false;
        let mut automatic = self.compaction_budget();
        let mut can_prepare = self.background_compaction && prompt.is_some();
        let mut early_summary = None;
        let reduced_window =
            automatic.is_some_and(|budget| budget.window < config.model.input_window());
        let mut overflow_retried = false;
        let mut shortened_notice = false;
        let mut exhausted_notice = false;
        // Never resurrect a selection from a stored or imported transcript.
        let schema = self.output_schema.as_ref();
        let route = super::budget::RouteBudget::new(config.provider.name(), schema);
        let mut requested_tools = catalog::Selection::new(route.schema);
        // Discard only the rejected batch on the outbound view. A subsequent
        // tool step can still use fresh reasoning from the repaired request.
        let mut rejected_replay = HashSet::new();
        // A goal or unattended worker has its own completion and billing
        // policy. Only a direct prompt can ask for a missing answer.
        let recover_empty =
            self.recover_empty_answer && schema.is_none() && prompt.is_some() && goal.is_none();
        let mut retry_interrupted_text = self.retry_interrupted_text && recover_empty;
        let mut continuation = Continuation::default();

        loop {
            if config.cancel.is_cancelled() {
                return Ok(self.finish_turn(
                    steps,
                    TurnStopReason::Cancelled,
                    last_assistant.as_ref(),
                ));
            }
            if goal.as_ref().is_some_and(|active| !active.current(self)) {
                return Ok(self.finish_turn(
                    steps,
                    TurnStopReason::Cancelled,
                    last_assistant.as_ref(),
                ));
            }
            if let Err(error) = config.store.check_submitted_turn() {
                return Err(self.abort_turn(steps, error));
            }
            // Nested Explore reserves step one before session creation.
            // Every additional call draws from the same root-turn budget.
            if steps >= max_steps
                || (steps > 0
                    && self
                        .explore_budget
                        .as_ref()
                        .is_some_and(|budget| !budget.take_step()))
            {
                return Ok(self.finish_turn(
                    steps,
                    TurnStopReason::MaxSteps,
                    last_assistant.as_ref(),
                ));
            }

            // A running parent can use findings before its final answer.
            // Only claimed notifications cross this boundary. Do not signal
            // a suspended host or wake a new turn for a nonblocking check.
            if steps > 0 && steps + 1 < max_steps {
                if let Some(results) = self
                    .delegation
                    .finish_pending(&config.cancel, Report::Progress)
                    .await
                {
                    if let Err(error) = self.persist_steers(&mut history, session_id, vec![results])
                    {
                        return Err(self.abort_turn(steps, error));
                    }
                    continuation.reset();
                }
            }
            // A partial report can trigger useful work or a provider retry.
            // If that consumed the penultimate step, preserve the last call
            // for the original siblings and opted-in worker notifications.
            if steps + 1 == max_steps {
                // A tool-only step may have launched more work without
                // passing through a final answer. Collect those results
                // before committing the last available provider call.
                let group = if jobs.reserve_last_call() {
                    Report::All
                } else {
                    Report::Deferred
                };
                if let Some(results) = jobs
                    .workers(self, group)
                    .await
                    .map_err(|err| self.abort_turn(steps, err))?
                {
                    if let Err(error) = self.persist_steers(&mut history, session_id, vec![results])
                    {
                        return Err(self.abort_turn(steps, error));
                    }
                    continuation.reset();
                }
                if jobs.reserve_last_call() {
                    jobs.wait_for_shells(self, true, None)
                        .await
                        .map_err(|err| self.abort_turn(steps, err))?;
                }
                if config.cancel.is_cancelled() {
                    return Ok(self.finish_turn(
                        steps,
                        TurnStopReason::Cancelled,
                        last_assistant.as_ref(),
                    ));
                }
            }
            // T81: step boundary. Persist claimed completion notices for
            // background shells that finished since the previous boundary
            // (including while the session was idle, or while the previous
            // step's provider stream was in flight) as synthetic user messages
            // so the model sees them before this step's request is built.
            let notices = jobs.notices(self);
            let persisted_notices = notices.len();
            if let Err(error) = self.persist_background_notices(&mut history, session_id, notices) {
                return Err(self.abort_turn(steps, error));
            }
            // T90: a background-resume turn exists only to deliver pending
            // completion notices. If none were claimable at the first boundary
            // (the session/shells were removed, an inline bash_wait/bash_kill
            // claimed the notice, or a racing user turn already consumed it),
            // finish cleanly without a provider call so the previous user
            // prompt is never answered twice. Claim or close atomically. A
            // withdrawal between counting and draining could otherwise
            // leave this turn with no input and still spend a provider call.
            let pending = if prompt.is_none() && steps == 0 && persisted_notices == 0 {
                let Some(pending) = self.steer.with(|state| state.take_or_close()) else {
                    return Ok(self.finish_turn(0, TurnStopReason::Completed, None));
                };
                pending
            } else {
                // T55: inject prompts submitted during the previous step or
                // before the first provider request, in order.
                self.steer.with(|state| state.take_pending())
            };
            if !pending.is_empty() {
                if let Some(active) = goal.take() {
                    active.steered();
                }
            }
            if !pending.is_empty() || persisted_notices > 0 {
                continuation.reset();
            }
            if let Err(error) = self.persist_steers(&mut history, session_id, pending) {
                return Err(self.abort_turn(steps, error));
            }

            // Snapshot the live mode and the tool list for this step. A runtime
            // `set_mode` (even one issued by a tool of the previous step) takes
            // effect here, on the next step's request and tool contexts.
            let step_mode = {
                // Serialize a new writer scope with set_mode. Switching
                // Plan -> Build alone cannot authorize an older tool call.
                let mode = self
                    .mode
                    .read()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if mode.is_read_only() {
                    self.delegation.stop_writers();
                } else {
                    self.delegation.begin_build_step(&config.cancel);
                }
                *mode
            };
            let mut active_tools = self.tools_for_mode(step_mode);
            let mut tool_definitions: Vec<ToolDefinition> =
                active_tools.iter().map(|tool| tool.definition()).collect();
            super::tool_documents::configure_read(config, &mut tool_definitions);
            if let Some(selected) = worker_mentions {
                selected.describe(self, step_mode, &mut tool_definitions);
            }
            if !skill_ids.is_empty() {
                if let Some(skill) = tool_definitions
                    .iter_mut()
                    .find(|tool| tool.name == "skill")
                {
                    skill
                        .description
                        .push_str("\nThe current user message mentions ");
                    skill.description.push_str(&skill_ids.join(", "));
                    skill.description.push('.');
                }
            }

            steps = steps.saturating_add(1);
            // Mirror the provider-call counter so a steer is refused when no
            // step remains to carry it (`max_steps` is never extended).
            self.steer.with(|state| state.set_steps_used(steps));
            let step_number = steps;
            let assistant_id = Uuid::new_v4();
            jobs.expect_step(assistant_id);
            let mut request = build_completion_request(config, &tool_definitions, &history);
            super::request::describe_mode(&mut request, step_mode, self.primary_mode_hint);
            if let Some(active) = &mut goal {
                active.describe(&mut request, submitted);
            }
            if let Some(start) = persistent_start {
                super::request::describe_persistent_turn(
                    &mut request,
                    session_id,
                    start,
                    now_millis(),
                    step_number,
                    max_steps,
                );
            }
            let report_only = self.reserve_final_step && step_number == max_steps;
            if step_number == max_steps && !tool_definitions.is_empty() {
                // Keep prior tool schemas available for replaying tool results.
                // The prompt is turn-local, and project instructions stay last.
                let instruction = if report_only {
                    "This is the last model response available for this turn. Tools are disabled. Reply in text with completed work, verification, unresolved issues, and next steps. Do not claim unverified results.\n\n"
                } else {
                    "This is the last model response available for this turn. Summarize completed work, verification, and anything still unresolved. If you call another tool, you will not receive its result until a later turn.\n\n"
                };
                request.system_prompt.insert_str(0, instruction);
            }
            let directory = super::cwd::StepDirectory::resolve(
                &self.directory,
                session_id,
                &config.workspace_root,
                &config.working_dir,
            );
            if !report_only {
                self.describe_checkpoint_work(&mut request, step_mode, assistant_id, &directory);
            }
            directory.describe(&config.workspace_root, &mut request.system_prompt);
            if !config.cancel.is_cancelled() {
                directory
                    .describe_guidance(
                        &config.workspace_root,
                        self.directory_guidance.as_ref(),
                        submitted.filter(|_| !report_only),
                        &mut request,
                    )
                    .await;
            }

            let responses_replay = |part: &MessagePart| matches!(part, MessagePart::ProviderReplay(record) if record.provider == "openai_responses");
            if !rejected_replay.is_empty() {
                for message in &mut request.messages {
                    if rejected_replay.contains(&message.id) {
                        message.parts.retain(|part| !responses_replay(part));
                    }
                }
                request.prompt_cache_breakpoints = super::request::prompt_cache_breakpoints(
                    &config.model,
                    request.tools.len(),
                    &request.messages,
                );
            }
            let native_window = request
                .messages
                .first()
                .filter(|row| super::view::native_row(row))
                .map(|row| row.id);
            let carries_replay = rejected_replay.is_empty()
                && request.messages.iter().any(|message| {
                    message.role == Role::Assistant && message.parts.iter().any(responses_replay)
                });
            tool_documents.project(&mut request, config);
            let projection = media.prepare(&mut request, config, &history);
            let omitted = projection.notify;
            if omitted {
                self.emit(AgentEvent::Error {
                    session_id: Some(session_id),
                    message: "Some history or tool attachments were left out for this model’s input limits. Original messages remain in the saved chat.".into(),
                    fatal: false,
                });
            }
            if route.schema_fills_window(&request, config.model.input_window()) {
                return Err(self.abort_turn(steps.saturating_sub(1), AgentError::Config("The answer schema plus instructions fill this model's context window. Shorten the schema or choose a larger model.".into())));
            }
            let offered = !request.tools.is_empty();
            let catalog =
                requested_tools.prepare(config, step_mode, &mut active_tools, &mut request);
            if offered && request.tools.is_empty() && !exhausted_notice {
                exhausted_notice = true;
                self.emit(AgentEvent::Error{
                    session_id:Some(session_id),
                    message:"No tools fit this model's remaining context. Shorten the prompt, compact the conversation or choose a larger window to use tools.".into(),
                    fatal:false,
                });
            }
            if super::budget::reserve_reply(
                &mut request,
                &config.model,
                route,
                &history,
                previous_header,
            ) && !shortened_notice
            {
                shortened_notice = true;
                self.emit(AgentEvent::Error{
                    session_id:Some(session_id),
                    message:"Some tool results were shortened for this model's context window. The saved chat is unchanged.".into(),
                    fatal:false,
                });
            }
            let mut estimate = self.context_estimates.then(super::ContextEstimate::default);
            let requested = request.max_tokens;
            let header = super::budget::fit_step(
                &mut request,
                &config.model,
                route,
                &history,
                previous_header,
                assistant_id,
                estimate.as_mut(),
            );
            if let Some(menu) = catalog
                .as_ref()
                .filter(|_| steps == 1 && prompt.is_some() && !omitted && schema.is_none())
            {
                super::budget::recheck_catalog_reply(
                    &mut request,
                    &config.model,
                    &history,
                    requested,
                    |tools, growth| menu.released(tools, growth),
                );
            }
            if steps == 1 && prompt.is_some() && history.len() == 1 && !omitted {
                if let Some(message) = super::budget::initial_limit(
                    &request,
                    &config.model,
                    config.provider.name(),
                    requested,
                ) {
                    if config.cancel.is_cancelled() {
                        return Ok(self.finish_turn(0, TurnStopReason::Cancelled, None));
                    }
                    return Err(self.abort_turn(0, AgentError::Config(message)));
                }
            }
            // Open the provider stream, racing cancellation so a stalled
            // provider cannot delay a cancelled turn.
            let events = config.events.clone();
            let on_retry: crate::provider::RetryObserver =
                Arc::new(move |attempt, delay, status| {
                    events.publish(AgentEvent::ProviderRetry {
                        session_id,
                        message_id: assistant_id,
                        attempt,
                        delay_ms: u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
                        status,
                    });
                });
            if let Err(error) = config.store.check_submitted_turn() {
                return Err(self.abort_turn(steps, error));
            }
            let provider_result = tokio::select! {
                biased;
                _ = config.cancel.cancelled() => {
                    return Ok(self.finish_turn(steps, TurnStopReason::Cancelled, last_assistant.as_ref()));
                }
                result = async{
                    match schema{
                        Some(schema)=>config.provider.stream_structured(request,fast,on_retry,schema).await,
                        None=>config.provider.stream_observed(request,fast,on_retry).await,
                    }
                }=> result,
            };

            let mut stream = match provider_result {
                Ok(stream) => stream,
                Err(error) => {
                    // Admission can outlive a rewind in another window.
                    config
                        .store
                        .check_submitted_turn()
                        .map_err(|error| self.abort_turn(steps, error))?;
                    // Only pre-stream errors are safe to retry. No partial
                    // assistant message or tool execution has been produced
                    // for this step. The rejected attempt still counts.
                    if (carries_replay || native_window.is_some())
                        && matches!(&error, crate::ProviderError::Http {
                            status: 400 | 422, message, ..
                        } if message == "invalid_encrypted_content")
                    {
                        if let Some(id) = native_window {
                            self.reject_native_context(&mut history, id);
                            // Keep a rejected window out of the retry, including
                            // through an automatic compaction after the repair.
                            compaction_failed = true;
                        }
                        if steps >= max_steps {
                            rejected(&history, &error);
                            return Err(self.abort_turn(steps, AgentError::Provider(error)));
                        }
                        rejected_replay.extend(
                            history
                                .iter()
                                .filter(|message| {
                                    message.role == Role::Assistant
                                        && message.parts.iter().any(responses_replay)
                                })
                                .map(|message| message.id),
                        );
                        self.emit(AgentEvent::Error {
                            session_id: Some(session_id),
                            message: if native_window.is_some() {
                                "Provider rejected the private context window. Retrying with saved conversation history.".into()
                            } else {
                                "Provider rejected saved reasoning. Retrying with visible conversation history.".into()
                            },
                            fatal: false,
                        });
                        continue;
                    }
                    if steps < max_steps && media.recover(projection.visible, &error, &history) {
                        self.emit(AgentEvent::Error{
                            session_id:Some(session_id),
                            message:"Provider media limit reached. Retrying with fewer history or tool attachments. The saved conversation is unchanged.".into(),
                            fatal:false,
                        });
                        continue;
                    }
                    // A second body-size rejection can now be text pressure.
                    // Remain inside the one existing overflow recovery, only
                    // on an ordinary prompt with no private replay to lose.
                    let text_pressure = schema.is_none()
                        && goal.is_none()
                        && !self.compaction.native_models.contains(&config.model.id)
                        && projection.rejected_as_text(&error, &history, submitted);
                    if !overflow_retried
                        && !compaction_failed
                        && config.auto_compaction != AutoCompaction::Manual
                        && steps < max_steps
                        && (is_context_overflow(&error) || text_pressure)
                    {
                        // Recovery uses its own split and must not overlap
                        // a previous draft of the rejected context.
                        drop(early_summary.take());
                        can_prepare = false;
                        match self
                            .attempt_compaction(&mut history, CompactionTrigger::Overflow, None)
                            .await
                        {
                            CompactionAttempt::Compacted(_) => {
                                overflow_retried = true;
                                if reduced_window {
                                    automatic = None;
                                }
                                continue;
                            }
                            CompactionAttempt::Cancelled => {
                                return Ok(self.finish_turn(
                                    steps,
                                    TurnStopReason::Cancelled,
                                    last_assistant.as_ref(),
                                ));
                            }
                            CompactionAttempt::Failed(message) => {
                                self.emit(AgentEvent::Error {
                                    session_id: Some(session_id),
                                    message,
                                    fatal: false,
                                });
                            }
                            CompactionAttempt::NothingToCompact => {}
                        }
                    }
                    rejected(&history, &error);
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
                || config.store.check_submitted_turn(),
            )
            .await;
            // Dropping the stream ends the in-flight provider request.
            drop(stream);
            let stop = stop.map_err(|error| self.abort_turn(steps, error))?;
            // A chat-only route must never buy a second step to answer an
            // unsolicited tool request. Use normal interrupted-call handling
            // to account for this step and keep the saved history paired.
            let stop = if config.model.supports_tools == Some(false)
                && matches!(stop, StreamStop::Done(_))
                && accumulator.has_tool_calls()
            {
                StreamStop::Failed(crate::ProviderError::Unsupported {
                    message: "This chat-only model returned a tool call. No tools ran. Choose a model with tool support to perform actions.".into(),
                })
            } else {
                stop
            };
            // The adapter can emit its document cache entry just before
            // Done. Cancellation or failure in that gap must not authorize
            // a later replay. Keep display-only reasoning origin markers.
            if !matches!(&stop, StreamStop::Done(Finish::Complete)) {
                accumulator.parts.retain(|part| {
                    !matches!(
                        part,
                        MessagePart::ProviderReplay(row) if row.provider == "openrouter_pdf_chat"
                    )
                });
            }
            let usage = accumulator.usage;
            let cost_usd = if let Some(charge) = accumulator.provider_charge {
                charge
            } else if supports_fast || config.provider.uses_direct_pricing(&config.model.provider) {
                // Only an eligible route can report a paid speed tier. Fall
                // back to the requested tier when the server omits it.
                let tier = if supports_fast {
                    accumulator.service_tier.unwrap_or(if fast {
                        crate::ServiceTier::Fast
                    } else {
                        crate::ServiceTier::Standard
                    })
                } else {
                    crate::ServiceTier::Standard
                };
                super::pricing::tier_cost_usd(&config.model, &usage, tier)
            } else {
                compute_cost_usd(&config.model, &usage)
            };

            let billed = (accumulator.saw_usage || accumulator.provider_charge.is_some())
                .then_some((usage, cost_usd));
            match stop {
                StreamStop::Cancelled => {
                    let calls = accumulator.finish_with_tasks(&self.tasks);
                    let saved = self.persist_interrupted_message(
                        assistant_id,
                        accumulator.parts,
                        &calls,
                        Interruption::Cancelled,
                        billed,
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
                    // This is a new parent step authorized by the caller,
                    // never an adapter replay. Re-enter the normal loop to
                    // check cancellation, the submitted prompt and budgets.
                    if retry_interrupted_text
                        && steps < max_steps
                        && continuation.prefix().is_empty()
                        && !config.cancel.is_cancelled()
                        && accumulator.interrupted_text(&error)
                    {
                        retry_interrupted_text = false;
                        self.emit(AgentEvent::Error{
                            session_id:Some(session_id),
                            message:"Retrying interrupted text once (--retry-interrupted). The provider may have billed the incomplete attempt.".into(),
                            fatal:false,
                        });
                        continue;
                    }
                    // A rejected schema invalidates prior complete blocks too.
                    // Never finalize tool arguments, synthesize results or
                    // replay rejected text. Preserve the charge if reported.
                    let (parts, calls) =
                        if matches!(error, crate::ProviderError::SchemaEnforcementFailed) {
                            (Vec::new(), Vec::new())
                        } else {
                            let calls = accumulator.finish_with_tasks(&self.tasks);
                            (accumulator.parts, calls)
                        };
                    let synthetic =
                        format!("Tool not executed because the provider stream failed: {error}");
                    self.emit(AgentEvent::Error {
                        session_id: Some(session_id),
                        message: error.to_string(),
                        fatal: true,
                    });
                    let saved = self.persist_interrupted_message(
                        assistant_id,
                        parts,
                        &calls,
                        Interruption::ProviderFailure(&synthetic),
                        billed,
                    );
                    if matches!(&saved, Ok(None)) {
                        rejected(&history, &error);
                    }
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
                StreamStop::Done(finish) => {
                    let calls = accumulator.finish_with_tasks(&self.tasks);
                    let mut parts = accumulator.parts;
                    parts.push(step_meta_part(&config.model, usage, cost_usd));
                    let assistant = Message {
                        id: assistant_id,
                        session_id,
                        role: Role::Assistant,
                        parts,
                        created_at: now_millis(),
                    };
                    if let Err(error) = self.save_turn_message(&assistant) {
                        return Err(self.abort_turn(steps, error));
                    }
                    media.accepted(config);
                    if let Some(estimate) = estimate {
                        self.emit(AgentEvent::ContextEstimated {
                            session_id,
                            message_id: assistant_id,
                            estimate,
                        });
                    }
                    self.emit(AgentEvent::StepFinished {
                        session_id,
                        message_id: assistant_id,
                        step: step_number,
                        model_id: config.model.id.clone(),
                        usage,
                        cost_usd,
                    });
                    let finished = last_assistant.insert(assistant.clone());
                    history.push(assistant);
                    if usage.input_tokens != 0
                        || usage.cache_read_tokens != 0
                        || usage.cache_write_tokens != 0
                    {
                        previous_header = Some(header);
                    }

                    // A complete JSON argument is still unsafe when the
                    // provider cut the response short. Pair all calls before
                    // considering continuation, cancellation or refusal.
                    let stale_goal = goal.as_ref().is_some_and(|active| !active.current(self));
                    if let Some(result) =
                        finish.skipped_tools(session_id, &calls, report_only, stale_goal)
                    {
                        if let Err(error) = self.save_turn_message(&result) {
                            return Err(self.abort_turn(steps, error));
                        }
                        history.push(result);
                        // The next boundary handles cancellation or MaxSteps.
                        // Do not enter dispatch, prepare another summary or
                        // publish a tool start for a call that cannot run.
                        if !stale_goal && report_only && finish == Finish::Complete {
                            continue;
                        }
                    }
                    if stale_goal {
                        return Ok(self.finish_turn(
                            steps,
                            TurnStopReason::Cancelled,
                            last_assistant.as_ref(),
                        ));
                    }
                    // A second constrained request produces a new root
                    // object, not the suffix of an interrupted JSON value.
                    // Pair interrupted calls above, then stop without billing
                    // the user for an invalid concatenation.
                    if schema.is_some() && finish == Finish::Length {
                        return Err(self.abort_turn(steps,AgentError::Provider(crate::ProviderError::Stream{
                            message:"Structured answer exceeded the output limit. Use a smaller answer schema or increase the model's output allowance.".into(),
                        })));
                    }
                    match continuation.next(
                        finish,
                        !calls.is_empty(),
                        &finished.parts,
                        recover_empty,
                    ) {
                        Err(error) => return Err(self.abort_turn(steps, error)),
                        Ok(Some(instruction)) => {
                            // At the budget boundary the loop will finish with
                            // MaxSteps. Don't leave a dangling synthetic prompt.
                            if steps < max_steps {
                                let note = SteerMessage {
                                    id: Uuid::new_v4(),
                                    text: instruction.into(),
                                };
                                if let Err(error) =
                                    self.persist_steers(&mut history, session_id, vec![note])
                                {
                                    return Err(self.abort_turn(steps, error));
                                }
                            }
                            continue;
                        }
                        Ok(None) => {}
                    }
                    // Auto-compaction: estimate context usage from the latest
                    // usage report (this step's StepMeta, or the newest
                    // StepMeta after the last compaction when the step
                    // reported no usage) against the working window.
                    let compact_due = !compaction_failed
                        && automatic.is_some_and(|budget| {
                            latest_step_usage(&history).is_some_and(|latest| {
                                budget.reached(context_tokens(config.provider.name(), latest))
                            })
                        });
                    // A large fixed prompt or retained tail can remain over
                    // a cost cap forever. Only one early summary per turn.
                    // A real provider context rejection can still recover.
                    if compact_due {
                        can_prepare = false;
                        if reduced_window {
                            automatic = None;
                        }
                    }

                    if calls.is_empty() {
                        if compact_due {
                            match self
                                .attempt_compaction(
                                    &mut history,
                                    CompactionTrigger::Automatic,
                                    early_summary.take(),
                                )
                                .await
                            {
                                CompactionAttempt::Compacted(_)
                                | CompactionAttempt::NothingToCompact => {}
                                CompactionAttempt::Failed(message) => {
                                    compaction_failed = true;
                                    // Non-fatal: the turn still completes with
                                    // the uncompacted context.
                                    self.emit(AgentEvent::Error {
                                        session_id: Some(session_id),
                                        message,
                                        fatal: false,
                                    });
                                }
                                CompactionAttempt::Cancelled => {
                                    return Ok(self.finish_turn(
                                        steps,
                                        TurnStopReason::Cancelled,
                                        last_assistant.as_ref(),
                                    ));
                                }
                            }
                        }
                        if steps < max_steps {
                            let report = if steps + 1 == max_steps {
                                Report::All
                            } else {
                                Report::Ready
                            };
                            if let Some(results) = jobs
                                .workers(self, report)
                                .await
                                .map_err(|err| self.abort_turn(steps, err))?
                            {
                                if let Err(error) =
                                    self.persist_steers(&mut history, session_id, vec![results])
                                {
                                    return Err(self.abort_turn(steps, error));
                                }
                                continuation.reset();
                                continue;
                            }
                            if config.cancel.is_cancelled() {
                                return Ok(self.finish_turn(
                                    steps,
                                    TurnStopReason::Cancelled,
                                    last_assistant.as_ref(),
                                ));
                            }
                        }
                        // T81: final step boundary. A background shell that
                        // finished while this final step streamed (or during
                        // compaction) keeps the turn alive for one more provider
                        // call, exactly like a steer, provided the step budget
                        // still allows another call. When the budget is spent
                        // the notice is left pending for the next turn instead
                        // of being claimed and lost.
                        if steps >= max_steps
                            && !config.cancel.is_cancelled()
                            && jobs.outstanding(self)
                        {
                            return Ok(self.finish_turn(
                                steps,
                                TurnStopReason::MaxSteps,
                                last_assistant.as_ref(),
                            ));
                        }
                        if steps < max_steps && !config.cancel.is_cancelled() {
                            jobs.wait_for_shells(
                                self,
                                steps + 1 == max_steps,
                                last_assistant.as_ref(),
                            )
                            .await
                            .map_err(|err| self.abort_turn(steps, err))?;
                            if config.cancel.is_cancelled() {
                                return Ok(self.finish_turn(
                                    steps,
                                    TurnStopReason::Cancelled,
                                    last_assistant.as_ref(),
                                ));
                            }
                            let notices = jobs.notices(self);
                            if !notices.is_empty() {
                                if let Err(error) = self.persist_background_notices(
                                    &mut history,
                                    session_id,
                                    notices,
                                ) {
                                    return Err(self.abort_turn(steps, error));
                                }
                                continuation.reset();
                                // Carry any steer accepted during the final
                                // step along with the notice without closing
                                // the steering channel.
                                let pending = self.steer.with(|state| state.take_pending());
                                if let Err(error) =
                                    self.persist_steers(&mut history, session_id, pending)
                                {
                                    return Err(self.abort_turn(steps, error));
                                }
                                continue;
                            }
                        }
                        // A goal check may take a while. Leave steering open and
                        // decide on the verdict only after checking for new input.
                        let proposed = if let Some(active) = &goal {
                            active
                                .propose(
                                    self,
                                    steps < max_steps,
                                    continuation.prefix(),
                                    last_assistant.as_ref(),
                                )
                                .await
                        } else {
                            None
                        };
                        if let Some(active) = &mut goal {
                            if !active.current(self) {
                                return Ok(self.finish_turn(
                                    steps,
                                    TurnStopReason::Cancelled,
                                    last_assistant.as_ref(),
                                ));
                            }
                            if self.pending_steers() == 0
                                && proposed
                                    .as_ref()
                                    .is_some_and(|decision| active.advance(decision))
                            {
                                continuation.reset();
                                continue;
                            }
                        }
                        // T55: final step boundary. A steer accepted during this
                        // step keeps the turn alive for one more provider call
                        // (the prior step had no tool calls, so without this the
                        // final answer could not incorporate it). `take_or_close`
                        // is atomic: when no steer is waiting the channel closes
                        // here so a steer racing the finish is refused cleanly
                        // instead of being stranded. Steers never extend
                        // `max_steps`: acceptance is refused once `steps` has
                        // reached the budget, so `continue` can only happen
                        // while another provider call is still allowed.
                        if let Some(pending) = self.steer.with(|state| state.take_or_close()) {
                            if let Some(active) = goal.take() {
                                active.steered();
                            }
                            continuation.reset();
                            match self.persist_steers(&mut history, session_id, pending) {
                                Ok(0) => {
                                    return Ok(self.finish_turn(
                                        steps,
                                        TurnStopReason::Cancelled,
                                        last_assistant.as_ref(),
                                    ));
                                }
                                Ok(_) => continue,
                                Err(error) => return Err(self.abort_turn(steps, error)),
                            }
                        }
                        if let Some(active) = goal {
                            active.finish(proposed);
                        }
                        let mut outcome = self.finish_turn(
                            steps,
                            TurnStopReason::Completed,
                            last_assistant.as_ref(),
                        );
                        continuation.combine(&mut outcome);
                        self.maybe_title(first_user_prompt.as_deref()).await;
                        return Ok(outcome);
                    }

                    let prepared = if compact_due {
                        early_summary
                            .take()
                            .or_else(|| self.prepare_compaction(&history))
                    } else {
                        if can_prepare && steps < max_steps {
                            early_summary = automatic.and_then(|budget| {
                                self.prepare_early_summary(&history, budget, usage)
                            });
                            can_prepare = early_summary.is_none();
                        }
                        None
                    };
                    if let Err(error) = config.store.check_submitted_turn() {
                        return Err(self.abort_turn(steps, error));
                    }
                    let mut outcomes = self
                        .execute_tool_calls(
                            assistant_id,
                            &calls,
                            &active_tools,
                            step_mode,
                            directory,
                            &history,
                        )
                        .await;
                    if let Some(catalog) = catalog {
                        requested_tools.observe(&catalog, &calls, &outcomes);
                    }
                    if let Some(active) = &mut goal {
                        active.tools(outcomes.len(), outcomes.iter().any(|item| item.is_error));
                    }
                    let mut tool_message =
                        Message::new(session_id, Role::Tool, Vec::new(), now_millis());
                    tool_documents.capture(&tool_message, &mut outcomes, config);
                    tool_message.parts = outcomes
                        .iter()
                        .map(|outcome| {
                            if outcome.cancelled {
                                return MessagePart::cancelled_tool_result(
                                    &outcome.call_id,
                                    &outcome.name,
                                    &outcome.output,
                                );
                            }
                            let mut result = MessagePart::tool_result_with_images(
                                outcome.call_id.clone(),
                                outcome.name.clone(),
                                outcome.output.clone(),
                                outcome.is_error,
                                outcome.truncated,
                                outcome.images.clone(),
                            );
                            // Only dispatch can supply a native process status.
                            // Tool output may be untrusted, truncated, or spilled.
                            if let MessagePart::ToolResult { exit_code, .. } = &mut result {
                                *exit_code = outcome.exit_code;
                            }
                            result
                        })
                        .collect();
                    if let Err(error) =
                        self.save_step_results(last_assistant.as_ref(), &tool_message, &outcomes)
                    {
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
                            cancelled: outcome.cancelled,
                            exit_code: outcome.exit_code,
                            truncated: outcome.truncated,
                            diff: outcome.diff.clone(),
                            images: outcome.images.clone(),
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

                    // Compact after the step's tool results are persisted and
                    // before the next provider request.
                    if compact_due {
                        match self
                            .attempt_compaction(
                                &mut history,
                                CompactionTrigger::Automatic,
                                prepared,
                            )
                            .await
                        {
                            CompactionAttempt::Compacted(_)
                            | CompactionAttempt::NothingToCompact => {}
                            CompactionAttempt::Failed(message) => {
                                compaction_failed = true;
                                self.emit(AgentEvent::Error {
                                    session_id: Some(session_id),
                                    message,
                                    fatal: false,
                                });
                            }
                            CompactionAttempt::Cancelled => {
                                return Ok(self.finish_turn(
                                    steps,
                                    TurnStopReason::Cancelled,
                                    last_assistant.as_ref(),
                                ));
                            }
                        }
                    }
                }
            }
        }
    }

    /// Validate the tool registry.
    ///
    /// Contract: `Tool::definition().name == Tool::name()` and names are
    /// unique; a violation is a configuration error rather than a provider
    /// request with an ambiguous tool list. The whole registry is validated,
    /// not just the tools the current mode advertises.
    fn validate_tools(&self) -> Result<(), AgentError> {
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
        }
        Ok(())
    }

    /// Use the same tool list for schema publication and execution. Apply
    /// model preferences only to a full editing suite. Narrow agent policies
    /// and custom registries must retain their explicitly selected tools.
    pub(super) fn tools_for_mode(&self, mode: AgentMode) -> Vec<Arc<dyn Tool>> {
        use crate::EditTools;
        if self.config.model.supports_tools == Some(false) {
            return Vec::new();
        }
        let mut tools: Vec<_> = self
            .config
            .tools
            .iter()
            .filter(|tool| match mode {
                AgentMode::Build => true,
                AgentMode::Plan => tool.is_read_only(),
                AgentMode::Explore => tool.is_read_only() && tool.name() != SUBAGENT_TOOL_NAME,
            })
            .cloned()
            .collect();
        if mode == AgentMode::Build
            && ["edit", "write", "apply_patch"].iter().all(|name| {
                tools
                    .iter()
                    .any(|tool| tool.name() == *name && !tool.is_read_only())
            })
        {
            match self.config.model.edit_tools {
                Some(EditTools::Patch) => {
                    tools.retain(|tool| !matches!(tool.name(), "edit" | "write"))
                }
                Some(EditTools::EditWrite) => tools.retain(|tool| tool.name() != "apply_patch"),
                None => {}
            }
        }
        tools
    }

    fn title_provider(&self) -> Option<(Arc<dyn Provider>, ModelSpec)> {
        self.config.title_model.clone().or_else(|| {
            if self.one_shot_titles {
                return None;
            }
            self.config
                .subagent
                .as_ref()
                .map(|subagent| (Arc::clone(&subagent.provider), subagent.model.clone()))
        })
    }

    /// Preview a requested title without updating the session or consuming
    /// its automatic title attempt. Failed completions return no suggestion.
    pub async fn suggest_title(&self) -> Result<Option<String>, AgentError> {
        self.suggest_title_if_current(|_| true).await
    }

    /// Bind a preview to the actual source selected from saved history. A
    /// declined source must not fall through to an unreviewed later prompt.
    /// Check again after a completion so a stale title never leaves the runner.
    pub async fn suggest_title_if_current(
        &self,
        current: impl Fn(&Message) -> bool + Send + Sync,
    ) -> Result<Option<String>, AgentError> {
        let id = self.config.session_id;
        let Some((source, prompt)) = self
            .config
            .store
            .load_title_history(id)?
            .into_iter()
            .find_map(|row| title_prompt(&row).map(|prompt| (row, prompt)))
        else {
            return Ok(None);
        };
        let Some((provider, model)) = self.title_provider() else {
            return Ok(None);
        };
        if !current(&source) {
            return Ok(None);
        }
        let title = title::request_title(
            provider,
            &model,
            &prompt,
            id,
            self.config.title_timeout,
            self.config.store.as_ref(),
            &self.config.events,
        )
        .await;
        Ok(title.filter(|_| current(&source)))
    }

    /// Title at most once after a completed turn. Skip named sessions and
    /// stores without session metadata.
    async fn maybe_title(&self, first_user_prompt: Option<&str>) {
        if self.config.store.check_submitted_turn().is_err()
            || self.title_attempted.swap(true, Ordering::SeqCst)
        {
            return;
        }
        let session_id = self.config.session_id;
        match self.config.store.session_title(session_id) {
            Ok(Some(title)) if !title.trim().is_empty() => return,
            Ok(None) => return,
            Ok(Some(_)) => {}
            Err(error) => {
                self.emit(AgentEvent::Error {
                    session_id: Some(session_id),
                    message: format!("failed to read the session title: {error}"),
                    fatal: false,
                });
                return;
            }
        }
        let cheap = self.title_provider();
        let store = Arc::clone(&self.config.store);
        let first = first_user_prompt.unwrap_or_default().to_owned();
        let timeout = self.config.title_timeout;
        let events = self.config.events.clone();
        let finish = async move {
            // Detached work may first be polled after another terminal has
            // already removed the prompt. Do not send a stale title request.
            if store.check_submitted_turn().is_ok() {
                title::finish_title(session_id, first, cheap, timeout, store, events).await;
            }
        };
        if self.one_shot_titles {
            tokio::select! {
                _ = self.config.cancel.cancelled() => {}
                () = finish => {}
            }
        } else {
            tokio::spawn(finish);
        }
    }

    /// Publish an event on the configured bus.
    pub(crate) fn emit(&self, event: AgentEvent) {
        self.config.events.publish(event);
    }

    /// T81: persist claimed background-shell completion notices as synthetic
    /// `Role::User` messages in FIFO order.
    ///
    /// Each notice keeps the stable `notification_id` generated for the shell
    /// when it was spawned, so the same notice can never be persisted twice.
    /// It is announced with the existing `SteerInjected` event — the generic
    /// "a synthetic user message was admitted at a step boundary" event — so
    /// TUI/desktop transcript renderers show it in the same place the model
    /// sees it without adding a frozen event variant. Claimed notices are
    /// persisted even if cancellation races the boundary: the claim is
    /// at-most-once and dropping one would lose the result silently.
    /// Returns the number of notices persisted.
    fn persist_background_notices(
        &self,
        history: &mut Vec<Message>,
        session_id: Uuid,
        notices: Vec<BackgroundNotice>,
    ) -> Result<usize, AgentError> {
        let mut injected = 0;
        for notice in notices {
            let text = notice.render();
            let message = Message {
                id: notice.notification_id,
                session_id,
                role: Role::User,
                parts: vec![MessagePart::text(text.clone())],
                created_at: now_millis(),
            };
            self.save_turn_message(&message)?;
            history.push(message);
            self.emit(AgentEvent::SteerInjected {
                session_id,
                message_id: notice.notification_id,
                text,
            });
            injected += 1;
        }
        Ok(injected)
    }

    /// T55: persist steers drained from the steering channel as normal
    /// `Role::User` messages, in FIFO order.
    ///
    /// Each message keeps the id generated when the steer was accepted (the
    /// one returned by [`AgentRunner::steer`]), gets a fresh `created_at`, is
    /// appended to `history` and is announced with `SteerInjected` before the
    /// next provider request is built. If cancellation fires while draining,
    /// the remaining steers are not persisted; they are dropped like any other
    /// pending steer cleared by Stop. Returns the number persisted.
    fn persist_steers(
        &self,
        history: &mut Vec<Message>,
        session_id: Uuid,
        steers: Vec<SteerMessage>,
    ) -> Result<usize, AgentError> {
        let mut injected = 0;
        for steer in steers {
            if self.config.cancel.is_cancelled() {
                break;
            }
            let message = Message {
                id: steer.id,
                session_id,
                role: Role::User,
                parts: vec![MessagePart::text(steer.text.clone())],
                created_at: now_millis(),
            };
            self.save_turn_message(&message)?;
            history.push(message);
            self.emit(AgentEvent::SteerInjected {
                session_id,
                message_id: steer.id,
                text: steer.text,
            });
            injected += 1;
        }
        Ok(injected)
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
            final_text: last_assistant.and_then(message_text),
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
    /// Returns `Ok(None)` when neither content nor billing was observed.
    /// Even a failure before the first text delta can incur a charge.
    /// All tool results are synthetic with `is_error: true`,
    /// `truncated: false`. Only explicit interruptions are marked cancelled.
    fn persist_interrupted_message(
        &self,
        assistant_id: Uuid,
        mut parts: Vec<MessagePart>,
        calls: &[ParsedCall],
        interruption: Interruption<'_>,
        billed: Option<(TokenUsage, f64)>,
    ) -> Result<Option<Message>, AgentError> {
        if parts.is_empty() && billed.is_none() {
            return Ok(None);
        }
        if let Some((usage, cost_usd)) = billed {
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
        self.save_turn_message(&assistant)?;
        if !calls.is_empty() {
            let result_parts: Vec<MessagePart> = calls
                .iter()
                .map(|call| match interruption {
                    Interruption::Cancelled => MessagePart::cancelled_tool_result(
                        &call.call_id,
                        &call.name,
                        super::CANCELLED_BY_USER_OUTPUT,
                    ),
                    Interruption::ProviderFailure(output) => {
                        MessagePart::tool_result(&call.call_id, &call.name, output, true, false)
                    }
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
fn message_text(message: &Message) -> Option<String> {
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

/// Text of the first user prompt in `history` that has visible text.
///
/// Compaction messages are `Role::User` but carry only a `Compaction` part, so
/// they are skipped; the fallback scans seeded user messages before the current
/// prompt, then the current prompt itself. An attachment-only user message has
/// no text; it contributes a short display hint built from the first
/// attachment's `name` (`Image: photo.png`, `PDF: report.pdf`) or the bare
/// word (`Image`, `PDF`) so attachment-only sessions still get a meaningful
/// title instead of the generic untitled fallback. PDF bytes are never read
/// for the title (text-only generation).
/// Returns `None` only when no user message has non-whitespace text or an
/// attachment (the title fallback then uses [`super::UNTITLED_FALLBACK_TITLE`]).
fn first_user_prompt(history: &[Message]) -> Option<String> {
    history.iter().find_map(title_prompt)
}

fn title_prompt(message: &Message) -> Option<String> {
    if message.role != Role::User {
        return None;
    }
    message_text(message)
        .filter(|text| !text.trim().is_empty())
        .map(|text| super::local_context::auxiliary(&text).unwrap_or(text))
        .or_else(|| attachment_title_hint(message))
}

/// Short title hint for an attachment-only user message: `Image: <name>` /
/// `PDF: <name>` for the first image or document carrying a display name,
/// otherwise the bare kind (`Image` / `PDF`).
fn attachment_title_hint(message: &Message) -> Option<String> {
    let mut kind: Option<&'static str> = None;
    let mut name: Option<&str> = None;
    for part in &message.parts {
        let (part_kind, part_name) = match part {
            MessagePart::Image {
                name: part_name, ..
            } => ("Image", part_name.as_deref()),
            MessagePart::Document {
                name: part_name, ..
            } => ("PDF", part_name.as_deref()),
            // Do not disclose recording filenames to auxiliary title models.
            MessagePart::Recording { media_type, .. } => (
                if media_type.starts_with("video/") {
                    "Video"
                } else {
                    "Audio"
                },
                None,
            ),
            _ => continue,
        };
        if kind.is_none() {
            kind = Some(part_kind);
        }
        if name.is_none() {
            name = part_name
                .map(str::trim)
                .filter(|candidate| !candidate.is_empty());
        }
    }
    let kind = kind?;
    Some(match (kind, name) {
        (_, Some(name)) => {
            let bounded: String = name.chars().take(TITLE_NAME_HINT_CHARS).collect();
            format!("{kind}: {bounded}")
        }
        (kind, None) => kind.to_owned(),
    })
}

/// Maximum characters of an attachment filename used in the title fallback hint.
const TITLE_NAME_HINT_CHARS: usize = 40;

#[cfg(test)]
mod skill_mention_tests {
    use super::*;

    #[test]
    fn only_occupied_mentions_are_excluded_and_only_for_the_original_prompt() {
        let resolve: Arc<SkillMentions> = Arc::new(|text| {
            text.split_whitespace()
                .filter_map(|s| s.strip_prefix('@').map(str::to_owned))
                .collect()
        });
        let original = "📝 @on file with @inside @on @end";
        let start = original.find('@').unwrap();
        let end = original.rfind("@on").unwrap();
        let local = excluding_skill_mentions(
            resolve.clone(),
            original,
            vec![
                end - 7..end,
                start..end - 1,
                start..end,
                1..original.len(),
                0..usize::MAX,
            ],
        );
        assert_eq!(local(original), ["on", "end"]);
        assert_eq!(
            local("📝 @on file with @inside @on @new"),
            ["on", "inside", "on", "new"]
        );
        assert_eq!(resolve(original), ["on", "inside", "on", "end"]);
    }

    #[test]
    fn ordinary_ranges_and_invalid_unicode_boundaries_reuse_the_resolver() {
        let resolve: Arc<SkillMentions> = Arc::new(|_| Vec::new());
        let local = excluding_skill_mentions(resolve.clone(), "🌿 @manual", vec![0..4, 1..8, 4..5]);
        assert!(Arc::ptr_eq(&resolve, &local));
    }
}
