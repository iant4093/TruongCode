//! Tool contract: definitions, execution context, and errors.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::event::EventBus;
use crate::file_tracker::FileTracker;
use crate::lsp::LspClient;
use crate::message::ToolResultImage;
use crate::mode::AgentMode;
use crate::permission::{
    PermissionAction, PermissionDecision, PermissionError, PermissionRequest, PermissionRequester,
};
use crate::snapshot::SnapshotManager;

/// JSON-schema-visible description of one callable tool.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    /// JSON Schema object for the tool arguments.
    pub parameters: Value,
}

impl ToolDefinition {
    pub fn new(name: impl Into<String>, description: impl Into<String>, parameters: Value) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            parameters,
        }
    }
}

/// Result of a successful tool execution (also the source for `ToolCallCompleted`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolOutput {
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<String>,
    #[serde(default)]
    pub metadata: Value,
    #[serde(default)]
    pub truncated: bool,
    /// T75: image attachments to persist on the tool result and forward to the
    /// model. The runner re-validates and caps them
    /// ([`crate::image::sanitize_tool_result_images`]); tools never bypass it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ToolResultImage>,
    /// Optional live PDF input. The runner bounds and validates every file
    /// before the next model request. Never serialized to a tool log.
    #[serde(skip)]
    pub documents: Vec<crate::agent::DocumentAttachment>,
    /// Explicitly authorized recordings for this turn. The runner and
    /// provider both enforce the route, type and bounded transfer size.
    #[serde(skip)]
    pub recordings: Vec<crate::agent::RecordingAttachment>,
}

impl ToolOutput {
    /// Plain-text output with no diff/metadata/images.
    pub fn text(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            diff: None,
            metadata: Value::Null,
            truncated: false,
            images: Vec::new(),
            documents: Vec::new(),
            recordings: Vec::new(),
        }
    }

    /// Attach image payloads to this output (builder style).
    pub fn with_images(mut self, images: Vec<ToolResultImage>) -> Self {
        self.images = images;
        self
    }

    /// Attach one image payload to this output (builder style).
    pub fn with_image(mut self, image: ToolResultImage) -> Self {
        self.images.push(image);
        self
    }
}

/// Typed tool failures. `ToolError::to_string()` is what the agent loop turns
/// into an `is_error: true` [`crate::MessagePart::ToolResult`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ToolError {
    /// Must format exactly as `Invalid arguments: <serde_error>`.
    #[error("Invalid arguments: {0}")]
    InvalidArguments(String),
    #[error("invalid input: {0}")]
    InvalidInput(String),
    #[error("permission denied for {action} on {target}")]
    PermissionDenied {
        action: PermissionAction,
        target: String,
    },
    #[error("the file must be read before it can be edited: {0}")]
    ReadRequired(String),
    #[error("the file changed since it was last read: {0}")]
    StaleFile(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("i/o error: {0}")]
    Io(String),
    #[error("cancelled")]
    Cancelled,
    #[error("timed out: {0}")]
    Timeout(String),
    #[error("snapshot failed: {0}")]
    Snapshot(String),
    #[error("unsupported: {0}")]
    Unsupported(String),
    #[error("{0}")]
    Other(String),
}

impl From<std::io::Error> for ToolError {
    fn from(error: std::io::Error) -> Self {
        ToolError::Io(error.to_string())
    }
}

/// Everything a built-in tool may need while executing one tool call.
///
/// The kickoff playbook fixes the fields `session_id`, `workspace_root`,
/// `working_dir`, `agent_mode`, `cancel`, `file_tracker`, `snapshots`,
/// `lsp_client`, and `permission_requester`. Phase 0 adds three wiring fields
/// required to make the event and snapshot contracts usable:
/// `message_id` (assistant message that owns this tool call), `call_id`, and
/// `events` (so tools can publish `TodoListUpdated` / `ToolCallProgress` /
/// `DiagnosticsUpdated`).
#[derive(Clone)]
pub struct ToolContext {
    pub session_id: Uuid,
    pub message_id: Uuid,
    pub call_id: String,
    pub workspace_root: PathBuf,
    pub working_dir: PathBuf,
    pub agent_mode: AgentMode,
    pub cancel: CancellationToken,
    pub file_tracker: Arc<dyn FileTracker>,
    pub snapshots: Arc<dyn SnapshotManager>,
    pub lsp_client: Option<Arc<dyn LspClient>>,
    pub permission_requester: Arc<dyn PermissionRequester>,
    pub events: EventBus,
}

impl fmt::Debug for ToolContext {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ToolContext")
            .field("session_id", &self.session_id)
            .field("message_id", &self.message_id)
            .field("call_id", &self.call_id)
            .field("workspace_root", &self.workspace_root)
            .field("working_dir", &self.working_dir)
            .field("agent_mode", &self.agent_mode)
            .field("cancelled", &self.cancel.is_cancelled())
            .field("lsp_enabled", &self.lsp_client.is_some())
            .finish_non_exhaustive()
    }
}

