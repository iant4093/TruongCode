//! # opencode-core
//!
//! Frozen Phase 0 contracts for `opencode-rs`, a lean native Rust rewrite of
//! OpenCode. Every crate in the workspace codes against these types.
//!
//! ## Contract conventions
//!
//! * All timestamps are **Unix epoch milliseconds** stored as `i64`.
//! * IDs are hyphenated UUID strings when persisted to SQLite (`TEXT`).
//! * Paths in permission globs and tool output are normalized to `/`
//!   separators (see [`path_util::normalize_path`]).
//! * Enums serialize as `snake_case` strings unless documented otherwise.
//! * `MessagePart` is internally tagged with `"type"`; `AgentEvent` is
//!   internally tagged with `"type"`; `StreamChunk` is adjacently tagged with
//!   `"type"` + `"data"`. All three are stable JSON wire contracts used by the
//!   `run --json` NDJSON stream and SQLite `payload_json` columns.
//!
//! The contract definitions in this crate are owned by the Orchestrator. Task
//! cards may add implementation files (for example `permission/engine.rs` or
//! `agent.rs`), but must not change the shared types without the
//! Contract-Change Protocol described in `AGENTS.md`.

pub mod agent;
pub mod background_shells;
pub mod document;
pub mod event;
pub mod file_tracker;
pub mod image;
pub mod lsp;
pub mod message;
pub mod mode;
pub mod model;
pub mod path_util;
pub mod permission;
pub mod provider;
pub mod recording;
pub mod secret_redaction;
pub mod snapshot;
pub mod todo;
pub mod tool;

pub use event::{AgentEvent, EventBus, TurnStopReason};
pub use file_tracker::{FileRecord, FileTracker};
pub use image::{
    append_image_notes, decode_base64, encode_base64, image_label, sanitize_tool_result_images,
    ImageError, SanitizedToolImages,
};
pub use lsp::{DiagnosticSeverity, LspClient, LspDiagnostic};
pub use message::{Message, MessagePart, ProviderReplay, Role, TokenUsage, ToolResultImage};
pub use mode::{AgentMode, ParseAgentModeError};
pub use model::{
    EditTools, ImageInput, InputMedia, ModelCatalog, ModelSpec, PdfInput, ProviderKind,
    ProviderSpec, RecordingInput,
};
pub use path_util::{normalize_path, resolve_path};
pub use permission::{
    ParsePermissionActionError, PermissionAction, PermissionDecision, PermissionEffect,
    PermissionError, PermissionRequest, PermissionRequester, PermissionRule, PermissionScope,
};
pub use provider::{
    CompletionRequest, PromptCacheBreakpoint, Provider, ProviderError, ProviderStream,
    ReasoningEffort, ServiceTier, StreamChunk, RETRYABLE_STATUSES,
};
pub use snapshot::{SnapshotError, SnapshotManager, SnapshotRecord};
pub use todo::{TodoItem, TodoStatus};
pub use tool::{Tool, ToolContext, ToolDefinition, ToolError, ToolMediaSupport, ToolOutput};

/// Version of the frozen Phase 0 contract surface.
pub const CONTRACT_VERSION: u32 = 1;

/// Current Unix time in milliseconds. Clock-skew or pre-epoch clock errors are
/// clamped rather than panicking.
pub fn now_millis() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};

    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(duration) => i64::try_from(duration.as_millis()).unwrap_or(i64::MAX),
        Err(_) => 0,
    }
}
