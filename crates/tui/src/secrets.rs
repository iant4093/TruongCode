//! T111 — the interactive-TUI `request_secret` tool and its masked prompt broker.
//!
//! This is the TUI-local counterpart of the desktop `request_secret` tool
//! (`apps/desktop/src-tauri/src/{secret_requests,secret_tools}.rs`): the same
//! `{name, reason?, scope?}` input, the same validation bounds and messages,
//! the same clean `already_set` / `set` / declined / cancelled semantics, and
//! the same T107 write-only store. The protocol types are copied here (not
//! shared with the Tauri binary crate) so the TUI stays a self-contained
//! workspace member, exactly like the T101 `question` copies.
//!
//! The model calls `request_secret`; the tool validates its arguments, checks
//! whether the secret is already available to the workspace (project shadows
//! global -> `{status:"already_set", name, scope}` without prompting), and
//! otherwise registers a pending request on the [`SecretRequestBroker`] and
//! **waits** for the user to type a value into the Copper Tide masked overlay.
//!
//! The value never passes through the tool: when the user presses Enter, the
//! TUI host's `Effect::AnswerSecretRequest` handler calls
//! [`SecretRequestResponder::answer`], which validates and writes the value
//! straight into T107's `0600` `EnvSecretStore` (for the workspace captured by
//! the tool call) and then wakes the waiting tool with the saved scope. The
//! tool returns only `{status:"set", name, scope}`. No value — and no
//! length/hash of it — is ever part of a pending request, a broker event, a
//! tool result, the transcript or a log line.
//!
//! Registration is **interactive-TUI only**: [`crate::runtime::Runtime::build`]
//! never registers this tool, so the headless `opencode-rs run` command (and
//! direct `Runtime` tests without a UI) keeps the pre-T111 tool set. The TUI
//! host attaches [`RequestSecretTool`] with
//! [`crate::runtime::Runtime::attach_request_secret_tool`] and pumps
//! [`SecretRequestEvent`]s from the broker channel in its event loop.
//!
//! Permissions: there is no frozen contract action for asking the user; the
//! masked prompt *is* the user interaction. `permission_action()` is `None`
//! and the tool is read-only, so it is offered in Build, Plan and Explore
//! (including read-only agents and Explore children) and never takes a
//! mutation lock while it waits. A custom agent's `tools` policy can still
//! remove it for its turns.

use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use opencode_core::{now_millis, Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};
use opencode_integrations::env_secrets::{
    validate_env_secret_name, EnvSecretScope, EnvSecretStore, MAX_ENV_SECRET_NAME_LEN,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

/// Tauri-equivalent TUI event name constant — kept for parity with the desktop
/// `secret-requested` event (the TUI transports the same payload over its
/// broker channel; there is no Tauri event bus here).
pub const SECRET_REQUESTED_EVENT: &str = "secret-requested";
/// Parity constant for the desktop `secret-resolved` event.
pub const SECRET_RESOLVED_EVENT: &str = "secret-resolved";

/// Maximum simultaneously pending secret requests (the TUI overlay shows one
/// at a time, oldest first; several read-only calls may wait in one batch).
pub const MAX_PENDING_SECRET_REQUESTS: usize = 8;

/// Maximum characters (Unicode scalar values) of the optional one-line reason.
pub const MAX_SECRET_REASON_CHARS: usize = 240;

/// Validated, normalized `request_secret` arguments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidatedSecretRequest {
    /// Uppercase POSIX identifier (`[A-Z][A-Z0-9_]{0,63}`, not reserved).
    pub name: String,
    /// Optional trimmed one-line reason shown to the user (≤ 240 chars).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Scope the model requested (the user may still change it in the overlay).
    pub scope: EnvSecretScope,
}

/// Validate and normalize `request_secret` arguments. Identical rules and
/// messages to the desktop `validate_secret_request`.
///
/// * `name` is trimmed and validated with T107's [`validate_env_secret_name`]
///   (uppercase POSIX identifier, reserved/dangerous names refused).
/// * `reason` is trimmed; blank becomes `None`; control characters (including
///   newlines — the reason is one line) are rejected; at most
///   [`MAX_SECRET_REASON_CHARS`] characters.
/// * `scope` defaults to `project`; only `project` and `global` are accepted.
pub fn validate_secret_request(
    name: &str,
    reason: Option<&str>,
    scope: Option<&str>,
) -> Result<ValidatedSecretRequest, String> {
    let name = name.trim();
    validate_env_secret_name(name).map_err(|error| error.to_string())?;
    let reason = match reason {
        None => None,
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                None
            } else {
                if trimmed.chars().any(char::is_control) {
                    return Err("reason must not contain control characters".to_owned());
                }
                let chars = trimmed.chars().count();
                if chars > MAX_SECRET_REASON_CHARS {
                    return Err(format!(
                        "reason must be at most {MAX_SECRET_REASON_CHARS} characters (got {chars})"
                    ));
                }
                Some(trimmed.to_owned())
            }
        }
    };
    let scope = match scope.map(str::trim).filter(|raw| !raw.is_empty()) {
        None => EnvSecretScope::Project,
        Some(raw) => match raw.to_ascii_lowercase().as_str() {
            "project" => EnvSecretScope::Project,
            "global" => EnvSecretScope::Global,
            _ => {
                return Err(format!(
                    "scope must be \"project\" or \"global\" (got `{raw}`)"
                ))
            }
        },
    };
    Ok(ValidatedSecretRequest {
        name: name.to_owned(),
        reason,
        scope,
    })
}

/// A pending secret request as announced to the TUI host and stored on the
/// broker. Deliberately carries **no value field**.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingSecretRequest {
    /// Broker-generated request id (the answer/skip key).
    pub id: Uuid,
    /// Session that asked (for a subagent this is the child session).
    pub session_id: Uuid,
    /// Tool call id that is waiting for the value.
    pub call_id: String,
    /// Uppercase environment variable name the model asked for.
    pub name: String,
    /// Optional one-line reason shown in the overlay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Scope the model requested (`project` default or `global`); the user can
    /// switch it to the other scope before saving.
    pub scope: EnvSecretScope,
    /// Unix epoch milliseconds (`opencode_core::now_millis`).
    pub created_at: i64,
}

/// Why a pending secret request was cleared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecretRequestResolution {
    /// The user saved a value; the waiting tool resumes with `status: "set"`.
    Set,
    /// The user chose Skip / pressed Esc; the tool resumes with a normal
    /// "User declined to provide the secret." result and the turn continues.
    Skipped,
    /// The turn was cancelled, the TUI quit or the tool future dropped.
    Cancelled,
}

