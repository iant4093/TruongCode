//! T111 — masked, write-only `request_secret` prompts (desktop host side).
//!
//! This is the desktop counterpart of OpenCode's `request_secret` tool
//! (`tool/plugin/env-secret.ts`) and completes the gap T107 deliberately
//! deferred. The model calls `request_secret { name, reason?, scope? }`; the
//! host validates the request, checks whether the secret is already available
//! to the workspace, and if not emits `secret-requested` to the `main` webview
//! and **waits** for the user to type a value into a masked, write-only modal.
//!
//! The value never passes through the tool: [`crate::AppRuntime::answer_secret_request`]
//! validates the user-entered value and writes it straight into T107's
//! `0600` [`EnvSecretStore`](opencode_integrations::env_secrets::EnvSecretStore)
//! before waking the waiting tool with [`SecretRequestOutcome::Set`]. The tool
//! then returns only `{status:"set", name, scope}` (or `{status:"already_set",
//! name, scope}` when the secret already resolves for the workspace). No
//! value — and no length/hash of it — is ever placed in a pending request, a
//! `secret-requested`/`secret-resolved` event, a tool result, a transcript or
//! a log line.
//!
//! Lifecycle mirrors T43's [`crate::questions::QuestionBroker`]:
//!
//! * one [`SecretRequestBroker`] is owned by [`crate::AppRuntime`] and shared
//!   with every desktop runtime build, so model/workspace rebuilds keep the
//!   same pending queue;
//! * `secret-requested` / `secret-resolved` are emitted only to the `main`
//!   webview (the in-app browser child page must never receive app events);
//!   events are fire-and-forget and the `pending_secret_requests` command is
//!   the source of truth after a reload;
//! * the wait has no timeout. Esc / Skip resolves the tool with a normal
//!   "User declined to provide the secret." result; cancelling the turn, a
//!   session switch, shutdown or dropping the tool future resolves it as
//!   cancelled and removes the pending entry (the tool also holds a drop
//!   guard);
//! * `answer_secret_request` validates the value + scope against the pending
//!   request and leaves it pending on error so the modal can show the inline
//!   error and let the user retry; unknown/stale ids are clean `NotPending`
//!   errors;
//! * T70: concurrent sessions each keep their own pending requests; answers
//!   route by request id and `cancel_for_sessions` cancels only the target
//!   turn's subtree. The workspace to write project secrets for is captured
//!   from the requesting tool call (not the displayed workspace), so a
//!   background session in another workspace still stores into its own
//!   project bucket.
//!
//! Validation is mirrored per host rather than shared through the
//! `crates/integrations` crate (which is outside the T111 file scope) — the
//! desktop and TUI copies are intentionally identical, exactly like the T101
//! `question` protocol copies. T107's [`validate_env_secret_name`] and
//! [`validate_env_secret_value`](opencode_integrations::env_secrets::validate_env_secret_value)
//! remain the single source of truth for name/value rules.

use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use opencode_core::now_millis;
use opencode_integrations::env_secrets::{validate_env_secret_name, EnvSecretScope};
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;
use uuid::Uuid;

/// Tauri event emitted to the `main` webview when a secret request is pending.
pub const SECRET_REQUESTED_EVENT: &str = "secret-requested";
/// Tauri event emitted to the `main` webview when a pending secret request clears.
pub const SECRET_RESOLVED_EVENT: &str = "secret-resolved";

/// Maximum simultaneously pending secret requests (several read-only calls may
/// wait in one batch; the modal shows them one at a time, oldest first).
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
    /// Scope the model requested (the user may still change it in the modal).
    pub scope: EnvSecretScope,
}

/// Validate and normalize `request_secret` arguments.
///
/// * `name` is trimmed and validated with T107's [`validate_env_secret_name`]
///   (uppercase POSIX identifier, reserved/dangerous names refused).
/// * `reason` is trimmed; blank becomes `None`; control characters (including
///   newlines — the reason is one line) are rejected; at most
///   [`MAX_SECRET_REASON_CHARS`] characters.
/// * `scope` defaults to `project`; only `project` and `global` are accepted.
///
/// Errors are clean, model-safe strings and never contain a secret value (the
/// model has not supplied one).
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

