//! T43 — structured agent questions (desktop-only).
//!
//! OpenCode's agent can pause a turn to ask the user a structured question
//! (`question` tool → form → answers → turn resumes). This module is the
//! desktop host side of that flow:
//!
//! * [`QuestionPrompt`] / [`QuestionOption`] are the validated wire shape sent
//!   to the model, the Tauri event and the frontend form (the OpenCode
//!   `Question.Prompt` shape plus an optional `custom` switch; a free-form
//!   "Other…" answer is allowed by default, exactly like OpenCode's
//!   automatically added *Type your own answer* option).
//! * [`QuestionBroker`] owns the pending-question map. It is created once by
//!   [`crate::AppRuntime`] and shared with every desktop runtime build, so
//!   model/workspace rebuilds keep the same pending queue.
//! * Asking emits `question-asked` **only to the `main` webview**; answering,
//!   skipping or abandoning emits `question-resolved` with
//!   `answered` / `skipped` / `cancelled`. Events are fire-and-forget; the
//!   `pending_questions` command is the source of truth after a reload.
//!
//! Lifecycle guarantees:
//!
//! * A pending question keeps the turn blocked in the tool until the user
//!   answers, skips, or the turn is cancelled/shut down. There is no timeout.
//! * `answer_question` validates the whole answer set against the *pending*
//!   question (one answer per question, option indices in range, single vs
//!   multiple, custom allowed, non-empty). Invalid answers leave the question
//!   pending so the UI can correct them; unknown/stale/duplicate ids are a
//!   clean error (`NotPending`).
//! * `skip_question` resolves the tool with a normal, model-facing "user
//!   declined" result (the turn continues; it does not error).
//! * `AppRuntime::cancel_turn`, lifecycle transitions and shutdown drain the
//!   queue with a `cancelled` outcome. The `question` tool additionally holds
//!   a drop guard, so a runner future dropped mid-wait (cancellation) still
//!   removes its pending entry and emits `question-resolved(cancelled)`.
//!
//! The tool is registered on desktop runtimes only (like the T38 browser
//! tools); the CLI/TUI `Runtime::build` never adds it.

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};

use opencode_core::now_millis;
use opencode_integrations::mcp::{McpForm, McpFormOrigin};

mod mcp;
pub(crate) use mcp::DesktopMcpForms;
use opencode_tui::questions::has_forbidden_control;
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;
use uuid::Uuid;

/// Tauri event emitted to the `main` webview when a question is pending.
pub const QUESTION_ASKED_EVENT: &str = "question-asked";
/// Tauri event emitted to the `main` webview when a pending question clears.
pub const QUESTION_RESOLVED_EVENT: &str = "question-resolved";

/// Hard bounds on model-supplied questions. Every bound is validated before a
/// pending question is created (and mirrored in the tool's JSON schema).
pub const MAX_QUESTIONS: usize = 8;
/// Maximum characters (Unicode scalar values) of one question body.
pub const MAX_QUESTION_CHARS: usize = 500;
/// Maximum characters of an optional question header label (OpenCode: 30).
pub const MAX_HEADER_CHARS: usize = 30;
/// Maximum options per question.
pub const MAX_OPTIONS: usize = 8;
/// Maximum characters of one option label.
pub const MAX_OPTION_LABEL_CHARS: usize = 80;
/// Maximum characters of one optional option description.
pub const MAX_OPTION_DESCRIPTION_CHARS: usize = 200;
/// Maximum characters of a free-form "Other…" answer.
pub const MAX_CUSTOM_ANSWER_CHARS: usize = 500;
/// Maximum simultaneously pending questions (a turn can issue several calls in
/// one batch; the UI shows them one at a time).
pub const MAX_PENDING: usize = 8;

fn default_custom() -> bool {
    true
}

/// One selectable option of a question.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionOption {
    /// Display text (1–80 chars, non-empty, single line).
    pub label: String,
    /// Optional explanation of the choice (≤ 200 chars).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// One question shown to the user. Matches OpenCode's `Question.Prompt` shape
/// (`question`, `header`, `options`, `multiple`) and adds an optional `custom`
/// flag (default `true`) controlling the free-form "Other…" answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionPrompt {
    /// Complete question text (1–500 chars; newlines allowed).
    pub question: String,
    /// Very short label (≤ 30 chars).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    /// Available choices (0–8; a question with no options requires custom).
    #[serde(default)]
    pub options: Vec<QuestionOption>,
    /// Allow selecting more than one option (default `false` = radio).
    #[serde(default)]
    pub multiple: bool,
    /// Allow a free-form "Other…" answer (default `true`).
    #[serde(default = "default_custom")]
    pub custom: bool,
}

/// One answer submitted by the user, keyed by 0-based option indices.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionAnswerInput {
    /// Selected option indices (0-based; unique; at most one unless `multiple`).
    #[serde(default)]
    pub selected: Vec<usize>,
    /// Free-form "Other…" text (trimmed; `None`/blank = no custom answer).
    #[serde(default)]
    pub custom: Option<String>,
}

/// Validated answer for one question: the selected option labels and the
/// optional custom text. This is what the tool returns to the model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnswerValue {
    pub selected: Vec<usize>,
    pub labels: Vec<String>,
    pub custom: Option<String>,
}

/// A pending question as exposed to the frontend (`pending_questions`, the
/// `question-asked` event) and used by the tool's drop guard.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingQuestion {
    pub id: Uuid,
    /// Session that asked (for an Explore subagent this is the child session).
    pub session_id: Uuid,
    /// Tool call id that is waiting for the answer.
    pub call_id: String,
    /// A trusted tool binding. Only the native MCP handler can set this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp: Option<McpFormOrigin>,
    pub questions: Vec<QuestionPrompt>,
    /// Unix epoch milliseconds (`opencode_core::now_millis`).
    pub created_at: i64,
}

/// Why a pending question was cleared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuestionResolution {
    /// The user submitted a valid answer set; the tool resumes with it.
    Answered,
    /// The user chose Skip; the tool resumes with a "declined" result.
    Skipped,
    /// The turn was cancelled, the app shut down or the tool future dropped.
    Cancelled,
}

/// Payload of the `question-resolved` event and return value of
/// `answer_question` / `skip_question`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionResolved {
    pub id: Uuid,
    pub status: QuestionResolution,
}

/// Typed question protocol errors. Every variant renders as a clean, actionable
/// string through `Display`; Tauri commands map them to `String`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuestionError {
    InvalidId(String, String),
    NotPending(Uuid),
    InvalidAnswer(String),
    TooManyPending(usize),
}

