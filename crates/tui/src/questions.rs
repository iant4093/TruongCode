//! T101 — the interactive TUI `question` tool and its answer broker.
//!
//! This is the TUI-local counterpart of the desktop `question` tool
//! (`apps/desktop/src-tauri/src/{question_tools,questions}.rs`, T43): the same
//! 1–8 structured questions (`{header?, question, options[{label, description?}],
//! multiple?, custom?}`), the same validation bounds, the same model-facing
//! wording and the same `metadata.answers` shape. The structured protocol
//! types are copied here (not shared with the Tauri binary crate) so the TUI
//! stays a self-contained workspace member and the frozen `crates/core`
//! contracts are untouched.
//!
//! The model calls `question`; the tool validates its arguments, registers a
//! pending question on the [`QuestionBroker`] and **waits** for the user to
//! answer or skip it in the TUI overlay. There is no timeout:
//!
//! * **answered** → [`ToolOutput`] text in OpenCode's model-facing shape
//!   (`User has answered your questions: "…"="…". You can now continue with
//!   the user's answers in mind.`) plus structured `metadata.answers`;
//! * **skipped** → a normal (non-error) tool result saying the user declined
//!   and the model should continue with its best judgment;
//! * **cancelled** → [`ToolError::Cancelled`], which the runner turns into its
//!   standard cancelled-tool outcome and the turn ends `Cancelled`.
//!
//! Registration is **interactive-TUI only**: [`crate::runtime::Runtime::build`]
//! never registers this tool, so the headless `opencode-rs run` command (and
//! direct `Runtime` tests without a UI) keeps the pre-T101 tool set. The TUI
//! host attaches [`QuestionTool`] to its runtime with
//! [`crate::runtime::Runtime::attach_question_tool`] and pumps
//! [`QuestionEvent`]s from the broker channel in its event loop.
//!
//! Permissions: TruongCode has no frozen `question` permission action and adds
//! none — the form *is* the user interaction. The tool performs no
//! `check_permission` call (`permission_action()` is `None`, like `todowrite`)
//! and is read-only, so it is offered in Build, Plan and Explore (including
//! read-only agents and read-only Explore children) and never takes a mutation
//! lock while it waits.

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use opencode_core::{now_millis, Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

pub(crate) mod mcp;

/// Stable tool name used in tool-call JSON and model instructions.
pub const QUESTION_TOOL_NAME: &str = "question";

/// Model-facing tool description (identical to the desktop T43 wording so
/// prompts and model behaviour match).
pub const QUESTION_TOOL_DESCRIPTION: &str = r#"Use this tool when you need to ask the user questions during execution. This allows you to:
1. Gather user preferences or requirements
2. Clarify ambiguous instructions
3. Get decisions on implementation choices as you work
4. Offer choices to the user about what direction to take.

Usage notes:
- A "Type your own answer" option is added automatically; don't include a separate option for free-form answers
- Set `multiple: true` to allow selecting more than one option
- If you recommend a specific option, make that the first option in the list and add "(Recommended)" at the end of the label
- The user can skip the form; if they do, you will get a clear declined result and should continue with your best judgment
- Ask related questions together in one call (1-8 questions, each with up to 8 options); keep labels short"#;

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
/// one batch; the TUI shows them one at a time, like the desktop question dock).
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
/// (`question`, `header`, `options`, `multiple`) and adds the desktop's
/// optional `custom` flag (default `true`) controlling the free-form "Other…"
/// answer.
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
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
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
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnswerValue {
    /// Selected option indices, in the order supplied by the caller.
    pub selected: Vec<usize>,
    /// Labels of the selected options, in the same order as `selected`.
    pub labels: Vec<String>,
    /// Trimmed free-form "Other…" text, if any.
    pub custom: Option<String>,
}

// Answer values can be destined for a specific server. Keep them out of
// diagnostics, including Debug of the enclosing effect and broker outcome.
impl fmt::Debug for QuestionAnswerInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QuestionAnswerInput")
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for AnswerValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AnswerValue").finish_non_exhaustive()
    }
}

/// A pending question as announced to the TUI host and stored on the broker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingQuestion {
    /// Broker-generated question id (also the answer/skip key).
    pub id: Uuid,
    /// Session that asked (for an Explore subagent this is the child session).
    pub session_id: Uuid,
    /// Tool call id that is waiting for the answer.
    pub call_id: String,
    /// Validated questions, in model-supplied order.
    pub questions: Vec<QuestionPrompt>,
    /// Set exclusively by the trusted MCP host, never by question arguments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp: Option<opencode_integrations::mcp::McpFormOrigin>,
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
    /// The turn was cancelled, the TUI quit or the tool future dropped.
    Cancelled,
}

/// Payload of the resolved lifecycle event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionResolved {
    /// Pending question id that was resolved.
    pub id: Uuid,
    /// How it was resolved.
    pub status: QuestionResolution,
}

/// Typed question protocol errors; every variant renders as a clean,
/// actionable string through `Display`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuestionError {
    /// A pending-question id could not be parsed.
    InvalidId(String, String),
    /// The id is unknown or was already answered / skipped / cancelled.
    NotPending(Uuid),
    /// The submitted answers failed validation (the question stays pending).
    InvalidAnswer(String),
    /// More than [`MAX_PENDING`] question sets are waiting at once.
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

/// Reject terminal controls and invisible formatting that could change
/// what readers think they selected. Keep ordinary RTL letters, combining
/// marks and ZWNJ/ZWJ for scripts and emoji. Check *before* trimming, since
/// whitespace can include control and Unicode line separator characters.
pub fn has_forbidden_control(text: &str, multiline: bool) -> bool {
    text.chars()
        .any(|ch| unsupported_answer_char(ch) && !(multiline && matches!(ch, '\n' | '\t')))
}