/// A pending secret request as exposed to the frontend (`pending_secret_requests`,
/// the `secret-requested` event) and used by the tool's drop guard.
///
/// Deliberately carries **no value field**: the user has not typed one yet, and
/// after saving, the value lives only in the T107 store.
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
    /// Optional one-line reason shown in the modal.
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
    /// The turn was cancelled, the app shut down or the tool future dropped.
    Cancelled,
}

/// Payload of the `secret-resolved` event and return value of
/// `answer_secret_request` / `skip_secret_request`. Metadata only — never a value.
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

/// Typed secret-request protocol errors; every variant renders as a clean,
/// actionable string through `Display`. Messages never include a secret value.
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
    /// The turn was cancelled / the app shut down.
    Cancelled,
}

/// Destination for secret-request lifecycle events. Production wires
/// [`TauriSecretRequestSink`] (main webview only); tests record events in memory.
pub trait SecretRequestEventSink: Send + Sync {
    /// Called once when a request becomes pending.
    fn requested(&self, pending: &PendingSecretRequest);
    /// Called once when a pending request clears.
    fn resolved(&self, resolved: &SecretRequestResolved);
}

/// Emits `secret-requested` / `secret-resolved` only to the `main` webview.
///
/// `AppHandle::emit` would broadcast to every webview, including the in-app
/// browser child page; the page must never receive app events (same rule as
/// the T43 question sink and the T38 browser-state emitter).
pub struct TauriSecretRequestSink<R: tauri::Runtime = tauri::Wry> {
    app: tauri::AppHandle<R>,
}

impl<R: tauri::Runtime> TauriSecretRequestSink<R> {
    pub fn new(app: tauri::AppHandle<R>) -> Self {
        Self { app }
    }
}

impl<R: tauri::Runtime> SecretRequestEventSink for TauriSecretRequestSink<R> {
    fn requested(&self, pending: &PendingSecretRequest) {
        use tauri::Emitter;
        if let Err(error) = self.app.emit_to(
            tauri::EventTarget::webview("main"),
            SECRET_REQUESTED_EVENT,
            pending,
        ) {
            tracing::warn!(%error, "failed to emit secret-requested to the desktop frontend");
        }
    }

    fn resolved(&self, resolved: &SecretRequestResolved) {
        use tauri::Emitter;
        if let Err(error) = self.app.emit_to(
            tauri::EventTarget::webview("main"),
            SECRET_RESOLVED_EVENT,
            resolved,
        ) {
            tracing::warn!(%error, "failed to emit secret-resolved to the desktop frontend");
        }
    }
}

/// Fallback sink used when an [`AppRuntime`](crate::AppRuntime) is started
/// without a Tauri app handle (tests, embedders). Pending requests still work
/// through the broker/commands; only the event notifications are debug-logged
/// (request id/name/scope only — never a value).
pub struct NullSecretRequestSink;

impl SecretRequestEventSink for NullSecretRequestSink {
    fn requested(&self, pending: &PendingSecretRequest) {
        tracing::debug!(
            request = %pending.id,
            name = %pending.name,
            scope = %pending.scope,
            "secret requested (no event sink attached)"
        );
    }

    fn resolved(&self, resolved: &SecretRequestResolved) {
        tracing::debug!(
            request = %resolved.id,
            status = ?resolved.status,
            scope = %resolved.scope,
            "secret request resolved (no event sink attached)"
        );
    }
}

/// Where the waiting request's project secret must be written: the pending
/// request (metadata only) plus the workspace root captured from the calling
/// tool's [`opencode_core::ToolContext`] (never from IPC input).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretRequestTarget {
    /// Pending request metadata.
    pub pending: PendingSecretRequest,
    /// Workspace root the requesting turn belongs to (for project scope).
    pub workspace_root: PathBuf,
}

