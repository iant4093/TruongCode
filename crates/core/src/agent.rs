//! Agent runtime: the provider ↔ tool loop, its configuration and persistence boundary.
//!
//! This module implements T1.D1. It exposes:
//!
//! * [`AgentRunner`] — drives one user turn end to end: streams a provider
//!   completion, accumulates text / reasoning / tool-call parts, executes the
//!   requested tools (read-only calls concurrently, mutating calls under
//!   per-path locks), applies LLM-bound output spillover, persists the
//!   resulting history and publishes [`crate::AgentEvent`]s on the shared
//!   [`crate::EventBus`].
//! * [`AgentRunnerConfig`] — the shared `Arc` trait objects and per-turn
//!   settings, including the [`crate::Provider`], tool registry,
//!   [`crate::SnapshotManager`], [`crate::FileTracker`], optional
//!   [`crate::LspClient`], [`crate::PermissionRequester`], [`MessageStore`],
//!   event bus and cancellation token.
//! * [`TurnOutcome`] — what one [`AgentRunner::run_turn`] produced: session id,
//!   `steps`, stop [`crate::TurnStopReason`], final assistant message id and
//!   final assistant text.
//! * [`AgentError`] — typed failures (provider, message store, snapshot,
//!   configuration, I/O).
//! * [`MessageStore`] — the history boundary (`load_messages`, `save_message`
//!   and a default no-op `update_session_title` reserved for T1.D2 titling);
//!   the SQLite adapter is `impl MessageStore for SqliteRepository` in
//!   `opencode-storage`, and [`InMemoryMessageStore`] is a ready-made
//!   in-process implementation.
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
//! * **Cost** — see [`compute_cost_usd`]:
//!   `(input_tokens * input_cost_per_mtok + output_tokens *
//!   output_cost_per_mtok) / 1_000_000`.

mod call;
mod dispatch;
mod error;
mod request;
mod runner;
mod store;
mod stream;
mod support;
mod truncate;

pub use error::AgentError;
pub use request::compute_cost_usd;
pub use runner::{AgentRunner, AgentRunnerConfig, TurnOutcome, DEFAULT_MAX_STEPS_PER_TURN};
pub use store::{InMemoryMessageStore, MessageStore};
pub use support::{
    AllowAllPermissionRequester, DenyAllPermissionRequester, NoopFileTracker, NoopSnapshotManager,
};
pub use truncate::{default_tool_output_dir, MAX_TOOL_OUTPUT_BYTES, MAX_TOOL_OUTPUT_LINES};

/// LLM-visible output of a synthetic [`crate::MessagePart::ToolResult`] created
/// when a tool call could not complete because the turn was cancelled.
///
/// Such results always have `is_error: true` and `truncated: false`. The same
/// text is used for tool calls collected during a cancelled stream and for
/// calls that were interrupted (or never finished) while tools were executing.
pub const CANCELLED_BY_USER_OUTPUT: &str = "Cancelled by user";