pub(crate) fn unsupported_answer_char(ch: char) -> bool {
    ch.is_control()
        || matches!(ch,
            '\u{00ad}' | '\u{034f}' | '\u{061c}' | '\u{180e}' | '\u{200b}' |
            '\u{200e}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' |
            '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{e0001}' | '\u{e0020}'..='\u{e007f}'
        )
}

pub(crate) const UNSUPPORTED_ANSWER: &str =
    "Invisible or control characters blocked. Edit your answer to continue.";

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
/// prompts ready to hand to the UI; the input order is kept. The rules and
/// messages are identical to the desktop `validate_questions`.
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
    /// The turn was cancelled / the TUI quit.
    Cancelled,
}

/// Lifecycle notification forwarded from the broker to the TUI host's event
/// loop (the TUI-local counterpart of the desktop `question-asked` /
/// `question-resolved` Tauri events).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuestionEvent {
    /// A validated question set is waiting for the user.
    Asked(PendingQuestion),
    /// A pending question was answered, skipped or cancelled.
    Resolved(QuestionResolved),
}

/// Destination for question lifecycle events.
pub trait QuestionEventSink: Send + Sync {
    /// Called once when a question set becomes pending.
    fn asked(&self, pending: &PendingQuestion);
    /// Called once when a pending question clears.
    fn resolved(&self, resolved: &QuestionResolved);
}

/// Sink that forwards question events to the TUI host over an unbounded
/// channel. The host selects on the receiving end in its event loop.
pub struct ChannelQuestionSink {
    sender: mpsc::UnboundedSender<QuestionEvent>,
}

impl ChannelQuestionSink {
    /// Create a sink that forwards into `sender`.
    pub fn new(sender: mpsc::UnboundedSender<QuestionEvent>) -> Self {
        Self { sender }
    }
}

impl QuestionEventSink for ChannelQuestionSink {
    fn asked(&self, pending: &PendingQuestion) {
        if self
            .sender
            .send(QuestionEvent::Asked(pending.clone()))
            .is_err()
        {
            tracing::debug!(
                question = %pending.id,
                "question asked after the TUI host closed its event channel"
            );
        }
    }

    fn resolved(&self, resolved: &QuestionResolved) {
        if self
            .sender
            .send(QuestionEvent::Resolved(resolved.clone()))
            .is_err()
        {
            tracing::debug!(
                question = %resolved.id,
                "question resolved after the TUI host closed its event channel"
            );
        }
    }
}

struct PendingEntry {
    pending: PendingQuestion,
    form: Option<Arc<opencode_integrations::mcp::McpForm>>,
    responder: Option<oneshot::Sender<QuestionOutcome>>,
}

#[derive(Default)]
struct BrokerInner {
    pending: Vec<PendingEntry>,
}

/// Shared pending-question queue and answer router for one interactive TUI
/// host. The lock is a `std::sync::Mutex` held only for short bookkeeping;
/// event emission and oneshot delivery happen after it is released.
pub struct QuestionBroker {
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
#[derive(Debug)]
pub struct QuestionWait {
    id: Uuid,
    receiver: oneshot::Receiver<QuestionOutcome>,
}

impl QuestionWait {
    /// The pending question id (also carried in [`QuestionEvent::Asked`]).
    pub fn id(&self) -> Uuid {
        self.id
    }

    /// Split into the id and the oneshot receiver that resolves with the
    /// user's outcome. Pair it with [`QuestionBroker::guard`] so a dropped
    /// future cleans up the pending entry.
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

    /// Drop guard for one pending question: when dropped, removes the entry if
    /// it is still pending and emits `resolved(cancelled)`. The `question` tool
    /// keeps this alive across its wait so a runner dropping the tool future
    /// (turn cancellation) can never leave a stuck question.
    pub fn guard(self: &Arc<Self>, id: Uuid) -> PendingGuard {
        PendingGuard {
            broker: Arc::clone(self),
            id,
        }
    }

    /// Every pending question, oldest first.
    pub fn pending(&self) -> Vec<PendingQuestion> {
        self.lock()
            .pending
            .iter()
            .map(|entry| entry.pending.clone())
            .collect()
    }

    /// Announce one validated question set and return its awaitable handle.
    /// `QuestionEvent::Asked` is emitted before returning.
    pub fn ask(
        &self,
        session_id: Uuid,
        call_id: String,
        questions: Vec<QuestionPrompt>,
    ) -> Result<QuestionWait, QuestionError> {
        self.register(session_id, call_id, questions, None)
    }

    fn register(
        &self,
        session_id: Uuid,
        call_id: String,
        questions: Vec<QuestionPrompt>,
        form: Option<Arc<opencode_integrations::mcp::McpForm>>,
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
            questions,
            mcp: form.as_ref().map(|form| form.origin.clone()),
            created_at: now_millis(),
        };
        let (sender, receiver) = oneshot::channel();
        inner.pending.push(PendingEntry {
            pending: pending.clone(),
            form,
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
    /// `Resolved(Answered)` is emitted and the resolution is returned.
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
            let request = &inner.pending[index];
            let validated = validate_answers(&request.pending.questions, answers)
                .map_err(QuestionError::InvalidAnswer)?;
            if let Some(form) = &request.form {
                form.validate(&mcp::answers(&validated))
                    .map_err(|message| QuestionError::InvalidAnswer(message.to_owned()))?;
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
            // and make sure listeners still clear the overlay.
            self.sink.resolved(&QuestionResolved {
                id,
                status: QuestionResolution::Cancelled,
            });
            Err(QuestionError::NotPending(id))
        }
    }

    /// Remove a pending question without delivering a user answer (tool future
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
            let _ = sender.send(QuestionOutcome::Cancelled);
        }
        self.sink.resolved(&QuestionResolved {
            id,
            status: QuestionResolution::Cancelled,
        });
        true
    }

