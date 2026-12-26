//! Agent event bus contract.

use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;
use uuid::Uuid;

use crate::lsp::LspDiagnostic;
use crate::message::{TokenUsage, ToolResultImage};
use crate::mode::AgentMode;
use crate::permission::{PermissionDecision, PermissionRequest};
use crate::todo::TodoItem;

/// Why a turn ended. Used by the CLI to map exit codes (`Cancelled` → 130,
/// `Error` → 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnStopReason {
    Completed,
    MaxSteps,
    Cancelled,
    Error,
}

/// Events published on the workspace-wide [`EventBus`]. JSON emitted by
/// `opencode-rs run --json` is one `AgentEvent` per line, tagged by `"type"`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentEvent {
    SessionCreated {
        session_id: Uuid,
        parent_id: Option<Uuid>,
        title: String,
        workspace_path: String,
        mode: AgentMode,
        model_id: String,
        created_at: i64,
    },
    /// A user-approved handoff to another primary chat. Unlike an ordinary
    /// creation it must never take over a blank draft. A prompt is present
    /// only after the receiving chat has stored its user message.
    SessionHandoff {
        session_id: Uuid,
        source_session_id: Uuid,
        title: String,
        workspace_path: String,
        mode: AgentMode,
        model_id: String,
        created_at: i64,
        /// The newly persisted prompt. Absent on a blank chat or older event.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message_id: Option<Uuid>,
        prompt: Option<String>,
    },
    /// A human sent a text prompt from another authenticated surface of
    /// this workspace. Emitted after the user message has been persisted
    /// and before the response streams. Does not select a different chat.
    ExternalPrompt {
        session_id: Uuid,
        message_id: Uuid,
        workspace_path: String,
        text: String,
    },
    SessionUpdated {
        session_id: Uuid,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        updated_at: i64,
    },
    TextDelta {
        session_id: Uuid,
        message_id: Uuid,
        delta: String,
    },
    ReasoningDelta {
        session_id: Uuid,
        message_id: Uuid,
        delta: String,
    },
    /// A slow response is still generating provisional tool input. This
    /// aggregate contains no argument text, tool names or provider call IDs.
    /// Zero pending calls clears this message's transient status. Never use
    /// it to infer permission, execution, success or billable token counts.
    ToolInputProgress {
        session_id: Uuid,
        message_id: Uuid,
        pending_calls: u32,
        argument_bytes: u64,
    },
    ToolCallStarted {
        session_id: Uuid,
        message_id: Uuid,
        call_id: String,
        name: String,
        arguments: serde_json::Value,
    },
    ToolCallProgress {
        session_id: Uuid,
        call_id: String,
        delta: String,
    },
    ToolCallCompleted {
        session_id: Uuid,
        message_id: Uuid,
        call_id: String,
        name: String,
        output: String,
        is_error: bool,
        /// Set only for a cancelled tool call. It remains an error for the
        /// provider protocol. Older receipts omit this flag, so never infer
        /// cancellation from a tool's (possibly untrusted) output text.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        cancelled: bool,
        /// Exit status supplied by the foreground shell tool. A nonzero exit
        /// can be a successful tool invocation. Never infer this from text,
        /// which can be produced by a command or shortened by spillover.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_code: Option<u32>,
        truncated: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        diff: Option<String>,
        /// T75: images returned by the tool (same validated payload persisted
        /// on the `tool_result` part). Additive: omitted when empty.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<ToolResultImage>,
    },
    PermissionRequested {
        request: PermissionRequest,
    },
    PermissionResolved {
        request_id: Uuid,
        decision: PermissionDecision,
    },
    DiagnosticsUpdated {
        session_id: Uuid,
        /// Normalized (`/`) path string.
        path: String,
        diagnostics: Vec<LspDiagnostic>,
    },
    ContextCompacted {
        session_id: Uuid,
        summary: String,
        compacted_up_to_message_id: Uuid,
    },
    TodoListUpdated {
        session_id: Uuid,
        todos: Vec<TodoItem>,
    },
    /// T55: a mid-turn steer was admitted at a step boundary and persisted as
    /// a normal `Role::User` message. Emitted immediately after the user
    /// message is saved and before the next provider call, so listeners can
    /// place the steer in the transcript in the exact order the model sees it.
    /// `message_id` is the id the persisted user message carries (the same id
    /// returned by `steer_prompt` / [`crate::agent::SteerReceipt`]).
    ///
    /// T81: the same event announces a synthetic `Role::User` message carrying
    /// a background shell's `<background-result …>` completion notice. The
    /// contract is unchanged: `message_id` is the id of the persisted synthetic
    /// user message and `text` is its exact content; the notice's message id is
    /// stable for the shell, so repeated delivery is impossible.
    SteerInjected {
        session_id: Uuid,
        message_id: Uuid,
        text: String,
    },
    /// An adapter is about to retry before the first generated chunk.
    /// This is transient progress and is never stored in the conversation.
    ProviderRetry {
        session_id: Uuid,
        message_id: Uuid,
        attempt: u32,
        delay_ms: u64,
        status: Option<u16>,
    },
    /// Optional input-only estimate for the matching completed step.
    /// Counts only, never persisted or used as provider usage.
    ContextEstimated {
        session_id: Uuid,
        message_id: Uuid,
        estimate: crate::agent::ContextEstimate,
    },
    StepFinished {
        session_id: Uuid,
        message_id: Uuid,
        step: u32,
        model_id: String,
        usage: TokenUsage,
        cost_usd: f64,
    },
    /// An explicitly waiting foreground run is still open. These are only
    /// opaque registry IDs and child session IDs, never commands, user
    /// labels, process IDs or job output. A wait does not end the turn.
    BackgroundWait {
        session_id: Uuid,
        shell_ids: Vec<String>,
        worker_ids: Vec<Uuid>,
    },
    TurnFinished {
        session_id: Uuid,
        steps: u32,
        reason: TurnStopReason,
    },
    Error {
        session_id: Option<Uuid>,
        message: String,
        /// `true` when the current turn has ended because of this error.
        fatal: bool,
    },
}

/// Fan-out event bus shared by the agent runtime, tools and UI.
#[derive(Debug, Clone)]
pub struct EventBus {
    sender: broadcast::Sender<AgentEvent>,
}

impl EventBus {
    /// Default broadcast ring-buffer capacity.
    pub const DEFAULT_CAPACITY: usize = 1024;

    /// Create a bus. A zero capacity is clamped to one because
    /// `tokio::sync::broadcast::channel(0)` panics.
    pub fn new(capacity: usize) -> Self {
        let (sender, _receiver) = broadcast::channel(capacity.max(1));
        Self { sender }
    }

    /// Subscribe to future events.
    pub fn subscribe(&self) -> broadcast::Receiver<AgentEvent> {
        self.sender.subscribe()
    }

    /// Cloneable raw sender for bridges that need `broadcast::Sender` directly.
    pub fn sender(&self) -> broadcast::Sender<AgentEvent> {
        self.sender.clone()
    }

    /// Publish an event. Returns the number of active receivers; a broadcast
    /// with no subscribers is not an error.
    pub fn publish(&self, event: AgentEvent) -> usize {
        self.sender.send(event).unwrap_or_default()
    }
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new(Self::DEFAULT_CAPACITY)
    }
}
