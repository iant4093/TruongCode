//! Agent runtime: the provider ↔ tool loop, its configuration and persistence boundary.
//!
//! This module implements T1.D1 plus the T1.D2 runtime behaviour: Build/Plan/
//! Explore mode control, the built-in read-only `explore` subagent, automatic
//! and explicit context compaction, and detached session titling. It exposes:
//!
//! * [`AgentRunner`] — drives one user turn end to end: streams a provider
//!   completion, accumulates text / reasoning / tool-call parts, executes the
//!   requested tools (read-only calls concurrently, mutating calls under
//!   per-path locks), applies LLM-bound output spillover, persists the
//!   resulting history and publishes [`crate::AgentEvent`]s on the shared
//!   [`crate::EventBus`]. It also owns the live [`crate::AgentMode`]
//!   ([`AgentRunner::mode`] / [`AgentRunner::set_mode`]), runs automatic and
//!   explicit ([`AgentRunner::compact_now`]) context compaction, captures the
//!   newest `todowrite` list and triggers detached titling after the first
//!   completed turn.
//! * [`AgentRunnerConfig`] — the shared `Arc` trait objects and per-turn
//!   settings, including the [`crate::Provider`], tool registry,
//!   [`crate::SnapshotManager`], [`crate::FileTracker`], optional
//!   [`crate::LspClient`], [`crate::PermissionRequester`], [`MessageStore`],
//!   event bus, cancellation token, `compaction_threshold`, `title_timeout`
//!   and the optional [`SubagentConfig`] Explore and General subagent wiring.
//! * [`TurnOutcome`] — what one [`AgentRunner::run_turn`] produced: session id,
//!   `steps`, stop [`crate::TurnStopReason`], final assistant message id and
//!   final assistant text.
//! * [`AgentError`] — typed failures (provider, message store, snapshot,
//!   configuration, unsupported capability, compaction, I/O).
//! * [`MessageStore`] — the history and session-metadata boundary
//!   (`load_messages`, `save_message`, plus defaulted `update_session_title`,
//!   `session_title`, `update_session_mode` and `create_session`); the SQLite
//!   adapter is `impl MessageStore for SqliteRepository` in `opencode-storage`,
//!   and [`InMemoryMessageStore`] is a ready-made in-process implementation.
//!   [`SessionSpec`] / [`SessionInfo`] describe sessions created through
//!   `create_session`.
//! * [`SubagentConfig`] — provider/model wiring for the built-in `subagent`
//!   tool (registered automatically by [`AgentRunner::new`]): Explore
//!   (read-only, [`crate::AgentMode::Explore`]) and General (write-capable,
//!   [`crate::AgentMode::Build`], full toolset minus `subagent`). The Explore
//!   wiring is also reused by compaction summaries and session titling. The
//!   tool runs a real child [`AgentRunner`] and returns only the child's final
//!   summary text; see [`SUBAGENT_TOOL_NAME`], [`EXPLORE_AGENT`],
//!   [`GENERAL_AGENT`], [`DEFAULT_EXPLORE_SYSTEM_PROMPT`] and
//!   [`DEFAULT_GENERAL_SYSTEM_PROMPT`].
//! * [`CompactionResult`], [`DEFAULT_COMPACTION_THRESHOLD`],
//!   [`COMPACTION_SYSTEM_PROMPT`], [`TODO_SECTION_HEADING`] — context
//!   compaction surface and the summary shape (`MessagePart::Compaction` in a
//!   new `Role::User` message; old rows are kept).
//! * [`DEFAULT_TITLE_TIMEOUT`], [`TITLE_MAX_CHARS`], [`TITLE_FALLBACK_CHARS`],
//!   [`UNTITLED_FALLBACK_TITLE`] — detached session titling limits.
//! * [`compute_cost_usd`], [`default_tool_output_dir`], spillover caps and
//!   small trait companions ([`NoopFileTracker`], [`NoopSnapshotManager`],
//!   [`DenyAllPermissionRequester`], [`AllowAllPermissionRequester`]).
//!
//! # Layering
//!
//! `opencode-core` cannot depend on `opencode-tools`, `opencode-providers` or
//! `opencode-storage` (they depend on core). The runner therefore talks only
//! to the frozen core traits and keeps a local implementation of the T1.B2
//! spillover contract ([`MAX_TOOL_OUTPUT_LINES`], [`MAX_TOOL_OUTPUT_BYTES`]).
//! The only storage-specific code is the `SqliteRepository` adapter in
//! `crates/storage/src/repository.rs`.
//!
//! # Key behavioral decisions
//!
//! * **Steps** — `steps` counts provider calls attempted, including a call
//!   interrupted by cancellation or a provider error. `StepFinished.step` is
//!   1-based. When the budget is exhausted the runner stops cleanly without an
//!   extra provider call and reports [`crate::TurnStopReason::MaxSteps`].
//! * **Tool results** — all results of one assistant message are grouped into
//!   a single `Role::Tool` message, one `ToolResult` part per call in call
//!   order. Every `ToolCall` receives a matching `ToolResult` in the next
//!   message, including malformed-JSON, unknown-tool, cancelled and failed
//!   calls. Malformed arguments become `Invalid arguments: <serde_error>` with
//!   `is_error: true`; unknown tools become `Unknown tool: <name>`; a tool
//!   `ToolError` becomes its `Display` string. None of these is fatal.
//! * **Tool concurrency** — read-only calls run concurrently via
//!   `futures::future::join_all`. A mutating call takes one asynchronous mutex
//!   per path from [`crate::Tool::affected_paths`] (resolved, lexically
//!   normalized, sorted and deduplicated before acquisition) or the runner-wide
//!   global mutation lock when it reports no paths. Different paths run
//!   concurrently; the same path serializes. Result order and event order stay
//!   in call order regardless of completion order.
//! * **Spillover** — before storing or emitting, every tool result (success or
//!   error) is capped at **200 lines or 32 KiB**, whichever is hit first, with
//!   head + truncation marker + tail. When output is truncated the complete
//!   original is written to `${TMPDIR}/opencode-rs/outputs/<sanitized
//!   call_id>.txt` (or the configured [`AgentRunnerConfig::tool_output_dir`])
//!   and the marker contains the absolute `/`-normalized path. Nothing is
//!   written when the output fits. `ToolResult.truncated` is `true` when the
//!   runtime truncated the output **or** the tool already flagged
//!   [`crate::ToolOutput::truncated`].
//! * **Cancellation** — the shared [`tokio_util::sync::CancellationToken`] is
//!   observed while opening the provider stream, while consuming it, and while
//!   tools run. A cancelled turn persists a coherent history (partial assistant
//!   message plus synthetic `"Cancelled by user"` tool results for unmatched
//!   tool calls), emits exactly one `TurnFinished { reason: Cancelled }` and
//!   returns `Ok(TurnOutcome)` with [`crate::TurnStopReason::Cancelled`]; a
//!   pre-cancelled token never calls the provider and persists nothing.
//!   A file transaction already sent to a blocking worker retains its path
//!   locks and settles with its real outcome, including any rollback error.
//! * **Provider errors** — emit `Error { fatal: true }`, persist any partial
//!   assistant content plus synthetic tool results for emitted tool calls, emit
//!   `TurnFinished { reason: Error }` and return [`AgentError::Provider`].
//! * **Caching** — when [`crate::ModelSpec::supports_caching`] is `true` the
//!   request carries `SystemPrompt`, the last tool index (if any) and up to the
//!   two most recent history messages with a cacheable part, each at its last
//!   cacheable part index (`Text`, `ToolCall`, `ToolResult`, `Compaction`;
//!   never `StepMeta` or `Reasoning`). When caching is `false` the breakpoint
//!   list is empty.
//! * **Temperature** — the configured value, forced to `None` when
//!   [`crate::ModelSpec::supports_thinking`] is `true`. `reasoning_effort` is
//!   forwarded only when configured.
//! * **Cost** — known direct API routes account for verified cache,
//!   service tier and long-context rates. Other routes use the configured
//!   input and output rates alone (see [`compute_cost_usd`]).
//! * **Modes** — every step snapshots the live mode and advertises only the
//!   tools that mode allows: Build advertises all registered tools, Plan only
//!   read-only tools, Explore only read-only tools and never `subagent`. A tool
//!   call withheld by the current mode is rejected with an `is_error: true`
//!   result and never executed. Plan keeps the read-only `subagent` tool
//!   advertised so Explore remains available; a `general` call from Plan is
//!   refused at execution (write-capable children need Build). `AgentRunner::set_mode`
//!   flips the mode on the next step without rebuilding the runner and persists
//!   best-effort through `MessageStore::update_session_mode`.
//! * **Compaction** — after a step whose usage report reaches
//!   `compaction_threshold` (default `0.80`) of its [working window](AgentRunner::compaction_budget), the
//!   runner summarizes the provider-visible conversation (cheap explore model
//!   when configured, otherwise the session model), persists a new `Role::User`
//!   `MessagePart::Compaction` message, keeps the old rows, emits
//!   `ContextCompacted`, appends the latest todo list as `## Current todo
//!   list`, and serves subsequent requests from the summary + post-cutoff
//!   messages. Summarizer failure is non-fatal (`Error { fatal: false }`) and
//!   not retried within the turn.
//! * **Titling** — after the first `Completed` turn of a still-untitled session
//!   (stores reporting a title through `MessageStore::session_title`), a
//!   detached `tokio::spawn` task names the session with the cheap model or
//!   the first 60 normalized characters of the first user prompt, persists it
//!   and emits `SessionUpdated`. `run_turn` never awaits it.