    /// Drain every pending question with a `cancelled` outcome (cancel turn,
    /// session switch, TUI quit/shutdown). Returns the resolutions oldest first.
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

/// Raw tool arguments. `questions` is required; each item is validated by
/// [`validate_questions`] after deserialization.
#[derive(Debug)]
struct QuestionToolInput {
    questions: Vec<QuestionPrompt>,
}

// Eight questions with eight full-length choices apiece can occupy
// over 260 KiB when all non-BMP characters are escaped as surrogate pairs.
fn decoded_form_list(text: &str, field: &str, max_bytes: usize) -> Result<Vec<Value>, ToolError> {
    let invalid = || {
        ToolError::InvalidArguments(format!(
            "Invalid arguments: {field} must be a JSON array of objects."
        ))
    };
    if text.len() > max_bytes || !text.trim_start().starts_with('[') {
        return Err(invalid());
    }
    let items = serde_json::from_str::<Vec<Value>>(text).map_err(|_| invalid())?;
    if items.iter().any(|item| !item.is_object()) {
        return Err(invalid());
    }
    Ok(items)
}

// Only the repair path needs a writable copy of borrowed arguments. Bound
// that copy before cloning, including any unrecognized fields.
fn bounded_form_copy(value: &Value, depth: u8, remaining: &mut usize) -> bool {
    let mut spend = |n| {
        if let Some(left) = remaining.checked_sub(n) {
            *remaining = left;
            true
        } else {
            false
        }
    };
    match value {
        Value::Object(fields) => {
            depth > 0
                && fields.len() <= 5
                && fields.keys().all(|k| spend(k.len()))
                && fields
                    .values()
                    .all(|v| bounded_form_copy(v, depth - 1, remaining))
        }
        Value::Array(items) => {
            depth > 0
                && items.len() <= MAX_OPTIONS
                && items
                    .iter()
                    .all(|v| bounded_form_copy(v, depth - 1, remaining))
        }
        Value::String(s) => spend(s.len()),
        _ => true,
    }
}

fn repair_question_fields(row: &mut Value) -> Result<(), ToolError> {
    for key in ["multiple", "custom"] {
        let flag = match row.get(key).and_then(Value::as_str) {
            Some("true") => true,
            Some("false") => false,
            _ => continue,
        };
        row[key] = Value::Bool(flag);
    }
    if let Some(options) = row.get_mut("options") {
        match options {
            Value::String(text) => {
                *options = Value::Array(decoded_form_list(text, "options", 32 * 1024)?);
            }
            Value::Object(choice) if choice.get("label").is_some_and(Value::is_string) => {
                *options = Value::Array(vec![options.take()]);
            }
            _ => {}
        }
    }
    Ok(())
}

/// Accept model-produced lists encoded once, a single labeled choice, and
/// exact lowercase boolean strings. Never interpret a label, prompt or
/// answer as JSON. Trusted MCP forms arrive through a separate broker API.
pub fn model_question_rows(args: &Value) -> Result<std::borrow::Cow<'_, [Value]>, ToolError> {
    use std::borrow::Cow;
    let mut items: Cow<'_, [Value]> = match args.get("questions") {
        Some(Value::Array(rows)) => Cow::Borrowed(rows.as_slice()),
        Some(Value::String(text)) => Cow::Owned(decoded_form_list(text, "questions", 320 * 1024)?),
        _ => {
            return Err(ToolError::InvalidArguments(
                "Invalid arguments: questions must be an array.".into(),
            ))
        }
    };
    if items.len() > MAX_QUESTIONS {
        return Err(ToolError::InvalidArguments(format!(
            "questions must contain at most {MAX_QUESTIONS} questions (got {})",
            items.len()
        )));
    }
    let repair = items.iter().any(|q| {
        matches!(q.get("options"), Some(Value::String(_) | Value::Object(_)))
            || ["multiple", "custom"]
                .iter()
                .any(|k| q.get(k).is_some_and(Value::is_string))
    });
    if repair {
        let mut budget = 320 * 1024;
        if !items
            .iter()
            .all(|row| bounded_form_copy(row, 3, &mut budget))
        {
            return Err(ToolError::InvalidArguments(
                "Invalid arguments: question form exceeds supported bounds.".into(),
            ));
        }
        for row in items.to_mut() {
            repair_question_fields(row)?;
        }
    }
    if args.get("mcp").is_some()
        || items.iter().any(|q| {
            q.get("mcp").is_some()
                || q.get("options")
                    .and_then(Value::as_array)
                    .is_some_and(|choices| choices.iter().any(|choice| choice.get("mcp").is_some()))
        })
    {
        return Err(ToolError::InvalidArguments(
            "A question cannot set the identity of an MCP server.".into(),
        ));
    }
    Ok(items)
}

impl QuestionToolInput {
    fn parse(args: Value) -> Result<Self, ToolError> {
        let questions = model_question_rows(&args)?
            .iter()
            .map(QuestionPrompt::deserialize)
            .collect::<Result<_, _>>()
            .map_err(|_| {
                ToolError::InvalidArguments(
                    "Invalid arguments: use question objects with text and a list of options."
                        .into(),
                )
            })?;
        Ok(Self { questions })
    }
}

/// The interactive-TUI `question` tool bound to one shared [`QuestionBroker`].
pub struct QuestionTool {
    broker: Arc<QuestionBroker>,
}

impl QuestionTool {
    /// Bind the tool to `broker` (the same broker the TUI host owns).
    pub fn new(broker: Arc<QuestionBroker>) -> Self {
        Self { broker }
    }