/// Payload of the resolved lifecycle event. Metadata only — never a value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretRequestResolved {
    /// Pending request id that was resolved.
    pub id: Uuid,
    /// How it was resolved.
    pub status: SecretRequestResolution,
    /// Requested secret name (metadata, not a value).
    pub name: String,
    /// Saved scope for `set`; the requested scope for `skipped`/`cancelled`.
    pub scope: EnvSecretScope,
}

/// Typed secret-request errors; every variant renders as a clean string through
/// `Display`. Messages never include a secret value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecretRequestError {
    /// A pending-request id could not be parsed.
    InvalidId(String, String),
    /// The id is unknown or was already answered / skipped / cancelled.
    NotPending(Uuid),
    /// The scope argument was not `project` or `global`.
    InvalidScope(String),
    /// More than [`MAX_PENDING_SECRET_REQUESTS`] requests are waiting at once.
    TooManyPending(usize),
    /// The T107 store rejected the write (invalid value, corrupt store, I/O);
    /// the pending request stays open for an inline retry. Never contains the
    /// value.
    Store(String),
}

impl fmt::Display for SecretRequestError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SecretRequestError::InvalidId(raw, reason) => {
                write!(formatter, "invalid secret request id `{raw}`: {reason}")
            }
            SecretRequestError::NotPending(id) => write!(
                formatter,
                "secret request `{id}` is no longer pending (it may have been answered, skipped, or cancelled)"
            ),
            SecretRequestError::InvalidScope(raw) => write!(
                formatter,
                "invalid secret scope `{raw}`: expected `project` or `global`"
            ),
            SecretRequestError::TooManyPending(max) => {
                write!(
                    formatter,
                    "too many pending secret requests (at most {max} at once)"
                )
            }
            SecretRequestError::Store(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for SecretRequestError {}

/// Parse a secret-request id argument or return a clean user-facing error.
pub fn parse_secret_request_id(raw: &str) -> Result<Uuid, SecretRequestError> {
    let trimmed = raw.trim();
    Uuid::parse_str(trimmed)
        .map_err(|error| SecretRequestError::InvalidId(raw.to_owned(), error.to_string()))
}

/// Map a wire scope string (`project` / `global`, trimmed, case-insensitive).
pub fn parse_secret_scope(raw: &str) -> Result<EnvSecretScope, SecretRequestError> {
    let trimmed = raw.trim();
    match trimmed.to_ascii_lowercase().as_str() {
        "project" => Ok(EnvSecretScope::Project),
        "global" => Ok(EnvSecretScope::Global),
        _ => Err(SecretRequestError::InvalidScope(raw.to_owned())),
    }
}

/// The outcome delivered to the waiting `request_secret` tool through its
/// oneshot. Carries only status + scope — never a secret value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretRequestOutcome {
    /// The user saved the secret (into the store, outside the tool) in `scope`.
    Set {
        /// Scope the user actually saved to.
        scope: EnvSecretScope,
    },
    /// The user skipped the prompt; the tool returns a model-facing decline.
    Skipped,
    /// The turn was cancelled / the TUI quit.
    Cancelled,
}

/// Lifecycle notification forwarded from the broker to the TUI host's event
/// loop (the TUI-local counterpart of the desktop `secret-requested` /
/// `secret-resolved` Tauri events).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecretRequestEvent {
    /// A validated request is waiting for the user to type a value.
    Requested(PendingSecretRequest),
    /// A pending request was saved, skipped or cancelled.
    Resolved(SecretRequestResolved),
}

/// Destination for secret-request lifecycle events.
pub trait SecretRequestEventSink: Send + Sync {
    /// Called once when a request becomes pending.
    fn requested(&self, pending: &PendingSecretRequest);
    /// Called once when a pending request clears.
    fn resolved(&self, resolved: &SecretRequestResolved);
}

/// Sink that forwards secret-request events to the TUI host over an unbounded
/// channel. The host selects on the receiving end in its event loop.
pub struct ChannelSecretRequestSink {
    sender: mpsc::UnboundedSender<SecretRequestEvent>,
}

impl ChannelSecretRequestSink {
    /// Create a sink that forwards into `sender`.
    pub fn new(sender: mpsc::UnboundedSender<SecretRequestEvent>) -> Self {
        Self { sender }
    }
}

impl SecretRequestEventSink for ChannelSecretRequestSink {
    fn requested(&self, pending: &PendingSecretRequest) {
        if self
            .sender
            .send(SecretRequestEvent::Requested(pending.clone()))
            .is_err()
        {
            tracing::debug!(
                request = %pending.id,
                "secret requested after the TUI host closed its event channel"
            );
        }
    }

    fn resolved(&self, resolved: &SecretRequestResolved) {
        if self
            .sender
            .send(SecretRequestEvent::Resolved(resolved.clone()))
            .is_err()
        {
            tracing::debug!(
                request = %resolved.id,
                "secret request resolved after the TUI host closed its event channel"
            );
        }
    }
}

struct PendingEntry {
    pending: PendingSecretRequest,
    workspace_root: PathBuf,
    responder: Option<oneshot::Sender<SecretRequestOutcome>>,
}

#[derive(Default)]
struct BrokerInner {
    pending: Vec<PendingEntry>,
}

/// Shared pending-secret-request queue and answer router for one interactive
/// TUI host. The lock is a `std::sync::Mutex` held only for short bookkeeping;
/// event emission and oneshot delivery happen after it is released.
pub struct SecretRequestBroker {
    sink: Arc<dyn SecretRequestEventSink>,
    inner: Mutex<BrokerInner>,
}

impl fmt::Debug for SecretRequestBroker {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SecretRequestBroker")
            .field("pending", &self.pending().len())
            .finish()
    }
}

/// One pending secret request that has been announced.
#[derive(Debug)]
pub struct SecretRequestWait {
    id: Uuid,
    receiver: oneshot::Receiver<SecretRequestOutcome>,
}

impl SecretRequestWait {
    /// The pending request id (also carried in [`SecretRequestEvent::Requested`]).
    pub fn id(&self) -> Uuid {
        self.id
    }

    /// Split into the id and the oneshot receiver that resolves with the
    /// user's outcome. Pair it with [`SecretRequestBroker::guard`].
    pub fn into_receiver(self) -> (Uuid, oneshot::Receiver<SecretRequestOutcome>) {
        (self.id, self.receiver)
    }
}

