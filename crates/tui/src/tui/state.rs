//! Terminal-free application state, event reducer and overlays.
//!
//! [`AppState`] is the single source of truth the renderer draws and the key
//! handler mutates. It intentionally knows nothing about the terminal or the
//! async runtime: [`AppState::apply_event`] folds [`AgentEvent`]s into the
//! transcript/tool cards/token totals/permission modal, and the key handler
//! returns [`Effect`] values that the async host executes against the
//! `Runtime` (send a prompt, cancel, switch mode/model/session, undo, compact,
//! answer a permission prompt).
//!
//! This split is what makes the whole UI deterministic to test with
//! `ratatui::backend::TestBackend` and directly-constructed key events.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::Value;
use uuid::Uuid;

#[path = "stash.rs"]
pub(in crate::tui) mod stash;

use opencode_core::event::{AgentEvent, TurnStopReason};
use opencode_core::message::{Message, MessagePart, Role, TokenUsage, ToolResultImage};
use opencode_core::mode::AgentMode;
use opencode_core::model::ModelSpec;
use opencode_core::permission::{PermissionDecision, PermissionRequest};
use opencode_core::provider::ReasoningEffort;
use opencode_core::todo::TodoItem;
use opencode_integrations::config::{expand_command_template, parse_command_draft};
use opencode_integrations::env_secrets::{EnvSecretScope, MAX_ENV_SECRET_VALUE_BYTES};
use opencode_storage::repository::{SessionRecord, SqliteRepository};

use crate::questions::{PendingQuestion, QuestionAnswerInput, QuestionPrompt, QuestionResolved};
use crate::secrets::{PendingSecretRequest, SecretRequestResolved};
use crate::tui::completions::{
    filter_slash_by, tui_builtin_commands, BuiltinCommand, FileMatch, SlashCommand,
    SlashCommandKind,
};
use crate::tui::sessions::{
    filter_session_indices, session_subtree_ids, sort_sessions_newest_first,
    validate_session_title, SessionAction, SessionTitleEditor, MAX_SESSION_FILTER_CHARS,
    SESSION_DELETE_BUSY_MESSAGE,
};

/// How long the second Esc / Ctrl+C press may follow the first to quit.
pub const INTERRUPT_WINDOW: Duration = Duration::from_millis(900);

/// Fallback page size until the first interactive render.
pub const PAGE_LINES: usize = 10;

/// Default lines scrolled per mouse-wheel notch.
pub const MOUSE_SCROLL_LINES: usize = 3;

/// Maximum number of composer rows kept visible before scrolling internally.
pub const MAX_COMPOSER_ROWS: usize = 5;

/// One loaded agent row for the T98 `/agent` picker and typed-command
/// validation. The default Build agent is always the first row
/// (`id: "build"`, `primary: true`); loaded custom definitions follow in
/// deterministic name order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentChoice {
    /// Runtime agent id: `"build"` for the default, otherwise the custom
    /// definition name (`.opencode/agents/<name>.md`).
    pub id: String,
    /// One-line description (custom definitions: their `description`).
    pub description: String,
    /// Effective model id for this agent (resolved custom model override or
    /// the runtime's selected model).
    pub model: String,
    /// Compact tool-policy summary (`Full toolset` / `Only: read, glob` / …).
    pub tools: String,
    /// Whether this agent can be selected as the main chat agent
    /// (`mode: primary` or `mode: all`; Build is always primary).
    pub primary: bool,
}

/// A validated, expanded typed custom command ready for the host (T98).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandInvocation {
    /// Command name without the leading slash.
    pub name: String,
    /// Raw composer draft (`/name args…`) kept so the host can restore the
    /// composer for editing when execution cannot start.
    pub draft: String,
    /// Expanded prompt template (arguments substituted; append fallback).
    pub prompt: String,
    /// `agent` frontmatter override (`None` = the session's active agent).
    pub agent: Option<String>,
    /// `model` frontmatter override (`None` = the agent/session model).
    pub model: Option<String>,
    /// `subtask` frontmatter: run the expanded prompt as a real child task.
    pub subtask: bool,
    /// Child-session title for subtask commands (description or `/name`).
    pub title: String,
}

/// Result of interpreting the composer draft as a typed custom command at
/// Enter time (T98).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CustomCommandSubmit {
    /// The draft is not a typed `/custom args` command; send it as an ordinary
    /// prompt.
    NotCommand,
    /// The draft matched a custom command but failed validation (agent/model);
    /// an error notice was pushed and the composer text is preserved.
    Rejected,
    /// Expanded and validated; the host must run this invocation.
    Run(CommandInvocation),
}

/// Clipboard requests contain no transcript or credential data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyTarget {
    Reply,
    Id,
    /// A fresh CLI invocation bound to the open top-level chat.
    Resume,
    Chat,
    /// Open a separate local review. This alone cannot copy a path.
    Directory,
}

/// Navigate relationships using fresh, workspace-scoped session rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelativeSession {
    Parent,
    FirstChild,
    PreviousSibling,
    NextSibling,
}

/// Actions requiring exclusive use of the foreground terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalAction {
    /// Edit a prompt, leaving its attachments and history in memory.
    Editor {
        /// Strip a leading slash command when invoked through the palette.
        slash: bool,
    },
    /// Return control to the invoking shell until continued in the foreground.
    #[cfg(unix)]
    Suspend,
}

/// Navigation across currently open sessions in this workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TabAction {
    Browse {
        query: String,
        focus: Option<Uuid>,
    },
    Closed {
        query: String,
        focus: Option<Uuid>,
    },
    Restore(Uuid),
    Inspect(Uuid),
    /// Consume a one-shot request to edit the foreground chat title.
    RenameActive(Uuid),
    Move {
        id: Uuid,
        anchor: Uuid,
        query: Option<String>,
    },
    History {
        forward: bool,
    },
    Select(Uuid),
    Slot(usize),
    Cycle {
        reverse: bool,
        unread: bool,
    },
    Close(Uuid),
    Reopen,
}

/// The picker binds a slot to the chat the user saw before a refresh.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PinSource {
    Shortcut,
    Command,
    Picker(Uuid),
}

/// A single submitted draft. Occupied UTF-8 byte ranges belong only to this
/// text, never to a later submission with the same spelling.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Submission {
    pub(super) text: String,
    pub(super) occupied: Vec<std::ops::Range<usize>>,
    // A subset of occupied. Only tokens picked from the worker list count.
    pub(super) workers: Vec<std::ops::Range<usize>>,
}

impl std::ops::Deref for Submission {
    type Target = str;

    fn deref(&self) -> &str {
        &self.text
    }
}

impl Submission {
    pub(super) fn into_effect(self) -> Effect {
        if self.occupied.is_empty() {
            Effect::SendPrompt(self.text)
        } else {
            Effect::SendMarkedPrompt(self)
        }
    }
}

/// One user-visible action the async host must perform against the runtime.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    /// Review one completed tool result identified in a painted viewport.
    InspectToolOutput(Box<super::tool_output::Source>),
    /// Open a stopped shell receipt on a direct, reviewed key press.
    ExpandStoppedShell(Box<super::tool_output::Source>),
    /// Consume the visible summary command on the originating physical key.
    ToggleVisibleSummary,
    /// Open or collapse the painted group through an explicit palette choice.
    ToggleVisibleGroup,
    /// Toggle just the collapsed headings of a painted activity group.
    ToggleActivity(Box<super::tool_output::ActivityTarget>),
    /// Revalidate both sides before switching or closing an open session.
    Tab { session: Uuid, action: TabAction },
    /// Browse this chat's fork links or visit the last displayed selection.
    Lineage { session: Uuid, ticket: Option<Uuid> },
    /// A single-use request from the saved draft picker, never the text itself.
    SavedDraft(Uuid),
    /// Ask for a local price confirmation without sending the draft.
    ReviewFast { session: Uuid, slash: bool },
    /// Authorize only the previously displayed review with this id.
    ConfirmFast(Uuid),
    /// Review the same editor selection shown by the composer.
    EditorLines(Uuid),
    /// Open a write-only local form. A secret name is the only accepted argument.
    OpenCredentials {
        session: Uuid,
        command: super::credentials::Command,
    },
    /// Resolve a one-use model-picker request against the trusted catalog.
    ConnectModel(Uuid),
    /// Single-use authorization for a public listing or a confirmed local addition.
    GatewayModels(Uuid),
    /// The typed value stays in its form until the host verifies this ticket.
    SaveCredentials(Uuid),
    /// Inspect only the global server definitions already loaded by this runtime.
    OpenMcp { session: Uuid, query: String },
    /// Inspect the current connection catalog without opening connection management.
    ShowMcpStatus(Uuid),
    /// Review this exact typed command. Arguments stay out of effects.
    ReviewMcpPrompt(Uuid),
    /// Fetch from the reviewed server on an explicit confirmation.
    FetchMcpPrompt(Uuid),
    /// Submit the separately reviewed response as inert user text.
    SendMcpPrompt(Uuid),
    /// Apply only the currently armed, displayed review.
    ToggleMcp(Uuid),
    /// Inspect a failed connection or act on a fully reviewed summary.
    McpHelp(Uuid),
    /// Confirm or perform a workspace operation scoped to the displayed root.
    Workspace {
        session: Uuid,
        action: super::workspace::WorkspaceAction,
    },
    /// Temporarily leave the interactive screen.
    Terminal(TerminalAction),
    /// Run a turn with the given prompt on the current runner/session.
    SendPrompt(String),
    /// An explicit file selection occupies one or more potential skill mentions.
    SendMarkedPrompt(Submission),
    /// Verify the active direct route before accepting a draft with audio or video.
    SendRecordings(Box<super::attachments::RecordingSend>),
    /// Run the current shell draft locally. Keep the text out of debug events.
    RunShell { session: Uuid },
    /// Request admission of the displayed draft to the active parent turn.
    /// The host clears the draft only after the runner accepts it.
    Steer { session: Uuid, ticket: Uuid },
    /// A receipt or single-use withdrawal ticket from a physical key.
    PendingSteer(Uuid),
    /// Review a locally interrupted direct prompt. No prompt text is carried.
    ReviewInterruption(Uuid),
    /// The original physical keystroke can open a preview, never perform a redo.
    ReviewTurnRedo(Uuid),
    /// Bring one unconfirmed direct steer back to its own idle chat.
    RestoreSteer { session: Uuid, receipt: Uuid },
    /// Transfer only the foreground shells visible when the key was pressed.
    BackgroundShells {
        session: Uuid,
        message: Uuid,
        calls: Vec<String>,
    },
    /// Revalidate the displayed session and pending prompts before editing.
    Queue(super::queue::QueueRequest),
    /// Open or redeem a one-time review of a queued mid-turn steer.
    QueueSteer(Uuid),
    /// Append one painted row to an existing draft after host revalidation.
    AppendQueued(Uuid),
    /// Authorize one current background-shell review or stop request.
    Jobs(Uuid),
    /// Review a local terminal action. Never carries a shell command.
    OpenTerminal {
        session: Uuid,
        action: Option<String>,
    },
    /// Act on a single pending worker picker request.
    Workers(Uuid),
    /// Open only the change review requested by this terminal.
    Diff(Uuid),
    /// Convert a confirmed, displayed snapshot into an editable draft.
    DraftGitReview(Uuid),
    /// Review terminal chat actions for the displayed primary session.
    OpenHandoffs(Uuid),
    /// Redeem a single approval for the currently displayed change.
    SaveHandoffs(Uuid),
    /// Review saved groups in the current project.
    OpenApprovals(Uuid),
    /// Check the official release feed from a local user action.
    CheckUpdate(Uuid),
    /// Confirm the visible version of a single reviewed release.
    InstallUpdate(Uuid),
    /// Redeem one approval removal after its impact was shown.
    ForgetApprovals(Uuid),
    /// Review or send the approved, one-use side question.
    Aside(Uuid),
    /// A key-bound copy or fresh edit of a visible side answer.
    AsideAnswer(Uuid),
    /// A physical control in the private /btw dialog. Never a paid send.
    AsideSaved(Uuid),
    /// One physical opt-in, lookup approval, or separately priced side request.
    AsideLookup(Uuid),
    /// One host action bound to a visible local goal panel.
    Goal(Uuid),
    /// Browse already visible attachments or confirm removal of a staged file.
    Media {
        session: Uuid,
        action: super::media::MediaAction,
    },
    /// Stage a local image or PDF. Like recordings, never carry a selected
    /// path past the lifetime of the exact command that authorized it.
    AttachFile {
        session: Uuid,
        command: Uuid,
        batch: Uuid,
    },
    /// Only an explicit leader key can start a one-path local review.
    ReviewAttachment(Uuid),
    /// The selected path stays in the composer until explicit admission.
    AttachRecording {
        session: Uuid,
        command: Uuid,
        batch: Uuid,
    },
    /// Read an image only after an explicit user action in this prompt.
    PasteImage { session: Uuid, slash: bool },
    /// Read local text or an image only on an explicit terminal Ctrl+V.
    PasteClipboard(Uuid),
    /// T98: run a typed custom command's expanded prompt with its
    /// per-invocation agent/model/plan/subtask overrides.
    SendCommand(CommandInvocation),
    /// T98: switch the session's primary agent (`None` = Build/default).
    /// Persisted to the `session_agents` sidecar and applied to the next turn.
    SetAgent(Option<String>),
    /// Call `runner.cancel()` for the active turn.
    CancelTurn,
    /// Change the directory for the current session only.
    ChangeDirectory { session: Uuid, path: Option<String> },
    /// Query the active runner rather than the default catalog model.
    OpenVariants,
    /// Load skill metadata for the local picker.
    OpenSkills(String),
    /// Recheck a particular selection against current files and agent access.
    InsertSkill { ticket: Uuid, index: usize },
    /// Set an in-memory reasoning preference for this chat.
    SetVariant(Option<ReasoningEffort>),
    /// Move the active runner to its next supported effort, including Default.
    CycleVariant,
    /// Show local session information.
    ShowStatus,
    /// Open the project README on an explicit key press in help.
    OpenDocs(Uuid),
    /// Read a scoped usage report for this specific view and date range.
    ReadStats(Uuid),
    /// Copy a redacted overview only from the active debug view.
    CopyDebug(Uuid),
    /// Copy from the current view only.
    Copy(CopyTarget),
    /// Confirm the current painted folder, never a path from a draft.
    CopyDirectory(Uuid),
    /// Configure or confirm a readable transcript export for this chat.
    Export {
        session: Uuid,
        action: super::export::Action,
    },
    /// Leave the TUI (idle double-tap Esc / Ctrl+C or confirmed /exit).
    Quit,
    /// Apply a mode switch (`runner.set_mode` also persists it).
    SetMode(AgentMode),
    /// Create a fresh session and clear the transcript.
    NewSession,
    /// Copy the displayed chat through an optional one-based user turn.
    Fork {
        session: Uuid,
        through: Option<std::num::NonZeroUsize>,
    },
    /// Preview or confirm the selected boundary of a checked local fork.
    ForkPicker {
        session: Uuid,
        action: super::fork_picker::Action,
    },
    /// Load the session list and open the manager overlay.
    OpenSessions,
    /// Search saved messages, or revisit the exact row selected in a private picker.
    SavedSearch(Uuid),
    /// Switch an idle picker between current and all projects. No chat opens.
    SessionScope { session: Uuid, all: bool },
    /// Verify the exact local record selected after a change of scope.
    OpenScopedSession { ticket: Uuid, id: Uuid },
    /// Open the workspace session picker at an exact ID without switching.
    FindSession { session: Uuid, id: Uuid },
    /// Resolve one literal chat reference in this workspace for review.
    FindMention { session: Uuid, id: Uuid },
    /// Recheck the painted tab and owner before following a literal reference.
    MentionTab {
        session: Uuid,
        ticket: Uuid,
        action: TabAction,
    },
    /// Revalidate a single visible file match against the current policy.
    ChooseWorkspaceFile(Uuid),
    /// Continue only the visible review of the current file selection.
    Excerpt {
        request: Uuid,
        action: super::excerpt::Action,
    },
    /// Switch to an existing session and load its messages.
    LoadSession(Uuid),
    /// Inspect a relative of the displayed session without abandoning work.
    OpenRelative {
        session: Uuid,
        relative: RelativeSession,
    },
    /// Persist a session manager F3 choice for the highlighted parent.
    SetSessionArchived {
        /// Top-level session shown in the picker.
        id: Uuid,
        /// Desired status, based on the marker shown to the user.
        archived: bool,
    },
    /// Apply the requested pin state of the exact highlighted parent.
    SessionPin(Uuid),
    /// Visit an unarchived, pinned primary chat in this workspace.
    OpenPin {
        session: Uuid,
        slot: usize,
        source: PinSource,
    },
    /// T117: persist the inline rename from the `/sessions` manager. The host
    /// calls `SqliteRepository::rename_picker_session` (title-only; no runtime
    /// rebuild) and reports the result through `AppState::session_renamed` /
    /// `AppState::session_rename_failed`.
    RenameSession {
        /// Session being renamed.
        id: Uuid,
        /// Trimmed, non-empty title (at most 120 characters).
        title: String,
    },
    /// Capture an exact history revision as deletion confirmation opens.
    PrepareSessionDelete,
    /// T117: delete the session and (through `ON DELETE CASCADE`) its child
    /// sessions, messages, snapshot rows and saved agent choice. The host
    /// refuses to delete the active session while a turn runs and stops the
    /// deleted subtree's background shells after a successful delete.
    DeleteSession {
        /// Session to delete (root of the cascade).
        id: Uuid,
    },
    /// T117: re-read the session list from SQLite for the open `/sessions`
    /// overlay (F5 / Ctrl+R). Keeps the filter query and highlighted session.
    RefreshSessions,
    /// Restore the latest snapshot for the current session.
    Undo,
    /// Redo the most recently undone snapshot for the current session.
    Redo,
    /// Run `runner.compact_now()` for the current session.
    Compact,
    /// Rebuild the runtime/runner with another catalog model.
    SwitchModel(String),
    /// Choose the exact model and effort reviewed together in this picker.
    ApplyModelEffort(Uuid),
    /// Move through recent models without changing their order.
    CycleModel { reverse: bool },
    /// Choose the next available favorite without altering favorite order.
    CycleFavorite { session: Uuid, reverse: bool },
    /// Explicit user action in the selected model picker.
    FavoriteModel(super::models::FavoriteRequest),
    /// Answer a permission prompt through `PermissionEngine::respond`.
    AnswerPermission {
        /// Request id carried by `PermissionRequested`.
        request_id: Uuid,
        /// `Allow`, `AllowAlways` or `Deny`.
        decision: PermissionDecision,
    },
    /// T101: submit the answered ask-user form through `QuestionBroker::answer`.
    AnswerQuestion {
        /// Pending question id carried by `QuestionEvent::Asked`.
        question_id: Uuid,
        /// One answer per question, in question order.
        answers: Vec<QuestionAnswerInput>,
    },
    /// T101: skip the ask-user form through `QuestionBroker::skip`.
    SkipQuestion {
        /// Pending question id carried by `QuestionEvent::Asked`.
        question_id: Uuid,
    },
    /// T111: save the secret the user typed in the masked overlay. The host
    /// writes it straight into the T107 store through
    /// `SecretRequestResponder::answer` (the value is never part of a tool
    /// result or event) and the broker's `Resolved` event closes the overlay.
    AnswerSecretRequest {
        /// Pending secret-request id carried by
        /// `SecretRequestEvent::Requested`.
        secret_request_id: Uuid,
        /// The value the user typed. Write-only: rendered only as bullets and
        /// cleared when the overlay closes.
        value: String,
        /// Scope the user selected in the overlay (`project` or `global`).
        scope: EnvSecretScope,
    },
    /// T111: skip the masked prompt through `SecretRequestBroker::skip`; the
    /// waiting tool resumes with a normal "User declined to provide the
    /// secret." result and the turn continues.
    SkipSecretRequest {
        /// Pending secret-request id carried by
        /// `SecretRequestEvent::Requested`.
        secret_request_id: Uuid,
    },
}

/// Visual severity of a transcript notice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeKind {
    /// Neutral information.
    Info,
    /// Completed action / successful turn.
    Success,
    /// Non-fatal warning or cancellation.
    Warning,
    /// Error.
    Error,
}

/// Lifecycle of one tool card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolStatus {
    /// Tool call started, waiting for completion.
    Running,
    /// A saved call or finished turn has no matching result.
    Unknown,
    /// Tool call completed without an error.
    Completed,
    /// Tool call returned an error.
    Error,
    /// The runner explicitly interrupted this call. Its result is still an error.
    Cancelled,
}

impl ToolStatus {
    fn result(is_error: bool, cancelled: bool) -> Self {
        if cancelled {
            Self::Cancelled
        } else if is_error {
            Self::Error
        } else {
            Self::Completed
        }
    }

    pub(super) fn has_result(self) -> bool {
        matches!(self, Self::Completed | Self::Error | Self::Cancelled)
    }
}

// Only the connection-bound MCP progress adapter sends these three forms.
// Check each append separately: arbitrary text or fragments in the expanded
// details must never become a number on a collapsed row.
#[derive(Clone, PartialEq)]
struct LiveProgress {
    session: Uuid,
    message: Uuid,
    rounds: u8,
    reports: u8,
    reading: Option<Box<str>>,
    shell: Option<opencode_tools::handoff::ForegroundOutput>,
}

impl LiveProgress {
    fn sample<'a>(&mut self, delta: &'a str) -> Option<&'a str> {
        // Keep the bounds of integrations/mcp/{progress,tool}.rs. A first
        // measurement can arrive during an elicitation continuation.
        let value = if self.rounds == 0 {
            self.rounds = if delta.starts_with('\n') { 2 } else { 1 };
            delta
                .strip_prefix('\n')
                .unwrap_or(delta)
                .strip_prefix("MCP progress · ")?
        } else if self.reading.is_none() {
            return None;
        } else if let Some(value) = delta.strip_prefix("\nMCP progress · ") {
            if self.rounds >= 4 {
                return None;
            }
            self.rounds += 1;
            self.reports = 0;
            value
        } else {
            delta.strip_prefix(" → ")?
        };
        if self.reports >= 10 || value.is_empty() || value.len() > 16 {
            return None;
        }
        self.reports += 1;
        if let Some(percent) = value.strip_suffix('%') {
            let n = percent.parse::<u8>().ok()?;
            return (n <= 100 && n.to_string() == percent).then_some(value);
        }
        let (whole, fraction) = value
            .split_once('.')
            .map_or((value, None), |(n, f)| (n, Some(f)));
        if !whole.bytes().all(|b| b.is_ascii_digit()) || whole.len() > 1 && whole.starts_with('0') {
            return None;
        }
        let n = whole.parse::<u64>().ok()?;
        const LIMIT: u64 = 1_000_000_000_000;
        if n > LIMIT
            || fraction.is_some_and(|f| {
                n == LIMIT
                    || !(1..=2).contains(&f.len())
                    || f.ends_with('0')
                    || !f.bytes().all(|b| b.is_ascii_digit())
            })
        {
            return None;
        }
        Some(value)
    }
}

// A ToolCallCompleted event alone cannot distinguish Skip from a reply.
// Keep only the live owner and the broker's verdict, never the answers.
#[derive(Clone, PartialEq)]
struct QuestionReceipt {
    owner: super::tabs::Identity,
    workspace: PathBuf,
    epoch: u64,
    message: Uuid,
    call: Box<str>,
    label: Option<Box<str>>,
}

impl QuestionReceipt {
    fn start(state: &mut AppState, session: Uuid, message: Uuid, call: &str) -> Option<Box<Self>> {
        if !state.busy
            || state.cancelling
            || state.worker_parent.is_some()
            || state.session_id != Some(session)
            || session.is_nil()
            || message.is_nil()
            || call.len() > opencode_core::agent::MAX_TOOL_IDENTITY_BYTES
            || call.trim().is_empty()
        {
            return None;
        }
        // PendingQuestion carries no assistant id. Reusing a call id
        // inside the live turn makes even a previously paired row ambiguous.
        if let Some(first) = state.first_live_tool {
            for entry in state.transcript.get_mut(first..)? {
                if let TranscriptEntry::Tool(card) = entry {
                    if card.call_id == call {
                        card.question_receipt = None;
                        return None;
                    }
                }
            }
        }
        Some(Box::new(Self {
            owner: state.tabs.find(session)?.identity(),
            workspace: state.workspace_root.clone(),
            epoch: state.transcript_epoch,
            message,
            call: call.into(),
            label: None,
        }))
    }

    fn current(&self, state: &AppState, card: &ToolCard) -> bool {
        state.session_id == Some(self.owner.id)
            && state.transcript_epoch == self.epoch
            && state.workspace_root == self.workspace
            && state.worker_parent.is_none()
            && state
                .tabs
                .find(self.owner.id)
                .is_some_and(|tab| tab.identity() == self.owner)
            && card.name == "question"
            && card.call_id == self.call.as_ref()
            && card.message_id == Some(self.message)
    }
}

#[derive(Default)]
struct FilePresentation {
    heading: Option<Box<diff::PatchHeading>>,
    fold: bool,
}

struct SavedReviewHint {
    index: usize,
    origin: diff::Origin,
}

impl std::fmt::Debug for SavedReviewHint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SavedReviewHint").finish_non_exhaustive()
    }
}

// A proposal label is separate from every receipt or diff capability.
// It cannot prove that the requested operation happened.
#[derive(Clone, PartialEq)]
struct PatchRequest {
    origin: diff::Origin,
    message: Uuid,
    call: Box<str>,
    label: Box<str>,
}

/// An imported assistant batch can reuse a tool call ID. Equal requests
/// retain legacy FIFO pairing. Different arguments for the same name and
/// ID leave no way to tell which request produced a receipt: parallel
/// tools can return out of order. Compare borrowed data once per batch.
fn conflicting_calls(parts: &[MessagePart]) -> HashSet<(&str, &str)> {
    let mut first = HashMap::new();
    let mut conflicts = HashSet::new();
    if parts.len() < 2 {
        return conflicts;
    }
    for part in parts {
        if let MessagePart::ToolCall {
            call_id,
            name,
            arguments,
        } = part
        {
            let key = (call_id.as_str(), name.as_str());
            if *first.entry(key).or_insert(arguments) != arguments {
                conflicts.insert(key);
            }
        }
    }
    conflicts
}

/// One collapsible tool-call card.
#[derive(Clone, PartialEq)]
pub struct ToolCard {
    /// Owning assistant message. Only live cards have a start instant.
    pub message_id: Option<Uuid>,
    /// Provider tool-call id.
    pub call_id: String,
    /// Tool name (`read`, `edit`, `bash`, ...).
    pub name: String,
    /// Raw JSON arguments as emitted in `ToolCallStarted`.
    pub arguments: Value,
    // Checked once on receipt. Never format the original arguments on redraw.
    pub(super) argument_label: Box<str>,
    /// Current lifecycle status, including a nonzero foreground command.
    pub status: ToolStatus,
    pub(super) exit_code: Option<u32>,
    pub(super) conflicting_call: bool,
    /// Latest `ToolCallProgress` text (cleared on completion).
    pub progress: String,
    live_progress: Option<Box<LiveProgress>>,
    /// Final tool output (or partial progress text when running).
    pub output: String,
    /// Optional unified diff emitted by mutating tools.
    pub diff: Option<String>,
    // Only exact paired live events can authorize an in-memory review.
    diff_origin: Option<diff::Origin>,
    // Replay retains only a compact binding. Never populate diff from
    // saved rows or let a replay authorize a matching late live event.
    saved_change: Option<Box<opencode_storage::repository::SavedChangeKey>>,
    patch_heading: Option<Box<diff::PatchHeading>>,
    patch_request: Option<Box<PatchRequest>>,
    task_receipt: Option<Box<super::todos::Receipt>>,
    question_receipt: Option<Box<QuestionReceipt>>,
    /// Whether the tool reported an error.
    pub is_error: bool,
    /// Whether the tool output was truncated by the runtime.
    pub truncated: bool,
    /// Tool-result images use text markers in the transcript. The media
    /// browser can preview a visible result without reopening any paths.
    pub images: Vec<ToolResultImage>,
    /// Whether the card body is currently expanded.
    pub expanded: bool,
    /// Wall-clock duration measured from `ToolCallStarted` to completion.
    pub duration_ms: Option<u64>,
    /// Local receipt time of `ToolCallStarted` (for the running spinner).
    pub started_at: Option<Instant>,
}

impl std::fmt::Debug for ToolCard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ToolCard")
            .field("message_id", &self.message_id)
            .field("status", &self.status)
            .field("images", &self.images.len())
            .finish_non_exhaustive()
    }
}

// One guard per replay or live event. Todo-only replays can share the
// protected values without building a second set of redaction needles.
#[derive(Default)]
struct LabelProtection {
    values: super::editor::ProtectedValues,
    redactor: std::cell::OnceCell<opencode_core::secret_redaction::Redactor>,
}

impl LabelProtection {
    fn new(values: super::editor::ProtectedValues) -> Self {
        Self {
            values,
            redactor: std::cell::OnceCell::new(),
        }
    }

    fn allows(&self, raw: &str, inspected: &str) -> bool {
        let redactor = self.redactor.get_or_init(|| self.values.output_redactor());
        if (raw != inspected || raw == ".")
            && (self.values.contains_diff_value(raw)
                || (redactor.is_active() && redactor.redact(raw) != raw))
        {
            return false;
        }
        raw == "." || diff::git_path(inspected, &self.values, redactor)
    }
}

fn simple_label(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 512
        && !s.contains([
            '\\', ':', '@', '?', '#', '%', '=', '$', '`', '<', '>', '"', '|',
        ])
        && !crate::questions::has_forbidden_control(s, false)
}

// Resolve a fixed set of scalar fields. Never descend into tool data or
// serialize an object, even when it contains extra flattened options.
fn argument_label<'a>(
    name: &str,
    arguments: &Value,
    standalone: bool,
    protect: impl FnOnce() -> Option<&'a LabelProtection>,
) -> (
    Box<str>,
    Option<&'a opencode_core::secret_redaction::Redactor>,
) {
    let Some(fields) = arguments.as_object().filter(|map| map.len() <= 32) else {
        return (Box::default(), None);
    };
    let text = |key: &str| fields.get(key).and_then(Value::as_str);
    let bytes = |key: &str, alias: &str| match (fields.get(key), fields.get(alias)) {
        (Some(Value::String(body)), None) | (None, Some(Value::String(body))) => Some(body.len()),
        _ => None,
    };
    let size = match name {
        "write" => text("content").map(|body| format!("{} B", body.len())),
        "edit" => bytes("old_string", "oldString")
            .zip(bytes("new_string", "newString"))
            .map(|(old, new)| format!("{old} → {new} B")),
        "apply_patch" => bytes("patch", "patchText").map(|bytes| format!("{bytes} B")),
        _ => None,
    };
    let target = match name {
        // Older callers can supply a file-only label. This never changes
        // the tool's actual argument schema or permission target.
        "read" if fields.len() == 1 && !fields.contains_key("path") => {
            text("file_path").or_else(|| text("filePath"))
        }
        "read" | "list" | "write" | "edit" | "cd" => text("path"),
        "glob" | "grep" => text("pattern").or_else(|| text("path")),
        // Standalone cards also accept a path as their sole display metadata.
        // Neither command text nor URLs, prompts or nested values qualify.
        "bash" | "webfetch" | "question" | "request_secret" if standalone && fields.len() == 1 => {
            text("path")
        }
        _ => None,
    };
    // Reject the complete field before potentially reading the profile.
    // A prefix check could expose part of a credential crossing the bound.
    let mut approved = None;
    let target = target.filter(|s| simple_label(s)).filter(|s| {
        // Avoid treating a standalone card's own public tool name as a
        // credential marker. Always check the whole value against the store.
        let relative = s.strip_prefix("./").unwrap_or(s);
        let inspected = if standalone {
            relative
                .strip_prefix(name)
                .filter(|tail| tail.starts_with(['-', '_']))
                .unwrap_or(relative)
        } else {
            relative
        };
        approved = protect().filter(|guard| guard.allows(s, inspected));
        approved.is_some()
    });
    // Offset can be negative and directory pagination uses the same
    // fields. Describe the request, never an inferred returned line range.
    let size = if !standalone
        && name == "read"
        && target.is_some()
        && fields
            .keys()
            .all(|key| matches!(key.as_str(), "path" | "offset" | "limit"))
    {
        match (fields.get("offset"), fields.get("limit")) {
            (Some(offset), Some(limit)) => offset
                .as_i64()
                .filter(|n| *n != 0)
                .zip(limit.as_u64().filter(|n| *n > 0))
                .map(|(start, max)| format!("offset {start} · limit {max}")),
            (Some(offset), None) => offset
                .as_i64()
                .filter(|n| *n != 0)
                .map(|n| format!("offset {n}")),
            (None, Some(limit)) => limit
                .as_u64()
                .filter(|n| *n > 0)
                .map(|n| format!("limit {n}")),
            _ => None,
        }
        .filter(|range| approved.is_some_and(|guard| !guard.values.contains_diff_value(range)))
    } else {
        size
    };
    let label = match (target, size) {
        (Some(path), Some(size)) => format!("{path} · {size}").into(),
        (Some(path), None) => path.into(),
        (None, Some(size)) => size.into(),
        (None, None) => Box::default(),
    };
    // Only an approved target can carry the existing display guard forward.
    // A byte count can look exactly like a file name.
    (label, approved.and_then(|guard| guard.redactor.get()))
}

impl ToolCard {
    pub(super) fn task_label(&self, state: &AppState, entry: usize, room: usize) -> Option<&str> {
        let receipt = self.task_receipt.as_ref()?;
        let owner = self.message_id?;
        if self.name != "todowrite"
            || self.status != ToolStatus::Completed
            || self.is_error
            || self.truncated
            || owner.is_nil()
            || !state.bookmark_rows_valid
            || state.paired_outputs.get(&entry) != Some(&owner)
        {
            return None;
        }
        receipt.label(state, room)
    }

    pub(super) fn question_label(&self, state: &AppState, entry: usize) -> Option<&str> {
        let receipt = self.question_receipt.as_ref()?;
        if !receipt.current(state, self)
            || self.status != ToolStatus::Completed
            || self.is_error
            || self.truncated
            || state.quiet_mini()
            || state.view.hide_tool_details
            || state.paired_outputs.get(&entry) != Some(&receipt.message)
        {
            return None;
        }
        receipt.label.as_deref()
    }

    fn capture_patch_request<'a>(
        &mut self,
        state: &AppState,
        session: Uuid,
        protect: impl FnOnce() -> Option<&'a LabelProtection>,
    ) {
        use opencode_tools::apply_patch::{single_file_request, FileAction};
        if self.name != "apply_patch"
            || self.call_id.is_empty()
            || self.call_id.len() > 256
            || state.quiet_mini()
            || state.view.hide_tool_details
        {
            return;
        }
        let Some(origin) = diff::Origin::start(state, session, &self.name) else {
            return;
        };
        let Some(message) = self.message_id.filter(|id| !id.is_nil()) else {
            return;
        };
        let Some(fields) = self.arguments.as_object().filter(|args| args.len() == 1) else {
            return;
        };
        let Some((kind, path)) = fields
            .get("patch")
            .or_else(|| fields.get("patchText"))
            .and_then(Value::as_str)
            .and_then(single_file_request)
        else {
            return;
        };
        if !simple_label(&path)
            || path.contains(" · ")
            || path.contains(" - ")
            || path
                .split('/')
                .any(|p| p.is_empty() || p.starts_with('.') || p.trim() != p)
            || !protect().is_some_and(|guard| guard.allows(&path, &path))
        {
            return;
        }
        let action = match kind {
            FileAction::Create => "addition",
            FileAction::Modify => "update",
            FileAction::Delete => "deletion",
        };
        self.patch_request = Some(Box::new(PatchRequest {
            origin,
            message,
            call: self.call_id.as_str().into(),
            label: format!("requested {action}: {path}").into(),
        }));
    }

    pub(super) fn requested_patch(&self, state: &AppState, entry: usize) -> Option<&str> {
        let request = self.patch_request.as_ref()?;
        if state.quiet_mini()
            || state.view.hide_tool_details
            || self.name != "apply_patch"
            || self.truncated
            || self.diff.is_some()
            || self.patch_heading.is_some()
            || self.call_id != request.call.as_ref()
            || self.message_id != Some(request.message)
            || !request.origin.current(state)
            || !self.images.is_empty()
            || self.exit_code.is_some()
        {
            return None;
        }
        let current = match self.status {
            ToolStatus::Running => {
                self.started_at.is_some() && self.diff_origin.as_ref() == Some(&request.origin)
            }
            ToolStatus::Completed | ToolStatus::Error => {
                state.bookmark_rows_valid
                    && state.paired_outputs.get(&entry) == Some(&request.message)
            }
            ToolStatus::Unknown | ToolStatus::Cancelled => false,
        };
        current.then_some(request.label.as_ref())
    }

    pub(super) fn patch_labels(
        &self,
        state: &AppState,
        entry: usize,
    ) -> Option<(&[String], &str, Option<&str>)> {
        let heading = self.patch_heading.as_deref()?;
        if state.quiet_mini()
            || state.view.hide_tool_details
            || self.status != ToolStatus::Completed
            || self.is_error
            || self.truncated
            || self.name != "apply_patch"
            || self.diff.is_none()
            || self
                .message_id
                .is_none_or(|id| state.paired_outputs.get(&entry) != Some(&id))
            || !self.diff_origin.as_ref()?.current(state)
        {
            return None;
        }
        Some((&heading.paths, &heading.count, heading.lines.as_deref()))
    }

    // A saved key identifies a review candidate, not a cached body or
    // current read access. Only /diff session may check those on demand.
    pub(super) fn suggest_saved_review(&self, state: &AppState, entry: usize) -> bool {
        let Some(hint) = state.saved_review_hint.as_deref() else {
            return false;
        };
        if entry != hint.index
            || state.view.hide_tool_details
            || state.quiet_mini()
            || !state.bookmark_rows_valid
            || !hint.origin.current(state)
            || !state.native_diff("/diff")
            || !state.prompt_available()
            || self.status != ToolStatus::Completed
            || self.is_error
            || self.truncated
            || self.diff.is_some()
        {
            return false;
        }
        let Some(key) = self.saved_change.as_deref() else {
            return false;
        };
        let (message, result, call, name) = key.call();
        self.message_id == Some(message)
            && self.call_id == call
            && self.name == name
            && state.paired_outputs.get(&entry) == Some(&message)
            && state.restored_rows.contains(&message)
            && state.restored_rows.contains(&result)
            && diff::Menu::saved_keys(&state.transcript)
                .any(|candidate| std::ptr::eq(key, candidate))
    }

    // A sample remains valid only if every preceding append was accepted
    // by LiveProgress. Free-form tool progress is always kept verbatim.
    pub(super) fn has_mcp_readings(&self, state: &AppState) -> bool {
        self.status == ToolStatus::Running
            && self.started_at.is_some()
            && state.busy
            && !state.cancelling
            && self.live_progress.as_ref().is_some_and(|live| {
                state.session_id == Some(live.session)
                    && self.message_id == Some(live.message)
                    && live.reading.is_some()
            })
    }

    /// Build a standalone card from caller-provided metadata. Event and
    /// replay cards go through the host's checked profile instead.
    pub fn new(call_id: impl Into<String>, name: impl Into<String>, arguments: Value) -> Self {
        let name = name.into();
        let protected = LabelProtection::default();
        let (label, _) = argument_label(&name, &arguments, true, || Some(&protected));
        Self::with_label(call_id, name, arguments, label)
    }

    fn with_label(
        call_id: impl Into<String>,
        name: impl Into<String>,
        arguments: Value,
        argument_label: Box<str>,
    ) -> Self {
        Self {
            message_id: None,
            call_id: call_id.into(),
            name: name.into(),
            arguments,
            argument_label,
            conflicting_call: false,
            status: ToolStatus::Running,
            exit_code: None,
            progress: String::new(),
            live_progress: None,
            output: String::new(),
            diff: None,
            diff_origin: None,
            saved_change: None,
            patch_heading: None,
            patch_request: None,
            task_receipt: None,
            question_receipt: None,
            is_error: false,
            truncated: false,
            images: Vec::new(),
            expanded: false,
            duration_ms: None,
            started_at: None,
        }
    }

    // Task arguments and failure details can include credentials or terminal
    // escapes. Only the protected task view may display their labels.
    fn for_transcript<'a>(
        call_id: &str,
        name: &str,
        arguments: &Value,
        protect: impl FnOnce() -> Option<&'a LabelProtection>,
    ) -> (Self, Option<&'a opencode_core::secret_redaction::Redactor>) {
        let (label, guard) = argument_label(name, arguments, false, protect);
        let arguments = if name == "todowrite" {
            Value::Null
        } else {
            arguments.clone()
        };
        (Self::with_label(call_id, name, arguments, label), guard)
    }

    fn finish(
        &mut self,
        output: &str,
        status: ToolStatus,
        truncated: bool,
        images: &[ToolResultImage],
        diff: Option<&str>,
        duration_ms: Option<u64>,
    ) {
        self.status = status;
        let (output, images, diff) = if self.name == "todowrite" {
            let message = match status {
                ToolStatus::Completed => "Task list updated.",
                ToolStatus::Cancelled => "Task update cancelled.",
                _ => "Task update failed.",
            };
            (message, &[][..], None)
        } else {
            (output, images, diff)
        };
        self.output = output.to_owned();
        self.is_error = status != ToolStatus::Completed;
        self.truncated = truncated;
        self.images = images.to_vec();
        self.diff = diff.map(str::to_owned);
        // The header already reports cancellation. Retain the receipt for
        // explicit inspection without echoing the same status on another line.
        self.expanded = !self.stopped_shell()
            && (status == ToolStatus::Error || diff.is_some() || !images.is_empty());
        self.progress.clear();
        self.live_progress = None;
        self.duration_ms = duration_ms;
        self.started_at = None;
    }

    pub(super) fn stopped_shell(&self) -> bool {
        self.status == ToolStatus::Cancelled && self.name == "bash"
    }

    /// A successful invocation can still have a failed child. Keep its
    /// output collapsed as before. Never derive a status from the body.
    fn process_result(&mut self, code: u32) {
        if self.status != ToolStatus::Completed
            || self.name != "bash"
            || self.call_id.is_empty()
            || self.message_id.is_none_or(|id| id.is_nil())
            || !matches!(
                self.arguments.get("background"),
                None | Some(Value::Bool(false))
            )
        {
            return;
        }
        self.exit_code = Some(code);
        if code != 0 {
            self.status = ToolStatus::Error;
            self.is_error = true;
        }
    }

    /// One-line argument summary shown next to the tool name.
    pub fn arguments_summary(&self) -> String {
        self.argument_label.to_string()
    }

    /// Elapsed milliseconds since the call started, or the recorded duration.
    pub fn elapsed_ms(&self, now: Instant) -> Option<u64> {
        self.duration_ms.or_else(|| {
            self.started_at.map(|started| {
                u64::try_from(now.saturating_duration_since(started).as_millis())
                    .unwrap_or(u64::MAX)
            })
        })
    }
}

pub use super::mini::summary::TurnSummary;

/// One entry of the scrollable transcript.
#[derive(Debug, Clone, PartialEq)]
pub enum TranscriptEntry {
    /// A prompt sent by the user.
    User {
        /// Prompt text as submitted.
        text: String,
    },
    /// Assistant Markdown (streamed or loaded from history).
    Assistant {
        /// Provider message id the deltas belong to.
        message_id: Uuid,
        /// Accumulated Markdown text.
        text: String,
    },
    /// Extended-thinking / reasoning block for a message.
    Reasoning {
        /// Provider message id the deltas belong to.
        message_id: Uuid,
        /// Accumulated reasoning text.
        text: String,
    },
    /// Collapsible tool card.
    Tool(Box<ToolCard>),
    /// Inline notice (errors, cancellation, undo outcome, ...).
    Notice {
        /// Severity / icon.
        kind: NoticeKind,
        /// Notice text.
        text: String,
    },
    /// Ephemeral Mini completion statistics, separate from model history.
    TurnSummary(TurnSummary),
    /// A context-compaction summary block.
    Compaction {
        /// Summary text emitted by `ContextCompacted`.
        summary: String,
    },
}

/// Accumulated token usage and cost, summed from `StepFinished` events and
/// persisted `StepMeta` parts when a session is loaded.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TokenTotals {
    /// Provider-reported input. Some adapters include cached reads.
    pub input_tokens: u64,
    /// Output tokens (including reasoning where the provider reports it).
    pub output_tokens: u64,
    /// Cache-read input tokens.
    pub cache_read_tokens: u64,
    /// Cache-write input tokens.
    pub cache_write_tokens: u64,
    /// Summed cost in USD.
    pub cost_usd: f64,
    /// Number of provider steps observed.
    pub steps: u32,
}

impl TokenTotals {
    /// Add one step's usage and reported cost.
    pub fn add_usage(&mut self, usage: &TokenUsage, cost_usd: f64) {
        self.input_tokens = self
            .input_tokens
            .saturating_add(u64::from(usage.input_tokens));
        self.output_tokens = self
            .output_tokens
            .saturating_add(u64::from(usage.output_tokens));
        self.cache_read_tokens = self
            .cache_read_tokens
            .saturating_add(u64::from(usage.cache_read_tokens));
        self.cache_write_tokens = self
            .cache_write_tokens
            .saturating_add(u64::from(usage.cache_write_tokens));
        self.cost_usd += cost_usd;
        self.steps = self.steps.saturating_add(1);
    }

    /// Fold one persisted `MessagePart::StepMeta` into the totals.
    pub fn add_step_meta(&mut self, part: &MessagePart) {
        if let MessagePart::StepMeta {
            input_tokens,
            output_tokens,
            cache_read_tokens,
            cache_write_tokens,
            cost_usd,
            ..
        } = part
        {
            let usage = TokenUsage {
                input_tokens: *input_tokens,
                output_tokens: *output_tokens,
                cache_read_tokens: *cache_read_tokens,
                cache_write_tokens: *cache_write_tokens,
            };
            self.add_usage(&usage, *cost_usd);
        }
    }

    /// Raw input and output counts. The terminal also accounts for
    /// disjoint cache buckets when it knows the adapter for each step.
    pub fn tokens(&self) -> u64 {
        self.input_tokens.saturating_add(self.output_tokens)
    }
}

/// Format a token count compactly (`999`, `1.2k`, `3.4M`).
pub fn format_tokens(tokens: u64) -> String {
    if tokens < 1_000 {
        tokens.to_string()
    } else if tokens < 1_000_000 {
        format!("{:.1}k", tokens as f64 / 1_000.0)
    } else {
        format!("{:.1}M", tokens as f64 / 1_000_000.0)
    }
}

#[path = "activity.rs"]
mod activity;
mod agent_menu;
pub use agent_menu::agent_label_check;
#[path = "diff.rs"]
pub(super) mod diff;
mod edit;
#[path = "jobs.rs"]
pub(super) mod jobs;
mod marks;
pub(super) use marks::{Preview as DraftPreview, QueueOrigin};
pub(super) mod feedback;
pub(super) mod permission;
#[path = "pins.rs"]
pub(super) mod pins;
pub(super) mod recall;
mod replay;
#[path = "scrollbar.rs"]
pub(super) mod scrollbar;
#[path = "workers.rs"]
pub(super) mod workers;

/// A direct mid-turn instruction has no editable queue row. Retain only
/// that instruction and its presentation until its durable receipt arrives.
/// Never keep the composer's history or undo journal with the delivery.
pub(super) struct SteerDraft {
    pub(super) text: zeroize::Zeroizing<String>,
    cursor: usize,
    selection: edit::Selection,
    marks: marks::Marks,
    external: bool,
}

impl SteerDraft {
    /// A paused plain-text row cannot preserve external input or privacy
    /// marks. Such a draft can still be restored intact for local editing.
    pub(super) fn portable(&self) -> bool {
        !self.external && !self.marks.memory_only && self.marks.mcp_pin.is_none()
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct RestoredSteer {
    pub(super) rewind: bool,
    pub(super) uncertain: bool,
    pub(super) painted: bool,
}

/// Multi-line prompt composer with cursor and prompt history.
#[derive(Debug, Clone, Default)]
pub struct Composer {
    pub(super) restored_steer: Option<RestoredSteer>,
    pub(super) rejected_setup: bool,
    pub(super) typed_goal: Option<Box<super::goal::Typed>>,
    pub(super) typed_context: Option<Box<super::excerpt::Typed>>,
    pub(super) copy_intent: Option<Box<super::clipboard::Intent>>,
    marks: marks::Marks,
    edit: edit::Editor,
    parked: Option<Box<recall::Parked>>,
    chars: Vec<char>,
    cursor: usize,
    history: recall::Prompts,
    history_pos: Option<usize>,
}

impl Composer {
    pub(super) fn take_accepted_steer(&mut self, text: String) -> SteerDraft {
        let mut marks = std::mem::take(&mut self.marks);
        marks.memory_only |= self.edit.private || self.rejected_setup;
        let draft = SteerDraft {
            text: zeroize::Zeroizing::new(text),
            cursor: self.cursor,
            selection: std::mem::take(&mut self.edit.selection),
            marks,
            external: self.edit.external_input,
        };
        self.clear();
        draft
    }

    pub(super) fn restore_steer(&mut self, draft: SteerDraft, uncertain: bool) {
        self.set_text(&draft.text);
        self.cursor = draft.cursor;
        self.edit.selection = draft.selection;
        self.edit.external_input = draft.external;
        self.marks = draft.marks;
        self.restored_steer = Some(RestoredSteer {
            rewind: false,
            uncertain,
            painted: false,
        });
    }

    pub(super) fn invalidate_steer(&mut self) {
        if let Some(review) = &mut self.restored_steer {
            review.painted = false;
        }
    }

    pub(super) fn reference_origin(&self) -> bool {
        self.history_pos.is_none() && !self.rejected_setup && self.marks.mcp_pin.is_none()
    }

    pub(super) fn append_reference(&mut self, replacement: &str, start: usize, label: &str) {
        // Save the user's direction, wrapped-line affinity and vertical
        // column too. Undo/redo captures both sides as one ordinary edit.
        let (cursor, selection) = (self.cursor, self.edit.selection.clone());
        let end = self.chars.len();
        self.replace_token(end, end, replacement);
        self.note_file(start, label, true);
        self.cursor = cursor;
        self.edit.selection = selection;
    }

    pub(super) fn clipboard_command(&self) -> bool {
        self.marks.native_command
            && matches!(
                self.chars.iter().find(|c| !c.is_whitespace()),
                Some('/' | '!')
            )
    }

    pub(super) fn mark_clipboard_command(&mut self) {
        self.marks.native_command = true;
        self.marks.memory_only = true;
    }

    /// A mention is an ordinary insertion in a locally editable prompt.
    /// Never turn a recalled command, external input or protected range
    /// into a freshly authored prompt by editing it on the user's behalf.
    pub(super) fn can_insert_mention(&self) -> bool {
        // An empty insertion span must still avoid a marked path
        // with spaces, an active selection and any command prefix.
        self.reference_origin()
            && self.skill_completion_available(self.cursor..self.cursor)
            && !self.edit.private
            && !self.edit.external_input
            && self.restored_steer.is_none()
            && !self.marks.memory_only
            && !self.marks.native_command
            && !self.marks.has_paste()
            && (self
                .chars
                .get(self.cursor)
                .is_none_or(|ch| ch.is_whitespace())
                || !self.chars[..self.cursor]
                    .iter()
                    .rev()
                    .take_while(|ch| !ch.is_whitespace())
                    .any(|ch| *ch == '@'))
    }

    pub(super) fn copy_origin(&self) -> bool {
        self.reference_origin()
            && !self.marks.has_paste()
            && self.selection().is_none()
            && self.cursor == self.chars.len()
    }

    pub(super) fn goal_id(&self) -> Option<Uuid> {
        if self.history_pos.is_some()
            || self.marks.has_paste()
            || self.marks.mcp_pin.is_some()
            || self.rejected_setup
            || self.selection().is_some()
            || self.cursor != self.chars.len()
        {
            return None;
        }
        self.typed_goal.as_ref()?.matches(self)
    }

    pub(super) fn mcp_pin(&self) -> Option<&super::mcp_prompt::Pin> {
        self.marks.mcp_pin.as_ref()
    }

    pub(super) fn set_mcp_pin(&mut self, pin: Option<super::mcp_prompt::Pin>) {
        self.marks.memory_only |= pin.is_some();
        self.marks.mcp_pin = pin;
    }

    pub(super) fn has_recall_draft(&self) -> bool {
        self.history_pos.is_some() && self.parked.as_ref().is_some_and(|draft| !draft.is_empty())
    }

    /// Clear prompt moves the whole editable draft, including a text
    /// selection. Externally restored or private content must stay put.
    pub(super) fn can_clear_prompt(&self) -> bool {
        self.reference_origin()
            && self.restored_steer.is_none()
            && !self.edit.private
            && !self.edit.external_input
            && !self.marks.memory_only
            && !self.marks.native_command
            && self.edit.selected_file.is_none()
    }

    /// An ordinary paste, recalled path or reviewed Timeline draft is
    /// untrusted text. No command authority transfers with this selection.
    pub(super) fn attachment_draft(
        &self,
        session: Uuid,
        batch: Uuid,
    ) -> Option<(String, Option<std::ops::Range<usize>>)> {
        if self.chars.is_empty()
            || self.chars.len() > 2080
            || self.cursor != self.chars.len()
            || self.edit.selection.anchor.is_some()
            || self.edit.private
            || self.rejected_setup
            || self.marks.memory_only
            || self.marks.mcp_pin.is_some()
            || self.has_recall_draft()
            || self
                .restored_steer
                .is_some_and(|row| !row.rewind || row.uncertain)
        {
            return None;
        }
        let text = zeroize::Zeroizing::new(self.text());
        if !self.marks.occupied(&text).is_empty() {
            return None;
        }
        if !self.marks.mixed_path {
            return Some((self.text(), None));
        }
        let paste = self.path_paste()?;
        if paste.session != session
            || paste.batch != batch
            || text.chars().any(crate::reference::lines::unsafe_character)
            || super::editor::sensitive_line(&text)
        {
            return None;
        }
        Some((
            self.chars.get(paste.span.clone())?.iter().collect(),
            Some(paste.span.clone()),
        ))
    }

    /// Current text.
    pub fn text(&self) -> String {
        self.chars.iter().collect()
    }

    /// Raw characters (used by the renderer for cursor layout).
    pub fn chars(&self) -> &[char] {
        &self.chars
    }

    /// Cursor position as a char index into [`Composer::chars`].
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// Whether the composer is empty.
    pub fn is_empty(&self) -> bool {
        self.chars.is_empty()
    }

    /// Replace the whole text and put the cursor at the end.
    pub fn set_text(&mut self, text: &str) {
        self.restored_steer = None;
        self.rejected_setup = false;
        self.typed_goal = None;
        self.typed_context = None;
        self.copy_intent = None;
        self.marks = Default::default();
        self.edit = Default::default();
        self.parked = None;
        self.chars = text.chars().collect();
        self.cursor = self.chars.len();
        self.history_pos = None;
    }

    /// Clear the text, draft and history cursor (history itself is kept).
    pub fn clear(&mut self) {
        self.restored_steer = None;
        self.rejected_setup = false;
        self.typed_goal = None;
        self.typed_context = None;
        self.copy_intent = None;
        self.marks = Default::default();
        self.edit = Default::default();
        self.parked = None;
        self.chars.clear();
        self.cursor = 0;
        self.history_pos = None;
    }

    /// Take the prompt out of the composer, preserving large paste whitespace.
    /// Returns `None` when the composer is blank.
    pub fn take_prompt(&mut self) -> Option<String> {
        self.take_submission().map(|prompt| prompt.text)
    }

    pub(super) fn take_submission(&mut self) -> Option<Submission> {
        let raw = self.text();
        if raw.trim().is_empty() {
            return None;
        }
        let prompt = if self.marks.has_paste() {
            raw
        } else {
            raw.trim().to_owned()
        };
        // Staged labels are a view of this draft only. They must not
        // become part of the in-memory prompt recall journal.
        self.marks.forget_attachments();
        let prompt = self.record_submission(prompt);
        self.clear();
        Some(prompt)
    }
}

/// Help is measured in wrapped lines. Reconcile these on every resize.
#[derive(Clone, Copy, Debug)]
pub(super) struct HelpScroll {
    pub leader: bool,
    pub browser: Option<super::keymap::browser::Browser>,
    pub offset: usize,
    pub max: usize,
    pub page: usize,
}

impl Default for HelpScroll {
    fn default() -> Self {
        Self {
            leader: false,
            browser: None,
            offset: 0,
            max: usize::MAX,
            page: 10,
        }
    }
}

impl HelpScroll {
    pub(super) fn advance(&mut self, rows: usize) {
        self.offset = self.offset.saturating_add(rows).min(self.max);
    }

    pub(super) fn back(&mut self, rows: usize) {
        self.offset = self.offset.saturating_sub(rows);
    }
}

/// The filter belongs only to the open help page. Keep typed text out of
/// the draft, saved settings, session state and debug output.
pub(super) struct HelpFilter {
    pub query: String,
    pub previous: HelpScroll,
}

impl std::fmt::Debug for HelpFilter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HelpFilter").finish_non_exhaustive()
    }
}

/// Only direct, one-time answers have pointer targets. This never includes
/// the persistent approval key or its description.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PermissionChoices {
    pub screen: ratatui::layout::Size,
    pub once: ratatui::layout::Rect,
    pub deny: ratatui::layout::Rect,
}

/// Scroll bounds from the most recent unobscured permission frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PermissionViewport {
    pub id: Uuid,
    pub menu: Option<permission::Menu>,
    /// Present only when the complete denial shortcut also fit on screen.
    pub step_reads: bool,
    pub choices: Option<PermissionChoices>,
    pub press: Option<(ToolFrame, (u16, u16))>,
    /// Track the continuous prefix actually painted for a one-shot chat action.
    pub reviewed: usize,
    pub width: u16,
    pub review_complete: bool,
    pub offset: usize,
    pub max: usize,
    pub page: usize,
}

/// Pending permission prompt presented as a centered modal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionModal {
    /// Request to present and answer.
    pub request: PermissionRequest,
    /// Set once the user chose an answer; further keys are ignored until the
    /// engine's `PermissionResolved` event closes the modal.
    pub answered: Option<PermissionDecision>,
}

/// T101: in-progress answer state for one question inside the active
/// [`QuestionModal`]. Custom text is stored as characters (not bytes) so
/// cursor movement, backspace and unicode/wide input are always safe.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct QuestionDraft {
    /// Selected 0-based option indices, kept in ascending option order.
    pub selected: Vec<usize>,
    /// Free-form "Other…" answer as characters.
    pub custom: Vec<char>,
    /// Cursor position in `custom` (character index, `0..=custom.len()`).
    pub cursor: usize,
}

impl std::fmt::Debug for QuestionDraft {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("QuestionDraft").finish_non_exhaustive()
    }
}

impl QuestionDraft {
    /// The custom answer as currently typed.
    pub fn custom_text(&self) -> String {
        self.custom.iter().collect()
    }

    /// The trimmed custom answer, or `None` when blank.
    pub fn custom_answer(&self) -> Option<String> {
        let text: String = self.custom.iter().collect();
        let trimmed = text.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_owned())
        }
    }

    /// Whether this draft currently has a usable answer (option or custom).
    pub fn has_answer(&self) -> bool {
        !self.selected.is_empty() || self.custom_answer().is_some()
    }

    /// Select/toggle option `index`. Single-select is a radio: choosing an
    /// option clears the Other… text; multi-select toggles independently.
    pub fn toggle_option(&mut self, index: usize, multiple: bool) {
        if multiple {
            if let Some(position) = self.selected.iter().position(|&choice| choice == index) {
                self.selected.remove(position);
            } else {
                self.selected.push(index);
                self.selected.sort_unstable();
            }
        } else {
            self.selected = vec![index];
            self.custom.clear();
            self.cursor = 0;
        }
    }

    /// Insert one typed character at the cursor; returns `false` when the
    /// character is a control character or the 500-character cap is reached.
    pub fn insert_char(&mut self, ch: char, max_chars: usize) -> bool {
        if ch.is_control() || self.custom.len() >= max_chars {
            return false;
        }
        self.cursor = self.cursor.min(self.custom.len());
        self.custom.insert(self.cursor, ch);
        self.cursor += 1;
        true
    }

    /// Delete the character before the cursor.
    pub fn backspace(&mut self) -> bool {
        if self.cursor == 0 || self.custom.is_empty() {
            return false;
        }
        self.cursor = self.cursor.min(self.custom.len());
        self.cursor -= 1;
        self.custom.remove(self.cursor);
        true
    }

    /// Delete the character at the cursor.
    pub fn delete(&mut self) -> bool {
        if self.cursor >= self.custom.len() {
            return false;
        }
        self.custom.remove(self.cursor);
        true
    }

    /// Move the custom cursor one character left.
    pub fn move_left(&mut self) -> bool {
        if self.cursor == 0 {
            return false;
        }
        self.cursor -= 1;
        true
    }

    /// Move the custom cursor one character right.
    pub fn move_right(&mut self) -> bool {
        if self.cursor >= self.custom.len() {
            return false;
        }
        self.cursor += 1;
        true
    }

    /// Move the custom cursor to the start.
    pub fn home(&mut self) {
        self.cursor = 0;
    }

    /// Move the custom cursor to the end.
    pub fn end(&mut self) {
        self.cursor = self.custom.len();
    }
}

/// T101: the active ask-user form. One question set is presented one question
/// at a time (`Question n of m`) with per-question drafts that survive
/// next/previous navigation through the sequence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuestionModal {
    /// Broker id used for [`Effect::AnswerQuestion`] / [`Effect::SkipQuestion`].
    pub question_id: Uuid,
    /// Session that asked (the displayed session or an active child).
    pub session_id: Uuid,
    /// Tool call id that is waiting for the answer.
    pub call_id: String,
    /// Trusted origin of the running MCP tool, absent for model questions.
    pub mcp: Option<opencode_integrations::mcp::McpFormOrigin>,
    /// Validated questions, in presentation order.
    pub questions: Vec<QuestionPrompt>,
    /// Index of the question currently shown.
    pub index: usize,
    /// One draft per question.
    pub drafts: Vec<QuestionDraft>,
    /// Highlighted row among the options plus the trailing Other… row.
    pub highlighted: usize,
    /// Whether the Other… free-text editor currently owns printable keys.
    pub editing_custom: bool,
    /// Set once the final answer or a skip was emitted; further keys are
    /// ignored until the broker's resolved event closes the form.
    pub submitting: bool,
    /// Inline validation message (cleared by the next edit/navigation).
    pub error: Option<String>,
}

/// Only field focus is kept here. The existing form owns all answers,
/// including the custom editor's cursor position for each field.
#[derive(Debug)]
struct QuestionTabs {
    request: Uuid,
    review: bool,
    focus: [Option<(usize, bool)>; crate::questions::MAX_QUESTIONS],
}

impl AppState {
    /// The interactive terminal provides a review page. Headless consumers
    /// of the public key reducer still receive answers on the last item.
    pub(super) fn enable_question_tabs(&mut self) {
        let Some(modal) = self
            .pending_question
            .as_ref()
            .filter(|m| m.questions.len() > 1 || m.mcp.is_some())
        else {
            self.question_tabs = None;
            return;
        };
        if self
            .question_tabs
            .as_ref()
            .is_none_or(|tabs| tabs.request != modal.question_id)
        {
            self.question_tabs = Some(QuestionTabs {
                request: modal.question_id,
                review: false,
                focus: [None; crate::questions::MAX_QUESTIONS],
            });
        }
    }

    pub(super) fn question_tab(&self) -> Option<usize> {
        let modal = self.pending_question.as_ref()?;
        let tabs = self
            .question_tabs
            .as_ref()
            .filter(|t| t.request == modal.question_id)?;
        Some(if tabs.review {
            modal.questions.len()
        } else {
            modal.index
        })
    }

    pub(super) fn reviewing_questions(&self) -> bool {
        self.pending_question
            .as_ref()
            .is_some_and(|m| self.question_tab() == Some(m.questions.len()))
    }

    pub(super) fn show_question_tab(&mut self, index: usize) {
        let Some(modal) = self.pending_question.as_mut() else {
            return;
        };
        self.question_page = None;
        modal.error = None;
        let mut focus = None;
        if let Some(tabs) = self
            .question_tabs
            .as_mut()
            .filter(|t| t.request == modal.question_id)
        {
            if !tabs.review {
                if let Some(slot) = tabs.focus.get_mut(modal.index) {
                    *slot = Some((modal.highlighted, modal.editing_custom));
                }
            }
            tabs.review = index == modal.questions.len();
            if tabs.review {
                return;
            }
            // A prior sharing choice cannot approve edits made after it.
            if modal.mcp.is_some() && index < modal.questions.len().saturating_sub(1) {
                if let Some(decision) = modal.drafts.last_mut() {
                    *decision = QuestionDraft::default();
                }
                if let Some(slot) = tabs.focus.get_mut(modal.questions.len() - 1) {
                    *slot = None;
                }
            }
            focus = tabs.focus.get(index).copied().flatten();
        }
        if let Some(question) = modal.questions.get(index) {
            modal.index = index;
            (modal.highlighted, modal.editing_custom) =
                focus.unwrap_or((0, question.options.is_empty() && question.custom));
        }
    }
}

/// A viewport contains only row numbers and request identity. It never
/// retains answers. Input invalidates the viewport on each edit or move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct QuestionPage {
    owner: Option<Uuid>,
    epoch: u64,
    request: Uuid,
    requester: Uuid,
    index: usize,
    highlighted: usize,
    editing: bool,
    review: bool,
    // One slot per unmodified digit. Only a painted label marks its slot.
    pub(super) numbered: [bool; 9],
    /// The user can switch to this specific child request only if the
    /// shortcut was visible on the question they are reading.
    pub(super) child_permission: Option<Uuid>,
    // Count and clear/select direction of the visible multi-choice action.
    pub(super) all_choices: Option<(usize, bool)>,
    size: (usize, usize),
    total: usize,
    pub(super) offset: usize,
    pub(super) first: usize,
    pub(super) until: usize,
    pub(super) shown: bool,
    pub(super) ready: bool,
}

impl AppState {
    fn current_question_page(&self) -> Option<QuestionPage> {
        let modal = self.pending_question.as_ref()?;
        self.question_page.filter(|view| {
            !modal.submitting
                && view.owner == self.session_id
                && view.epoch == self.transcript_epoch
                && view.request == modal.question_id
                && view.requester == modal.session_id
                && view.index == modal.index
                && view.highlighted == modal.highlighted
                && view.editing == modal.editing_custom
                && view.review == self.reviewing_questions()
        })
    }

    pub(super) fn awaiting_question_frame(&self) -> bool {
        !self.reviewing_child_access()
            && self
                .pending_question
                .as_ref()
                .is_some_and(|m| !m.submitting)
            && !self.current_question_page().is_some_and(|p| p.shown)
    }

    pub(super) fn reject_question_answer(&mut self) {
        if self
            .current_question_page()
            .is_none_or(|p| p.shown && p.ready)
        {
            self.question_page = None;
        }
    }

    pub(super) fn question_choice_painted(&self, index: usize) -> bool {
        self.current_question_page()
            .is_some_and(|p| p.shown && p.numbered.get(index) == Some(&true))
    }

    pub(super) fn toggle_question_options(&mut self) {
        let visible = self
            .current_question_page()
            .filter(|page| page.shown && page.ready && !page.review)
            .and_then(|page| page.all_choices);
        // Consume the receipt even if the question has become stale. A
        // buffered Enter cannot submit the old selection or the new one.
        self.question_page = None;
        let Some(modal) = self.pending_question.as_mut() else {
            return;
        };
        let Some((count, clear)) =
            visible.filter(|&action| modal.toggle_options_action() == Some(action))
        else {
            return;
        };
        let Some(draft) = modal.drafts.get_mut(modal.index) else {
            return;
        };
        draft.selected.clear();
        if !clear {
            draft.selected.extend(0..count);
        }
        modal.error = None;
    }

    pub(super) fn question_frame_ready(&self) -> bool {
        self.current_question_page()
            .is_some_and(|p| p.shown && p.ready)
    }

    /// Only the next or previous overlapping page can be requested. The
    /// visited row range is therefore contiguous. Reflow starts a new range.
    pub(super) fn question_layout(
        &self,
        size: (usize, usize),
        total: usize,
        focus: usize,
        required: usize,
    ) -> Option<QuestionPage> {
        let modal = self.pending_question.as_ref()?;
        let mut page = self
            .current_question_page()
            .filter(|p| p.size == size && p.total == total)
            .unwrap_or(QuestionPage {
                owner: self.session_id,
                epoch: self.transcript_epoch,
                request: modal.question_id,
                requester: modal.session_id,
                index: modal.index,
                highlighted: modal.highlighted,
                editing: modal.editing_custom,
                review: self.reviewing_questions(),
                numbered: [false; 9],
                child_permission: None,
                all_choices: None,
                size,
                total,
                offset: focus,
                first: focus,
                until: focus,
                shown: false,
                ready: false,
            });
        page.first = page.first.min(page.offset);
        page.until = page
            .until
            .max(page.offset.saturating_add(size.1).min(total));
        page.shown = true;
        page.ready = page.first == 0 && page.until >= required;
        Some(page)
    }

    pub(super) fn page_question(&mut self, down: bool) {
        if let Some(mut page) = self.current_question_page().filter(|p| p.shown) {
            let step = page.size.1.saturating_sub(1).max(1);
            let offset = if down {
                page.offset
                    .saturating_add(step)
                    .min(page.total.saturating_sub(page.size.1))
            } else {
                page.offset.saturating_sub(step)
            };
            if offset != page.offset {
                page.offset = offset;
                page.shown = false;
                self.question_page = Some(page);
            }
        }
    }
}

impl QuestionModal {
    fn matches_call(&self, args: &Value) -> bool {
        use crate::questions::{validate_questions, MAX_OPTIONS, MAX_QUESTION_CHARS};
        use serde::Deserialize;
        // Bound each question, options array and option object before
        // reusing the native parser. Only compare to the validated form.
        fn bounded(value: &Value, depth: u8) -> bool {
            match value {
                Value::Object(items) => {
                    depth > 0
                        && items.len() <= 5
                        && !items.contains_key("mcp")
                        && items.values().all(|v| bounded(v, depth - 1))
                }
                Value::Array(items) => {
                    depth > 0
                        && items.len() <= MAX_OPTIONS
                        && items.iter().all(|v| bounded(v, depth - 1))
                }
                Value::String(text) => text.len() <= 4 * MAX_QUESTION_CHARS,
                _ => true,
            }
        }
        let Ok(raw) = crate::questions::model_question_rows(args) else {
            return false;
        };
        raw.len() == self.questions.len()
            && raw.iter().zip(&self.questions).all(|(item, prompt)| {
                item.is_object()
                    && bounded(item, 3)
                    && QuestionPrompt::deserialize(item).is_ok_and(|question| {
                        validate_questions(&[question])
                            .is_ok_and(|checked| checked.first() == Some(prompt))
                    })
            })
    }

    /// Open a pending question set at its first question. A custom-only first
    /// question (no options) starts directly in the Other… editor.
    pub fn open(pending: PendingQuestion) -> Self {
        let questions = pending.questions;
        let drafts = questions.iter().map(|_| QuestionDraft::default()).collect();
        let editing_custom = questions
            .first()
            .is_some_and(|question| question.options.is_empty() && question.custom);
        Self {
            question_id: pending.id,
            session_id: pending.session_id,
            call_id: pending.call_id,
            mcp: pending.mcp,
            questions,
            index: 0,
            drafts,
            highlighted: 0,
            editing_custom,
            submitting: false,
            error: None,
        }
    }

    /// The question currently shown.
    pub fn question(&self) -> Option<&QuestionPrompt> {
        self.questions.get(self.index)
    }

    /// The draft for the question currently shown.
    pub fn draft(&self) -> Option<&QuestionDraft> {
        self.drafts.get(self.index)
    }

    /// Number of selectable rows: the options plus the trailing Other… row
    /// when the question allows a custom answer.
    pub fn row_count(&self) -> usize {
        self.question()
            .map(|question| question.options.len() + usize::from(question.custom))
            .unwrap_or(0)
    }

    /// Row index of the Other… row, when this question allows custom text.
    pub fn other_row(&self) -> Option<usize> {
        let question = self.question()?;
        question.custom.then_some(question.options.len())
    }

    /// Local choices only. Keep any separately entered custom answer intact.
    pub(super) fn toggle_options_action(&self) -> Option<(usize, bool)> {
        let question = self.question()?;
        let count = question.options.len();
        if !question.multiple
            || count < 2
            || self.mcp.is_some()
            || !self.choice_shortcuts()
            || self.highlighted >= count
            || self.error.as_deref() == Some(crate::questions::UNSUPPORTED_ANSWER)
        {
            return None;
        }
        Some((count, self.draft()?.selected.iter().copied().eq(0..count)))
    }

    /// Other accepts the first printable key even before its editor opens.
    pub(super) fn choice_shortcuts(&self) -> bool {
        !self.submitting && !self.editing_custom && self.other_row() != Some(self.highlighted)
    }

    /// `Question 1 of 2` progress label used in the modal title.
    pub fn progress_label(&self) -> String {
        format!("Question {} of {}", self.index + 1, self.questions.len())
    }
}

/// T111: in-progress masked write-only secret prompt inside the active
/// [`SecretModal`]. The typed value lives only here until the user presses
/// Enter; it is rendered exclusively as one `•` per character and is dropped
/// with the modal on close (never written to the transcript, notifications or
/// any event).
#[derive(Clone, PartialEq, Eq)]
pub struct SecretModal {
    /// Broker id used for [`Effect::AnswerSecretRequest`] /
    /// [`Effect::SkipSecretRequest`].
    pub request_id: Uuid,
    /// Session that asked (the displayed session or an active child).
    pub session_id: Uuid,
    /// Tool call id that is waiting for the value.
    pub call_id: String,
    /// Uppercase environment variable name the model asked for.
    pub name: String,
    /// Optional one-line reason shown in the overlay.
    pub reason: Option<String>,
    /// Scope the model requested (shown as a quiet "requested" hint when the
    /// user changes it).
    pub requested_scope: EnvSecretScope,
    /// Scope currently selected in the overlay; defaults to the requested
    /// scope and can be toggled with Tab / ← → before saving.
    pub scope: EnvSecretScope,
    /// The value being typed. Never rendered raw (always one `•` per char).
    pub value: String,
    /// Set once Enter (save) or Esc (skip) was emitted; further keys are
    /// ignored until the broker's resolved event closes the overlay.
    pub submitting: bool,
    /// Inline validation or host error (cleared by the next edit/scope change).
    pub error: Option<String>,
}

impl std::fmt::Debug for SecretModal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretModal").finish_non_exhaustive()
    }
}

impl Drop for SecretModal {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.value);
    }
}

impl SecretModal {
    /// Open the masked prompt for one pending request. Always starts empty:
    /// there is no prefill and no previously stored value is ever read.
    pub fn open(pending: PendingSecretRequest) -> Self {
        let requested_scope = pending.scope;
        Self {
            request_id: pending.id,
            session_id: pending.session_id,
            call_id: pending.call_id,
            name: pending.name,
            reason: pending.reason,
            requested_scope,
            scope: requested_scope,
            value: String::new(),
            submitting: false,
            error: None,
        }
    }

    /// The masked rendering: exactly one `•` per Unicode scalar value.
    pub fn masked(&self) -> String {
        "•".repeat(self.value.chars().count())
    }

    /// Number of characters currently typed (the mask length).
    pub fn masked_len(&self) -> usize {
        self.value.chars().count()
    }

    /// Whether the user changed the scope away from the model's request.
    pub fn scope_changed(&self) -> bool {
        self.scope != self.requested_scope
    }

    /// Toggle the save scope between project and global (Tab / ← →).
    pub fn toggle_scope(&mut self) {
        self.scope = match self.scope {
            EnvSecretScope::Project => EnvSecretScope::Global,
            EnvSecretScope::Global => EnvSecretScope::Project,
        };
    }

    /// Append one typed character. Rejects control characters and keeps the
    /// encoded value within T107's 16 KiB limit (returns `false` so the caller
    /// can show the inline error). The exact bytes are preserved (no trimming).
    pub fn insert_char(&mut self, ch: char) -> bool {
        if ch.is_control() {
            return false;
        }
        if self.value.len() + ch.len_utf8() > MAX_ENV_SECRET_VALUE_BYTES {
            return false;
        }
        self.value.push(ch);
        true
    }

    /// Delete the last typed character.
    pub fn backspace(&mut self) -> bool {
        self.value.pop().is_some()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct FastScope {
    pub(super) owner: super::tabs::Identity,
    pub(super) epoch: u64,
    pub(super) batch: Uuid,
    pub(super) root: PathBuf,
    pub(super) directory: PathBuf,
    pub(super) agent: String,
    pub(super) mode: AgentMode,
    pub(super) base_model: String,
    pub(super) model: ModelSpec,
    pub(super) effort: Option<ReasoningEffort>,
}

/// One pending review. The request is destroyed on cancellation and never
/// travels with session history, stashes, project switches or queued input.
#[derive(Clone, PartialEq)]
pub struct FastReview {
    pub(super) id: Uuid,
    pub(super) screen: Option<ratatui::layout::Size>,
    pub(super) claimed: bool,
    pub(super) editor: super::app::ReviewDraft,
    pub(super) scope: FastScope,
    pub(super) draft: String,
    pub(super) files: Vec<opencode_core::agent::UserAttachment>,
}

impl FastReview {
    pub(super) fn current(&self, state: &AppState) -> bool {
        let scope = &self.scope;
        state.tab_idle()
            && state.worker_parent.is_none()
            && state.session_id == Some(scope.owner.id)
            && state
                .tabs
                .find(scope.owner.id)
                .is_some_and(|tab| tab.identity() == scope.owner)
            && state.transcript_epoch == scope.epoch
            && state.workspace_root == scope.root
            && state.mode == scope.mode
            && state.active_agent_label() == scope.agent
            && state.model_id == scope.base_model
            && state.displayed_model() == scope.model.id
            && state.pending_files.batch_id() == scope.batch
            && self.editor.0.ptr_eq(&state.composer.projection_revision())
    }

    pub(super) fn invalidate(&mut self) {
        self.screen = None;
        self.claimed = false;
    }

    pub(super) fn check_screen(&mut self, actual: ratatui::layout::Size) -> bool {
        if self.screen.is_some_and(|painted| painted != actual) {
            self.invalidate();
            return true;
        }
        false
    }

    // Only a fresh Ctrl+Y press may issue a confirmation. Even the ID
    // of the same review before a redraw cannot authorize this press.
    pub(super) fn claim(&mut self) -> Option<Uuid> {
        if self.screen.is_none() || self.claimed {
            return None;
        }
        self.claimed = true;
        self.id = Uuid::new_v4();
        Some(self.id)
    }
}

impl std::fmt::Debug for FastReview {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FastReview")
            .field("session", &self.scope.owner.id)
            .field("files", &self.files.len())
            .finish_non_exhaustive()
    }
}

/// Popup / overlay currently shown above the composer.
#[derive(Debug, Clone, PartialEq)]
pub enum Overlay {
    /// No popup.
    None,
    /// A write-only credential form. No values enter the composer.
    Credentials(Box<super::credentials::Form>),
    /// Inspect and manage MCP connections for the loaded workspace.
    Mcp(Box<super::mcp::Picker>),
    /// Browse, request, or review a connected MCP prompt.
    McpPrompt(Box<super::mcp_prompt::Panel>),
    /// Filter recent projects or select an existing checkout.
    Workspaces(super::workspace::WorkspaceMenu),
    /// Open or recently closed IDs. Never copy parked drafts into this overlay.
    Tabs {
        closed: bool,
        painted: Option<Uuid>,
        query: String,
        filter_rejected: bool,
        matches: Vec<Uuid>,
        selected: usize,
    },
    /// Price confirmation for a single direct prompt.
    Fast(Box<FastReview>),
    /// Local, paused prompt queue. Never holds the queued prompts themselves.
    Queue(super::queue::QueueMenu),
    /// Private, local options for an accepted mid-turn instruction.
    PendingSteers(Box<super::queue::withdraw::Menu>),
    /// Inverse file operations for the last reversible chat undo.
    TurnRedo(Box<super::find::timeline::Redo>),
    /// Local background shells for the displayed primary chat.
    Jobs(Box<jobs::Menu>),
    /// Worker metadata only. The host keeps any live cancellation handles.
    Workers(Box<workers::Menu>),
    /// Read-only, session-local file changes.
    Diff(Box<diff::Menu>),
    /// Global consent for terminal chat actions.
    Handoffs(Box<super::app::session_settings::Review>),
    /// Grouped allow counts, kept private in both terminal layouts.
    Approvals(Box<super::app::approvals::Review>),
    /// Version-only display state, never the installer or its file handle.
    Update(Box<super::app::update::Menu>),
    /// A private, transient side question outside the transcript.
    Aside(Box<super::aside::Menu>),
    /// A foreground-only, billed session goal or its stored progress.
    Goal(Box<super::goal::Menu>),
    /// Explicit confirmation for the mapped whole-chat copy command.
    ChatCopy(Box<super::clipboard::ChatCopy>),
    /// Local working directory for an explicit /copy dir.
    DirectoryCopy(Box<super::clipboard::DirectoryCopy>),
    /// Review the exact untrusted path on a private screen before staging.
    AttachmentReview(Box<super::attachments::Review>),
    /// Visible attachments only, with a local first-frame thumbnail.
    Media(super::media::MediaViewer),
    /// Search current-session diagnostics without changing the draft.
    Diagnostics(super::diagnostics::DiagnosticsMenu),
    /// Read-only tasks for this chat. The view holds only scroll state.
    Todos(super::todos::View),
    /// Local usage over retained workspace history.
    Stats(Box<super::stats::View>),
    /// Session usage, tasks and connections on demand.
    Overview(Box<super::sidebar::Overview>),
    /// Usage for the assistant steps shown in this transcript.
    UsageHistory(Box<super::usage::history::History>),
    /// Installed release highlights. Never a provider or install action.
    Highlights(Box<super::highlights::View>),
    /// Read-only inspection of the current card's already loaded text.
    ToolOutput(Box<super::tool_output::Menu>),
    /// In-memory system diagnostics for the current chat.
    Debug(Box<super::debug::View>),
    /// Independent top-level branches of the current chat.
    Lineage(Box<super::lineage::Picker>),
    /// Search local actions without placing the filter into the draft.
    Palette(super::palette::Palette),
    /// Review a workspace file range before reading it and before insertion.
    Excerpt(Box<super::excerpt::Review>),
    /// Review a local transcript file without displacing the current prompt.
    Export(Box<super::export::Dialog>),
    /// Copy a whole session or branch before an editable user prompt.
    Fork(Box<super::fork_picker::Picker>),
    /// Slash-command palette filtered by `query`.
    Slash {
        /// Text typed after the leading `/`.
        query: String,
        /// Selected index into `matches`.
        selected: usize,
        /// Indices into [`AppState::commands`].
        matches: Vec<usize>,
    },
    /// `@file` fuzzy completion popup.
    Files {
        /// Text typed after `@`.
        query: String,
        /// Selected index into `matches`.
        selected: usize,
        /// Ranked workspace files.
        matches: Vec<FileMatch>,
        /// Char index in the composer where the `@token` starts.
        token_start: usize,
    },
    /// Model picker with recent choices before remaining catalog rows.
    Model {
        /// Selected index into the displayed model rows.
        selected: usize,
    },
    /// Session manager listing pinned chats followed by recent sessions.
    Sessions {
        /// Sessions loaded from the repository.
        sessions: Vec<SessionRecord>,
        /// Archived top-level chats remain visible and selectable.
        archived: HashSet<Uuid>,
        /// Unarchived rows with an explicit restore decision.
        restored: HashSet<Uuid>,
        /// Single-use approval from the local picker.
        archive_review: Option<Box<super::sessions::PickerArchive>>,
        /// Per-project pin ranks, bound to the current session incarnations.
        pins: Box<pins::Pins>,
        /// Case-insensitive filter typed by the user (empty = all sessions).
        /// Matches title, mode, model id and short id; see
        /// [`filter_session_indices`].
        query: String,
        /// A rejected edit keeps the previous text for repair only. No
        /// metadata or preference refresh may reactivate its old matches.
        filter_rejected: bool,
        /// Selected index into the *filtered* rows (see
        /// [`AppState::session_overlay_indices`]).
        selected: usize,
        /// Inline sub-mode: browse/filter, rename or delete confirmation.
        action: SessionAction,
        /// Ranked indices, recomputed only when the query or source rows change.
        matches: Vec<usize>,
        /// Overlay-level error (list refresh / vanished session), shown above
        /// the rows and cleared by the next successful refresh or edit.
        error: Option<String>,
    },
    /// T98: primary-agent picker listing Build plus loaded custom primary
    /// agents (`mode: primary` / `mode: all`). `selected` indexes the filtered
    /// primary rows (see [`AppState::primary_agent_indices`]).
    Agent {
        /// Selected index into the primary-agent rows.
        selected: usize,
    },
    /// Active runner reasoning options. None selects the provider default.
    Variants {
        model: String,
        choices: Vec<Option<ReasoningEffort>>,
        selected: usize,
    },
    /// Explicit confirmation before /exit closes the host.
    ConfirmExit,
    /// User-approved copies stored separately from the in-memory stash.
    SavedDrafts(Box<stash::saved::Panel>),
    /// Workspace-local unsent drafts, newest first.
    Stash {
        /// Position in the bounded stash, never the draft itself.
        selected: usize,
        /// A second deliberate delete is required to discard a draft.
        deleting: bool,
    },
    /// Search skill IDs and short labels only. Bodies stay behind the skill tool.
    Skills {
        rows: Vec<(String, String)>,
        query: String,
        matches: Vec<usize>,
        selected: usize,
    },
    /// Search the displayed conversation, newest first.
    Navigation {
        /// Search never follows a replaced transcript or tab.
        owner: (Option<Uuid>, u64),
        /// Restrict results to submitted prompts.
        prompts_only: bool,
        /// Single-line literal query.
        query: String,
        /// A failed edit must not turn into a different search on redraw.
        filter_rejected: bool,
        /// Entry offsets in the transcript.
        matches: Vec<usize>,
        /// Active host's local approval for previewing one sent prompt.
        timeline: Option<Box<super::find::timeline::Menu>>,
        /// Number of literal occurrences per message. Timeline uses one.
        counts: Vec<usize>,
        /// Selected zero-based occurrence within this message.
        occurrence: usize,
        /// Current result in the filtered list.
        selected: usize,
    },
    /// Terminal-only display controls.
    Transcript { selected: usize },
    /// Local setting search or a single-value reset review.
    Settings(Box<super::display::settings::Menu>),
    /// Full keymap + slash command help.
    Help,
}

impl Overlay {
    /// Whether no overlay is open.
    pub fn is_none(&self) -> bool {
        matches!(self, Overlay::None)
    }

    /// Whether this overlay is a completion popup driven by composer text
    /// (as opposed to a modal picker).
    pub fn is_completion(&self) -> bool {
        matches!(self, Overlay::Slash { .. } | Overlay::Files { .. })
    }

    /// Whether this overlay consumes all keys (modal picker / help).
    pub fn is_modal(&self) -> bool {
        matches!(
            self,
            Overlay::Model { .. }
                | Overlay::Mcp(_)
                | Overlay::McpPrompt(_)
                | Overlay::Credentials(_)
                | Overlay::Workspaces(_)
                | Overlay::Tabs { .. }
                | Overlay::Queue(_)
                | Overlay::PendingSteers(_)
                | Overlay::TurnRedo(_)
                | Overlay::Media(_)
                | Overlay::Jobs(_)
                | Overlay::Workers(_)
                | Overlay::Diff(_)
                | Overlay::Handoffs(_)
                | Overlay::Approvals(_)
                | Overlay::Update(_)
                | Overlay::Aside(_)
                | Overlay::Goal(_)
                | Overlay::ChatCopy(_)
                | Overlay::DirectoryCopy(_)
                | Overlay::AttachmentReview(_)
                | Overlay::Diagnostics(_)
                | Overlay::ToolOutput(_)
                | Overlay::Overview(_)
                | Overlay::Highlights(_)
                | Overlay::UsageHistory(_)
                | Overlay::Stats(_)
                | Overlay::Todos(_)
                | Overlay::Lineage(_)
                | Overlay::Debug(_)
                | Overlay::Palette(_)
                | Overlay::Excerpt(_)
                | Overlay::Export(_)
                | Overlay::Fork(_)
                | Overlay::Fast(_)
                | Overlay::Sessions { .. }
                | Overlay::Agent { .. }
                | Overlay::Variants { .. }
                | Overlay::ConfirmExit
                | Overlay::SavedDrafts(_)
                | Overlay::Stash { .. }
                | Overlay::Skills { .. }
                | Overlay::Navigation { .. }
                | Overlay::Transcript { .. }
                | Overlay::Settings(_)
                | Overlay::Help
        )
    }
}

/// Only a typed shortcut can enter shell mode. Composer text alone, including
/// pasted or restored text beginning with a bang, never selects this mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UserShell {
    Off,
    Editing,
    Running,
    ChangingDirectory,
}

impl UserShell {
    pub(super) fn running(self) -> bool {
        matches!(self, Self::Running | Self::ChangingDirectory)
    }
}

// Bind a reasoning-effort key to its displayed route until the host takes
// it. Picker and cycle actions leave the composer entirely untouched.
#[derive(Debug)]
struct VariantRequest {
    effect: Effect,
    session: Option<Uuid>,
    agent: Option<String>,
    model: String,
    mode: AgentMode,
    workspace: PathBuf,
    command: Option<String>,
}

// The public effect has no arguments. Keep its exact source and draft
// private until the host checks them, even if another modal intervenes.
struct CompactionRequest {
    target: Box<CompactionTarget>,
    intent: CompactionIntent,
}

pub(super) enum CompactionIntent {
    Slash(stash::Stamp),
    Preview(stash::Stamp),
    Confirmed(Uuid),
}

// Compare editor and attachment identities without copying or reopening
// unsent content. Cursor and selection changes also retire the review.
#[derive(Clone, PartialEq)]
pub(super) struct CompactionTarget {
    owner: super::tabs::Row,
    editor: super::app::ReviewDraft,
    cursor: usize,
    selection: Option<std::ops::Range<usize>>,
    files: Uuid,
    queue: Uuid,
    redo: Option<Uuid>,
}

impl std::fmt::Debug for CompactionRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CompactionRequest").finish_non_exhaustive()
    }
}

/// Identifies the destructive action shown to the input-owning terminal.
/// Keep titles and stashed content out of the receipt and its diagnostics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct DeleteFrame {
    owner: Uuid,
    epoch: u64,
    item: Removal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Removal {
    Chat {
        id: Uuid,
        created: i64,
        updated: i64,
    },
    Draft {
        id: Uuid,
        position: usize,
    },
}

impl AppState {
    pub(super) fn reviewing_delete(&self) -> bool {
        matches!(
            &self.overlay,
            Overlay::Sessions {
                action: SessionAction::ConfirmDelete { .. },
                ..
            } | Overlay::Stash { deleting: true, .. }
        )
    }

    fn deletion(&self) -> Option<DeleteFrame> {
        if !self.prompt_available() {
            return None;
        }
        let item = match &self.overlay {
            Overlay::Sessions {
                action:
                    SessionAction::ConfirmDelete {
                        session_id,
                        error: None,
                    },
                error: None,
                ..
            } => {
                let row = self
                    .selected_session_record()
                    .filter(|row| row.id == *session_id)?;
                Removal::Chat {
                    id: row.id,
                    created: row.created_at,
                    updated: row.updated_at,
                }
            }
            Overlay::Stash {
                selected,
                deleting: true,
            } if self.stash_available() => Removal::Draft {
                id: self.stash_id(*selected)?,
                position: *selected,
            },
            _ => return None,
        };
        Some(DeleteFrame {
            owner: self.session_id?,
            epoch: self.transcript_epoch,
            item,
        })
    }

    pub(super) fn mark_delete_frame(&mut self) {
        self.painted_delete = self.deletion();
    }

    pub(super) fn delete_frame_current(&self) -> bool {
        self.painted_delete.is_some() && self.painted_delete == self.deletion()
    }
}

/// A protected action must match what the active terminal actually drew.
/// Values are deliberately absent, including hashes of secret input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ToolFrame {
    owner: Uuid,
    epoch: u64,
    request: Uuid,
    requester: Uuid,
    action: ToolAction,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ToolAction {
    Permission {
        offset: usize,
        expanded: bool,
        form: Option<Uuid>,
    },
    Save(EnvSecretScope),
}

impl AppState {
    fn tool_frame(&self) -> Option<ToolFrame> {
        if self.pending_question.is_some() && !self.reviewing_child_access() {
            return None;
        }
        let (request, requester, action) = if let Some(secret) = self.pending_secret.as_ref() {
            if secret.submitting {
                return None;
            }
            (
                secret.request_id,
                secret.session_id,
                ToolAction::Save(secret.scope),
            )
        } else {
            let modal = self.pending_permission.as_ref()?;
            let view = self.permission_view?;
            if modal.answered.is_some() || view.id != modal.request.id || !self.permission_ready() {
                return None;
            }
            (
                modal.request.id,
                modal.request.session_id,
                ToolAction::Permission {
                    form: self.pending_question.as_ref().map(|form| form.question_id),
                    offset: view.offset,
                    expanded: self.permission_fullscreen(),
                },
            )
        };
        Some(ToolFrame {
            owner: self.session_id?,
            epoch: self.transcript_epoch,
            request,
            requester,
            action,
        })
    }

    pub(super) fn mark_tool_frame(&mut self, secret_visible: bool) {
        if self.pending_secret.is_none() || secret_visible {
            self.painted_tool = self.tool_frame();
        }
    }

    pub(super) fn tool_frame_current(&self) -> bool {
        self.painted_tool.is_some() && self.painted_tool == self.tool_frame()
    }

    pub(super) fn awaiting_tool_frame(&self) -> bool {
        (self.pending_question.is_none() || self.reviewing_child_access())
            && self.pending_secret.as_ref().map_or_else(
                || {
                    self.pending_permission
                        .as_ref()
                        .is_some_and(|p| p.answered.is_none())
                },
                |s| !s.submitting,
            )
            && !self.tool_frame_current()
    }
}

// The host owns this small display marker for exactly the lifetime of
// the inverse. It never grants access to saved rows, files or their names.
pub(super) struct UndoBoundary {
    pub(super) id: Uuid,
    pub(super) epoch: u64,
    pub(super) agent: Option<String>,
    session: Uuid,
    created: i64,
    workspace: PathBuf,
    mode: AgentMode,
    model: String,
    entry: usize,
    notice: String,
}

/// A weak editor revision cannot be replayed after replacing a draft, even
/// with identical text. Never retain prompt or attachment bytes for exit.
#[derive(Debug)]
pub(super) struct ExitOrigin {
    session: Option<Uuid>,
    tab: Option<super::tabs::Identity>,
    epoch: u64,
    batch: Uuid,
    revision: std::sync::Weak<()>,
}

impl ExitOrigin {
    fn capture(state: &AppState) -> Self {
        Self {
            session: state.session_id,
            tab: state
                .session_id
                .and_then(|id| state.tabs.find(id))
                .map(|tab| tab.identity()),
            epoch: state.transcript_epoch,
            batch: state.pending_files.batch_id(),
            revision: state.composer.projection_revision(),
        }
    }

    fn current(&self, state: &AppState) -> bool {
        self.session == state.session_id
            && self.tab
                == state
                    .session_id
                    .and_then(|id| state.tabs.find(id))
                    .map(|tab| tab.identity())
            && self.epoch == state.transcript_epoch
            && self.batch == state.pending_files.batch_id()
            && self.revision.ptr_eq(&state.composer.projection_revision())
    }
}

/// Complete TUI state (transcript, composer, overlays, modal, status).
#[derive(Debug)]
pub struct AppState {
    /// Affects display only. The runner and fork paths use stored history.
    pub(crate) mini_replay: Option<usize>,
    pub(super) mini_quiet: bool,
    pub(super) mini_inspect: bool,
    /// A completed local ! command is being reviewed on Mini's private screen.
    pub(super) mini_shell_review: bool,
    /// User PTYs live only on the private interactive surface.
    pub(super) terminals: super::terminal_pane::Panel,
    /// Only a regular, unmodified primary Build turn may inspect live shells.
    pub(super) shell_turn: Option<u64>,
    shell_activity: Option<activity::ShellActivity>,
    /// Exact primary turn minted by the host. Never set by the reducer.
    pub(super) live_tab_job: Option<u64>,
    /// Only prompts submitted here establish a stable prefix for /btw.
    pub(super) aside_turn: Option<super::aside::Turn>,
    pub(super) goal_run: Option<Box<super::goal::Run>>,
    /// The host reloads the objective and reason only on explicit inspection.
    pub(super) saved_goal: Option<super::goal::Saved>,
    pub(super) goal_hint: Option<super::goal::Hint>,
    pub(super) reply_groups: super::mini::summary::ReplyGroups,
    pub(super) mini_turn: Option<super::mini::summary::Measurement>,
    /// Changes when a restored transcript replaces the visible entries.
    pub(super) transcript_epoch: u64,
    /// Workspace root the session operates in.
    pub workspace_root: PathBuf,
    /// Workspace directory name shown in the status rail.
    pub workspace_name: String,
    /// Active session id (`None` only before the host attaches a session).
    pub session_id: Option<Uuid>,
    /// A worker transcript may be inspected but cannot act as a primary chat.
    pub(super) worker_parent: Option<Uuid>,
    /// Session title (empty until the runner names it).
    pub session_title: String,
    /// Live agent mode for the active runner.
    pub mode: AgentMode,
    /// Mirror the active runtime. This flag cannot grant permissions.
    pub(super) auto_approve: bool,
    /// Active model catalog id.
    pub model_id: String,
    /// All catalog models offered by the `/model` picker.
    pub catalog_models: Vec<ModelSpec>,
    /// Newest explicit choices first. Cycling preserves this ordering.
    pub(super) recent_models: Vec<String>,
    pub(super) favorites: super::favorites::Favorites,
    pub(super) model_menu: super::models::ModelMenu,
    pub(super) palette_pointer: super::app::palette_pointer::Pointer,
    variant_request: Option<Box<VariantRequest>>,
    compaction_request: Option<Box<CompactionRequest>>,
    pub(super) rename_request: Option<Box<super::navigation::RenameRequest>>,
    /// Display controls only, independent from model effort and tool execution.
    pub(super) view: super::display::TranscriptDisplay,
    pub(super) keymap: super::keymap::Keymap,
    pub(super) colors: super::theme::colors::LaunchColors,
    pub(super) wheel: super::display::Wheel,
    /// Coordinate mapping for the last unobscured interactive frame.
    pub(super) scrollbar_input: Option<scrollbar::Pointer>,
    pub(super) latest_pointer: Option<Box<super::display::Latest>>,
    pub(super) directory_pointer: Option<Box<super::clipboard::DirectoryPointer>>,
    pub(super) completion_labels: Option<super::app::slash_pointer::Labels>,
    pub(super) command_input: Option<Box<super::app::slash_pointer::Typed>>,
    pub(super) tab_pointer: super::render::tab_strip::Pointer,
    pub(super) tab_mention: Option<Box<super::tabs::Mention>>,
    // Only the currently painted literal lookup can authorize a tab effect.
    pub(super) tab_lookup_ticket: Option<Uuid>,
    pub(super) lookup_screen: Option<ratatui::layout::Size>,
    pub(super) tab_link: Option<Box<super::tabs::Link>>,
    /// Only the complete, unobscured Ctrl+B footer hint in the last frame.
    pub(super) queue_labels: super::queue::Labels,
    pub(super) queue_help: Option<super::queue::Guidance>,
    pub(super) busy_line: Option<Box<super::queue::BusyLine>>,
    pub(super) emoji_cells: super::render::EmojiCells,
    pub(super) composer_targets: Option<Box<super::app::paste_pointer::Targets>>,
    pub(super) composer_pointer: Option<Box<super::app::composer_pointer::Receipt>>,
    pub(super) background_hint: Option<ratatui::layout::Rect>,
    pub(super) selection: super::clipboard::selection::Selection,
    /// Per-entry overrides belong to this replay only, never to settings.
    pub(super) folded_summaries: HashMap<usize, bool>,
    pub(super) expanded_prompt: Option<(Option<Uuid>, u64, usize)>,
    /// Slash-command palette (built-ins + loaded custom commands).
    pub commands: Vec<SlashCommand>,
    /// T98: loaded agents for `/agent` and per-command validation (Build
    /// first, then custom definitions in name order).
    pub agents: Vec<AgentChoice>,
    pub(super) agent_labels: agent_menu::AgentLabels,
    pub(super) local_scope: Option<Box<super::sessions::LocalScope>>,
    pub(super) saved_search: Option<Box<super::saved_search::Panel>>,
    pub(super) skill_menu: Option<Box<super::navigation::SkillMenu>>,
    pub(super) agent_menu: Option<Box<agent_menu::AgentMenu>>,
    /// T98: the session's persisted primary agent (`None` = Build/default).
    pub active_agent: Option<String>,
    /// Workspace files indexed for `@file` completion.
    pub workspace_files: Vec<String>,
    pub(super) editor_context: Option<super::editor_context::Context>,
    pub(super) file_menu: super::file_search::Menu,
    pub(super) status_typed: bool,
    pub(super) status_folder: Option<Box<super::file_search::Position>>,
    /// Summed token usage and cost for the active session.
    pub tokens: TokenTotals,
    pub(super) usage: super::usage::Usage,
    pub(super) targets: super::usage::Targets,
    pub(super) debug: Box<super::debug::Monitor>,
    /// Whether a turn (or explicit compaction) is running.
    pub busy: bool,
    /// The current foreground step's transient pre-stream retry notice.
    pub(super) retrying: Option<String>,
    retry_owner: Option<Uuid>,
    /// Visible only while the provider is preparing a call. Never a tool card.
    pub(super) tool_input: Option<(Uuid, String)>,
    pub(crate) user_shell: UserShell,
    /// Whether cancellation was requested for the running turn.
    pub cancelling: bool,
    /// Animation tick (spinner frame) incremented by the host.
    pub tick: u64,
    /// Exit code derived from the last completed turn.
    pub last_exit_code: i32,
    /// Last error message shown inline, if any.
    pub last_error: Option<String>,
    // A foreground fatal notice is also reported by the task result.
    // Retain a row identity only, scoped to this session and transcript.
    // Unrelated notices or an older turn cannot satisfy a missing receipt.
    pub(super) fatal_notice: Option<(Uuid, u64, usize)>,
    /// Ephemeral, local to a private terminal. Only an actual turn settlement
    /// can issue a failure notice, never replayed history.
    pub(super) failure: Option<Box<super::render::failure::Banner>>,
    /// Why the last turn stopped.
    pub last_stop: Option<TurnStopReason>,
    /// Whether the `TurnFinished` event for the current turn was observed.
    pub turn_finished_seen: bool,
    /// Scrollable transcript entries.
    pub transcript: Vec<TranscriptEntry>,
    /// Durable row identities whose text must not be re-applied by a
    /// delayed event after a switch, restore, or lost-event repair.
    restored_rows: HashSet<Uuid>,
    // Replaying this chat after Undo or Redo must not promote an observed
    // queue or paid submission into an editable direct prompt.
    retained_only: HashSet<Uuid>,
    // Transcript indices are append-only until reset. Inline results may
    // outlive a duplicate completion, but inspection needs an exact pair.
    pub(super) paired_outputs: HashMap<usize, Uuid>,
    // Offer one navigation cue on the newest matching replay row. Never
    // attach a live diff origin to a restored tool.
    saved_review_hint: Option<Box<SavedReviewHint>>,
    // Only the current turn's suffix can contain live, unfinished calls.
    first_live_tool: Option<usize>,
    // Freshly matched transcript positions only. Neither the child ID,
    // worker title, prompt nor launch output belongs in a status hint.
    active_launches: Vec<usize>,
    /// A replay may merge text from adjacent parts before drawing. Reject
    /// ambiguous source identities before rebinding a reading position.
    pub(super) bookmark_rows_valid: bool,
    /// Exact, ordered rows loaded by replay. Display-only deltas can never
    /// authorize deleting unseen saved messages.
    pub(super) rewind_window: opencode_storage::history::RewindWindow,
    // A public view can request a review but cannot hold the private receipt.
    pub(super) turn_redo: Option<Uuid>,
    undo_boundary: std::sync::Weak<UndoBoundary>,
    pub(super) history_barrier: bool,
    // Drain buffered submits after a picker, history recall or tab switch.
    pub(super) picker_barrier: bool,
    // Allow further navigation while the tab button barrier protects a page jump.
    pub(super) paging_chats: bool,
    pub(super) painted_session_choice: Option<Uuid>,
    // A queued submit must not race an asynchronous paste or its rejection.
    pub(super) clipboard_barrier: bool,
    // A lost focus report invalidates directory review until focus returns.
    pub(super) directory_blurred: bool,
    pub(super) exit_input: Option<Box<ExitOrigin>>,
    exit_review: Option<Box<ExitOrigin>>,
    pub(super) exit_frame: Option<ratatui::layout::Size>,
    rewind_through: usize,
    /// Whether the transcript sticks to the latest line.
    pub follow_latest: bool,
    /// Resolve a logical message against the next frame's wrapped lines.
    pub(super) find_focus: Option<super::find::Focus>,
    pub(super) navigation_page: Option<Box<super::find::Page>>,
    pub(super) find_ask: Option<Box<super::find::Ask>>,
    pub(super) transcript_width: usize,
    pub(super) summary_reflow_pending: bool,
    pub(super) pending_jump: Option<usize>,
    pub(super) navigation_cursor: Option<usize>,
    /// First entry in the rendered viewport, used after manual scrolling.
    pub(super) viewport_entry: Option<usize>,
    /// Wrapped line inside that entry. New streamed output below the
    /// viewport must not move a reader through an earlier message.
    pub(super) viewport_line: usize,
    /// Temporary empty rows below a message brought to the top. This
    /// belongs to one painted viewport, never a saved tab or transcript.
    pub(super) viewport_padding: usize,
    pub(super) help_scroll: HelpScroll,
    pub(super) help_filter: Option<Box<HelpFilter>>,
    /// Lines scrolled above the latest line when `follow_latest` is false.
    pub scroll_back: usize,
    /// Height of the last interactive transcript after composer layout.
    pub(super) viewport_rows: usize,
    pub(super) composer_width: usize,
    /// Repeated Enter must never send a draft just restored or populated.
    pub(super) suppress_repeat: bool,
    /// Expiring Ctrl+X key prefix for prompt actions.
    pub(super) leader_at: Option<Instant>,
    pub(super) interrupted_leader: Option<Instant>,
    /// Selected tool-card ordinal, if any.
    pub selected_tool: Option<usize>,
    pub(super) output_target: Option<Box<super::tool_output::Source>>,
    pub(super) transcript_palette: Option<Box<super::tool_output::PaletteTranscript>>,
    pub(super) activity_target: Option<Box<super::tool_output::ActivityTarget>>,
    pub(super) open_activity: Option<Box<super::tool_output::ActivityTarget>>,
    /// Eligible for one layout pass only, after deliberately folding this group.
    pub(super) collapsed_activity: Option<Box<super::tool_output::ActivityTarget>>,
    pub(super) tool_pointer: Option<Box<super::tool_output::Pointer>>,
    /// Active popup/overlay.
    pub overlay: Overlay,
    /// Permission modal currently shown.
    pub pending_permission: Option<PermissionModal>,
    pub(super) permission_view: Option<PermissionViewport>,
    permission_layout: Option<permission::Layout>,
    pub(super) feedback_offer: Option<(Uuid, u64)>,
    pub(super) permission_selection: Option<permission::Selection>,
    pub(super) permission_note: Option<Box<feedback::Form>>,
    /// Drain typeahead from a closed editor before resuming any other prompt.
    pub(super) note_barrier: bool,
    /// Permission requests queued behind the modal (engine is FIFO; normally empty).
    pub permission_backlog: VecDeque<PermissionRequest>,
    /// T101: active ask-user question form, if the model is waiting for an answer.
    pub pending_question: Option<QuestionModal>,
    pub(super) question_page: Option<QuestionPage>,
    // An explicit detour to a child's access request. Both brokers keep
    // their original owners and the form draft stays in its existing slot.
    question_access: Option<(Uuid, Uuid)>,
    pub(super) question_pointer: super::render::QuestionPointer,
    question_tabs: Option<QuestionTabs>,
    /// T101: pending question sets queued behind the active form (several
    /// read-only `question` calls may wait in one batch; shown one at a time).
    pub question_backlog: VecDeque<PendingQuestion>,
    /// T111: active masked secret prompt, if the model is waiting for a value.
    pub pending_secret: Option<SecretModal>,
    /// A newly announced question must not redirect the next keystrokes
    /// out of a masked editor, even after deleting the last character.
    pub(super) editing_secret: Option<Uuid>,
    /// T111: pending secret requests queued behind the active prompt (shown
    /// one at a time, oldest first).
    pub secret_backlog: VecDeque<PendingSecretRequest>,
    /// Filtered task labels and statuses with local ordinal IDs.
    pub todos: Vec<TodoItem>,
    pub(super) todo_scope: Option<super::todos::Scope>,
    pub(super) mcp_overview: Option<super::sidebar::McpOverview>,
    pub(super) sidebar: super::sidebar::Sidebar,
    /// Recent diagnostic counts by normalized workspace-relative path.
    pub diagnostics: BTreeMap<String, usize>,
    pub(super) problems: super::diagnostics::Problems,
    /// Multi-line prompt composer.
    pub composer: Composer,
    /// Each fork has its own recall list. None stores ordinary chat history.
    pub(super) tabs: super::tabs::Tabs,
    pub(super) followups: super::followups::Followups,
    pub(super) media_history: super::media::MediaHistory,
    pub(super) pip: Option<Box<super::media::pip::Player>>,
    // A text row within a multipart request is not a complete prompt.
    pub(super) partial_prompts: HashSet<usize>,
    // Only a restored row or explicit persisted steer receipt proves
    // which message an interactive Timeline fork should start before.
    pub(super) prompt_rows: HashMap<usize, Uuid>,
    // Steer receipts and live sends do not carry persisted timestamps.
    // Never substitute their local arrival time.
    pub(super) prompt_times: HashMap<Uuid, (usize, i64)>,
    // Only a settled foreground turn can prove a reply was complete.
    // Stored partial answers can have the same part shape as a full one.
    pub(super) completed_reply: Option<(Uuid, i64)>,
    pub(super) pending_files: crate::cli::attachments::PendingFiles,
    pub(super) prompt_images: Option<super::thumbnail::PromptImages>,
    pub(super) session_images: Option<super::thumbnail::session::SessionImages>,
    stash: stash::Stash,
    pub(super) painted_delete: Option<DeleteFrame>,
    pub(super) painted_tool: Option<ToolFrame>,
    /// First press time of an idle Esc / Ctrl+C double-tap.
    pub last_interrupt_at: Option<Instant>,
    /// Whether the next Esc / Ctrl+C press quits.
    pub quit_armed: bool,
    /// Message id of the assistant text currently being streamed.
    pub stream_assistant: Option<Uuid>,
    /// Start of the current continuous text segment. Mini uses this to avoid
    /// flashing a preview for a reply that is already about to be committed.
    pub(super) stream_text_since: Option<Instant>,
    /// Message id of the reasoning block currently being streamed.
    pub stream_reasoning: Option<Uuid>,
}

/// Unsent inputs remain in memory and follow the exact workspace and chat.
/// Never include their text or attachment payloads in diagnostic output.
#[derive(Default)]
pub(super) struct WorkspaceInput {
    composer: Composer,
    tabs: super::tabs::Tabs,
    followups: super::followups::Followups,
    pending_files: crate::cli::attachments::PendingFiles,
    stash: stash::Stash,
}

impl WorkspaceInput {
    pub(super) fn tabs(&self) -> &super::tabs::Tabs {
        &self.tabs
    }
}

impl AppState {
    /// Keep project-wide state with the physical terminal. Chat-specific
    /// prompt brokers, drafts and transcript state live with their own turn.
    pub(super) fn exchange_tab_ui(&mut self, other: &mut Self) {
        use std::mem::swap;
        self.stash.filter.reset();
        other.stash.filter.reset();
        swap(&mut self.tabs, &mut other.tabs);
        swap(&mut self.stash, &mut other.stash);
        swap(&mut self.favorites, &mut other.favorites);
        swap(&mut self.recent_models, &mut other.recent_models);
        swap(&mut self.view, &mut other.view);
        swap(&mut self.keymap, &mut other.keymap);
        swap(&mut self.colors, &mut other.colors);
        swap(&mut self.editor_context, &mut other.editor_context);
    }

    pub(super) fn swap_workspace_input(&mut self, saved: &mut WorkspaceInput) {
        self.followups.pause();
        self.stash.filter.reset();
        saved.stash.filter.reset();
        std::mem::swap(&mut self.composer, &mut saved.composer);
        std::mem::swap(&mut self.tabs, &mut saved.tabs);
        std::mem::swap(&mut self.followups, &mut saved.followups);
        self.prompt_images = None;
        std::mem::swap(&mut self.pending_files, &mut saved.pending_files);
        std::mem::swap(&mut self.stash, &mut saved.stash);
    }

    pub(super) fn can_show_workers(&self) -> bool {
        self.busy
            && !self.cancelling
            && self.worker_parent.is_none()
            && !self.view.hide_tool_details
            && !self.quiet_mini()
    }

    // A successful subagent call confirms launch only. Use the runner's
    // live direct jobs, never arguments, child messages or stored cards.
    pub(super) fn bind_worker_activity(&mut self, launches: &[(Uuid, String)]) {
        self.active_launches.clear();
        if launches.is_empty() || !self.can_show_workers() {
            return;
        }
        for launch @ (owner, call) in launches {
            if self.restored_rows.contains(owner)
                || owner.is_nil()
                || call.is_empty()
                || launches.iter().filter(|other| *other == launch).count() != 1
            {
                continue;
            }
            // Duplicates are ambiguous even when only one card completed.
            let mut matches = self
                .transcript
                .iter()
                .enumerate()
                .filter_map(|(index, row)| {
                    let TranscriptEntry::Tool(card) = row else {
                        return None;
                    };
                    (card.message_id == Some(*owner) && card.call_id == *call).then_some(index)
                });
            let Some(index) = matches.next() else {
                continue;
            };
            if matches.next().is_none() && self.confirmed_worker_launch(index) {
                self.active_launches.push(index);
            }
        }
    }

    fn confirmed_worker_launch(&self, index: usize) -> bool {
        let Some(TranscriptEntry::Tool(card)) = self.transcript.get(index) else {
            return false;
        };
        card.name == "subagent"
            && card.status == ToolStatus::Completed
            && !card.is_error
            && !card.truncated
            && card.message_id.is_some_and(|owner| {
                self.paired_outputs.get(&index) == Some(&owner)
                    && !self.restored_rows.contains(&owner)
            })
    }

    pub(super) fn active_worker_at(&self, index: usize) -> bool {
        self.active_launches.contains(&index)
            && self.can_show_workers()
            && self.confirmed_worker_launch(index)
    }

    pub(super) fn active_workers(&self) -> impl Iterator<Item = usize> + '_ {
        let shown = self.can_show_workers();
        self.active_launches
            .iter()
            .copied()
            .filter(move |&index| shown && self.confirmed_worker_launch(index))
    }

    pub(super) fn active_worker_count(&self) -> usize {
        self.active_workers().count()
    }

    #[cfg(test)]
    pub(super) fn worker_active(&self) -> bool {
        self.active_worker_count() != 0
    }

    pub(super) fn worker_notice(&mut self) {
        self.push_notice(
            NoticeKind::Warning,
            "Worker transcript is view-only. Use Ctrl+L to open the parent chat or Ctrl+N for a new chat.",
        );
    }

    /// Create empty state for a workspace with the built-in slash palette.
    pub fn new(workspace_root: impl Into<PathBuf>) -> Self {
        let workspace_root = workspace_root.into();
        let workspace_name = workspace_root
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::to_owned)
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| workspace_root.display().to_string());
        Self {
            mini_replay: None,
            mini_quiet: false,
            mini_inspect: false,
            mini_shell_review: false,
            terminals: Default::default(),
            shell_turn: None,
            shell_activity: None,
            live_tab_job: None,
            aside_turn: None,
            goal_run: None,
            saved_goal: None,
            goal_hint: None,
            reply_groups: Default::default(),
            mini_turn: None,
            transcript_epoch: 0,
            variant_request: None,
            compaction_request: None,
            rename_request: None,
            debug: Box::default(),
            workspace_root,
            workspace_name,
            session_id: None,
            worker_parent: None,
            session_title: String::new(),
            mode: AgentMode::Build,
            auto_approve: false,
            model_id: String::new(),
            catalog_models: Vec::new(),
            recent_models: Vec::new(),
            favorites: Default::default(),
            model_menu: Default::default(),
            palette_pointer: Default::default(),
            view: Default::default(),
            keymap: Default::default(),
            colors: Default::default(),
            wheel: Default::default(),
            scrollbar_input: None,
            latest_pointer: None,
            directory_pointer: None,
            completion_labels: None,
            command_input: None,
            tab_pointer: Default::default(),
            tab_mention: None,
            tab_lookup_ticket: None,
            lookup_screen: None,
            tab_link: None,
            queue_labels: Default::default(),
            queue_help: None,
            busy_line: None,
            emoji_cells: Default::default(),
            composer_targets: None,
            composer_pointer: None,
            background_hint: None,
            selection: Default::default(),
            folded_summaries: HashMap::new(),
            expanded_prompt: None,
            commands: tui_builtin_commands(),
            agents: Vec::new(),
            agent_labels: Default::default(),
            local_scope: None,
            saved_search: None,
            skill_menu: None,
            agent_menu: None,
            active_agent: None,
            workspace_files: Vec::new(),
            editor_context: None,
            file_menu: Default::default(),
            status_typed: false,
            status_folder: None,
            tokens: TokenTotals::default(),
            usage: Default::default(),
            targets: Default::default(),
            busy: false,
            retrying: None,
            retry_owner: None,
            tool_input: None,
            user_shell: UserShell::Off,
            cancelling: false,
            tick: 0,
            last_exit_code: 0,
            last_error: None,
            fatal_notice: None,
            failure: None,
            last_stop: None,
            turn_finished_seen: true,
            transcript: Vec::new(),
            restored_rows: HashSet::new(),
            retained_only: HashSet::new(),
            paired_outputs: HashMap::new(),
            saved_review_hint: None,
            first_live_tool: None,
            active_launches: Vec::new(),
            bookmark_rows_valid: true,
            rewind_window: Default::default(),
            turn_redo: None,
            undo_boundary: Default::default(),
            history_barrier: false,
            picker_barrier: false,
            paging_chats: false,
            painted_session_choice: None,
            clipboard_barrier: false,
            directory_blurred: false,
            exit_input: None,
            exit_review: None,
            exit_frame: None,
            rewind_through: 0,
            follow_latest: true,
            find_focus: None,
            navigation_page: None,
            find_ask: None,
            transcript_width: 1,
            summary_reflow_pending: false,
            pending_jump: None,
            navigation_cursor: None,
            viewport_entry: None,
            viewport_line: 0,
            viewport_padding: 0,
            help_scroll: HelpScroll::default(),
            help_filter: None,
            scroll_back: 0,
            viewport_rows: PAGE_LINES,
            composer_width: usize::MAX,
            suppress_repeat: false,
            leader_at: None,
            interrupted_leader: None,
            selected_tool: None,
            output_target: None,
            transcript_palette: None,
            activity_target: None,
            open_activity: None,
            collapsed_activity: None,
            tool_pointer: None,
            overlay: Overlay::None,
            pending_permission: None,
            permission_view: None,
            permission_layout: None,
            feedback_offer: None,
            permission_selection: None,
            permission_note: None,
            note_barrier: false,
            permission_backlog: VecDeque::new(),
            pending_question: None,
            question_page: None,
            question_access: None,
            question_pointer: Default::default(),
            question_tabs: None,
            question_backlog: VecDeque::new(),
            pending_secret: None,
            editing_secret: None,
            secret_backlog: VecDeque::new(),
            todos: Vec::new(),
            todo_scope: None,
            mcp_overview: None,
            sidebar: Default::default(),
            diagnostics: BTreeMap::new(),
            problems: Default::default(),
            composer: Composer::default(),
            tabs: Default::default(),
            followups: Default::default(),
            media_history: Default::default(),
            pip: None,
            partial_prompts: Default::default(),
            prompt_rows: Default::default(),
            prompt_times: Default::default(),
            completed_reply: None,
            pending_files: Default::default(),
            prompt_images: None,
            session_images: None,
            stash: Default::default(),
            painted_delete: None,
            painted_tool: None,
            last_interrupt_at: None,
            quit_armed: false,
            stream_assistant: None,
            stream_text_since: None,
            stream_reasoning: None,
        }
    }

    /// Set the initial mode.
    pub fn with_mode(mut self, mode: AgentMode) -> Self {
        self.mode = mode;
        self
    }

    /// Set the active model id.
    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.model_id = model.into();
        self
    }

    /// Set the catalog models offered by the model picker.
    pub fn with_catalog(mut self, models: Vec<ModelSpec>) -> Self {
        self.usage.free_routes.clear();
        self.catalog_models = models
            .into_iter()
            .filter(|model| model.retired_replacement.is_none())
            .collect();
        self
    }

    /// Replace the slash-command palette.
    pub fn with_commands(mut self, mut commands: Vec<SlashCommand>) -> Self {
        // Embedders can supply their own palette. Keep the same precedence
        // as the config loader for local navigation and display commands.
        let custom: HashSet<_> = commands
            .iter()
            .filter(|row| !row.is_builtin())
            .map(|row| row.name.to_ascii_lowercase())
            .collect();
        commands.retain(|row| {
            (row.is_builtin()
                || !row
                    .name
                    .eq_ignore_ascii_case(BuiltinCommand::Terminal.name()))
                && !matches!(row.kind, SlashCommandKind::Builtin(command)
            if command.yields_to_custom() && custom.contains(command.name()))
        });
        self.commands = commands;
        self
    }

    /// T98: set the loaded agent rows (Build first, then custom definitions).
    pub fn with_agents(mut self, agents: Vec<AgentChoice>) -> Self {
        self.agents = agents;
        self
    }

    /// T98: replace the loaded agent rows after a runtime rebuild (for example
    /// a `/model` switch refreshes Build's effective model).
    pub fn set_agents(&mut self, agents: Vec<AgentChoice>) {
        self.skill_menu = None;
        self.agent_menu = None;
        self.agents = agents;
    }

    pub(super) fn install_agent_choices(
        &mut self,
        agents: Vec<AgentChoice>,
        paths: &opencode_integrations::config::ConfigPaths,
    ) {
        self.agent_labels.install(&agents, paths);
        self.set_agents(agents);
    }

    /// T98: mirror the session's active primary agent (`None` = Build) for the
    /// status rail and picker marker. The host owns persistence and runner
    /// construction.
    pub fn set_active_agent(&mut self, agent: Option<String>) {
        self.variant_request = None;
        self.compaction_request = None;
        self.rename_request = None;
        self.active_agent = agent;
    }

    /// Exact primary agent identity for routing (`build` when default).
    pub fn active_agent_label(&self) -> &str {
        self.active_agent.as_deref().unwrap_or("build")
    }

    pub(super) fn displayed_model(&self) -> &str {
        self.active_agent
            .as_ref()
            .and_then(|name| {
                self.agents
                    .iter()
                    .find(|row| row.primary && row.id == *name)
            })
            .map_or(&self.model_id, |row| &row.model)
    }

    pub(super) fn has_fast_command(&self) -> bool {
        self.commands.iter().any(|command| {
            matches!(
                command.kind,
                SlashCommandKind::Builtin(BuiltinCommand::Fast)
            )
        })
    }

    pub(super) fn has_fast_prefix(&self) -> bool {
        let chars = self.composer.chars();
        chars.get(5).is_some_and(|c| c.is_whitespace())
            && chars
                .iter()
                .zip("/fast".chars())
                .all(|(a, b)| a.eq_ignore_ascii_case(&b))
            && self.has_fast_command()
    }

    pub(super) fn fast_prompt<'a>(&self, draft: &'a str) -> Option<&'a str> {
        let (name, text) = draft.split_once(char::is_whitespace).unwrap_or((draft, ""));
        // Only the first separator belongs to the command. Pasted bodies
        // can rely on every subsequent space, including indentation.
        (name.eq_ignore_ascii_case("/fast") && self.has_fast_command()).then_some(text)
    }

    pub(super) fn native_prompt_command(&self, text: &str) -> Option<BuiltinCommand> {
        let name = text.split_whitespace().next()?.strip_prefix('/')?;
        let command = [
            BuiltinCommand::Init,
            BuiltinCommand::Review,
            BuiltinCommand::Export,
        ]
        .into_iter()
        .find(|command| name.eq_ignore_ascii_case(command.name()))?;
        self.commands
            .iter()
            .any(|row| row.kind == SlashCommandKind::Builtin(command))
            .then_some(command)
    }

    pub(super) fn exit_command(&self, text: &str) -> bool {
        let Some(name) = text.trim().strip_prefix('/') else {
            return super::followups::exit_word(text);
        };
        (name.eq_ignore_ascii_case("exit")
            && self
                .commands
                .iter()
                .any(|row| row.kind == SlashCommandKind::Builtin(BuiltinCommand::Exit)))
            || (name.eq_ignore_ascii_case("q") || name.eq_ignore_ascii_case("quit"))
                && self.local_alias(name) == Some("exit")
    }

    pub(super) fn typed_exit(&self) -> bool {
        self.exit_input
            .as_ref()
            .is_some_and(|origin| origin.current(self))
            && self.composer.plain_queue_input()
            && !self.composer.has_recall_draft()
            && !self.has_files()
            && !self.directory_blurred
    }

    pub(super) fn remember_exit_input(&mut self) {
        self.exit_input = Some(Box::new(ExitOrigin::capture(self)));
    }

    pub(super) fn begin_exit(&mut self, preserve: bool) {
        if !self.tab_idle() {
            self.push_notice(
                NoticeKind::Warning,
                "Wait for the turn to finish or cancel it before exiting.",
            );
        } else if !self.typed_exit() {
            self.refuse_exit();
        } else {
            if !preserve {
                // The standalone slash-command API consumes a selected verb.
                self.composer.clear();
            }
            self.reset_interrupt();
            self.exit_review = Some(Box::new(ExitOrigin::capture(self)));
            self.exit_frame = None;
            self.overlay = Overlay::ConfirmExit;
        }
    }

    pub(super) fn refuse_exit(&mut self) {
        self.push_notice(NoticeKind::Warning, "Draft kept. Type /exit directly in an empty prompt without attachments, or edit the text to send a message.");
    }

    pub(super) fn exit_ready(&self) -> bool {
        matches!(self.overlay, Overlay::ConfirmExit)
            && self.tab_idle()
            && !self.directory_blurred
            && self
                .exit_review
                .as_ref()
                .is_none_or(|origin| origin.current(self))
    }

    pub(super) fn paint_exit(&mut self, screen: ratatui::layout::Size) {
        if self.exit_ready() {
            // The installed-update dialog can also open this warning
            // directly, without a composer command.
            if self.exit_review.is_none() {
                self.exit_review = Some(Box::new(ExitOrigin::capture(self)));
            }
            self.exit_frame = Some(screen);
        }
    }

    pub(super) fn check_exit_screen(&mut self, screen: ratatui::layout::Size) -> bool {
        if self.exit_frame.is_some_and(|size| size != screen) {
            self.exit_frame = None;
            return true;
        }
        false
    }

    pub(super) fn direct_prompt_warning(&self, text: &str) -> Option<&'static str> {
        if super::terminal_commands::command(text) {
            return Some(super::terminal_commands::DIRECT);
        }
        if ["/undo turn", "/redo turn"]
            .iter()
            .any(|command| text.trim().eq_ignore_ascii_case(command))
        {
            return Some("Type /undo turn or /redo turn directly to review chat history.");
        }
        if super::app::update::command(text) {
            return Some(super::app::update::DIRECT);
        }
        if super::app::approvals::command(text) {
            return Some(super::app::approvals::DIRECT);
        }
        match self.native_prompt_command(text)? {
            BuiltinCommand::Export => Some("Type /export directly to review a transcript."),
            BuiltinCommand::Review => Some("Type /review directly to inspect Git changes."),
            BuiltinCommand::Init => Some("Type /init directly to prepare a draft."),
            _ => None,
        }
    }

    pub(super) fn command_selected(&self, command: BuiltinCommand) -> bool {
        matches!(&self.overlay, Overlay::Slash{selected,matches,..}
            if matches.get(*selected).and_then(|index| self.commands.get(*index))
            .is_some_and(|row| row.kind == SlashCommandKind::Builtin(command)))
    }

    pub(super) fn init_selected(&self) -> bool {
        self.command_selected(BuiltinCommand::Init)
    }

    /// Only a direct, complete command (or the explicit palette action on
    /// an empty composer) can prepare this draft. No host action is issued.
    pub(super) fn prepare_init(&mut self, palette: bool) -> Vec<Effect> {
        self.suppress_repeat = true;
        let active = self.session_id.is_some_and(|id| self.workspace_idle(id));
        let origin = if palette {
            self.composer.is_empty() && self.composer.copy_origin()
        } else {
            self.direct_command_id().is_some()
        };
        if !active || self.has_files() || !origin || self.native_prompt_command("/init").is_none() {
            self.push_notice(
                NoticeKind::Warning,
                "Draft kept. Type /init directly in an idle chat without attachments.",
            );
            return Vec::new();
        }
        let draft = self.composer.text();
        let focus = if palette
            || "/init"
                .get(..draft.len())
                .is_some_and(|part| !draft.is_empty() && part.eq_ignore_ascii_case(&draft))
        {
            ""
        } else if draft.starts_with('/')
            && self.native_prompt_command(&draft) == Some(BuiltinCommand::Init)
        {
            draft["/init".len()..].trim()
        } else {
            self.push_notice(
                NoticeKind::Warning,
                "Draft kept. Use /init or /init followed by a focus.",
            );
            return Vec::new();
        };
        if draft.chars().any(super::palette::unsafe_character) {
            self.push_notice(
                NoticeKind::Warning,
                "Use a single line of visible text with /init.",
            );
            return Vec::new();
        }
        let mut prompt = if self.mode.is_read_only() {
            String::from("Inspect this repository and propose a concise AGENTS.md for its root in chat. Leave all files unchanged.")
        } else {
            String::from("Inspect this repository and create or update AGENTS.md at its root.")
        };
        prompt.push_str(" Verify the project layout, conventions, build and test commands. Preserve useful existing guidance. Keep the instructions concise and specific to this repository. Exclude secrets.");
        if !focus.is_empty() {
            prompt.push_str("\n\n");
            prompt.push_str(focus);
        }
        self.close_overlay();
        self.composer.typed_context = None;
        self.composer
            .replace_token(0, self.composer.chars().len(), &prompt);
        Vec::new()
    }

    pub(super) fn review_fast(&mut self, slash: bool) -> Vec<Effect> {
        self.suppress_repeat = true;
        let Some(session) = self.session_id else {
            return Vec::new();
        };
        if !self.workspace_idle(session) {
            self.push_notice(
                NoticeKind::Warning,
                "Fast mode requires an idle primary chat.",
            );
            return Vec::new();
        }
        self.overlay = Overlay::None;
        vec![Effect::ReviewFast { session, slash }]
    }

    /// Set the workspace files indexed for `@file` completion.
    pub fn with_workspace_files(mut self, files: Vec<String>) -> Self {
        self.workspace_files = files;
        self
    }

    /// Set the active mode and return the effect the host must apply.
    pub fn set_mode(&mut self, mode: AgentMode) -> Vec<Effect> {
        if self.worker_parent.is_some() {
            self.worker_notice();
            return Vec::new();
        }
        if self.mode == mode {
            return Vec::new();
        }
        // A prompt staged in Plan must never run automatically in Build.
        self.interrupt_queue();
        self.mode = mode;
        vec![Effect::SetMode(mode)]
    }

    /// Toggle BUILD <-> PLAN (EXPLORE falls back to BUILD).
    pub fn toggle_mode(&mut self) -> Vec<Effect> {
        let next = match self.mode {
            AgentMode::Build => AgentMode::Plan,
            AgentMode::Plan => AgentMode::Build,
            AgentMode::Explore => AgentMode::Build,
        };
        self.set_mode(next)
    }

    /// Reset per-session state and load `messages` into the transcript.
    ///
    /// Used for startup, `/clear`, Ctrl+N and Ctrl+L session switches. The
    /// editor and its recall history are local to one workspace and chat.
    pub fn begin_session(&mut self, session: &SessionRecord, messages: &[Message]) {
        self.begin_session_with(session, messages, || None);
    }

    /// This slice is already restricted to the previously visible window.
    /// Reapplying the launch limit after live turns would hide earlier
    /// retained prompts. Keep Mini active and its original limit unchanged.
    pub(super) fn begin_retained_replay(
        &mut self,
        session: &SessionRecord,
        messages: &[Message],
        repo: &SqliteRepository,
        protect: impl FnOnce() -> Option<super::editor::ProtectedValues>,
    ) {
        let retained =
            (self.session_id == Some(session.id)).then(|| std::mem::take(&mut self.retained_only));
        let startup_limit = self.mini_replay;
        self.mini_replay = startup_limit.map(|_| messages.len());
        self.begin_saved_session(session, messages, Some(repo), protect);
        self.mini_replay = startup_limit;
        if let Some(retained) = retained {
            self.prompt_rows.retain(|_, id| !retained.contains(id));
            self.prompt_times.retain(|id, _| !retained.contains(id));
            self.retained_only = retained;
        }
    }

    pub(super) fn begin_session_with(
        &mut self,
        session: &SessionRecord,
        messages: &[Message],
        protect: impl FnOnce() -> Option<super::editor::ProtectedValues>,
    ) {
        self.begin_saved_session(session, messages, None, protect);
    }

    pub(super) fn begin_saved_session(
        &mut self,
        session: &SessionRecord,
        messages: &[Message],
        repo: Option<&SqliteRepository>,
        protect: impl FnOnce() -> Option<super::editor::ProtectedValues>,
    ) {
        self.variant_request = None;
        self.compaction_request = None;
        self.rename_request = None;
        self.editor_context = None;
        self.debug.reset_session();
        self.file_menu.reset();
        let local = session.workspace_path == opencode_core::normalize_path(&self.workspace_root);
        self.prompt_images = None;
        if local {
            if self.session_id == Some(session.id) {
                // A reload or rewind is not a tab switch. Respect the
                // caller's reset without restoring an old expansion.
                self.park_tab_input(self.session_id, self.scroll_back);
            } else {
                self.leave_tab();
            }
        } else {
            self.stash = Default::default();
            self.tabs = Default::default();
            self.followups = Default::default();
            self.composer = Default::default();
            self.pending_files = Default::default();
        }
        self.terminals.retire();
        self.user_shell = UserShell::Off;
        self.mini_shell_review = false;
        self.mini_inspect = false;
        self.followups.pause();
        self.live_tab_job = None;
        self.aside_turn = None;
        self.goal_run = None;
        self.saved_goal = None;
        self.reply_groups = Default::default();
        self.session_id = Some(session.id);
        self.local_scope = None;
        self.saved_search = None;
        self.skill_menu = None;
        self.agent_menu = None;
        self.model_menu.invalidate();
        self.model_menu.reset_query();
        self.model_menu.stored_model = session.model_id.clone();
        self.palette_pointer = Default::default();
        self.worker_parent = session.parent_id;
        self.session_title = session.title.clone();
        self.mode = session.mode;
        // T98: sessions start on the default Build agent; the host re-applies
        // the persisted `session_agents` sidecar after loading (or when a new
        // session explicitly selects one).
        self.active_agent = None;
        self.status_typed = false;
        self.status_folder = None;
        self.close_pip();
        self.transcript_epoch = self.transcript_epoch.wrapping_add(1);
        self.scrollbar_input = None;
        self.latest_pointer = None;
        self.directory_pointer = None;
        self.tab_pointer.clear();
        self.tab_mention = None;
        self.tab_lookup_ticket = None;
        self.lookup_screen = None;
        self.tab_link = None;
        self.queue_labels = Default::default();
        self.queue_help = None;
        self.composer_targets = None;
        self.composer_pointer = None;
        self.background_hint = None;
        self.goal_hint = None;
        self.selection.clear();
        self.transcript.clear();
        self.paired_outputs.clear();
        self.busy_line = None;
        self.saved_review_hint = None;
        self.first_live_tool = None;
        self.active_launches.clear();
        self.output_target = None;
        self.transcript_palette = None;
        self.close_activity();
        self.tool_pointer = None;
        self.restored_rows.clear();
        self.retained_only.clear();
        self.bookmark_rows_valid = true;
        self.rewind_window = Default::default();
        self.turn_redo = None;
        self.undo_boundary = Default::default();
        self.history_barrier = false;
        self.command_input = None;
        self.picker_barrier = false;
        self.paging_chats = false;
        self.clipboard_barrier = false;
        self.mini_turn = None;
        self.media_history = Default::default();
        self.partial_prompts.clear();
        self.prompt_rows.clear();
        self.prompt_times.clear();
        self.completed_reply = None;
        self.session_images = None;
        self.folded_summaries.clear();
        self.expanded_prompt = None;
        self.tokens = TokenTotals::default();
        self.usage.reset();
        self.tool_input = None;
        self.clear_retry();
        self.busy = false;
        self.cancelling = false;
        self.fatal_notice = None;
        self.last_error = None;
        self.failure = None;
        self.last_stop = None;
        self.turn_finished_seen = true;
        self.follow_latest();
        self.selected_tool = None;
        self.overlay = Overlay::None;
        self.stash.filter.reset();
        self.help_filter = None;
        self.pending_permission = None;
        self.feedback_offer = None;
        self.bind_permission();
        self.permission_backlog.clear();
        self.question_access = None;
        self.pending_question = None;
        self.question_backlog.clear();
        self.pending_secret = None;
        self.editing_secret = None;
        self.secret_backlog.clear();
        self.reset_todos();
        self.reset_diagnostics();
        self.wheel = Default::default();
        self.stream_assistant = None;
        self.stream_reasoning = None;
        self.interrupted_leader = None;
        self.leader_at = None;
        self.last_interrupt_at = None;
        self.quit_armed = false;
        // Worker transcripts are explicitly opened for inspection. A replay
        // preference only limits conversations that can actually be resumed.
        let replay = match self.mini_replay {
            Some(0) if session.parent_id.is_none() => &[][..],
            Some(limit) if session.parent_id.is_none() => {
                let start = messages
                    .iter()
                    .enumerate()
                    .rev()
                    .filter(|(_, message)| matches!(message.role, Role::User | Role::Assistant))
                    .nth(limit - 1)
                    .map_or(0, |(index, _)| index);
                &messages[start..]
            }
            _ => messages,
        };
        // Match only the part of history actually on screen. A missing or
        // unreadable annotation must never prevent a chat from reopening.
        let failures = repo
            .filter(|_| local)
            .and_then(|repo| repo.prompt_failures(session, replay).ok())
            .unwrap_or_default();
        self.load_messages_with(replay, failures, || local.then(protect).flatten());
        if local {
            self.enter_tab(session);
            if let Some(repo) = repo.filter(|_| !replay.is_empty()) {
                self.reopen_prompt_history(repo, session);
            }
        } else {
            self.reset_todos();
        }
    }

    /// Rebuild transcript entries, tool cards and token totals from persisted
    /// messages (session switch / initial history load).
    pub fn load_messages(&mut self, messages: &[Message]) {
        self.load_messages_with(messages, HashMap::new(), || None);
    }

    fn load_messages_with(
        &mut self,
        messages: &[Message],
        mut failures: HashMap<Uuid, opencode_core::agent::PromptFailure>,
        protect: impl FnOnce() -> Option<super::editor::ProtectedValues>,
    ) {
        self.rewind_window.include(messages);
        let protected = std::cell::LazyCell::new(|| protect().map(LabelProtection::new));
        let visible = !self.view.hide_tool_details && !self.quiet_mini();
        let mut latest_tasks: Option<(usize, Uuid, &Value)> = None;
        let mut latest_change = None;
        // A provider may restart call numbering at each step. Match results
        // in order within the owning batch, never by a global last-result map.
        // Keep references to IDs and transcript positions, not copies of
        // large outputs or images. A missing batch cannot consume a later one.
        let mut pending: HashMap<_, VecDeque<_>> = HashMap::new();
        let mut previous_session = None;
        let keys = if self.worker_parent.is_none()
            && messages
                .iter()
                .all(|m| Some(m.session_id) == self.session_id)
        {
            opencode_storage::repository::SavedChangeKey::visible(messages)
        } else {
            Vec::new()
        };
        let mut saved = keys
            .iter()
            .map(|key| (key.call(), key))
            .collect::<HashMap<_, _>>();
        for (position, message) in messages.iter().enumerate() {
            let owned = self.session_id == Some(message.session_id);
            let first_seen = owned && self.restored_rows.insert(message.id);
            self.bookmark_rows_valid &= first_seen && !message.id.is_nil();
            if owned && !first_seen {
                self.prompt_times.remove(&message.id);
            }
            self.restore_usage(message);
            if previous_session.replace(message.session_id) != Some(message.session_id)
                || message.role == Role::System
            {
                pending.clear();
            }
            // A legacy assistant or user row can close the preceding batch
            // with leading results. Its first new prompt or reply ends it.
            let mut leading = matches!(message.role, Role::User | Role::Assistant);
            let mut has_result = false;
            let conflicts = if message.role == Role::Assistant {
                conflicting_calls(&message.parts)
            } else {
                HashSet::new()
            };
            // Only restore child status, task counts and patch proposals from unique, native call/result
            // pairs. Legacy inline, ambiguous and partial rows retain the
            // invocation status without inventing a process outcome.
            let mut identifiers = HashMap::new();
            let mut patch_calls = 0usize;
            let has_receipt = |part: &MessagePart| {
                matches!(
                    part,
                    MessagePart::ToolCall { name, .. }
                        | MessagePart::ToolResult { name, exit_code: Some(_), .. } if name == "bash"
                ) || matches!(part,
                    MessagePart::ToolCall { name, .. } | MessagePart::ToolResult { name, .. }
                    if name == "todowrite" || name == "apply_patch")
            };
            if first_seen && !message.id.is_nil() && message.parts.iter().any(has_receipt) {
                for part in &message.parts {
                    if matches!(part, MessagePart::ToolCall { name, .. } if name == "apply_patch") {
                        patch_calls += 1;
                    }
                    if let MessagePart::ToolCall { call_id, .. }
                    | MessagePart::ToolResult { call_id, .. } = part
                    {
                        identifiers
                            .entry(call_id.as_str())
                            .and_modify(|unique| *unique = false)
                            .or_insert(true);
                    }
                }
            }
            for (ordinal, part) in message.parts.iter().enumerate() {
                if leading
                    && !matches!(
                        part,
                        MessagePart::ToolResult { .. } | MessagePart::StepMeta { .. }
                    )
                {
                    pending.clear();
                    leading = false;
                }
                match (message.role, part) {
                    (Role::User, MessagePart::Text { text }) if !text.is_empty() => {
                        if message.parts.len() != 1 || self.session_id != Some(message.session_id) {
                            self.partial_prompts.insert(self.transcript.len());
                        } else {
                            self.prompt_rows.insert(self.transcript.len(), message.id);
                            if first_seen {
                                self.prompt_times.insert(
                                    message.id,
                                    (self.transcript.len(), message.created_at),
                                );
                            }
                        }
                        self.transcript
                            .push(TranscriptEntry::User { text: text.clone() });
                    }
                    (
                        Role::User,
                        MessagePart::Recording {
                            name,
                            media_type,
                            data,
                        },
                    ) => {
                        if self.session_id == Some(message.session_id) {
                            self.media_history.record_recording(
                                self.transcript.len(),
                                name.as_deref(),
                                media_type,
                                data,
                            );
                            self.media_history
                                .bind(self.transcript.len(), message, ordinal);
                        }
                        let kind = opencode_core::recording::recording_kind(media_type)
                            .unwrap_or("recording");
                        let name = opencode_core::recording::sanitize_recording_name(
                            media_type,
                            name.as_deref(),
                        );
                        self.transcript.push(TranscriptEntry::User {
                            text: format!("[{kind}: {name}]"),
                        });
                    }
                    (
                        Role::User,
                        MessagePart::Image {
                            name,
                            media_type,
                            data,
                        }
                        | MessagePart::Document {
                            name,
                            media_type,
                            data,
                        },
                    ) => {
                        let pdf = matches!(part, MessagePart::Document { .. });
                        if self.session_id == Some(message.session_id) {
                            self.media_history.record(
                                self.transcript.len(),
                                name.as_deref(),
                                media_type,
                                data,
                                pdf,
                            );
                            self.media_history
                                .bind(self.transcript.len(), message, ordinal);
                        }
                        let kind = if pdf { "PDF" } else { "image" };
                        let text = match super::media::safe_name(name.as_deref()) {
                            Some(name) => format!("[{kind}: {name}]"),
                            None => format!("[{kind}]"),
                        };
                        self.transcript.push(TranscriptEntry::User { text });
                    }
                    (Role::Assistant, MessagePart::Text { text }) => {
                        push_or_append_text(&mut self.transcript, message.id, text)
                    }
                    (Role::Assistant, MessagePart::Reasoning { text, .. }) => {
                        push_or_append_reasoning(&mut self.transcript, message.id, text)
                    }
                    (
                        Role::Assistant,
                        MessagePart::ToolCall {
                            call_id,
                            name,
                            arguments,
                        },
                    ) => {
                        let (mut card, _) =
                            ToolCard::for_transcript(call_id, name, arguments, || {
                                if owned && visible {
                                    protected.as_ref()
                                } else {
                                    None
                                }
                            });
                        card.message_id = Some(message.id);
                        if owned
                            && first_seen
                            && visible
                            && patch_calls == 1
                            && identifiers.get(call_id.as_str()) == Some(&true)
                        {
                            card.capture_patch_request(self, message.session_id, || {
                                protected.as_ref()
                            });
                        }
                        // Persistence proves a request, never a running process.
                        // A paired result below replaces this provisional state.
                        card.status = ToolStatus::Unknown;
                        card.conflicting_call =
                            conflicts.contains(&(call_id.as_str(), name.as_str()));
                        pending
                            .entry((message.session_id, call_id, name))
                            .or_default()
                            .push_back((
                                self.transcript.len(),
                                message.created_at,
                                arguments,
                                identifiers.get(call_id.as_str()) == Some(&true),
                            ));
                        self.transcript.push(TranscriptEntry::Tool(Box::new(card)));
                    }
                    (
                        Role::Assistant | Role::Tool | Role::User,
                        MessagePart::ToolResult {
                            call_id,
                            name,
                            output,
                            is_error,
                            cancelled,
                            exit_code,
                            truncated,
                            images,
                            documents,
                            recordings,
                        },
                    ) => {
                        has_result = true;
                        let status = ToolStatus::result(*is_error, *cancelled);
                        let key = (message.session_id, call_id, name);
                        let slot = pending.get_mut(&key).and_then(VecDeque::pop_front);
                        let (index, elapsed) = if let Some((index, at, arguments, _)) = slot {
                            if matches!(self.transcript.get(index), Some(TranscriptEntry::Tool(card)) if card.conflicting_call)
                            {
                                continue;
                            }
                            if name == "todowrite"
                                && status == ToolStatus::Completed
                                && self.session_id == Some(message.session_id)
                                // Parallel results can arrive out of assistant call order.
                                && latest_tasks.is_none_or(|(last, _, _)| index > last)
                            {
                                latest_tasks = Some((index, message.session_id, arguments));
                            }
                            // Persistence timestamps bound the whole tool
                            // batch, the same interval used by the live UI.
                            let ms = message
                                .created_at
                                .checked_sub(at)
                                .and_then(|delta| u64::try_from(delta).ok());
                            (index, ms)
                        } else if message.role == Role::Assistant {
                            // Preserve legacy inline results, but never expose
                            // an orphan tool message omitted by Mini replay.
                            let index = self.transcript.len();
                            let mut card =
                                ToolCard::new(call_id.clone(), name.clone(), Value::Null);
                            card.message_id = Some(message.id);
                            self.transcript.push(TranscriptEntry::Tool(Box::new(card)));
                            (index, None)
                        } else {
                            continue;
                        };
                        let paired = message.role == Role::Tool
                            && slot.is_some_and(|(_, _, _, unique)| unique)
                            && identifiers.get(call_id.as_str()) == Some(&true);
                        // A native write has one immediately adjacent result batch.
                        // Neither the latest plan nor the tool's raw reply is evidence
                        // of how many tasks were in this particular call.
                        let task_receipt = if name == "todowrite"
                            && paired
                            && status == ToolStatus::Completed
                            && !*truncated
                            && images.is_empty()
                            && documents.is_empty()
                            && recordings.is_empty()
                            && exit_code.is_none()
                            && messages
                                .get(position + 1)
                                .is_none_or(|next| next.role != Role::Tool)
                        {
                            slot.and_then(|(_, _, arguments, _)| {
                                let before = messages.get(position.checked_sub(1)?)?;
                                let TranscriptEntry::Tool(card) = self.transcript.get(index)?
                                else {
                                    return None;
                                };
                                if before.role != Role::Assistant
                                    || card.message_id != Some(before.id)
                                {
                                    return None;
                                }
                                super::todos::Receipt::capture(
                                    self,
                                    message.session_id,
                                    call_id,
                                    arguments,
                                )
                            })
                        } else {
                            None
                        };
                        if let Some(TranscriptEntry::Tool(card)) = self.transcript.get_mut(index) {
                            card.finish(output, status, *truncated, images, None, elapsed);
                            card.task_receipt = task_receipt;
                            if card.patch_request.is_some()
                                && (!paired
                                    || !first_seen
                                    || exit_code.is_some()
                                    || !documents.is_empty()
                                    || !recordings.is_empty()
                                    || !position
                                        .checked_sub(1)
                                        .and_then(|p| messages.get(p))
                                        .is_some_and(|before| {
                                            before.role == Role::Assistant
                                                && Some(before.id) == card.message_id
                                        })
                                    || messages
                                        .get(position + 1)
                                        .is_some_and(|next| next.role == Role::Tool))
                            {
                                card.patch_request = None;
                            }
                            if let Some(code) = exit_code.filter(|_| paired) {
                                card.process_result(code);
                            }
                            if first_seen {
                                if let Some(id) = card.message_id {
                                    if slot.is_some() {
                                        self.paired_outputs.insert(index, id);
                                    }
                                    let pair = (id, message.id, call_id.as_str(), name.as_str());
                                    card.saved_change =
                                        saved.remove(&pair).map(|key| Box::new(key.clone()));
                                    if card.saved_change.is_some()
                                        && slot.is_some()
                                        && status == ToolStatus::Completed
                                        && !*truncated
                                        && exit_code.is_none()
                                        && documents.is_empty()
                                        && recordings.is_empty()
                                        && latest_change.is_none_or(|(last, _, _)| index > last)
                                    {
                                        latest_change = Some((index, message.session_id, name));
                                    }
                                }
                            }
                        }
                    }
                    (Role::Assistant | Role::User, MessagePart::Compaction { summary, .. }) => {
                        self.transcript.push(TranscriptEntry::Compaction {
                            summary: super::todos::display_summary(summary),
                        });
                    }
                    // Provider replay and non-display metadata stay private.
                    _ => {}
                }
            }
            // A passive status, not a live error, retry offer or model row.
            if first_seen && message.role == Role::User {
                if let Some(failure) = failures.remove(&message.id) {
                    use opencode_core::agent::PromptFailure;
                    let text = match failure {
                        PromptFailure::AccessDenied => "Access denied",
                        PromptFailure::RateLimited => "Rate limited",
                        PromptFailure::Rejected => "Request rejected",
                        PromptFailure::Connection => "Connection failed",
                        PromptFailure::Failed => "Provider error",
                    };
                    self.transcript.push(TranscriptEntry::Notice {
                        kind: NoticeKind::Error,
                        text: text.to_owned(),
                    });
                }
            }
            // Only a pure legacy user result row can continue the prior
            // batch across this boundary, like a normal tool result row.
            if leading && (message.role == Role::Assistant || !has_result) {
                pending.clear();
            }
        }
        self.rewind_through = self.transcript.len();
        if let Some((index, session, name)) = latest_change {
            self.saved_review_hint = diff::Origin::start(self, session, name)
                .map(|origin| Box::new(SavedReviewHint { index, origin }));
        }
        if let Some((_, session, arguments)) = latest_tasks {
            self.restore_todos(
                session,
                arguments,
                protected.as_ref().map(|guard| &guard.values),
            );
        }
        self.stream_assistant = None;
        self.stream_reasoning = None;
        self.selected_tool = None;
        self.follow_latest();
    }

    /// Retain an exact visible row without making it a live, editable prompt.
    /// A later rewind must still compare the whole window with storage. Never
    /// skip another unaccounted user, assistant, tool, or reasoning row.
    pub(super) fn retain_rewind_row(&mut self, row: &Message, prompt: Option<usize>) {
        if row.id.is_nil() || self.session_id != Some(row.session_id) || row.role != Role::User {
            return;
        }
        let Some(gap) = self.transcript.get(self.rewind_through..) else {
            return;
        };
        let mut found = false;
        for (offset, entry) in gap.iter().enumerate() {
            match (entry, row.parts.as_slice()) {
                (TranscriptEntry::Notice { .. } | TranscriptEntry::TurnSummary(_), _) => continue,
                (
                    TranscriptEntry::Compaction { summary },
                    [MessagePart::Compaction {
                        summary: stored,
                        compacted_up_to_message_id: cutoff,
                    }],
                ) if !found
                    && prompt.is_none()
                    && self.usage.has_compaction(*cutoff)
                    && super::todos::display_summary(stored) == *summary =>
                {
                    found = true
                }
                (TranscriptEntry::User { text }, [MessagePart::Text { text: stored }])
                    if !found && prompt == Some(self.rewind_through + offset) && stored == text =>
                {
                    found = true
                }
                _ => return,
            }
        }
        if found && self.restored_rows.insert(row.id) {
            self.rewind_window.include(std::slice::from_ref(row));
            self.rewind_through = self.transcript.len();
        }
    }

    /// A retained prefix is not necessarily an editable timeline anchor.
    /// Only direct, complete text prompts carry an editable timestamp.
    pub(super) fn retain_live_turn(
        &mut self,
        index: usize,
        id: Uuid,
        editable_at: Option<i64>,
        window: opencode_storage::history::RewindWindow,
    ) {
        if !self.restored_rows.insert(id) {
            return;
        }
        if let Some(created) = editable_at {
            self.prompt_rows.insert(index, id);
            self.prompt_times.insert(id, (index, created));
        } else {
            self.retained_only.insert(id);
        }
        // Never treat a later successful turn as a fresh Mini suffix after
        // an unverified live turn. Doing so could hide retained messages.
        if self
            .transcript
            .get(self.rewind_through..index)
            .is_some_and(|gap| {
                gap.iter().all(|entry| {
                    matches!(
                        entry,
                        TranscriptEntry::Notice { .. } | TranscriptEntry::TurnSummary(_)
                    )
                })
            })
        {
            self.rewind_window = window;
            self.rewind_through = self.transcript.len();
        }
    }

    fn clear_retry(&mut self) {
        self.retrying = None;
        self.retry_owner = None;
    }

    // Provider retries are pre-stream only. A continuation can start before
    // the previous reply's cursor disappears, but only after its step ended.
    fn accepts_retry(&self, session: Uuid, message: Uuid) -> bool {
        self.busy
            && !self.cancelling
            && self.session_id == Some(session)
            && !message.is_nil()
            && self.retry_owner.is_none_or(|owner| owner == message)
            && self
                .tool_input
                .as_ref()
                .is_none_or(|(owner, _)| *owner == message)
            && !self.usage.awaiting_step_receipt()
            && !self.usage.has_report(message)
            && self
                .stream_assistant
                .or(self.stream_reasoning)
                .is_none_or(|stream| self.usage.has_report(stream))
    }

    /// Fold one [`AgentEvent`] into the state.
    ///
    /// Inactive tabs record activity only. A cancelled background turn must
    /// never leak messages into another session.
    /// Events without a session id (`PermissionResolved`, global
    /// `Error`) are always considered.
    pub fn apply_event(&mut self, event: &AgentEvent) {
        // The standalone reducer also accepts a caller-provided file
        // label. The terminal host always uses apply_event_with and its
        // real profile, where a failed lookup must hide the entire target.
        self.apply_event_with(event, || match event {
            AgentEvent::ToolCallStarted {
                arguments: Value::Object(fields),
                ..
            } if fields.len() == 1
                && ["path", "file_path", "filePath"]
                    .iter()
                    .any(|field| fields.contains_key(*field)) =>
            {
                Some(super::editor::ProtectedValues::default())
            }
            _ => None,
        });
    }

    pub(super) fn apply_event_with(
        &mut self,
        event: &AgentEvent,
        protect: impl FnOnce() -> Option<super::editor::ProtectedValues>,
    ) {
        self.apply_event_at(event, protect, Instant::now());
    }

    pub(super) fn apply_event_at(
        &mut self,
        event: &AgentEvent,
        protect: impl FnOnce() -> Option<super::editor::ProtectedValues>,
        now: Instant,
    ) {
        if let (Some(current), Some(event_session)) = (self.session_id, event_session(event)) {
            self.tabs.observe(event, current, event_session);
            if current != event_session {
                return;
            }
            if self.already_restored(event) {
                return;
            }
            self.debug.observe(event);
        }
        self.observe_rate(event, now);
        if matches!(
            event,
            AgentEvent::TextDelta { .. }
                | AgentEvent::ReasoningDelta { .. }
                | AgentEvent::ToolCallStarted { .. }
                | AgentEvent::ContextCompacted { .. }
                | AgentEvent::Error { .. }
        ) {
            self.tool_input = None;
            self.clear_retry();
        }
        match event {
            AgentEvent::ContextEstimated {
                session_id,
                message_id,
                estimate,
            } => {
                self.stage_estimate(*session_id, *message_id, *estimate);
                if self.retry_owner == Some(*message_id) && self.usage.awaiting_step_receipt() {
                    self.clear_retry();
                }
            }
            AgentEvent::ToolInputProgress {
                session_id,
                message_id,
                pending_calls,
                argument_bytes,
            } => {
                if self.session_id != Some(*session_id)
                    || message_id.is_nil()
                    || self.retry_owner.is_some_and(|owner| owner != *message_id)
                    || self
                        .tool_input
                        .as_ref()
                        .is_some_and(|(owner, _)| owner != message_id)
                {
                    return;
                }
                if *pending_calls == 0 {
                    self.tool_input = None;
                } else if self.busy && !self.cancelling && !self.usage.has_report(*message_id) {
                    self.clear_retry();
                    let mut label = if *pending_calls == 1 {
                        String::from("Preparing tool call")
                    } else {
                        format!("Preparing {pending_calls} tool calls")
                    };
                    if *argument_bytes > 0 {
                        if *argument_bytes < 1024 {
                            label.push_str(&format!(" · {argument_bytes} B"));
                        } else {
                            label.push_str(&format!(" · {} KiB", argument_bytes / 1024));
                        }
                    }
                    self.tool_input = Some((*message_id, label));
                }
            }
            AgentEvent::ProviderRetry {
                session_id,
                message_id,
                attempt,
                delay_ms,
                status,
            } => {
                if self.accepts_retry(*session_id, *message_id) {
                    self.tool_input = None;
                    self.retry_owner = Some(*message_id);
                    self.retrying = Some(retry_label(*attempt, *delay_ms, *status));
                }
            }
            AgentEvent::SessionCreated {
                session_id,
                parent_id,
                title,
                mode,
                model_id,
                ..
            } => {
                if self.session_id.is_none() {
                    self.session_id = Some(*session_id);
                    self.worker_parent = *parent_id;
                    if !title.is_empty() {
                        self.session_title = title.clone();
                    }
                    self.mode = *mode;
                    if !model_id.is_empty() {
                        self.model_id = model_id.clone();
                    }
                }
            }
            // A desktop-originated send must never adopt a different local tab.
            AgentEvent::SessionHandoff { .. } => {}
            AgentEvent::SessionUpdated {
                session_id,
                title,
                updated_at,
            } => {
                if let Some(title) = title {
                    if !title.trim().is_empty() {
                        self.session_title = title.clone();
                    }
                }
                // T117: keep an open `/sessions` manager (or an inline rename
                // / delete prompt targeting this session) in sync with a
                // title update that arrived from the runner.
                self.update_overlay_session_metadata(*session_id, title.as_deref(), *updated_at);
            }
            AgentEvent::TextDelta {
                message_id, delta, ..
            } => {
                self.stream_reasoning = None;
                if self.stream_assistant != Some(*message_id) {
                    self.stream_text_since = Some(now);
                }
                self.stream_assistant = Some(*message_id);
                push_or_append_text(&mut self.transcript, *message_id, delta);
            }
            AgentEvent::ReasoningDelta {
                message_id, delta, ..
            } => {
                self.stream_assistant = None;
                self.stream_reasoning = Some(*message_id);
                push_or_append_reasoning(&mut self.transcript, *message_id, delta);
            }
            AgentEvent::ToolCallStarted {
                session_id,
                call_id,
                message_id,
                name,
                arguments,
                ..
            } => {
                self.stream_assistant = None;
                self.stream_reasoning = None;
                let protected = std::cell::LazyCell::new(|| protect().map(LabelProtection::new));
                let (mut card, guard) = ToolCard::for_transcript(call_id, name, arguments, || {
                    if self.session_id == Some(*session_id)
                        && !self.view.hide_tool_details
                        && !self.quiet_mini()
                    {
                        protected.as_ref()
                    } else {
                        None
                    }
                });
                card.message_id = Some(*message_id);
                card.started_at = Some(Instant::now());
                if name == "question" {
                    card.question_receipt =
                        QuestionReceipt::start(self, *session_id, *message_id, call_id);
                }
                if name == "todowrite" && !message_id.is_nil() {
                    // Keep counts pending until an exact successful completion.
                    // Reusing a call ID within one batch invalidates both candidates.
                    let first = self.first_live_tool.unwrap_or(self.transcript.len());
                    if let Some(other) =
                        self.transcript
                            .iter_mut()
                            .skip(first)
                            .rev()
                            .find_map(|entry| match entry {
                                TranscriptEntry::Tool(other)
                                    if other.message_id == Some(*message_id)
                                        && other.call_id == *call_id =>
                                {
                                    Some(other)
                                }
                                _ => None,
                            })
                    {
                        other.task_receipt = None;
                    } else {
                        card.task_receipt =
                            super::todos::Receipt::capture(self, *session_id, call_id, arguments);
                    }
                }
                card.diff_origin = diff::Origin::start(self, *session_id, name);
                if name == "apply_patch" {
                    let first = self.first_live_tool.unwrap_or(self.transcript.len());
                    // Request-only filenames are useful for a standalone patch.
                    // In a batch they can look like part of a sibling's change
                    // receipt. Keep only verified diffs there, including replay.
                    let mut standalone = true;
                    for entry in self.transcript.iter_mut().skip(first).rev() {
                        if let TranscriptEntry::Tool(other) = entry {
                            if other.message_id == Some(*message_id)
                                && (other.call_id == *call_id || other.name == "apply_patch")
                            {
                                other.patch_request = None;
                                standalone = false;
                            }
                        }
                    }
                    if standalone {
                        card.capture_patch_request(self, *session_id, || protected.as_ref());
                    }
                }
                self.begin_file_report(&card, guard);
                // Progress carries no assistant ID. A second outstanding call
                // with the same ID makes either possible owner ambiguous.
                if let Some(previous) = self.live_progress_card_mut(call_id) {
                    previous.live_progress = None;
                } else if self.session_id == Some(*session_id)
                    && !session_id.is_nil()
                    && !message_id.is_nil()
                    && !call_id.trim().is_empty()
                    && name != "todowrite"
                {
                    card.live_progress = Some(Box::new(LiveProgress {
                        session: *session_id,
                        message: *message_id,
                        rounds: 0,
                        reports: 0,
                        reading: None,
                        shell: None,
                    }));
                }
                self.first_live_tool.get_or_insert(self.transcript.len());
                self.transcript.push(TranscriptEntry::Tool(Box::new(card)));
            }
            AgentEvent::ToolCallProgress {
                session_id,
                call_id,
                delta,
            } => {
                let active = self.busy && !self.cancelling;
                let Some(card) = self.live_progress_card_mut(call_id) else {
                    return;
                };
                let Some(progress) = card.live_progress.as_mut() else {
                    return;
                };
                if progress.session != *session_id || card.message_id != Some(progress.message) {
                    return;
                }
                progress.shell = None;
                // MCP tool names always have two non-empty components
                // joined by an underscore. Do not label a shell as MCP.
                if active
                    && card
                        .name
                        .as_bytes()
                        .get(1..card.name.len().saturating_sub(1))
                        .is_some_and(|inner| inner.contains(&b'_'))
                    && (card.progress.is_empty() || progress.reading.is_some())
                {
                    progress.reading = progress.sample(delta).map(Into::into);
                } else {
                    progress.reading = None;
                }
                card.progress.push_str(delta);
            }
            AgentEvent::ToolCallCompleted {
                session_id,
                message_id,
                call_id,
                name,
                output,
                is_error,
                cancelled,
                exit_code,
                truncated,
                diff,
                images,
                ..
            } => {
                if self.busy && !self.cancelling {
                    self.problems.close_batch();
                } else {
                    self.finish_file_reports();
                }
                let Some(index) = self.completion_card(*session_id, *message_id, call_id, name)
                else {
                    return;
                };
                let presentation = self
                    .checked_file_presentation(index, event, protect)
                    .unwrap_or_default();
                let process_status = exit_code.filter(|_| {
                    name == "bash" && !self.transcript[..index].iter().rev().any(|entry| {
                        matches!(entry, TranscriptEntry::Tool(earlier)
                            if earlier.message_id == Some(*message_id) && earlier.call_id == *call_id)
                    })
                });
                if let Some(TranscriptEntry::Tool(card)) = self.transcript.get_mut(index) {
                    if card.patch_request.is_some()
                        && (card.status != ToolStatus::Running
                            || card.started_at.is_none()
                            || card.message_id != Some(*message_id)
                            || card.name != *name
                            || exit_code.is_some()
                            || card
                                .diff_origin
                                .as_ref()
                                .is_none_or(|owner| owner.session != *session_id))
                    {
                        card.patch_request = None;
                    }
                    if (card.task_receipt.is_some() || card.question_receipt.is_some())
                        && (card.status != ToolStatus::Running
                            || card.started_at.is_none()
                            || card.message_id != Some(*message_id)
                            || card.name != *name
                            || (card.question_receipt.is_some()
                                && (name != "question" || !self.busy || self.cancelling))
                            || (card.task_receipt.is_some() && name != "todowrite")
                            || *is_error
                            || *cancelled
                            || *truncated
                            || exit_code.is_some()
                            || !images.is_empty()
                            || diff.is_some())
                    {
                        card.task_receipt = None;
                        card.question_receipt = None;
                    }
                    if card.message_id != Some(*message_id)
                        || card.name != *name
                        || card.started_at.is_none()
                        || card
                            .diff_origin
                            .as_ref()
                            .is_some_and(|origin| origin.session != *session_id)
                    {
                        card.diff_origin = None;
                        card.saved_change = None;
                        self.paired_outputs.remove(&index);
                    } else if self.session_id == Some(*session_id)
                        && card.status == ToolStatus::Running
                    {
                        self.paired_outputs.insert(index, *message_id);
                    }
                    // A delayed completion may settle an exact unreported
                    // call inline. It cannot authorize inspecting a replay.
                    if matches!(card.status, ToolStatus::Running | ToolStatus::Unknown) {
                        let duration = card.elapsed_ms(Instant::now());
                        card.finish(
                            output,
                            ToolStatus::result(*is_error, *cancelled),
                            *truncated,
                            images,
                            diff.as_deref(),
                            duration,
                        );
                        card.patch_heading = presentation.heading;
                        if presentation.fold && self.paired_outputs.get(&index) == Some(message_id)
                        {
                            card.expanded = false;
                        }
                        if let Some(code) = process_status
                            .filter(|_| self.paired_outputs.get(&index) == Some(message_id))
                        {
                            card.process_result(code);
                        }
                    }
                }
            }
            AgentEvent::PermissionRequested { request } => {
                self.present_permission(request.clone());
            }
            AgentEvent::PermissionResolved { request_id, .. } => {
                let matches_pending = self
                    .pending_permission
                    .as_ref()
                    .is_some_and(|modal| modal.request.id == *request_id);
                if matches_pending {
                    self.pending_permission = None;
                    self.promote_permission_backlog();
                } else if let Some(position) = self
                    .permission_backlog
                    .iter()
                    .position(|queued| queued.id == *request_id)
                {
                    self.permission_backlog.remove(position);
                }
            }
            AgentEvent::DiagnosticsUpdated {
                session_id,
                path,
                diagnostics,
            } => {
                self.update_diagnostics(*session_id, path, diagnostics);
            }
            AgentEvent::ContextCompacted {
                summary,
                compacted_up_to_message_id,
                ..
            } => {
                self.usage.compacted(*compacted_up_to_message_id);
                self.transcript.push(TranscriptEntry::Compaction {
                    summary: super::todos::display_summary(summary),
                });
                self.stream_assistant = None;
                self.stream_reasoning = None;
            }
            AgentEvent::TodoListUpdated { session_id, todos } => {
                if self.session_id == Some(*session_id) {
                    self.update_todos(*session_id, todos, protect().as_ref());
                }
            }
            AgentEvent::StepFinished {
                message_id,
                model_id,
                usage,
                cost_usd,
                step,
                ..
            } => {
                let progress = self
                    .retry_owner
                    .or_else(|| self.tool_input.as_ref().map(|(id, _)| *id));
                if !progress.is_some_and(|id| self.duplicate_for_other_step(*message_id, id)) {
                    self.tool_input = None;
                    self.clear_retry();
                }
                if !self.usage.has_report(*message_id) {
                    if let Some(turn) = &mut self.mini_turn {
                        turn.step(*message_id, *step, model_id, *usage);
                    }
                }
                self.live_usage_step(*message_id, model_id, *usage, *cost_usd);
            }
            AgentEvent::TurnFinished { steps, reason, .. } => {
                self.usage.clear_estimate();
                if self.mini_replay.is_some()
                    && self.turn_finished_seen
                    && self.last_stop.is_some()
                    && !self.busy
                {
                    // The host may already have reconciled this completion
                    // from its authoritative task result after a lag.
                    return;
                }
                let cancelled_here = self.cancelling;
                let reported = self.reported_failure().is_some();
                self.fatal_notice = None;
                self.close_unreported_tools();
                self.finish_file_reports();
                if let Some(turn) = &mut self.mini_turn {
                    turn.finished(*steps, *reason);
                }
                if let Some(id) = self.stream_assistant.or(self.stream_reasoning) {
                    self.usage.finish_stream(id);
                }
                self.tool_input = None;
                self.clear_retry();
                self.busy = false;
                self.cancelling = false;
                self.turn_finished_seen = true;
                // T101: a finished turn can never still be waiting on a form;
                // drop any stale ask-user state so the composer is usable.
                self.question_access = None;
                self.pending_question = None;
                self.question_backlog.clear();
                // T111: same for a masked secret prompt / queue.
                self.pending_secret = None;
                self.editing_secret = None;
                self.secret_backlog.clear();
                self.last_stop = Some(*reason);
                self.completed_reply = None;
                self.stream_assistant = None;
                self.stream_reasoning = None;
                match reason {
                    // The host issues a single Mini summary after the owned
                    // task settles, including when a queued prompt follows.
                    TurnStopReason::Completed if self.mini_turn.is_some() => {}
                    TurnStopReason::Completed => {
                        let noun = if *steps == 1 { "step" } else { "steps" };
                        self.push_notice(
                            NoticeKind::Success,
                            format!("Turn complete · {} {noun}", steps),
                        );
                    }
                    TurnStopReason::MaxSteps => {
                        self.push_notice(
                            NoticeKind::Warning,
                            format!("Stopped at the step limit after {} steps", steps),
                        );
                    }
                    TurnStopReason::Cancelled => {
                        self.push_notice(
                            NoticeKind::Warning,
                            if !cancelled_here && *steps == 0 {
                                "Turn interrupted — cancelled before a step finished"
                            } else {
                                "Turn cancelled — partial transcript kept"
                            },
                        );
                    }
                    TurnStopReason::Error => {
                        let already_reported = matches!(
                            self.transcript.last(),
                            Some(TranscriptEntry::Notice {
                                kind: NoticeKind::Error,
                                ..
                            })
                        );
                        if !reported && !already_reported {
                            self.push_notice(
                                NoticeKind::Error,
                                "Turn ended with an error — see the transcript above",
                            );
                        }
                    }
                }
            }
            AgentEvent::Error {
                session_id,
                message,
                fatal,
            } => {
                if *fatal && self.busy && !self.turn_finished_seen {
                    if let Some(session) = session_id.filter(|id| Some(*id) == self.session_id) {
                        if self.failure_matches(message) {
                            return;
                        }
                        self.fatal_notice =
                            Some((session, self.transcript_epoch, self.transcript.len()));
                    }
                }
                self.last_error = Some(message.clone());
                let text = if *fatal {
                    format!("Error: {message}")
                } else {
                    format!("Warning: {message}")
                };
                let kind = if *fatal {
                    NoticeKind::Error
                } else {
                    NoticeKind::Warning
                };
                self.push_notice(kind, text);
            }
            // Display forwarded prompts and steers only when persisted.
            // Neither belongs in the user's draft or recall list.
            AgentEvent::ExternalPrompt {
                message_id,
                text,
                workspace_path,
                ..
            } if self.busy
                && *workspace_path == opencode_core::normalize_path(&self.workspace_root) =>
            {
                self.goal_receipt();
                if self.restored_rows.insert(*message_id) {
                    self.transcript
                        .push(TranscriptEntry::User { text: text.clone() });
                }
            }
            AgentEvent::ExternalPrompt { .. } => {}
            // Only the one-shot foreground CLI requests job wait events.
            AgentEvent::BackgroundWait { .. } => {}
            AgentEvent::SteerInjected {
                text,
                message_id,
                session_id,
            } => {
                self.followups
                    .acknowledge_steer(*session_id, *message_id, text);
                self.retire_changed_queue();
                self.restored_rows.insert(*message_id);
                self.prompt_times.remove(message_id);
                if self.session_id.is_some() {
                    self.prompt_rows.insert(self.transcript.len(), *message_id);
                }
                self.transcript
                    .push(TranscriptEntry::User { text: text.clone() });
            }
        }
    }

    pub(super) fn record_undo_boundary(
        &mut self,
        row: &SessionRecord,
        agent: Option<String>,
        messages: usize,
        paths: usize,
        verified: bool,
    ) -> std::sync::Arc<UndoBoundary> {
        let notice = format!(
            "Turn undone. {messages} message{} reverted, {paths} file path{}.",
            if messages == 1 { "" } else { "s" },
            if paths == 1 { "" } else { "s" },
        );
        let boundary = std::sync::Arc::new(UndoBoundary {
            id: Uuid::new_v4(),
            epoch: self.transcript_epoch,
            agent,
            session: row.id,
            created: row.created_at,
            workspace: self.workspace_root.clone(),
            mode: row.mode,
            model: row.model_id.clone(),
            entry: self.transcript.len(),
            notice,
        });
        self.turn_redo = Some(boundary.id);
        self.undo_boundary = if verified {
            std::sync::Arc::downgrade(&boundary)
        } else {
            Default::default()
        };
        self.push_notice(NoticeKind::Success, boundary.notice.clone());
        boundary
    }

    /// Presentation only. Disk, policy and the inverse are still checked
    /// by the host at both the review and confirmation gestures.
    pub(super) fn reviewable_turn(&self) -> Option<(Uuid, usize)> {
        let boundary = self.undo_boundary.upgrade()?;
        let session = boundary.session;
        (self.turn_redo == Some(boundary.id)
            && self.session_id == Some(session)
            && self.workspace_root == boundary.workspace
            && self.transcript_epoch == boundary.epoch
            && self.active_agent == boundary.agent
            && self.mode == boundary.mode
            && self.model_id == boundary.model
            && self.worker_parent.is_none()
            && self.tab_idle()
            && self.tabs.running.is_empty()
            && self.queued().is_none()
            && self.goal_run.is_none()
            && !self.followups.delivery_pending(session)
            && !self.followups.has_direct(session)
            && !self.followups.waiting(session)
            && self
                .tabs
                .find(session)
                .is_some_and(|tab| tab.matches_primary(session, boundary.created))
            && matches!(self.transcript.get(boundary.entry), Some(TranscriptEntry::Notice {
                kind: NoticeKind::Success, text
            }) if text == &boundary.notice))
        .then_some((boundary.id, boundary.entry))
    }

    /// Append an inline notice to the transcript.
    pub fn push_notice(&mut self, kind: NoticeKind, text: impl Into<String>) {
        self.transcript.push(TranscriptEntry::Notice {
            kind,
            text: text.into(),
        });
    }

    /// Whether an error notice was appended at or after `mark`.
    pub fn has_error_notice_since(&self, mark: usize) -> bool {
        self.transcript
            .iter()
            .skip(mark.min(self.transcript.len()))
            .any(|entry| {
                matches!(
                    entry,
                    TranscriptEntry::Notice {
                        kind: NoticeKind::Error,
                        ..
                    }
                )
            })
    }

    /// Synthetic completion used when the turn task finished but its
    /// `TurnFinished` event was not observed (for example after a lagged bus).
    pub fn finish_turn_from_outcome(&mut self, outcome: &opencode_core::agent::TurnOutcome) {
        if self.session_id == Some(outcome.session_id) {
            self.usage.clear_rate();
        }
        let event = AgentEvent::TurnFinished {
            session_id: outcome.session_id,
            steps: outcome.steps,
            reason: outcome.reason,
        };
        self.apply_event(&event);
    }

    fn reported_failure(&self) -> Option<&str> {
        let (owner, epoch, row) = self.fatal_notice?;
        if Some(owner) != self.session_id || self.transcript_epoch != epoch {
            return None;
        }
        match self.transcript.get(row)? {
            TranscriptEntry::Notice {
                kind: NoticeKind::Error,
                text,
            } => Some(text),
            _ => None,
        }
    }

    pub(super) fn failure_matches(&self, message: &str) -> bool {
        self.reported_failure()
            .is_some_and(|line| line.strip_prefix("Error: ") == Some(message))
    }

    /// Finish the active turn after a fatal `AgentError` that came back from
    /// the runner without a `TurnFinished` event.
    pub fn finish_turn_with_error(&mut self, message: &str) {
        self.close_unreported_tools();
        self.finish_file_reports();
        self.usage.clear_estimate();
        self.usage.clear_rate();
        self.tool_input = None;
        self.clear_retry();
        self.busy = false;
        self.cancelling = false;
        self.turn_finished_seen = true;
        self.question_access = None;
        self.pending_question = None;
        self.question_backlog.clear();
        self.pending_secret = None;
        self.editing_secret = None;
        self.secret_backlog.clear();
        self.stream_assistant = None;
        self.stream_reasoning = None;
        self.last_stop = Some(TurnStopReason::Error);
        self.completed_reply = None;
        self.last_error = Some(message.to_owned());
        if !self.failure_matches(message) {
            self.push_notice(NoticeKind::Error, format!("Turn failed: {message}"));
        }
        self.fatal_notice = None;
    }

    fn close_unreported_tools(&mut self) {
        let Some(start) = self.first_live_tool.take() else {
            return;
        };
        for entry in self.transcript.iter_mut().skip(start) {
            if let TranscriptEntry::Tool(card) = entry {
                if card.status == ToolStatus::Running && card.message_id.is_some() {
                    card.status = ToolStatus::Unknown;
                    card.started_at = None;
                    card.progress.clear();
                    card.live_progress = None;
                    card.diff_origin = None;
                    card.question_receipt = None;
                }
            }
        }
    }

    pub(super) fn compaction_target(&self) -> Option<Box<CompactionTarget>> {
        Some(Box::new(CompactionTarget {
            owner: super::tabs::Row::active(self)?,
            editor: super::app::ReviewDraft(self.composer.projection_revision()),
            cursor: self.composer.cursor(),
            selection: self.composer.selection(),
            files: self.pending_files.batch_id(),
            queue: self.followups.revision(),
            redo: self.turn_redo,
        }))
    }

    pub(super) fn request_compaction(&mut self, intent: CompactionIntent) -> Effect {
        self.compaction_request = self
            .compaction_target()
            .map(|target| Box::new(CompactionRequest { target, intent }));
        Effect::Compact
    }

    pub(super) fn take_compaction_request(&mut self) -> Option<CompactionIntent> {
        let request = self.compaction_request.take()?;
        if !self.overlay.is_none()
            || self.compaction_target()? != request.target
            || matches!(&request.intent, CompactionIntent::Slash(stamp) if *stamp != self.stash_stamp())
            || !self
                .commands
                .iter()
                .any(|row| row.kind == SlashCommandKind::Builtin(BuiltinCommand::Compact))
        {
            return None;
        }
        Some(request.intent)
    }

    /// Enter the busy state for an explicit `/compact` run.
    pub fn begin_compaction(&mut self) -> bool {
        if self.worker_parent.is_some() {
            self.worker_notice();
            return false;
        }
        if self.busy {
            self.push_notice(
                NoticeKind::Warning,
                "Cannot compact while a turn is running",
            );
            return false;
        }
        self.tool_input = None;
        self.clear_retry();
        self.busy = true;
        self.cancelling = false;
        self.last_stop = None;
        self.completed_reply = None;
        self.turn_finished_seen = false;
        self.push_notice(NoticeKind::Info, "Compacting context…");
        true
    }

    /// Clear the modal after `PermissionEngine::respond` reported that the
    /// request was no longer active, so the UI cannot get stuck.
    pub fn permission_response_lost(&mut self, request_id: Uuid) {
        let matches_pending = self
            .pending_permission
            .as_ref()
            .is_some_and(|modal| modal.request.id == request_id);
        if matches_pending {
            self.pending_permission = None;
            self.promote_permission_backlog();
            self.push_notice(
                NoticeKind::Warning,
                "That permission prompt was already resolved; nothing to answer.",
            );
        }
    }

    fn promote_permission_backlog(&mut self) {
        self.question_access = None;
        if self.pending_permission.is_none() {
            self.pending_permission =
                self.permission_backlog
                    .pop_front()
                    .map(|request| PermissionModal {
                        request,
                        answered: None,
                    });
            self.bind_permission();
        }
    }

    /// Count of tool cards in the transcript.
    pub fn tool_count(&self) -> usize {
        self.transcript
            .iter()
            .filter(|entry| matches!(entry, TranscriptEntry::Tool(_)))
            .count()
    }

    /// Only started shells in the current prompt have transferable processes.
    /// The host checks the launch registry again before changing ownership.
    pub(super) fn foreground_shells(&self) -> impl Iterator<Item = (Uuid, &str)> {
        self.foreground_launches()
            .map(|(message, call, _)| (message, call))
    }

    pub(super) fn foreground_launches(&self) -> impl Iterator<Item = (Uuid, &str, Instant)> {
        self.transcript
            .iter()
            .rev()
            .take_while(|entry| !matches!(entry, TranscriptEntry::User { .. }))
            .filter_map(|entry| match entry {
                TranscriptEntry::Tool(card)
                    if self.busy
                        && !self.cancelling
                        && self.worker_parent.is_none()
                        && card.status == ToolStatus::Running
                        && card.started_at.is_some()
                        && card.name == "bash"
                        && card.progress.starts_with("Running in foreground") =>
                {
                    Some((card.message_id?, card.call_id.as_str(), card.started_at?))
                }
                _ => None,
            })
    }

    // Both the patch label and the initial fold need a stronger receipt
    // than legacy output pairing. Keep the original diff for inspection.
    fn checked_file_presentation(
        &self,
        index: usize,
        event: &AgentEvent,
        protect: impl FnOnce() -> Option<super::editor::ProtectedValues>,
    ) -> Option<FilePresentation> {
        let AgentEvent::ToolCallCompleted {
            session_id,
            images,
            exit_code,
            name,
            message_id,
            call_id,
            diff: Some(body),
            truncated: false,
            is_error: false,
            cancelled: false,
            ..
        } = event
        else {
            return None;
        };
        if !matches!(name.as_str(), "apply_patch" | "write" | "edit")
            || self.quiet_mini()
            || self.view.hide_tool_details
            || message_id.is_nil()
            || call_id.is_empty()
            || call_id.len() > 256
        {
            return None;
        }
        let TranscriptEntry::Tool(card) = self.transcript.get(index)? else {
            return None;
        };
        // Skip the duplicate scan and profile lookup for ordinary write
        // and edit cards outside Low. Only patches have a heading.
        let fold = self.group_live_edits()
            && self.first_live_tool.is_some_and(|start| start <= index)
            && !card.expanded
            && !session_id.is_nil()
            && !call_id.trim().is_empty()
            && exit_code.is_none()
            && images.is_empty();
        if (!fold && name != "apply_patch")
            || card.status != ToolStatus::Running
            || card.started_at.is_none()
            || card.message_id != Some(*message_id)
            || card.name != *name
            || !card.diff_origin.as_ref()?.current(self)
            || self.transcript[..index].iter().any(|entry| {
                matches!(entry, TranscriptEntry::Tool(prior)
                    if prior.message_id == Some(*message_id) && prior.call_id == *call_id)
            })
        {
            return None;
        }
        if name == "apply_patch" {
            let heading = diff::PatchHeading::checked(body, &LabelProtection::new(protect()?))?;
            return Some(FilePresentation {
                fold: fold && heading.lines.is_some(),
                heading: Some(Box::new(heading)),
            });
        }
        let path = card.arguments.get("path")?.as_str()?;
        let guard = LabelProtection::new(protect()?);
        Some(FilePresentation {
            heading: None,
            fold: diff::PatchHeading::reviewable_edit(body, name, path, &guard),
        })
    }

    /// Prefer the exact assistant owner. A legacy event may have been
    /// rekeyed, but a bare ID is usable only for one unambiguous live card.
    fn completion_card(
        &mut self,
        session: Uuid,
        owner: Uuid,
        call_id: &str,
        name: &str,
    ) -> Option<usize> {
        let mut unique = None;
        let mut seen = false;
        for (index, entry) in self.transcript.iter().enumerate().rev() {
            let TranscriptEntry::Tool(card) = entry else {
                continue;
            };
            if card.call_id != call_id {
                continue;
            }
            if card.message_id == Some(owner) {
                // A duplicate receipt from one call must not settle a
                // different unreported call in the same assistant batch.
                if card.status == ToolStatus::Unknown
                    && (self.session_id != Some(session)
                        || owner.is_nil()
                        || call_id.is_empty()
                        || card.name != name
                        || self.transcript[..index].iter().any(|earlier| {
                            matches!(earlier, TranscriptEntry::Tool(prior)
                                if prior.message_id == Some(owner) && prior.call_id == call_id)
                        }))
                {
                    return None;
                }
                return Some(index);
            }
            unique = (!seen
                && card.started_at.is_some()
                && card.status == ToolStatus::Running
                && card.name == name)
                .then_some(index);
            seen = true;
        }
        if let Some(index) = unique {
            return Some(index);
        }
        let index = self.transcript.len();
        let mut card = ToolCard::new(call_id, name, Value::Null);
        card.message_id = Some(owner);
        self.transcript.push(TranscriptEntry::Tool(Box::new(card)));
        Some(index)
    }

    fn live_progress_card_mut(&mut self, call_id: &str) -> Option<&mut ToolCard> {
        self.transcript
            .get_mut(self.first_live_tool?..)?
            .iter_mut()
            .rev()
            .find_map(|entry| match entry {
                TranscriptEntry::Tool(card)
                    if card.call_id == call_id
                        && card.status == ToolStatus::Running
                        && card.started_at.is_some() =>
                {
                    Some(card.as_mut())
                }
                _ => None,
            })
    }

    pub(super) fn bind_shell_activity(
        &mut self,
        session: Uuid,
        call_id: &str,
        workspace: &std::path::Path,
        launches: &opencode_tools::handoff::ForegroundShells,
    ) {
        if self.session_id != Some(session)
            || self.worker_parent.is_some()
            || self.workspace_root != workspace
            || !self.busy
            || self.cancelling
            || call_id.len() > opencode_core::agent::MAX_TOOL_IDENTITY_BYTES
        {
            return;
        }
        let Some(card) = self.live_progress_card_mut(call_id) else {
            return;
        };
        let Some(progress) = card.live_progress.as_mut() else {
            return;
        };
        if card.name == "bash"
            && card.progress == "Running in foreground"
            && progress.session == session
            && card.message_id == Some(progress.message)
        {
            progress.shell =
                launches.output_activity(session, progress.message, call_id, workspace);
        }
    }

    pub(super) fn progress_reading(&self, entry: usize) -> Option<String> {
        if !self.busy
            || self.cancelling
            || self.view.hide_tool_details
            || self.quiet_mini()
            || entry < self.first_live_tool?
        {
            return None;
        }
        let TranscriptEntry::Tool(card) = self.transcript.get(entry)? else {
            return None;
        };
        let progress = card.live_progress.as_ref()?;
        if card.status != ToolStatus::Running
            || card.expanded
            || card.started_at.is_none()
            || self.session_id != Some(progress.session)
            || card.message_id != Some(progress.message)
        {
            return None;
        }
        if card.name == "bash"
            && self.worker_parent.is_none()
            && card.progress == "Running in foreground"
        {
            return Some(
                match progress.shell.as_ref()?.kibibytes(&self.workspace_root)? {
                    0 => "output <1 KiB".to_owned(),
                    total => format!("output {total} KiB"),
                },
            );
        }
        progress
            .reading
            .as_ref()
            .map(|value| format!("MCP {value}"))
    }

    fn tool_card_mut(&mut self, call_id: &str) -> Option<&mut ToolCard> {
        self.transcript
            .iter_mut()
            .rev()
            .find_map(|entry| match entry {
                TranscriptEntry::Tool(card) if card.call_id == call_id => Some(card.as_mut()),
                _ => None,
            })
    }

    /// Borrow the tool card with the given ordinal (transcript order).
    pub fn tool_card(&self, ordinal: usize) -> Option<&ToolCard> {
        self.transcript
            .iter()
            .filter_map(|entry| match entry {
                TranscriptEntry::Tool(card) => Some(card.as_ref()),
                _ => None,
            })
            .nth(ordinal)
    }

    fn tool_card_at_mut(&mut self, ordinal: usize) -> Option<&mut ToolCard> {
        self.transcript
            .iter_mut()
            .filter_map(|entry| match entry {
                TranscriptEntry::Tool(card) => Some(card.as_mut()),
                _ => None,
            })
            .nth(ordinal)
    }

    /// Toggle the expanded state of a tool card and select it.
    pub fn toggle_tool_card(&mut self, ordinal: usize) -> bool {
        if self
            .tool_card(ordinal)
            .is_some_and(|card| card.stopped_shell() && !card.expanded)
        {
            // This public state-only path cannot verify private shell output.
            return false;
        }
        self.toggle_reviewed_tool_card(ordinal)
    }

    pub(super) fn toggle_reviewed_tool_card(&mut self, ordinal: usize) -> bool {
        if self.view.hide_tool_details {
            return false;
        }
        let Some(card) = self.tool_card_at_mut(ordinal) else {
            return false;
        };
        card.expanded = !card.expanded;
        self.selected_tool = Some(ordinal);
        true
    }

    /// Toggle the newest tool card (the `t` shortcut).
    pub fn toggle_latest_tool(&mut self) -> bool {
        let count = self.tool_count();
        if count == 0 {
            return false;
        }
        self.toggle_tool_card(count - 1)
    }

    /// Select the previous (older) tool card, wrapping to the newest from none.
    pub fn select_prev_tool(&mut self) {
        let count = self.tool_count();
        if count == 0 {
            self.selected_tool = None;
            return;
        }
        let next = match self.selected_tool {
            None => count - 1,
            Some(index) => index.saturating_sub(1).min(count - 1),
        };
        self.selected_tool = Some(next);
    }

    /// Select the next (newer) tool card, stopping at the newest.
    pub fn select_next_tool(&mut self) {
        let count = self.tool_count();
        if count == 0 {
            self.selected_tool = None;
            return;
        }
        let next = match self.selected_tool {
            None => count - 1,
            Some(index) => (index + 1).min(count - 1),
        };
        self.selected_tool = Some(next);
    }

    /// Scroll the transcript up by `lines`, disabling follow-latest.
    pub fn scroll_up(&mut self, lines: usize) {
        self.latest_pointer = None;
        self.directory_pointer = None;
        self.pending_jump = None;
        self.navigation_cursor = None;
        self.find_focus = None;
        self.viewport_entry = None;
        self.follow_latest = false;
        self.scroll_back = self.scroll_back.saturating_add(lines);
        self.selected_tool = None;
    }

    /// Scroll the transcript down by `lines`, re-enabling follow-latest at the bottom.
    pub fn scroll_down(&mut self, lines: usize) {
        self.latest_pointer = None;
        self.directory_pointer = None;
        self.pending_jump = None;
        self.navigation_cursor = None;
        self.find_focus = None;
        self.viewport_entry = None;
        self.scroll_back = self.scroll_back.saturating_sub(lines);
        self.selected_tool = None;
        if self.scroll_back == 0 {
            self.follow_latest();
        }
    }

    /// Page up by one transcript viewport.
    pub fn scroll_page_up(&mut self) {
        self.scroll_up(self.viewport_rows);
    }

    /// Page down by one transcript viewport.
    pub fn scroll_page_down(&mut self) {
        self.scroll_down(self.viewport_rows);
    }

    /// Re-enable follow-latest and jump to the bottom.
    pub fn follow_latest(&mut self) {
        self.latest_pointer = None;
        self.directory_pointer = None;
        self.pending_jump = None;
        self.navigation_cursor = None;
        self.find_focus = None;
        self.viewport_entry = None;
        self.viewport_padding = 0;
        self.follow_latest = true;
        self.scroll_back = 0;
    }

    /// Open the T117 session manager with sessions already loaded (newest
    /// first). Starts in browse mode with an empty filter; typing any
    /// printable character begins filtering immediately.
    pub fn open_sessions(&mut self, sessions: Vec<SessionRecord>) {
        self.paging_chats = false;
        self.tabs.picker = None;
        self.local_scope = None;
        self.saved_search = None;
        self.reset_interrupt();
        self.overlay = Overlay::Sessions {
            matches: (0..sessions.len()).collect(),
            sessions,
            archived: HashSet::new(),
            restored: HashSet::new(),
            archive_review: None,
            pins: Box::default(),
            query: String::new(),
            filter_rejected: false,
            selected: 0,
            action: SessionAction::Browse,
            error: None,
        };
    }

    // -----------------------------------------------------------------------
    // T117: `/sessions` manager — filtering, inline rename, delete confirm
    // -----------------------------------------------------------------------

    pub(super) fn restore_local_scope(
        &mut self,
        session: Uuid,
        filter: String,
        focus: Option<Uuid>,
    ) {
        let Overlay::Sessions {
            matches,
            selected,
            sessions,
            query,
            archived,
            pins,
            ..
        } = &mut self.overlay
        else {
            return;
        };
        *query = filter;
        *matches = pins.matches(sessions, archived, query);
        *selected = matches
            .iter()
            .position(|&i| Some(sessions[i].id) == focus)
            .unwrap_or_default();
        self.local_scope = Some(Box::new(super::sessions::LocalScope {
            session,
            ticket: Uuid::new_v4(),
            painted: None,
            literal_only: false,
        }));
    }

    // A key can precede Resize on Windows or follow an unreported size
    // change. Positively recheck geometry for the displayed lookup.
    pub(super) fn check_lookup_screen(&mut self, size: ratatui::layout::Size) {
        if self.lookup_screen.is_none_or(|seen| seen == size) {
            return;
        }
        self.lookup_screen = None;
        match &mut self.overlay {
            Overlay::Tabs { painted, .. } if self.tab_lookup_ticket.take().is_some() => {
                *painted = None
            }
            Overlay::Workspaces(menu)
                if menu.visible_folder.is_some() || menu.visible_chat.is_some() =>
            {
                menu.invalidate_layout();
                self.tabs.picker = None;
            }
            Overlay::Sessions { query, .. }
                if super::sessions::chat_literal_id(query).is_some() =>
            {
                self.invalidate_local_scope()
            }
            _ => {}
        }
    }

    fn sync_literal_scope(&mut self) {
        if self
            .local_scope
            .as_ref()
            .is_some_and(|view| !view.literal_only)
        {
            return;
        }
        let exact = matches!(&self.overlay,Overlay::Sessions{query,..}
            if super::sessions::chat_literal_id(query).is_some());
        self.local_scope = self.session_id.filter(|_| exact).map(|session| {
            Box::new(super::sessions::LocalScope {
                session,
                ticket: Uuid::new_v4(),
                painted: None,
                literal_only: true,
            })
        });
    }

    pub(super) fn invalidate_local_scope(&mut self) {
        self.discard_archive_review();
        if matches!(self.overlay, Overlay::Sessions { .. }) {
            self.tabs.picker = None;
        }
        if let Some(view) = &mut self.local_scope {
            view.painted = None;
            view.ticket = Uuid::new_v4();
        }
    }

    /// Pasting into a browse filter is all-or-nothing. A clipped or
    /// multiline UUID cannot silently leave the previously selected row armed.
    pub(super) fn paste_session_filter(&mut self, text: &str) {
        self.append_session_filter(text);
    }

    pub(super) fn session_filter_rejected(&self) -> bool {
        matches!(
            self.overlay,
            Overlay::Sessions {
                filter_rejected: true,
                ..
            }
        )
    }

    fn append_session_filter(&mut self, text: &str) -> bool {
        if text.is_empty() {
            return false;
        }
        self.invalidate_local_scope();
        let Overlay::Sessions {
            action: SessionAction::Browse,
            query,
            filter_rejected,
            pins,
            selected,
            matches,
            sessions,
            archived,
            error,
            ..
        } = &mut self.overlay
        else {
            return false;
        };
        pins.disarm();
        *selected = 0;
        let room = MAX_SESSION_FILTER_CHARS.saturating_sub(query.chars().count());
        if !super::sessions::plain_filter(text, room) {
            *filter_rejected = true;
            matches.clear();
            *error = Some(format!(
                "Use one line up to {MAX_SESSION_FILTER_CHARS} characters. Ctrl+U clears."
            ));
            return false;
        }
        let repaired = std::mem::take(filter_rejected);
        query.push_str(text);
        *matches = pins.matches(sessions, archived, query);
        *error = None;
        self.sync_literal_scope();
        if repaired {
            self.await_picker_frame();
        }
        true
    }

    /// Indices into the overlay's `sessions` in ranked display order for the
    /// current filter query. Empty when the overlay is not open.
    pub fn session_overlay_indices(&self) -> &[usize] {
        match &self.overlay {
            Overlay::Sessions { matches, .. } => matches,
            _ => &[],
        }
    }

    /// The currently highlighted session, if the filter has matches.
    pub fn selected_session_record(&self) -> Option<&SessionRecord> {
        let Overlay::Sessions {
            filter_rejected: false,
            sessions,
            matches,
            selected,
            ..
        } = &self.overlay
        else {
            return None;
        };
        sessions.get(*matches.get(*selected)?)
    }

    /// Archive markers only describe sessions in the open picker.
    pub fn session_is_archived(&self, id: Uuid) -> bool {
        matches!(&self.overlay, Overlay::Sessions { archived, .. } if archived.contains(&id))
    }

    pub(super) fn set_session_archives(&mut self, markers: super::sessions::ArchiveMarkers) {
        if let Overlay::Sessions {
            archived,
            restored,
            archive_review,
            ..
        } = &mut self.overlay
        {
            *archived = markers.archived;
            *restored = markers.restored;
            *archive_review = None;
        }
    }

    pub(super) fn discard_archive_review(&mut self) {
        if let Overlay::Sessions { archive_review, .. } = &mut self.overlay {
            *archive_review = None;
        }
    }

    fn current_archive_row(&self) -> Option<super::sessions::PickerArchive> {
        let Overlay::Sessions {
            sessions,
            archived,
            restored,
            selected,
            action: SessionAction::Browse,
            filter_rejected: false,
            ..
        } = &self.overlay
        else {
            return None;
        };
        let row = self.selected_session_record()?;
        if row.parent_id.is_some()
            || !self.prompt_available()
            || self.saved_search.is_some()
            || self.local_scope.as_ref().is_some_and(|view| {
                !self.can_change_session_scope() || view.painted != Some(row.id)
            })
        {
            return None;
        }
        let owner = self.session_id?;
        let previous = match (archived.contains(&row.id), restored.contains(&row.id)) {
            (true, false) => Some(true),
            (false, true) => Some(false),
            (false, false) => None,
            (true, true) => return None,
        };
        Some(super::sessions::PickerArchive {
            owner: sessions.iter().find(|current| current.id == owner)?.clone(),
            row: row.clone(),
            previous,
            selected: *selected,
            scope: self.local_scope.as_ref().map(|view| view.ticket),
        })
    }

    pub(super) fn request_picker_archive(&mut self) -> Vec<Effect> {
        let Some(review) = self.current_archive_row() else {
            return Vec::new();
        };
        let effect = Effect::SetSessionArchived {
            id: review.row.id,
            archived: !review.previous.unwrap_or(false),
        };
        let Overlay::Sessions { archive_review, .. } = &mut self.overlay else {
            return Vec::new();
        };
        *archive_review = Some(Box::new(review));
        vec![effect]
    }

    pub(super) fn take_picker_archive(
        &mut self,
        id: Uuid,
        archived: bool,
    ) -> Option<Box<super::sessions::PickerArchive>> {
        let Overlay::Sessions { archive_review, .. } = &mut self.overlay else {
            return None;
        };
        let review = archive_review.take()?;
        (review.row.id == id
            && review.previous.unwrap_or(false) != archived
            && self.current_archive_row().as_ref() == Some(&*review))
        .then_some(review)
    }

    /// Append one character to the session filter. The selection resets to the
    /// best-ranked result; the query is capped at [`MAX_SESSION_FILTER_CHARS`]
    /// characters and never accepts control characters.
    pub fn push_session_filter_char(&mut self, ch: char) -> bool {
        self.append_session_filter(ch.encode_utf8(&mut [0; 4]))
    }

    /// Remove the last filter character.
    pub fn backspace_session_filter(&mut self) -> bool {
        self.trim_session_filter(false)
    }

    pub(super) fn can_clear_session_filter(&self) -> bool {
        self.prompt_available()
            && self.saved_search.is_none()
            && self
                .local_scope
                .as_ref()
                .is_none_or(|scope| Some(scope.session) == self.session_id)
            && matches!(&self.overlay,
                Overlay::Sessions { action: SessionAction::Browse, query, filter_rejected, .. }
                    if *filter_rejected || !query.is_empty())
    }

    pub(super) fn clear_session_filter(&mut self) {
        if self.can_clear_session_filter() {
            self.trim_session_filter(true);
        }
    }

    fn trim_session_filter(&mut self, all: bool) -> bool {
        self.invalidate_local_scope();
        let Overlay::Sessions {
            filter_rejected,
            pins,
            archived,
            query,
            selected,
            action,
            sessions,
            matches,
            error,
            ..
        } = &mut self.overlay
        else {
            return false;
        };
        if *action != SessionAction::Browse || query.is_empty() && !*filter_rejected {
            return false;
        }
        let repaired = std::mem::take(filter_rejected);
        if all {
            query.clear();
        } else {
            super::palette::erase_filter_grapheme(query);
        }
        *selected = 0;
        *matches = pins.matches(sessions, archived, query);
        *error = None;
        self.sync_literal_scope();
        if repaired || all {
            // A reset may replace the selected chat with a pin. Buffered
            // Enter, delete or archive keys must wait for the new row.
            self.await_picker_frame();
        }
        true
    }

    /// F2: open the inline rename editor for the highlighted session,
    /// prefilled with its current title and the cursor at the end.
    pub fn begin_session_rename(&mut self) -> bool {
        self.invalidate_local_scope();
        let Some(session) = self.selected_session_record().cloned() else {
            return false;
        };
        let Overlay::Sessions {
            action,
            error,
            sessions,
            archived,
            ..
        } = &mut self.overlay
        else {
            return false;
        };
        *error = None;
        *action = SessionAction::Rename {
            session_id: session.id,
            editor: SessionTitleEditor::prefilled(&session.title),
            review: Box::new(super::sessions::PickerRename::new(
                session,
                self.session_id,
                sessions,
                archived,
            )),
            error: None,
        };
        true
    }

    /// Delete: open the inline delete confirmation for the highlighted
    /// session.
    pub fn begin_session_delete(&mut self) -> bool {
        self.painted_delete = None;
        self.invalidate_local_scope();
        let Some(session) = self.selected_session_record().cloned() else {
            return false;
        };
        let Overlay::Sessions { action, error, .. } = &mut self.overlay else {
            return false;
        };
        *error = None;
        *action = SessionAction::ConfirmDelete {
            session_id: session.id,
            error: None,
        };
        true
    }

    /// `Esc`: leave the inline rename/delete sub-mode, returning to browse
    /// with the filter and highlighted session intact. Returns `false` when
    /// the overlay is already browsing (the caller then closes it).
    pub fn cancel_session_action(&mut self) -> bool {
        self.painted_delete = None;
        let Overlay::Sessions { action, .. } = &mut self.overlay else {
            return false;
        };
        if action.is_browse() {
            return false;
        }
        *action = SessionAction::Browse;
        true
    }

    /// Enter in rename mode: validate the draft and, when valid, emit
    /// [`Effect::RenameSession`] with the trimmed title. Invalid drafts set an
    /// inline error and return no effect (the editor stays open for editing).
    pub fn confirm_session_rename(&mut self) -> Vec<Effect> {
        let Overlay::Sessions {
            sessions,
            action:
                SessionAction::Rename {
                    session_id,
                    editor,
                    review,
                    error,
                },
            ..
        } = &mut self.overlay
        else {
            return Vec::new();
        };
        review.confirmed = false;
        if review.changed {
            *error = Some(review.conflict_message(sessions).to_owned());
            return Vec::new();
        }
        match validate_session_title(&editor.text()) {
            Ok(title) => {
                *error = None;
                review.confirmed = true;
                vec![Effect::RenameSession {
                    id: *session_id,
                    title,
                }]
            }
            Err(validation) => {
                *error = Some(validation.message().to_owned());
                Vec::new()
            }
        }
    }

    /// Enter / `y` in delete-confirm mode: emit [`Effect::DeleteSession`].
    ///
    /// Deleting the active session (or an ancestor whose cascade contains the
    /// active session) is refused inline while a turn is running; the host
    /// re-checks the same condition before touching SQLite. Deleting any
    /// other session is allowed, even while the displayed session runs a turn.
    pub fn confirm_session_delete(&mut self) -> Vec<Effect> {
        let Overlay::Sessions {
            sessions,
            action: SessionAction::ConfirmDelete { session_id, .. },
            ..
        } = &self.overlay
        else {
            return Vec::new();
        };
        let id = *session_id;
        let removes_active = self
            .session_id
            .is_some_and(|active| session_subtree_ids(sessions, id).contains(&active));
        if removes_active && self.busy {
            if let Overlay::Sessions {
                action: SessionAction::ConfirmDelete { error, .. },
                ..
            } = &mut self.overlay
            {
                *error = Some(SESSION_DELETE_BUSY_MESSAGE.to_owned());
            }
            return Vec::new();
        }
        if let Overlay::Sessions {
            action: SessionAction::ConfirmDelete { error, .. },
            ..
        } = &mut self.overlay
        {
            *error = None;
        }
        vec![Effect::DeleteSession { id }]
    }

    /// Apply a fresh session list to the open `/sessions` manager (F5 refresh
    /// or after a successful delete). Preserves the filter query, keeps the
    /// highlighted session by id when it still exists (otherwise clamps to the
    /// row now at the same position), and cancels deletion if its target
    /// vanished. A conflicting rename keeps the draft for review until Esc.
    /// Returns `false` when the overlay is not open.
    pub fn apply_sessions_refresh(&mut self, mut sessions: Vec<SessionRecord>) -> bool {
        self.invalidate_local_scope();
        let Overlay::Sessions {
            filter_rejected,
            pins,
            archived,
            sessions: current,
            matches,
            query,
            selected,
            action,
            error,
            ..
        } = &mut self.overlay
        else {
            return false;
        };
        sort_sessions_newest_first(&mut sessions);
        let selected_id = matches
            .get((*selected).min(matches.len().saturating_sub(1)))
            .and_then(|&index| current.get(index))
            .map(|session| session.id);
        let action_target = action.target();
        *current = sessions;
        if let Some(active) = current.iter().find(|row| {
            Some(row.id) == self.session_id
                && self.tabs.find(row.id).is_some_and(|tab| tab.owns(row))
        }) {
            self.session_title = active.title.clone();
            self.tabs.rename(active);
        }
        if *filter_rejected {
            return true;
        }
        *matches = pins.matches(current, archived, query);
        let indices = &*matches;
        *selected = selected_id
            .and_then(|id| {
                indices
                    .iter()
                    .position(|&index| current.get(index).is_some_and(|row| row.id == id))
            })
            .unwrap_or_else(|| (*selected).min(indices.len().saturating_sub(1)));
        *error = None;
        if let SessionAction::Rename { review, error, .. } = action {
            review.refresh(current, archived);
            if review.changed {
                *error = Some(review.conflict_message(current).to_owned());
            }
        } else if let Some(target) = action_target {
            if !current.iter().any(|session| session.id == target) {
                *action = SessionAction::Browse;
                *error = Some("That session no longer exists — the list was refreshed.".to_owned());
            }
        }
        true
    }

    /// Record a successful host rename: update the active session title (and
    /// therefore the status rail), refresh/re-sort the overlay row and keep the
    /// renamed row selected, leave rename mode, and push a success notice.
    /// Works whether or not the overlay is still open.
    pub fn session_renamed(&mut self, updated: &SessionRecord) {
        self.tabs.rename(updated);
        if self.session_id == Some(updated.id) {
            self.session_title = updated.title.clone();
        }
        if let Overlay::Sessions {
            filter_rejected,
            pins,
            archived,
            sessions,
            query,
            selected,
            action,
            matches,
            error,
            ..
        } = &mut self.overlay
        {
            if let Some(existing) = sessions.iter_mut().find(|row| row.id == updated.id) {
                *existing = updated.clone();
            } else {
                sessions.push(updated.clone());
            }
            sort_sessions_newest_first(sessions);
            if !*filter_rejected {
                *matches = pins.matches(sessions, archived, query);
                let indices = &*matches;
                *selected = indices
                    .iter()
                    .position(|&index| sessions.get(index).is_some_and(|row| row.id == updated.id))
                    .unwrap_or_else(|| (*selected).min(indices.len().saturating_sub(1)));
                *action = SessionAction::Browse;
                *error = None;
            }
        }
        // An edit in another chat belongs in the picker. Keep its title
        // out of the active chat's transcript and terminal scrollback.
        if self.session_id == Some(updated.id) {
            self.push_notice(
                NoticeKind::Success,
                format!("Renamed session to “{}”", updated.title),
            );
        } else {
            self.push_notice(NoticeKind::Success, "Renamed the selected chat.");
        }
    }

    /// Report a failed host rename (storage error / vanished session). The
    /// inline editor keeps its draft and error so Enter retries; when the
    /// overlay is no longer in rename mode the error becomes a transcript
    /// notice instead.
    pub fn session_rename_failed(&mut self, id: Uuid, message: String) {
        if let Overlay::Sessions {
            action: SessionAction::Rename {
                session_id, error, ..
            },
            ..
        } = &mut self.overlay
        {
            if *session_id == id {
                *error = Some(message);
                return;
            }
        }
        self.push_notice(NoticeKind::Error, message);
    }

    /// Report a failed/refused host delete. The confirmation prompt stays open
    /// with the inline error so Enter/`y` can retry; outside the prompt the
    /// error becomes a transcript notice.
    pub fn session_delete_failed(&mut self, id: Uuid, message: String) {
        if let Overlay::Sessions {
            action: SessionAction::ConfirmDelete { session_id, error },
            ..
        } = &mut self.overlay
        {
            if *session_id == id {
                *error = Some(message);
                return;
            }
        }
        self.push_notice(NoticeKind::Error, message);
    }

    /// Report a failed list refresh (F5 / Ctrl+R). Shown inline in the open
    /// manager so F5 can simply be pressed again; becomes a notice otherwise.
    pub fn sessions_refresh_failed(&mut self, message: String) {
        if self.session_filter_rejected() {
            return;
        }
        if let Overlay::Sessions { error, .. } = &mut self.overlay {
            *error = Some(message);
            return;
        }
        self.push_notice(NoticeKind::Error, message);
    }

    /// Update the overlay's copy of a session's metadata (for example the
    /// runner's automatic first-turn title arriving while `/sessions` is open),
    /// re-sorting newest-first and keeping the highlighted row selected. An
    /// in-progress rename draft is never overwritten.
    fn update_overlay_session_metadata(
        &mut self,
        session_id: Uuid,
        title: Option<&str>,
        updated_at: i64,
    ) {
        let Overlay::Sessions {
            filter_rejected,
            pins,
            archived,
            sessions,
            query,
            selected,
            matches,
            ..
        } = &mut self.overlay
        else {
            return;
        };
        let selected_id = matches
            .get(*selected)
            .and_then(|&index| sessions.get(index))
            .map(|session| session.id);
        let Some(record) = sessions.iter_mut().find(|row| row.id == session_id) else {
            return;
        };
        if let Some(title) = title {
            if !title.trim().is_empty() {
                record.title = title.to_owned();
            }
        }
        record.updated_at = record.updated_at.max(updated_at);
        sort_sessions_newest_first(sessions);
        if *filter_rejected {
            return;
        }
        *matches = pins.matches(sessions, archived, query);
        let indices = &*matches;
        if let Some(id) = selected_id {
            if let Some(position) = indices
                .iter()
                .position(|&index| sessions.get(index).is_some_and(|row| row.id == id))
            {
                *selected = position;
            }
        }
        *selected = (*selected).min(indices.len().saturating_sub(1));
    }

    /// Open the help overlay.
    pub fn open_help(&mut self) {
        self.reset_interrupt();
        self.help_filter = None;
        self.help_scroll = HelpScroll::default();
        self.overlay = Overlay::Help;
    }

    // -----------------------------------------------------------------------
    // T98: primary-agent picker + typed `/agent` selection
    // -----------------------------------------------------------------------

    /// Indices into [`Self::agents`] of the rows selectable as the main agent:
    /// the default Build row plus loaded custom definitions with
    /// `mode: primary` or `mode: all`, in display order.
    pub fn primary_agent_indices(&self) -> Vec<usize> {
        self.agents
            .iter()
            .enumerate()
            .filter_map(|(index, agent)| self.agent_labels.selectable(agent).then_some(index))
            .collect()
    }

    /// The active mode is independent of the primary agent. Cycle exactly
    /// the same selectable rows as the picker, including the default agent.
    pub(super) fn cycle_agent(&mut self, reverse: bool) -> Vec<Effect> {
        let rows = self.primary_agent_indices();
        if rows.len() < 2 {
            self.push_notice(NoticeKind::Info, "No other primary agents are available.");
            return Vec::new();
        }
        let current = rows
            .iter()
            .position(|&row| self.agents[row].id == self.active_agent_label());
        let next = match current {
            Some(index) => wrap_index(index, rows.len(), if reverse { -1 } else { 1 }),
            None if reverse => rows.len() - 1,
            None => 0,
        };
        let name = self.agents[rows[next]].id.clone();
        self.switch_agent(&name)
    }

    /// Open the `/agent` primary-agent picker. A running turn blocks the
    /// picker with a clear warning (agent changes are only allowed between
    /// turns; the current turn is never interrupted).
    pub fn open_agents(&mut self) {
        self.reset_interrupt();
        if self.busy {
            self.push_notice(
                NoticeKind::Warning,
                "Cannot switch agents while a turn is running — press Esc to cancel first",
            );
            return;
        }
        if self.worker_parent.is_some() {
            self.worker_notice();
            return;
        }
        if !self.tab_idle() {
            return;
        }
        // Rows and local credentials can change between picker visits. Take
        // one view now and use it for every query and paint until dismissal.
        self.agent_labels.refresh(&self.agents);
        let Some((menu, selected)) = agent_menu::AgentMenu::open(self) else {
            self.push_notice(
                NoticeKind::Warning,
                "No primary agents are loaded — add .opencode/agents/<name>.md with mode: primary",
            );
            return;
        };
        self.agent_menu = Some(menu);
        self.overlay = Overlay::Agent { selected };
    }

    /// T98: select a primary agent by name (`build` / `default` clear the
    /// selection back to Build). Unknown and subagent-only names push a clean
    /// error notice and leave the selection unchanged; a running turn blocks
    /// the change. Returns the host effect on success.
    pub fn switch_agent(&mut self, name: &str) -> Vec<Effect> {
        self.select_agent_by_name(name).0
    }

    /// Shared `/agent <name>` + picker selection logic. The boolean is `true`
    /// when the draft was accepted (selection changed or already current) and
    /// the composer may be cleared.
    fn select_agent_by_name(&mut self, name: &str) -> (Vec<Effect>, bool) {
        if self.worker_parent.is_some() {
            self.worker_notice();
            return (Vec::new(), false);
        }
        if self.busy {
            self.push_notice(
                NoticeKind::Warning,
                "Cannot switch agents while a turn is running — press Esc to cancel first",
            );
            return (Vec::new(), false);
        }
        let trimmed = name.trim();
        let lowered = trimmed.to_ascii_lowercase();
        if trimmed.is_empty() || lowered == "build" || lowered == "default" {
            return self.apply_agent_selection(None);
        }
        if matches!(lowered.as_str(), "explore" | "general") {
            self.push_subagent_only_agent_notice(trimmed);
            return (Vec::new(), false);
        }
        let matched = self
            .agents
            .iter()
            .find(|agent| agent.id == trimmed || agent.id.eq_ignore_ascii_case(trimmed))
            .cloned();
        match matched {
            Some(agent) if agent.primary && agent.id != "build" => {
                self.apply_agent_selection(Some(agent.id))
            }
            Some(_) => {
                self.push_subagent_only_agent_notice(trimmed);
                (Vec::new(), false)
            }
            None => {
                let mut available = vec!["build".to_owned()];
                available.extend(
                    self.agents
                        .iter()
                        .filter(|agent| self.agent_labels.selectable(agent) && agent.id != "build")
                        .map(|agent| agent.id.clone()),
                );
                let trimmed = self.agent_labels.requested(trimmed);
                self.push_notice(
                    NoticeKind::Error,
                    format!(
                        "Unknown agent `{trimmed}` — available primary agents: {}",
                        available.join(", ")
                    ),
                );
                (Vec::new(), false)
            }
        }
    }

    fn apply_agent_selection(&mut self, target: Option<String>) -> (Vec<Effect>, bool) {
        if self.active_agent == target {
            let label = self.agent_labels.name(target.as_deref().unwrap_or("build"));
            self.push_notice(NoticeKind::Info, format!("Already using agent `{label}`"));
            return (Vec::new(), true);
        }
        self.set_active_agent(target.clone());
        (vec![Effect::SetAgent(target)], true)
    }

    fn push_subagent_only_agent_notice(&mut self, name: &str) {
        let name = self.agent_labels.requested(name);
        self.push_notice(
            NoticeKind::Error,
            format!(
                "Agent `{name}` is subagent-only and cannot be the main agent — choose build or a loaded custom primary agent (subagent agents only run through a `subtask: true` command)"
            ),
        );
    }

    /// T98: handle a typed `/agent` or `/agent <name>` draft at Enter time.
    ///
    /// The bare `/agent` paletted through the completion popup is handled by
    /// [`BuiltinCommand::Agent`] before this method; this path covers
    /// `/agent coach`, `/agent build` and `/agent default` (which close the
    /// popup once whitespace is typed). Returns `None` when the composer does
    /// not hold an `/agent` invocation so the caller sends it normally.
    /// Invalid names and a busy turn push a notice and **preserve** the draft.
    pub fn submit_agent_draft(&mut self) -> Option<Vec<Effect>> {
        let draft = self.composer.text();
        let trimmed = draft.trim();
        let rest = trimmed.strip_prefix("/agent")?;
        let args = if rest.is_empty() {
            ""
        } else if rest.chars().next().is_some_and(char::is_whitespace) {
            rest.trim()
        } else {
            return None;
        };
        if self.busy {
            self.push_notice(
                NoticeKind::Warning,
                "Cannot switch agents while a turn is running — press Esc to cancel first",
            );
            return Some(Vec::new());
        }
        self.overlay = Overlay::None;
        if args.is_empty() {
            self.composer.clear();
            self.open_agents();
            return Some(Vec::new());
        }
        let (effects, accepted) = self.select_agent_by_name(args);
        if accepted {
            self.composer.clear();
            self.reset_interrupt();
        }
        Some(effects)
    }

    // -----------------------------------------------------------------------
    // T98: typed custom-command expansion + per-invocation overrides
    // -----------------------------------------------------------------------

    pub(super) fn accepts_command_input(&self) -> bool {
        self.tab_idle()
            && self.worker_parent.is_none()
            && !self.has_files()
            && !self.directory_blurred
            && !self.picker_barrier
            && !self.history_barrier
            && !self.clipboard_barrier
            && !self.leader_pending()
            && !self.composer.has_recall_draft()
            && self.composer.plain_queue_input()
            && self.composer.cursor() == self.composer.chars().len()
    }

    // Right is a separate choice on an exact, typed prefix. Enter and
    // Tab retain the longstanding literal-template behavior.
    pub(super) fn argument_choice(&self, index: usize) -> Option<&SlashCommand> {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let Overlay::Slash {
            query,
            matches,
            selected,
        } = &self.overlay
        else {
            return None;
        };
        if query.is_empty()
            || matches.get(*selected) != Some(&index)
            || !self.command_input.as_deref()?.matches(self)
            || !self
                .keymap
                .unassigned(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE))
            || !self.accepts_command_input()
        {
            return None;
        }
        let command = self.commands.get(index)?;
        let template = command.template.as_deref()?;
        if command.kind != SlashCommandKind::Custom
            || command.subtask
            || !command.name.starts_with(query)
            || opencode_integrations::config::validate_command_name_format(&command.name).is_err()
            || self
                .commands
                .iter()
                .filter(|row| row.name.eq_ignore_ascii_case(&command.name))
                .count()
                != 1
            || self
                .command_agent_issue(command.agent.as_deref(), false)
                .is_some()
            || self.command_model_issue(command.model.as_deref()).is_some()
            || template.len() > opencode_integrations::config::COMMAND_BODY_MAX_BYTES
            || template.trim().is_empty()
            || template.trim_start().starts_with(['/', '!'])
            || template.lines().any(super::editor::sensitive_line)
            || [&command.name, &command.description]
                .into_iter()
                .chain(&command.hint)
                .chain(&command.agent)
                .chain(&command.model)
                .any(|s| {
                    s.chars().any(super::palette::unsafe_character)
                        || super::editor::sensitive_line(s)
                })
        {
            return None;
        }
        Some(command)
    }

    /// Interpret the composer draft as a typed custom command (`/name args…`).
    ///
    /// * `NotCommand` — not a loaded custom command: send the draft as an
    ///   ordinary prompt (built-ins, unknown names and plain prose keep their
    ///   previous path; selecting a custom command from the popup still just
    ///   prefills its template).
    /// * `Rejected` — matched a custom command but its `agent`/`model`
    ///   override is invalid (or the template expanded to an empty prompt):
    ///   an error notice was pushed and the composer text is preserved.
    /// * `Run` — expanded via the shared desktop-parity helper and ready for
    ///   the host to execute with this turn's overrides.
    pub fn submit_custom_command_draft(&mut self) -> CustomCommandSubmit {
        let draft = self.composer.text();
        if super::terminal_commands::command(&draft) {
            self.push_notice(NoticeKind::Warning, super::terminal_commands::DIRECT);
            return CustomCommandSubmit::Rejected;
        }
        let Some(parsed) = parse_command_draft(&draft) else {
            return CustomCommandSubmit::NotCommand;
        };
        let Some(command) = self
            .commands
            .iter()
            .find(|command| {
                matches!(command.kind, SlashCommandKind::Custom) && command.name == parsed.name
            })
            .cloned()
        else {
            return CustomCommandSubmit::NotCommand;
        };
        if self.worker_parent.is_some() {
            self.worker_notice();
            return CustomCommandSubmit::Rejected;
        }
        let Some(template) = command.template.clone() else {
            return CustomCommandSubmit::NotCommand;
        };
        let prompt = expand_command_template(&template, parsed.args_text);
        if let Some(warning) = self.direct_prompt_warning(&prompt) {
            self.push_notice(NoticeKind::Warning, warning);
            return CustomCommandSubmit::Rejected;
        }
        if super::clipboard::command(&prompt) || super::clipboard::command(&draft) {
            self.push_notice(NoticeKind::Warning, super::clipboard::DIRECT);
            return CustomCommandSubmit::Rejected;
        }
        if super::goal::command(&prompt) || super::goal::command(&draft) {
            self.push_notice(NoticeKind::Warning, super::goal::DIRECT);
            return CustomCommandSubmit::Rejected;
        }
        if super::mcp_prompt::command(&prompt).is_some() {
            self.push_notice(
                NoticeKind::Warning,
                "Use the MCP prompt directly. No prompt was sent.",
            );
            return CustomCommandSubmit::Rejected;
        }
        if super::credentials::reserved(&prompt) {
            self.push_notice(
                NoticeKind::Warning,
                "Use /connect or /secret directly. No prompt was sent.",
            );
            return CustomCommandSubmit::Rejected;
        }
        if prompt.trim().is_empty() {
            self.push_notice(
                NoticeKind::Error,
                format!(
                    "Command `/{name}` expanded to an empty prompt — add a template body or arguments and try again",
                    name = command.name
                ),
            );
            return CustomCommandSubmit::Rejected;
        }
        let agent = command
            .agent
            .clone()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        let model = command
            .model
            .clone()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        if let Some(issue) = self.command_agent_issue(agent.as_deref(), command.subtask) {
            self.push_notice(
                NoticeKind::Error,
                format!("Cannot run `/{name}`: {issue}", name = command.name),
            );
            return CustomCommandSubmit::Rejected;
        }
        if let Some(issue) = self.command_model_issue(model.as_deref()) {
            self.push_notice(
                NoticeKind::Error,
                format!("Cannot run `/{name}`: {issue}", name = command.name),
            );
            return CustomCommandSubmit::Rejected;
        }
        let title = {
            let description = command.description.trim();
            if description.is_empty() || description == "Custom command template" {
                format!("/{}", command.name)
            } else {
                description.to_owned()
            }
        };
        CustomCommandSubmit::Run(CommandInvocation {
            name: command.name.clone(),
            draft,
            prompt,
            agent,
            model,
            subtask: command.subtask,
            title,
        })
    }

    /// T98: validate a custom command's `agent` override for the main turn
    /// (`subtask == false`) or a child task (`subtask == true`). Mirrors the
    /// desktop save/send-time rules: empty/`build`/`default` = the invocation's
    /// default agent, `plan` = read-only Plan main turn (never a subtask),
    /// `explore`/`general` and custom `mode: subagent` definitions only valid
    /// with `subtask: true`, everything else must be a loaded custom agent.
    fn command_agent_issue(&self, agent: Option<&str>, subtask: bool) -> Option<String> {
        let agent = agent?;
        match agent {
            "build" | "default" => None,
            "plan" => {
                if subtask {
                    Some(
                        "`plan` cannot run as a subtask — use `explore` (read-only), `general`, `build`, or a custom agent, or turn off subtask".to_owned(),
                    )
                } else {
                    None
                }
            }
            "explore" | "general" => {
                if subtask {
                    None
                } else {
                    Some(format!(
                        "`{agent}` is a subagent-only agent and can only run with `subtask: true` — choose build, plan, or a custom primary agent for a main turn"
                    ))
                }
            }
            name => match self
                .agents
                .iter()
                .find(|choice| choice.id == name)
            {
                Some(choice) if choice.id == "build" => None,
                Some(choice) if choice.primary || subtask => None,
                Some(_) => Some(format!(
                    "`{name}` is a subagent-only agent and can only run with `subtask: true` — choose build, plan, or a custom primary agent for a main turn"
                )),
                None => Some(format!(
                    "agent `{name}` is not loaded — choose build, plan, a loaded custom agent, or explore/general with `subtask: true`"
                )),
            },
        }
    }

    /// T98: whether the composer currently holds a typed `/name args…` draft
    /// naming a loaded custom command (no expansion or validation is done).
    /// Used to explain why Enter is ignored while a turn is running.
    pub fn has_typed_custom_command(&self) -> bool {
        let draft = self.composer.text();
        let Some(parsed) = parse_command_draft(&draft) else {
            return false;
        };
        self.commands.iter().any(|command| {
            matches!(command.kind, SlashCommandKind::Custom) && command.name == parsed.name
        })
    }

    /// Check that a command names a visible model. The runtime then checks
    /// the variant, unique provider route and current catalog before sending.
    fn command_model_issue(&self, model: Option<&str>) -> Option<String> {
        let model = model?;
        if crate::runtime::model_choice::catalog_match(&self.catalog_models, model).is_ok() {
            None
        } else {
            Some(format!(
                "model `{model}` is not in the current catalog — choose a catalog model or leave the command's model empty"
            ))
        }
    }

    /// T98: mark the start of a real subtask child: show a running `subtask`
    /// tool card in the parent transcript (the parent main turn does not run)
    /// and keep the TUI busy until the child finishes.
    pub fn begin_subtask(&mut self, call_id: &str, arguments: Value) {
        self.overlay = Overlay::None;
        self.tool_input = None;
        self.clear_retry();
        self.busy = true;
        self.cancelling = false;
        self.fatal_notice = None;
        self.last_error = None;
        self.failure = None;
        self.last_stop = None;
        self.completed_reply = None;
        self.turn_finished_seen = false;
        self.on_submission();
        self.stream_assistant = None;
        self.stream_reasoning = None;
        let mut card = ToolCard::new(call_id, "subtask", arguments);
        card.started_at = Some(Instant::now());
        self.transcript.push(TranscriptEntry::Tool(Box::new(card)));
    }

    /// T98: complete the synthetic `subtask` card, return to idle and report
    /// the child's stop reason. The persisted parent transcript holds the
    /// subtask tool-call/result pair; the card mirrors it in the UI.
    pub fn finish_subtask(
        &mut self,
        call_id: &str,
        output: &str,
        is_error: bool,
        truncated: bool,
        stop: TurnStopReason,
    ) {
        if self.tool_card_mut(call_id).is_none() {
            self.transcript
                .push(TranscriptEntry::Tool(Box::new(ToolCard::new(
                    call_id,
                    "subtask",
                    Value::Null,
                ))));
        }
        let now = Instant::now();
        if let Some(card) = self.tool_card_mut(call_id) {
            card.name = "subtask".to_owned();
            let status = ToolStatus::result(is_error, stop == TurnStopReason::Cancelled);
            card.finish(output, status, truncated, &[], None, card.elapsed_ms(now));
            card.expanded = status != ToolStatus::Cancelled;
        }
        self.tool_input = None;
        self.clear_retry();
        self.busy = false;
        self.cancelling = false;
        self.turn_finished_seen = true;
        self.last_stop = Some(stop);
        self.stream_assistant = None;
        self.stream_reasoning = None;
        match stop {
            TurnStopReason::Completed => self.push_notice(
                NoticeKind::Success,
                "Subtask complete — result added to the conversation",
            ),
            TurnStopReason::Cancelled => self.push_notice(
                NoticeKind::Warning,
                "Subtask cancelled — partial result kept",
            ),
            TurnStopReason::MaxSteps => {
                self.push_notice(NoticeKind::Warning, "Subtask stopped at the step limit")
            }
            TurnStopReason::Error => self.push_notice(
                NoticeKind::Error,
                "Subtask ended with an error — see the subtask card above",
            ),
        }
    }

    fn interrupt_review(&mut self) {
        self.exit_frame = None;
        if let Overlay::Fast(review) = &mut self.overlay {
            review.invalidate();
        }
        self.close_pip();
        self.status_typed = false;
        self.status_folder = None;
        if matches!(self.overlay, Overlay::Help) && self.help_filter.is_some()
            || matches!(self.overlay, Overlay::Stash { .. }) && self.memory_filter().active()
        {
            self.close_overlay();
            self.suppress_repeat = true;
        }
        self.interrupt_leader();
        if self.file_menu.directory {
            self.file_menu.invalidate_view();
        }
        self.scrollbar_input = None;
        self.latest_pointer = None;
        self.directory_pointer = None;
        self.tab_pointer.clear();
        self.tab_mention = None;
        self.tab_lookup_ticket = None;
        self.lookup_screen = None;
        self.tab_link = None;
        self.queue_labels = Default::default();
        self.queue_help = None;
        self.composer_targets = None;
        self.composer_pointer = None;
        self.background_hint = None;
        self.goal_hint = None;
        self.selection.clear();
        self.variant_request = None;
        self.compaction_request = None;
        self.rename_request = None;
        self.interrupt_queue();
        if matches!(&self.overlay, Overlay::Mcp(menu) if menu.status_only()) {
            self.close_overlay();
            self.suppress_repeat = true;
        } else if let Overlay::Mcp(menu) = &mut self.overlay {
            menu.disarm_help();
            menu.diagnosis = None;
        }
        self.invalidate_local_scope();
        if let Some(menu) = &mut self.agent_menu {
            menu.painted = false;
        }
        self.model_menu.invalidate();
        if let Overlay::Workspaces(menu) = &mut self.overlay {
            menu.invalidate();
        }
        if matches!(&self.overlay, Overlay::Workspaces(menu) if menu.list.is_chats() || menu.checkout.is_some())
        {
            self.close_overlay();
            self.suppress_repeat = true;
        }
        if matches!(self.overlay, Overlay::Palette(_)) {
            self.close_palette();
        }
        if matches!(
            self.overlay,
            Overlay::Diagnostics(_)
                | Overlay::SavedDrafts(_)
                | Overlay::Skills { .. }
                | Overlay::McpPrompt(_)
                | Overlay::Jobs(_)
                | Overlay::Workers(_)
                | Overlay::Diff(_)
                | Overlay::Handoffs(_)
                | Overlay::Approvals(_)
                | Overlay::Update(_)
                | Overlay::Aside(_)
                | Overlay::Goal(_)
                | Overlay::ChatCopy(_)
                | Overlay::DirectoryCopy(_)
                | Overlay::AttachmentReview(_)
                | Overlay::Settings(_)
                | Overlay::Export(_)
                | Overlay::Fork(_)
                | Overlay::ToolOutput(_)
                | Overlay::Overview(_)
                | Overlay::Highlights(_)
                | Overlay::UsageHistory(_)
                | Overlay::Stats(_)
                | Overlay::Todos(_)
                | Overlay::Lineage(_)
                | Overlay::Debug(_)
        ) {
            self.close_overlay();
            self.suppress_repeat = true;
            self.refresh_completion_overlay();
        }
        if matches!(self.overlay, Overlay::Media(_)) {
            self.close_media();
        }
    }

    /// T98: present a permission prompt from the active subtask child (its
    /// session id differs from the displayed parent). Mirrors the
    /// `PermissionRequested` branch of [`Self::apply_event`] without the
    /// session filter; `PermissionResolved` clears it through the normal
    /// reducer because that event carries no session id.
    pub fn present_permission(&mut self, request: PermissionRequest) {
        let interrupted_review = self.pip.is_some()
            || self.help_filter.is_some()
            || matches!(
                &self.overlay,
                Overlay::Mcp(menu) if menu.status_only() || menu.diagnosis.is_some() || menu.pending.is_some()
            )
            || matches!(
                self.overlay,
                Overlay::Aside(_)
                    | Overlay::Goal(_)
                    | Overlay::Fast(_)
                    | Overlay::ChatCopy(_)
                    | Overlay::DirectoryCopy(_)
                    | Overlay::AttachmentReview(_)
                    | Overlay::Skills { .. }
                    | Overlay::Agent { .. }
            );
        if !matches!(&self.overlay, Overlay::Jobs(menu) if menu.owns(&request)) {
            self.interrupt_review();
        }
        if self.pending_permission.is_none() {
            self.pending_permission = Some(PermissionModal {
                request,
                answered: None,
            });
            self.bind_permission();
        } else {
            self.permission_backlog.push_back(request);
        }
        if interrupted_review {
            // A letter typed into a disappearing review must not
            // approve the main turn's permission before it is painted.
            self.invalidate_permission_frame();
        }
    }

    /// Install an explicit form, preserving an existing form's place in
    /// line. A pending form need not have focus while a masked edit is live.
    pub fn present_question(&mut self, pending: PendingQuestion) {
        self.queue_question(pending);
        self.open_next_question();
    }

    /// Broker announcements wait for the user to finish a masked edit
    /// before opening a form or constructing any of its draft fields.
    pub(super) fn receive_question(&mut self, pending: PendingQuestion) {
        self.queue_question(pending);
        self.promote_question_backlog();
    }

    fn queue_question(&mut self, pending: PendingQuestion) {
        self.invalidate_permission_frame();
        self.interrupt_review();
        self.question_backlog.push_back(pending);
    }

    fn child_access_pair(&self) -> Option<(Uuid, Uuid)> {
        let form = self.pending_question.as_ref()?;
        let permission = self.pending_permission.as_ref()?;
        let owner = self.session_id?;
        (form.session_id == owner
            && permission.request.session_id != owner
            && !form.submitting
            && self.overlay.is_none()
            && !self.cancelling
            && !self.directory_blurred
            && self.pending_secret.is_none()
            && self.permission_note.is_none()
            && self.permission_current())
        .then_some((form.question_id, permission.request.id))
    }

    pub(super) fn offered_child_access(&self) -> Option<Uuid> {
        let (_, request) = self.child_access_pair()?;
        self.pending_permission
            .as_ref()?
            .answered
            .is_none()
            .then_some(request)
    }

    pub(super) fn reviewing_child_access(&self) -> bool {
        self.question_access.is_some() && self.question_access == self.child_access_pair()
    }

    pub(super) fn switch_child_access(&mut self) {
        if self.reviewing_child_access() {
            self.question_access = None;
        } else {
            let Some(request) = self.offered_child_access() else {
                return;
            };
            if !self
                .current_question_page()
                .is_some_and(|page| page.shown && page.child_permission == Some(request))
            {
                return;
            }
            self.question_access = self.child_access_pair();
        }
        // A queued key, mouse release or grant must not cross this boundary.
        self.question_page = None;
        self.question_pointer.cancel();
        self.invalidate_permission_frame();
    }

    pub(super) fn focused_question(&self) -> Option<&QuestionModal> {
        self.pending_question
            .as_ref()
            .filter(|_| !self.editing_masked_field() && !self.reviewing_child_access())
    }

    fn editing_masked_field(&self) -> bool {
        self.pending_secret.as_ref().is_some_and(|secret| {
            self.editing_secret == Some(secret.request_id)
                || !secret.value.is_empty()
                || secret.scope_changed()
                || secret.submitting
                || secret.error.is_some()
        })
    }

    fn promote_question_backlog(&mut self) {
        if !self.editing_masked_field() {
            self.open_next_question();
        }
    }

    fn open_next_question(&mut self) {
        if self.pending_question.is_none() {
            if let Some(next) = self.question_backlog.pop_front() {
                self.pending_question = Some(QuestionModal::open(next));
            }
        }
    }

    /// T101: fold the broker's resolved event: clear the active form (and show
    /// the next queued question, if any) or drop a queued entry.
    pub fn resolve_question(&mut self, resolved: &QuestionResolved) {
        let matches_active = self
            .pending_question
            .as_ref()
            .is_some_and(|modal| modal.question_id == resolved.id);
        if matches_active {
            self.question_access = None;
            if let Some(modal) = self.pending_question.take() {
                self.record_question_outcome(&modal, resolved.status);
            }
            self.promote_question_backlog();
        } else if let Some(position) = self
            .question_backlog
            .iter()
            .position(|pending| pending.id == resolved.id)
        {
            self.question_backlog.remove(position);
        }
    }

    fn record_question_outcome(
        &mut self,
        form: &QuestionModal,
        result: crate::questions::QuestionResolution,
    ) {
        use crate::questions::{QuestionResolution, MAX_QUESTIONS};
        let verb = match result {
            QuestionResolution::Answered => "answered",
            QuestionResolution::Skipped => "skipped",
            QuestionResolution::Cancelled => return,
        };
        let count = form.questions.len();
        if !self.busy
            || self.cancelling
            || !form.submitting
            || form.mcp.is_some()
            || form.question_id.is_nil()
            || self.session_id != Some(form.session_id)
            || !(1..=MAX_QUESTIONS).contains(&count)
        {
            return;
        }
        // Either channel may arrive first. The label remains invisible
        // until a unique, matching, successful completion is paired.
        let Some(first) = self.first_live_tool else {
            return;
        };
        let mut rows = self
            .transcript
            .iter()
            .enumerate()
            .skip(first)
            .filter_map(|(index, row)| match row {
                TranscriptEntry::Tool(card) if card.call_id == form.call_id => Some((index, card)),
                _ => None,
            });
        let Some((index, card)) = rows.next() else {
            return;
        };
        if rows.next().is_some()
            || !card
                .question_receipt
                .as_ref()
                .is_some_and(|receipt| receipt.current(self, card))
            || !form.matches_call(&card.arguments)
        {
            return;
        }
        if let Some(TranscriptEntry::Tool(card)) = self.transcript.get_mut(index) {
            if let Some(receipt) = &mut card.question_receipt {
                receipt.label = Some(
                    format!(
                        "{count} question{} {verb}",
                        if count == 1 { "" } else { "s" }
                    )
                    .into(),
                );
            }
        }
    }

    /// T101: clear every ask-user form/queue entry (cancel turn, session
    /// switch, TUI quit).
    pub fn clear_questions(&mut self) {
        self.question_access = None;
        self.pending_question = None;
        self.question_backlog.clear();
    }

    /// T101: the host could not deliver an answer (the question was already
    /// resolved or cancelled); clear the stale form so the UI cannot get stuck
    /// and warn the user.
    pub fn question_response_lost(&mut self, question_id: Uuid) {
        let matches_active = self
            .pending_question
            .as_ref()
            .is_some_and(|modal| modal.question_id == question_id);
        if matches_active {
            self.question_access = None;
            self.pending_question = None;
            self.promote_question_backlog();
            self.push_notice(
                NoticeKind::Warning,
                "That question was already resolved; nothing to answer.",
            );
        } else if let Some(position) = self
            .question_backlog
            .iter()
            .position(|pending| pending.id == question_id)
        {
            self.question_backlog.remove(position);
        }
    }

    /// T111: open an announced masked secret prompt (or queue it behind the
    /// active one). Called by the host when the broker emits
    /// `SecretRequestEvent::Requested`.
    pub fn present_secret_request(&mut self, pending: PendingSecretRequest) {
        self.question_access = None;
        self.invalidate_permission_frame();
        self.interrupt_review();
        if self.pending_secret.is_none() {
            self.pending_secret = Some(SecretModal::open(pending));
        } else {
            self.secret_backlog.push_back(pending);
        }
    }

    fn promote_secret_backlog(&mut self) {
        if self.pending_secret.is_none() {
            if let Some(next) = self.secret_backlog.pop_front() {
                self.pending_secret = Some(SecretModal::open(next));
            }
        }
    }

    /// T111: fold the broker's resolved event: clear the active prompt (and
    /// show the next queued request, if any) or drop a queued entry. Dropping
    /// the modal drops the typed value with it.
    pub fn resolve_secret_request(&mut self, resolved: &SecretRequestResolved) {
        let matches_active = self
            .pending_secret
            .as_ref()
            .is_some_and(|modal| modal.request_id == resolved.id);
        if matches_active {
            self.pending_secret = None;
            self.editing_secret = None;
            self.promote_secret_backlog();
            self.promote_question_backlog();
        } else if let Some(position) = self
            .secret_backlog
            .iter()
            .position(|pending| pending.id == resolved.id)
        {
            self.secret_backlog.remove(position);
        }
    }

    /// T111: clear every secret prompt/queue entry (cancel turn, session
    /// switch, TUI quit). The typed value is dropped with the modal.
    pub fn clear_secret_requests(&mut self) {
        self.pending_secret = None;
        self.editing_secret = None;
        self.secret_backlog.clear();
        if !self.cancelling {
            self.promote_question_backlog();
        }
    }

    /// T111: the host rejected a save (invalid value or store error). Keep the
    /// prompt and the typed value for an inline retry and show the clean error
    /// (never containing the value).
    pub fn secret_request_failed(&mut self, secret_request_id: Uuid, message: String) {
        if let Some(modal) = self.pending_secret.as_mut() {
            if modal.request_id == secret_request_id {
                modal.submitting = false;
                modal.error = Some(message);
                return;
            }
        }
        self.secret_request_lost(secret_request_id);
    }

    /// T111: the request was already resolved/cancelled elsewhere. Clear the
    /// stale prompt (or queued entry) so the UI cannot get stuck and warn.
    pub fn secret_request_lost(&mut self, secret_request_id: Uuid) {
        let matches_active = self
            .pending_secret
            .as_ref()
            .is_some_and(|modal| modal.request_id == secret_request_id);
        if matches_active {
            self.pending_secret = None;
            self.editing_secret = None;
            self.promote_secret_backlog();
            self.promote_question_backlog();
            self.push_notice(
                NoticeKind::Warning,
                "The secret request is no longer pending; the agent may have been cancelled.",
            );
        } else if let Some(position) = self
            .secret_backlog
            .iter()
            .position(|pending| pending.id == secret_request_id)
        {
            self.secret_backlog.remove(position);
        }
    }

    /// Close any popup/overlay and reset the idle double-tap state.
    pub fn close_overlay(&mut self) {
        if matches!(self.overlay, Overlay::Model { .. }) {
            self.model_menu.invalidate();
        }
        self.clear_overlay_state();
    }

    /// Ctrl+A opens a child form of the current picker. Its connection
    /// ticket binds both the reviewed destination and the return path.
    /// Every other way out of the picker revokes that ticket.
    pub(super) fn leave_picker_for_credentials(&mut self, ticket: Uuid) -> Option<Uuid> {
        let (session, model) = self.model_connection(ticket)?;
        if self.model_menu.effort.is_some() || self.selected_model() != Some(model) {
            return None;
        }
        self.clear_overlay_state();
        Some(session)
    }

    fn clear_overlay_state(&mut self) {
        self.exit_review = None;
        self.exit_frame = None;
        if matches!(self.overlay, Overlay::Palette(_)) {
            self.palette_pointer = Default::default();
        }
        self.stash.filter.reset();
        self.find_ask = None;
        if self.navigation_page.take().is_some() {
            self.picker_barrier = true;
        }
        self.paging_chats = false;
        self.help_filter = None;
        self.tab_link = None;
        self.tabs.action_frame = None;
        self.tabs.rename = None;
        self.tabs.picker = None;
        self.tab_lookup_ticket = None;
        self.lookup_screen = None;
        self.painted_delete = None;
        self.local_scope = None;
        self.saved_search = None;
        self.skill_menu = None;
        self.agent_menu = None;
        self.overlay = Overlay::None;
        self.reset_interrupt();
    }

    /// Clear the idle double-tap state.
    pub fn reset_interrupt(&mut self) {
        self.wheel = Default::default();
        self.leader_at = None;
        self.last_interrupt_at = None;
        self.quit_armed = false;
    }

    /// Move the selected row of the active popup/picker by `delta` rows,
    /// wrapping around the ends.
    pub fn move_overlay_selection(&mut self, delta: isize) {
        self.discard_archive_review();
        if let Overlay::Model { selected } = self.overlay {
            if self.model_menu.effort.is_some() {
                self.model_menu.interrupt_effort();
                return;
            }
            self.overlay = Overlay::Model {
                selected: wrap_index(selected, self.model_picker_entries().len(), delta),
            };
            self.model_menu.invalidate();
            return;
        }
        if let Overlay::Agent { selected } = self.overlay {
            if let Some(menu) = self.current_agent_menu() {
                self.position_agent(wrap_index(selected, menu.rows.len(), delta));
            }
            return;
        }
        let stashed = self.stash_len();
        match &mut self.overlay {
            Overlay::SavedDrafts(panel) => panel.step(delta),
            Overlay::Stash { selected, deleting } => {
                *selected = self.stash.filter.step(*selected, stashed, delta);
                *deleting = false;
                self.painted_delete = None;
                self.interrupt_drafts(None);
            }
            Overlay::Slash {
                selected, matches, ..
            } => {
                let len = matches.len();
                *selected = wrap_index(*selected, len, delta);
            }
            Overlay::Files {
                selected,
                matches,
                query,
                ..
            } => {
                let len = matches.len() + self.file_menu.workers.names().len();
                let first_move =
                    self.file_menu.directory && !query.is_empty() && !self.file_menu.navigated;
                *selected = if first_move && delta > 0 {
                    0
                } else {
                    wrap_index(*selected, len, delta)
                };
                self.file_menu.navigate(len > 0);
            }
            Overlay::Model { .. } => {}
            Overlay::Credentials(_) => {}
            Overlay::Settings(menu) => menu.navigate(delta),
            Overlay::Mcp(menu) => menu.select(wrap_index(menu.selected, menu.matches.len(), delta)),
            Overlay::McpPrompt(menu) => menu.step(delta),
            Overlay::Workspaces(menu) => {
                if menu.checkout.is_some() {
                    return;
                }
                self.tabs.picker = None;
                menu.invalidate();
                menu.selected = wrap_index(menu.selected, menu.matches.len(), delta);
            }
            Overlay::Queue(menu) => {
                menu.selected = wrap_index(menu.selected, menu.matches.len(), delta);
                menu.reset_selection();
            }
            Overlay::Jobs(menu) => menu.step(delta > 0, false),
            Overlay::Workers(menu) => menu.step(delta > 0, false),
            Overlay::Diff(menu) => menu.scroll(delta > 0, 1),
            Overlay::Handoffs(_)
            | Overlay::Approvals(_)
            | Overlay::Update(_)
            | Overlay::Aside(_)
            | Overlay::Goal(_)
            | Overlay::ChatCopy(_)
            | Overlay::DirectoryCopy(_)
            | Overlay::AttachmentReview(_)
            | Overlay::PendingSteers(_)
            | Overlay::TurnRedo(_) => {}
            Overlay::Media(menu) => {
                menu.select(wrap_index(menu.selected, menu.rows.len(), delta));
            }
            Overlay::Todos(menu) => menu.scroll(delta),
            Overlay::ToolOutput(menu) => menu.scroll(delta),
            Overlay::Overview(menu) => menu.scroll(delta),
            Overlay::Highlights(menu) => menu.scroll(delta),
            Overlay::UsageHistory(menu) => menu.scroll(delta),
            Overlay::Stats(menu) => menu.scroll(delta),
            Overlay::Debug(menu) => menu.scroll(delta),
            Overlay::Lineage(menu) => {
                menu.select(wrap_index(menu.selected, menu.rows.len(), delta))
            }
            Overlay::Diagnostics(menu) => {
                menu.select(wrap_index(menu.selected, menu.matches.len(), delta));
            }
            Overlay::Palette(menu) => {
                menu.selected = wrap_index(menu.selected, menu.rows.len(), delta);
            }
            Overlay::Tabs {
                selected,
                matches,
                painted,
                ..
            } => {
                self.tabs.picker = None;
                self.tabs.action_frame = None;
                *painted = None;
                *selected = wrap_index(*selected, matches.len(), delta);
            }
            Overlay::Sessions {
                selected, matches, ..
            } => {
                *selected = wrap_index(*selected, matches.len(), delta);
                self.invalidate_local_scope();
            }
            Overlay::Agent { .. } => {}
            Overlay::Skills {
                selected, matches, ..
            } => {
                if let Some(menu) = &mut self.skill_menu {
                    menu.invalidate();
                }
                *selected = wrap_index(*selected, matches.len(), delta);
            }
            Overlay::Navigation {
                selected,
                counts,
                occurrence,
                timeline,
                ..
            } => {
                if let Some(menu) = timeline {
                    if menu.review.is_some() {
                        return;
                    }
                    menu.invalidate_rows();
                }
                self.find_ask = None;
                // Flatten just the cursor arithmetic, not all matching text.
                if let Some(page) = &mut self.navigation_page {
                    page.reset();
                }
                let current = counts.iter().take(*selected).sum::<usize>() + *occurrence;
                let mut next = wrap_index(current, counts.iter().sum(), delta);
                for (row, &count) in counts.iter().enumerate() {
                    if next < count {
                        *selected = row;
                        *occurrence = next;
                        break;
                    }
                    next -= count;
                }
            }
            Overlay::Variants {
                choices, selected, ..
            } => *selected = wrap_index(*selected, choices.len(), delta),
            Overlay::Transcript { selected } => {
                *selected = wrap_index(*selected, super::display::Setting::ALL.len(), delta);
            }
            Overlay::Help
            | Overlay::None
            | Overlay::ConfirmExit
            | Overlay::Fast(_)
            | Overlay::Fork(_)
            | Overlay::Export(_)
            | Overlay::Excerpt(_) => {}
        }
    }

    pub(super) fn await_picker_frame(&mut self) {
        self.paging_chats = true;
        self.tabs.button_barrier = true;
    }

    /// Activate the selected row of the active overlay, returning the effects
    /// it triggers (running a command, switching model/session, inserting a
    /// completed file path).
    pub fn accept_overlay_selection(&mut self) -> Vec<Effect> {
        if self.paging_chats
            && matches!(
                self.overlay,
                Overlay::Tabs { .. } | Overlay::Sessions { .. } | Overlay::Workspaces(_)
            )
        {
            return Vec::new();
        }
        if matches!(self.overlay, Overlay::Palette(_)) {
            return self.accept_palette();
        }
        if matches!(self.overlay, Overlay::Queue(_)) {
            return self.queue_request(super::queue::QueueAction::Restore);
        }
        if let Overlay::Tabs {
            matches,
            selected,
            closed,
            painted,
            filter_rejected: false,
            ..
        } = &self.overlay
        {
            let Some(&id) = matches.get(*selected) else {
                return Vec::new();
            };
            if *closed {
                if *painted != Some(id) {
                    return Vec::new();
                }
                return self.tab_request(TabAction::Restore(id), false);
            }
            return self.tab_request(TabAction::Select(id), false);
        }
        if matches!(self.overlay, Overlay::Workspaces(_)) {
            return self.choose_workspace(false);
        }
        if let Overlay::Sessions {
            action,
            query,
            archived,
            ..
        } = &self.overlay
        {
            if !action.is_browse() {
                return Vec::new();
            }
            let Some(row) = self.selected_session_record() else {
                return Vec::new();
            };
            let id = row.id;
            if super::sessions::chat_literal_id(query).is_some_and(|target| {
                self.local_scope.is_none()
                    || id != target
                    || row.parent_id.is_some()
                    || archived.contains(&id)
            }) {
                return Vec::new();
            }
            if let Some(view) = &self.local_scope {
                if view.painted != Some(id)
                    || Some(view.session) != self.session_id
                    || !self.tab_idle()
                    || self.worker_parent.is_some()
                {
                    return vec![];
                }
                return vec![Effect::OpenScopedSession {
                    ticket: view.ticket,
                    id,
                }];
            }
            self.overlay = Overlay::None;
            return vec![Effect::LoadSession(id)];
        }
        if let Overlay::Skills {
            rows,
            matches,
            selected,
            ..
        } = &self.overlay
        {
            let Some(menu) = self.skill_menu.as_ref() else {
                return Vec::new();
            };
            if let Some(&index) = matches.get(*selected).filter(|&&i| i < rows.len()) {
                return vec![Effect::InsertSkill {
                    ticket: menu.ticket,
                    index,
                }];
            }
            return Vec::new();
        }
        let overlay = self.overlay.clone();
        match overlay {
            Overlay::Stash { selected, deleting } => {
                if !deleting && !self.paged_draft_waiting() && !self.draft_picker_blurred() {
                    self.picker_barrier |= self.memory_filter().active();
                    self.restore_stash(selected);
                }
                Vec::new()
            }
            Overlay::Slash {
                selected, matches, ..
            } => match matches.get(selected).copied() {
                Some(command_index) => self.select_slash_command(command_index),
                None => Vec::new(),
            },
            Overlay::Files {
                query,
                selected,
                matches,
                token_start,
            } => {
                let Some(file) = matches.get(selected) else {
                    return self.select_worker_mention();
                };
                self.select_workspace_file(&query, selected, token_start, &file.path, false)
            }
            Overlay::Model { .. } => {
                if !self.pointer_model_ready()
                    || self.model_menu.effort.is_some()
                    || self.model_menu.requested_effort().is_some()
                {
                    return Vec::new();
                }
                let Some(model) = self.selected_model().map(|model| model.id.clone()) else {
                    return Vec::new();
                };
                self.model_menu.pending = self.session_id.map(|session| (session, model.clone()));
                self.overlay = Overlay::None;
                vec![Effect::SwitchModel(model)]
            }
            Overlay::Sessions { .. }
            | Overlay::Skills { .. }
            | Overlay::Mcp(_)
            | Overlay::McpPrompt(_)
            | Overlay::Credentials(_)
            | Overlay::Workspaces(_)
            | Overlay::Queue(_)
            | Overlay::PendingSteers(_)
            | Overlay::TurnRedo(_)
            | Overlay::Media(_)
            | Overlay::Jobs(_)
            | Overlay::Workers(_)
            | Overlay::Diff(_)
            | Overlay::Handoffs(_)
            | Overlay::Approvals(_)
            | Overlay::Update(_)
            | Overlay::Aside(_)
            | Overlay::Goal(_)
            | Overlay::ChatCopy(_)
            | Overlay::DirectoryCopy(_)
            | Overlay::AttachmentReview(_)
            | Overlay::Diagnostics(_)
            | Overlay::Todos(_)
            | Overlay::ToolOutput(_)
            | Overlay::Overview(_)
            | Overlay::Highlights(_)
            | Overlay::UsageHistory(_)
            | Overlay::Stats(_)
            | Overlay::Lineage(_)
            | Overlay::Debug(_)
            | Overlay::Palette(_)
            | Overlay::Excerpt(_)
            | Overlay::Fork(_)
            | Overlay::Export(_)
            | Overlay::Tabs { .. } => Vec::new(),
            Overlay::Agent { .. } => self.accept_agent(),
            Overlay::Navigation {
                owner,
                prompts_only,
                query,
                filter_rejected,
                selected,
                matches,
                occurrence,
                ..
            } => {
                if owner != (self.session_id, self.transcript_epoch) {
                    self.close_overlay();
                } else if filter_rejected {
                    return Vec::new();
                } else if let Some(&index) = matches.get(selected) {
                    if self.awaiting_navigation_page() {
                        return Vec::new();
                    }
                    // Streaming or a new tool call can hide a former reply
                    // between the last frame and the key event.
                    let hits =
                        super::find::search(self, prompts_only, &query, self.transcript_width);
                    if let Some(hit) = hits
                        .iter()
                        .find(|hit| hit.index == index && occurrence < hit.count)
                    {
                        if !self.navigation_page_matches(hit, occurrence) {
                            self.invalidate_navigation_page();
                            return Vec::new();
                        }
                        self.jump_to_entry(index);
                        if !prompts_only && !query.trim().is_empty() {
                            self.find_focus =
                                super::find::Focus::capture(self, index, &query, occurrence);
                        }
                    } else {
                        super::find::Selection::new(&hits, None).apply(self);
                    }
                }
                Vec::new()
            }
            Overlay::Variants {
                model,
                choices,
                selected,
            } => {
                self.overlay = Overlay::None;
                if model != self.displayed_model() {
                    return Vec::new();
                }
                choices
                    .get(selected)
                    .copied()
                    .map_or_else(Vec::new, |effort| {
                        self.stage_variant(Effect::SetVariant(effort), false)
                    })
            }
            Overlay::Transcript { selected } => {
                if let Some(&setting) = super::display::Setting::ALL.get(selected) {
                    self.change_view(setting, false);
                }
                Vec::new()
            }
            Overlay::Help
            | Overlay::None
            | Overlay::ConfirmExit
            | Overlay::Settings(_)
            | Overlay::SavedDrafts(_)
            | Overlay::Fast(_) => Vec::new(),
        }
    }

    pub(super) fn clear_variant_request(&mut self) {
        self.variant_request = None;
        self.compaction_request = None;
        self.rename_request = None;
    }

    pub(super) fn stage_variant(&mut self, effect: Effect, typed: bool) -> Vec<Effect> {
        if typed
            && (self.composer.cursor() != self.composer.chars().len()
                || self.composer.has_recall_draft()
                || self.composer.chars().iter().any(|ch| ch.is_control()))
        {
            self.push_notice(
                NoticeKind::Warning,
                "Draft kept. Use Ctrl+P to choose reasoning effort.",
            );
            return Vec::new();
        }
        self.variant_request = Some(Box::new(VariantRequest {
            effect: effect.clone(),
            session: self.session_id,
            agent: self.active_agent.clone(),
            model: self.displayed_model().to_owned(),
            mode: self.mode,
            workspace: self.workspace_root.clone(),
            command: typed.then(|| self.composer.text()),
        }));
        vec![effect]
    }

    // Return whether the host may consume an unchanged typed command.
    pub(super) fn take_variant(&mut self, effect: &Effect) -> Option<bool> {
        let request = self.variant_request.take()?;
        if &request.effect != effect
            || request.session != self.session_id
            || request.agent != self.active_agent
            || request.model != self.displayed_model()
            || request.mode != self.mode
            || request.workspace != self.workspace_root
            || request.command.as_ref().is_some_and(|text| {
                text != &self.composer.text()
                    || self.composer.cursor() != self.composer.chars().len()
                    || self.composer.has_recall_draft()
            })
        {
            return None;
        }
        Some(request.command.is_some())
    }

    /// Execute (or load the template of) one slash command by palette index.
    pub fn select_slash_command(&mut self, command_index: usize) -> Vec<Effect> {
        let Some(command) = self.commands.get(command_index).cloned() else {
            return Vec::new();
        };
        self.overlay = Overlay::None;
        if self.worker_parent.is_some()
            && !matches!(
                command.kind,
                SlashCommandKind::Builtin(
                    BuiltinCommand::Clear
                        | BuiltinCommand::Sessions
                        | BuiltinCommand::Tabs
                        | BuiltinCommand::Media
                        | BuiltinCommand::Diagnostics
                        | BuiltinCommand::Todos
                        | BuiltinCommand::Highlights
                        | BuiltinCommand::Stats
                        | BuiltinCommand::Debug
                        | BuiltinCommand::Timeline
                        | BuiltinCommand::Find
                        | BuiltinCommand::Parent
                        | BuiltinCommand::Child
                        | BuiltinCommand::View
                        | BuiltinCommand::Help
                        | BuiltinCommand::Exit
                        | BuiltinCommand::Status
                        | BuiltinCommand::Copy
                )
            )
        {
            self.worker_notice();
            return Vec::new();
        }
        match command.kind {
            SlashCommandKind::Builtin(builtin) => {
                if !matches!(
                    builtin,
                    BuiltinCommand::Fork
                        | BuiltinCommand::Compact
                        | BuiltinCommand::Rename
                        | BuiltinCommand::Context
                        | BuiltinCommand::Init
                        | BuiltinCommand::Review
                        | BuiltinCommand::Export
                        | BuiltinCommand::Editor
                        | BuiltinCommand::View
                        | BuiltinCommand::Open
                        | BuiltinCommand::Worktrees
                        | BuiltinCommand::Mcps
                        | BuiltinCommand::Connect
                        | BuiltinCommand::Secret
                        | BuiltinCommand::Move
                        | BuiltinCommand::Reload
                        | BuiltinCommand::Fast
                        | BuiltinCommand::Tabs
                        | BuiltinCommand::Queue
                        | BuiltinCommand::Jobs
                        | BuiltinCommand::Terminal
                        | BuiltinCommand::Workers
                        | BuiltinCommand::Diff
                        | BuiltinCommand::Handoffs
                        | BuiltinCommand::Approvals
                        | BuiltinCommand::Update
                        | BuiltinCommand::PasteImage
                        | BuiltinCommand::Aside
                        | BuiltinCommand::Goal
                        | BuiltinCommand::Media
                        | BuiltinCommand::Diagnostics
                        | BuiltinCommand::Todos
                        | BuiltinCommand::Highlights
                        | BuiltinCommand::Stats
                        | BuiltinCommand::Debug
                        | BuiltinCommand::Lineage
                        | BuiltinCommand::Exit
                ) {
                    self.composer.clear();
                }
                match builtin {
                    BuiltinCommand::Init => self.prepare_init(false),
                    BuiltinCommand::Review => self.prepare_git_review(false),
                    BuiltinCommand::Fork => {
                        self.typed_fork().unwrap_or_else(|| self.submit_fork(None))
                    }
                    BuiltinCommand::Find | BuiltinCommand::Timeline => {
                        self.open_navigation(builtin == BuiltinCommand::Timeline, "");
                        Vec::new()
                    }
                    BuiltinCommand::Parent => self.open_relative(RelativeSession::Parent),
                    BuiltinCommand::Child => self.open_relative(RelativeSession::FirstChild),
                    BuiltinCommand::View => {
                        if self
                            .composer
                            .text()
                            .strip_prefix('/')
                            .is_some_and(|verb| self.theme_alias(verb))
                        {
                            self.typed_themes("");
                        } else if self.composer.has_recall_draft()
                            || self.composer.cursor() != self.composer.chars().len()
                            || self.composer.chars().iter().any(|ch| ch.is_control())
                        {
                            self.push_notice(
                                NoticeKind::Warning,
                                "Press F3 to view settings without changing your draft.",
                            );
                            self.refresh_completion_overlay();
                        } else {
                            self.composer.clear();
                            self.open_view();
                        }
                        Vec::new()
                    }
                    BuiltinCommand::Open => self.workspace_command(
                        Some(super::workspace::WorkspaceList::Projects),
                        String::new(),
                        true,
                    ),
                    BuiltinCommand::Mcps => self.request_mcp("", true),
                    BuiltinCommand::Connect | BuiltinCommand::Secret => {
                        self.request_credentials(builtin, true)
                    }
                    BuiltinCommand::Move => self.workspace_command(
                        Some(super::workspace::WorkspaceList::Move),
                        String::new(),
                        true,
                    ),
                    BuiltinCommand::Worktrees => self.workspace_command(
                        Some(super::workspace::WorkspaceList::Worktrees),
                        String::new(),
                        true,
                    ),
                    BuiltinCommand::Reload => self.workspace_command(None, String::new(), true),
                    BuiltinCommand::Fast => self.review_fast(true),
                    BuiltinCommand::Tabs => self.tab_command(""),
                    BuiltinCommand::Queue => {
                        self.queue_request(super::queue::QueueAction::Inspect { slash: true })
                    }
                    BuiltinCommand::Media => self.request_media(true),
                    BuiltinCommand::Jobs => self.request_jobs(true),
                    BuiltinCommand::Terminal => {
                        self.prepare_direct_choice("/terminal", super::terminal_commands::DIRECT);
                        Vec::new()
                    }
                    BuiltinCommand::Workers => self.request_workers(true),
                    BuiltinCommand::Diff => self.request_diff(true),
                    BuiltinCommand::Handoffs => self.request_handoffs(true),
                    BuiltinCommand::Approvals => {
                        self.prepare_direct_choice("/approvals", super::app::approvals::DIRECT);
                        Vec::new()
                    }
                    BuiltinCommand::Update => {
                        self.prepare_direct_choice("/update", super::app::update::DIRECT);
                        Vec::new()
                    }
                    BuiltinCommand::Aside => self.request_aside(true),
                    BuiltinCommand::Goal => self.request_goal(true),
                    BuiltinCommand::Export => self.request_export(true),
                    BuiltinCommand::Todos => {
                        self.open_todos(true);
                        Vec::new()
                    }
                    BuiltinCommand::Diagnostics => {
                        self.open_diagnostics("", true);
                        Vec::new()
                    }
                    BuiltinCommand::Help => {
                        self.open_help();
                        Vec::new()
                    }
                    BuiltinCommand::Status => vec![Effect::ShowStatus],
                    BuiltinCommand::Highlights => {
                        self.open_highlights(true);
                        Vec::new()
                    }
                    BuiltinCommand::Stats => self.open_stats("", true),
                    BuiltinCommand::Debug => self.open_debug("", true),
                    BuiltinCommand::Lineage => self.request_lineage(true),
                    BuiltinCommand::Copy => {
                        self.prepare_copy();
                        Vec::new()
                    }
                    BuiltinCommand::Variants => vec![Effect::OpenVariants],
                    BuiltinCommand::Skills => vec![Effect::OpenSkills(String::new())],
                    BuiltinCommand::Editor => self.request_editor(true),
                    BuiltinCommand::Exit => {
                        // Picking a suggestion can prepare the verb, but only
                        // literal Enter can open its confirmation.
                        if self.typed_exit() {
                            self.composer.set_text("/exit");
                            self.remember_exit_input();
                            self.picker_barrier = true;
                            self.refresh_completion_overlay();
                        } else {
                            self.refuse_exit();
                        }
                        Vec::new()
                    }
                    BuiltinCommand::PasteImage => {
                        // Completion (including Tab and fuzzy matches) only
                        // prepares the command. It never reads the clipboard.
                        self.prepare_image_command(false);
                        Vec::new()
                    }
                    BuiltinCommand::Cd => {
                        self.composer.set_text("/cd ");
                        self.mark_directory_command(false);
                        self.refresh_completion_overlay();
                        self.suppress_repeat = true;
                        Vec::new()
                    }
                    BuiltinCommand::Reference => {
                        self.prepare_reference();
                        Vec::new()
                    }
                    BuiltinCommand::Attach => {
                        self.prepare_attachment();
                        Vec::new()
                    }
                    BuiltinCommand::Context => {
                        self.prepare_context_command();
                        Vec::new()
                    }
                    BuiltinCommand::Rename => self.request_active_rename(true),
                    BuiltinCommand::Detach => {
                        self.composer.set_text(&format!("/{} ", builtin.name()));
                        Vec::new()
                    }
                    BuiltinCommand::Plan => self.set_mode(AgentMode::Plan),
                    BuiltinCommand::Build => self.set_mode(AgentMode::Build),
                    BuiltinCommand::Compact => {
                        if self.busy {
                            self.push_notice(
                                NoticeKind::Warning,
                                "Cannot compact while a turn is running",
                            );
                            Vec::new()
                        } else {
                            vec![self
                                .request_compaction(CompactionIntent::Slash(self.stash_stamp()))]
                        }
                    }
                    BuiltinCommand::Undo => {
                        if self.busy {
                            self.push_notice(
                                NoticeKind::Warning,
                                "Cannot undo while a turn is running",
                            );
                            Vec::new()
                        } else {
                            vec![Effect::Undo]
                        }
                    }
                    BuiltinCommand::Redo => {
                        if self.busy {
                            self.push_notice(
                                NoticeKind::Warning,
                                "Cannot redo while a turn is running",
                            );
                            Vec::new()
                        } else {
                            vec![Effect::Redo]
                        }
                    }
                    BuiltinCommand::Clear => vec![Effect::NewSession],
                    BuiltinCommand::Model => {
                        self.open_models();
                        Vec::new()
                    }
                    BuiltinCommand::Sessions => vec![Effect::OpenSessions],
                    BuiltinCommand::Agent => {
                        self.open_agents();
                        Vec::new()
                    }
                }
            }
            SlashCommandKind::McpPrompt(binding) => {
                self.insert_mcp_prompt(binding, false);
                vec![]
            }
            SlashCommandKind::Custom => {
                if self.has_files() {
                    self.warn_files_with_command();
                    return Vec::new();
                }
                if let Some(template) = command.template {
                    if super::terminal_commands::command(&template) {
                        self.push_notice(NoticeKind::Warning, super::terminal_commands::DIRECT);
                        return Vec::new();
                    }
                    self.composer.set_text(&template);
                    self.refresh_completion_overlay();
                }
                Vec::new()
            }
        }
    }

    /// Preserve the draft, including the original cursor, until a successful
    /// edit. Do not surface the prompt text in an effect or error notice.
    pub(super) fn request_editor(&mut self, slash: bool) -> Vec<Effect> {
        if self.worker_parent.is_some() {
            self.worker_notice();
        } else if self.busy || self.cancelling {
            self.push_notice(
                NoticeKind::Warning,
                "Wait for the current turn before opening an editor.",
            );
        } else if self.composer.has_recall_draft() {
            self.push_notice(
                NoticeKind::Warning,
                "Return to your draft before editing. Use Ctrl+P → Return to draft.",
            );
        } else if self.stash_available() && !self.overlay.is_modal() {
            self.close_overlay();
            self.suppress_repeat = true;
            return vec![Effect::Terminal(TerminalAction::Editor { slash })];
        }
        Vec::new()
    }

    /// Recompute the slash / `@file` completion popup from composer text.
    ///
    /// Modal overlays (model picker, session switcher, help) are preserved.
    /// Called after every composer edit or cursor move.
    pub fn refresh_completion_overlay(&mut self) {
        if self.overlay.is_modal() || self.discard_inline_credentials() {
            return;
        }
        let folder = self.file_menu.folder.take();
        self.file_menu.reset();
        // Undo can return to a recalled literal. A cursor move or undo
        // must not turn its text into a command or start a file search.
        if self.composer.history_pos.is_some() {
            self.overlay = Overlay::None;
            return;
        }
        let mcp = self.pin_mcp_draft();
        let chars = self.composer.chars();
        // Prompt arguments never initiate a file lookup.
        let prompt = chars.first() == Some(&'/')
            && ["/init", "/review", "/export"].into_iter().any(|verb| {
                chars.get(verb.len()).is_some_and(|c| c.is_whitespace())
                    && chars[..verb.len()]
                        .iter()
                        .zip(verb.chars())
                        .all(|(a, b)| a.eq_ignore_ascii_case(&b))
                    && self.native_prompt_command(verb).is_some()
            });
        if self.composer.selection().is_some()
            || prompt
            || mcp && chars.iter().any(|c| c.is_whitespace())
        {
            self.overlay = Overlay::None;
            return;
        }
        if let Some((query, matches)) = self.slash_query() {
            self.overlay = Overlay::Slash {
                query,
                selected: 0,
                matches,
            };
            return;
        }
        if let Some((token_start, query, matches)) = self.file_query(folder.as_ref()) {
            self.file_menu.folder =
                folder.filter(|(start, path)| *start == token_start && query.starts_with(path));
            self.overlay = Overlay::Files {
                query,
                selected: 0,
                matches,
                token_start,
            };
            return;
        }
        if let Some((token_start, query)) = self.directory_query() {
            self.file_menu.directory = true;
            self.overlay = Overlay::Files {
                token_start,
                query,
                matches: Vec::new(),
                selected: 0,
            };
            return;
        }
        self.overlay = Overlay::None;
    }

    fn slash_query(&self) -> Option<(String, Vec<usize>)> {
        let chars = self.composer.chars();
        let cursor = self.composer.cursor().min(chars.len());
        if cursor == 0 || chars.first() != Some(&'/') {
            return None;
        }
        let prefix = &chars[..cursor];
        if prefix.iter().any(|ch| ch.is_whitespace()) {
            return None;
        }
        let query: String = prefix[1..].iter().collect();
        let lookup = self.local_alias(&query).unwrap_or(&query);
        let matches = filter_slash_by(&self.commands, lookup, |command| {
            self.command_description(command, None)
        });
        Some((query, matches))
    }

    fn file_query(
        &self,
        folder: Option<&(usize, String)>,
    ) -> Option<(usize, String, Vec<FileMatch>)> {
        let chars = self.composer.chars();
        let cursor = self.composer.cursor().min(chars.len());
        if cursor == 0 {
            return None;
        }
        let mut start = cursor;
        while start > 0 && !chars[start - 1].is_whitespace() {
            start -= 1;
        }
        // A Tab-expanded folder may contain spaces. Continue that exact
        // token while the prefix is intact, never a different pasted path.
        if let Some((index, path)) = folder {
            if let Some(token) = chars.get(*index..cursor) {
                let len = 1 + path.chars().count();
                if token.first() == Some(&'@')
                    && token.len() >= len
                    && token[1..len].iter().copied().eq(path.chars())
                    && !token[len..].iter().any(|ch| ch.is_whitespace())
                {
                    start = *index;
                }
            }
        }
        if start >= cursor || chars.get(start) != Some(&'@') {
            return None;
        }
        // A selected name such as "docs/notes @review" is already a
        // complete file. Moving over its separator is not another lookup.
        if self.composer.at_file_end() {
            return None;
        }
        // The caret may be anywhere inside a complete session token.
        // Never issue a workspace search for the ID when moving through it.
        let tail = &chars[start..];
        if tail.len() >= super::tabs::MENTION_LEN && tail.get(1) == Some(&'s') {
            let prefix: String = tail.iter().take(super::tabs::MENTION_LEN + 1).collect();
            if super::tabs::mention_at(&prefix).is_some() {
                return None;
            }
        }
        // A very long pasted mention must still intercept Enter, without
        // multiplying its length by every cached fuzzy-match candidate.
        if cursor - start - 1 > super::file_search::MAX_QUERY {
            return Some((start, String::new(), Vec::new()));
        }
        let query: String = chars[start + 1..cursor].iter().collect();
        #[cfg(windows)]
        let query = query.replace('\\', "/");
        let prefix = folder
            .filter(|(index, path)| *index == start && query.starts_with(path))
            .map(|(_, path)| path.as_str());
        let matches = super::file_search::rank(&self.workspace_files, &query, prefix);
        Some((start, query, matches))
    }
}

fn wrap_index(selected: usize, len: usize, delta: isize) -> usize {
    if len == 0 {
        return 0;
    }
    let current = selected.min(len - 1);
    if delta < 0 {
        let steps = delta.unsigned_abs();
        (current + len - (steps % len)) % len
    } else {
        let steps = usize::try_from(delta).unwrap_or(0);
        (current + steps % len) % len
    }
}

fn push_or_append_text(transcript: &mut Vec<TranscriptEntry>, message_id: Uuid, delta: &str) {
    if let Some(TranscriptEntry::Assistant {
        message_id: existing_id,
        text,
    }) = transcript.last_mut()
    {
        if *existing_id == message_id {
            text.push_str(delta);
            return;
        }
    }
    transcript.push(TranscriptEntry::Assistant {
        message_id,
        text: delta.to_owned(),
    });
}

fn push_or_append_reasoning(transcript: &mut Vec<TranscriptEntry>, message_id: Uuid, delta: &str) {
    if let Some(TranscriptEntry::Reasoning {
        message_id: existing_id,
        text,
    }) = transcript.last_mut()
    {
        if *existing_id == message_id {
            text.push_str(delta);
            return;
        }
    }
    transcript.push(TranscriptEntry::Reasoning {
        message_id,
        text: delta.to_owned(),
    });
}

fn event_session(event: &AgentEvent) -> Option<Uuid> {
    match event {
        AgentEvent::SessionCreated { session_id, .. }
        | AgentEvent::SessionHandoff { session_id, .. }
        | AgentEvent::ExternalPrompt { session_id, .. }
        | AgentEvent::SessionUpdated { session_id, .. }
        | AgentEvent::TextDelta { session_id, .. }
        | AgentEvent::ReasoningDelta { session_id, .. }
        | AgentEvent::ToolCallStarted { session_id, .. }
        | AgentEvent::ToolCallProgress { session_id, .. }
        | AgentEvent::ToolCallCompleted { session_id, .. }
        | AgentEvent::DiagnosticsUpdated { session_id, .. }
        | AgentEvent::ContextCompacted { session_id, .. }
        | AgentEvent::TodoListUpdated { session_id, .. }
        | AgentEvent::SteerInjected { session_id, .. }
        | AgentEvent::ToolInputProgress { session_id, .. }
        | AgentEvent::ProviderRetry { session_id, .. }
        | AgentEvent::ContextEstimated { session_id, .. }
        | AgentEvent::StepFinished { session_id, .. }
        | AgentEvent::BackgroundWait { session_id, .. }
        | AgentEvent::TurnFinished { session_id, .. } => Some(*session_id),
        AgentEvent::PermissionRequested { request } => Some(request.session_id),
        AgentEvent::PermissionResolved { .. } => None,
        AgentEvent::Error { session_id, .. } => *session_id,
    }
}

/// The reported delay is the scheduled backoff, not a live countdown.
pub(crate) fn retry_label(attempt: u32, ms: u64, status: Option<u16>) -> String {
    let reason = status.map_or_else(|| "network".to_owned(), |code| format!("HTTP {code}"));
    let wait = match ms {
        0 => String::new(),
        1..=999 => format!(" after {ms} ms"),
        _ => format!(" after {:.1} s", ms as f64 / 1000.0),
    };
    format!("Retry {attempt}{wait} · {reason}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencode_core::permission::PermissionAction;

    #[test]
    fn provisional_tool_input_stays_scoped_transient_and_independent_of_usage() {
        let session = Uuid::new_v4();
        let mut state = state_for(session);
        let message = Uuid::new_v4();
        let other = Uuid::new_v4();
        let event =
            |session_id, message_id, pending_calls, argument_bytes| AgentEvent::ToolInputProgress {
                session_id,
                message_id,
                pending_calls,
                argument_bytes,
            };
        let current = event(session, message, 1, 0);
        state.apply_event(&current);
        assert!(state.tool_input.is_none());
        state.busy = true;
        state.restored_rows.insert(other);
        for bad in [
            event(session, Uuid::nil(), 2, 3),
            event(other, message, 2, 3),
            event(session, other, 1, 500),
        ] {
            state.apply_event(&bad);
            assert!(state.tool_input.is_none());
        }
        let count = state.transcript.len();
        let tokens = state.tokens;
        state.retrying = Some("Retry".to_owned());
        state.apply_event(&current);
        assert!(state.retrying.is_none());
        assert_eq!(
            state.tool_input,
            Some((message, "Preparing tool call".to_owned()))
        );
        state.apply_event(&event(session, message, 2, 3072));
        state.apply_event(&event(session, Uuid::new_v4(), 1, 4096));
        state.apply_event(&event(session, Uuid::new_v4(), 0, 0));
        assert_eq!(
            state.tool_input,
            Some((message, "Preparing 2 tool calls · 3 KiB".to_owned()))
        );
        state.apply_event(&event(session, message, 0, 0));
        assert!(state.tool_input.is_none());
        assert_eq!(state.transcript.len(), count);
        assert_eq!(state.tokens, tokens);
        state.cancelling = true;
        state.apply_event(&current);
        assert!(state.tool_input.is_none());
        state.cancelling = false;
        state.apply_event(&current);
        state.apply_event(&AgentEvent::ProviderRetry {
            session_id: session,
            message_id: message,
            attempt: 1,
            delay_ms: 0,
            status: None,
        });
        assert!(state.tool_input.is_none());
        state.apply_event(&current);
        state.apply_event(&AgentEvent::StepFinished {
            session_id: session,
            message_id: message,
            model_id: state.model_id.clone(),
            step: 1,
            usage: Default::default(),
            cost_usd: 0.0,
        });
        state.apply_event(&current);
        assert!(state.tool_input.is_none());
        state.apply_event(&event(session, Uuid::new_v4(), 1, 35));
        assert!(state.tool_input.is_some());
        state.finish_turn_with_error("stream failed");
        assert!(state.tool_input.is_none());
    }

    #[test]
    fn retry_receipt_accepts_early_attempts_only_until_the_owned_step_begins_streaming() {
        let session = Uuid::new_v4();
        let mut state = state_for(session);
        state.busy = true;
        let step = Uuid::new_v4();
        let next = Uuid::new_v4();
        let retry = |message_id, attempt| AgentEvent::ProviderRetry {
            session_id: session,
            message_id,
            attempt,
            delay_ms: 50,
            status: Some(503),
        };
        state.apply_event(&retry(step, 1));
        assert_eq!(
            state.retrying.as_deref(),
            Some("Retry 1 after 50 ms · HTTP 503")
        );
        state.apply_event(&retry(next, 2));
        assert_eq!(
            state.retrying.as_deref(),
            Some("Retry 1 after 50 ms · HTTP 503")
        );
        state.apply_event(&retry(step, 2));
        assert_eq!(
            state.retrying.as_deref(),
            Some("Retry 2 after 50 ms · HTTP 503")
        );
        state.apply_event(&AgentEvent::ReasoningDelta {
            session_id: session,
            message_id: step,
            delta: "thinking".into(),
        });
        state.apply_event(&retry(step, 3));
        assert!(state.retrying.is_none());
        state.apply_event(&AgentEvent::TextDelta {
            session_id: session,
            message_id: step,
            delta: "first reply".into(),
        });
        state.apply_event(&retry(next, 1));
        assert!(state.retrying.is_none());
        state.apply_event(&AgentEvent::StepFinished {
            session_id: session,
            message_id: step,
            step: 1,
            model_id: "test".into(),
            usage: Default::default(),
            cost_usd: 0.0,
        });
        state.apply_event(&retry(next, 1));
        assert!(state.retrying.is_some());
        state.apply_event(&AgentEvent::ContextEstimated {
            session_id: session,
            message_id: next,
            estimate: opencode_core::agent::ContextEstimate {
                conversation: 12,
                ..Default::default()
            },
        });
        for stale in [next, step, Uuid::new_v4()] {
            state.apply_event(&retry(stale, 2));
            assert!(state.retrying.is_none());
        }
        assert_eq!(state.tokens.steps, 1);
        state.cancelling = true;
        state.apply_event(&retry(next, 3));
        assert!(state.retrying.is_none());
        state.finish_turn_with_error("cancelled");
        state.busy = true;
        state.cancelling = false;
        state.apply_event(&retry(Uuid::new_v4(), 1));
        assert!(state.retrying.is_some());
    }

    #[test]
    fn retries_only_update_a_busy_foreground_session_until_work_resumes() {
        let session = Uuid::new_v4();
        let mut state = state_for(session);
        let id = Uuid::new_v4();
        let event = |session_id| AgentEvent::ProviderRetry {
            session_id,
            message_id: id,
            attempt: 2,
            delay_ms: 1550,
            status: Some(503),
        };
        state.apply_event(&event(session));
        assert!(state.retrying.is_none());
        state.busy = true;
        state.apply_event(&event(Uuid::new_v4()));
        assert!(state.retrying.is_none());
        state.apply_event(&event(session));
        assert_eq!(
            state.retrying.as_deref(),
            Some("Retry 2 after 1.6 s · HTTP 503")
        );
        let count = state.transcript.len();
        state.apply_event(&AgentEvent::TextDelta {
            session_id: session,
            message_id: id,
            delta: "ok".into(),
        });
        assert!(state.retrying.is_none());
        assert_eq!(state.transcript.len(), count + 1);
        state.apply_event(&event(session));
        state.apply_event(&AgentEvent::TurnFinished {
            session_id: session,
            steps: 1,
            reason: TurnStopReason::Cancelled,
        });
        assert!(state.retrying.is_none());
        assert_eq!(retry_label(1, 0, None), "Retry 1 · network");
        assert_eq!(
            retry_label(3, 320, Some(429)),
            "Retry 3 after 320 ms · HTTP 429"
        );
    }

    fn state_for(session: Uuid) -> AppState {
        let mut state = AppState::new("/tmp/demo-workspace").with_model("test-model");
        state.session_id = Some(session);
        state
    }

    #[test]
    fn text_delta_streaming_appends_to_one_assistant_entry() {
        let session = Uuid::new_v4();
        let message = Uuid::new_v4();
        let mut state = state_for(session);
        state.apply_event(&AgentEvent::TextDelta {
            session_id: session,
            message_id: message,
            delta: "Hello".to_owned(),
        });
        state.apply_event(&AgentEvent::TextDelta {
            session_id: session,
            message_id: message,
            delta: ", world".to_owned(),
        });
        assert_eq!(state.transcript.len(), 1);
        match &state.transcript[0] {
            TranscriptEntry::Assistant { text, .. } => assert_eq!(text, "Hello, world"),
            other => panic!("expected assistant entry, got {other:?}"),
        }
    }

    #[test]
    fn reasoning_then_text_produces_separate_ordered_entries() {
        let session = Uuid::new_v4();
        let message = Uuid::new_v4();
        let mut state = state_for(session);
        state.apply_event(&AgentEvent::ReasoningDelta {
            session_id: session,
            message_id: message,
            delta: "thinking".to_owned(),
        });
        state.apply_event(&AgentEvent::TextDelta {
            session_id: session,
            message_id: message,
            delta: "answer".to_owned(),
        });
        state.apply_event(&AgentEvent::TextDelta {
            session_id: session,
            message_id: message,
            delta: "!".to_owned(),
        });
        assert_eq!(state.transcript.len(), 2);
        assert!(
            matches!(&state.transcript[0], TranscriptEntry::Reasoning { text, .. } if text == "thinking")
        );
        assert!(
            matches!(&state.transcript[1], TranscriptEntry::Assistant { text, .. } if text == "answer!")
        );
    }

    #[test]
    fn tool_events_build_and_update_a_tool_card() {
        let session = Uuid::new_v4();
        let mut state = state_for(session);
        state.apply_event(&AgentEvent::ToolCallStarted {
            session_id: session,
            message_id: Uuid::new_v4(),
            call_id: "call-1".to_owned(),
            name: "edit".to_owned(),
            arguments: serde_json::json!({"path": "greeting.txt"}),
        });
        assert_eq!(state.tool_count(), 1);
        let card = state.tool_card(0).expect("card");
        assert_eq!(card.status, ToolStatus::Running);
        assert!(!card.expanded);

        state.apply_event(&AgentEvent::ToolCallProgress {
            session_id: session,
            call_id: "call-1".to_owned(),
            delta: "working".to_owned(),
        });
        state.apply_event(&AgentEvent::ToolCallProgress {
            session_id: session,
            call_id: "call-1".to_owned(),
            delta: "…".to_owned(),
        });
        let card = state.tool_card(0).expect("card");
        assert_eq!(card.progress, "working…");

        state.apply_event(&AgentEvent::ToolCallCompleted {
            session_id: session,
            message_id: Uuid::new_v4(),
            call_id: "call-1".to_owned(),
            name: "edit".to_owned(),
            output: "updated greeting.txt".to_owned(),
            is_error: false,
            cancelled: false,
            exit_code: None,
            truncated: false,
            diff: Some("@@ -1 +1 @@\n-old\n+new".to_owned()),
            images: Vec::new(),
        });
        let card = state.tool_card(0).expect("card");
        assert_eq!(card.status, ToolStatus::Completed);
        assert!(card.expanded, "diff cards expand by default");
        assert_eq!(card.output, "updated greeting.txt");
        assert!(card.diff.is_some());
        assert!(card.duration_ms.is_some());
    }

    #[test]
    fn failed_tool_card_expands_and_marks_error() {
        let session = Uuid::new_v4();
        let mut state = state_for(session);
        state.apply_event(&AgentEvent::ToolCallStarted {
            session_id: session,
            message_id: Uuid::new_v4(),
            call_id: "c".to_owned(),
            name: "bash".to_owned(),
            arguments: serde_json::json!({"command": "false"}),
        });
        state.apply_event(&AgentEvent::ToolCallCompleted {
            session_id: session,
            message_id: Uuid::new_v4(),
            call_id: "c".to_owned(),
            name: "bash".to_owned(),
            output: "exit status 1".to_owned(),
            is_error: true,
            cancelled: false,
            exit_code: None,
            truncated: false,
            diff: None,
            images: Vec::new(),
        });
        let card = state.tool_card(0).expect("card");
        assert_eq!(card.status, ToolStatus::Error);
        assert!(card.is_error);
        assert!(card.expanded);
    }

    #[test]
    fn step_finished_accumulates_usage_and_cost() {
        let session = Uuid::new_v4();
        let mut state = state_for(session);
        state.apply_event(&AgentEvent::StepFinished {
            session_id: session,
            message_id: Uuid::new_v4(),
            step: 1,
            model_id: "test-model".to_owned(),
            usage: TokenUsage {
                input_tokens: 100,
                output_tokens: 20,
                cache_read_tokens: 5,
                cache_write_tokens: 3,
            },
            cost_usd: 0.0042,
        });
        state.apply_event(&AgentEvent::StepFinished {
            session_id: session,
            message_id: Uuid::new_v4(),
            step: 2,
            model_id: "test-model".to_owned(),
            usage: TokenUsage {
                input_tokens: 40,
                output_tokens: 10,
                ..TokenUsage::default()
            },
            cost_usd: 0.001,
        });
        assert_eq!(state.tokens.input_tokens, 140);
        assert_eq!(state.tokens.output_tokens, 30);
        assert_eq!(state.tokens.cache_read_tokens, 5);
        assert_eq!(state.tokens.cache_write_tokens, 3);
        assert_eq!(state.tokens.tokens(), 170);
        assert!((state.tokens.cost_usd - 0.0052).abs() < 1e-12);
        assert_eq!(format_tokens(state.tokens.tokens()), "170");
    }

    #[test]
    fn turn_finished_ends_busy_and_records_reason() {
        let session = Uuid::new_v4();
        let mut state = state_for(session);
        state.busy = true;
        state.apply_event(&AgentEvent::TurnFinished {
            session_id: session,
            steps: 2,
            reason: TurnStopReason::Completed,
        });
        assert!(!state.busy);
        assert!(!state.cancelling);
        assert_eq!(state.last_stop, Some(TurnStopReason::Completed));
        assert!(state.transcript.iter().any(|entry| matches!(
            entry,
            TranscriptEntry::Notice {
                kind: NoticeKind::Success,
                ..
            }
        )));
    }

    #[test]
    fn events_from_another_session_are_ignored() {
        let session = Uuid::new_v4();
        let other = Uuid::new_v4();
        let mut state = state_for(session);
        state.apply_event(&AgentEvent::TextDelta {
            session_id: other,
            message_id: Uuid::new_v4(),
            delta: "leak".to_owned(),
        });
        state.apply_event(&AgentEvent::TurnFinished {
            session_id: other,
            steps: 1,
            reason: TurnStopReason::Error,
        });
        assert!(state.transcript.is_empty());
        assert_eq!(state.last_stop, None);
    }

    #[test]
    fn permission_requested_and_resolved_drive_the_modal_queue() {
        let session = Uuid::new_v4();
        let mut state = state_for(session);
        let first = PermissionRequest {
            id: Uuid::new_v4(),
            session_id: session,
            action: PermissionAction::Edit,
            target: "greeting.txt".to_owned(),
            description: Some("write the file".to_owned()),
        };
        let second = PermissionRequest {
            id: Uuid::new_v4(),
            session_id: session,
            action: PermissionAction::Shell,
            target: "cargo test".to_owned(),
            description: None,
        };
        state.apply_event(&AgentEvent::PermissionRequested {
            request: first.clone(),
        });
        state.apply_event(&AgentEvent::PermissionRequested {
            request: second.clone(),
        });
        assert_eq!(
            state
                .pending_permission
                .as_ref()
                .map(|modal| modal.request.id),
            Some(first.id)
        );
        assert_eq!(state.permission_backlog.len(), 1);
        state.apply_event(&AgentEvent::PermissionResolved {
            request_id: first.id,
            decision: PermissionDecision::Allow,
        });
        assert_eq!(
            state
                .pending_permission
                .as_ref()
                .map(|modal| modal.request.id),
            Some(second.id)
        );
        assert!(state.permission_backlog.is_empty());
        state.apply_event(&AgentEvent::PermissionResolved {
            request_id: Uuid::new_v4(),
            decision: PermissionDecision::Deny,
        });
        assert!(
            state.pending_permission.is_some(),
            "unknown ids are ignored"
        );
    }

    #[test]
    fn conflicting_saved_calls_never_adopt_another_requests_output_or_images() {
        let session = Uuid::new_v4();
        let mut state = state_for(session);
        let read =
            |id, file| MessagePart::tool_call(id, "read", serde_json::json!({"filePath":file}));
        let batch = Message::new(
            session,
            Role::Assistant,
            vec![
                read("shared", "one"),
                read("parallel", "known"),
                read("shared", "two"),
            ],
            1,
        );
        let owner = batch.id;
        let other = MessagePart::tool_result_with_images(
            "shared",
            "read",
            "output for two",
            false,
            false,
            vec![ToolResultImage {
                media_type: "image/png".into(),
                data: "private binary".into(),
                name: None,
            }],
        );
        state.load_messages(&[
            batch,
            Message::new(
                session,
                Role::Tool,
                vec![
                    other,
                    MessagePart::tool_result("parallel", "read", "matched", false, false),
                ],
                2,
            ),
            Message::new(
                session,
                Role::Tool,
                vec![MessagePart::tool_result(
                    "shared",
                    "read",
                    "failure for one",
                    true,
                    false,
                )],
                3,
            ),
            Message::new(session, Role::Assistant, vec![read("shared", "later")], 4),
            Message::new(
                session,
                Role::Tool,
                vec![MessagePart::tool_result(
                    "shared",
                    "read",
                    "later result",
                    false,
                    false,
                )],
                5,
            ),
        ]);
        assert_eq!(state.tool_count(), 4);
        for index in [0, 2] {
            let card = state.tool_card(index).unwrap();
            assert!(card.conflicting_call);
            assert_eq!(card.message_id, Some(owner));
            assert_eq!(card.status, ToolStatus::Unknown);
            assert!(card.output.is_empty() && card.images.is_empty() && card.duration_ms.is_none());
            assert!(card.diff.is_none() && card.saved_change.is_none());
            assert!(!state.paired_outputs.contains_key(&index));
        }
        assert_eq!(state.tool_card(1).unwrap().output, "matched");
        let later = state.tool_card(3).unwrap();
        assert!(!later.conflicting_call);
        assert_eq!(later.output, "later result");
        assert_eq!(later.status, ToolStatus::Completed);
    }

    #[test]
    fn inline_conflicts_do_not_restore_tasks_but_distinct_tools_remain_unambiguous() {
        let session = Uuid::new_v4();
        let mut state = state_for(session);
        let update = |name: &str| {
            MessagePart::tool_call(
                "id",
                "todowrite",
                serde_json::json!({"todos":[{"content":name,"status":"pending","priority":"high"}]}),
            )
        };
        state.load_messages(&[Message::new(
            session,
            Role::Assistant,
            vec![
                update("first"),
                MessagePart::tool_call("id", "read", Value::Null),
                update("other"),
                MessagePart::tool_result("id", "read", "separate tool", false, false),
                MessagePart::tool_result("id", "todowrite", "saved", false, false),
            ],
            1,
        )]);
        assert_eq!(state.tool_count(), 3);
        assert_eq!(state.tool_card(0).unwrap().status, ToolStatus::Unknown);
        assert_eq!(state.tool_card(1).unwrap().output, "separate tool");
        assert_eq!(state.tool_card(2).unwrap().status, ToolStatus::Unknown);
        assert!(state.todos.is_empty());
    }

    #[test]
    fn replay_pairs_reused_call_ids_in_order_without_borrowing_later_results() {
        let session = Uuid::new_v4();
        let mut state = state_for(session);
        let call = |name: &str, at| {
            Message::new(
                session,
                Role::Assistant,
                vec![MessagePart::tool_call(
                    "1",
                    name,
                    serde_json::json!({"start":at}),
                )],
                at,
            )
        };
        let result = |name: &str, output: &str, error: bool, at| {
            Message::new(
                session,
                Role::Tool,
                vec![MessagePart::tool_result("1", name, output, error, error)],
                at,
            )
        };
        let first = call("bash", 100);
        let first_id = first.id;
        let second = call("bash", 140);
        let second_id = second.id;
        state.load_messages(&[
            result("bash", "orphan before replay", false, 90),
            first,
            result("bash", "first result", false, 125),
            second,
            result("bash", "second failure", true, 470),
            call("read", 500),
            call("read", 700),
            result("read", "fresh result", false, 720),
            Message::new(
                session,
                Role::Assistant,
                vec![
                    MessagePart::tool_call("1", "read", Value::Null),
                    MessagePart::tool_call("1", "read", Value::Null),
                    MessagePart::tool_result("1", "read", "inline A", false, false),
                    MessagePart::tool_result("1", "read", "inline B", false, false),
                ],
                800,
            ),
            call("edit", 900),
            result("edit", "clock moved backwards", false, 890),
        ]);
        assert_eq!(state.tool_count(), 7);
        let previous = state.tool_card(0).unwrap();
        assert_eq!(previous.message_id, Some(first_id));
        assert_eq!(previous.output, "first result");
        assert_eq!(previous.duration_ms, Some(25));
        assert!(!previous.is_error && !previous.truncated);
        let recent = state.tool_card(1).unwrap();
        assert_eq!(recent.message_id, Some(second_id));
        assert_eq!(recent.output, "second failure");
        assert_eq!(recent.duration_ms, Some(330));
        assert!(recent.is_error && recent.expanded && recent.truncated);
        assert_eq!(state.tool_card(2).unwrap().output, "");
        assert_eq!(state.tool_card(3).unwrap().output, "fresh result");
        assert_eq!(state.tool_card(4).unwrap().output, "inline A");
        assert_eq!(state.tool_card(5).unwrap().output, "inline B");
        assert_eq!(state.tool_card(6).unwrap().duration_ms, None);
        state.busy = true;
        state.apply_event(&AgentEvent::ToolCallProgress {
            session_id: session,
            call_id: "1".into(),
            delta: "Running in foreground".into(),
        });
        assert!(state.foreground_shells().next().is_none());
    }

    #[test]
    fn replay_does_not_assign_an_orphan_result_across_an_assistant_boundary() {
        let session = Uuid::new_v4();
        let mut state = state_for(session);
        let call = |at| {
            Message::new(
                session,
                Role::Assistant,
                vec![MessagePart::tool_call("reused", "bash", Value::Null)],
                at,
            )
        };
        let result = |role, text: &str, at| {
            Message::new(
                session,
                role,
                vec![MessagePart::tool_result(
                    "reused", "bash", text, false, false,
                )],
                at,
            )
        };
        let old = call(1);
        let owner = old.id;
        state.load_messages(&[
            old,
            Message::text(session, Role::Assistant, "next reply", 2),
            result(Role::Tool, "unrelated", 3),
            call(4),
            result(Role::User, "fresh result", 5),
            call(6),
            result(Role::Assistant, "legacy result", 7),
        ]);
        assert_eq!(state.tool_count(), 3);
        let unreported = state.tool_card(0).unwrap().clone();
        assert_eq!(unreported.status, ToolStatus::Unknown);
        assert_eq!(unreported.elapsed_ms(Instant::now()), None);
        assert!(!unreported.is_error && unreported.output.is_empty());
        assert_eq!(state.tool_card(1).unwrap().output, "fresh result");
        assert_eq!(state.tool_card(2).unwrap().output, "legacy result");
        let done = |session_id, name: &str, text: &str| AgentEvent::ToolCallCompleted {
            session_id,
            message_id: owner,
            call_id: "reused".into(),
            name: name.into(),
            output: text.into(),
            is_error: false,
            cancelled: false,
            exit_code: None,
            truncated: false,
            images: vec![],
            diff: None,
        };
        state.apply_event(&done(Uuid::new_v4(), "bash", "foreign"));
        state.apply_event(&done(session, "other", "wrong name"));
        assert_eq!(state.tool_card(0), Some(&unreported));
        state.apply_event(&done(session, "bash", "settled"));
        state.apply_event(&done(session, "bash", "duplicate"));
        let paired = state.tool_card(0).unwrap();
        assert_eq!(paired.status, ToolStatus::Completed);
        assert_eq!(paired.output, "settled");
        assert_eq!(paired.elapsed_ms(Instant::now()), None);
        assert!(!state.paired_outputs.contains_key(&0));
        assert_eq!(state.tool_count(), 3);
        assert_eq!(state.tool_card(1).unwrap().output, "fresh result");
    }

    #[test]
    fn leading_legacy_results_stop_at_a_new_prompt_or_another_session() {
        let session = Uuid::new_v4();
        let mut state = state_for(session);
        let call = |id| MessagePart::tool_call(id, "read", Value::Null);
        let result = |id, text| MessagePart::tool_result(id, "read", text, false, false);
        state.load_messages(&[
            Message::new(session, Role::Assistant, vec![call("a"), call("b")], 1),
            Message::new(
                session,
                Role::User,
                vec![
                    result("a", "first"),
                    MessagePart::text("new prompt"),
                    result("b", "stale"),
                ],
                2,
            ),
            Message::new(session, Role::Assistant, vec![call("b")], 3),
            Message::new(Uuid::new_v4(), Role::Tool, vec![result("b", "foreign")], 4),
            Message::new(session, Role::Tool, vec![result("b", "unrelated")], 5),
        ]);
        assert_eq!(state.tool_count(), 3);
        assert_eq!(state.tool_card(0).unwrap().output, "first");
        assert!(
            matches!(&state.transcript[2], TranscriptEntry::User { text } if text == "new prompt")
        );
        for index in [1, 2] {
            let card = state.tool_card(index).unwrap();
            assert_eq!(card.status, ToolStatus::Unknown);
            assert!(card.output.is_empty());
        }
    }

    #[test]
    fn duplicate_completion_cannot_settle_an_ambiguous_saved_call() {
        let session_id = Uuid::new_v4();
        let mut state = state_for(session_id);
        let call = MessagePart::tool_call("shared", "bash", Value::Null);
        let batch = Message::new(session_id, Role::Assistant, vec![call.clone(), call], 1);
        let message_id = batch.id;
        state.load_messages(&[
            batch,
            Message::new(
                session_id,
                Role::Tool,
                vec![MessagePart::tool_result(
                    "shared",
                    "bash",
                    "first only",
                    false,
                    false,
                )],
                2,
            ),
        ]);
        state.apply_event(&AgentEvent::ToolCallCompleted {
            session_id,
            message_id,
            call_id: "shared".into(),
            name: "bash".into(),
            output: "first only".into(),
            is_error: false,
            cancelled: false,
            exit_code: None,
            truncated: false,
            images: vec![],
            diff: None,
        });
        assert_eq!(state.tool_count(), 2);
        assert_eq!(state.tool_card(0).unwrap().output, "first only");
        assert_eq!(state.tool_card(1).unwrap().status, ToolStatus::Unknown);
        assert!(state.tool_card(1).unwrap().output.is_empty());
    }

    #[test]
    fn late_tool_completions_only_update_the_owning_message_once() {
        let session_id = Uuid::new_v4();
        let mut state = state_for(session_id);
        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        for message_id in [first, second] {
            state.apply_event(&AgentEvent::ToolCallStarted {
                session_id,
                message_id,
                call_id: "same".into(),
                name: "bash".into(),
                arguments: Value::Null,
            });
        }
        let done = |message_id, output: &str| AgentEvent::ToolCallCompleted {
            session_id,
            message_id,
            call_id: "same".into(),
            name: "bash".into(),
            output: output.into(),
            is_error: false,
            cancelled: false,
            exit_code: None,
            truncated: false,
            images: vec![],
            diff: None,
        };
        state.apply_event(&done(first, "older"));
        let earlier = state.tool_card(0).unwrap().clone();
        assert_eq!(earlier.output, "older");
        assert!(earlier.duration_ms.is_some());
        assert_eq!(state.tool_card(1).unwrap().status, ToolStatus::Running);
        state.apply_event(&done(first, "duplicate"));
        state.apply_event(&done(second, "newer"));
        assert_eq!(state.tool_card(0), Some(&earlier));
        assert_eq!(state.tool_card(1).unwrap().output, "newer");
        assert!(state.tool_card(1).unwrap().duration_ms.is_some());
        assert_eq!(state.tool_count(), 2);
    }

    #[test]
    fn loading_messages_rebuilds_transcript_cards_and_totals() {
        let session = Uuid::new_v4();
        let messages = vec![
            Message::text(session, Role::User, "hello there", 1),
            Message::new(
                session,
                Role::Assistant,
                vec![
                    MessagePart::reasoning("let me think", None),
                    MessagePart::text("I will edit the file."),
                    MessagePart::tool_call("call-1", "edit", serde_json::json!({"path": "a.txt"})),
                    MessagePart::step_meta("test-model", 100, 20, 0, 0, 0.01),
                ],
                2,
            ),
            Message::new(
                session,
                Role::Tool,
                vec![MessagePart::tool_result(
                    "call-1", "edit", "applied", false, false,
                )],
                3,
            ),
            Message::new(
                session,
                Role::Assistant,
                vec![
                    MessagePart::text("Done."),
                    MessagePart::step_meta("test-model", 10, 5, 0, 0, 0.002),
                ],
                4,
            ),
        ];
        let mut state = state_for(Uuid::new_v4());
        let record = SessionRecord {
            id: session,
            parent_id: None,
            title: "Loaded session".to_owned(),
            workspace_path: "/tmp/demo-workspace".to_owned(),
            mode: AgentMode::Plan,
            model_id: "test-model".to_owned(),
            created_at: 1,
            updated_at: 2,
        };
        state.begin_session(&record, &messages);
        assert_eq!(state.session_id, Some(session));
        assert_eq!(state.session_title, "Loaded session");
        assert_eq!(state.mode, AgentMode::Plan);
        assert_eq!(state.transcript.len(), 5);
        assert!(
            matches!(&state.transcript[0], TranscriptEntry::User { text } if text == "hello there")
        );
        assert!(
            matches!(&state.transcript[1], TranscriptEntry::Reasoning { text, .. } if text == "let me think")
        );
        assert!(
            matches!(&state.transcript[2], TranscriptEntry::Assistant { text, .. } if text == "I will edit the file.")
        );
        match &state.transcript[3] {
            TranscriptEntry::Tool(card) => {
                assert_eq!(card.call_id, "call-1");
                assert_eq!(card.status, ToolStatus::Completed);
                assert_eq!(card.output, "applied");
            }
            other => panic!("expected tool card, got {other:?}"),
        }
        assert!(
            matches!(&state.transcript[4], TranscriptEntry::Assistant { text, .. } if text == "Done.")
        );
        assert_eq!(state.tokens.input_tokens, 110);
        assert_eq!(state.tokens.output_tokens, 25);
        assert!((state.tokens.cost_usd - 0.012).abs() < 1e-12);
    }

    #[test]
    fn composer_editing_history_and_prompt_take() {
        let mut composer = Composer::default();
        composer.insert_str("hello\nworld");
        composer.home();
        assert_eq!(composer.cursor(), 6);
        composer.move_left();
        composer.move_left();
        assert_eq!(composer.cursor(), 4);
        composer.insert_char('!');
        assert_eq!(composer.text(), "hell!o\nworld");
        composer.end();
        assert_eq!(composer.cursor(), 6, "End moves to the end of this line");
        composer.backspace();
        assert_eq!(composer.text(), "hell!\nworld");
        composer.delete();
        assert_eq!(composer.text(), "hell!world");
        composer.set_text("  first prompt  ");
        assert_eq!(composer.take_prompt().as_deref(), Some("first prompt"));
        assert!(composer.is_empty());
        composer.set_text("draft");
        composer.history_prev();
        assert_eq!(composer.text(), "first prompt");
        composer.history_next();
        assert_eq!(composer.text(), "draft");
        assert_eq!(composer.history(), ["first prompt"]);
        composer.set_text("   ");
        assert_eq!(composer.take_prompt(), None);
    }

    #[test]
    fn slash_and_file_popup_filters_and_token_insertion() {
        let mut state = AppState::new("/tmp/demo-workspace")
            .with_model("test-model")
            .with_workspace_files(vec![
                "crates/tui/src/main.rs".to_owned(),
                "crates/tui/src/render.rs".to_owned(),
                "README.md".to_owned(),
            ]);
        state.composer.set_text("/");
        state.refresh_completion_overlay();
        match &state.overlay {
            Overlay::Slash {
                query,
                matches,
                selected,
            } => {
                assert_eq!(query, "");
                assert_eq!(matches.len(), state.commands.len());
                assert_eq!(*selected, 0);
            }
            other => panic!("expected slash popup, got {other:?}"),
        }
        state.composer.insert_str("pl");
        state.refresh_completion_overlay();
        match &state.overlay {
            Overlay::Slash { matches, .. } => {
                assert_eq!(matches.first().copied(), Some(0));
            }
            other => panic!("expected slash popup, got {other:?}"),
        }
        let effects = state.accept_overlay_selection();
        assert_eq!(effects, vec![Effect::SetMode(AgentMode::Plan)]);
        assert_eq!(state.mode, AgentMode::Plan);
        assert!(state.composer.is_empty());

        state.composer.set_text("read @tui/re");
        state.refresh_completion_overlay();
        let selected_path = match &state.overlay {
            Overlay::Files {
                matches,
                token_start,
                ..
            } => {
                assert_eq!(*token_start, 5);
                assert!(matches.iter().any(|m| m.path.ends_with("render.rs")));
                matches[0].path.clone()
            }
            other => panic!("expected file popup, got {other:?}"),
        };
        let effects = state.accept_overlay_selection();
        assert!(effects.is_empty());
        assert_eq!(state.composer.text(), format!("read {selected_path} "));
        assert!(matches!(state.overlay, Overlay::None));
    }

    #[test]
    fn image_attachments_render_as_text_placeholders_in_the_user_transcript() {
        let session = Uuid::new_v4();
        let message = Message {
            id: Uuid::new_v4(),
            session_id: session,
            role: Role::User,
            parts: vec![
                MessagePart::text("what is this?"),
                MessagePart::image("image/png", "iVBORw0KGgo=", Some("red.png".to_owned())),
                MessagePart::image("image/jpeg", "/9j/4AAQ", None),
            ],
            created_at: 1,
        };
        let mut state = state_for(session);
        state.load_messages(&[message]);
        assert_eq!(state.transcript.len(), 3);
        assert!(
            matches!(&state.transcript[0], TranscriptEntry::User { text } if text == "what is this?")
        );
        assert!(
            matches!(&state.transcript[1], TranscriptEntry::User { text } if text == "[image: red.png]")
        );
        assert!(
            matches!(&state.transcript[2], TranscriptEntry::User { text } if text == "[image]")
        );
    }

    #[test]
    fn redo_is_a_builtin_slash_command_and_respects_busy() {
        let mut state = AppState::new("/tmp/demo-workspace").with_model("test-model");
        // `/redo` resolves to the redo builtin (immediately after undo).
        state.composer.set_text("/redo");
        state.refresh_completion_overlay();
        let effects = state.accept_overlay_selection();
        assert_eq!(effects, vec![Effect::Redo]);
        assert!(state.composer.is_empty());

        // Busy: no effect and a warning notice instead of prompting the host.
        state.busy = true;
        let redo_index = state
            .commands
            .iter()
            .position(|command| command.name == "redo")
            .expect("redo builtin in palette");
        let effects = state.select_slash_command(redo_index);
        assert!(effects.is_empty());
        assert!(state.transcript.iter().any(|entry| matches!(
            entry,
            TranscriptEntry::Notice { text, .. }
                if text.contains("Cannot redo while a turn is running")
        )));
        state.busy = false;
        let effects = state.select_slash_command(redo_index);
        assert_eq!(effects, vec![Effect::Redo]);
    }

    #[test]
    fn background_shell_tool_results_render_as_generic_tool_cards() {
        let session = Uuid::new_v4();
        let mut state = state_for(session);
        let cards = [
            (
                "bg-spawn",
                "bash",
                r#"{"command":"sleep 30","background":true}"#,
                "Background shell started; the command is running.\nShell ID: sh_1a2b3c4d\nPID: 77\nStatus: running",
            ),
            (
                "bg-output",
                "bash_output",
                r#"{"shell_id":"sh_1a2b3c4d"}"#,
                "Shell: sh_1a2b3c4d\nStatus: running\nOutput: (no output yet)",
            ),
            (
                "bg-wait",
                "bash_wait",
                r#"{"shell_id":"sh_1a2b3c4d","timeout_ms":5000}"#,
                "Wait result: the shell finished.\nShell: sh_1a2b3c4d\nStatus: exited\nExit code: 0\nOutput tail (7 bytes):\nBGDONE",
            ),
            (
                "bg-kill",
                "bash_kill",
                r#"{"shell_id":"sh_1a2b3c4d"}"#,
                "Kill result: terminated.\nShell: sh_1a2b3c4d\nStatus: killed",
            ),
        ];
        for (call_id, name, arguments, output) in cards {
            let arguments: serde_json::Value =
                serde_json::from_str(arguments).expect("test arguments JSON");
            state.apply_event(&AgentEvent::ToolCallStarted {
                session_id: session,
                message_id: Uuid::new_v4(),
                call_id: call_id.to_owned(),
                name: name.to_owned(),
                arguments,
            });
            state.apply_event(&AgentEvent::ToolCallCompleted {
                session_id: session,
                message_id: Uuid::new_v4(),
                call_id: call_id.to_owned(),
                name: name.to_owned(),
                output: output.to_owned(),
                is_error: false,
                cancelled: false,
                exit_code: None,
                truncated: false,
                diff: None,
                images: Vec::new(),
            });
        }
        assert_eq!(state.tool_count(), 4);
        for (index, name) in ["bash", "bash_output", "bash_wait", "bash_kill"]
            .iter()
            .enumerate()
        {
            let card = state.tool_card(index).expect("background tool card");
            assert_eq!(card.name, *name);
            assert_eq!(card.status, ToolStatus::Completed);
            assert!(!card.is_error);
            assert!(card.duration_ms.is_some());
        }
        assert!(state
            .tool_card(1)
            .expect("output card")
            .output
            .contains("Status: running"));
        assert!(state
            .tool_card(2)
            .expect("wait card")
            .output
            .contains("Exit code: 0"));
        assert!(state
            .tool_card(3)
            .expect("kill card")
            .output
            .contains("Status: killed"));
    }

    #[test]
    fn background_completion_notice_event_appears_as_a_user_entry() {
        let session = Uuid::new_v4();
        let mut state = state_for(session);
        let notice_id = Uuid::new_v4();
        let notice = "<background-result shell_id=\"sh_1a2b3c4d\" status=\"exited\" exit_code=\"0\">\nBackground shell sh_1a2b3c4d finished with exit code 0 after 2.0 s.\nOutput tail (7 bytes):\nBGDONE\n</background-result>";
        state.apply_event(&AgentEvent::SteerInjected {
            session_id: session,
            message_id: notice_id,
            text: notice.to_owned(),
        });
        assert_eq!(state.transcript.len(), 1);
        assert!(
            matches!(&state.transcript[0], TranscriptEntry::User { text } if text == notice),
            "the T81 notice reuses the synthetic-user-message event: {:?}",
            state.transcript
        );
    }
}