mod auxiliary;
mod budget;
mod call;
mod child_models;
mod cwd;
pub use child_models::{ChildModel, ChildModelResolver};
pub use cwd::{mutation_base, WorkingDirectoryResolver};
mod compaction;
mod continuation;
mod delegation;
pub use delegation::{contains_background_result, starts_with_background_result};
mod dispatch;
pub(crate) use dispatch::feedback::{permission_reply, ReadReview, TurnWait};
mod error;
mod file_commit;
mod foreground_wait;
mod goal;
mod input_limit;
mod local_context;
pub use local_context::append_local_context;
mod media;
mod mixed_cancel;
mod mixed_wait;
mod native_compaction;
mod pricing;
mod request;
pub use request::utc_timestamp;
mod runner;
mod steer;
mod store;
mod stream;
mod subagent;
mod task_list;
mod tool_documents;
pub use task_list::{latest_todo_arguments, parse_todo_list, todo_text_is_safe, TaskTextCheck};
mod threads;
pub use threads::{
    ChildRoute, ChildRouteReview, ChildThreadClaim, ChildThreadRequest, ChildThreadResolver,
    ChildThreadSummary,
};
mod support;
mod title;
pub mod truncate;
mod view;
mod worker_snapshots;
pub use file_commit::spawn_file_commit;
pub use worker_snapshots::{snapshot_worker, WorkerSnapshots};