impl ToolContext {
    /// Resolve a tool-supplied path against `working_dir` and lexically
    /// normalize it. Symlinks are not resolved.
    pub fn resolve_path(&self, path: impl AsRef<Path>) -> PathBuf {
        crate::path_util::resolve_path(&self.working_dir, path.as_ref())
    }

    /// Guard for mutating tools: `Plan` and `Explore` are read-only and must
    /// reject mutations even if a caller bypasses tool-list filtering.
    pub fn ensure_writable(&self) -> Result<(), ToolError> {
        if self.agent_mode.is_read_only() {
            Err(ToolError::Unsupported(format!(
                "{} mode is read-only",
                self.agent_mode
            )))
        } else {
            Ok(())
        }
    }

    /// Ask the configured [`PermissionRequester`] whether `action` may target
    /// `target`. Tools MUST call this before any side effect.
    ///
    /// `Allow` and `AllowAlways` proceed; `Deny` / `Unavailable` become
    /// [`ToolError::PermissionDenied`]; cancellation becomes
    /// [`ToolError::Cancelled`].
    pub async fn check_permission(
        &self,
        action: PermissionAction,
        target: impl Into<String>,
    ) -> Result<(), ToolError> {
        self.check_permission_with_description(action, target, None)
            .await
    }

    /// Check a permission with a human-readable preview. The description is
    /// never part of a rule, persisted grant or permission-denied error.
    pub async fn check_permission_with_description(
        &self,
        action: PermissionAction,
        target: impl Into<String>,
        description: Option<String>,
    ) -> Result<(), ToolError> {
        let target = target.into();
        let request = PermissionRequest {
            id: Uuid::new_v4(),
            session_id: self.session_id,
            action,
            target: target.clone(),
            description,
        };
        match crate::agent::permission_reply(self, request).await {
            Ok(PermissionDecision::Allow | PermissionDecision::AllowAlways) => Ok(()),
            Ok(PermissionDecision::Deny) => Err(ToolError::PermissionDenied { action, target }),
            Err(PermissionError::Cancelled) => Err(ToolError::Cancelled),
            Err(PermissionError::Unavailable) => {
                Err(ToolError::PermissionDenied { action, target })
            }
            Err(error) => Err(ToolError::Other(format!(
                "permission request failed: {error}"
            ))),
        }
    }
}

/// Effective, per-call support for native files in a tool result.
/// This is supplied by the runner and cannot be set in model arguments.
/// Approval, byte validation and ownership checks still apply.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ToolMediaSupport {
    pub documents: bool,
    pub recordings: Option<crate::RecordingInput>,
}

/// One built-in tool.
///
/// `definition().name` must equal [`Tool::name`]. Tools are responsible for
/// calling [`ToolContext::check_permission`] before touching the workspace
/// (except internal tools such as `todowrite`, whose `permission_action`
/// returns `None` and which are always allowed).
#[async_trait]
pub trait Tool: Send + Sync {
    /// Stable tool name used in tool-call JSON and permission configuration.
    fn name(&self) -> &str;

    /// Full JSON-schema definition sent to providers.
    fn definition(&self) -> ToolDefinition;

    /// Permission action this tool requests, or `None` for internal-only tools.
    fn permission_action(&self) -> Option<PermissionAction>;

    /// Whether the call may run concurrently with other tool calls. Mutating
    /// tools return `false`.
    fn is_read_only(&self) -> bool {
        false
    }

    /// Workspace paths a mutating call will touch, used by the agent loop to
    /// serialize edits per path. Defaults to none (global mutation lock).
    fn affected_paths(&self, _args: &Value) -> Vec<PathBuf> {
        Vec::new()
    }

    /// Validate `args`, execute, and return the output. Invalid JSON argument
    /// shapes must return [`ToolError::InvalidArguments`].
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError>;

    /// Execute a call whose effective provider accepts live tool PDFs. The
    /// runner, never a JSON argument, selects this path. This is a capability
    /// hint only. Tools must still authorize the call and any embedded files.
    /// Wrappers should forward the hint with their usual checks and redaction.
    async fn execute_with_native_documents(
        &self,
        args: Value,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        self.execute(args, ctx).await
    }

    /// Allow a tool to review live recordings when the model can accept
    /// them. Tools with only document support retain their existing path.
    async fn execute_with_native_media(
        &self,
        args: Value,
        ctx: &ToolContext,
        support: ToolMediaSupport,
    ) -> Result<ToolOutput, ToolError> {
        if support.documents {
            self.execute_with_native_documents(args, ctx).await
        } else {
            self.execute(args, ctx).await
        }
    }
}