struct PendingEntry {
    _wait: crate::activity::Lease,
    pending: PendingSecretRequest,
    workspace_root: PathBuf,
    responder: Option<oneshot::Sender<SecretRequestOutcome>>,
}

#[derive(Default)]
struct BrokerInner {
    pending: Vec<PendingEntry>,
}

/// Shared pending-secret-request queue and answer router.
///
/// One broker is owned by [`crate::AppRuntime`] and handed to every desktop
/// runtime build (`build_runtime` registers one `request_secret` tool against
/// it). The internal lock is a `std::sync::Mutex` held only for short
/// bookkeeping; event emission and oneshot delivery happen after it is released.
pub struct SecretRequestBroker {
    activity: crate::activity::Activity,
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
    /// The pending request id (also emitted in `secret-requested`).
    pub fn id(&self) -> Uuid {
        self.id
    }

    /// Split into the id and the oneshot receiver that resolves with the
    /// user's outcome. Pair it with [`SecretRequestBroker::guard`] so a dropped
    /// future cleans up the pending entry.
    pub fn into_receiver(self) -> (Uuid, oneshot::Receiver<SecretRequestOutcome>) {
        (self.id, self.receiver)
    }
}

/// Drop guard: removes the pending request if it is still there and emits a
/// `cancelled` resolution. This is what makes runner cancellation / future
/// drops clean even when no explicit cleanup code runs.
pub struct SecretPendingGuard {
    broker: Arc<SecretRequestBroker>,
    id: Uuid,
}

impl Drop for SecretPendingGuard {
    fn drop(&mut self) {
        self.broker.abandon(self.id);
    }
}

impl SecretRequestBroker {
    /// Create a broker that emits its lifecycle events through `sink`.
    pub fn new(sink: Arc<dyn SecretRequestEventSink>) -> Self {
        Self {
            activity: crate::activity::Activity::default(),
            sink,
            inner: Mutex::new(BrokerInner::default()),
        }
    }

    pub(crate) fn with_activity(mut self, activity: crate::activity::Activity) -> Self {
        self.activity = activity;
        self
    }

    fn lock(&self) -> MutexGuard<'_, BrokerInner> {
        match self.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// Drop guard for one pending request: when dropped, removes the entry if
    /// it is still pending and emits `secret-resolved(cancelled)`.
    pub fn guard(self: &Arc<Self>, id: Uuid) -> SecretPendingGuard {
        SecretPendingGuard {
            broker: Arc::clone(self),
            id,
        }
    }

    /// Every pending secret request, oldest first. Authoritative for the
    /// `pending_secret_requests` command (reload / reconnect recovery).
    pub fn pending(&self) -> Vec<PendingSecretRequest> {
        self.lock()
            .pending
            .iter()
            .map(|entry| entry.pending.clone())
            .collect()
    }