pub use auxiliary::{AuxiliaryKind, AuxiliaryTotals, AuxiliaryUsage, Meter as AuxiliaryMeter};
pub use budget::{fit_auxiliary_text, ContextEstimate};
pub use compaction::{
    context_tokens, AutoCompaction, CompactionBudget, CompactionBuffer, CompactionOptions,
    CompactionResult, CompactionRoute, COMPACTION_SYSTEM_PROMPT, DEFAULT_COMPACTION_THRESHOLD,
    TODO_SECTION_HEADING,
};
pub use continuation::provider_interruption;
pub use error::AgentError;
pub use goal::{GoalProgress, TurnGoal, MAX_GOAL_CHECKS, MAX_GOAL_OBJECTIVE};
pub use input_limit::InputLimit;
pub use media::validate_model_attachments;
pub use native_compaction::{
    NativeBoundary, NativeCheckpoint, NativeCompactor, MAX_CHECKPOINT_BYTES,
};
pub use request::compute_cost_usd;
pub use runner::{
    AgentRunner, AgentRunnerConfig, DocumentAttachment, ImageAttachment, RecordingAttachment,
    TurnOutcome, UserAttachment, DEFAULT_MAX_STEPS_PER_TURN,
};
pub use steer::{
    SteerError, SteerMessage, SteerReceipt, MAX_PENDING_STEERS, MAX_STEER_PROMPT_LENGTH,
};
pub use store::{
    CompactionCommit, CompactionWrite, InMemoryMessageStore, MessageStore, PromptFailure,
    SessionInfo, SessionSpec,
};
pub use stream::{MAX_TOOL_CALLS_PER_STEP, MAX_TOOL_IDENTITY_BYTES, MAX_TOOL_INPUT_BYTES};
pub use subagent::{
    CustomSubagentConfig, CustomSubagentTools, SubagentConfig, DEFAULT_EXPLORE_SYSTEM_PROMPT,
    DEFAULT_GENERAL_SYSTEM_PROMPT, EXPLORE_AGENT, GENERAL_AGENT, SUBAGENT_TOOL_NAME,
};
pub use support::{
    AllowAllPermissionRequester, DenyAllPermissionRequester, NoopFileTracker, NoopSnapshotManager,
};
pub use title::{
    DEFAULT_TITLE_TIMEOUT, TITLE_FALLBACK_CHARS, TITLE_MAX_CHARS, UNTITLED_FALLBACK_TITLE,
};
pub use truncate::{default_tool_output_dir, MAX_TOOL_OUTPUT_BYTES, MAX_TOOL_OUTPUT_LINES};

/// LLM-visible output of a synthetic [`crate::MessagePart::ToolResult`] created
/// when a tool call could not complete because the turn was cancelled.
///
/// Such results always have `is_error: true` and `truncated: false`. The same
/// text is used for tool calls collected during a cancelled stream and for
/// calls that were interrupted (or never finished) while tools were executing.
pub const CANCELLED_BY_USER_OUTPUT: &str = "Cancelled by user";