/// Drop guard: removes the pending request if it is still there and emits a
/// `cancelled` resolution. This is what makes runner cancellation / future
/// drops clean even when no explicit cleanup code runs.
pub struct SecretRequestPendingGuard {
    broker: Arc<SecretRequestBroker>,
    id: Uuid,
}

impl Drop for SecretRequestPendingGuard {
    fn drop(&mut self) {
        self.broker.abandon(self.id);
    }
}

/// Where the waiting request's project secret must be written: the pending
/// request (metadata only) plus the workspace root captured from the calling
/// tool's [`ToolContext`] (never from any UI input).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretRequestTarget {
    /// Pending request metadata.
    pub pending: PendingSecretRequest,
    /// Workspace root the requesting turn belongs to (for project scope).
    pub workspace_root: PathBuf,
}

impl SecretRequestBroker {
    /// Create a broker that emits its lifecycle events through `sink`.
    pub fn new(sink: Arc<dyn SecretRequestEventSink>) -> Self {
        Self {
            sink,
            inner: Mutex::new(BrokerInner::default()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, BrokerInner> {
        match self.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// Drop guard for one pending request: when dropped, removes the entry if
    /// it is still pending and emits `Resolved(Cancelled)`.
    pub fn guard(self: &Arc<Self>, id: Uuid) -> SecretRequestPendingGuard {
        SecretRequestPendingGuard {
            broker: Arc::clone(self),
            id,
        }
    }

    /// Every pending secret request, oldest first.
    pub fn pending(&self) -> Vec<PendingSecretRequest> {
        self.lock()
            .pending
            .iter()
            .map(|entry| entry.pending.clone())
            .collect()
    }

    /// Announce one validated request and return its awaitable handle.
    /// `SecretRequestEvent::Requested` is emitted before returning.
    pub fn ask(
        &self,
        session_id: Uuid,
        call_id: String,
        workspace_root: PathBuf,
        request: ValidatedSecretRequest,
    ) -> Result<SecretRequestWait, SecretRequestError> {
        let mut inner = self.lock();
        if inner.pending.len() >= MAX_PENDING_SECRET_REQUESTS {
            return Err(SecretRequestError::TooManyPending(
                MAX_PENDING_SECRET_REQUESTS,
            ));
        }
        let id = Uuid::new_v4();
        let pending = PendingSecretRequest {
            id,
            session_id,
            call_id,
            name: request.name,
            reason: request.reason,
            scope: request.scope,
            created_at: now_millis(),
        };
        let (sender, receiver) = oneshot::channel();
        inner.pending.push(PendingEntry {
            pending: pending.clone(),
            workspace_root,
            responder: Some(sender),
        });
        drop(inner);
        self.sink.requested(&pending);
        Ok(SecretRequestWait { id, receiver })
    }

    /// Metadata + captured workspace for a pending request, or `NotPending`.
    pub fn target(&self, id: Uuid) -> Result<SecretRequestTarget, SecretRequestError> {
        let inner = self.lock();
        let Some(entry) = inner.pending.iter().find(|entry| entry.pending.id == id) else {
            return Err(SecretRequestError::NotPending(id));
        };
        Ok(SecretRequestTarget {
            pending: entry.pending.clone(),
            workspace_root: entry.workspace_root.clone(),
        })
    }

    /// Deliver a successful save (performed by the host straight into the
    /// store) to the waiting tool, remove the pending entry and emit
    /// `Resolved(Set)`.
    pub fn complete_set(
        &self,
        id: Uuid,
        scope: EnvSecretScope,
    ) -> Result<SecretRequestResolved, SecretRequestError> {
        let entry = {
            let mut inner = self.lock();
            let Some(index) = inner
                .pending
                .iter()
                .position(|entry| entry.pending.id == id)
            else {
                return Err(SecretRequestError::NotPending(id));
            };
            inner.pending.remove(index)
        };
        self.resolve_delivery(
            entry,
            SecretRequestOutcome::Set { scope },
            SecretRequestResolution::Set,
            scope,
        )
    }

    /// Skip the pending request `id`: the tool resumes with a normal,
    /// model-facing "User declined to provide the secret." result.
    pub fn skip(&self, id: Uuid) -> Result<SecretRequestResolved, SecretRequestError> {
        let entry = {
            let mut inner = self.lock();
            let Some(index) = inner
                .pending
                .iter()
                .position(|entry| entry.pending.id == id)
            else {
                return Err(SecretRequestError::NotPending(id));
            };
            inner.pending.remove(index)
        };
        let scope = entry.pending.scope;
        self.resolve_delivery(
            entry,
            SecretRequestOutcome::Skipped,
            SecretRequestResolution::Skipped,
            scope,
        )
    }

    fn resolve_delivery(
        &self,
        entry: PendingEntry,
        outcome: SecretRequestOutcome,
        status: SecretRequestResolution,
        scope: EnvSecretScope,
    ) -> Result<SecretRequestResolved, SecretRequestError> {
        let id = entry.pending.id;
        let name = entry.pending.name.clone();
        let delivered = match entry.responder {
            Some(sender) => sender.send(outcome).is_ok(),
            None => false,
        };
        if delivered {
            let resolved = SecretRequestResolved {
                id,
                status,
                name,
                scope,
            };
            self.sink.resolved(&resolved);
            Ok(resolved)
        } else {
            self.sink.resolved(&SecretRequestResolved {
                id,
                status: SecretRequestResolution::Cancelled,
                name,
                scope: entry.pending.scope,
            });
            Err(SecretRequestError::NotPending(id))
        }
    }

    /// Remove a pending request without delivering a user answer (tool future
    /// dropped / runner cancellation). Emits `Resolved(Cancelled)` only when an
    /// entry was actually removed. Idempotent and lock-safe.
    pub fn abandon(&self, id: Uuid) -> bool {
        let entry = {
            let mut inner = self.lock();
            inner
                .pending
                .iter()
                .position(|entry| entry.pending.id == id)
                .map(|index| inner.pending.remove(index))
        };
        let Some(entry) = entry else {
            return false;
        };
        if let Some(sender) = entry.responder {
            let _ = sender.send(SecretRequestOutcome::Cancelled);
        }
        self.sink.resolved(&SecretRequestResolved {
            id,
            status: SecretRequestResolution::Cancelled,
            name: entry.pending.name,
            scope: entry.pending.scope,
        });
        true
    }

    /// Drain every pending request with a `cancelled` outcome (cancel turn,
    /// session switch, TUI quit/shutdown). Returns the resolutions oldest first.
    pub fn cancel_all(&self) -> Vec<SecretRequestResolved> {
        let entries = {
            let mut inner = self.lock();
            std::mem::take(&mut inner.pending)
        };
        let mut resolutions = Vec::with_capacity(entries.len());
        for entry in entries {
            let id = entry.pending.id;
            if let Some(sender) = entry.responder {
                let _ = sender.send(SecretRequestOutcome::Cancelled);
            }
            let resolved = SecretRequestResolved {
                id,
                status: SecretRequestResolution::Cancelled,
                name: entry.pending.name,
                scope: entry.pending.scope,
            };
            self.sink.resolved(&resolved);
            resolutions.push(resolved);
        }
        resolutions
    }
}

/// Host-side answer path for the interactive TUI: binds the shared broker to
/// the runtime's T107 store. The TUI host (`tui/app.rs`) owns one of these and
/// executes `Effect::AnswerSecretRequest` / `Effect::SkipSecretRequest` through
/// it, so the store-write logic is unit-testable without a terminal.
#[derive(Debug, Clone)]
pub struct SecretRequestResponder {
    broker: Arc<SecretRequestBroker>,
    store: EnvSecretStore,
}

impl SecretRequestResponder {
    /// Bind the responder to the host's broker and store.
    pub fn new(broker: Arc<SecretRequestBroker>, store: EnvSecretStore) -> Self {
        Self { broker, store }
    }

    /// The T107 store this responder writes to (cloned for runtime re-attach).
    pub fn store(&self) -> EnvSecretStore {
        self.store.clone()
    }

    /// Save a user-entered value. The value is validated by the T107 store,
    /// written straight into the `0600` secret file for the requesting
    /// workspace/scope, and then dropped; only `{id, status:"set", name, scope}`
    /// reaches the waiting tool. On a store error the request stays pending so
    /// the overlay can show the message inline and let the user retry.
    pub fn answer(
        &self,
        id: Uuid,
        value: &str,
        scope: EnvSecretScope,
    ) -> Result<SecretRequestResolved, SecretRequestError> {
        let target = self.broker.target(id)?;
        self.store
            .set(&target.workspace_root, &target.pending.name, value, scope)
            .map_err(|error| SecretRequestError::Store(error.to_string()))?;
        self.broker.complete_set(id, scope)
    }

    /// Skip a pending request through the broker.
    pub fn skip(&self, id: Uuid) -> Result<SecretRequestResolved, SecretRequestError> {
        self.broker.skip(id)
    }
}

/// Stable tool name used in tool-call JSON and model instructions.
pub const REQUEST_SECRET_TOOL_NAME: &str = "request_secret";

/// Model-facing tool description (OpenCode `request_secret` spirit, adapted to
/// the TruongCode write-only store).
pub const REQUEST_SECRET_TOOL_DESCRIPTION: &str = r#"Request a secret (for example an API key, token or password) from the user when you need it to complete the task.

The user types the value into a masked, write-only prompt. It is saved directly into the local secret store and injected into shell commands as the environment variable `$NAME`; the value is never shown to you and is never written to the conversation.

Usage notes:
- `name` must be an uppercase environment variable name: 1-64 characters matching [A-Z][A-Z0-9_]* (for example DEPLOY_TOKEN or STRIPE_API_KEY). Reserved names such as PATH, HOME, LD_*, XDG_*, OPENCODE_* and TRUONGCODE_* are refused; never request a reserved name.
- `reason` is an optional one-line explanation shown to the user (max 240 characters). Explain briefly what the secret is for.
- `scope` is "project" (default: this workspace only, overrides a global secret with the same name) or "global" (every workspace). The user can change the scope in the prompt, so always report the scope returned by this tool.
- Before prompting, the tool checks whether the secret is already available to this workspace (project or global). If it is, the result is {"status":"already_set","name":...,"scope":...} and no prompt is shown - never ask the user for a secret that is already set.
- If the user saves the secret, the result is {"status":"set","name":...,"scope":...}. The value is never returned. If the user declines, you get a normal declined result: continue without the secret and do not ask for the same secret again.
- Do not use this tool to read, confirm or validate a secret's value; it is write-only."#;

/// Raw tool arguments. `name` is required; the rest is validated manually so
/// invalid scopes get a clean message instead of a serde enum error.
#[derive(Debug, Deserialize)]
struct RequestSecretToolInput {
    name: String,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    scope: Option<String>,
}

/// The desktop-only `request_secret` tool bound to the shared broker and the
/// T107 write-only store.
pub struct RequestSecretTool {
    broker: Arc<SecretRequestBroker>,
    store: EnvSecretStore,
}

impl RequestSecretTool {
    /// Bind the tool to the shared broker and the runtime's secret store.
    pub fn new(broker: Arc<SecretRequestBroker>, store: EnvSecretStore) -> Self {
        Self { broker, store }
    }

    /// JSON schema advertised to providers. Mirrors the validation in
    /// [`crate::secrets::validate_secret_request`] and T107's store.
    pub fn parameters() -> Value {
        json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["name"],
            "properties": {
                "name": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": MAX_ENV_SECRET_NAME_LEN,
                    "pattern": "^[A-Z][A-Z0-9_]{0,63}$",
                    "description": "Environment variable name for the secret: uppercase letters, digits and underscores, starting with a letter (1-64 chars, e.g. DEPLOY_TOKEN). Reserved shell/runtime names are refused."
                },
                "reason": {
                    "type": "string",
                    "maxLength": MAX_SECRET_REASON_CHARS,
                    "description": "Optional one-line reason shown to the user explaining what the secret is for (max 240 characters)."
                },
                "scope": {
                    "type": "string",
                    "enum": ["project", "global"],
                    "default": "project",
                    "description": "Where to store the secret: \"project\" (default; this workspace only) or \"global\" (every workspace). The user can change it before saving."
                }
            }
        })
    }

    /// The effective scope of `name` for `workspace`: project if a project
    /// secret shadows it, otherwise global; `None` when it is not set.
    ///
    /// Only metadata is read ([`EnvSecretStore::list`]) — no value ever enters
    /// the tool output path.
    fn effective_scope(
        &self,
        workspace: &std::path::Path,
        name: &str,
    ) -> Result<Option<EnvSecretScope>, String> {
        let rows = self
            .store
            .list(workspace)
            .map_err(|error| format!("could not read the env secret store: {error}"))?;
        let project = rows
            .iter()
            .find(|row| row.name == name && row.scope == EnvSecretScope::Project);
        if project.is_some() {
            return Ok(Some(EnvSecretScope::Project));
        }
        let global = rows
            .iter()
            .find(|row| row.name == name && row.scope == EnvSecretScope::Global);
        Ok(global.map(|_| EnvSecretScope::Global))
    }
}

fn scope_label(scope: EnvSecretScope) -> &'static str {
    match scope {
        EnvSecretScope::Project => "project",
        EnvSecretScope::Global => "global",
    }
}

