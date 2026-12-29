//! Typed failures for the agent runtime.

use crate::provider::ProviderError;
use crate::snapshot::SnapshotError;

/// Failure returned by the agent runtime.
///
/// Cancellation is **not** an error: [`super::AgentRunner::run_turn`] reports a
/// cancelled turn as `Ok(TurnOutcome { reason: TurnStopReason::Cancelled, .. })`
/// so callers (for example the CLI, which maps it to exit code `130`) can
/// inspect the `steps` that already ran.
///
/// Every fallible path in the runner propagates one of these variants instead
/// of panicking. Tool failures and malformed tool arguments are *not* agent
/// errors: they are turned into `is_error: true` tool results so the model can
/// self-heal on the next step.
#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    /// The foreground wait budget or a worker shell's cleanup deadline expired.
    #[error("Timed out waiting for this run's background jobs.")]
    JobWaitTimeout,

    /// The provider rejected the completion request or failed while streaming.
    #[error("provider error: {0}")]
    Provider(#[from] ProviderError),

    /// The [`super::MessageStore`] failed to load or save a message.
    ///
    /// The SQLite adapter maps `opencode_storage::repository::StorageError`
    /// into this variant; the original diagnostic is preserved in the message.
    #[error("message store error: {0}")]
    Storage(String),

    /// A snapshot operation failed.
    ///
    /// The runner itself never snapshots — tools do, through their
    /// [`crate::ToolContext`] — but `SnapshotError` converts into this variant
    /// so callers and future runtime extensions can propagate it uniformly.
    #[error("snapshot error: {0}")]
    Snapshot(#[from] SnapshotError),

    /// The runner was configured with an invalid tool registry.
    ///
    /// Raised by [`super::AgentRunner::run_turn`] before any provider call when
    /// two tools share a name or a tool's `definition().name` differs from its
    /// `name()`.
    #[error("invalid agent configuration: {0}")]
    Config(String),

    /// An optional runtime capability is not supported by the configured
    /// collaborators.
    ///
    /// Raised for example by the default [`super::MessageStore::create_session`]
    /// implementation (a message-only store cannot persist a `subagent` child
    /// session).
    #[error("unsupported agent operation: {0}")]
    Unsupported(String),

    /// The context compaction summarizer failed.
    ///
    /// Only returned by the explicit [`super::AgentRunner::compact_now`] path;
    /// automatic compaction reports the same failure as a non-fatal
    /// [`crate::AgentEvent::Error`] and continues the turn with the uncompacted
    /// context.
    #[error("context compaction failed: {0}")]
    Compaction(String),

    /// A filesystem operation performed by the runtime (spillover bookkeeping)
    /// failed.
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
}