impl fmt::Display for QuestionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            QuestionError::InvalidId(raw, reason) => {
                write!(formatter, "invalid question id `{raw}`: {reason}")
            }
            QuestionError::NotPending(id) => write!(
                formatter,
                "question `{id}` is no longer pending (it may have been answered, skipped, or cancelled)"
            ),
            QuestionError::InvalidAnswer(reason) => write!(formatter, "invalid answer: {reason}"),
            QuestionError::TooManyPending(max) => {
                write!(formatter, "too many pending questions (at most {max} at once)")
            }
        }
    }
}

impl std::error::Error for QuestionError {}

/// Parse a question id argument or return a clean user-facing error.
pub fn parse_question_id(raw: &str) -> Result<Uuid, QuestionError> {
    let trimmed = raw.trim();
    Uuid::parse_str(trimmed)
        .map_err(|error| QuestionError::InvalidId(raw.to_owned(), error.to_string()))
}

/// Trim and bound one model-supplied text field.
fn clean_text(raw: &str, field: &str, max: usize, multiline: bool) -> Result<String, String> {
    if has_forbidden_control(raw, multiline) {
        return Err(format!(
            "{field} must not contain control characters or invisible formatting"
        ));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(format!("{field} must not be empty"));
    }
    let chars = trimmed.chars().count();
    if chars > max {
        return Err(format!(
            "{field} must be at most {max} characters (got {chars})"
        ));
    }
    Ok(trimmed.to_owned())
}

/// Trim and bound an optional field; a blank value becomes `None`.
fn clean_optional_text(
    raw: Option<&str>,
    field: &str,
    max: usize,
    multiline: bool,
) -> Result<Option<String>, String> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    if has_forbidden_control(raw, multiline) {
        return Err(format!(
            "{field} must not contain control characters or invisible formatting"
        ));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let chars = trimmed.chars().count();
    if chars > max {
        return Err(format!(
            "{field} must be at most {max} characters (got {chars})"
        ));
    }
    Ok(Some(trimmed.to_owned()))
}

/// Validate and normalize model-supplied questions. Returns clean, trimmed
/// prompts ready to persist in a pending question; the input order is kept.
pub fn validate_questions(raw: &[QuestionPrompt]) -> Result<Vec<QuestionPrompt>, String> {
    if raw.is_empty() {
        return Err("questions must contain at least one question".to_owned());
    }
    if raw.len() > MAX_QUESTIONS {
        return Err(format!(
            "questions must contain at most {MAX_QUESTIONS} questions (got {})",
            raw.len()
        ));
    }
    let mut out = Vec::with_capacity(raw.len());
    for (index, item) in raw.iter().enumerate() {
        let prefix = format!("questions[{index}]");
        let question = clean_text(
            &item.question,
            &format!("{prefix}.question"),
            MAX_QUESTION_CHARS,
            true,
        )?;
        let header = clean_optional_text(
            item.header.as_deref(),
            &format!("{prefix}.header"),
            MAX_HEADER_CHARS,
            false,
        )?;
        if item.options.len() > MAX_OPTIONS {
            return Err(format!(
                "{prefix}.options must contain at most {MAX_OPTIONS} options (got {})",
                item.options.len()
            ));
        }
        let mut options: Vec<QuestionOption> = Vec::with_capacity(item.options.len());
        let mut labels: Vec<String> = Vec::with_capacity(item.options.len());
        for (option_index, option) in item.options.iter().enumerate() {
            let option_prefix = format!("{prefix}.options[{option_index}]");
            let label = clean_text(
                &option.label,
                &format!("{option_prefix}.label"),
                MAX_OPTION_LABEL_CHARS,
                false,
            )?;
            if labels.contains(&label) {
                return Err(format!(
                    "{option_prefix}.label duplicates another option label (`{label}`)"
                ));
            }
            let description = clean_optional_text(
                option.description.as_deref(),
                &format!("{option_prefix}.description"),
                MAX_OPTION_DESCRIPTION_CHARS,
                false,
            )?;
            labels.push(label.clone());
            options.push(QuestionOption { label, description });
        }
        if !item.custom && options.is_empty() {
            return Err(format!(
                "{prefix} must provide at least one option when `custom` is false"
            ));
        }
        out.push(QuestionPrompt {
            question,
            header,
            options,
            multiple: item.multiple,
            custom: item.custom,
        });
    }
    Ok(out)
}

/// Validate a user-submitted answer set against the pending questions.
///
/// Rules: exactly one answer per question; option indices in range, unique,
/// and at most one for a single-select question; custom text only when
/// `custom` is enabled and within the length/control bounds; every question
/// must be answered either by at least one selected option or non-empty custom
/// text; a single-select question accepts either an option *or* custom text,
/// never both. Multi-select questions accept any combination.
pub fn validate_answers(
    questions: &[QuestionPrompt],
    answers: &[QuestionAnswerInput],
) -> Result<Vec<AnswerValue>, String> {
    if answers.len() != questions.len() {
        return Err(format!(
            "expected {} answer(s) (one per question), got {}",
            questions.len(),
            answers.len()
        ));
    }
    let mut out = Vec::with_capacity(answers.len());
    for (index, (question, answer)) in questions.iter().zip(answers.iter()).enumerate() {
        let prefix = format!("answers[{index}]");
        let mut selected: Vec<usize> = Vec::with_capacity(answer.selected.len());
        for &choice in &answer.selected {
            if choice >= question.options.len() {
                return Err(format!(
                    "{prefix}.selected contains option index {choice}, but question {} has {} option(s) (0-based indices)",
                    index + 1,
                    question.options.len()
                ));
            }
            if selected.contains(&choice) {
                return Err(format!(
                    "{prefix}.selected selects option index {choice} more than once"
                ));
            }
            selected.push(choice);
        }
        if selected.len() > 1 && !question.multiple {
            return Err(format!(
                "{prefix} selects {} options, but question {} is single-select",
                selected.len(),
                index + 1
            ));
        }
        let custom = clean_optional_text(
            answer.custom.as_deref(),
            &format!("{prefix}.custom"),
            MAX_CUSTOM_ANSWER_CHARS,
            true,
        )?;
        if custom.is_some() && !question.custom {
            return Err(format!(
                "{prefix}.custom is not allowed: question {} does not accept a free-form answer",
                index + 1
            ));
        }
        if selected.is_empty() && custom.is_none() {
            return Err(format!(
                "{prefix} is unanswered: question {} requires an option or a custom answer",
                index + 1
            ));
        }
        if !question.multiple && !selected.is_empty() && custom.is_some() {
            return Err(format!(
                "{prefix} is ambiguous: single-select question {} accepts either one option or a custom answer, not both",
                index + 1
            ));
        }
        let labels = selected
            .iter()
            .filter_map(|&choice| {
                question
                    .options
                    .get(choice)
                    .map(|option| option.label.clone())
            })
            .collect();
        out.push(AnswerValue {
            selected,
            labels,
            custom,
        });
    }
    Ok(out)
}