    /// JSON schema advertised to providers. Mirrors the validation bounds in
    /// this module (1–8 questions, up to 8 options, short labels) and the
    /// desktop T43 schema byte-for-byte.
    pub fn parameters() -> Value {
        json!({
            "type": "object",
            "required": ["questions"],
            "properties": {
                "questions": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": MAX_QUESTIONS,
                    "description": "Questions to ask the user (1-8).",
                    "items": {
                        "type": "object",
                        "required": ["question", "options"],
                        "properties": {
                            "question": {
                                "type": "string",
                                "minLength": 1,
                                "maxLength": MAX_QUESTION_CHARS,
                                "description": "Complete question shown to the user."
                            },
                            "header": {
                                "type": "string",
                                "maxLength": MAX_HEADER_CHARS,
                                "description": "Very short label (max 30 chars)."
                            },
                            "options": {
                                "type": "array",
                                "maxItems": MAX_OPTIONS,
                                "description": "Available choices. May be empty for a free-form question.",
                                "items": {
                                    "type": "object",
                                    "required": ["label"],
                                    "properties": {
                                        "label": {
                                            "type": "string",
                                            "minLength": 1,
                                            "maxLength": MAX_OPTION_LABEL_CHARS,
                                            "description": "Display text (1-5 words, concise)."
                                        },
                                        "description": {
                                            "type": "string",
                                            "maxLength": MAX_OPTION_DESCRIPTION_CHARS,
                                            "description": "Explanation of the choice."
                                        }
                                    }
                                }
                            },
                            "multiple": {
                                "type": "boolean",
                                "description": "Allow selecting multiple choices (default false)."
                            },
                            "custom": {
                                "type": "boolean",
                                "description": "Allow a free-form \"Other…\" answer (default true)."
                            }
                        }
                    }
                }
            }
        })
    }
}

/// Format answers for the model in OpenCode's phrasing:
/// `User has answered your questions: "Q1"="Alpha", "Q2"="Beta, Gamma". …`.
fn format_answered(questions: &[QuestionPrompt], answers: &[AnswerValue]) -> String {
    let pairs: Vec<String> = questions
        .iter()
        .zip(answers.iter())
        .map(|(question, answer)| {
            let mut parts = answer.labels.clone();
            if let Some(custom) = &answer.custom {
                parts.push(custom.clone());
            }
            let value = if parts.is_empty() {
                "Unanswered".to_owned()
            } else {
                parts.join(", ")
            };
            format!(
                "\"{}\"=\"{}\"",
                one_line(&question.question),
                one_line(&value)
            )
        })
        .collect();
    format!(
        "User has answered your questions: {}. You can now continue with the user's answers in mind.",
        pairs.join(", ")
    )
}

/// Format a skipped form as a clear, model-facing decline. This is returned as
/// a normal tool result (not a tool error) so the turn continues.
fn format_skipped(questions: &[QuestionPrompt]) -> String {
    let pairs: Vec<String> = questions
        .iter()
        .map(|question| format!("\"{}\"=\"Unanswered\"", one_line(&question.question)))
        .collect();
    format!(
        "The user declined to answer your questions (they skipped the form): {}. Continue with your best judgment; do not ask the same questions again unless it is truly necessary.",
        pairs.join(", ")
    )
}