/// Model-facing result when the secret already resolves for this workspace.
/// Metadata only: name + the scope where the effective value lives.
fn already_set_output(name: &str, scope: EnvSecretScope) -> ToolOutput {
    ToolOutput {
        content: format!(
            "The secret `{name}` is already set for this workspace in the {} scope. Its value is never shown to you; shell commands receive it as `${name}`. Continue without asking the user for this secret.",
            scope_label(scope)
        ),
        diff: None,
        metadata: json!({
            "status": "already_set",
            "name": name,
            "scope": scope.as_str(),
        }),
        truncated: false,
        documents: Vec::new(),
        recordings: Vec::new(),
        images: Vec::new(),
    }
}

/// Model-facing confirmation after the user saved the secret. The value is
/// deliberately absent (the host wrote it straight into the store).
fn set_output(name: &str, scope: EnvSecretScope) -> ToolOutput {
    ToolOutput {
        content: format!(
            "The user saved the secret `{name}` in the {} secret scope. Its value is never shown to you; shell commands receive it as `${name}`. Continue without asking the user for its value.",
            scope_label(scope)
        ),
        diff: None,
        metadata: json!({
            "status": "set",
            "name": name,
            "scope": scope.as_str(),
        }),
        truncated: false,
        documents: Vec::new(),
        recordings: Vec::new(),
        images: Vec::new(),
    }
}