/// The outcome delivered to the waiting `question` tool through its oneshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuestionOutcome {
    /// The user answered every question.
    Answered(Vec<AnswerValue>),
    /// The user skipped the form; the tool returns a model-facing decline.
    Skipped,
    /// The turn was cancelled / the app shut down.
    Cancelled,
}

/// Destination for question lifecycle events. Production wires
/// [`TauriQuestionSink`] (main webview only); tests record events in memory.
pub trait QuestionEventSink: Send + Sync {
    fn asked(&self, pending: &PendingQuestion);
    fn resolved(&self, resolved: &QuestionResolved);
}

/// Emits `question-asked` / `question-resolved` only to the `main` webview.
///
/// `AppHandle::emit` would broadcast to every webview, including the in-app
/// browser child page; the page must never receive app events (same rule as
/// the T38 browser-state emitter).
pub struct TauriQuestionSink<R: tauri::Runtime = tauri::Wry> {
    app: tauri::AppHandle<R>,
}

impl<R: tauri::Runtime> TauriQuestionSink<R> {
    pub fn new(app: tauri::AppHandle<R>) -> Self {
        Self { app }
    }
}

impl<R: tauri::Runtime> QuestionEventSink for TauriQuestionSink<R> {
    fn asked(&self, pending: &PendingQuestion) {
        use tauri::Emitter;
        if let Err(error) = self.app.emit_to(
            tauri::EventTarget::webview("main"),
            QUESTION_ASKED_EVENT,
            pending,
        ) {
            tracing::warn!(%error, "failed to emit question-asked to the desktop frontend");
        }
    }

    fn resolved(&self, resolved: &QuestionResolved) {
        use tauri::Emitter;
        if let Err(error) = self.app.emit_to(
            tauri::EventTarget::webview("main"),
            QUESTION_RESOLVED_EVENT,
            resolved,
        ) {
            tracing::warn!(%error, "failed to emit question-resolved to the desktop frontend");
        }
    }
}

/// Fallback sink used when an [`AppRuntime`](crate::AppRuntime) is started
/// without a Tauri app handle (tests, embedders). Pending questions still work
/// through the broker/commands; only the event notifications are debug-logged.
pub struct NullQuestionSink;

impl QuestionEventSink for NullQuestionSink {
    fn asked(&self, pending: &PendingQuestion) {
        tracing::debug!(question = %pending.id, "question asked (no event sink attached)");
    }

    fn resolved(&self, resolved: &QuestionResolved) {
        tracing::debug!(
            question = %resolved.id,
            status = ?resolved.status,
            "question resolved (no event sink attached)"
        );
    }
}

/// Companion payload for an ordinary question. The MCP origin, tool call ID
/// and any other desktop-only fields are deliberately absent.
#[derive(Clone, Serialize)]
pub struct PairedQuestion {
    pub id: Uuid,
    pub session_id: Uuid,
    pub created_at: i64,
    pub questions: Vec<QuestionPrompt>,
}

struct PairedSource {
    cancel: tokio_util::sync::CancellationToken,
    // Bound once, only when actually offered by the displayed turn.
    turn: Option<Uuid>,
}

struct PendingEntry {
    paired: Option<PairedSource>,
    // Private validation contract, never sent across IPC.
    form: Option<Arc<McpForm>>,
    _wait: crate::activity::Lease,
    pending: PendingQuestion,
    responder: Option<oneshot::Sender<QuestionOutcome>>,
}

#[derive(Default)]
struct BrokerInner {
    pending: Vec<PendingEntry>,
}

/// Shared pending-question queue and answer router.
///
/// One broker is owned by [`crate::AppRuntime`] and handed to every desktop
/// runtime build (`build_runtime` registers one `question` tool against it).
/// The internal lock is a `std::sync::Mutex` held only for short bookkeeping;
/// event emission and oneshot delivery happen after it is released.
pub struct QuestionBroker {
    activity: crate::activity::Activity,
    sink: Arc<dyn QuestionEventSink>,
    inner: Mutex<BrokerInner>,
}

impl fmt::Debug for QuestionBroker {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("QuestionBroker")
            .field("pending", &self.pending().len())
            .finish()
    }
}

/// One pending question that has been announced. The waiting tool takes the
/// oneshot receiver plus a [`PendingGuard`] and races them against the turn's
/// cancellation token; dropping either abandons the pending entry.
pub struct QuestionWait {
    id: Uuid,
    receiver: oneshot::Receiver<QuestionOutcome>,
}

impl QuestionWait {
    /// The pending question id (also emitted in `question-asked`).
    pub fn id(&self) -> Uuid {
        self.id
    }

    /// Split into the id and the oneshot receiver that resolves with the user's
    /// outcome. Pair it with [`QuestionBroker::guard`] so a dropped future
    /// cleans up the pending entry.
    pub fn into_receiver(self) -> (Uuid, oneshot::Receiver<QuestionOutcome>) {
        (self.id, self.receiver)
    }
}

/// Drop guard: removes the pending question if it is still there and emits a
/// `cancelled` resolution. This is what makes runner cancellation / future
/// drops clean even when no explicit cleanup code runs.
pub struct PendingGuard {
    broker: Arc<QuestionBroker>,
    id: Uuid,
}

impl Drop for PendingGuard {
    fn drop(&mut self) {
        self.broker.abandon(self.id);
    }
}

