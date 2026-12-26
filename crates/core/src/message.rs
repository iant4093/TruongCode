//! Canonical message and message-part model.

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

/// Author of a conversation message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

impl Role {
    /// Canonical lowercase key stored in SQLite.
    pub const fn as_str(self) -> &'static str {
        match self {
            Role::System => "system",
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::Tool => "tool",
        }
    }
}

impl fmt::Display for Role {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Token accounting shared by providers and events.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenUsage {
    #[serde(default)]
    pub input_tokens: u32,
    #[serde(default)]
    pub output_tokens: u32,
    #[serde(default)]
    pub cache_read_tokens: u32,
    #[serde(default)]
    pub cache_write_tokens: u32,
}

/// One image attached to a tool result (T75).
///
/// `media_type` is an allowed image MIME type (`image/png`, `image/jpeg`,
/// `image/webp`, `image/gif`), `data` is raw standard base64 (no `data:` URL
/// prefix) and `name` is a display filename hint only, never a path. Tools are
/// not trusted: the runner re-validates every image with
/// [`crate::image::sanitize_tool_result_images`] before it is persisted,
/// emitted or sent to a provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolResultImage {
    pub media_type: String,
    pub data: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl ToolResultImage {
    pub fn new(
        media_type: impl Into<String>,
        data: impl Into<String>,
        name: Option<String>,
    ) -> Self {
        Self {
            media_type: media_type.into(),
            data: data.into(),
            name,
        }
    }
}

/// Provider-private state for continuing a response across tool steps.
/// This is stored locally with its assistant message. It is never a prompt,
/// transcript, export, or event payload. The originating adapter must validate
/// the data and its binding to the active provider before replaying it.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderReplay {
    pub provider: String,
    pub data: Value,
}

impl fmt::Debug for ProviderReplay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProviderReplay").finish_non_exhaustive()
    }
}