    /// Announce one validated request and return its awaitable handle.
    /// `secret-requested` is emitted before returning.
    pub fn ask(
        self: &Arc<Self>,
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
            // Bind the pause to the queue entry before publishing the ID.
            // An answer may race the notification after this lock is released.
            _wait: self.activity.wait(session_id),
            pending: pending.clone(),
            workspace_root,
            responder: Some(sender),
        });
        drop(inner);
        self.sink.requested(&pending);
        Ok(SecretRequestWait { id, receiver })
    }

    /// Metadata + captured workspace for a pending request, or `NotPending`.
    /// Used by the answer path to validate/write outside the lock.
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

    /// Deliver a successful save (performed by the caller straight into the
    /// store) to the waiting tool, remove the pending entry and emit
    /// `secret-resolved(set)`.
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
            // The waiting tool was already dropped (turn cancelled between
            // removing the entry and delivering the outcome). Report it stale
            // and make sure listeners still clear the modal.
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
    /// dropped / runner cancellation). Emits `secret-resolved(cancelled)` only
    /// when an entry was actually removed. Idempotent and lock-safe.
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
        let resolved = SecretRequestResolved {
            id,
            status: SecretRequestResolution::Cancelled,
            name: entry.pending.name,
            scope: entry.pending.scope,
        };
        self.sink.resolved(&resolved);
        true
    }

    /// Drain every pending request with a `cancelled` outcome (shutdown).
    pub fn cancel_all(&self) -> Vec<SecretRequestResolved> {
        let entries = {
            let mut inner = self.lock();
            std::mem::take(&mut inner.pending)
        };
        self.cancel_entries(entries)
    }

    /// T70: cancel only the pending requests asked by `sessions` (a running
    /// turn's root session + its subagent children), leaving requests from
    /// other concurrent turns pending.
    pub fn cancel_for_sessions(&self, sessions: &[Uuid]) -> Vec<SecretRequestResolved> {
        if sessions.is_empty() {
            return Vec::new();
        }
        let entries = {
            let mut inner = self.lock();
            let mut cancelled = Vec::new();
            let mut kept = Vec::new();
            for entry in std::mem::take(&mut inner.pending) {
                if sessions.contains(&entry.pending.session_id) {
                    cancelled.push(entry);
                } else {
                    kept.push(entry);
                }
            }
            inner.pending = kept;
            cancelled
        };
        self.cancel_entries(entries)
    }

    fn cancel_entries(&self, entries: Vec<PendingEntry>) -> Vec<SecretRequestResolved> {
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

#[cfg(test)]
mod tests {
    use std::sync::Mutex as StdMutex;

    use tokio_util::sync::CancellationToken;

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

    fn broker() -> (Arc<SecretRequestBroker>, Arc<RecordingSink>) {
        let sink = Arc::new(RecordingSink::default());
        let broker = Arc::new(SecretRequestBroker::new(sink.clone()));
        (broker, sink)
    }

    fn validated(name: &str, reason: Option<&str>, scope: Option<&str>) -> ValidatedSecretRequest {
        validate_secret_request(name, reason, scope).expect("valid request")
    }

    async fn resolve(
        wait: SecretRequestWait,
        broker: &Arc<SecretRequestBroker>,
        cancel: &CancellationToken,
    ) -> SecretRequestOutcome {
        let id = wait.id();
        let guard = broker.guard(id);
        let (_, mut receiver) = wait.into_receiver();
        let outcome = tokio::select! {
            biased;
            _ = cancel.cancelled() => SecretRequestOutcome::Cancelled,
            received = &mut receiver => received.unwrap_or(SecretRequestOutcome::Cancelled),
        };
        drop(guard);
        outcome
    }

    #[test]
    fn validation_defaults_scope_trims_reason_and_rejects_bad_input() {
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

        let blank_reason = validate_secret_request("DEPLOY_TOKEN", Some("   "), Some("project"))
            .expect("blank reason");
        assert_eq!(blank_reason.reason, None);

        // Invalid POSIX names (T107 store rules).
        for name in ["", "lowercase", "1LEADING", "HAS-DASH", "HAS SPACE"] {
            let error = validate_secret_request(name, None, None).expect_err("bad name");
            assert!(
                error.contains("invalid secret name"),
                "name {name:?} gave {error}"
            );
        }
        // Reserved/dangerous names are refused with T107's suggestion.
        let reserved = validate_secret_request("PATH", None, None).expect_err("reserved");
        assert!(reserved.contains("reserved"), "{reserved}");
        let ld = validate_secret_request("LD_PRELOAD", None, None).expect_err("reserved prefix");
        assert!(ld.contains("reserved"), "{ld}");
        // 64 chars accepted, 65 rejected.
        let longest = format!("A{}", "B".repeat(63));
        assert!(validate_secret_request(&longest, None, None).is_ok());
        let too_long = format!("A{}", "B".repeat(64));
        assert!(validate_secret_request(&too_long, None, None).is_err());

        // Reason: one line, <= 240 chars, no control characters.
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

        // Scope is strictly project|global.
        let scope_error = validate_secret_request("DEPLOY_TOKEN", None, Some("workspace"))
            .expect_err("bad scope");
        assert!(
            scope_error.contains("scope must be \"project\" or \"global\""),
            "{scope_error}"
        );
    }

    #[test]
    fn pending_and_resolved_shapes_never_contain_a_value_field() {
        let (first_broker, sink) = broker();
        let session_id = Uuid::new_v4();
        let wait = first_broker
            .ask(
                session_id,
                "call-json".to_owned(),
                PathBuf::from("/tmp/ws"),
                validated("DEPLOY_TOKEN", Some("needed for deploy"), Some("global")),
            )
            .expect("ask");
        let pending = &sink.requested()[0];
        let value = serde_json::to_value(pending).expect("serialize pending");
        let object = value.as_object().expect("object");
        let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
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
        assert_eq!(value["name"], "DEPLOY_TOKEN");
        assert_eq!(value["reason"], "needed for deploy");
        assert_eq!(value["scope"], "global");
        assert_eq!(value["session_id"], session_id.to_string());
        assert!(!value.to_string().contains("value"));

        // No reason → the field is omitted entirely.
        let (broker2, sink2) = broker();
        broker2
            .ask(
                session_id,
                "call-no-reason".to_owned(),
                PathBuf::from("/tmp/ws"),
                validated("PLAIN_TOKEN", None, None),
            )
            .expect("ask");
        let plain = serde_json::to_value(&sink2.requested()[0]).expect("serialize");
        assert!(plain.get("reason").is_none());
        assert_eq!(plain["scope"], "project");

        let resolved = first_broker
            .complete_set(wait.id(), EnvSecretScope::Global)
            .expect("set");
        assert_eq!(resolved.id, wait.id());
        assert_eq!(resolved.status, SecretRequestResolution::Set);
        assert_eq!(resolved.name, "DEPLOY_TOKEN");
        assert_eq!(resolved.scope, EnvSecretScope::Global);
        let resolved_value = serde_json::to_value(&resolved).expect("serialize resolved");
        let mut keys: Vec<&str> = resolved_value
            .as_object()
            .expect("object")
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(keys, vec!["id", "name", "scope", "status"]);
        assert_eq!(resolved_value["status"], "set");
        assert!(first_broker.pending().is_empty());
    }

    #[tokio::test]
    async fn broker_asks_completes_set_and_routes_scope() {
        let (broker, sink) = broker();
        let session_id = Uuid::new_v4();
        let wait = broker
            .ask(
                session_id,
                "call-1".to_owned(),
                PathBuf::from("/tmp/ws"),
                validated("DEPLOY_TOKEN", Some("needed"), None),
            )
            .expect("ask");
        let id = wait.id();
        assert_eq!(broker.pending().len(), 1);
        assert_eq!(sink.requested().len(), 1);
        assert_eq!(sink.requested()[0].id, id);
        assert_eq!(sink.requested()[0].session_id, session_id);
        assert_eq!(sink.requested()[0].call_id, "call-1");
        assert_eq!(sink.requested()[0].scope, EnvSecretScope::Project);
        assert!(sink.requested()[0].created_at > 0);

        // The target carries the captured workspace root, never IPC input.
        let target = broker.target(id).expect("target");
        assert_eq!(target.pending.id, id);
        assert_eq!(target.workspace_root, PathBuf::from("/tmp/ws"));

        // The user switched the scope to global before saving.
        let resolved = broker
            .complete_set(id, EnvSecretScope::Global)
            .expect("complete set");
        assert_eq!(resolved.status, SecretRequestResolution::Set);
        assert_eq!(resolved.scope, EnvSecretScope::Global);
        assert_eq!(resolved.name, "DEPLOY_TOKEN");
        assert_eq!(sink.resolved().len(), 1);
        assert_eq!(sink.resolved()[0].status, SecretRequestResolution::Set);
        assert_eq!(sink.resolved()[0].scope, EnvSecretScope::Global);
        assert!(broker.pending().is_empty());

        // The waiting tool only learns the scope — never a secret value.
        let cancel = CancellationToken::new();
        assert_eq!(
            resolve(wait, &broker, &cancel).await,
            SecretRequestOutcome::Set {
                scope: EnvSecretScope::Global
            }
        );

        // Duplicate / unknown ids are clean stale errors and emit nothing new.
        let stale = broker
            .complete_set(id, EnvSecretScope::Project)
            .expect_err("stale");
        assert!(
            matches!(stale, SecretRequestError::NotPending(_)),
            "{stale}"
        );
        assert!(stale.to_string().contains("no longer pending"));
        assert!(matches!(
            broker.skip(Uuid::new_v4()),
            Err(SecretRequestError::NotPending(_))
        ));
        assert_eq!(sink.resolved().len(), 1);
    }

    #[tokio::test]
    async fn broker_skip_resolves_with_declined_outcome() {
        let (broker, sink) = broker();
        let wait = broker
            .ask(
                Uuid::new_v4(),
                "call-skip".to_owned(),
                PathBuf::from("/tmp/ws"),
                validated("SKIP_TOKEN", None, Some("global")),
            )
            .expect("ask");
        let id = wait.id();
        let resolved = broker.skip(id).expect("skip");
        assert_eq!(resolved.status, SecretRequestResolution::Skipped);
        assert_eq!(resolved.scope, EnvSecretScope::Global);
        assert_eq!(sink.resolved()[0].status, SecretRequestResolution::Skipped);
        assert!(broker.pending().is_empty());
        let cancel = CancellationToken::new();
        assert_eq!(
            resolve(wait, &broker, &cancel).await,
            SecretRequestOutcome::Skipped
        );
        assert!(matches!(
            broker.skip(id),
            Err(SecretRequestError::NotPending(_))
        ));
    }

    #[tokio::test]
    async fn cancel_for_sessions_clears_only_the_target_subtree() {
        let (broker, sink) = broker();
        let session_a = Uuid::new_v4();
        let session_b = Uuid::new_v4();
        let child_a = Uuid::new_v4();
        let first = broker
            .ask(
                session_a,
                "call-a".to_owned(),
                PathBuf::from("/tmp/ws"),
                validated("A_TOKEN", None, None),
            )
            .expect("ask a");
        let child = broker
            .ask(
                child_a,
                "call-child".to_owned(),
                PathBuf::from("/tmp/ws"),
                validated("CHILD_TOKEN", None, None),
            )
            .expect("ask child");
        let second = broker
            .ask(
                session_b,
                "call-b".to_owned(),
                PathBuf::from("/tmp/ws"),
                validated("B_TOKEN", None, None),
            )
            .expect("ask b");
        let first_id = first.id();
        let child_id = child.id();
        let second_id = second.id();

        // Cancel A's subtree: B stays pending.
        let cancelled = broker.cancel_for_sessions(&[session_a, child_a]);
        let mut cancelled_ids: Vec<Uuid> = cancelled.iter().map(|row| row.id).collect();
        cancelled_ids.sort();
        let mut expected = vec![first_id, child_id];
        expected.sort();
        assert_eq!(cancelled_ids, expected);
        assert!(cancelled
            .iter()
            .all(|row| row.status == SecretRequestResolution::Cancelled));
        assert_eq!(broker.pending().len(), 1);
        assert_eq!(broker.pending()[0].id, second_id);
        assert_eq!(sink.resolved().len(), 2);

        // Dropping the guard for an already-resolved request is a no-op.
        let guard = broker.guard(first_id);
        drop(guard);
        assert_eq!(sink.resolved().len(), 2);

        // cancel_all then cancels the surviving B request (shutdown path);
        // its waiting tool receives the cancelled outcome.
        let all = broker.cancel_all();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].id, second_id);
        assert_eq!(all[0].status, SecretRequestResolution::Cancelled);
        assert!(broker.pending().is_empty());
        assert!(broker.cancel_all().is_empty());
        let cancel = CancellationToken::new();
        assert_eq!(
            resolve(second, &broker, &cancel).await,
            SecretRequestOutcome::Cancelled
        );
        assert_eq!(sink.resolved().len(), 3);

        // Dropping a pending wait's guard abandons only that request.
        let third = broker
            .ask(
                session_a,
                "call-c".to_owned(),
                PathBuf::from("/tmp/ws"),
                validated("C_TOKEN", None, None),
            )
            .expect("ask c");
        let third_id = third.id();
        let guard = broker.guard(third_id);
        drop(third);
        drop(guard);
        assert!(broker.pending().is_empty());
        assert!(!broker.abandon(third_id));
        assert_eq!(sink.resolved().len(), 4);
        assert_eq!(
            sink.resolved()[3].status,
            SecretRequestResolution::Cancelled
        );
    }

    #[tokio::test]
    async fn wait_races_cancellation_and_abandons_the_pending_request() {
        let (broker, sink) = broker();
        let wait = broker
            .ask(
                Uuid::new_v4(),
                "call-cancel".to_owned(),
                PathBuf::from("/tmp/ws"),
                validated("CANCEL_TOKEN", None, None),
            )
            .expect("ask");
        let id = wait.id();
        let cancel = CancellationToken::new();
        let token = cancel.clone();
        let task_broker = Arc::clone(&broker);
        let task = tokio::spawn(async move { resolve(wait, &task_broker, &token).await });
        tokio::task::yield_now().await;
        cancel.cancel();
        let outcome = task.await.expect("join");
        assert_eq!(outcome, SecretRequestOutcome::Cancelled);
        assert!(broker.pending().is_empty());
        assert_eq!(sink.resolved().len(), 1);
        assert_eq!(sink.resolved()[0].id, id);
        assert_eq!(
            sink.resolved()[0].status,
            SecretRequestResolution::Cancelled
        );
    }

    #[tokio::test]
    async fn pending_is_ordered_and_the_queue_is_bounded() {
        let (broker, _sink) = broker();
        let mut waits = Vec::new();
        for index in 0..MAX_PENDING_SECRET_REQUESTS {
            waits.push(
                broker
                    .ask(
                        Uuid::new_v4(),
                        format!("call-{index}"),
                        PathBuf::from("/tmp/ws"),
                        validated(&format!("CAP_TOKEN_{index}"), None, None),
                    )
                    .expect("within cap"),
            );
        }
        let pending = broker.pending();
        assert_eq!(pending.len(), MAX_PENDING_SECRET_REQUESTS);
        assert_eq!(pending[0].id, waits[0].id());
        assert_eq!(
            pending[MAX_PENDING_SECRET_REQUESTS - 1].id,
            waits[MAX_PENDING_SECRET_REQUESTS - 1].id()
        );
        let overflow = broker
            .ask(
                Uuid::new_v4(),
                "call-overflow".to_owned(),
                PathBuf::from("/tmp/ws"),
                validated("CAP_TOKEN_OVERFLOW", None, None),
            )
            .expect_err("cap");
        assert!(matches!(
            overflow,
            SecretRequestError::TooManyPending(MAX_PENDING_SECRET_REQUESTS)
        ));
        assert_eq!(broker.pending().len(), MAX_PENDING_SECRET_REQUESTS);

        // The queue drains after a resolved entry frees a slot.
        let first_id = waits[0].id();
        broker
            .complete_set(first_id, EnvSecretScope::Project)
            .expect("set");
        assert!(broker
            .ask(
                Uuid::new_v4(),
                "call-after-free".to_owned(),
                PathBuf::from("/tmp/ws"),
                validated("CAP_TOKEN_AFTER", None, None),
            )
            .is_ok());
    }

    #[test]
    fn parse_helpers_are_clean() {
        let id = Uuid::new_v4();
        assert_eq!(
            parse_secret_request_id(&format!("  {id}  ")).expect("parse"),
            id
        );
        let bad = parse_secret_request_id("not-a-uuid").expect_err("bad id");
        assert!(bad.to_string().contains("invalid secret request id"));
        assert_eq!(
            parse_secret_scope(" project ").expect("project"),
            EnvSecretScope::Project
        );
        assert_eq!(
            parse_secret_scope("GLOBAL").expect("global"),
            EnvSecretScope::Global
        );
        let bad_scope = parse_secret_scope("session").expect_err("bad scope");
        assert!(bad_scope.to_string().contains("invalid secret scope"));
    }
}