impl QuestionBroker {
    /// Create a broker that emits its lifecycle events through `sink`.
    pub fn new(sink: Arc<dyn QuestionEventSink>) -> Self {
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

    /// Drop guard for one pending question: when dropped, removes the entry if
    /// it is still pending and emits `question-resolved(cancelled)`. The
    /// `question` tool keeps this alive across its wait so a runner dropping
    /// the tool future (turn cancellation) can never leave a stuck question.
    pub fn guard(self: &Arc<Self>, id: Uuid) -> PendingGuard {
        PendingGuard {
            broker: Arc::clone(self),
            id,
        }
    }

    /// Every pending question, oldest first. This is the authoritative answer
    /// for the `pending_questions` command (reload / reconnect recovery).
    pub fn pending(&self) -> Vec<PendingQuestion> {
        self.lock()
            .pending
            .iter()
            .map(|entry| entry.pending.clone())
            .collect()
    }

    /// Announce one validated question set and return its awaitable handle.
    /// Emits `question-asked` before returning.
    pub fn ask(
        self: &Arc<Self>,
        session_id: Uuid,
        call_id: String,
        questions: Vec<QuestionPrompt>,
    ) -> Result<QuestionWait, QuestionError> {
        self.begin(session_id, call_id, questions, None)
    }

    fn begin(
        self: &Arc<Self>,
        session_id: Uuid,
        call_id: String,
        questions: Vec<QuestionPrompt>,
        form: Option<Arc<McpForm>>,
    ) -> Result<QuestionWait, QuestionError> {
        self.enqueue(session_id, call_id, questions, form, None)
    }

    /// Only the live question tool may register a companion-eligible request.
    /// Direct callers and MCP forms remain desktop-only.
    pub(crate) fn ask_tool(
        self: &Arc<Self>,
        ctx: &opencode_core::tool::ToolContext,
        questions: Vec<QuestionPrompt>,
    ) -> Result<QuestionWait, QuestionError> {
        self.enqueue(
            ctx.session_id,
            ctx.call_id.clone(),
            questions,
            None,
            Some(PairedSource {
                cancel: ctx.cancel.clone(),
                turn: None,
            }),
        )
    }

    pub(crate) fn has_tool_question(&self, session_id: Uuid) -> bool {
        self.lock()
            .pending
            .iter()
            .any(|entry| entry.pending.session_id == session_id && entry.paired.is_some())
    }

    /// Only the oldest question in this chat is eligible. A reply cannot
    /// register a new offer or transfer one to a later turn.
    pub(crate) fn paired_question(
        &self,
        session_id: Uuid,
        turn: Uuid,
        reply: Option<(Uuid, i64)>,
    ) -> Option<PairedQuestion> {
        let mut inner = self.lock();
        let entry = inner
            .pending
            .iter_mut()
            .find(|entry| entry.pending.session_id == session_id)?;
        let prompt = &entry.pending;
        let source = entry.paired.as_mut()?;
        if entry.form.is_some()
            || prompt.mcp.is_some()
            || source.cancel.is_cancelled()
            || entry
                .responder
                .as_ref()
                .is_none_or(|sender| sender.is_closed())
        {
            return None;
        }
        if let Some(receipt) = reply {
            if receipt != (prompt.id, prompt.created_at) || source.turn != Some(turn) {
                return None;
            }
        } else if *source.turn.get_or_insert(turn) != turn {
            return None;
        }
        Some(PairedQuestion {
            id: prompt.id,
            session_id,
            created_at: prompt.created_at,
            questions: prompt.questions.clone(),
        })
    }

    fn enqueue(
        self: &Arc<Self>,
        session_id: Uuid,
        call_id: String,
        questions: Vec<QuestionPrompt>,
        form: Option<Arc<McpForm>>,
        paired: Option<PairedSource>,
    ) -> Result<QuestionWait, QuestionError> {
        if questions.is_empty() {
            return Err(QuestionError::InvalidAnswer(
                "a question set must contain at least one question".to_owned(),
            ));
        }
        // The broker also accepts direct callers. Check all display
        // fields before publishing a form or resolving labels by index.
        let questions = validate_questions(&questions).map_err(QuestionError::InvalidAnswer)?;
        let mut inner = self.lock();
        if inner.pending.len() >= MAX_PENDING {
            return Err(QuestionError::TooManyPending(MAX_PENDING));
        }
        let id = Uuid::new_v4();
        let pending = PendingQuestion {
            id,
            session_id,
            call_id,
            mcp: form.as_ref().map(|form| form.origin.clone()),
            questions,
            created_at: now_millis(),
        };
        let (sender, receiver) = oneshot::channel();
        inner.pending.push(PendingEntry {
            paired,
            // Bind the pause to the queue entry before publishing the ID.
            // An answer may race the notification after this lock is released.
            form,
            _wait: self.activity.wait(session_id),
            pending: pending.clone(),
            responder: Some(sender),
        });
        drop(inner);
        self.sink.asked(&pending);
        Ok(QuestionWait { id, receiver })
    }

    /// Apply a user-submitted answer set to the pending question `id`.
    ///
    /// Invalid answers return [`QuestionError::InvalidAnswer`] and leave the
    /// question pending. Unknown / already-resolved ids return
    /// [`QuestionError::NotPending`]. On success the waiting tool is resumed,
    /// `question-resolved(answered)` is emitted and the resolution is returned.
    pub fn answer(
        &self,
        id: Uuid,
        answers: &[QuestionAnswerInput],
    ) -> Result<QuestionResolved, QuestionError> {
        let entry = {
            let mut inner = self.lock();
            let Some(index) = inner
                .pending
                .iter()
                .position(|entry| entry.pending.id == id)
            else {
                return Err(QuestionError::NotPending(id));
            };
            let validated = validate_answers(&inner.pending[index].pending.questions, answers)
                .map_err(QuestionError::InvalidAnswer)?;
            if let Some(form) = &inner.pending[index].form {
                form.validate(&mcp::answers(&validated))
                    .map_err(|reason| QuestionError::InvalidAnswer(reason.to_owned()))?;
            }
            let entry = inner.pending.remove(index);
            (entry, validated)
        };
        let (entry, validated) = entry;
        self.resolve_delivery(
            entry,
            QuestionOutcome::Answered(validated),
            QuestionResolution::Answered,
        )
    }

    /// Skip the pending question `id`: the tool resumes with a normal,
    /// model-facing "user declined" result and the turn continues.
    pub fn skip(&self, id: Uuid) -> Result<QuestionResolved, QuestionError> {
        let entry = {
            let mut inner = self.lock();
            let Some(index) = inner
                .pending
                .iter()
                .position(|entry| entry.pending.id == id)
            else {
                return Err(QuestionError::NotPending(id));
            };
            inner.pending.remove(index)
        };
        self.resolve_delivery(entry, QuestionOutcome::Skipped, QuestionResolution::Skipped)
    }

    fn resolve_delivery(
        &self,
        entry: PendingEntry,
        outcome: QuestionOutcome,
        status: QuestionResolution,
    ) -> Result<QuestionResolved, QuestionError> {
        let id = entry.pending.id;
        let delivered = match entry.responder {
            Some(sender) => sender.send(outcome).is_ok(),
            None => false,
        };
        if delivered {
            let resolved = QuestionResolved { id, status };
            self.sink.resolved(&resolved);
            Ok(resolved)
        } else {
            // The waiting tool was already dropped (turn cancelled between
            // removing the entry and delivering the outcome). Report it stale
            // and make sure listeners still clear the dock.
            self.sink.resolved(&QuestionResolved {
                id,
                status: QuestionResolution::Cancelled,
            });
            Err(QuestionError::NotPending(id))
        }
    }

    /// Remove a pending question without delivering a user answer (tool future
    /// dropped / runner cancellation). Emits `question-resolved(cancelled)`
    /// only when an entry was actually removed. Idempotent and lock-safe.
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
            let _ = sender.send(QuestionOutcome::Cancelled);
        }
        self.sink.resolved(&QuestionResolved {
            id,
            status: QuestionResolution::Cancelled,
        });
        true
    }

    /// Drain every pending question with a `cancelled` outcome (Stop, turn
    /// transitions, app shutdown). Returns the resolutions oldest first.
    /// T70: cancel only the pending questions asked by `sessions` (a running
    /// turn's root session + its subagent children), leaving questions from
    /// other concurrent turns pending. Used by `cancel_turn`/displayed-turn
    /// transitions so stopping one session never clears another's dock.
    pub fn cancel_for_sessions(&self, sessions: &[Uuid]) -> Vec<QuestionResolved> {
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
        let mut resolutions = Vec::with_capacity(entries.len());
        for entry in entries {
            let id = entry.pending.id;
            if let Some(sender) = entry.responder {
                let _ = sender.send(QuestionOutcome::Cancelled);
            }
            let resolved = QuestionResolved {
                id,
                status: QuestionResolution::Cancelled,
            };
            self.sink.resolved(&resolved);
            resolutions.push(resolved);
        }
        resolutions
    }

    pub fn cancel_all(&self) -> Vec<QuestionResolved> {
        let entries = {
            let mut inner = self.lock();
            std::mem::take(&mut inner.pending)
        };
        let mut resolutions = Vec::with_capacity(entries.len());
        for entry in entries {
            let id = entry.pending.id;
            if let Some(sender) = entry.responder {
                let _ = sender.send(QuestionOutcome::Cancelled);
            }
            let resolved = QuestionResolved {
                id,
                status: QuestionResolution::Cancelled,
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

    /// Mirrors what the `question` tool does: keep a guard alive while racing
    /// the oneshot receiver against cancellation, then drop the guard.
    async fn resolve(
        wait: QuestionWait,
        broker: &Arc<QuestionBroker>,
        cancel: &CancellationToken,
    ) -> QuestionOutcome {
        let id = wait.id();
        let guard = broker.guard(id);
        let (_, mut receiver) = wait.into_receiver();
        let outcome = tokio::select! {
            biased;
            _ = cancel.cancelled() => QuestionOutcome::Cancelled,
            received = &mut receiver => received.unwrap_or(QuestionOutcome::Cancelled),
        };
        drop(guard);
        outcome
    }

    #[derive(Default)]
    struct RecordingSink {
        asked: StdMutex<Vec<PendingQuestion>>,
        resolved: StdMutex<Vec<QuestionResolved>>,
    }

    impl RecordingSink {
        fn asked(&self) -> Vec<PendingQuestion> {
            match self.asked.lock() {
                Ok(guard) => guard.clone(),
                Err(poisoned) => poisoned.into_inner().clone(),
            }
        }

        fn resolved(&self) -> Vec<QuestionResolved> {
            match self.resolved.lock() {
                Ok(guard) => guard.clone(),
                Err(poisoned) => poisoned.into_inner().clone(),
            }
        }
    }

    impl QuestionEventSink for RecordingSink {
        fn asked(&self, pending: &PendingQuestion) {
            if let Ok(mut guard) = self.asked.lock() {
                guard.push(pending.clone());
            }
        }

        fn resolved(&self, resolved: &QuestionResolved) {
            if let Ok(mut guard) = self.resolved.lock() {
                guard.push(resolved.clone());
            }
        }
    }

    fn prompt(question: &str) -> QuestionPrompt {
        QuestionPrompt {
            question: question.to_owned(),
            header: None,
            options: vec![
                QuestionOption {
                    label: "Alpha".to_owned(),
                    description: Some("First".to_owned()),
                },
                QuestionOption {
                    label: "Beta".to_owned(),
                    description: None,
                },
                QuestionOption {
                    label: "Gamma".to_owned(),
                    description: None,
                },
            ],
            multiple: false,
            custom: true,
        }
    }

    #[test]
    fn paired_question_requires_an_ordinary_live_tool_offer_for_the_same_turn() {
        let (broker, _) = broker();
        let session = Uuid::new_v4();
        let turn = Uuid::new_v4();
        let desktop = broker
            .ask(session, "internal".into(), vec![prompt("Internal")])
            .unwrap();
        let form=Arc::new(McpForm::from_request(McpFormOrigin{
            server:"docs".into(),tool:"lookup".into(),transport:opencode_integrations::mcp::McpTransport::Stdio
        },&serde_json::json!({"message":"Continue?", "requestedSchema":{"type":"object","properties":{}}})).unwrap());
        let mcp = broker
            .begin(
                session,
                "mcp".to_owned(),
                vec![prompt("Desktop form")],
                Some(form),
            )
            .unwrap();
        let cancel = CancellationToken::new();
        let live = broker
            .enqueue(
                session,
                "ordinary".into(),
                vec![prompt("Ordinary")],
                None,
                Some(PairedSource {
                    cancel: cancel.clone(),
                    turn: None,
                }),
            )
            .unwrap();
        assert!(broker.paired_question(session, turn, None).is_none());
        assert!(broker.abandon(desktop.id()));
        assert!(broker.paired_question(session, turn, None).is_none());
        assert!(broker.abandon(mcp.id()));
        let expected = broker.pending().remove(0);
        let receipt = Some((live.id(), expected.created_at));
        // No submission before an actual offer, even with the right id.
        assert!(broker.paired_question(session, turn, receipt).is_none());
        assert!(broker.paired_question(Uuid::new_v4(), turn, None).is_none());
        let shown = broker.paired_question(session, turn, None).unwrap();
        assert_eq!(shown.id, live.id());
        assert_eq!(shown.questions, expected.questions);
        assert!(broker
            .paired_question(session, Uuid::new_v4(), None)
            .is_none());
        assert!(broker
            .paired_question(session, Uuid::new_v4(), receipt)
            .is_none());
        assert!(broker.paired_question(session, turn, receipt).is_some());
        cancel.cancel();
        assert!(broker.paired_question(session, turn, receipt).is_none());
        assert!(broker.paired_question(session, turn, None).is_none());
        assert!(broker.abandon(live.id()));
    }

    fn broker() -> (Arc<QuestionBroker>, Arc<RecordingSink>) {
        let sink = Arc::new(RecordingSink::default());
        let broker = Arc::new(QuestionBroker::new(sink.clone()));
        (broker, sink)
    }

    #[test]
    fn schema_bounds_are_enforced_with_clean_messages() {
        assert_eq!(
            validate_questions(&[]).expect_err("empty"),
            "questions must contain at least one question"
        );
        let too_many = vec![prompt("q"); MAX_QUESTIONS + 1];
        assert!(validate_questions(&too_many)
            .expect_err("too many")
            .contains("at most 8 questions"));

        let mut empty_question = prompt("  ");
        empty_question.options = vec![];
        assert_eq!(
            validate_questions(&[empty_question]).expect_err("empty question"),
            "questions[0].question must not be empty"
        );

        let long_question = prompt(&"x".repeat(MAX_QUESTION_CHARS + 1));
        assert!(validate_questions(&[long_question])
            .expect_err("long question")
            .contains("at most 500 characters"));

        let mut control_question = prompt("line one\nbad\u{0007}bell");
        control_question.options = vec![];
        let error = validate_questions(&[control_question]).expect_err("control");
        assert!(error.contains("control characters"), "{error}");

        let mut header = prompt("Pick one");
        header.header = Some("x".repeat(MAX_HEADER_CHARS + 1));
        assert!(validate_questions(&[header])
            .expect_err("long header")
            .contains("questions[0].header must be at most 30 characters"));

        let mut too_many_options = prompt("Pick one");
        too_many_options.options = (0..MAX_OPTIONS + 1)
            .map(|index| QuestionOption {
                label: format!("Option {index}"),
                description: None,
            })
            .collect();
        assert!(validate_questions(&[too_many_options])
            .expect_err("too many options")
            .contains("at most 8 options"));

        let mut empty_label = prompt("Pick one");
        empty_label.options = vec![QuestionOption {
            label: "  ".to_owned(),
            description: None,
        }];
        assert_eq!(
            validate_questions(&[empty_label]).expect_err("empty label"),
            "questions[0].options[0].label must not be empty"
        );

        let mut control_label = prompt("Pick one");
        control_label.options = vec![QuestionOption {
            label: "bad\u{0000}".to_owned(),
            description: None,
        }];
        assert!(validate_questions(&[control_label])
            .expect_err("control label")
            .contains("must not contain control characters"));

        let mut long_description = prompt("Pick one");
        long_description.options[0].description =
            Some("d".repeat(MAX_OPTION_DESCRIPTION_CHARS + 1));
        assert!(validate_questions(&[long_description])
            .expect_err("long description")
            .contains("at most 200 characters"));

        let mut duplicate = prompt("Pick one");
        duplicate.options[1].label = " Alpha ".to_owned();
        assert!(validate_questions(&[duplicate])
            .expect_err("duplicate label")
            .contains("duplicates another option label"));

        let mut no_custom = prompt("Pick one");
        no_custom.custom = false;
        no_custom.options = vec![];
        assert!(validate_questions(&[no_custom])
            .expect_err("no custom")
            .contains("at least one option when `custom` is false"));

        // A custom-only question with `custom: true` (the default) is valid.
        let mut custom_only = prompt("What is your name?");
        custom_only.options = vec![];
        let normalized = validate_questions(&[custom_only]).expect("custom-only question");
        assert!(normalized[0].options.is_empty());
        assert!(normalized[0].custom);

        // Normalization trims text and turns blank optional fields into None.
        let mut padded = prompt("  Pick one  ");
        padded.header = Some("  Pick  ".to_owned());
        padded.options[0].description = Some("   ".to_owned());
        padded.options[0].label = "  Alpha  ".to_owned();
        let normalized = validate_questions(&[padded]).expect("padded");
        assert_eq!(normalized[0].question, "Pick one");
        assert_eq!(normalized[0].header.as_deref(), Some("Pick"));
        assert_eq!(normalized[0].options[0].label, "Alpha");
        assert_eq!(normalized[0].options[0].description, None);
    }

    #[test]
    fn answers_validate_indices_shape_and_non_empty_rules() {
        let single = prompt("Pick one");
        let multi = QuestionPrompt {
            multiple: true,
            ..prompt("Pick many")
        };
        let questions = vec![single.clone(), multi.clone()];

        let answers = validate_answers(
            &questions,
            &[
                QuestionAnswerInput {
                    selected: vec![1],
                    custom: None,
                },
                QuestionAnswerInput {
                    selected: vec![0, 2],
                    custom: Some("  something else  ".to_owned()),
                },
            ],
        )
        .expect("valid answers");
        assert_eq!(answers[0].labels, vec!["Beta".to_owned()]);
        assert_eq!(answers[0].custom, None);
        assert_eq!(answers[1].selected, vec![0, 2]);
        assert_eq!(
            answers[1].labels,
            vec!["Alpha".to_owned(), "Gamma".to_owned()]
        );
        assert_eq!(answers[1].custom.as_deref(), Some("something else"));

        // Count mismatch.
        assert!(validate_answers(&questions, &[])
            .expect_err("missing")
            .contains("expected 2 answer(s)"));
        assert!(
            validate_answers(&questions, &[QuestionAnswerInput::default()])
                .expect_err("count")
                .contains("got 1")
        );

        // Unanswered.
        assert!(validate_answers(
            &questions,
            &[
                QuestionAnswerInput::default(),
                QuestionAnswerInput::default()
            ]
        )
        .expect_err("unanswered")
        .contains("answers[0] is unanswered"));

        // Out of range.
        assert!(validate_answers(
            &questions,
            &[
                QuestionAnswerInput {
                    selected: vec![3],
                    custom: None,
                },
                QuestionAnswerInput {
                    selected: vec![0],
                    custom: None,
                },
            ]
        )
        .expect_err("range")
        .contains("option index 3"));

        // Duplicate index.
        assert!(validate_answers(
            &questions,
            &[
                QuestionAnswerInput {
                    selected: vec![1],
                    custom: None,
                },
                QuestionAnswerInput {
                    selected: vec![0, 0],
                    custom: None,
                },
            ]
        )
        .expect_err("duplicate")
        .contains("more than once"));

        // Single-select cannot take two options.
        assert!(validate_answers(
            &questions,
            &[
                QuestionAnswerInput {
                    selected: vec![0, 1],
                    custom: None,
                },
                QuestionAnswerInput {
                    selected: vec![0],
                    custom: None,
                },
            ]
        )
        .expect_err("single")
        .contains("single-select"));

        // Single-select cannot combine option and custom.
        assert!(validate_answers(
            &questions,
            &[
                QuestionAnswerInput {
                    selected: vec![0],
                    custom: Some("other".to_owned()),
                },
                QuestionAnswerInput {
                    selected: vec![0],
                    custom: None,
                },
            ]
        )
        .expect_err("ambiguous")
        .contains("either one option or a custom answer"));

        // Custom text alone is a valid single-select answer.
        let custom_only = validate_answers(
            &questions,
            &[
                QuestionAnswerInput {
                    selected: vec![],
                    custom: Some("Delta".to_owned()),
                },
                QuestionAnswerInput {
                    selected: vec![],
                    custom: Some("Epsilon".to_owned()),
                },
            ],
        )
        .expect("custom answers");
        assert_eq!(custom_only[0].labels, Vec::<String>::new());
        assert_eq!(custom_only[0].custom.as_deref(), Some("Delta"));

        // Blank custom with no option is unanswered.
        assert!(validate_answers(
            &questions,
            &[
                QuestionAnswerInput {
                    selected: vec![],
                    custom: Some("   ".to_owned()),
                },
                QuestionAnswerInput {
                    selected: vec![0],
                    custom: None,
                },
            ]
        )
        .expect_err("blank custom")
        .contains("unanswered"));

        // Custom text bounds and control characters.
        assert!(validate_answers(
            &questions,
            &[
                QuestionAnswerInput {
                    selected: vec![],
                    custom: Some("x".repeat(MAX_CUSTOM_ANSWER_CHARS + 1)),
                },
                QuestionAnswerInput {
                    selected: vec![0],
                    custom: None,
                },
            ]
        )
        .expect_err("long custom")
        .contains("at most 500 characters"));
        assert!(validate_answers(
            &questions,
            &[
                QuestionAnswerInput {
                    selected: vec![],
                    custom: Some("bad\u{0007}".to_owned()),
                },
                QuestionAnswerInput {
                    selected: vec![0],
                    custom: None,
                },
            ]
        )
        .expect_err("control custom")
        .contains("control characters"));

        // A question with `custom: false` rejects custom text but accepts options.
        let no_custom = QuestionPrompt {
            custom: false,
            ..prompt("Pick one")
        };
        assert!(validate_answers(
            std::slice::from_ref(&no_custom),
            &[QuestionAnswerInput {
                selected: vec![],
                custom: Some("other".to_owned()),
            }]
        )
        .expect_err("custom disallowed")
        .contains("does not accept a free-form answer"));
        assert!(validate_answers(
            &[no_custom],
            &[QuestionAnswerInput {
                selected: vec![2],
                custom: None,
            }]
        )
        .is_ok());
    }

    #[test]
    fn invisible_question_fields_or_ipc_answers_never_change_the_pending_form() {
        let (broker, sink) = broker();
        let session = Uuid::new_v4();
        let mut invalid = prompt("Pick");
        invalid.options[0].label = "Be\u{200b}ta".into();
        assert!(matches!(
            broker.ask(session, "blocked".into(), vec![invalid]),
            Err(QuestionError::InvalidAnswer(_))
        ));
        assert!(sink.asked().is_empty());
        let wait = broker
            .ask(session, "valid".into(), vec![prompt("Pick")])
            .unwrap();
        let id = wait.id();
        let before = broker.pending();
        for bad in [
            "\u{202e}hidden",
            "label\u{2066}",
            "\u{feff}suffix",
            "tag\u{e0073}",
            "line\u{2028}",
        ] {
            let answer = QuestionAnswerInput {
                selected: vec![],
                custom: Some(bad.to_owned()),
            };
            assert!(matches!(
                broker.answer(id, &[answer]),
                Err(QuestionError::InvalidAnswer(_))
            ));
            assert_eq!(broker.pending(), before);
            assert!(sink.resolved().is_empty());
        }
        let allowed = "فارسی می\u{200c}توان\nक्\u{200d}ष\te\u{301} 🇻🇳 👩\u{200d}💻";
        broker
            .answer(
                id,
                &[QuestionAnswerInput {
                    selected: vec![],
                    custom: Some(allowed.into()),
                }],
            )
            .unwrap();
        let QuestionOutcome::Answered(values) = wait.into_receiver().1.try_recv().unwrap() else {
            panic!("expected an answer")
        };
        assert_eq!(values[0].custom.as_deref(), Some(allowed));
        assert_eq!(sink.resolved().len(), 1);
    }

    #[tokio::test]
    async fn broker_announces_answers_and_emits_resolution() {
        let (broker, sink) = broker();
        let session_id = Uuid::new_v4();
        let questions = validate_questions(&[prompt("Pick one")]).expect("valid");
        let wait = broker
            .ask(session_id, "call-1".to_owned(), questions.clone())
            .expect("ask");
        let id = wait.id();
        assert_eq!(broker.pending().len(), 1);
        assert_eq!(sink.asked().len(), 1);
        assert_eq!(sink.asked()[0].id, id);
        assert_eq!(sink.asked()[0].session_id, session_id);
        assert_eq!(sink.asked()[0].call_id, "call-1");
        assert!(sink.asked()[0].created_at > 0);
        assert_eq!(sink.resolved().len(), 0);

        // Invalid answers keep the question pending and emit nothing.
        let error = broker
            .answer(
                id,
                &[QuestionAnswerInput {
                    selected: vec![9],
                    custom: None,
                }],
            )
            .expect_err("invalid answer");
        assert!(matches!(error, QuestionError::InvalidAnswer(_)), "{error}");
        assert_eq!(broker.pending().len(), 1);
        assert_eq!(sink.resolved().len(), 0);

        let resolved = broker
            .answer(
                id,
                &[QuestionAnswerInput {
                    selected: vec![1],
                    custom: None,
                }],
            )
            .expect("answer");
        assert_eq!(resolved.id, id);
        assert_eq!(resolved.status, QuestionResolution::Answered);
        assert_eq!(sink.resolved().len(), 1);
        assert_eq!(sink.resolved()[0].status, QuestionResolution::Answered);
        assert!(broker.pending().is_empty());

        // The oneshot carries the validated labels to the waiting tool.
        let cancel = CancellationToken::new();
        match resolve(wait, &broker, &cancel).await {
            QuestionOutcome::Answered(answers) => {
                assert_eq!(answers[0].labels, vec!["Beta".to_owned()]);
            }
            other => panic!("unexpected outcome: {other:?}"),
        }

        // Duplicate / unknown ids are clean errors and emit nothing new.
        let stale = broker
            .answer(
                id,
                &[QuestionAnswerInput {
                    selected: vec![0],
                    custom: None,
                }],
            )
            .expect_err("stale");
        assert!(matches!(stale, QuestionError::NotPending(_)), "{stale}");
        assert!(stale.to_string().contains("no longer pending"));
        let unknown = broker.skip(Uuid::new_v4()).expect_err("unknown skip");
        assert!(matches!(unknown, QuestionError::NotPending(_)));
        assert_eq!(sink.resolved().len(), 1);
    }

    #[tokio::test]
    async fn broker_skip_resolves_with_declined_outcome() {
        let (broker, sink) = broker();
        let wait = broker
            .ask(
                Uuid::new_v4(),
                "call-skip".to_owned(),
                validate_questions(&[prompt("Pick one")]).expect("valid"),
            )
            .expect("ask");
        let id = wait.id();
        let resolved = broker.skip(id).expect("skip");
        assert_eq!(resolved.status, QuestionResolution::Skipped);
        assert_eq!(sink.resolved()[0].status, QuestionResolution::Skipped);
        assert!(broker.pending().is_empty());
        let cancel = CancellationToken::new();
        assert_eq!(
            resolve(wait, &broker, &cancel).await,
            QuestionOutcome::Skipped
        );
        // Skipping twice is a clean stale error.
        assert!(matches!(broker.skip(id), Err(QuestionError::NotPending(_))));
    }

    #[tokio::test]
    async fn cancel_all_and_drop_guard_clear_pending_questions() {
        let (broker, sink) = broker();
        let questions = validate_questions(&[prompt("Pick one")]).expect("valid");
        let first = broker
            .ask(Uuid::new_v4(), "call-a".to_owned(), questions.clone())
            .expect("ask");
        let second = broker
            .ask(Uuid::new_v4(), "call-b".to_owned(), questions)
            .expect("ask");
        let first_id = first.id();
        let second_id = second.id();

        // Dropping the guard (the runner dropped the tool future) abandons only
        // that question and emits a cancelled resolution.
        let first_guard = broker.guard(first_id);
        drop(first);
        drop(first_guard);
        assert_eq!(broker.pending().len(), 1);
        assert_eq!(broker.pending()[0].id, second_id);
        assert_eq!(sink.resolved().len(), 1);
        assert_eq!(sink.resolved()[0].id, first_id);
        assert_eq!(sink.resolved()[0].status, QuestionResolution::Cancelled);
        assert!(!broker.abandon(first_id), "abandon is idempotent");

        let remaining = broker.cancel_all();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, second_id);
        assert_eq!(remaining[0].status, QuestionResolution::Cancelled);
        assert!(broker.pending().is_empty());
        assert_eq!(sink.resolved().len(), 2);
        assert!(broker.cancel_all().is_empty());

        let cancel = CancellationToken::new();
        assert_eq!(
            resolve(second, &broker, &cancel).await,
            QuestionOutcome::Cancelled
        );
    }

    #[tokio::test]
    async fn wait_races_cancellation_and_abandons_the_pending_question() {
        let (broker, sink) = broker();
        let wait = broker
            .ask(
                Uuid::new_v4(),
                "call-cancel".to_owned(),
                validate_questions(&[prompt("Pick one")]).expect("valid"),
            )
            .expect("ask");
        let id = wait.id();
        let cancel = CancellationToken::new();
        let token = cancel.clone();
        let task_broker = Arc::clone(&broker);
        let task = tokio::spawn(async move { resolve(wait, &task_broker, &token).await });
        // Give the task a moment to install its guard, then cancel the turn.
        tokio::task::yield_now().await;
        cancel.cancel();
        let outcome = task.await.expect("join");
        assert_eq!(outcome, QuestionOutcome::Cancelled);
        assert!(broker.pending().is_empty());
        assert_eq!(sink.resolved().len(), 1);
        assert_eq!(sink.resolved()[0].id, id);
        assert_eq!(sink.resolved()[0].status, QuestionResolution::Cancelled);
    }

    #[test]
    fn pending_is_ordered_and_parse_question_id_is_clean() {
        let (broker, _sink) = broker();
        let questions = validate_questions(&[prompt("Pick one")]).expect("valid");
        let first = broker
            .ask(Uuid::new_v4(), "call-1".to_owned(), questions.clone())
            .expect("first");
        let second = broker
            .ask(Uuid::new_v4(), "call-2".to_owned(), questions)
            .expect("second");
        let pending = broker.pending();
        assert_eq!(pending.len(), 2);
        assert_eq!(pending[0].id, first.id());
        assert_eq!(pending[1].id, second.id());

        let parsed = parse_question_id(&format!("  {}  ", first.id())).expect("parse");
        assert_eq!(parsed, first.id());
        let error = parse_question_id("not-a-uuid").expect_err("bad id");
        assert!(error.to_string().contains("invalid question id"));
    }

    #[test]
    fn questions_serialize_to_the_frontend_shape() {
        let pending = PendingQuestion {
            id: Uuid::nil(),
            session_id: Uuid::nil(),
            call_id: "call-json".to_owned(),
            mcp: None,
            questions: vec![prompt("Pick one")],
            created_at: 1_700_000_000_000,
        };
        let value = serde_json::to_value(&pending).expect("serialize");
        assert_eq!(value["id"], Uuid::nil().to_string());
        assert_eq!(value["call_id"], "call-json");
        assert!(value.get("mcp").is_none());
        assert_eq!(value["questions"][0]["question"], "Pick one");
        assert_eq!(value["questions"][0]["multiple"], false);
        assert_eq!(value["questions"][0]["custom"], true);
        assert_eq!(value["questions"][0]["options"][0]["label"], "Alpha");
        assert!(value["questions"][0].get("header").is_none());

        // Answers deserialize with omitted optional fields.
        let answer: QuestionAnswerInput =
            serde_json::from_value(serde_json::json!({"selected": [0]})).expect("answer");
        assert_eq!(answer.custom, None);
        let resolved = QuestionResolved {
            id: Uuid::nil(),
            status: QuestionResolution::Skipped,
        };
        assert_eq!(
            serde_json::to_value(&resolved).expect("resolved")["status"],
            "skipped"
        );
    }
}