/// Collapse newlines and escape embedded double quotes for the model-facing
/// `"question"="answer"` pairs so user/model text cannot break the framing.
fn one_line(text: &str) -> String {
    text.replace('"', "'")
        .replace(['\n', '\r', '\t'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn answered_output(questions: &[QuestionPrompt], answers: &[AnswerValue]) -> ToolOutput {
    let metadata = json!({
        "status": "answered",
        "answers": answers
            .iter()
            .map(|answer| json!({
                "selected": answer.selected,
                "labels": answer.labels,
                "custom": answer.custom,
            }))
            .collect::<Vec<_>>(),
    });
    ToolOutput {
        content: format_answered(questions, answers),
        diff: None,
        metadata,
        truncated: false,
        documents: Vec::new(),
        recordings: Vec::new(),
        images: Vec::new(),
    }
}

fn skipped_output(questions: &[QuestionPrompt]) -> ToolOutput {
    ToolOutput {
        content: format_skipped(questions),
        diff: None,
        metadata: json!({ "status": "skipped" }),
        truncated: false,
        documents: Vec::new(),
        recordings: Vec::new(),
        images: Vec::new(),
    }
}

#[async_trait]
impl Tool for QuestionTool {
    fn name(&self) -> &str {
        QUESTION_TOOL_NAME
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            QUESTION_TOOL_NAME,
            QUESTION_TOOL_DESCRIPTION,
            Self::parameters(),
        )
    }

    /// No dedicated contract permission action: the question overlay itself is
    /// the prompt (the frozen contract has no `question` action).
    fn permission_action(&self) -> Option<opencode_core::PermissionAction> {
        None
    }

    /// Asking the user has no side effects: available in Build, Plan and
    /// Explore and never blocks other read-only tools on a mutation lock.
    fn is_read_only(&self) -> bool {
        true
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let input = QuestionToolInput::parse(args)?;
        let questions =
            validate_questions(&input.questions).map_err(ToolError::InvalidArguments)?;
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        let wait = self
            .broker
            .ask(ctx.session_id, ctx.call_id.clone(), questions.clone())
            .map_err(|error| ToolError::Other(error.to_string()))?;
        // Keep the guard alive for the whole wait: if the runner drops this
        // future because the turn was cancelled, `Drop` removes the pending
        // entry and emits `Resolved(Cancelled)`.
        let id = wait.id();
        let guard = self.broker.guard(id);
        let (_, mut receiver) = wait.into_receiver();
        let outcome = tokio::select! {
            biased;
            _ = ctx.cancel.cancelled() => QuestionOutcome::Cancelled,
            received = &mut receiver => match received {
                Ok(outcome) => outcome,
                Err(_) => QuestionOutcome::Cancelled,
            },
        };
        drop(guard);
        match outcome {
            QuestionOutcome::Answered(answers) => Ok(answered_output(&questions, &answers)),
            QuestionOutcome::Skipped => Ok(skipped_output(&questions)),
            QuestionOutcome::Cancelled => Err(ToolError::Cancelled),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex as StdMutex;

    use serde_json::json;

    use super::*;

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

    fn broker() -> (Arc<QuestionBroker>, Arc<RecordingSink>) {
        let sink = Arc::new(RecordingSink::default());
        let broker = Arc::new(QuestionBroker::new(sink.clone()));
        (broker, sink)
    }

    fn valid_args() -> Value {
        json!({
            "questions": [
                {
                    "question": "Which framework should we use?",
                    "header": "Framework",
                    "options": [
                        {"label": "React", "description": "Component UI"},
                        {"label": "Svelte", "description": "Compiler UI"}
                    ]
                },
                {
                    "question": "Which features do you want?",
                    "options": [
                        {"label": "Auth"},
                        {"label": "Billing"},
                        {"label": "Search"}
                    ],
                    "multiple": true
                }
            ]
        })
    }

    fn harness() -> (Arc<QuestionTool>, Arc<QuestionBroker>, Arc<RecordingSink>) {
        let (broker, sink) = broker();
        let tool = Arc::new(QuestionTool::new(Arc::clone(&broker)));
        (tool, broker, sink)
    }

    #[test]
    fn definition_name_schema_and_policy_are_stable() {
        let (tool, _broker, _sink) = harness();
        assert_eq!(tool.name(), "question");
        let definition = tool.definition();
        assert_eq!(definition.name, "question");
        assert_eq!(definition.name, tool.name());
        assert!(definition.description.contains("ask the user questions"));
        assert!(definition.description.contains("Type your own answer"));
        let schema = &definition.parameters;
        assert_eq!(schema["type"], "object");
        assert_eq!(schema["required"], json!(["questions"]));
        assert_eq!(schema["properties"]["questions"]["type"], "array");
        assert_eq!(schema["properties"]["questions"]["minItems"], 1);
        assert_eq!(schema["properties"]["questions"]["maxItems"], MAX_QUESTIONS);
        let item = &schema["properties"]["questions"]["items"];
        assert_eq!(item["required"], json!(["question", "options"]));
        assert_eq!(
            item["properties"]["question"]["maxLength"],
            MAX_QUESTION_CHARS
        );
        assert_eq!(item["properties"]["header"]["maxLength"], MAX_HEADER_CHARS);
        assert_eq!(
            item["properties"]["options"]["items"]["properties"]["label"]["maxLength"],
            MAX_OPTION_LABEL_CHARS
        );
        assert_eq!(
            item["properties"]["options"]["items"]["properties"]["description"]["maxLength"],
            MAX_OPTION_DESCRIPTION_CHARS
        );
        assert_eq!(item["properties"]["multiple"]["type"], "boolean");
        assert_eq!(item["properties"]["custom"]["type"], "boolean");

        // Policy: no dedicated permission action (the form is the prompt), and
        // read-only so Plan/Explore can ask clarifying questions too.
        assert!(tool.permission_action().is_none());
        assert!(tool.is_read_only());
        assert!(tool.affected_paths(&valid_args()).is_empty());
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
    fn answered_output_matches_desktop_wording_and_metadata() {
        let raw: Vec<QuestionPrompt> = serde_json::from_value(json!([
            {
                "question": "Which framework should we use?",
                "header": "Framework",
                "options": [
                    {"label": "React", "description": "Component UI"},
                    {"label": "Svelte", "description": "Compiler UI"}
                ]
            },
            {
                "question": "Which features do you want?",
                "options": [{"label": "Auth"}, {"label": "Billing"}, {"label": "Search"}],
                "multiple": true
            }
        ]))
        .expect("deserialize prompts");
        let questions = validate_questions(&raw).expect("valid questions");
        let answers = validate_answers(
            &questions,
            &[
                QuestionAnswerInput {
                    selected: vec![1],
                    custom: None,
                },
                QuestionAnswerInput {
                    selected: vec![0, 2],
                    custom: Some("SSO".to_owned()),
                },
            ],
        )
        .expect("valid answers");
        let output = answered_output(&questions, &answers);
        assert_eq!(
            output.content,
            "User has answered your questions: \"Which framework should we use?\"=\"Svelte\", \"Which features do you want?\"=\"Auth, Search, SSO\". You can now continue with the user's answers in mind."
        );
        assert_eq!(output.metadata["status"], "answered");
        assert_eq!(output.metadata["answers"][0]["selected"], json!([1]));
        assert_eq!(output.metadata["answers"][0]["labels"], json!(["Svelte"]));
        assert_eq!(output.metadata["answers"][0]["custom"], Value::Null);
        assert_eq!(
            output.metadata["answers"][1]["labels"],
            json!(["Auth", "Search"])
        );
        assert_eq!(output.metadata["answers"][1]["custom"], json!("SSO"));
        assert!(!output.truncated);
        assert!(output.diff.is_none());
        assert!(output.images.is_empty());
    }

    #[test]
    fn skipped_output_is_a_non_error_declined_result() {
        let questions = vec![QuestionPrompt {
            question: "Proceed with the \"refactor\"?\nline two".to_owned(),
            header: Some("Confirm".to_owned()),
            options: vec![QuestionOption {
                label: "Yes".to_owned(),
                description: None,
            }],
            multiple: false,
            custom: true,
        }];
        let output = skipped_output(&questions);
        assert!(output
            .content
            .starts_with("The user declined to answer your questions"));
        assert!(output
            .content
            .contains("\"Proceed with the 'refactor'? line two\"=\"Unanswered\""));
        assert!(output.content.contains("Continue with your best judgment"));
        assert_eq!(output.metadata, json!({ "status": "skipped" }));
        assert!(!output.truncated);
        assert!(output.diff.is_none());
    }

    #[test]
    fn hidden_controls_are_rejected_before_trim_or_question_delivery() {
        let (broker, sink) = broker();
        for ch in [
            '\u{ad}',
            '\u{34f}',
            '\u{61c}',
            '\u{180e}',
            '\u{200b}',
            '\u{200e}',
            '\u{200f}',
            '\u{2028}',
            '\u{2029}',
            '\u{202a}',
            '\u{202e}',
            '\u{2060}',
            '\u{2066}',
            '\u{206f}',
            '\u{feff}',
            '\u{fff9}',
            '\u{fffb}',
            '\u{e0001}',
            '\u{e0061}',
            '\u{e007f}',
        ] {
            for field in ["question", "header", "label", "description"] {
                let mut item = prompt("Pick");
                let value = format!("PRIVATE{ch}");
                match field {
                    "question" => item.question = value,
                    "header" => item.header = Some(value),
                    "label" => item.options[1].label = value,
                    _ => item.options[0].description = Some(value),
                }
                let error = validate_questions(std::slice::from_ref(&item)).unwrap_err();
                assert!(error.contains(field) && error.contains("control characters"));
                assert!(!error.contains("PRIVATE"));
                assert!(matches!(
                    broker.ask(Uuid::new_v4(), "bad".into(), vec![item]),
                    Err(QuestionError::InvalidAnswer(_))
                ));
            }
            let bad = QuestionAnswerInput {
                selected: Vec::new(),
                custom: Some(format!("{ch}answer")),
            };
            assert!(validate_answers(&[prompt("Pick")], &[bad])
                .unwrap_err()
                .contains("control characters"));
        }
        assert!(broker.pending().is_empty());
        assert!(sink.asked().is_empty());
    }

    #[test]
    fn multilingual_questions_and_custom_answers_round_trip_without_rewriting_joiners() {
        let value =
            "தமிழ் فارسی می\u{200c}توان ک\u{200d}ش क्ष क्\u{200d}ष e\u{301} עברית 🇻🇳 👩\u{200d}💻";
        let multiline = format!("First line\n{value}\twords");
        let mut item = prompt(&multiline);
        item.header = Some("עברית 🇻🇳".into());
        item.options[0].label = value.to_string();
        item.options[0].description = Some(multiline.clone());
        assert!(validate_questions(std::slice::from_ref(&item))
            .unwrap_err()
            .contains("description"));
        item.options[0].description = Some(value.to_string());
        let questions = validate_questions(std::slice::from_ref(&item)).unwrap();
        assert_eq!(questions, [item]);
        let selected = QuestionAnswerInput {
            selected: vec![0],
            custom: None,
        };
        assert_eq!(
            validate_answers(&questions, &[selected]).unwrap()[0].labels,
            [value]
        );
        let custom = QuestionAnswerInput {
            selected: vec![],
            custom: Some(multiline.clone()),
        };
        assert_eq!(
            validate_answers(&questions, &[custom]).unwrap()[0]
                .custom
                .as_ref(),
            Some(&multiline)
        );
    }

    #[tokio::test]
    async fn broker_announces_answers_and_emits_resolution() {
        let (broker, sink) = broker();
        let questions = vec![prompt("Pick one")];
        let wait = broker
            .ask(Uuid::new_v4(), "call-q".to_owned(), questions.clone())
            .expect("ask");
        assert_eq!(sink.asked().len(), 1);
        assert_eq!(sink.asked()[0].call_id, "call-q");
        assert_eq!(broker.pending().len(), 1);
        let id = wait.id();
        let (_, receiver) = wait.into_receiver();

        // Invalid answers keep the question pending and emit nothing.
        let error = broker
            .answer(
                id,
                &[QuestionAnswerInput {
                    selected: vec![9],
                    custom: None,
                }],
            )
            .expect_err("out of range");
        assert!(matches!(error, QuestionError::InvalidAnswer(_)), "{error}");
        assert_eq!(broker.pending().len(), 1);
        assert!(sink.resolved().is_empty());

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
        assert!(broker.pending().is_empty());
        let outcome = receiver.await.expect("outcome delivered");
        match outcome {
            QuestionOutcome::Answered(answers) => {
                assert_eq!(answers[0].labels, vec!["Beta".to_owned()]);
            }
            other => panic!("expected answered outcome, got {other:?}"),
        }
        assert_eq!(sink.resolved().len(), 1);
        assert_eq!(sink.resolved()[0].status, QuestionResolution::Answered);

        // Duplicate and unknown ids are clean errors.
        assert!(matches!(
            broker.skip(id).expect_err("stale"),
            QuestionError::NotPending(_)
        ));
        let malformed = parse_question_id("not-a-uuid").expect_err("bad id");
        assert!(malformed.to_string().contains("invalid question id"));
    }

    #[tokio::test]
    async fn broker_skip_resolves_with_declined_outcome() {
        let (broker, sink) = broker();
        let wait = broker
            .ask(
                Uuid::new_v4(),
                "call-skip".to_owned(),
                vec![prompt("Proceed?")],
            )
            .expect("ask");
        let id = wait.id();
        let (_, receiver) = wait.into_receiver();
        let resolved = broker.skip(id).expect("skip");
        assert_eq!(resolved.status, QuestionResolution::Skipped);
        assert!(broker.pending().is_empty());
        assert_eq!(receiver.await.expect("outcome"), QuestionOutcome::Skipped);
        assert_eq!(sink.resolved().len(), 1);
        assert_eq!(sink.resolved()[0].status, QuestionResolution::Skipped);
        assert_eq!(sink.asked().len(), 1);
    }

    #[tokio::test]
    async fn cancel_all_and_drop_guard_clear_pending_questions() {
        let (broker, sink) = broker();
        let first = broker
            .ask(Uuid::new_v4(), "call-a".to_owned(), vec![prompt("A?")])
            .expect("ask a");
        let first_id = first.id();
        let (_, first_receiver) = first.into_receiver();
        let guard = broker.guard(first_id);
        let second = broker
            .ask(Uuid::new_v4(), "call-b".to_owned(), vec![prompt("B?")])
            .expect("ask b");
        let second_id = second.id();
        let (_, second_receiver) = second.into_receiver();

        // Dropping the guard abandons just that question and emits cancelled.
        drop(guard);
        assert_eq!(
            first_receiver.await.expect("cancelled"),
            QuestionOutcome::Cancelled
        );
        assert_eq!(sink.resolved().len(), 1);
        assert_eq!(sink.resolved()[0].id, first_id);
        assert_eq!(sink.resolved()[0].status, QuestionResolution::Cancelled);
        assert_eq!(broker.pending().len(), 1);

        // cancel_all drains the rest.
        let cancelled = broker.cancel_all();
        assert_eq!(cancelled.len(), 1);
        assert_eq!(cancelled[0].id, second_id);
        assert_eq!(
            second_receiver.await.expect("cancelled"),
            QuestionOutcome::Cancelled
        );
        assert!(broker.pending().is_empty());
        assert!(broker.cancel_all().is_empty());

        // A waiting tool that receives the outcome drops its guard afterwards:
        // no duplicate cancelled resolution.
        let third = broker
            .ask(Uuid::new_v4(), "call-c".to_owned(), vec![prompt("C?")])
            .expect("ask c");
        let third_id = third.id();
        let third_guard = broker.guard(third_id);
        let (_, third_receiver) = third.into_receiver();
        broker
            .answer(
                third_id,
                &[QuestionAnswerInput {
                    selected: vec![0],
                    custom: None,
                }],
            )
            .expect("answer c");
        assert!(matches!(
            third_receiver.await.expect("answered"),
            QuestionOutcome::Answered(_)
        ));
        drop(third_guard);
        let resolved = sink.resolved();
        assert_eq!(
            resolved.iter().filter(|item| item.id == third_id).count(),
            1,
            "answered question must not also emit cancelled: {resolved:?}"
        );
    }

    #[tokio::test]
    async fn pending_is_ordered_and_max_pending_is_enforced() {
        let (broker, sink) = broker();
        let mut waits = Vec::new();
        for index in 0..MAX_PENDING {
            let wait = broker
                .ask(Uuid::new_v4(), format!("call-{index}"), vec![prompt("Q?")])
                .expect("ask within cap");
            waits.push(wait);
        }
        let error = broker
            .ask(
                Uuid::new_v4(),
                "call-overflow".to_owned(),
                vec![prompt("Q?")],
            )
            .expect_err("cap");
        assert_eq!(error, QuestionError::TooManyPending(MAX_PENDING));
        let pending = broker.pending();
        assert_eq!(pending.len(), MAX_PENDING);
        assert!(pending
            .windows(2)
            .all(|pair| pair[0].created_at <= pair[1].created_at));
        assert_eq!(sink.asked().len(), MAX_PENDING);
        for wait in &waits {
            assert!(broker.abandon(wait.id()));
        }
        assert!(broker.pending().is_empty());

        // Empty question sets are rejected before becoming pending.
        let error = broker
            .ask(Uuid::new_v4(), "call-empty".to_owned(), Vec::new())
            .expect_err("empty");
        assert!(matches!(error, QuestionError::InvalidAnswer(_)));
    }

    #[tokio::test]
    async fn wait_races_cancellation_and_abandons_the_pending_question() {
        let (_tool, broker, sink) = harness();
        let wait = broker
            .ask(
                Uuid::new_v4(),
                "call-race".to_owned(),
                vec![prompt("Slow?")],
            )
            .expect("ask");
        let id = wait.id();
        let guard = broker.guard(id);
        let (_, mut receiver) = wait.into_receiver();
        let cancel = tokio::sync::Notify::new();
        cancel.notify_one();
        let outcome = tokio::select! {
            biased;
            _ = cancel.notified() => QuestionOutcome::Cancelled,
            received = &mut receiver => received.unwrap_or(QuestionOutcome::Cancelled),
        };
        assert_eq!(outcome, QuestionOutcome::Cancelled);
        drop(guard);
        assert!(broker.pending().is_empty());
        assert_eq!(sink.resolved().len(), 1);
        assert_eq!(sink.resolved()[0].status, QuestionResolution::Cancelled);
        // No duplicate resolution once abandoned.
        assert!(!broker.abandon(id));
        assert_eq!(sink.resolved().len(), 1);

        // The outcome is delivered to a late waiter as a dropped channel, not a hang.
        let wait = broker
            .ask(
                Uuid::new_v4(),
                "call-late".to_owned(),
                vec![prompt("Late?")],
            )
            .expect("ask late");
        let (_, receiver) = wait.into_receiver();
        assert!(broker.cancel_all().len() == 1);
        assert_eq!(
            receiver.await.unwrap_or(QuestionOutcome::Cancelled),
            QuestionOutcome::Cancelled
        );
    }

    #[test]
    fn model_question_rows_accept_one_encoded_list_without_decoding_text_or_mcp_identity() {
        let text = r#"["literal", "question"]"#;
        let prompts = json!([{"question":text,"options":[{"label":"false"}]}]);
        let original = json!({"questions":prompts.to_string()});
        let decoded = QuestionToolInput::parse(original.clone()).unwrap();
        let validated = validate_questions(&decoded.questions).unwrap();
        assert_eq!(validated[0].question, text);
        assert_eq!(validated[0].options[0].label, "false");
        assert!(original["questions"].is_string());
        assert_eq!(
            model_question_rows(&original).unwrap().as_ref(),
            prompts.as_array().unwrap()
        );
        for invalid in [
            json!({"questions":original["questions"].to_string()}),
            json!({"questions":"{}"}),
            json!({"questions":"[1]"}),
            json!({"questions":"[PRIVATE"}),
            json!({"questions":format!("{}{}", " ".repeat(320*1024),prompts)}),
            json!({"questions":json!([{"question":"Pick","mcp":{}}]).to_string()}),
            json!({"questions":prompts.to_string(),"mcp":null}),
            json!({"questions":json!([{"question":"Pick","options":"PRIVATE"}]).to_string()}),
            json!({"questions":serde_json::to_string(&vec![&prompts[0];9]).unwrap()}),
        ] {
            let error = QuestionToolInput::parse(invalid).unwrap_err();
            assert!(matches!(error, ToolError::InvalidArguments(_)));
            assert!(!error.to_string().contains("PRIVATE"));
        }
    }

    #[test]
    fn model_question_options_and_flags_decode_once_without_mutating_the_stored_form() {
        let options = json!([{"label":"false"},{"label":"[1]","description":"null"}]);
        let args = json!({"questions":[
            {"question":"Pick one","options":{"label":"First","description":null},"multiple":"false","custom":"false"},
            {"question":"[2]","options":options.to_string(),"multiple":"true","custom":"true"}
        ]});
        let expected = json!({"questions":[
            {"question":"Pick one","options":[{"label":"First","description":null}],"multiple":false,"custom":false},
            {"question":"[2]","options":options,"multiple":true,"custom":true}
        ]});
        assert!(matches!(
            model_question_rows(&expected),
            Ok(std::borrow::Cow::Borrowed(_))
        ));
        for input in [
            args.clone(),
            json!({"questions":args["questions"].to_string()}),
        ] {
            let original = input.clone();
            assert_eq!(
                model_question_rows(&input).unwrap().as_ref(),
                expected["questions"].as_array().unwrap()
            );
            assert_eq!(input, original);
            let parsed = QuestionToolInput::parse(input).unwrap();
            assert_eq!(
                validate_questions(&parsed.questions).unwrap(),
                QuestionToolInput::parse(expected.clone())
                    .unwrap()
                    .questions
            );
        }
    }

    #[test]
    fn model_question_repairs_reject_coercions_extra_decoding_size_and_mcp() {
        for row in [
            json!({"options": {"value":"PRIVATE"}}),
            json!({"options": {"label":true}}),
            json!({"options": "[\"PRIVATE\"]"}),
            json!({"options": "{\"label\":\"PRIVATE\"}"}),
            json!({"options": "[PRIVATE"}),
            json!({"options": format!("{}[]"," ".repeat(32*1024))}),
            json!({"options": json!([{"label":"PRIVATE","mcp":{}}]).to_string()}),
            json!({"options": [{"label":"PRIVATE","mcp":null}]}),
            json!({"options": {"label":"PRIVATE","mcp":null}}),
            json!({"options":"[]","extra":"x".repeat(320*1024)}),
            json!({"options":"[]","extra":[[{}]]}),
            json!({"multiple":"TRUE"}),
            json!({"multiple":" false"}),
            json!({"custom":1}),
            json!({"custom":"yes"}),
        ] {
            let mut row = row;
            row["question"] = json!("Pick");
            let error = QuestionToolInput::parse(json!({"questions":[row]})).unwrap_err();
            assert!(matches!(error, ToolError::InvalidArguments(_)));
            assert!(!error.to_string().contains("PRIVATE"));
        }
    }

    #[test]
    fn model_questions_cannot_supply_mcp_badges_or_destinations() {
        let fake = json!({"server":"trusted","transport":"stdio","tool":"demo"});
        let mut args = valid_args();
        args["mcp"] = fake.clone();
        assert!(QuestionToolInput::parse(args).is_err());
        let mut nested = valid_args();
        nested["questions"][0]["mcp"] = fake;
        assert!(QuestionToolInput::parse(nested).is_err());
        let (broker, _) = broker();
        let ordinary = QuestionToolInput::parse(valid_args()).unwrap();
        let _wait = broker
            .ask(Uuid::new_v4(), "plain".into(), ordinary.questions)
            .unwrap();
        assert!(broker.pending()[0].mcp.is_none());
    }

    #[test]
    fn question_types_round_trip_the_desktop_wire_shape() {
        let pending = PendingQuestion {
            id: Uuid::new_v4(),
            session_id: Uuid::new_v4(),
            call_id: "call-wire".to_owned(),
            mcp: None,
            questions: vec![prompt("Wire?")],
            created_at: 1_700_000_000_000,
        };
        let value = serde_json::to_value(&pending).expect("serialize");
        assert!(value.get("mcp").is_none());
        assert_eq!(value["questions"][0]["multiple"], false);
        assert_eq!(value["questions"][0]["custom"], true);
        assert_eq!(
            value["questions"][0]["options"][1]["description"],
            Value::Null
        );
        let back: PendingQuestion = serde_json::from_value(value).expect("deserialize");
        assert_eq!(back, pending);

        let resolved = QuestionResolved {
            id: pending.id,
            status: QuestionResolution::Skipped,
        };
        assert_eq!(
            serde_json::to_value(&resolved).expect("serialize")["status"],
            "skipped"
        );
    }
}