/// A typed piece of a [`Message`].
///
/// Serialized JSON is internally tagged with `"type"`:
/// `{"type":"text","text":"hello"}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MessagePart {
    Text {
        text: String,
    },
    /// Extended thinking / reasoning text. `signature` MUST be preserved
    /// verbatim by providers that issue one (Anthropic replay requires it).
    Reasoning {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signature: Option<String>,
    },
    /// Opaque continuity data, excluded from user-facing message views.
    ProviderReplay(ProviderReplay),
    ToolCall {
        call_id: String,
        name: String,
        arguments: Value,
    },
    ToolResult {
        call_id: String,
        name: String,
        output: String,
        #[serde(default)]
        is_error: bool,
        /// A native cancellation is also an error for the provider protocol.
        /// Absent on legacy receipts. Tool text is never a status signal.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        cancelled: bool,
        /// Child process status for a completed native bash invocation.
        /// The tool itself can succeed even when the process exits nonzero.
        /// Legacy, cancelled and background launch receipts have no code.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_code: Option<u32>,
        #[serde(default)]
        truncated: bool,
        /// T75: image attachments returned by the tool. Additive and
        /// backward compatible: payloads without `images` deserialize to an
        /// empty list and empty lists are omitted from JSON, so text-only tool
        /// results keep their exact previous wire shape.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<ToolResultImage>,
        /// Only the live model request may carry an authorized tool PDF.
        /// Old history and session imports cannot create or revive one.
        #[serde(skip)]
        documents: Vec<crate::agent::DocumentAttachment>,
        /// Authorized recordings on this turn only. History, import,
        /// tool events and IPC never contain these bytes.
        #[serde(skip)]
        recordings: Vec<crate::agent::RecordingAttachment>,
    },
    /// User-supplied image attachment (base64-encoded bytes + MIME type).
    /// Only valid on user messages; adapters map it to their native image
    /// content block. `name` is a display filename hint, never a path.
    Image {
        media_type: String,
        data: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// T115: user-supplied PDF document attachment (base64-encoded bytes +
    /// MIME type). Only valid on user messages; `media_type` is always
    /// `application/pdf`, `data` is raw standard padded base64 (no `data:`
    /// URL prefix) and `name` is a display filename hint, never a path.
    /// Additive and backward compatible: older payloads never contain this
    /// tag and are unaffected, and no SQLite migration is needed because
    /// parts are stored as JSON.
    Document {
        media_type: String,
        data: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// User-selected audio or video, ordered alongside text and other files.
    /// Only canonical MIME types and standard padded base64 from the recording
    /// validator are accepted. The optional name is a local display hint.
    Recording {
        media_type: String,
        data: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// Summary replacing everything up to `compacted_up_to_message_id`.
    Compaction {
        summary: String,
        compacted_up_to_message_id: Uuid,
    },
    /// Per-step provider telemetry persisted alongside a turn.
    StepMeta {
        model_id: String,
        #[serde(default)]
        input_tokens: u32,
        #[serde(default)]
        output_tokens: u32,
        #[serde(default)]
        cache_read_tokens: u32,
        #[serde(default)]
        cache_write_tokens: u32,
        #[serde(default)]
        cost_usd: f64,
    },
}

impl MessagePart {
    /// Low-cardinality discriminator matching SQLite `message_parts.kind` and
    /// the `"type"` JSON tag.
    pub const fn kind(&self) -> &'static str {
        match self {
            MessagePart::Text { .. } => "text",
            MessagePart::Reasoning { .. } => "reasoning",
            MessagePart::ProviderReplay(_) => "provider_replay",
            MessagePart::ToolCall { .. } => "tool_call",
            MessagePart::ToolResult { .. } => "tool_result",
            MessagePart::Image { .. } => "image",
            MessagePart::Document { .. } => "document",
            MessagePart::Recording { .. } => "recording",
            MessagePart::Compaction { .. } => "compaction",
            MessagePart::StepMeta { .. } => "step_meta",
        }
    }

    pub fn text(text: impl Into<String>) -> Self {
        MessagePart::Text { text: text.into() }
    }

    pub fn reasoning(text: impl Into<String>, signature: Option<String>) -> Self {
        MessagePart::Reasoning {
            text: text.into(),
            signature,
        }
    }

    pub fn tool_call(
        call_id: impl Into<String>,
        name: impl Into<String>,
        arguments: Value,
    ) -> Self {
        MessagePart::ToolCall {
            call_id: call_id.into(),
            name: name.into(),
            arguments,
        }
    }

    pub fn tool_result(
        call_id: impl Into<String>,
        name: impl Into<String>,
        output: impl Into<String>,
        is_error: bool,
        truncated: bool,
    ) -> Self {
        MessagePart::ToolResult {
            call_id: call_id.into(),
            name: name.into(),
            output: output.into(),
            is_error,
            cancelled: false,
            exit_code: None,
            truncated,
            images: Vec::new(),
            documents: Vec::new(),
            recordings: Vec::new(),
        }
    }

    /// A call interrupted before it could return an ordinary result.
    pub fn cancelled_tool_result(
        call_id: impl Into<String>,
        name: impl Into<String>,
        output: impl Into<String>,
    ) -> Self {
        MessagePart::ToolResult {
            call_id: call_id.into(),
            name: name.into(),
            output: output.into(),
            is_error: true,
            cancelled: true,
            exit_code: None,
            truncated: false,
            images: Vec::new(),
            documents: Vec::new(),
            recordings: Vec::new(),
        }
    }

    /// Build a tool result that may also carry validated image attachments.
    pub fn tool_result_with_images(
        call_id: impl Into<String>,
        name: impl Into<String>,
        output: impl Into<String>,
        is_error: bool,
        truncated: bool,
        images: Vec<ToolResultImage>,
    ) -> Self {
        MessagePart::ToolResult {
            call_id: call_id.into(),
            name: name.into(),
            output: output.into(),
            is_error,
            cancelled: false,
            exit_code: None,
            truncated,
            images,
            documents: Vec::new(),
            recordings: Vec::new(),
        }
    }

    pub fn image(
        media_type: impl Into<String>,
        data: impl Into<String>,
        name: Option<String>,
    ) -> Self {
        MessagePart::Image {
            media_type: media_type.into(),
            data: data.into(),
            name,
        }
    }

    /// T115: build a PDF document attachment part.
    pub fn document(
        media_type: impl Into<String>,
        data: impl Into<String>,
        name: Option<String>,
    ) -> Self {
        MessagePart::Document {
            media_type: media_type.into(),
            data: data.into(),
            name,
        }
    }

    /// Build a previously validated user audio or video part.
    pub fn recording(
        media_type: impl Into<String>,
        data: impl Into<String>,
        name: Option<String>,
    ) -> Self {
        MessagePart::Recording {
            media_type: media_type.into(),
            data: data.into(),
            name,
        }
    }

    pub fn compaction(summary: impl Into<String>, compacted_up_to_message_id: Uuid) -> Self {
        MessagePart::Compaction {
            summary: summary.into(),
            compacted_up_to_message_id,
        }
    }

    pub fn step_meta(
        model_id: impl Into<String>,
        input_tokens: u32,
        output_tokens: u32,
        cache_read_tokens: u32,
        cache_write_tokens: u32,
        cost_usd: f64,
    ) -> Self {
        MessagePart::StepMeta {
            model_id: model_id.into(),
            input_tokens,
            output_tokens,
            cache_read_tokens,
            cache_write_tokens,
            cost_usd,
        }
    }
}

/// One ordered conversation message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub id: Uuid,
    pub session_id: Uuid,
    pub role: Role,
    pub parts: Vec<MessagePart>,
    /// Unix epoch milliseconds.
    pub created_at: i64,
}

impl Message {
    /// Parts safe to include in the regular transcript and portable history.
    /// Sanitized exports still need their existing stricter content filters.
    pub fn public_parts(&self) -> impl Iterator<Item = &MessagePart> {
        self.parts
            .iter()
            .filter(|part| !matches!(part, MessagePart::ProviderReplay(_)))
    }

    /// Create a message with a freshly generated UUID.
    pub fn new(session_id: Uuid, role: Role, parts: Vec<MessagePart>, created_at: i64) -> Self {
        Self {
            id: Uuid::new_v4(),
            session_id,
            role,
            parts,
            created_at,
        }
    }

    /// Convenience constructor for a single-text-part message.
    pub fn text(session_id: Uuid, role: Role, text: impl Into<String>, created_at: i64) -> Self {
        Self::new(session_id, role, vec![MessagePart::text(text)], created_at)
    }
}