/// Model-facing non-error result when the user declines the prompt.
fn skipped_output(name: &str) -> ToolOutput {
    ToolOutput {
        content: format!(
            "User declined to provide the secret `{name}`. Continue without it; do not ask for the same secret again unless it is truly necessary."
        ),
        diff: None,
        metadata: json!({
            "status": "skipped",
            "name": name,
        }),
        truncated: false,
        documents: Vec::new(),
        recordings: Vec::new(),
        images: Vec::new(),
    }
}

#[async_trait]
impl Tool for RequestSecretTool {
    fn name(&self) -> &str {
        REQUEST_SECRET_TOOL_NAME
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            REQUEST_SECRET_TOOL_NAME,
            REQUEST_SECRET_TOOL_DESCRIPTION,
            Self::parameters(),
        )
    }

    /// No dedicated contract permission action: the masked prompt itself is
    /// the user interaction (same policy as the T43/T101 `question` tool).
    fn permission_action(&self) -> Option<opencode_core::PermissionAction> {
        None
    }

    /// Asking the user has no workspace side effect (the host writes the
    /// store), so the tool is offered in Build, Plan and Explore and never
    /// blocks other read-only tools on a mutation lock.
    fn is_read_only(&self) -> bool {
        true
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let input: RequestSecretToolInput = serde_json::from_value(args)
            .map_err(|error| ToolError::InvalidArguments(format!("Invalid arguments: {error}")))?;
        let request: ValidatedSecretRequest =
            validate_secret_request(&input.name, input.reason.as_deref(), input.scope.as_deref())
                .map_err(ToolError::InvalidArguments)?;
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        // Already available to this workspace? Do not prompt; report where the
        // effective value lives (project shadows global).
        if let Some(found_scope) = self
            .effective_scope(&ctx.workspace_root, &request.name)
            .map_err(ToolError::Other)?
        {
            return Ok(already_set_output(&request.name, found_scope));
        }
        let wait = self
            .broker
            .ask(
                ctx.session_id,
                ctx.call_id.clone(),
                ctx.workspace_root.clone(),
                request.clone(),
            )
            .map_err(|error| ToolError::Other(error.to_string()))?;
        // Keep the guard alive for the whole wait: if the runner drops this
        // future because the turn was cancelled, `Drop` removes the pending
        // entry and emits `secret-resolved(cancelled)`.
        let id = wait.id();
        let guard = self.broker.guard(id);
        let (_, mut receiver) = wait.into_receiver();
        let outcome = tokio::select! {
            biased;
            _ = ctx.cancel.cancelled() => SecretRequestOutcome::Cancelled,
            received = &mut receiver => match received {
                Ok(outcome) => outcome,
                Err(_) => SecretRequestOutcome::Cancelled,
            },
        };
        drop(guard);
        match outcome {
            SecretRequestOutcome::Set { scope } => Ok(set_output(&request.name, scope)),
            SecretRequestOutcome::Skipped => Ok(skipped_output(&request.name)),
            SecretRequestOutcome::Cancelled => Err(ToolError::Cancelled),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex as StdMutex;
    use std::time::Duration;

    use opencode_core::agent::{DenyAllPermissionRequester, NoopFileTracker, NoopSnapshotManager};
    use opencode_core::event::EventBus;
    use opencode_core::mode::AgentMode;
    use opencode_core::tool::Tool;
    use serde_json::json;
    use tempfile::TempDir;

    use super::*;

    #[derive(Default)]
    struct RecordingSink {
        requested: StdMutex<Vec<PendingSecretRequest>>,
        resolved: StdMutex<Vec<SecretRequestResolved>>,
    }

    impl RecordingSink {
        fn requested(&self) -> Vec<PendingSecretRequest> {
            match self.requested.lock() {
                Ok(guard) => guard.clone(),
                Err(poisoned) => poisoned.into_inner().clone(),
            }
        }

        fn resolved(&self) -> Vec<SecretRequestResolved> {
            match self.resolved.lock() {
                Ok(guard) => guard.clone(),
                Err(poisoned) => poisoned.into_inner().clone(),
            }
        }
    }

    impl SecretRequestEventSink for RecordingSink {
        fn requested(&self, pending: &PendingSecretRequest) {
            if let Ok(mut guard) = self.requested.lock() {
                guard.push(pending.clone());
            }
        }

        fn resolved(&self, resolved: &SecretRequestResolved) {
            if let Ok(mut guard) = self.resolved.lock() {
                guard.push(resolved.clone());
            }
        }
    }

    struct Harness {
        _temp: TempDir,
        workspace: PathBuf,
        store: EnvSecretStore,
        broker: Arc<SecretRequestBroker>,
        responder: SecretRequestResponder,
        sink: Arc<RecordingSink>,
        tool: Arc<RequestSecretTool>,
    }

    fn harness() -> Harness {
        let temp = TempDir::new().expect("temp dir");
        let workspace = temp.path().join("workspace");
        std::fs::create_dir_all(&workspace).expect("workspace");
        let store = EnvSecretStore::for_data_dir(&temp.path().join("data"));
        let sink = Arc::new(RecordingSink::default());
        let broker = Arc::new(SecretRequestBroker::new(sink.clone()));
        let responder = SecretRequestResponder::new(Arc::clone(&broker), store.clone());
        let tool = Arc::new(RequestSecretTool::new(Arc::clone(&broker), store.clone()));
        Harness {
            _temp: temp,
            workspace,
            store,
            broker,
            responder,
            sink,
            tool,
        }
    }

    fn context(workspace: &std::path::Path) -> ToolContext {
        ToolContext {
            session_id: Uuid::new_v4(),
            message_id: Uuid::new_v4(),
            call_id: "call-secret-tui-unit".to_owned(),
            workspace_root: workspace.to_path_buf(),
            working_dir: workspace.to_path_buf(),
            agent_mode: AgentMode::Build,
            cancel: Default::default(),
            file_tracker: Arc::new(NoopFileTracker),
            snapshots: Arc::new(NoopSnapshotManager),
            lsp_client: None,
            permission_requester: Arc::new(DenyAllPermissionRequester),
            events: EventBus::new(8),
        }
    }

    async fn wait_for_pending(
        harness: &Harness,
        count: usize,
        timeout: Duration,
    ) -> Vec<PendingSecretRequest> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let pending = harness.broker.pending();
            if pending.len() >= count {
                return pending;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for {count} pending secret request(s); have {}",
                pending.len()
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    #[test]
    fn validation_matches_the_desktop_rules() {
        let default = validate_secret_request("  DEPLOY_TOKEN  ", None, None).expect("valid");
        assert_eq!(default.name, "DEPLOY_TOKEN");
        assert_eq!(default.reason, None);
        assert_eq!(default.scope, EnvSecretScope::Project);

        let global = validate_secret_request(
            "DEPLOY_TOKEN",
            Some("  needed for the deploy script  "),
            Some(" GLOBAL "),
        )
        .expect("valid global");
        assert_eq!(
            global.reason.as_deref(),
            Some("needed for the deploy script")
        );
        assert_eq!(global.scope, EnvSecretScope::Global);

        assert_eq!(
            validate_secret_request("DEPLOY_TOKEN", Some("   "), Some("project"))
                .expect("blank reason")
                .reason,
            None
        );

        for name in ["", "lowercase", "1LEADING", "HAS-DASH", "HAS SPACE"] {
            let error = validate_secret_request(name, None, None).expect_err("bad name");
            assert!(
                error.contains("invalid secret name"),
                "name {name:?} gave {error}"
            );
        }
        let reserved = validate_secret_request("PATH", None, None).expect_err("reserved");
        assert!(reserved.contains("reserved"), "{reserved}");
        let ld = validate_secret_request("LD_PRELOAD", None, None).expect_err("reserved prefix");
        assert!(ld.contains("reserved"), "{ld}");
        let longest = format!("A{}", "B".repeat(63));
        assert!(validate_secret_request(&longest, None, None).is_ok());
        let too_long = format!("A{}", "B".repeat(64));
        assert!(validate_secret_request(&too_long, None, None).is_err());

        let newline = validate_secret_request("DEPLOY_TOKEN", Some("line one\nline two"), None)
            .expect_err("newline reason");
        assert!(newline.contains("control characters"), "{newline}");
        let bell = validate_secret_request("DEPLOY_TOKEN", Some("bad\u{0007}bell"), None)
            .expect_err("control reason");
        assert!(bell.contains("control characters"), "{bell}");
        let long = "r".repeat(MAX_SECRET_REASON_CHARS + 1);
        let too_long_reason =
            validate_secret_request("DEPLOY_TOKEN", Some(&long), None).expect_err("long reason");
        assert!(
            too_long_reason.contains("at most 240 characters"),
            "{too_long_reason}"
        );
        let exact = "r".repeat(MAX_SECRET_REASON_CHARS);
        assert_eq!(
            validate_secret_request("DEPLOY_TOKEN", Some(&exact), None)
                .expect("240 chars is allowed")
                .reason
                .as_deref()
                .map(str::len),
            Some(MAX_SECRET_REASON_CHARS)
        );
        let scope_error = validate_secret_request("DEPLOY_TOKEN", None, Some("workspace"))
            .expect_err("bad scope");
        assert!(
            scope_error.contains("scope must be \"project\" or \"global\""),
            "{scope_error}"
        );
        assert_eq!(
            parse_secret_scope(" GLOBAL ").expect("parse"),
            EnvSecretScope::Global
        );
        assert!(parse_secret_request_id("not-a-uuid").is_err());
    }

    #[test]
    fn definition_schema_and_policy_are_stable() {
        let harness = harness();
        assert_eq!(harness.tool.name(), "request_secret");
        let definition = harness.tool.definition();
        assert_eq!(definition.name, "request_secret");
        assert_eq!(definition.name, harness.tool.name());
        assert!(definition.description.contains("masked, write-only prompt"));
        assert!(definition.description.contains("already_set"));
        let schema = &definition.parameters;
        assert_eq!(schema["type"], "object");
        assert_eq!(schema["required"], json!(["name"]));
        assert_eq!(schema["properties"]["name"]["maxLength"], 64);
        assert_eq!(schema["properties"]["reason"]["maxLength"], 240);
        assert_eq!(
            schema["properties"]["scope"]["enum"],
            json!(["project", "global"])
        );
        assert_eq!(schema["properties"]["scope"]["default"], "project");
        assert!(harness.tool.permission_action().is_none());
        assert!(harness.tool.is_read_only());
        assert!(harness
            .tool
            .affected_paths(&json!({"name": "DEPLOY_TOKEN"}))
            .is_empty());
    }

    #[tokio::test]
    async fn invalid_arguments_are_clean_errors_and_never_prompt() {
        let harness = harness();
        let ctx = context(&harness.workspace);
        for (args, expected) in [
            (json!({}), "Invalid arguments: "),
            (json!({"name": "lowercase"}), "invalid secret name"),
            (json!({"name": "PATH"}), "reserved"),
            (
                json!({"name": "DEPLOY_TOKEN", "scope": "workspace"}),
                "scope must be \"project\" or \"global\"",
            ),
            (
                json!({"name": "DEPLOY_TOKEN", "reason": "two\nlines"}),
                "control characters",
            ),
            (
                json!({"name": "DEPLOY_TOKEN", "reason": "x".repeat(241)}),
                "at most 240 characters",
            ),
        ] {
            let error = harness
                .tool
                .execute(args, &ctx)
                .await
                .expect_err("invalid arguments must fail");
            assert!(
                matches!(error, ToolError::InvalidArguments(_)),
                "{error:?} for expected {expected}"
            );
            assert!(
                error.to_string().contains(expected),
                "error {error} should contain {expected}"
            );
        }
        assert!(harness.broker.pending().is_empty());
        assert!(harness.sink.requested().is_empty());
    }

    #[tokio::test]
    async fn already_set_in_effective_scope_never_prompts() {
        let harness = harness();
        let value = "already-set-unique-value-7788";
        let ctx = context(&harness.workspace);
        harness
            .store
            .set(
                &harness.workspace,
                "GLOBAL_ONLY_TOKEN",
                value,
                EnvSecretScope::Global,
            )
            .expect("seed global");
        for (requested_scope, expected_scope) in [
            (Some("project"), EnvSecretScope::Global),
            (Some("global"), EnvSecretScope::Global),
            (None, EnvSecretScope::Global),
        ] {
            let mut args = json!({"name": "GLOBAL_ONLY_TOKEN"});
            if let Some(scope) = requested_scope {
                args["scope"] = json!(scope);
            }
            let output = harness
                .tool
                .execute(args, &ctx)
                .await
                .expect("already set output");
            assert_eq!(output.metadata["status"], "already_set");
            assert_eq!(output.metadata["name"], "GLOBAL_ONLY_TOKEN");
            assert_eq!(output.metadata["scope"], expected_scope.as_str());
            assert!(!output.content.contains(value));
            assert!(!output.metadata.to_string().contains(value));
        }
        // Project override wins, for every requested scope.
        harness
            .store
            .set(
                &harness.workspace,
                "SHARED_TOKEN",
                "global-shared-value-1111",
                EnvSecretScope::Global,
            )
            .expect("seed shared global");
        harness
            .store
            .set(
                &harness.workspace,
                "SHARED_TOKEN",
                "project-shared-value-2222",
                EnvSecretScope::Project,
            )
            .expect("seed shared project");
        for requested_scope in [Some("project"), Some("global"), None] {
            let mut args = json!({"name": "SHARED_TOKEN"});
            if let Some(scope) = requested_scope {
                args["scope"] = json!(scope);
            }
            let output = harness
                .tool
                .execute(args, &ctx)
                .await
                .expect("already set output");
            assert_eq!(output.metadata["status"], "already_set");
            assert_eq!(output.metadata["scope"], "project");
            assert!(!output.content.contains("global-shared-value-1111"));
            assert!(!output.content.contains("project-shared-value-2222"));
        }
        assert!(harness.sink.requested().is_empty());
        assert!(harness.broker.pending().is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn execute_waits_for_the_save_and_returns_only_set_metadata() {
        let harness = harness();
        let value = "tui-prompt-path-unique-secret-4455";
        let ctx = context(&harness.workspace);
        let call = {
            let tool = Arc::clone(&harness.tool);
            let args = json!({
                "name": "DEPLOY_TOKEN",
                "reason": "  needed for the deploy script  ",
                "scope": "global"
            });
            tokio::spawn(async move { tool.execute(args, &ctx).await })
        };
        let pending = wait_for_pending(&harness, 1, Duration::from_secs(5)).await;
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].call_id, "call-secret-tui-unit");
        assert_eq!(pending[0].name, "DEPLOY_TOKEN");
        assert_eq!(
            pending[0].reason.as_deref(),
            Some("needed for the deploy script")
        );
        assert_eq!(pending[0].scope, EnvSecretScope::Global);
        assert_eq!(harness.sink.requested().len(), 1);
        assert!(
            !call.is_finished(),
            "the tool must stay blocked until the user saves"
        );

        // The host answer path: write straight into the store, then wake the
        // tool with only the scope. The user switched the scope to project.
        let resolved = harness
            .responder
            .answer(pending[0].id, value, EnvSecretScope::Project)
            .expect("responder answer");
        assert_eq!(resolved.status, SecretRequestResolution::Set);
        assert_eq!(resolved.scope, EnvSecretScope::Project);
        assert_eq!(resolved.name, "DEPLOY_TOKEN");

        let output = call.await.expect("join").expect("tool output");
        assert_eq!(output.metadata["status"], "set");
        assert_eq!(output.metadata["name"], "DEPLOY_TOKEN");
        assert_eq!(output.metadata["scope"], "project");
        assert!(output.content.contains("The user saved the secret"));
        assert!(output.content.contains("never shown to you"));
        assert!(!output.content.contains(value));
        assert!(!output.metadata.to_string().contains(value));
        assert!(!output.content.contains("tui-prompt-path-unique-secret"));
        assert!(harness.broker.pending().is_empty());
        assert_eq!(
            harness
                .store
                .resolve(&harness.workspace)
                .expect("resolve")
                .get("DEPLOY_TOKEN")
                .map(String::as_str),
            Some(value)
        );
        assert_eq!(harness.sink.resolved().len(), 1);
        assert_eq!(
            harness.sink.resolved()[0].status,
            SecretRequestResolution::Set
        );
        assert_eq!(harness.sink.resolved()[0].scope, EnvSecretScope::Project);

        // The pending/resolved payloads carry no value field.
        let pending_json =
            serde_json::to_value(&harness.sink.requested()[0]).expect("pending json");
        assert!(!pending_json.to_string().contains(value));
        let resolved_json =
            serde_json::to_value(&harness.sink.resolved()[0]).expect("resolved json");
        assert!(!resolved_json.to_string().contains(value));
        let mut keys: Vec<&str> = pending_json
            .as_object()
            .expect("object")
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            vec![
                "call_id",
                "created_at",
                "id",
                "name",
                "reason",
                "scope",
                "session_id"
            ]
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn store_rejection_keeps_the_request_pending_for_an_inline_retry() {
        let harness = harness();
        let ctx = context(&harness.workspace);
        let call = {
            let tool = Arc::clone(&harness.tool);
            tokio::spawn(async move { tool.execute(json!({"name": "RETRY_TOKEN"}), &ctx).await })
        };
        let pending = wait_for_pending(&harness, 1, Duration::from_secs(5)).await;
        let id = pending[0].id;
        let secret = "retry-secret-value-that-must-not-leak-9931";

        // Empty / whitespace values are rejected by T107's validation; the
        // request stays pending and the error never contains the value.
        for bad in ["", "   ", "has\0nul"] {
            let error = harness
                .responder
                .answer(id, bad, EnvSecretScope::Project)
                .expect_err("invalid value must be rejected");
            assert!(matches!(error, SecretRequestError::Store(_)), "{error:?}");
            assert!(!error.to_string().contains(secret));
            assert_eq!(harness.broker.pending().len(), 1);
        }
        // A valid retry succeeds and resumes the waiting tool.
        harness
            .responder
            .answer(id, secret, EnvSecretScope::Global)
            .expect("retry succeeds");
        let output = call.await.expect("join").expect("tool output");
        assert_eq!(output.metadata["status"], "set");
        assert_eq!(output.metadata["scope"], "global");
        assert!(!output.content.contains(secret));
        assert_eq!(
            harness
                .store
                .resolve(&harness.workspace)
                .expect("resolve")
                .get("RETRY_TOKEN")
                .map(String::as_str),
            Some(secret)
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn execute_returns_a_declined_result_when_skipped() {
        let harness = harness();
        let ctx = context(&harness.workspace);
        let call = {
            let tool = Arc::clone(&harness.tool);
            tokio::spawn(async move { tool.execute(json!({"name": "SKIP_TOKEN"}), &ctx).await })
        };
        let pending = wait_for_pending(&harness, 1, Duration::from_secs(5)).await;
        let id = pending[0].id;
        let resolved = harness.responder.skip(id).expect("skip");
        assert_eq!(resolved.status, SecretRequestResolution::Skipped);
        let output = call.await.expect("join").expect("tool output");
        assert!(
            output
                .content
                .starts_with("User declined to provide the secret"),
            "{}",
            output.content
        );
        assert!(output.content.contains("SKIP_TOKEN"));
        assert_eq!(output.metadata["status"], "skipped");
        assert_eq!(output.metadata["name"], "SKIP_TOKEN");
        assert!(harness.broker.pending().is_empty());
        assert!(!harness
            .store
            .resolve(&harness.workspace)
            .expect("resolve")
            .contains_key("SKIP_TOKEN"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dropping_the_tool_future_or_cancelling_the_token_clears_the_pending_request() {
        let harness = harness();

        // 1) Dropping the caller's future (what the runner does on cancel).
        let call = {
            let tool = Arc::clone(&harness.tool);
            let ctx = context(&harness.workspace);
            tokio::spawn(async move { tool.execute(json!({"name": "DROP_TOKEN"}), &ctx).await })
        };
        wait_for_pending(&harness, 1, Duration::from_secs(5)).await;
        call.abort();
        let _ = call.await;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !harness.broker.pending().is_empty() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "dropped future left a pending secret request"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(harness.sink.resolved().len(), 1);
        assert_eq!(
            harness.sink.resolved()[0].status,
            SecretRequestResolution::Cancelled
        );

        // 2) Cancelling the token while the tool is waiting returns Cancelled.
        let ctx = context(&harness.workspace);
        let cancel = ctx.cancel.clone();
        let call = {
            let tool = Arc::clone(&harness.tool);
            tokio::spawn(async move { tool.execute(json!({"name": "CANCEL_TOKEN"}), &ctx).await })
        };
        wait_for_pending(&harness, 1, Duration::from_secs(5)).await;
        cancel.cancel();
        let error = call.await.expect("join").expect_err("cancelled");
        assert_eq!(error, ToolError::Cancelled);
        assert!(harness.broker.pending().is_empty());
        assert_eq!(harness.sink.resolved().len(), 2);
        assert_eq!(
            harness.sink.resolved()[1].status,
            SecretRequestResolution::Cancelled
        );

        // 3) A pre-cancelled token never announces a prompt.
        let ctx = context(&harness.workspace);
        ctx.cancel.cancel();
        let error = harness
            .tool
            .execute(json!({"name": "PRECANCELLED_TOKEN"}), &ctx)
            .await
            .expect_err("pre-cancelled");
        assert_eq!(error, ToolError::Cancelled);
        assert_eq!(harness.sink.requested().len(), 2);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn queue_is_fifo_bounded_and_answered_by_id() {
        let harness = harness();
        let mut calls = Vec::new();
        for name in ["FIFO_ONE", "FIFO_TWO"] {
            let tool = Arc::clone(&harness.tool);
            let ctx = context(&harness.workspace);
            let args = json!({"name": name});
            calls.push(tokio::spawn(async move { tool.execute(args, &ctx).await }));
            wait_for_pending(&harness, calls.len(), Duration::from_secs(5)).await;
        }
        let pending = harness.broker.pending();
        assert_eq!(pending.len(), 2);
        assert_eq!(pending[0].name, "FIFO_ONE");
        assert_eq!(pending[1].name, "FIFO_TWO");

        // Answer the second request first (by id): only that tool resumes.
        harness
            .responder
            .answer(
                pending[1].id,
                "second-secret-value-2222",
                EnvSecretScope::Project,
            )
            .expect("answer second");
        let second = calls
            .pop()
            .expect("second handle")
            .await
            .expect("join")
            .expect("output");
        assert_eq!(second.metadata["status"], "set");
        assert_eq!(second.metadata["name"], "FIFO_TWO");
        assert_eq!(harness.broker.pending().len(), 1);
        assert_eq!(harness.broker.pending()[0].id, pending[0].id);

        harness.responder.skip(pending[0].id).expect("skip first");
        let first = calls
            .pop()
            .expect("first handle")
            .await
            .expect("join")
            .expect("output");
        assert_eq!(first.metadata["status"], "skipped");
        assert!(harness.broker.pending().is_empty());

        // Answering a stale id is a clean NotPending error.
        let stale = harness
            .responder
            .answer(pending[0].id, "late-value-3333", EnvSecretScope::Project)
            .expect_err("stale");
        assert!(
            matches!(stale, SecretRequestError::NotPending(_)),
            "{stale}"
        );
    }
}
