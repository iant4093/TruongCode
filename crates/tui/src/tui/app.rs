//! Async host: the Ratatui event loop that binds [`AppState`] to the shared
//! `Runtime` and the `AgentRunner`.
//!
//! The loop owns three event sources:
//!
//! * **terminal input** — a foreground Crossterm reader (keys, mouse wheel,
//!   resize — raw mode means Ctrl+C arrives as a key event, not a signal);
//! * **runtime events** — the `AgentEvent` broadcast receiver subscribed
//!   before the session is created (streaming deltas, tool cards, permission
//!   prompts, token/cost steps, turn completion);
//! * **background jobs** — turn and compaction tasks send their final result
//!   over an unbounded channel so the UI never blocks on a provider call.
//! * **background-shell completions** (T90) — the process-global
//!   [`opencode_core::background_shells::BackgroundShells`] completion broadcast
//!   wakes the host after a short debounce; if the currently displayed session
//!   is idle and still has a pending completion notice, the host starts a
//!   normal turn that delivers it (the TUI equivalent of the desktop
//!   `AppRuntime` auto-resume). `auto_resume = false` in the global config
//!   disables it at TUI startup. Inline `bash_wait`/`bash_kill` claims suppress
//!   it exactly as on the desktop, and the one-shot `run` CLI path never
//!   auto-resumes.
//!
//! Effects returned by [`crate::tui::state::AppState::handle_key`] are executed
//! here against the runtime: `runner.run_turn`, `runner.cancel`, `set_mode`,
//! session creation/switching, snapshot undo, compaction, model rebuilds and
//! `permission_engine.respond`.
//!
//! Background results are tagged with a monotonically increasing job id; a
//! cancelled or abandoned turn from a previous session can therefore never
//! overwrite the state of the session the user switched to.

use std::collections::HashSet;
use std::path::Path;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, Instant};

use super::terminal::input::Input;
use crossterm::event::Event;
use tokio::sync::{broadcast, mpsc};
use uuid::Uuid;

use opencode_core::agent::{AgentError, AgentRunner, CompactionResult, TurnOutcome};
use opencode_core::background_shells::{BackgroundShells, BACKGROUND_RESUME_DEBOUNCE};
use opencode_core::event::{AgentEvent, TurnStopReason};
use opencode_core::message::{Message, MessagePart, Role};
use opencode_core::mode::AgentMode;
use opencode_core::permission::PermissionDecision;
use opencode_integrations::env_secrets::EnvSecretStore;
use opencode_storage::repository::{
    DeleteReplacement, NewSession, SessionDeleteReview, SessionRecord, SqliteRepository,
    StorageError,
};

use crate::questions::{ChannelQuestionSink, QuestionBroker, QuestionEvent};
use crate::runtime::{exit_code_for, Runtime, EXIT_ERROR};
use crate::secrets::{
    ChannelSecretRequestSink, SecretRequestBroker, SecretRequestEvent, SecretRequestResponder,
};
use crate::tui::completions::collect_tui_commands;
use crate::tui::render;
use crate::tui::sessions::{
    session_display_title, session_subtree_ids, SESSION_DELETE_BUSY_MESSAGE,
};
use crate::tui::state::{
    AgentChoice, AppState, CommandInvocation, Effect, NoticeKind, Overlay, Submission,
    TerminalAction, TranscriptEntry, UserShell,
};
use crate::tui::terminal::TuiTerminal;
use crate::tui::{redo_last_snapshot, undo_last_snapshot, TuiError, TuiOptions, UndoError};

#[path = "aside_guard.rs"]
mod aside_guard;
#[path = "aside_host.rs"]
mod aside_host;
#[path = "goal_host.rs"]
mod goal_host;
pub(super) use aside_guard::complete_selection;
pub use aside_guard::Guard;
mod admission;
#[path = "approvals.rs"]
pub(in crate::tui) mod approvals;
mod attention;
mod clipboard;
#[path = "clipboard_host.rs"]
mod clipboard_host;
#[path = "credentials_host.rs"]
mod credentials_host;
#[path = "diff_host.rs"]
mod diff_host;
#[path = "directory.rs"]
mod directory;
#[path = "excerpt_host.rs"]
mod excerpt_host;
#[path = "export_host.rs"]
mod export_host;
mod failure;
#[path = "fast.rs"]
mod fast;
#[path = "fork_host.rs"]
mod fork_host;
pub(super) use fork_host::ReuseOrigin;
#[path = "git_diff_host.rs"]
mod git_diff_host;
pub(in crate::tui) mod job_pointer;
#[path = "jobs_host.rs"]
mod jobs_host;
#[path = "live_tabs.rs"]
mod live_tabs;
#[path = "local_commands.rs"]
mod local_commands;
#[path = "mcp_host.rs"]
mod mcp_host;
#[path = "mcp_prompt_host.rs"]
mod mcp_prompt_host;
#[path = "media_host.rs"]
mod media_host;
#[path = "model_host.rs"]
mod model_host;
#[path = "pins_host.rs"]
mod pins_host;
#[path = "rewind_host.rs"]
mod rewind_host;
#[path = "saved_search_host.rs"]
mod saved_search_host;
#[path = "search_host.rs"]
mod search_host;
#[path = "session_control.rs"]
mod session_control;
mod session_model;
pub(super) mod steer_restart;
use session_model::SessionModel;
#[path = "session_settings.rs"]
pub(in crate::tui) mod session_settings;
#[path = "stash_host.rs"]
mod stash_host;
#[path = "tab_host.rs"]
mod tab_host;
mod terminals;
pub(in crate::tui) mod update;
#[path = "user_shell.rs"]
mod user_shell;
pub(in crate::tui) mod worker_pointer;
#[path = "workers_host.rs"]
mod workers_host;
#[path = "workspace_host.rs"]
pub(super) mod workspace_host;

/// Tick interval for the spinner animation while a turn is active.
const TICK_INTERVAL: Duration = Duration::from_millis(120);
const AGENT_MODEL_FALLBACK: &str = "Agent model unavailable. Using the selected chat model.";

/// T98: cap on the subtask result persisted/appended to the parent transcript
/// (characters), mirroring the desktop T91 limit so a runaway child answer
/// cannot bloat the parent conversation.
const SUBTASK_RESULT_MAX_CHARS: usize = 100_000;

/// T98: active foreground subtask child. The parent session stays displayed;
/// child stream events are filtered out by session id, while permission
/// prompts from this child are routed to the parent modal.
struct ActiveSubtask {
    /// Child session id created for the subtask.
    child_session_id: Uuid,
}

/// An idle tab may start only after a one-time, transactional prompt write.
type ReviewedPrompt = Box<dyn Fn(&Message) -> Result<(), AgentError> + Send + Sync>;

/// A paid request is deliberately disjoint from automatic queue drains.
enum TurnSource {
    Goal(Box<crate::runtime::goal::ApprovedGoal>),
    Reviewed(ReviewedPrompt),
    Prompt,
    Recording,
    Queue,
    ConfirmedFast,
}

/// T98: completion message for a real subtask child turn.
struct SubtaskOutcome {
    job_id: u64,
    parent_id: Uuid,
    child_id: Uuid,
    call_id: String,
    agent: String,
    model_id: String,
    prompt: String,
    result: Result<TurnOutcome, AgentError>,
}

/// Keep the prompt editable and busy until both the job result and its
/// outstanding receipts can be reconciled. A TurnFinished event alone has
/// no job id and arrives before the task has returned its exit status.
struct PendingTurn {
    job: u64,
    session: Uuid,
    finished: Option<(u32, TurnStopReason)>,
}

/// The host keeps senders for other tasks, so dropping this one does not
/// close the inbox. Report an interrupted task instead of stranding a turn.
struct TurnReply {
    job: u64,
    sender: Option<mpsc::UnboundedSender<Background>>,
}

// The provider's Error event carries the inner diagnostic, whereas
// failures from the runner itself carry the complete AgentError.
fn failure_detail(error: &AgentError) -> String {
    match error {
        AgentError::Provider(provider) => provider.to_string(),
        _ => error.to_string(),
    }
}

impl TurnReply {
    fn send(mut self, result: Result<TurnOutcome, AgentError>) {
        if let Some(sender) = self.sender.take() {
            let _ = sender.send(Background::Turn {
                job_id: self.job,
                result,
            });
        }
    }
}

impl Drop for TurnReply {
    fn drop(&mut self) {
        if let Some(sender) = self.sender.take() {
            let error = std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "The turn stopped before its result arrived.",
            );
            let _ = sender.send(Background::Turn {
                job_id: self.job,
                result: Err(error.into()),
            });
        }
    }
}

/// Results sent back from background turn / compaction tasks.
enum Background {
    SessionControl(Box<session_control::Request>),
    SavedSearch(Box<saved_search_host::Reply>),
    GatewayModels(Box<model_host::gateway::Reply>),
    GitDiff(Box<git_diff_host::Reply>),
    Rewind(rewind_host::Reply),
    ProjectWorktrees(Box<workspace_host::ProjectReply>),
    OlderChats(Box<workspace_host::OlderReply>),
    Aside(aside_host::Reply),
    TitleSuggestion {
        ticket: Uuid,
        frame: Box<super::tabs::ActionFrame>,
        reply: Option<zeroize::Zeroizing<String>>,
    },
    McpPrompt {
        ticket: Uuid,
        reply: Option<zeroize::Zeroizing<String>>,
    },
    Clipboard {
        id: Uuid,
        content: Result<super::clipboard::image::Paste, &'static str>,
    },
    Mcp {
        ticket: Uuid,
        outcome: Box<opencode_integrations::mcp::McpServerOutcome>,
    },
    Stats {
        id: Uuid,
        report: Option<Arc<super::stats::Report>>,
    },
    Files {
        id: Uuid,
        result: Option<(Vec<String>, bool)>,
    },
    Jobs {
        id: Uuid,
        allowed: bool,
    },
    Excerpt {
        id: Uuid,
        update: Result<excerpt_host::Update, &'static str>,
    },
    Media {
        session: Uuid,
        selection: Uuid,
        preview: Option<super::thumbnail::Thumbnail>,
    },
    Animation {
        session: Uuid,
        selection: Uuid,
        request: Uuid,
        result: super::thumbnail::animation::Decoded,
    },
    UserShell {
        job_id: u64,
        session: Uuid,
        kind: NoticeKind,
        text: String,
    },
    Turn {
        job_id: u64,
        result: Result<TurnOutcome, AgentError>,
    },
    Compact {
        job_id: u64,
        result: Result<Option<CompactionResult>, AgentError>,
    },
    /// T90: a debounced background-shell completion for `session_id` (already
    /// filtered to this host's workspace by the listener). The handler checks
    /// the displayed session, idleness and pending notices before starting an
    /// auto-resume turn.
    ShellCompleted {
        session_id: Uuid,
    },
    /// T98: a `subtask: true` custom command's child turn finished.
    Subtask(Box<SubtaskOutcome>),
}

// The weak identity cannot alias another edit while this receipt exists.
// Avoid keeping prompt text or any of its attachments alive across redraws.
#[derive(Clone)]
pub(super) struct ReviewDraft(pub(super) std::sync::Weak<()>);

impl PartialEq for ReviewDraft {
    fn eq(&self, other: &Self) -> bool {
        self.0.ptr_eq(&other.0)
    }
}

impl Eq for ReviewDraft {}

/// Ratatui can finish a redraw at the new size before Crossterm delivers
/// the matching resize. Retire one such event, only for the exact review.
/// Retain no draft, shell command, permission target or secret material.
#[derive(PartialEq, Eq)]
enum ReviewPage {
    Restored {
        owner: super::tabs::Identity,
        epoch: u64,
        job: Option<u64>,
        busy: bool,
        queue: Uuid,
        files: Uuid,
        draft: ReviewDraft,
        cursor: usize,
        selection: Option<std::ops::Range<usize>>,
        rewind: bool,
        uncertain: bool,
    },
    Question(super::state::QuestionPage),
    Tool(
        super::state::ToolFrame,
        Option<super::state::PermissionViewport>,
    ),
}

impl ReviewPage {
    fn current(state: &AppState) -> Option<Self> {
        if state.focused_question().is_some() {
            return state
                .question_page
                .filter(|page| page.shown)
                .map(Self::Question);
        }
        if !state.overlay.is_none() || state.directory_blurred {
            return None;
        }
        if state.pending_permission.is_none() && state.pending_secret.is_none() {
            let restored = state.restored_review().filter(|r| r.painted)?;
            let session = state.session_id?;
            return Some(Self::Restored {
                owner: state.tabs.find(session)?.identity(),
                epoch: state.transcript_epoch,
                job: state.followups.steer_job(session),
                busy: state.busy,
                queue: state.followups.revision(),
                files: state.pending_files.batch_id(),
                draft: ReviewDraft(state.composer.projection_revision()),
                cursor: state.composer.cursor(),
                selection: state.composer.selection(),
                rewind: restored.rewind,
                uncertain: restored.uncertain,
            });
        }
        if !state.tool_frame_current() {
            return None;
        }
        let frame = state.painted_tool?;
        let view = if state.pending_secret.is_some() {
            None
        } else {
            Some(state.permission_view.filter(|view| view.press.is_none())?)
        };
        Some(Self::Tool(frame, view))
    }
}

#[derive(Default)]
struct ReviewScreen {
    drawn: Option<ratatui::layout::Size>,
    reflow: Option<ReviewPage>,
}

impl ReviewScreen {
    fn painted(&mut self, size: ratatui::layout::Size, state: &AppState) {
        let page = ReviewPage::current(state);
        if state.pending_question.is_none()
            && state.pending_permission.is_none()
            && state.pending_secret.is_none()
            && state.restored_review().is_none()
        {
            *self = Self::default();
        } else if self.drawn.replace(size).is_some_and(|prior| prior != size) {
            self.reflow = page;
        } else if self.reflow != page {
            self.reflow = None;
        }
    }

    fn verify(&mut self, physical: ratatui::layout::Size, state: &mut AppState) {
        if self.drawn != Some(physical) {
            state.composer.invalidate_steer();
            state.question_page = None;
            state.question_pointer.cancel();
            if state.painted_tool.is_some() {
                state.invalidate_permission_frame();
            }
            *self = Self::default();
        }
    }

    fn acknowledged(&mut self, event: &Event, state: &AppState) -> Option<ReviewPage> {
        // Any intervening input consumes the exception, even if a higher
        // priority handler ignores the event or returns early.
        let reflow = self.reflow.take();
        let Event::Resize(width, height) = event else {
            return None;
        };
        if self.drawn == Some(ratatui::layout::Size::new(*width, *height))
            && reflow.is_some()
            && reflow == ReviewPage::current(state)
        {
            reflow
        } else {
            self.drawn = None;
            None
        }
    }
}

pub(in crate::tui) mod agent_pointer;
pub(in crate::tui) mod attachment_pointer;
mod attachment_review;
mod background_pointer;
pub(in crate::tui) mod composer_pointer;
pub(in crate::tui) mod draft_pointer;
pub(in crate::tui) mod model_pointer;
pub(in crate::tui) mod palette_pointer;
pub(in crate::tui) mod paste_pointer;
mod permission_choices;
mod permission_feedback;
mod permission_pointer;
mod session_pointer;
pub(in crate::tui) mod skill_pointer;
pub(in crate::tui) mod slash_pointer;
mod tool_pointer;
use background_pointer::BackgroundPointer;

// Bind the physical leader or slash acceptance to one editor handoff.
// Retain identities only. The draft is read after the final eligibility check.
pub(super) struct EditorField {
    slash: bool,
    tab: super::tabs::Identity,
    checkout: std::sync::Weak<()>,
    epoch: u64,
    sequence: u64,
    mode: AgentMode,
    model: String,
    agent: Option<String>,
    revision: std::sync::Weak<()>,
    cursor: usize,
    batch: Uuid,
}

impl EditorField {
    fn capture(host: &Host, slash: bool) -> Option<Box<Self>> {
        let state = &host.state;
        if host.active_job.is_some()
            || host.terminal_action.is_some()
            || host.quitting
            || host.subtask.is_some()
            || !state.tab_idle()
            || !state.can_edit_externally(slash)
            || !slash && !state.editor_shortcut_ready()
        {
            return None;
        }
        Self::identity(host, slash).map(Box::new)
    }

    fn identity(host: &Host, slash: bool) -> Option<Self> {
        let state = &host.state;
        Some(Self {
            slash,
            tab: state.tabs.find(host.session_id)?.identity(),
            checkout: Arc::downgrade(&host.checkout_owner),
            epoch: state.transcript_epoch,
            sequence: host.job_seq,
            mode: state.mode,
            model: state.model_id.clone(),
            agent: state.active_agent.clone(),
            revision: state.composer.projection_revision(),
            cursor: state.composer.cursor(),
            batch: state.pending_files.batch_id(),
        })
    }

    fn same_field(&self, host: &Host) -> bool {
        let state = &host.state;
        self.tab.id == host.session_id
            && state
                .tabs
                .find(self.tab.id)
                .is_some_and(|tab| tab.identity() == self.tab)
            && self.checkout.ptr_eq(&Arc::downgrade(&host.checkout_owner))
            && self.epoch == state.transcript_epoch
            && self.sequence == host.job_seq
            && self.mode == state.mode
            && self.model == state.model_id
            && self.agent == state.active_agent
            && self.revision.ptr_eq(&state.composer.projection_revision())
            && self.cursor == state.composer.cursor()
            && self.batch == state.pending_files.batch_id()
            && host.active_clipboard.is_none()
    }

    fn current(&self, host: &Host, slash: bool) -> bool {
        let state = &host.state;
        self.slash == slash
            && self.same_field(host)
            && state.editor_shortcut_ready()
            && state.can_edit_externally(slash)
            && host.directory_owner()
    }
}

// Pin the physical palette opening and history list. An arriving queued
// submission must not silently retarget a step. Do not retain prompt text.
struct PromptHistoryOwner {
    id: Uuid,
    field: EditorField,
    history: std::sync::Weak<()>,
    keys: super::keymap::Keymap,
    mini: Option<usize>,
}

impl Host {
    fn bind_prompt_history(&mut self) {
        let Overlay::Palette(menu) = &self.state.overlay else {
            return;
        };
        let Some(review) = &menu.history else {
            return;
        };
        self.history_owner = EditorField::identity(self, false).map(|field| {
            Box::new(PromptHistoryOwner {
                id: review.id,
                field,
                history: self.state.composer.history_revision(),
                keys: self.state.keymap.clone(),
                mini: self.state.mini_replay,
            })
        });
    }

    fn prompt_history_input(&mut self, event: &Event) {
        use crossterm::event::{KeyCode, KeyEventKind, MouseEventKind};
        let available = self.state.prompt_available();
        let Overlay::Palette(menu) = &mut self.state.overlay else {
            self.history_owner = None;
            return;
        };
        if let Some(review) = &mut menu.history {
            // Any intervening edit, resize or hidden decision needs a new
            // paint. A release or a hover cannot initiate a selection.
            let keep = match event {
                Event::Key(key) => {
                    key.kind == KeyEventKind::Release
                        || key.kind == KeyEventKind::Press
                            && key.code == KeyCode::Enter
                            && key.modifiers.is_empty()
                }
                Event::Mouse(mouse) => mouse.kind == MouseEventKind::Moved,
                _ => false,
            };
            if !keep || !available {
                review.painted = None;
            }
        }
    }

    fn recall_from_palette(&mut self) {
        use super::palette::PromptHistory;
        let Some((id, step)) = self.state.history_review() else {
            return;
        };
        if self.history_owner.as_deref().is_some_and(|owner| {
            owner.id == id
                && owner.field.same_field(self)
                && owner
                    .history
                    .ptr_eq(&self.state.composer.history_revision())
                && owner.keys == self.state.keymap
                && owner.mini == self.state.mini_replay
        }) && self.state.active_agent == self.active_agent
            && !self.quitting
            && self.terminal_action.is_none()
            && !self.state.terminals.focused()
            && !self.state.directory_blurred
            && !self.state.picker_barrier
            && !self.state.clipboard_barrier
            && !self.state.history_barrier
        {
            self.history_owner = None;
            if step == PromptHistory::Draft {
                self.state.return_to_draft();
                return;
            }
            let before = self.state.composer.projection_revision();
            let entries = self.state.transcript.len();
            self.state.close_overlay();
            // Use the same protected local and reopened-row validator as
            // a physical history step. Never stage or dispatch a command.
            self.state.recall_prompt(
                step == PromptHistory::Next,
                false,
                Some(&admission::recall_validator(
                    &self.runtime,
                    &self.workspaces,
                    self.session_id,
                    self.active_agent.as_deref(),
                )),
                || excerpt_host::reference_protection(&self.runtime, &self.secret_store),
            );
            if before.ptr_eq(&self.state.composer.projection_revision())
                && entries == self.state.transcript.len()
            {
                self.state.push_notice(
                    NoticeKind::Info,
                    "No earlier prompt is available in this chat.",
                );
            }
            // Even a failed lookup must drain a second Enter before the
            // now-visible composer can submit anything.
            self.state.picker_barrier = true;
            self.state.history_barrier = true;
            self.state.suppress_repeat = true;
        }
    }
}

// The cancelled turn retains its own durable receipt. Remember only
// the current keyboard owner and the rendered recovery notice here.
struct UndoFrame {
    owner: Box<EditorField>,
    screen: ratatui::layout::Size,
    entries: usize,
    leader: Option<Instant>,
    keys: super::keymap::Keymap,
    cue: String,
}

impl UndoFrame {
    fn current(&self, host: &Host) -> bool {
        self.owner.current(host, false)
            && self.entries == host.state.transcript.len()
            && host.interruption_cue().as_deref() == Some(self.cue.as_str())
            && self.leader == host.state.leader_at
            && self.keys == host.state.keymap
            && host.state.follow_latest
            && host.state.scroll_back == 0
    }
}

impl Host {
    fn check_undo_frame(&mut self, event: &Event) -> bool {
        use crossterm::event::{KeyEventKind, MouseEventKind};
        let Some(frame) = self.undo_frame.as_deref() else {
            return false;
        };
        match event {
            Event::Mouse(mouse) if mouse.kind == MouseEventKind::Moved => return false,
            Event::Key(key) if key.kind == KeyEventKind::Release => return false,
            Event::Key(key) if key.kind == KeyEventKind::Press => {
                let leader = self.state.leader_pending();
                let undo = self.state.keymap.undo_binding(*key, leader);
                // An old undo chord must not become a different command,
                // such as workspace undo, if the profile changed mid-key.
                if leader
                    && frame.leader == self.state.leader_at
                    && frame.keys != self.state.keymap
                    && (undo || frame.keys.undo_binding(*key, true))
                {
                    self.state.take_leader(*key, Instant::now());
                    self.state.suppress_repeat = true;
                    self.undo_frame = None;
                    return true;
                }
                if undo || self.state.keymap.is_leader(self.state.view, *key) {
                    return false;
                }
            }
            _ => {}
        }
        self.undo_frame = None;
        false
    }

    fn paint_interruption_frame(&mut self, buffer: &ratatui::buffer::Buffer) {
        let previous = self.undo_frame.take();
        let state = &self.state;
        if !self.has_saved_interruption()
            || !state.keymap.has_turn_undo()
            || !state.follow_latest
            || state.scroll_back != 0
            || state.viewport_rows == 0
            || !state.turn_shortcut_ready()
        {
            return;
        }
        let screen = buffer.area.as_size();
        // Match the actual cue, not a prompt string, a stale scrollback
        // position or a command rendered in another layer.
        let Some(cue) = self.interruption_cue() else {
            return;
        };
        let width = usize::from(screen.width);
        if width < cue.len()
            || screen.height < 8
            || !buffer.content().chunks_exact(width).rev().any(|row| {
                row.windows(cue.len()).any(|cells| {
                    cells
                        .iter()
                        .zip(cue.as_bytes())
                        .all(|(cell, ch)| cell.symbol().as_bytes() == [*ch])
                })
            })
        {
            return;
        }
        if state.leader_pending() {
            // A chord has to start on an already-painted receipt.
            self.undo_frame =
                previous.filter(|frame| frame.screen == screen && frame.current(self));
        } else if state.chat_frame_ready() {
            self.undo_frame = EditorField::capture(self, false).map(|owner| {
                Box::new(UndoFrame {
                    owner,
                    screen,
                    entries: state.transcript.len(),
                    leader: None,
                    keys: state.keymap.clone(),
                    cue,
                })
            });
        }
    }
}

// Match a gesture to the exact waiting list and foreground job that were
// painted. No draft or prompt text is retained by a pointer.
struct QueuePointer {
    labels: super::queue::Labels,
    list: Option<(super::queue::pointer::Frame, std::sync::Weak<()>)>,
    editor: Option<std::sync::Weak<()>>,
    steer: Option<(Uuid, usize)>,
    screen: ratatui::layout::Size,
    tab: super::tabs::Identity,
    owner: std::sync::Weak<()>,
    sequence: u64,
    job: Option<u64>,
    epoch: u64,
    revision: Uuid,
    pressed: Option<(u16, u16)>,
}

impl QueuePointer {
    fn current(&self, host: &Host) -> bool {
        let state = &host.state;
        self.tab.id == host.session_id
            && state.session_id == Some(self.tab.id)
            && state
                .tabs
                .find(self.tab.id)
                .is_some_and(|tab| tab.identity() == self.tab)
            && self.owner.ptr_eq(&Arc::downgrade(&host.checkout_owner))
            && self.job == host.active_job
            && self.sequence == host.job_seq
            && self.job.is_none_or(|job| job == self.sequence)
            && self.epoch == state.transcript_epoch
            && self.revision == state.followups.revision()
            && self.labels == state.queue_labels
            && self.steer == state.steer_label()
            && self.editor.as_ref().is_none_or(|editor| {
                editor.ptr_eq(&state.composer.projection_revision())
                    && if self.labels[super::queue::BUSY_LABEL].is_some() {
                        state.may_steer_by_enter()
                            && state.busy_line_belongs(&host.checkout_owner, self.job)
                    } else if self.labels[super::queue::FRONT_LABEL].is_some() {
                        state
                            .enter_front()
                            .is_some_and(|(job, _)| self.job == Some(job))
                    } else {
                        state.may_review_by_enter()
                    }
            })
            && match &self.list {
                Some((frame, draft)) => {
                    self.editor.is_none()
                        && draft.ptr_eq(&state.composer.projection_revision())
                        && state.queue_list_frame() == Some(frame)
                }
                None => state.dock_ready() || self.editor.is_some(),
            }
            && state.workspace_root == host.runtime.workspace_root
            && host.active_clipboard.is_none()
            && host.terminal_action.is_none()
            && !host.quitting
            && host.subtask.is_none()
    }

    fn owned(&self, host: &Host) -> bool {
        self.current(host)
            && host.prompt_owner(self.tab.id).is_some_and(|row| {
                host.visible_copy_owner(&row) && host.foreground_owner_matches(&row)
            })
            && host
                .turn_runner
                .as_ref()
                .is_none_or(|runner| host.same_tab_route(runner))
    }
}

impl Host {
    fn paint_queue_labels(&mut self, screen: ratatui::layout::Size) {
        self.keyboard_queue = None;
        let prior = self.queue_pointer.take();
        let labels = self.state.queue_labels;
        let list = self.state.queue_list_frame();
        if list.is_none() && labels.iter().all(Option::is_none) {
            return;
        }
        if let Some(pointer) = prior.filter(|p| p.screen == screen && p.current(self)) {
            self.queue_pointer = Some(pointer);
            return;
        }
        let Some(tab) = self.state.tabs.find(self.session_id) else {
            return;
        };
        let pointer = QueuePointer {
            labels,
            list: list.map(|frame| (frame.clone(), self.state.composer.projection_revision())),
            editor: labels[super::queue::ENTER_LABEL]
                .or(labels[super::queue::FRONT_LABEL])
                .or(labels[super::queue::BUSY_LABEL])
                .map(|_| self.state.composer.projection_revision()),
            steer: self.state.steer_label(),
            screen,
            tab: tab.identity(),
            owner: Arc::downgrade(&self.checkout_owner),
            sequence: self.job_seq,
            job: self.active_job,
            epoch: self.state.transcript_epoch,
            revision: self.state.followups.revision(),
            pressed: None,
        };
        if pointer.current(self) {
            if self.state.view.mouse_capture {
                self.queue_pointer = Some(Box::new(pointer));
            } else if pointer.editor.is_some() {
                self.keyboard_queue = Some(Box::new(pointer));
            }
        }
    }

    fn queue_list_mouse(
        &mut self,
        mut target: Box<QueuePointer>,
        mouse: crossterm::event::MouseEvent,
    ) {
        use super::queue::pointer::Gesture;
        if mouse.kind == crossterm::event::MouseEventKind::Moved {
            target.pressed = None;
            if target.current(self) {
                self.queue_pointer = Some(target);
            }
            return;
        }
        let Some(gesture) = target
            .list
            .as_ref()
            .and_then(|(frame, _)| frame.gesture(mouse, target.pressed))
        else {
            return;
        };
        if !target.owned(self) {
            return;
        }
        if matches!(gesture, Gesture::Press) {
            target.pressed = Some((mouse.column, mouse.row));
            self.queue_pointer = Some(target);
        } else if let Overlay::Queue(menu) = &mut self.state.overlay {
            menu.point_with(gesture);
            self.state.suppress_repeat = true;
        }
    }

    fn queue_click(
        &mut self,
        mut target: Box<QueuePointer>,
        mouse: crossterm::event::MouseEvent,
    ) -> Option<Vec<Effect>> {
        use crossterm::event::{
            MouseButton::Left,
            MouseEventKind::{Down, Moved, Up},
        };
        if target.list.is_some() {
            return None;
        }
        let point = (mouse.column, mouse.row);
        if mouse.kind == Moved {
            target.pressed = None;
            self.queue_pointer = Some(target);
            return None;
        }
        if !mouse.modifiers.is_empty()
            || !(mouse.kind == Down(Left)
                || (mouse.kind == Up(Left) && target.pressed == Some(point)))
        {
            return None;
        }
        let index = target
            .labels
            .iter()
            .take(super::queue::ENTER_LABEL)
            .position(|rect| rect.is_some_and(|r| r.contains(point.into())))?;
        // Only check persistent ownership on an explicit press or release.
        if !self.state.view.mouse_capture || !target.owned(self) {
            return None;
        }
        if mouse.kind == Down(Left) {
            target.pressed = Some(point);
            self.queue_pointer = Some(target);
            Some(Vec::new())
        } else if index == super::queue::STEER_LABEL {
            let (receipt, _) = target.steer?;
            // A pointer may select a pending receipt. It cannot withdraw
            // one. That still requires a fresh page and a real key event.
            if let Some(menu) = self
                .fresh_pending_steers()
                .and_then(|menu| menu.at_receipt(receipt))
            {
                self.state.overlay = Overlay::PendingSteers(Box::new(menu));
                self.state.suppress_repeat = true;
            } else {
                self.state.push_notice(
                    NoticeKind::Warning,
                    "Cannot verify this pending steer. No instruction was withdrawn.",
                );
            }
            Some(Vec::new())
        } else {
            Some(self.state.inspect_clicked_prompt(index))
        }
    }
}

/// Private until the CLI has restored the user's terminal. No pipe,
/// redirected input, log or alternate screen should receive this line.
pub(crate) struct ResumeHint(zeroize::Zeroizing<String>);

impl ResumeHint {
    pub(crate) fn print(self) {
        use std::io::{self, IsTerminal, Write};
        if super::clipboard::reviewed_terminal(
            io::stdin().is_terminal() && io::stdout().is_terminal(),
            std::env::var_os("TERM").as_deref(),
        ) {
            let mut output = io::stdout().lock();
            let _ = output
                .write_all(self.0.as_bytes())
                .and_then(|()| output.flush());
        }
    }
}

// A late refusal must not consume a reviewed undo. Keep its private
// receipt inaccessible to all other actions while the runner is busy.
struct ReservedRedo {
    id: Uuid,
    receipt: rewind_host::turns::Receipt,
}

struct CompactionRedo {
    reserved: ReservedRedo,
    stale: Arc<AtomicBool>,
}

/// An MCP connection can also own unsent input. A completed private
/// review hands off only the signal guard, never its input or composer.
pub(crate) enum Startup {
    Connecting(super::connect_draft::Draft),
    Reviewed(super::continue_draft::Review),
}

/// Event-loop host owning the runtime, the current runner/session and state.
pub(crate) struct Host {
    runtime: Runtime,
    mini_splash: super::mini::splash::Splash,
    workspaces: workspace_host::Workspaces,
    /// Only the foreground host owns this map. Each hidden host is a live
    /// ordinary turn in this workspace with its original prompt brokers.
    live_tabs: std::collections::BTreeMap<Uuid, Box<Host>>,
    live_checked: Option<std::time::Instant>,
    view_saved: Option<super::display::live::Save>,
    keys_saved: bool,
    // Only the foreground host owns a strong reference. A parked or
    // dropped tab revokes pending checkout removals and paid handoffs.
    checkout_owner: Arc<()>,
    // A live target can report the end of its own turn once. The source
    // tool owns the prompt and consent. Neither is stored in this host.
    handoff_wait: Option<session_control::Handoff>,
    // A one-turn request for the existing Move dialog. Never persisted.
    proposed_move: Option<Box<session_control::CurrentMove>>,
    saved_drafts: Option<stash_host::store::Store>,
    variant_base: Option<local_commands::VariantDefaults>,
    options: TuiOptions,
    runner: AgentRunner,
    session_id: Uuid,
    state: AppState,
    events: broadcast::Receiver<AgentEvent>,
    mcp_changes: broadcast::Receiver<opencode_integrations::mcp::McpCatalogChange>,
    runner_mcp_generation: u64,
    bg_tx: mpsc::UnboundedSender<Background>,
    bg_rx: mpsc::UnboundedReceiver<Background>,
    active_preview: Option<Uuid>,
    active_clipboard: Option<clipboard::Active>,
    update: Option<update::Work>,
    active_excerpt: Option<excerpt_host::Active>,
    saved_slot: Arc<tokio::sync::Semaphore>,
    git_reviews: Arc<tokio::sync::Semaphore>,
    job_review: Option<Box<jobs_host::Active>>,
    job_source: Option<Box<jobs_host::OutputSource>>,
    worker_review: Option<Box<workers_host::Active>>,
    deferred_shell: Option<Uuid>,
    shell_reviews: Option<jobs_host::ShellReviews>,
    file_index: search_host::Index,
    bells: attention::Signals,
    job_seq: u64,
    /// Only this turn and this visible transcript may repair lost deltas.
    live_prompt: Option<rewind_host::LivePrompt>,
    interrupted_prompt: Option<Box<rewind_host::InterruptedPrompt>>,
    steer_restart: Option<steer_restart::Intent>,
    // Native-only, bounded and destroyed on the next send or scope change.
    turn_redo: Option<rewind_host::turns::Receipt>,
    compaction_redo: Option<Box<CompactionRedo>>,
    directory_redo: Option<Box<ReservedRedo>>,
    submitted: Option<admission::Pending>,
    lagged_turn: Option<(Uuid, u64, u64)>,
    active_job: Option<u64>,
    shell_access: Option<Arc<crate::runtime::user_shell::ShellAccess>>,
    // Only a local ! key can opt the current editor into draft recovery.
    typed_shell: Option<Uuid>,
    directory_access: Option<Arc<crate::runtime::user_shell::DirectoryAccess>>,
    /// T98: session's persisted primary agent (`None` = Build).
    active_agent: Option<String>,
    /// T98: runner executing the current turn/subtask. Differs from
    /// [`Host::runner`] for per-invocation command overrides (agent/model/plan
    /// or a subtask child) while the session's idle runner stays untouched.
    turn_runner: Option<AgentRunner>,
    pending_turn: Option<PendingTurn>,
    /// T98: active foreground subtask child, if any.
    subtask: Option<ActiveSubtask>,
    denied_at_turn_start: bool,
    quitting: bool,
    exit_checkout: Option<std::sync::Weak<()>>,
    terminal_action: Option<TerminalAction>,
    editor_prefix: Option<Box<EditorField>>,
    editor_owner: Option<Box<EditorField>>,
    copy_frame: Option<Box<clipboard_host::CopyFrame>>,
    undo_frame: Option<Box<UndoFrame>>,
    history_owner: Option<Box<PromptHistoryOwner>>,
    copy_prefix: Option<Box<clipboard_host::CopyPrefix>>,
    copy_review: Option<Box<clipboard_host::CopyPrefix>>,
    /// T90: background-shell completion listener task; aborted when the host
    /// is dropped so it never outlives the TUI.
    shell_listener: tokio::task::JoinHandle<()>,
    /// T101: pending-question broker shared with the attached `question` tool.
    questions: Arc<QuestionBroker>,
    review_screen: ReviewScreen,
    background_pointer: Option<Box<BackgroundPointer>>,
    queue_pointer: Option<Box<QueuePointer>>,
    // Only used when mouse capture is disabled. Keyboard review and mouse
    // gestures share an identical owner check, never two active receipts.
    keyboard_queue: Option<Box<QueuePointer>>,
    attachment_pointer: Option<Box<attachment_pointer::Receipt>>,
    paste_pointer: Option<Box<paste_pointer::Pointer>>,
    prompt_wheel: Option<Box<paste_pointer::Pointer<paste_pointer::Wheel>>>,
    completion_pointer: slash_pointer::Pointer,
    /// T101: broker lifecycle events consumed by the event loop (asked /
    /// resolved) so the ask-user overlay follows the waiting tool exactly.
    question_rx: mpsc::UnboundedReceiver<QuestionEvent>,
    /// T111: pending-secret-request broker shared with the attached
    /// `request_secret` tool.
    secrets: Arc<SecretRequestBroker>,
    /// T111: T107 store the host answer path writes into (also handed to the
    /// attached `request_secret` tool for the already_set check).
    secret_store: EnvSecretStore,
    /// T111: broker lifecycle events consumed by the event loop (requested /
    /// resolved) so the masked overlay follows the waiting tool exactly.
    secret_rx: mpsc::UnboundedReceiver<SecretRequestEvent>,
    /// T101: sessions created by this turn's built-in `subagent` calls (from
    /// `SessionCreated` events). A `question` asked by a read-only Explore or
    /// General child is presented on the parent's overlay; questions from any
    /// other (abandoned) session are cancelled immediately.
    turn_children: HashSet<Uuid>,
    delete_review: Option<SessionDeleteReview>,
}

impl Drop for Host {
    fn drop(&mut self) {
        if let Some(turn) = &self.turn_runner {
            turn.cancel();
        }
        if self.state.user_shell.running() {
            self.runner.cancel();
        }
        // T101: never leave a `question` tool future waiting if the host is
        // dropped (quit path, error return or test teardown).
        self.questions.cancel_all();
        // T111: same for a waiting `request_secret` tool future.
        self.secrets.cancel_all();
        self.shell_listener.abort();
    }
}

/// T90: read the top-level global `auto_resume` boolean from the raw config
/// file. Missing/unreadable/invalid values default to `true` (OpenCode
/// parity); only lines before the first `[table]` header are considered.
fn auto_resume_enabled(global_config: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(global_config) else {
        return true;
    };
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            break;
        }
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((key, value)) = trimmed.split_once('=') else {
            continue;
        };
        if key.trim() != "auto_resume" {
            continue;
        }
        let value = value.split('#').next().unwrap_or("").trim();
        return match value {
            "false" => false,
            "true" => true,
            _ => true,
        };
    }
    true
}

/// T98: build the `/agent` picker + typed-command validation rows from the
/// loaded runtime. Build is always first; loaded custom definitions (primary,
/// subagent and all modes) follow in deterministic name order so command
/// validation can distinguish "subagent-only" from "unknown".
pub(super) fn agent_choices(runtime: &Runtime) -> Vec<AgentChoice> {
    let mut choices = vec![AgentChoice {
        id: "build".to_owned(),
        description: "Default coding agent".to_owned(),
        model: runtime.model.id.clone(),
        tools: "Full toolset".to_owned(),
        primary: true,
    }];
    for custom in &runtime.custom_agents {
        choices.push(AgentChoice {
            id: custom.definition.name.clone(),
            description: custom
                .definition
                .display_description()
                .unwrap_or("Custom agent")
                .to_owned(),
            model: custom.model.id.clone(),
            tools: custom.definition.tools.summary(),
            primary: custom.is_primary_selectable(),
        });
    }
    choices
}

/// T98: compact single-line subtask child-session title from the expanded
/// prompt when the command has no description (mirrors the desktop rule).
fn command_child_title(prompt: &str) -> String {
    let collapsed = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return "Subtask command".to_owned();
    }
    let mut title: String = collapsed.chars().take(60).collect();
    if collapsed.chars().count() > 60 {
        title.push('…');
    }
    title
}

/// T98: cap a subtask result at [`SUBTASK_RESULT_MAX_CHARS`] characters.
fn truncate_subtask_result(output: String) -> (String, bool) {
    if output.chars().count() <= SUBTASK_RESULT_MAX_CHARS {
        return (output, false);
    }
    let truncated: String = output.chars().take(SUBTASK_RESULT_MAX_CHARS).collect();
    (format!("{truncated}\n… [truncated]"), true)
}

/// T98: one finished subtask outcome to append to the parent transcript.
struct SubtaskRecord<'a> {
    parent_id: Uuid,
    call_id: &'a str,
    child_id: Uuid,
    agent: &'a str,
    model_id: &'a str,
    prompt: &'a str,
    output: &'a str,
    is_error: bool,
    cancelled: bool,
    truncated: bool,
}

/// T98: append the subtask outcome to the parent transcript as a synthetic
/// `subtask` tool call + tool result pair (never a main assistant model turn),
/// mirroring the desktop T91 persistence. The next main turn sees the result
/// as an ordinary tool result in context.
fn persist_subtask_result(repository: &SqliteRepository, record: SubtaskRecord<'_>) {
    let now = opencode_core::now_millis();
    let arguments = serde_json::json!({
        "agent": record.agent,
        "model": record.model_id,
        "session_id": record.child_id.to_string(),
        "prompt": record.prompt,
    });
    let mut call = Message::new(
        record.parent_id,
        Role::Assistant,
        vec![MessagePart::tool_call(record.call_id, "subtask", arguments)],
        now,
    );
    // Match the parent delegation ID used by WorkerSnapshots.
    call.id = record.child_id;
    let receipt = if record.cancelled {
        MessagePart::cancelled_tool_result(record.call_id, "subtask", record.output)
    } else {
        MessagePart::tool_result(
            record.call_id,
            "subtask",
            record.output,
            record.is_error,
            record.truncated,
        )
    };
    let result = Message::new(
        record.parent_id,
        Role::Tool,
        vec![receipt],
        now.saturating_add(1),
    );
    if let Err(error) = repository.append_subtask_exchange(&call, &result) {
        tracing::warn!(%error, "failed to append subtask exchange to the parent transcript");
    }
}

impl Host {
    /// Build the host and its first session. The event receiver is subscribed
    /// **before** `create_session` so the `SessionCreated` event is observed.
    pub(crate) fn new(runtime: Runtime, options: TuiOptions) -> Result<Self, TuiError> {
        Self::open(runtime, options, None, None)
    }

    pub(crate) fn open(
        runtime: Runtime,
        options: TuiOptions,
        existing: Option<SessionRecord>,
        agent: Option<String>,
    ) -> Result<Self, TuiError> {
        Self::open_launch(runtime, options, existing, agent, None)
    }

    pub(crate) fn open_launch(
        mut runtime: Runtime,
        options: TuiOptions,
        existing: Option<SessionRecord>,
        agent: Option<String>,
        launch_name: Option<&opencode_storage::repository::SessionName>,
    ) -> Result<Self, TuiError> {
        crate::cli::distribution::interactive::remember_executable();
        // T101: only the interactive TUI host attaches the ask-user `question`
        // tool (headless `run` and plain `Runtime::build` never register it).
        // The broker's events feed a dedicated channel selected in the loop.
        let (question_tx, question_rx) = mpsc::unbounded_channel();
        let questions = Arc::new(QuestionBroker::new(Arc::new(ChannelQuestionSink::new(
            question_tx,
        ))));
        runtime.attach_question_tool(Arc::clone(&questions));
        runtime.enable_context_estimates();
        runtime.attach_mcp_form_handler(questions.form_handler());
        // T111: only the interactive TUI host attaches the masked write-only
        // `request_secret` tool; headless `run` and plain `Runtime::build`
        // never register it. The answer path writes straight into the runtime's
        // T107 store for the workspace captured by each tool call.
        let (secret_tx, secret_rx) = mpsc::unbounded_channel();
        let secrets = Arc::new(SecretRequestBroker::new(Arc::new(
            ChannelSecretRequestSink::new(secret_tx),
        )));
        let secret_store = EnvSecretStore::from_paths(&runtime.loaded.paths);
        runtime.attach_request_secret_tool(Arc::clone(&secrets), secret_store.clone());
        let (bg_tx, bg_rx) = mpsc::unbounded_channel();
        session_control::attach(&mut runtime, &options, &bg_tx);
        let events = runtime.events.subscribe();
        let mcp_changes = runtime.mcp.subscribe_changes();
        let runner_mcp_generation = runtime.mcp.tool_generation();
        let fresh_private = existing.is_none() && !options.mini_scrollback;
        let fresh_mini = fresh_private && options.mini_replay.is_some();
        let (session, messages) = if let Some(session) = existing {
            let messages = load_replay(&runtime.repository, &session, options.mini_replay)
                .map_err(crate::runtime::RuntimeError::from)?;
            (session, messages)
        } else {
            let session = runtime.create_launch_session("", agent.as_deref(), launch_name)?;
            (session, Vec::new())
        };
        let runner = runtime.runner_for_agent(&session, agent.as_deref());
        let (file_index, files) = search_host::Index::new(&runner, &runtime, &secret_store);
        let mut state = AppState::new(runtime.workspace_root.clone())
            .with_mode(session.mode)
            .with_model(runtime.model.id.clone())
            .with_catalog(
                opencode_integrations::config::selectable_model_routes(&runtime.loaded.catalog)
                    .map(|route| route.model.clone())
                    .collect(),
            )
            .with_commands(collect_tui_commands(&runtime.loaded.commands))
            .with_workspace_files(files);
        state.install_agent_choices(agent_choices(&runtime), &runtime.loaded.paths);
        state.file_menu.guarded = true;
        state.mini_replay = options.mini_replay;
        state.targets = options.targets;
        state.mini_quiet = options.mini_quiet && options.mini_replay.is_some();
        state.colors = options.colors;
        state.auto_approve = runtime.permission_engine.mode()
            == opencode_core::permission::engine::PermissionMode::AutoApprove;
        state.view = super::display::TranscriptDisplay::load(&runtime.loaded.paths.data_dir);
        if let Some(wide) = options.wide_emoji {
            state.view.wide_emoji = wide;
        }
        state.keymap =
            super::keymap::Keymap::read(&runtime.loaded.paths.data_dir, &runtime.workspace_root)
                .unwrap_or_default();
        state.load_favorites(&runtime.loaded.paths.data_dir);
        mcp_prompt_host::install_catalog(&mut state, &runtime);
        state.usage.catalog(&runtime.loaded.catalog);
        state.begin_saved_session(&session, &messages, Some(&runtime.repository), || {
            excerpt_host::reference_protection(&runtime, &secret_store).ok()
        });
        if fresh_mini {
            state.debug.startup_started = super::terminal::take_startup();
        }
        state.saved_goal = goal_host::saved(&runtime, &session);
        state.set_active_agent(agent.clone());
        // Reconstruct recents from a bounded sample of primary chats in
        // this workspace. Workers and unknown models must not become targets.
        if let Ok(rows) = runtime
            .repository
            .list_sessions_for_workspace(&runtime.workspace_key, Some(64))
        {
            for row in rows.into_iter().rev().filter(|row| row.parent_id.is_none()) {
                state.remember_model(&row.model_id);
            }
        }
        // Each chat only stores its last model. Fill in earlier explicit picks
        // from this workspace, then put the active selection at the front.
        super::favorites::recent::restore(&mut state, &runtime);
        state.set_model(&runtime.model.id);
        state.bind_usage(&runner);
        if let Some(message) = runtime.model.retirement_notice() {
            state.push_notice(NoticeKind::Warning, message);
        }
        // T90: listen for background-shell completions in this workspace and
        // wake the host after the shared debounce window. The handler only
        // starts a turn when the displayed session is idle and a notice is
        // still pending; the listener is aborted when the host is dropped.
        let auto_resume = auto_resume_enabled(&runtime.loaded.paths.global_config);
        let mut completions = BackgroundShells::global().subscribe_completions();
        let shell_tx = bg_tx.clone();
        let shell_workspace = runtime.workspace_root.clone();
        let shell_listener = tokio::spawn(async move {
            loop {
                match completions.recv().await {
                    Ok(event) => {
                        if !auto_resume || event.workspace_root != shell_workspace {
                            continue;
                        }
                        let session_id = event.session_id;
                        let wake = shell_tx.clone();
                        tokio::spawn(async move {
                            tokio::time::sleep(BACKGROUND_RESUME_DEBOUNCE).await;
                            let _ = wake.send(Background::ShellCompleted { session_id });
                        });
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        Ok(Self {
            mini_splash: if fresh_private && options.resume_hint {
                super::mini::splash::Splash::starting_chat(&state, &session)
            } else if options.resume_hint || options.mini_splash && options.mini_scrollback {
                super::mini::splash::Splash::capture(&state, &session, &messages)
            } else {
                Default::default()
            },
            variant_base: None,
            live_tabs: Default::default(),
            live_checked: None,
            view_saved: None,
            keys_saved: false,
            checkout_owner: Arc::new(()),
            handoff_wait: None,
            proposed_move: None,
            workspaces: workspace_host::Workspaces::new(&runtime.workspace_root),
            saved_drafts: stash_host::store::Store::new(&runtime),
            runtime,
            options,
            runner,
            session_id: session.id,
            state,
            events,
            mcp_changes,
            runner_mcp_generation,
            bg_tx,
            bg_rx,
            active_preview: None,
            active_clipboard: None,
            update: None,
            active_excerpt: None,
            saved_slot: Arc::new(tokio::sync::Semaphore::new(1)),
            git_reviews: Arc::new(tokio::sync::Semaphore::new(2)),
            job_review: None,
            job_source: None,
            worker_review: None,
            deferred_shell: None,
            shell_reviews: auto_resume.then(jobs_host::ShellReviews::default),
            file_index,
            bells: Default::default(),
            job_seq: 0,
            live_prompt: None,
            interrupted_prompt: None,
            steer_restart: None,
            turn_redo: None,
            compaction_redo: None,
            directory_redo: None,
            submitted: None,
            lagged_turn: None,
            active_job: None,
            shell_access: None,
            typed_shell: None,
            directory_access: None,
            active_agent: agent,
            turn_runner: None,
            pending_turn: None,
            subtask: None,
            denied_at_turn_start: false,
            quitting: false,
            exit_checkout: None,
            terminal_action: None,
            editor_prefix: None,
            editor_owner: None,
            copy_frame: None,
            undo_frame: None,
            history_owner: None,
            copy_prefix: None,
            copy_review: None,
            shell_listener,
            questions,
            review_screen: ReviewScreen::default(),
            background_pointer: None,
            queue_pointer: None,
            keyboard_queue: None,
            paste_pointer: None,
            attachment_pointer: None,
            prompt_wheel: None,
            completion_pointer: Default::default(),
            question_rx,
            secrets,
            secret_store,
            secret_rx,
            turn_children: HashSet::new(),
            delete_review: None,
        })
    }

    /// Submit once through the composer, without synthesizing typed command
    /// prefixes. Interactive permission prompts still use the normal event loop.
    pub(crate) async fn submit_initial(&mut self, prompt: &str) {
        self.submit_launch(prompt, false).await;
    }

    pub(crate) fn launch_notice(&mut self, kind: NoticeKind, message: impl Into<String>) {
        self.state.push_notice(kind, message);
    }

    /// Pipe contents are prompt data, never synthetic command keystrokes.
    /// In particular a leading ! cannot run a shell, and names found in
    /// redirected output cannot opt into reading a skill.
    pub(crate) async fn submit_piped(&mut self, text: String, piped_bytes: usize) {
        if self.state.exit_command(&text) {
            self.keep_external_exit(&text);
            return;
        }
        if self.state.needs_command_review(&text)
            || self.state.direct_prompt_warning(&text).is_some()
            || super::attachments::attachment_command(&text).is_some()
            || self.state.worker_parent.is_some()
        {
            self.state.push_notice(NoticeKind::Warning,"Mini did not send a command from redirected input. Enter commands directly in the terminal.");
            return;
        }
        let Some(review) = self.review_submission() else {
            self.refuse_submission();
            return;
        };
        self.state.composer.inherit_prompt(&text);
        self.state.record_submission(&text);
        let occupied = std::iter::once(0..piped_bytes).collect();
        self.execute_reviewed_effect(
            Effect::SendMarkedPrompt(Submission {
                text,
                occupied,
                ..Default::default()
            }),
            Some(review),
        )
        .await;
    }

    /// A physical Enter confirmed this draft. Keep the editor's paste ranges
    /// and origin markers, but apply the same command checks as a CLI prompt.
    pub(crate) async fn submit_reviewed(&mut self, draft: super::state::Composer) {
        let prompt = draft.text();
        if prompt.trim().eq_ignore_ascii_case("/new") && self.state.new_is_alias() {
            // Opening this host has already created the requested empty chat.
            return;
        }
        self.state.composer = draft;
        self.submit_launch(&prompt, true).await;
    }

    fn keep_external_exit(&mut self, prompt: &str) {
        if self.state.composer.chars().is_empty() {
            self.state.composer.set_external_prompt(prompt);
        }
        self.state.refuse_exit();
    }

    async fn submit_launch(&mut self, prompt: &str, reviewed: bool) {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        if self.state.exit_command(prompt) {
            self.keep_external_exit(prompt);
            return;
        }
        if super::attachments::attachment_command(prompt).is_some()
            || self.state.pending_files.has_recordings()
        {
            self.state.push_notice(
                NoticeKind::Warning,
                "Type /attach and one path directly in the terminal, then press Enter to stage a file.",
            );
            return;
        }
        if super::mcp_prompt::command(prompt).is_some() {
            self.state.push_notice(
                NoticeKind::Warning,
                "Review MCP prompts in the terminal. Startup arguments are not accepted.",
            );
            return;
        }
        if super::credentials::reserved(prompt) {
            self.state.push_notice(
                NoticeKind::Warning,
                "Open /connect or /secret in the terminal. Startup arguments are not accepted.",
            );
            return;
        }
        if prompt
            .split_whitespace()
            .next()
            .is_some_and(|name| name.eq_ignore_ascii_case("/paste-image"))
        {
            // The synthetic Enter below is not permission to read the
            // clipboard. Require a fresh interactive composer action.
            let extra = self
                .state
                .fixed_leader_hint("y")
                .map_or_else(String::new, |key| format!(" or {key}"));
            self.state.push_notice(
                NoticeKind::Warning,
                format!("Use /paste-image{extra} in the terminal to read the clipboard."),
            );
            return;
        }
        if let Some(warning) = self.state.direct_prompt_warning(prompt) {
            self.state.push_notice(NoticeKind::Warning, warning);
            return;
        }
        if super::clipboard::command(prompt) {
            self.state
                .push_notice(NoticeKind::Warning, super::clipboard::DIRECT);
            return;
        }
        if super::excerpt::command(prompt) {
            self.state
                .push_notice(NoticeKind::Warning, super::excerpt::DIRECT);
            return;
        }
        if super::goal::command(prompt) {
            self.state
                .push_notice(NoticeKind::Warning, super::goal::DIRECT);
            return;
        }
        if super::aside::command(prompt) {
            self.state.push_notice(
                NoticeKind::Warning,
                "Open /btw in the terminal to review a side question.",
            );
            return;
        }
        if session_settings::command(prompt) {
            self.state.push_notice(
                NoticeKind::Warning,
                "Open /handoffs in the full terminal to review chat actions.",
            );
            return;
        }
        if self.state.native_diff(prompt) {
            self.state.push_notice(
                NoticeKind::Warning,
                "Open /diff interactively to review changes.",
            );
            return;
        }
        if !reviewed {
            self.state.composer.set_external_prompt(prompt);
        }
        if self.state.fast_prompt(prompt).is_some() {
            self.state.push_notice(
                NoticeKind::Warning,
                "Review /fast in the terminal before sending. No request was made.",
            );
            return;
        }
        self.handle_terminal_event(Event::Key(KeyEvent::new(
            KeyCode::Enter,
            KeyModifiers::NONE,
        )))
        .await;
        // A startup prompt is not a keypress granting terminal access.
        self.editor_owner = None;
        if self.terminal_action.take().is_some() {
            self.editor_notice();
        }
    }

    fn editor_notice(&mut self) {
        let key = self.state.short_hint("prompt.editor", "Ctrl+X E", "");
        let message = if key.is_empty() {
            "Draft kept. Type /editor to start a fresh draft in the editor.".to_owned()
        } else {
            format!("Draft kept. Use {key} with a visible draft in this chat.")
        };
        self.state.push_notice(NoticeKind::Warning, message);
    }

    fn take_editor_owner(&mut self, slash: bool) -> Option<Box<EditorField>> {
        self.editor_owner
            .take()
            .filter(|owner| owner.current(self, slash))
    }

    fn handoff(
        &mut self,
        action: TerminalAction,
        terminal: &mut TuiTerminal,
    ) -> Result<(), TuiError> {
        let owner = match action {
            TerminalAction::Editor { slash } => self.take_editor_owner(slash),
            #[cfg(unix)]
            TerminalAction::Suspend => None,
        };
        if self.active_job.is_some()
            || self.state.busy
            || self.state.cancelling
            || self.state.pending_secret.is_some()
            || self.state.pending_permission.is_some()
            || self.state.pending_question.is_some()
            || self.state.user_shell != UserShell::Off
            || self.state.overlay.is_modal()
        {
            return Ok(());
        }
        match action {
            TerminalAction::Editor { slash } => {
                let Some(owner) = owner else {
                    return Ok(());
                };
                let editor = self
                    .secret_store
                    .redaction_values(&self.runtime.workspace_root)
                    .map_err(|_| "Unable to check saved secrets. Draft kept.")
                    .and_then(|secrets| {
                        super::editor::PromptEditor::prepare(
                            &self.runtime.loaded,
                            &self.runtime.workspace_root,
                            secrets,
                            &self.state.composer.text(),
                            slash,
                        )
                    });
                let result = match editor {
                    Ok(editor) => super::terminal::handoff(terminal, || editor.run())?,
                    Err(error) => Err(error),
                };
                match result {
                    Ok(_) if !owner.current(self, slash) => self.state.push_notice(
                        NoticeKind::Warning,
                        "The chat or draft changed. The editor result was discarded.",
                    ),
                    Ok(text) => match self.state.composer.accept_editor_text(&text) {
                        Ok(()) => {
                            self.state.pin_mcp_draft();
                        }
                        Err(warning) => self.state.push_notice(NoticeKind::Warning, warning),
                    },
                    Err(error) => self.state.push_notice(NoticeKind::Warning, error),
                }
            }
            #[cfg(unix)]
            TerminalAction::Suspend => {
                if let Err(message) = super::terminal::handoff(terminal, super::terminal::suspend)?
                {
                    self.state.push_notice(NoticeKind::Warning, message);
                }
            }
        }
        Ok(())
    }

    /// Run the event loop until the user quits, then shut down MCP/LSP children
    /// and return the exit code derived from the last turn.
    pub(crate) async fn run(self, terminal: TuiTerminal) -> Result<i32, TuiError> {
        self.run_after_connect(terminal, None)
            .await
            .map(|(code, _)| code)
    }

    pub(crate) async fn run_after_connect(
        mut self,
        mut terminal: TuiTerminal,
        startup: Option<Startup>,
    ) -> Result<(i32, Option<ResumeHint>), TuiError> {
        // The event loop can replace the host. Consent belongs only to
        // the exact starting checkout and its original session.
        let starting_checkout = Arc::downgrade(&self.checkout_owner);
        let mut confirmed = None;
        let hint = self
            .options
            .resume_hint
            .then(|| std::mem::take(&mut self.mini_splash));
        if self.runtime.mcp_outcomes.iter().any(|outcome| {
            matches!(
                outcome,
                opencode_integrations::mcp::McpServerOutcome::Failed { .. }
            )
        }) {
            self.state.push_notice(
                NoticeKind::Warning,
                "MCP server unavailable. Use /status mcp to review connections.",
            );
        }
        // Keep the listener alive through child shutdown. A hangup can
        // arrive alongside EOF or an I/O error on the private terminal.
        let (signals, input) = match startup {
            Some(Startup::Connecting(draft)) => {
                let (signals, input) = draft.attach(&mut self.state);
                (Ok(signals), Some(input))
            }
            Some(Startup::Reviewed(review)) => (Ok(review.into_signals()), None),
            None => (super::terminal::ExitSignals::listen(), None),
        };
        let (result, signals) = match signals {
            Ok(signals) => {
                self.restore_open_tabs();
                let result = self
                    .event_loop(&mut terminal, &signals, input, &mut confirmed)
                    .await;
                let code = if let Some(signal) = signals.received() {
                    self.quitting = true;
                    self.cancel_active_work();
                    self.cancel_live_tabs();
                    Ok(128 + signal)
                } else {
                    result
                };
                (code, Some(signals))
            }
            Err(error) => (Err(TuiError::Io(error)), None),
        };
        if !self.state.terminals.shutdown().await {
            tracing::warn!("Terminal shutdown did not complete cleanly");
        }
        if result.is_ok() {
            self.checkpoint_open_tabs();
        }
        self.finish_update_on_exit().await;
        self.cancel_live_tabs();
        self.file_index.cancel();
        self.active_excerpt = None;
        self.state.saved_search = None;
        // T101: resolve any still-waiting `question` tool as cancelled before
        // shutting the runtime down.
        self.questions.cancel_all();
        // T111: same for any still-waiting `request_secret` prompt.
        self.secrets.cancel_all();
        // T81: leaving the TUI is the end of the process: stop any background
        // shells started in this workspace before reaping MCP/LSP children.
        self.runtime.shutdown_background_shells().await;
        self.release_parked_shells();
        self.runtime.shutdown().await;
        #[cfg(windows)]
        crate::cli::distribution::interactive::finish();
        let code = result?;
        let line = hint.and_then(|hint| {
            let review = confirmed.as_ref()?;
            if code != 0
                || !starting_checkout.ptr_eq(&Arc::downgrade(&self.checkout_owner))
                || !self.splash_current(review)
                || signals.as_ref()?.received().is_some()
            {
                return None;
            }
            hint.exit_lines(&self.state, terminal.size().ok()?, review, || {
                self.first_resume_prompt(review)
            })
            .filter(|_| {
                self.splash_current(review)
                    && signals.as_ref().is_some_and(|s| s.received().is_none())
            })
            .map(ResumeHint)
        });
        Ok((code, line))
    }

    fn choosing_from_picker(&self, event: &Event) -> bool {
        use crossterm::event::{KeyCode, KeyEventKind};
        !self.state.overlay.is_none()
            && self.state.prompt_available()
            && (matches!(event, Event::Key(key) if key.kind != KeyEventKind::Release
                && matches!(key.code, KeyCode::Enter | KeyCode::Tab))
                || (matches!(
                    self.state.overlay,
                    Overlay::Model { .. } | Overlay::Stash { .. } | Overlay::SavedDrafts(_)
                ) && matches!(event,Event::Mouse(mouse) if mouse.kind==crossterm::event::MouseEventKind::Up(crossterm::event::MouseButton::Left))))
    }

    // A resize may arrive after an unrelated redraw has already exposed
    // the new layout. Drain typeahead against the old physical geometry
    // before replacing a price, tool or question review.
    fn drain_before_redraw(&self) -> bool {
        self.awaiting_confirmation_frame()
            // Right buffered with F10 or a selection move predates this
            // memory row. Other list actions keep their ordinary routing.
            || self.state.awaiting_memory_read()
            // A Ctrl+B buffered together with a new query or cursor move
            // predates the highlighted excerpt. Only a fresh key can use it.
            || (self.state.find_ask.is_none() && self.state.may_ask_found())
            || matches!(self.state.overlay, Overlay::Fast(_) | Overlay::ConfirmExit)
            || self.state.question_page.is_some()
            || self.state.restored_review().is_some()
            || self.state.painted_tool.is_some()
            // The narrow view has been painted but may hide Stop and run.
            // Handle queued keys before a tick or resize reveals that action.
            || matches!(self.state.overlay, Overlay::PendingSteers(_))
    }

    /// Delay the first *armed* frame while terminal input predates it.
    /// The normal key handlers still own that input, including immediate
    /// cancellation. The next stage (or page) must earn its own fresh key.
    fn awaiting_confirmation_frame(&self) -> bool {
        if self.note_captures_input() || self.state.terminals.waiting() {
            return true;
        }
        // Only lists can paint a pointer target. Rename and delete replace
        // the list with their own editor or exact deletion confirmation.
        let pointer_list = match &self.state.overlay {
            Overlay::Tabs { .. } => true,
            Overlay::Sessions { action, .. } => action.is_browse(),
            Overlay::Workspaces(menu) => menu.can_page(),
            _ => false,
        };
        if matches!(self.state.overlay, Overlay::Model { .. }) && self.state.awaiting_model_effort()
            || matches!(&self.state.overlay, Overlay::Settings(menu) if menu.shortcuts.is_some() && menu.key_screen.is_none())
            || self.completion_pointer.waiting
            || self.state.context_paint_pending()
            || self
                .state
                .current_agent_menu()
                .is_some_and(|menu| !menu.painted)
            || matches!(&self.state.overlay, Overlay::Debug(view) if view.awaiting_highlight())
            || self
                .state
                .skill_menu
                .as_ref()
                .is_some_and(|m| m.focused && m.pointer.waiting())
            || self.state.history_barrier
            || self.state.awaiting_navigation_page()
            || self.state.picker_barrier
            || self.state.tabs.button_barrier
            || self.state.clipboard_barrier
            || self.state.awaiting_drag_highlight()
            || self.state.current_saved_search().is_some_and(|menu| {
                !menu.painted && !menu.detail && menu.pending.is_none() && !menu.query.is_empty()
            })
            || self.state.awaiting_question_frame()
            || self.state.busy_line.is_some()
            || self.state.awaiting_tool_frame()
            || self.state.awaiting_transcript_choice()
            || self.state.palette_pointer.awaiting_frame()
            || self
                .state
                .compaction_review()
                .is_some_and(|review| review.screen.is_none())
            || self.state.tab_pointer.awaiting_scroll()
            || self.state.tab_pointer.awaiting_control()
            || (pointer_list
                && self.state.view.mouse_capture
                && self
                    .state
                    .tabs
                    .picker
                    .as_ref()
                    .is_none_or(|frame| frame.waiting()))
            || (matches!(self.state.overlay, Overlay::Tabs { closed: false, .. })
                && self.state.tabs.action_frame.is_none())
            || (self.state.remembering_setting() && self.state.tabs.memory_frame.is_none())
            || self.state.restored_review().is_some_and(|r| !r.painted)
            || self.state.visible_timeline_review().is_some_and(|review| {
                !review.visible
                    && !matches!(
                        review.rewind,
                        Some(super::find::timeline::Rewind::Checking(_))
                    )
            })
        {
            return true;
        }
        match &self.state.overlay {
            Overlay::Sessions { query, action, .. }
                if action.is_browse() && super::sessions::chat_literal_id(query).is_some() =>
            {
                self.state
                    .local_scope
                    .as_ref()
                    .is_some_and(|view| view.painted.is_none())
                    && self.state.selected_session_record().is_some()
            }
            Overlay::Workspaces(menu) if menu.list.is_chats() && menu.reviewed_id().is_some() => {
                menu.visible_chat.is_none() && menu.selection().is_some()
            }
            Overlay::Tabs {
                matches,
                selected,
                closed,
                query,
                painted: None,
                filter_rejected: false,
            } => matches.get(*selected).is_some_and(|id| {
                (!closed && *id != self.session_id)
                    || super::sessions::literal_id(query) == Some(*id)
            }),
            Overlay::ToolOutput(menu) => menu.awaiting_copy_frame(),
            Overlay::Stash {
                deleting: false, ..
            } => self.state.paged_draft_waiting(),
            Overlay::SavedDrafts(panel) => !panel.visible && panel.pending.is_none(),
            Overlay::Excerpt(review)
                if matches!(
                    review.phase,
                    super::excerpt::Phase::Confirm
                        | super::excerpt::Phase::Preview(_)
                        | super::excerpt::Phase::Reference(_)
                        | super::excerpt::Phase::Choosing(_)
                ) =>
            {
                !review.visible
            }
            Overlay::Fast(review) => review.screen.is_none(),
            Overlay::ConfirmExit => self.state.exit_frame.is_none(),
            Overlay::Fork(menu) => {
                menu.pointer.waiting() || menu.preview.is_some() && !menu.visible
            }
            Overlay::PendingSteers(menu) => menu.screen.is_none(),
            Overlay::Media(menu) if menu.removing() => !menu.confirmation_visible,
            Overlay::TurnRedo(menu) => menu.screen.is_none(),
            Overlay::ChatCopy(menu) => menu.screen.is_none() && !menu.interrupted,
            Overlay::DirectoryCopy(menu) => menu.screen.is_none(),
            Overlay::AttachmentReview(menu) => menu.screen.is_none(),
            Overlay::Workers(menu) => {
                menu.pointer.waiting
                    || (menu.filter_text().is_some() && !menu.visible && menu.pending.is_none())
            }
            Overlay::Jobs(menu) => {
                menu.pointer.waiting || menu.output.is_some() && menu.screen.is_none()
            }
            Overlay::Credentials(form) => !form.visible,
            Overlay::Export(menu) => {
                menu.screen.is_none()
                    && (matches!(menu.phase, super::export::Phase::Review(_))
                        || menu.saved.is_some())
            }
            Overlay::Handoffs(menu) => !menu.visible,
            Overlay::Mcp(menu) => {
                menu.ticket.is_some() && !menu.working && !menu.visible && !menu.paste_blocked
            }
            Overlay::McpPrompt(menu) => menu.awaiting_frame(),
            Overlay::Goal(menu) => {
                !menu.paint.visible && !matches!(menu.phase, super::goal::Phase::Edit)
            }
            Overlay::Aside(menu) => {
                !menu.paint.visible
                    && (menu.saved.panel.is_some()
                        || matches!(
                            menu.phase,
                            super::aside::Phase::Review(_)
                                | super::aside::Phase::Lookup(..)
                                | super::aside::Phase::Answer(..)
                        ))
            }
            _ if self.state.reviewing_delete() => !self.state.delete_frame_current(),
            _ => {
                self.state.awaiting_update_frame()
                    || self.state.awaiting_approval_frame()
                    || self.state.awaiting_queue_frame()
            }
        }
    }

    fn window_session_title(&self) -> Option<String> {
        let state = &self.state;
        if !self.options.show_chat_title
            || !state.view.terminal_title
            || self.options.mini_scrollback
            || !self.directory_owner()
        {
            return None;
        }
        let row = self.prompt_owner(self.session_id)?;
        if row.title != state.session_title || row.title.len() > 256 {
            return None;
        }
        let guard = self.copy_guard().ok()?;
        let title = if row.title.trim().is_empty() {
            "New session".to_owned()
        } else {
            // Only use a complete visible conversation. Do not load hidden
            // messages to inspect whether a title copies the first prompt.
            if state
                .mini_replay
                .is_some_and(|limit| state.transcript.len() >= limit)
                || !state
                    .transcript
                    .iter()
                    .any(|m| matches!(m,TranscriptEntry::Assistant{text,..} if !text.is_empty()))
            {
                return None;
            }
            let (_, text) = self.first_title_prompt(&guard)?;
            if !super::mini::splash::safe_name(&row.title, text)
                || !guard.automatic(&row.title)
                || !guard.allows_attachment(&row.title)
            {
                return None;
            }
            if row.title.chars().count() > 40 {
                let mut name: String = row.title.chars().take(37).collect();
                name.push_str("...");
                name
            } else {
                row.title.clone()
            }
        };
        let label = format!("TruongCode - {title}");
        if !guard.automatic(&label)
            || !guard.allows_attachment(&label)
            || !self.splash_current(&(row, guard))
        {
            return None;
        }
        Some(label)
    }

    /// Only use a visible, committed first request. A draft, a partial
    /// replay or a prompt that no longer matches storage gets no hint.
    fn first_resume_prompt(&self, (row, guard): &super::mini::splash::Review) -> Option<&str> {
        let state = &self.state;
        if !state.tab_idle()
            || state.mini_replay.is_some_and(|limit| state.transcript.len() >= limit)
            || !state.transcript.iter().any(|entry| {
                matches!(entry, TranscriptEntry::Assistant { text, .. } if !text.trim().is_empty())
            })
        {
            return None;
        }
        let ((id, created), text) = self.first_title_prompt(guard)?;
        let source = self
            .runtime
            .repository
            .read_user_request(&row.workspace_path, row.id, row.created_at, id, created)
            .ok()??;
        matches!(source.message().parts.as_slice(),
            [MessagePart::Text { text: saved }] if saved == text
        )
        .then_some(text)
    }

    fn splash_review(&self) -> Option<super::mini::splash::Review> {
        if !self.options.mini_splash || !self.options.mini_scrollback || !self.directory_owner() {
            return None;
        }
        Some((self.prompt_owner(self.session_id)?, self.copy_guard().ok()?))
    }

    fn splash_current(&self, (row, guard): &super::mini::splash::Review) -> bool {
        // The foreground key was confirmed. The ordinary copy guard rejects
        // all new requests after quit, so revalidate this exact receipt.
        self.session_id == row.id
            && self.workspace_identity_matches()
            && row.workspace_path == self.runtime.workspace_key
            && self.state.active_agent == self.active_agent
            && self
                .runtime
                .repository
                .get_session_agent(row.id)
                .is_ok_and(|agent| agent == self.active_agent)
            && self.visible_copy_owner(row)
            && matches!(self.runtime.repository.get_session(row.id), Ok(Some(actual)) if actual == *row)
            && Guard::new(&self.runtime, &self.secret_store).as_ref() == Ok(guard)
    }

    async fn event_loop(
        &mut self,
        terminal: &mut TuiTerminal,
        signals: &super::terminal::ExitSignals,
        startup_input: Option<Input>,
        confirmed: &mut Option<super::mini::splash::Review>,
    ) -> Result<i32, TuiError> {
        use super::editor_context::connection::{launch_port, Client};
        let port = launch_port();
        let start_root = self.runtime.workspace_root.clone();
        let mut client = None;
        let mut input = match startup_input {
            Some(existing) => existing,
            None => Input::new()?,
        };
        self.state
            .debug
            .startup_bar(std::env::var_os("OPENCODE_CHANNEL").as_deref());
        let mut preferences = super::display::live::Watch::new();
        let keyboard = super::terminal::keyboard::Keyboard::detect();
        let mut terminals = tokio::time::interval(Duration::from_millis(33));
        terminals.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut live = tokio::time::interval(TICK_INTERVAL);
        live.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut ticker = tokio::time::interval(TICK_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // Restoring Windows selection mode can disable ENABLE_WINDOW_INPUT
        // and with it resize events. Poll only in idle Mini without capture.
        let mut resize = tokio::time::interval(Duration::from_millis(500));
        resize.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut dirty = true;
        // enter_terminal enables capture on both Unix and Windows.
        let mut mouse_capture = true;
        let mut title_failed = false;
        let mut window_title =
            super::terminal::title::Window::new(&self.state, self.options.show_chat_title);
        let mut cursor_enabled = super::terminal::cursor::enabled();
        let mut emoji_setting = None;
        let mut graphics = super::terminal::graphics::Screen::default();
        let mut bell = super::terminal::attention::Screen::default();
        let mut status = super::terminal::program_status::Screen::default();
        let mut colors = super::theme::colors::ColorOverride::default();
        // Keep this binding outside Host. Project switches replace the
        // host, but never inherit consent to retain another conversation.
        let mut mini = super::mini::Surface::new(
            &self.state,
            self.options.mini_scrollback && super::terminal::inline::supported(),
        );
        if let Some(surface) = &mut mini {
            surface.splash = std::mem::take(&mut self.mini_splash);
        }
        let shutdown = signals.wait();
        tokio::pin!(shutdown);
        while signals.received().is_none() {
            if std::mem::take(&mut self.keys_saved) {
                preferences.invalidate();
            }
            if let Some(save) = self.view_saved.take() {
                preferences.record(save);
            }
            self.expire_turn_redo();
            self.retire_update();
            self.sync_workers();
            self.sync_jobs();
            dirty |= self.sync_shell_activity();
            dirty |= self.sync_terminals();
            dirty |= self.refresh_pip(Instant::now(), false);
            if self.state.leader_at.is_some() && !self.state.leader_available() {
                self.state.interrupt_leader();
                dirty = true;
            }
            if self.state.view.file_context && self.runtime.workspace_root == start_root {
                if client.is_none() {
                    client = port.map(Client::start);
                }
            } else {
                client = None;
                self.state.editor_context = None;
            }
            // A key already waiting before a new prompt was drawn cannot
            // confirm it. Leave the prompt unarmed until typeahead drains.
            let buffered = if dirty && self.drain_before_redraw() {
                input.buffered().await?
            } else {
                false
            };
            if dirty && !buffered {
                self.state.model_menu.current_effort = self.runner.config().reasoning_effort;
                self.state.colors.interactive = true;
                if self.state.busy_line.is_some()
                    && !self
                        .state
                        .busy_line_belongs(&self.checkout_owner, self.active_job)
                {
                    self.state.busy_line = None;
                }
                colors.apply(self.state.colors, self.state.frame_colors());
                self.prepare_file_search(true);
                self.refresh_worker_launches();
                self.refresh_interruption_notice();
                self.refresh_saved_aside_page();
                self.refresh_selection_page();
                self.refresh_lookup_page();
                self.expire_compact_preview();
                if !title_failed
                    && window_title
                        .update(&self.state, || self.window_session_title())
                        .is_err()
                {
                    title_failed = true;
                    self.state.push_notice(
                        NoticeKind::Warning,
                        "Could not update this terminal's title.",
                    );
                }
                emoji_setting = None;
                let native = if let Some(surface) = &mut mini {
                    surface.draw(
                        terminal,
                        &self.state,
                        !self.state.busy && self.active_job.is_none(),
                        &mut mouse_capture,
                        || {
                            let stored = self
                                .secret_store
                                .redaction_values(&self.runtime.workspace_root)
                                .ok()?;
                            super::editor::protected_values(&self.runtime.loaded, stored).ok()
                        },
                        || self.splash_review(),
                    )?
                } else {
                    false
                };
                // Mini may just have changed screens. Kitty keeps a
                // separate keyboard stack for each screen.
                keyboard.sync(terminal.backend_mut(), self.state.monochrome())?;
                let mut startup_ready = false;
                if native {
                    self.copy_frame = None;
                    self.state.find_ask = None;
                    self.undo_frame = None;
                    self.state.debug.mark_local_bar(false);
                    self.state.failure = None;
                    self.state.tabs.spinner.due = None;
                    self.background_pointer = None;
                    self.state.goal_hint = None;
                    self.queue_pointer = None;
                    self.keyboard_queue = None;
                    self.state.queue_labels = Default::default();
                    self.paste_pointer = None;
                    self.attachment_pointer = None;
                    self.prompt_wheel = None;
                    self.state.composer_targets = None;
                    self.state.composer_pointer = None;
                    self.state.completion_labels = None;
                    self.completion_pointer = Default::default();
                    self.state.latest_pointer = None;
                    self.state.directory_pointer = None;
                    self.state.tool_pointer = None;
                    self.state.tab_mention = None;
                    self.state.close_activity();
                    self.state.history_barrier = false;
                    self.state.picker_barrier = false;
                    self.state.clipboard_barrier = false;
                    self.state.selection.clear();
                    self.state.prompt_images = None;
                    self.state.tab_pointer.clear();
                    self.state.tabs.picker = None;
                    self.state.scrollbar_input = None;
                } else {
                    if cursor_enabled
                        && super::terminal::cursor::update(terminal.backend_mut(), self.state.view)
                            .is_err()
                    {
                        cursor_enabled = false;
                        let _ = super::terminal::cursor::restore(terminal.backend_mut());
                        self.state.push_notice(
                            NoticeKind::Warning,
                            "Could not set this terminal's cursor.",
                        );
                    }
                    if mouse_capture != self.state.view.mouse_capture {
                        if super::terminal::set_mouse_capture(
                            terminal.backend_mut(),
                            self.state.view.mouse_capture,
                        )
                        .is_ok()
                        {
                            mouse_capture = self.state.view.mouse_capture;
                        } else {
                            self.state.view.mouse_capture = mouse_capture;
                            self.state.push_notice(NoticeKind::Warning, "Could not change mouse capture in this terminal. Use PgUp and PgDn to scroll.");
                        }
                    }
                    self.recheck_hovered_reply();
                    let mut tiles = Vec::new();
                    let direct = self.options.kitty_graphics && !self.options.mini_scrollback;
                    let completed = terminal
                        .draw(|frame| {
                            self.sync_prompt_images(frame.area());
                            self.prepare_session_images();
                            render::draw_interactive(frame, &mut self.state);
                            if direct {
                                tiles = render::graphics::collect(frame, &self.state);
                            }
                        })
                        .map_err(TuiError::Io)?;
                    startup_ready = self.state.debug.finish_startup();
                    self.paint_background_hint(completed.area.as_size());
                    self.paint_queue_labels(completed.area.as_size());
                    self.paint_copy_frame(completed.area.as_size());
                    self.paint_find_ask();
                    self.paint_interruption_frame(completed.buffer);
                    self.paint_paste_labels(completed.area.as_size());
                    self.paint_completions(completed.area.as_size());
                    if !self.options.mini_scrollback && !self.quitting {
                        emoji_setting = super::terminal::emoji::SettingFrame::capture(
                            &self.state,
                            completed.area.as_size(),
                        );
                    }
                    self.review_screen
                        .painted(completed.area.as_size(), &self.state);
                    self.request_session_image();
                    graphics.sync(terminal.backend_mut(), tiles)?;
                }
                self.state.note_barrier = false;
                self.state.terminals.painted_chat();
                // Mini's replay limit only affects loading history. A live turn in
                // its private screen can still publish anonymous activity.
                let interactive = !native && !self.quitting && !self.options.mini_scrollback;
                let results = interactive
                    && self.state.view.terminal_status == super::display::TerminalStatus::Results;
                let mode = if !interactive || self.options.mini_replay.is_some() {
                    super::display::Bell::Off
                } else {
                    self.state.view.bell
                };
                let alerts = interactive && self.state.view.desktop_alerts;
                let signal = self.take_attention(interactive, bell.blurred());
                if bell.update(mode, signal, results, alerts).is_err() {
                    self.state.push_notice(
                        NoticeKind::Warning,
                        "Terminal alerts are unavailable for this run.",
                    );
                }
                let enabled = interactive && self.state.view.terminal_status.enabled();
                if !results {
                    self.bells.result = None;
                    for tab in &mut self.state.tabs.open {
                        tab.terminal_result = None;
                    }
                }
                if status
                    .update(enabled, || self.program_reports(results, bell.blurred()))
                    .is_err()
                {
                    self.state.push_notice(
                        NoticeKind::Warning,
                        "Terminal status is unavailable for this run.",
                    );
                }
                if startup_ready && !self.quitting {
                    continue;
                }
                dirty = false;
            }
            if self.quitting {
                break;
            }
            // Retire hints and private location details even while idle.
            let leader = self.state.leader_deadline();
            let forget = self.state.file_menu.forget_deadline();
            let failure = self.state.failure.as_ref().map(|notice| notice.until);
            let folder = self.state.status_deadline();
            let approvals = self.state.approval_deadline();
            let release = self.state.update_deadline();
            let hover = self
                .state
                .tab_pointer
                .hover_deadline()
                .or_else(|| self.state.tab_pointer.marquee_deadline());
            let spinner = self.state.tabs.spinner.due;
            let tab_step = hover.into_iter().chain(spinner).min();
            let follow = self.job_follow_deadline();
            if !self.state.playable() {
                if let Overlay::Media(menu) = &mut self.state.overlay {
                    menu.motion.pause();
                }
            }
            let animation = self.state.animation_deadline();
            let wake = leader
                .into_iter()
                .chain(forget)
                .chain(folder)
                .chain(failure)
                .chain(approvals)
                .chain(release)
                .min();
            tokio::select! {
                biased;
                _ = &mut shutdown => break,
                _ = async {
                    if let Some(deadline) = wake {
                        tokio::time::sleep_until(deadline.into()).await;
                    }
                }, if wake.is_some() => {
                    if wake == leader {self.state.leader_at = None;}
                    if wake == forget {self.state.file_menu.cancel_forget();}
                    if wake == folder {self.state.status_folder = None;}
                    if wake == failure {self.state.failure = None;}
                    if wake == release {
                        self.state.close_overlay();
                        self.state.push_notice(NoticeKind::Warning, update::EXPIRED);
                    }
                    if wake == approvals {
                        self.state.close_overlay();
                        self.state.push_notice(NoticeKind::Warning,"Approval review expired. Reopen /approvals.");
                    }
                    dirty = true;
                }
                result=update::next(&mut self.update) => {
                    self.finish_update(result);
                    dirty=true;
                }
                maybe_input = input.next() => {
                    // A buffered approval can wake the loop before the idle
                    // shutdown timer. Respect an already received signal.
                    if signals.received().is_some() {
                        break;
                    }
                    match maybe_input {
                        Some(Ok(mut event)) => {
                            bell.input(&event);
                            if let Some(frame) = emoji_setting {
                                use super::terminal::emoji::{measure, SettingFrame};
                                if SettingFrame::requested(&event) {
                                    emoji_setting = None;
                                    // next() has finished its read. A clear buffer
                                    // leaves no pending Unix poll. On Windows,
                                    // position() uses the console API directly.
                                    if !dirty && Some(frame) == SettingFrame::capture(&self.state, terminal.size()?)
                                        && !input.buffered().await?
                                    {
                                        match measure(terminal)? {
                                            // Local to this terminal, like the startup
                                            // flag. Never save an inferred preference.
                                            Some(wide) => self.state.view.wide_emoji = wide,
                                            None => self.state.push_notice(NoticeKind::Warning, "Could not measure emoji width. Kept the previous setting."),
                                        }
                                    }
                                    dirty = true;
                                    continue;
                                }
                            }
                            // PTY input is admitted only here, from the real
                            // foreground reader. CLI prompts and synthetic
                            // chat actions never pass through this route.
                            if self.note_captures_input() && matches!(event,Event::Key(_)|Event::Mouse(_)|Event::Paste(_)){
                                let physical=terminal.size()?;
                                if let Some(note)=&mut self.state.permission_note{
                                    if note.painted!=Some(physical){ note.painted=None; }
                                }
                                dirty|=self.handle_terminal_event(event).await;
                                continue;
                            }
                            if self.state.terminals.private()
                                && self.terminal_input(&event, terminal.size()?, mouse_capture) {
                                self.state.goal_hint = None;
                                if let Event::Paste(text) = &mut event {
                                    zeroize::Zeroize::zeroize(text);
                                }
                                dirty = true;
                                continue;
                            }
                            if matches!(event, Event::Key(crossterm::event::KeyEvent{code:crossterm::event::KeyCode::Right,..})) {
                                if let Some(typed) = self.state.command_input.as_mut() {
                                    typed.check_size(terminal.size()?);
                                }
                            }
                            if self.state.overlay.is_completion()
                                && (matches!(event, Event::Mouse(_) | Event::Key(crossterm::event::KeyEvent{code:crossterm::event::KeyCode::Enter|crossterm::event::KeyCode::Tab,..}))
                                    || matches!(event, Event::Key(key) if self.state.keymap.popup_key(key).is_some()))
                                && self.completion_pointer.screen_changed(terminal.size()?)
                            {
                                self.completion_pointer.invalidate();
                                dirty=true;
                                continue;
                            }
                            if matches!(&self.state.overlay, Overlay::Palette(menu) if menu.review.is_none())
                                && self.state.palette_pointer.check_screen(terminal.size()?, mouse_capture)
                                && (matches!(event, Event::Mouse(_))
                                    || matches!(&event, Event::Key(key) if key.code == crossterm::event::KeyCode::Enter))
                            {
                                dirty = true;
                                continue;
                            }
                            if self.state.exit_frame.is_some() {
                                dirty |= self.state.check_exit_screen(terminal.size()?);
                            }
                            if let Overlay::Fast(review) = &mut self.state.overlay {
                                dirty |= review.check_screen(terminal.size()?);
                            }
                            if let Overlay::Fork(menu) = &mut self.state.overlay {
                                if menu.pointer.screen_changed(terminal.size()?) {
                                    menu.visible = false;
                                    dirty = true;
                                    if matches!(event, Event::Mouse(_))
                                        || matches!(&event, Event::Key(k) if k.code == crossterm::event::KeyCode::Enter)
                                    {
                                        continue;
                                    }
                                }
                            }
                            if let Some(menu) = self.state.agent_menu.as_deref_mut() {
                                if menu.pointer.screen_changed(terminal.size()?) {
                                    menu.painted = false;
                                }
                            }
                            if matches!(self.state.overlay,Overlay::Model{..}) {
                                self.state.model_menu.check_screen(terminal.size()?);
                            }
                            if let Overlay::Settings(menu) = &mut self.state.overlay {
                                if menu.key_screen.is_some() {
                                    menu.check_keys(terminal.size()?);
                                }
                            }
                            if let Some(menu) = &mut self.state.skill_menu {
                                menu.pointer.check_screen(terminal.size()?);
                            }
                            if matches!(self.state.overlay, Overlay::Stash { .. } | Overlay::SavedDrafts(_)) {
                                self.state.check_draft_screen(terminal.size()?);
                            }
                            if self.state.navigation_page.is_some() || self.state.find_ask.is_some() {
                                self.state.check_navigation_screen(terminal.size()?);
                            }
                            if let Overlay::Update(menu) = &mut self.state.overlay {
                                menu.check_screen(terminal.size()?);
                            }
                            if let Overlay::Export(menu) = &mut self.state.overlay {
                                menu.check_screen(terminal.size()?);
                            }
                            if self.copy_frame.is_some() || self.copy_prefix.is_some() || self.undo_frame.is_some() {
                                let screen=terminal.size()?;
                                self.check_copy_screen(screen);
                                if self.undo_frame.as_ref().is_some_and(|frame|frame.screen!=screen){
                                    self.undo_frame=None;
                                }
                            }
                            if let Overlay::ChatCopy(menu) = &mut self.state.overlay {
                                if menu.screen != Some(terminal.size()?) {
                                    menu.screen = None;
                                }
                            }
                            if let Overlay::DirectoryCopy(menu) = &mut self.state.overlay {
                                menu.check_screen(terminal.size()?);
                            }
                            if let Overlay::AttachmentReview(menu) = &mut self.state.overlay {
                                if menu.screen != Some(terminal.size()?) {
                                    menu.screen = None;
                                }
                            }
                            // A key can arrive before the terminal's resize event.
                            if let Overlay::Goal(menu) = &mut self.state.overlay {
                                menu.check_screen(terminal.size()?);
                            }
                            if let Overlay::Aside(menu) = &mut self.state.overlay {
                                menu.check_size(terminal.size()?);
                            }
                            if let Event::Key(key) = &event {
                                if self.state.selection.active() && super::clipboard::selection::ask_key(*key)
                                    && self.state.selection.moved_screen(terminal.size()?)
                                {
                                    dirty = true;
                                    continue;
                                }
                                if let Some(pointer) = &self.attachment_pointer {
                                    if pointer.screen != terminal.size()? {
                                        self.attachment_pointer = None;
                                    }
                                }
                                if self.state.displayed_directory_copy().is_some_and(|menu| menu.reveal_key(*key)) {
                                    if let Some(review) = self.prepare_directory_reveal(*key).await {
                                        let interrupted = input.reveal_interrupted().await? || signals.received().is_some();
                                        self.finish_directory_reveal(
                                            review, terminal.size()?, interrupted, super::docs::reveal,
                                        );
                                    }
                                    dirty = true;
                                    continue;
                                }
                            }
                            if let Overlay::Jobs(menu) = &mut self.state.overlay {
                                menu.check_screen(terminal.size()?);
                            }
                            if let Overlay::Mcp(menu) = &mut self.state.overlay {
                                if menu.visible {
                                    menu.check_screen(terminal.size()?);
                                }
                            }
                            if let Overlay::McpPrompt(menu) = &mut self.state.overlay {
                                if menu.visible() {
                                    menu.check_screen(terminal.size()?);
                                }
                            }
                            if let Overlay::Workers(menu) = &mut self.state.overlay {
                                menu.check_terminal_screen(terminal.size()?);
                            }
                            if let Some(link)=&mut self.state.tab_link {
                                if link.screen!=Some(terminal.size()?) {
                                    link.screen=None;
                                }
                            }
                            if matches!(&event, Event::Key(key) if key.code==crossterm::event::KeyCode::Enter) {
                                if let Some(target)=self.queue_pointer.as_ref().or(self.keyboard_queue.as_ref()) {
                                    if target.editor.is_some() && target.screen != terminal.size()? {
                                        self.queue_pointer=None;
                                        self.keyboard_queue=None;
                                    }
                                }
                            }
                            if let Overlay::Queue(menu)=&mut self.state.overlay {
                                if let Some(frame)=&menu.merge {
                                    if frame.screen!=terminal.size()? {
                                        menu.merge=None;
                                    }
                                }
                            }
                            if let Overlay::ToolOutput(menu)=&mut self.state.overlay{
                                menu.check_screen(terminal.size()?);
                            }
                            if let Some(frame)=self.state.tabs.memory_frame{
                                if frame.screen!=terminal.size()? {
                                    self.state.tabs.memory_frame=None;
                                }
                            }
                            if let Overlay::Palette(menu) = &mut self.state.overlay {
                                if let Some(review) = &mut menu.history {
                                    if review.painted.map(|(size,_,_)|size) != Some(terminal.size()?) {
                                        review.painted = None;
                                    }
                                }
                                if let Some(review) = &mut menu.review {
                                    if review.screen != Some(terminal.size()?) {
                                        review.screen = None;
                                    }
                                }
                            }
                            if let Some(frame)=self.state.tabs.action_frame.as_ref(){
                                if frame.screen!=terminal.size()? {
                                    self.state.tabs.action_frame=None;
                                }
                            }
                            if self.state.lookup_screen.is_some(){
                                self.state.check_lookup_screen(terminal.size()?);
                            }
                            if let Some(target)=self.state.transcript_palette.as_ref(){
                                if target.screen!=terminal.size()? {
                                    self.state.transcript_palette=None;
                                }
                            }
                            if let Some(receipt)=self.state.tab_mention.as_ref() {
                                if receipt.screen!=terminal.size()? {
                                    self.state.tab_mention=None;
                                }
                            }
                            if let Some(target)=self.state.activity_target.as_ref().or(self.state.open_activity.as_ref()) {
                                if target.screen!=terminal.size()? {
                                    self.state.close_activity();
                                }
                            }
                            // A key and resize can become ready together in either order.
                            if let Overlay::Debug(view) = &mut self.state.overlay {
                                view.check_overview_size(terminal.size()?);
                            }
                            if self.review_screen.drawn.is_some() || self.state.painted_tool.is_some() {
                                self.review_screen.verify(terminal.size()?, &mut self.state);
                            }
                            if let Some(review) = self.state.timeline_menu_mut().and_then(|menu| menu.review.as_mut()) {
                                if review.screen.is_some() && review.screen != Some(terminal.size()?) {
                                    review.reset();
                                }
                            }
                            if let Overlay::TurnRedo(menu) = &mut self.state.overlay {
                                if menu.screen.is_some() && menu.screen != Some(terminal.size()?) {
                                    menu.reset();
                                }
                            }
                            if let Overlay::PendingSteers(menu) = &mut self.state.overlay {
                                if menu.screen.is_some() && menu.screen != Some(terminal.size()?) {
                                    menu.invalidate();
                                }
                            }
                            if matches!(event, Event::Key(_))
                                || matches!(&event, Event::Mouse(m) if m.kind != crossterm::event::MouseEventKind::Moved)
                            {
                                if self.state.pip.is_some() && self.state.check_pip(terminal.size()?) {
                                    // The prompt still owns normal text if the backend
                                    // resized before the corresponding event arrived.
                                    if !matches!(&event, Event::Key(key)
                                        if matches!(key.code,crossterm::event::KeyCode::Char(_))
                                        && (key.modifiers - crossterm::event::KeyModifiers::SHIFT).is_empty())
                                    {
                                        dirty = true;
                                        continue;
                                    }
                                }
                                if let Overlay::Media(menu) = &mut self.state.overlay {
                                    let size = terminal.size()?;
                                    if menu.frame.is_some_and(|frame| frame.screen != size)
                                        || !menu.pointer.check_screen(size)
                                    {
                                        menu.invalidate_frame();
                                        dirty = true;
                                        continue;
                                    }
                                    if !mouse_capture {
                                        menu.pointer.clear();
                                    }
                                }
                            }
                            if let Event::Mouse(mouse) = &event {
                                // The backend may have changed size before the
                                // corresponding resize event reached this stream.
                                use crossterm::event::MouseEventKind::{Down, Drag, Up, ScrollUp, ScrollDown, ScrollLeft, ScrollRight};
                                if mouse_capture && (matches!(mouse.kind, Down(_) | Drag(_) | Up(_))
                                    || ((self.prompt_wheel.is_some() || self.queue_pointer.as_ref().is_some_and(|p| p.list.is_some()))
                                        && matches!(mouse.kind, ScrollUp | ScrollDown))
                                    || ((self.state.tab_pointer.captures_tab_scroll() || self.state.tabs.picker.is_some())
                                        && matches!(mouse.kind, ScrollUp | ScrollDown | ScrollLeft | ScrollRight))) {
                                    let size=terminal.size()?;
                                    if self.state.sidebar.panel.as_ref().is_some_and(|panel|panel.screen!=size)
                                        || self.state.sidebar.meter.as_ref().is_some_and(|meter|meter.screen!=size) {
                                        self.state.retire_task_labels();
                                        dirty=true;
                                        continue;
                                    }
                                    if self.state.failure.as_ref().is_some_and(|banner| banner.moved_screen(size)) {
                                        self.state.failure = None;
                                        dirty = true;
                                        continue;
                                    }
                                    if self.state.selection.moved_screen(size)
                                        || self.state.tab_pointer.moved_screen(size)
                                        || self.state.tabs.picker.as_ref().is_some_and(|frame| frame.screen != size)
                                        || self.background_pointer.as_ref().is_some_and(|target| target.screen!=size)
                                        || self.state.goal_hint.is_some_and(|target| target.screen!=size)
                                        || self.queue_pointer.as_ref().is_some_and(|target| target.screen!=size)
                                        || self.paste_pointer.as_ref().is_some_and(|target| target.screen!=size)
                                        || self.attachment_pointer.as_ref().is_some_and(|target| target.screen!=size)
                                        || self.state.composer_pointer.as_ref().is_some_and(|target| target.screen!=size)
                                        || self.prompt_wheel.as_ref().is_some_and(|target| target.screen!=size)
                                        || self.state.latest_pointer.as_ref().is_some_and(|target|target.screen!=size)
                                        || self.state.directory_pointer.as_ref().is_some_and(|target|target.screen!=size)
                                        || self.state.tool_pointer.as_ref().is_some_and(|target| target.screen!=size)
                                    {
                                        self.background_pointer=None;
                                        self.state.goal_hint=None;
                                        self.queue_pointer=None;
                                        self.paste_pointer=None;
                                        self.attachment_pointer=None;
                                        self.state.composer_pointer=None;
                                        self.prompt_wheel=None;
                                        self.state.latest_pointer=None;
                                        self.state.directory_pointer=None;
                                self.completion_pointer.invalidate();
                                        self.state.tool_pointer=None;
                                        self.state.tab_pointer.clear();
                                        self.state.tabs.picker = None;
                                        self.state.scrollbar_input = None;
                                        dirty = true;
                                        continue;
                                    }
                                }
                            }
                            if !mouse_capture && matches!(event, Event::Mouse(_)) {
                                self.state.tabs.picker = None;
                                self.background_pointer=None;
                                self.state.goal_hint=None;
                                self.queue_pointer=None;
                                self.keyboard_queue=None;
                                self.paste_pointer=None;
                                self.attachment_pointer=None;
                                self.state.composer_pointer=None;
                                self.prompt_wheel=None;
                                self.state.latest_pointer=None;
                                self.state.directory_pointer=None;
                                self.state.sidebar.meter=None;
                                self.completion_pointer.invalidate();
                                self.state.tool_pointer=None;
                                self.state.tab_pointer.clear();
                                self.state.scrollbar_input = None;
                                continue;
                            }
                            if mini.as_mut().is_some_and(|surface| surface.toggle(&mut self.state, &event))
                                || self.state.toggle_quiet_review(&event) {
                                self.state.close_pip();
                                self.state.tabs.picker = None;
                                self.interrupt_clipboard(&event);
                                self.state.close_activity();
                                self.background_pointer=None;
                                self.state.goal_hint=None;
                                self.queue_pointer=None;
                                self.keyboard_queue=None;
                                self.paste_pointer=None;
                                self.attachment_pointer=None;
                                self.state.composer_pointer=None;
                                self.prompt_wheel=None;
                                self.state.latest_pointer=None;
                                self.state.directory_pointer=None;
                                self.completion_pointer.invalidate();
                                self.state.tool_pointer=None;
                                self.state.scrollbar_input = None;
                                dirty = true;
                                continue;
                            }
                            // Pickers and tab shortcuts can restore another draft
                            // or switch the model or agent. Don't let buffered
                            // input submit a draft before the new view is shown.
                            let previous_session = self.session_id;
                            // Cancel keys and panel toggles can return to a
                            // parked draft in the same read as a queued Enter.
                            let returning = self.choosing_from_picker(&event)
                                || (self.state.overlay.is_modal()
                                    && self.state.prompt_available()
                                    && matches!(&event, Event::Key(key)
                                        if key.kind != crossterm::event::KeyEventKind::Release));
                            let terminal_visible = self.state.terminals.visible();
                            let resume = mini.as_ref()
                                .filter(|surface| surface.confirming_exit(&self.state, &event))
                                .and_then(|_| self.splash_review());
                            let private_resume = if self.options.resume_hint && !self.options.mini_scrollback
                                && super::mini::splash::confirming_key(&self.state,&event)
                                && self.state.composer.is_empty() && !self.state.has_files()
                                && !self.state.quiet_mini() && self.directory_owner()
                            {
                                self.prompt_owner(self.session_id).zip(self.copy_guard().ok())
                            } else {None};
                            if !self.handle_terminal_event(event).await {
                                continue;
                            }
                            if self.quitting {
                                if private_resume.is_some() {
                                    *confirmed=private_resume;
                                    break;
                                }
                                if let (Some(surface), Some(receipt)) = (&mut mini, resume) {
                                    if self.splash_current(&receipt) && signals.received().is_none() {
                                        let size = terminal.size()?;
                                        surface.finish_splash(terminal.backend_mut(), &self.state, size, &receipt)?;
                                    }
                                    break;
                                }
                            }
                            // A fresh terminal panel already owns input until
                            // its first paint and again when dismissed. Marking
                            // the draft as restored here would immediately
                            // revoke the panel before the review can be seen.
                            let terminal_handoff = returning
                                && self.session_id == previous_session
                                && !terminal_visible
                                && self.state.terminals.visible()
                                && self.state.terminals.waiting();
                            // A physical Enter or Tab can choose /editor. Its
                            // current field is checked through the handoff.
                            // Arm the redraw barrier on return in that case.
                            if (returning || self.session_id != previous_session)
                                && !matches!(self.terminal_action, Some(TerminalAction::Editor { .. }))
                                && !terminal_handoff
                                && !self.state.overlay.is_modal()
                                && self.state.prompt_available()
                                && (!self.state.composer.is_empty() || self.state.has_files())
                            {
                                self.state.picker_barrier = true;
                            }
                            if let Some(action) = self.terminal_action.take() {
                                self.state.terminals.hide();
                                // Keep Crossterm's poller away from the editor and
                                // the parent shell while they own the input stream.
                                drop(input);
                                if let Some(surface) = &mut mini {
                                    surface.fullscreen(terminal)?;
                                }
                                bell.handoff();
                                self.handoff(action, terminal)?;
                                window_title.handoff();
                                self.state.picker_barrier |= matches!(action, TerminalAction::Editor { .. });
                                // The editor and job-control handoffs re-enter
                                // the screen with Crossterm defaults.
                                mouse_capture = true;
                                input = Input::new()?;
                                // Dropping the old stream may leave a wake token
                                // queued in Crossterm's shared poller. Process it
                                // before the repaint invites more typing. Peek
                                // once without waiting or losing an actual key.
                                input.buffered().await?;
                            }
                        }
                        Some(Err(error)) => return Err(TuiError::Io(error)),
                        None => {
                            self.state.push_notice(NoticeKind::Warning, "Terminal input stream closed; exiting");
                            break;
                        }
                    }
                    dirty = true;
                }
                received = self.events.recv() => {
                    match received {
                        Ok(event) => self.handle_agent_event(event),
                        Err(broadcast::error::RecvError::Lagged(skipped)) => self.missed_events(skipped),
                        Err(broadcast::error::RecvError::Closed) => {}
                    }
                    self.drain_events();
                    dirty = true;
                }
                change = self.mcp_changes.recv() => {
                    if !matches!(change, Err(broadcast::error::RecvError::Closed)) {
                        dirty |= self.sync_mcp_picker();
                    }
                }
                maybe_question = self.question_rx.recv() => {
                    // T101: ask-user form lifecycle (asked / resolved). Placed
                    // after the agent-event branch so a child's SessionCreated
                    // (used to attribute subagent questions) is observed first.
                    if let Some(event) = maybe_question {
                        self.handle_question_event(event);
                        dirty = true;
                    }
                }
                maybe_secret = self.secret_rx.recv() => {
                    // T111: masked secret prompt lifecycle (requested /
                    // resolved), placed after the agent-event branch for the
                    // same child-session attribution reason as questions.
                    if let Some(event) = maybe_secret {
                        self.handle_secret_event(event);
                        dirty = true;
                    }
                }
                maybe_background = self.bg_rx.recv() => {
                    if let Some(message) = maybe_background {
                        // A fast local command may finish before any frame is
                        // painted. Bind its review to the same job as the result.
                        if let (Some(surface),Background::UserShell{job_id,session,..}) = (&mini, &message) {
                            if self.session_id==*session && self.active_job==Some(*job_id) {
                                surface.review_shell(&mut self.state);
                            }
                        }
                        self.handle_background(message).await;
                        dirty = true;
                    }
                }
                incoming = Client::next(&mut client) => {
                    dirty = self.receive_editor_selection(incoming);
                }
                _ = async {
                    if let Some(deadline) = animation {
                        tokio::time::sleep_until(deadline.into()).await;
                    }
                }, if animation.is_some() => {
                    dirty |= self.advance_media(Instant::now());
                }
                _ = terminals.tick(), if self.state.terminals.visible() => {
                    dirty |= self.state.terminals.poll();
                }
                // Input, ownership changes and prompts always win a tie
                // with the active job view. No task outlives this dialog.
                _ = async {
                    if let Some(deadline) = follow {
                        tokio::time::sleep_until(deadline.into()).await;
                    }
                }, if follow.is_some() => {
                    dirty |= self.poll_job_follow(Instant::now(), terminal.size()?);
                }
                // Prefer queued input and changes of ownership over tab motion.
                _ = async {
                    if let Some(deadline) = tab_step {
                        tokio::time::sleep_until(deadline.into()).await;
                    }
                }, if tab_step.is_some() => {
                    if tab_step == hover {
                        dirty |= self.finish_tab_hover(terminal.size()?);
                    }
                    if tab_step == spinner {
                        dirty |= self.state.tabs.spinner.advance(Instant::now());
                    }
                }
                _ = resize.tick(), if cfg!(windows) && mini.is_some() && !self.state.busy && !mouse_capture => {
                    if let Some(surface) = &mini {
                        dirty = surface.resized(terminal.size()?);
                    }
                }
                _ = live.tick(), if !self.live_tabs.is_empty() => {
                    dirty |= self.poll_live_tabs().await;
                }
                change = preferences.next(
                    &self.runtime.loaded.paths.data_dir, &self.runtime.workspace_root
                ) => {
                    if let Some(next) = change {
                        dirty |= preferences.refresh(&mut self.state, next);
                    }
                }
                _ = ticker.tick(), if self.state.busy => {
                    // Without animations, refresh elapsed tool time about
                    // once a second. Real output always triggers a draw.
                    self.state.tick = self.state.tick.wrapping_add(1);
                    dirty = self.state.view.animations || self.state.tick.is_multiple_of(8);
                }
            }
        }
        Ok(self.state.last_exit_code)
    }

    fn persist_view(
        &mut self,
        mut prior_view: super::display::TranscriptDisplay,
        reset: bool,
        confirm_tabs: bool,
    ) {
        if prior_view.remember_tabs != self.state.view.remember_tabs {
            self.change_remembered_tabs(
                self.state.view.remember_tabs,
                confirm_tabs || (reset && prior_view.remember_tabs),
            );
            prior_view.remember_tabs = self.state.view.remember_tabs;
        }
        if prior_view == self.state.view {
            return;
        }
        let previous = (!reset).then_some(prior_view);
        let folds_changed = self.state.view.sidebar_tasks_folded != prior_view.sidebar_tasks_folded
            || self.state.view.sidebar_servers_folded != prior_view.sidebar_servers_folded;
        let saved = (!folds_changed
            || super::preference_store::private_directory(&self.runtime).is_some())
            && self
                .state
                .view
                .save(&self.runtime.loaded.paths.data_dir, previous)
                .is_ok();
        self.view_saved = Some(super::display::live::Save::new(
            previous,
            self.state.view,
            saved,
        ));
        if !saved {
            self.state.push_notice(
                NoticeKind::Warning,
                "Transcript changes are active for this run. Could not save display preferences.",
            );
        }
    }

    /// Destruction also depends on the physical screen, which the reducer
    /// alone cannot attest. Consume a frame once, for this tab and workspace.
    fn take_delete_frame(&mut self) -> bool {
        let visible = self.state.delete_frame_current();
        self.state.painted_delete = None;
        if !visible || !self.confirmation_owner() {
            return false;
        }
        !matches!(self.state.overlay, Overlay::Sessions { .. })
            || self
                .delete_review
                .as_ref()
                .is_some_and(|review| Some(review.root()) == self.state.selected_session_record())
    }

    /// The reducer consumes a grant by marking it answered or submitting.
    /// An unavailable key (e.g. 'a' on a one-shot prompt) changes nothing.
    fn can_grant_tool(&self) -> bool {
        self.state.tool_frame_current()
            && self.owns_tool_prompt()
            && (!self.state.reviewing_child_access() || self.child_access_live())
    }

    fn child_access_live(&self) -> bool {
        self.owns_question()
            && self
                .state
                .pending_permission
                .as_ref()
                .is_some_and(|access| {
                    self.is_current_session_or_child(access.request.session_id)
                        && self
                            .runtime
                            .permission_engine
                            .is_prompt_pending(access.request.id)
                })
    }

    /// This shortcut changes focus only. Neither broker receives an answer.
    fn child_access_key(&mut self, key: crossterm::event::KeyEvent, blocked: bool) -> bool {
        use crossterm::event::{KeyCode, KeyEventKind, KeyModifiers};
        if key.modifiers != KeyModifiers::CONTROL
            || !matches!(key.code, KeyCode::Char('g' | 'G'))
            || self.state.pending_permission.is_none()
            || self.state.pending_question.is_none()
        {
            return false;
        }
        if !blocked
            && key.kind == KeyEventKind::Press
            && self.state.pending_secret.is_none()
            && self.child_access_live()
            && (!self.state.reviewing_child_access() || self.state.tool_frame_current())
        {
            self.state.switch_child_access();
        }
        true
    }

    fn owns_tool_prompt(&self) -> bool {
        if self.state.cancelling || !self.confirmation_owner() {
            return false;
        }
        // The broker owns the request and its destination. Never authorize
        // a stale or replaced prompt even if it carries the same request ID.
        self.state.pending_secret.as_ref().is_none_or(|modal| {
            self.secrets.target(modal.request_id).is_ok_and(|target| {
                target.workspace_root == self.runtime.workspace_root
                    && target.pending.session_id == modal.session_id
                    && target.pending.call_id == modal.call_id
                    && target.pending.name == modal.name
                    && target.pending.reason == modal.reason
                    && target.pending.scope == modal.requested_scope
            })
        })
    }

    /// Recheck the form against the broker that will receive this answer,
    /// including when the requesting tool belongs to a foreground child.
    fn can_answer_question(&self) -> bool {
        self.state.question_frame_ready() && self.owns_question()
    }

    fn owns_question(&self) -> bool {
        self.state
            .pending_question
            .as_ref()
            .is_some_and(|form| !form.submitting)
            && self.question_owner_matches()
    }

    fn question_owner_matches(&self) -> bool {
        let Some(form) = self.state.pending_question.as_ref() else {
            return false;
        };
        !self.state.cancelling
            && self.confirmation_owner()
            && self.is_current_session_or_child(form.session_id)
            && self.questions.pending().iter().any(|pending| {
                pending.id == form.question_id
                    && pending.session_id == form.session_id
                    && pending.call_id == form.call_id
                    && pending.mcp == form.mcp
                    && pending.questions == form.questions
            })
    }

    fn submit_question(&mut self, id: Uuid, answers: &[crate::questions::QuestionAnswerInput]) {
        use crate::questions::QuestionError;

        let origin = self
            .questions
            .pending()
            .into_iter()
            .find(|q| q.id == id && q.mcp.is_some());
        let visible = self
            .state
            .pending_question
            .as_ref()
            .filter(|m| m.mcp.is_some());
        let reviewed = origin.is_some() || visible.is_some_and(|m| m.question_id == id);
        if reviewed
            && !(self.question_owner_matches()
                && self.state.reviewing_questions()
                && visible
                    .is_some_and(|m| m.submitting && m.question_id == id && m.answers() == answers))
        {
            self.questions.abandon(id);
            self.state.question_response_lost(id);
            return;
        }
        let result = if let Some(request) = origin
            .as_ref()
            .filter(|_| answers.last().is_some_and(|a| a.selected == [1]))
        {
            self.check_shared_values(request, answers)
                .and_then(|()| self.questions.answer(id, answers))
        } else {
            self.questions.answer(id, answers)
        };
        if let Err(error) = result {
            if reviewed {
                if let QuestionError::InvalidAnswer(reason) = error {
                    // Keep edits, revoke the old sharing choice and require
                    // a new review after correcting a typed field.
                    self.state.show_question_tab(0);
                    if let Some(form) = self.state.pending_question.as_mut() {
                        form.submitting = false;
                        form.error = Some(reason);
                    }
                    return;
                }
            }
            self.state.question_response_lost(id);
            self.state.push_notice(
                NoticeKind::Warning,
                format!("Could not submit the answer: {error}"),
            );
        }
    }

    fn check_shared_values(
        &self,
        request: &crate::questions::PendingQuestion,
        answers: &[crate::questions::QuestionAnswerInput],
    ) -> Result<(), crate::questions::QuestionError> {
        let blocked = || {
            crate::questions::QuestionError::InvalidAnswer(
            "Could not share this answer safely. Check for protected values or press Esc to skip.".to_owned()
        )
        };
        let guard = Guard::new(&self.runtime, &self.secret_store).map_err(|_| blocked())?;
        let mut text = zeroize::Zeroizing::new(String::new());
        // Include boundaries across fields, but not the local send button.
        for (prompt, answer) in request
            .questions
            .iter()
            .zip(answers)
            .take(request.questions.len().saturating_sub(1))
        {
            for index in &answer.selected {
                let option = prompt.options.get(*index).ok_or_else(blocked)?;
                text.push_str(&option.label);
            }
            if let Some(custom) = &answer.custom {
                text.push_str(custom);
            }
        }
        guard.safe(&text).then_some(()).ok_or_else(blocked)
    }

    fn confirmation_owner(&self) -> bool {
        if self.quitting
            || self.terminal_action.is_some()
            || self.state.session_id != Some(self.session_id)
            || !self.workspace_identity_matches()
        {
            return false;
        }
        self.runtime
            .repository
            .get_session(self.session_id)
            .ok()
            .flatten()
            .is_some_and(|row| {
                row.workspace_path == self.runtime.workspace_key
                    && self
                        .state
                        .tabs
                        .find(row.id)
                        .is_some_and(|tab| tab.owns(&row))
            })
    }

    async fn copy_debug(
        &mut self,
        ticket: Uuid,
        send: impl AsyncFnOnce(&str) -> std::io::Result<&'static str>,
    ) {
        // The console can be inspected mid-turn. Require the same live
        // session and directory, without demanding an idle model.
        if self.quitting
            || self.terminal_action.is_some()
            || self.active_clipboard.is_some()
            || self.state.session_id != Some(self.session_id)
            || self.runner.config().session_id != self.session_id
            || !self.workspace_identity_matches()
            || !self
                .runtime
                .repository
                .get_session(self.session_id)
                .ok()
                .flatten()
                .is_some_and(|owner| {
                    owner.workspace_path == self.runtime.workspace_key
                        && owner.parent_id == self.state.worker_parent
                        && self.visible_copy_owner(&owner)
                })
        {
            if let Overlay::Debug(view) = &mut self.state.overlay {
                view.disarm();
            }
            return;
        }
        self.state.copy_debug(ticket, send).await;
    }

    fn history_input_ready(&self) -> bool {
        if self.quitting
            || self.terminal_action.is_some()
            || self.active_clipboard.is_some()
            || self.active_job.is_some()
            || self.turn_runner.is_some()
            || self.state.session_id != Some(self.session_id)
            || self.state.workspace_root != self.runtime.workspace_root
            || !self.workspace_identity_matches()
            || !self.state.tab_idle()
            || self.state.worker_parent.is_some()
        {
            return false;
        }
        let access = super::saved_search::scan::Access {
            base: self.runtime.permission_requester.clone(),
            agent: self.runner.config().permission_requester.clone(),
        };
        access.permits(self.session_id)
    }

    fn owns_tool_output(&self) -> bool {
        self.history_input_ready()
            && self
                .runtime
                .repository
                .get_session(self.session_id)
                .ok()
                .flatten()
                .is_some_and(|owner| {
                    owner.workspace_path == self.runtime.workspace_key
                        && owner.parent_id.is_none()
                        && self.visible_copy_owner(&owner)
                })
    }

    fn permits_mention(&self, id: Uuid) -> bool {
        self.owns_tool_output() && self.permits_mention_target(id)
    }

    fn permits_mention_target(&self, id: Uuid) -> bool {
        let access = super::saved_search::scan::Access {
            base: self.runtime.permission_requester.clone(),
            agent: self.runner.config().permission_requester.clone(),
        };
        !id.is_nil()
            && self.state.active_agent == self.active_agent
            && self.state.model_id == self.runner.config().model.id
            && self.directory_policy_current()
            && access.permits(id)
    }

    fn mention_tab_current(&self, session: Uuid, action: &super::state::TabAction) -> bool {
        let Some(tab) = self.state.selected_mention_tab(action) else {
            return false;
        };
        let repo = &self.runtime.repository;
        if session != self.session_id
            || !self.permits_mention(tab.id)
            || self.live_tabs.contains_key(&tab.id)
        {
            return false;
        }
        let Ok(Some(row)) = repo.get_session(tab.id) else {
            return false;
        };
        row.workspace_path == self.runtime.workspace_key
            && tab.current_mention(&row)
            && repo
                .unarchived_session_owners(&[row.id], false)
                .is_ok_and(|owners| owners == [(row.id, row.workspace_path, row.created_at)])
    }

    fn toggle_visible_summary(&mut self) {
        let Some(target) = self.state.transcript_palette.take() else {
            return;
        };
        if !self.owns_tool_output() {
            self.state.push_notice(
                NoticeKind::Warning,
                "Reopen the palette from the active chat.",
            );
            return;
        }
        if let Err(error) = target.disclose(&mut self.state, &self.checkout_owner, || {
            Guard::new(&self.runtime, &self.secret_store)
                .map_err(|_| "Could not check protected values. Output withheld.")
        }) {
            self.state.push_notice(NoticeKind::Warning, error);
        }
    }

    fn toggle_visible_group(&mut self) {
        let Some(group) = self
            .state
            .transcript_palette
            .take()
            .and_then(|target| target.take_group(&self.state, &self.checkout_owner))
        else {
            return;
        };
        // A modal clears pointer targets. Restore only the reviewed
        // heading and use the ordinary host ownership and toggle checks.
        self.state.activity_target = Some(Box::new(group.clone()));
        self.toggle_activity(group);
    }

    fn expand_stopped_shell(&mut self, source: super::tool_output::Source) {
        if !self.state.overlay.is_none()
            || self.state.output_target.take().as_deref() != Some(&source)
            || !self.owns_tool_output()
        {
            return;
        }
        if let Err(reason) = source.open_stopped_shell(&mut self.state, || {
            Guard::new(&self.runtime, &self.secret_store)
                .map_err(|_| "Could not check protected values. Output withheld.")
        }) {
            self.state.push_notice(NoticeKind::Warning, reason);
        }
    }

    fn inspect_tool_output(&mut self, source: super::tool_output::Source) {
        use super::tool_output::{Menu, STALE};
        let review = (|| {
            if !self.state.overlay.is_none()
                || self.state.output_target.take().as_deref() != Some(&source)
                || !self.owns_tool_output()
            {
                return Err(STALE);
            }
            let guard = Guard::new(&self.runtime, &self.secret_store)
                .map_err(|_| "Could not check protected values. Output withheld.")?;
            Menu::prepare(&self.state, source, &guard)
        })();
        match review {
            Ok(menu) => self.state.overlay = Overlay::ToolOutput(Box::new(menu)),
            Err(error) => self.state.push_notice(NoticeKind::Warning, error),
        }
        self.state.suppress_repeat = true;
    }

    // Capture only an ordinary key in the foreground terminal. All
    // permission and secret input still belongs to the topmost prompt.
    fn shortcut_input(&mut self, event: &Event, interrupted: bool) -> bool {
        use super::keymap::editor::Decision;
        let available = self.state.prompt_available();
        let Overlay::Settings(menu) = &mut self.state.overlay else {
            return false;
        };
        let Some(editor) = &mut menu.shortcuts else {
            return false;
        };
        if !available {
            menu.interrupt_keys();
            return false;
        }
        if self.state.session_id != Some(self.session_id)
            || self.state.workspace_root != self.runtime.workspace_root
            || !editor.current(&self.state.keymap, self.state.view, self.state.session_id)
        {
            self.state.close_overlay();
            return true;
        }
        if interrupted
            || matches!(
                event,
                Event::Paste(_) | Event::FocusGained | Event::FocusLost | Event::Resize(..)
            )
        {
            menu.interrupt_keys();
            return !matches!(
                event,
                Event::Resize(..) | Event::FocusLost | Event::FocusGained
            );
        }
        let Event::Key(key) = event else {
            if matches!(event,Event::Mouse(mouse) if mouse.kind!=crossterm::event::MouseEventKind::Moved)
            {
                menu.interrupt_keys();
            }
            return true;
        };
        if key.kind != crossterm::event::KeyEventKind::Press {
            return true;
        }
        let painted = menu.key_screen.take().is_some() && std::mem::take(&mut menu.visible);
        self.state.suppress_repeat = true;
        match editor.input(*key, painted) {
            Decision::Stay => {}
            Decision::Leave => self.state.close_overlay(),
            Decision::Save => {
                if let Some(next) = editor.save(
                    &self.runtime.loaded.paths.data_dir,
                    &self.runtime.workspace_root,
                ) {
                    self.state.keymap = next;
                    self.keys_saved = true;
                }
            }
        }
        true
    }

    // The event loop can skip transcript layout for hover, release and
    // repeated drag reports that leave the viewport unchanged.
    fn handle_terminal_event(
        &mut self,
        event: Event,
    ) -> impl std::future::Future<Output = bool> + '_ {
        self.handle_platform_event(event, cfg!(windows))
    }

    async fn handle_platform_event(&mut self, event: Event, windows: bool) -> bool {
        self.observe_shell_review();
        self.state.discard_archive_review();
        self.prompt_history_input(&event);
        self.interrupt_job_pointer(&event);
        self.interrupt_worker_pointer(&event);
        if self.check_undo_frame(&event) {
            return true;
        }
        if self
            .exit_checkout
            .as_ref()
            .is_some_and(|owner| !owner.ptr_eq(&Arc::downgrade(&self.checkout_owner)))
        {
            self.exit_checkout = None;
            self.state.exit_input = None;
            if matches!(self.state.overlay, Overlay::ConfirmExit) {
                self.state.close_overlay();
                if self.state.prompt_available() && matches!(event, Event::Key(_)) {
                    return true;
                }
            }
        }
        if matches!(
            event,
            Event::FocusLost | Event::FocusGained | Event::Resize(..) | Event::Paste(_)
        ) {
            self.state.exit_frame = None;
        }
        if let Overlay::Fast(review) = &mut self.state.overlay {
            if review.claimed
                || matches!(
                    event,
                    Event::FocusLost | Event::FocusGained | Event::Resize(..) | Event::Paste(_)
                )
            {
                review.invalidate();
            }
        }
        // Feed a selection into the exact same host checks as Enter. Doing
        // this in the reducer would miss pending clicks and paint barriers.
        let event = if let Event::Key(key) = event {
            let blocked = self.quitting
                || self.terminal_action.is_some()
                || self.state.session_id != Some(self.session_id)
                || self.state.workspace_root != self.runtime.workspace_root
                || self.active_clipboard.is_some()
                || self.state.selection.active();
            let validated = self.state.picker_submit_key(key, blocked);
            if key.kind != crossterm::event::KeyEventKind::Release {
                self.state.painted_session_choice = None;
            }
            let Some(key) = validated else {
                return true;
            };
            Event::Key(key)
        } else {
            if !matches!(&event,Event::Mouse(m) if m.kind==crossterm::event::MouseEventKind::Moved)
            {
                self.state.painted_session_choice = None;
            }
            event
        };
        if self.draft_input_blocked(&event)
            || self.state.fork_input_blocked(&event)
            || self.agent_input_blocked(&event)
            || self.palette_input_blocked(&event)
        {
            return true;
        }
        let model_press = self.state.model_menu.pointer.take_press(&event);
        if model_press.is_some()
            && matches!(self.state.overlay, Overlay::Model { .. })
            && self.state.prompt_available()
            && matches!(&event, Event::Key(key) if matches!(key.code,crossterm::event::KeyCode::Enter|crossterm::event::KeyCode::Tab))
        {
            self.state.model_menu.interrupt_effort();
            self.state.suppress_repeat = true;
            return true;
        }
        // Release reports between a prefix and its suffix are harmless.
        // A paste, focus change, or intercepted key must disarm the handoff.
        let (editor_prefix, copy_prefix) = if matches!(&event, Event::Key(k) if k.kind == crossterm::event::KeyEventKind::Release)
        {
            (None, None)
        } else {
            self.state.queue_help = None;
            (self.editor_prefix.take(), self.copy_prefix.take())
        };
        if self.copy_frame.is_some()
            && !matches!(&event, Event::Key(k) if k.kind == crossterm::event::KeyEventKind::Release || self.state.keymap.is_leader(self.state.view, *k))
            && !matches!(&event,Event::Mouse(m) if m.kind == crossterm::event::MouseEventKind::Moved)
        {
            self.copy_frame = None;
        }
        // A formerly mapped Y must not become image paste mid-chord.
        if let (Some(prefix), Event::Key(key)) = (copy_prefix.as_deref(), &event) {
            if self.state.leader_pending() && prefix.displaced(self, *key) {
                self.state.take_leader(*key, Instant::now());
                self.state.suppress_repeat = true;
                return true;
            }
        }
        if !matches!(self.state.overlay, Overlay::ChatCopy(_)) {
            self.copy_review = None;
        }
        // Even a surface that consumes input before selection handling
        // must retire an old link preview and restore the ordinary status.
        let hovered = self.state.selection.hover.is_some();
        if !matches!(&event,Event::Mouse(m) if m.kind==crossterm::event::MouseEventKind::Moved) {
            self.state.selection.hover = None;
        }
        if matches!(
            event,
            Event::FocusLost | Event::FocusGained | Event::Resize(..) | Event::Paste(_)
        ) {
            self.state.model_menu.interrupt_effort();
        }
        match event {
            Event::FocusLost => self.state.directory_blurred = true,
            Event::FocusGained => self.state.directory_blurred = false,
            _ => {}
        }
        if matches!(
            event,
            Event::FocusLost | Event::FocusGained | Event::Resize(..)
        ) {
            if let Overlay::McpPrompt(menu) = &mut self.state.overlay {
                menu.disarm();
            }
        }
        if self.note_captures_input() {
            if matches!(event, Event::Key(_) | Event::Mouse(_) | Event::Paste(_)) {
                self.handle_note_event(event);
                return true;
            }
            if let Some(note) = &mut self.state.permission_note {
                note.painted = None;
            }
        }
        // An invalidation during this event must consume the movie control
        // that was visible, never pass its F-key or leader to ordinary chat.
        let pip_key = match &event {
            Event::Key(key)
                if self.state.overlay.is_none()
                    && self.state.prompt_available()
                    && key.kind != crossterm::event::KeyEventKind::Release
                    && self.state.pip_shortcut(*key).is_some() =>
            {
                Some(*key)
            }
            _ => None,
        };
        let retired = if matches!(
            event,
            Event::FocusLost | Event::FocusGained | Event::Resize(..)
        ) {
            self.state.close_pip()
        } else {
            self.refresh_pip(Instant::now(), false)
        };
        if let Some(key) = pip_key.filter(|_| retired) {
            self.state.take_leader(key, Instant::now());
            self.state.suppress_repeat = true;
            return true;
        }
        // Controls interrupted by focus changes or paste must not deposit
        // their pending suffix in the draft or a newly opened prompt.
        let interrupted_copy = copy_prefix.is_some()
            && matches!(
                event,
                Event::FocusLost | Event::FocusGained | Event::Resize(..) | Event::Paste(_)
            );
        if interrupted_copy {
            self.state.interrupt_leader();
        }
        let interrupted = if interrupted_copy || retired && matches!(event, Event::FocusLost) {
            self.state.interrupted_leader
        } else {
            None
        };
        let highlighted = self.state.has_drag_highlight();
        let side_question = matches!(self.state.overlay, Overlay::Aside(_));
        let memory = self.state.browsing_memory();
        let dirty = self
            .handle_chat_event(event, windows, editor_prefix, copy_prefix, model_press)
            .await;
        if !memory && matches!(self.state.overlay, Overlay::Stash { .. }) {
            self.offer_memory_reads();
        } else if memory && !self.state.browsing_memory() {
            self.state.clear_memory_reads();
        }
        // Escape or Ctrl+C can share a terminal read with Enter. Require
        // the parked draft to repaint before a submit can target it.
        self.state.picker_barrier |= side_question && !self.state.overlay.is_modal();
        if self.state.exit_input.is_some() || matches!(self.state.overlay, Overlay::ConfirmExit) {
            self.exit_checkout
                .get_or_insert_with(|| Arc::downgrade(&self.checkout_owner));
        } else {
            self.exit_checkout = None;
        }
        if interrupted.is_some() {
            self.state.interrupted_leader = interrupted;
        }
        self.refresh_pip(Instant::now(), false)
            || retired
            || dirty
            || (hovered && self.state.selection.hover.is_none())
            || (highlighted && !self.state.has_drag_highlight())
    }

    fn inspect_sidebar(&mut self, control: super::sidebar::Control) {
        use super::sidebar::{Action, Control};
        if !self.status_review_owner(self.session_id)
            || self
                .state
                .sidebar
                .panel
                .as_ref()
                .is_some_and(|panel| panel.catalog_changed(&self.runtime))
            || self
                .turn_runner
                .as_ref()
                .is_some_and(|r| !self.same_tab_route(r))
        {
            self.state.retire_task_labels();
            return;
        }
        let Control::Activate(action) = control else {
            return;
        };
        self.state.suppress_repeat = true;
        self.state.reset_interrupt();
        self.state.retire_task_labels();
        if matches!(self.state.overlay, Overlay::Overview(_)) {
            self.state.close_overlay();
        }
        match action {
            Action::FoldTasks | Action::FoldServers => {
                let prior = self.state.view;
                self.state.fold_sidebar(action);
                self.persist_view(prior, false, false);
            }
            Action::Overview => self.state.open_overview(),
            Action::Servers => self.open_status_view(self.session_id),
            Action::Setup(setup, picker) => {
                use super::sidebar::{Picker, Setup};
                if Setup::capture(&self.state) == Some(setup)
                    && self.active_job.is_none()
                    && self.turn_runner.is_none()
                    && self.primary_route_current()
                {
                    match picker {
                        Picker::Model => self.state.open_models(),
                        Picker::Agent => self.state.open_agents(),
                    }
                }
            }
            Action::TaskLabels { show: false, .. } | Action::ServerLabels { show: false, .. } => {}
            Action::ServerLabels { screen, show: true } => {
                if self.reviewed_mcp_config() {
                    if let Ok(guard) =
                        excerpt_host::reference_protection(&self.runtime, &self.secret_store)
                    {
                        self.state.show_server_labels(screen, &self.runtime, &guard);
                    }
                }
            }
            Action::Tasks | Action::TaskLabels { show: true, .. } => {
                if action == Action::Tasks {
                    self.state.open_todos(false);
                }
                if !self.state.todos.is_empty() {
                    let guard =
                        excerpt_host::reference_protection(&self.runtime, &self.secret_store).ok();
                    self.state.recheck_todos(guard.as_ref());
                    if let Action::TaskLabels { screen, .. } = action {
                        if guard.is_some() {
                            self.state.show_task_labels(screen);
                        }
                    }
                }
            }
        }
    }

    async fn handle_chat_event(
        &mut self,
        event: Event,
        windows: bool,
        editor_prefix: Option<Box<EditorField>>,
        copy_prefix: Option<Box<clipboard_host::CopyPrefix>>,
        model_press: Option<ratatui::layout::Position>,
    ) -> bool {
        if matches!(&event, Event::Paste(_) | Event::FocusLost)
            || matches!(&event, Event::Key(key) if key.kind == crossterm::event::KeyEventKind::Press)
        {
            self.steer_restart = None;
        }
        if self.state.browsing_waiting()
            && matches!(event, Event::Key(_) | Event::Paste(_) | Event::FocusGained)
            && self.fresh_pending_steers().is_none()
        {
            // Do not replay this event in the editor after dismissing a
            // view whose owner or policy changed.
            self.state.close_overlay();
            self.state.suppress_repeat = true;
            return true;
        }
        let sidebar_press = self.state.sidebar_press(&event);
        let reflowed = self.review_screen.acknowledged(&event, &self.state);
        let same_tool = matches!(reflowed, Some(ReviewPage::Tool(..)));
        if self.state.user_shell != UserShell::Editing
            || matches!(event, Event::Paste(_) | Event::FocusLost)
        {
            self.typed_shell = None;
        }
        use crossterm::event::MouseEventKind;
        if matches!(event, Event::Resize(_, _)) {
            if let Some(typed) = self.state.command_input.as_mut() {
                typed.clear_paint();
            }
        } else if !matches!(event, Event::Key(_))
            && !matches!(event, Event::Mouse(mouse) if mouse.kind==MouseEventKind::Moved)
        {
            self.state.command_input = None;
        }
        // Any other input or earlier consumer (including a transcript
        // selection) breaks a background gesture, even between frames.
        let background = self.background_pointer.take();
        let goal = self.state.goal_hint.take();
        let button_press = self.state.tab_pointer.button_press.take();
        let tab_picker = self.state.tabs.picker.take();
        let queue = self.queue_pointer.take();
        let keyboard_queue = self.keyboard_queue.take();
        let paste = self.paste_pointer.take();
        let attachment = self.attachment_pointer.take();
        let composer = self.state.composer_pointer.take();
        let prompt_wheel = self.prompt_wheel.take();
        let completion_press = self.completion_pointer.take_press();
        let skill_press = self
            .state
            .skill_menu
            .as_mut()
            .and_then(|menu| menu.pointer.pressed());
        if matches!(
            event,
            Event::Resize(_, _) | Event::Paste(_) | Event::FocusLost | Event::FocusGained
        ) {
            self.completion_pointer.invalidate();
            self.state.composer.clear_file_selection();
        }
        if !matches!(event, Event::Key(_)) && self.state.permission_selection.take().is_some() {
            self.state.painted_tool = None;
        }
        let permission_press = self
            .state
            .permission_view
            .as_mut()
            .and_then(|view| view.press.take());
        let directory_press = self
            .state
            .directory_pointer
            .as_mut()
            .and_then(|p| p.pressed.take());
        let latest_press = self
            .state
            .latest_pointer
            .as_mut()
            .and_then(|p| p.pressed.take());
        if let Overlay::Media(menu) = &mut self.state.overlay {
            menu.pointer.interrupt(&event);
        }
        if matches!(event, Event::FocusLost | Event::FocusGained) {
            if let Overlay::Aside(menu) = &mut self.state.overlay {
                menu.invalidate();
            }
        }
        if !matches!(event, Event::Mouse(_)) {
            self.state.latest_pointer = None;
            self.state.directory_pointer = None;
        }
        let tools = self.state.tool_pointer.take();
        if matches!(
            event,
            Event::Resize(_, _) | Event::FocusLost | Event::FocusGained | Event::Paste(_)
        ) || matches!(&event,Event::Mouse(mouse) if mouse.kind != crossterm::event::MouseEventKind::Moved)
        {
            self.state.transcript_palette = None;
        }
        if matches!(&event, Event::Mouse(mouse) if self.state.tab_pointer.covers_preview(*mouse)) {
            self.state.tab_pointer.leave();
            self.state.scrollbar_input = None;
            self.state.selection.clear();
            return true;
        }
        if self.handle_failure(&event).await {
            return true;
        }
        let confirm_tabs=self.state.tabs.memory_frame.take().is_some_and(|frame|{
            use crossterm::event::{KeyCode,KeyEventKind};
            matches!(&event,Event::Key(key) if key.kind==KeyEventKind::Press
                && key.modifiers.is_empty() && matches!(key.code,KeyCode::Left | KeyCode::Right | KeyCode::Enter | KeyCode::Char(' ')))
                && self.state.tab_setting_frame(frame.screen)==Some(frame)
        });
        if matches!(
            event,
            Event::Resize(_, _) | Event::FocusLost | Event::FocusGained | Event::Paste(_)
        ) {
            self.state.tab_mention = None;
            self.state.tabs.action_frame = None;
            if let Overlay::Palette(menu) = &mut self.state.overlay {
                if let Some(review) = &mut menu.review {
                    review.screen = None;
                }
            }
            if let Some(edit) = &mut self.state.tabs.rename {
                edit.stop_suggestion();
            }
            if let Overlay::Debug(view) = &mut self.state.overlay {
                view.disarm();
            }
            if let Overlay::ChatCopy(menu) = &mut self.state.overlay {
                menu.block();
            }
            if let Overlay::DirectoryCopy(menu) = &mut self.state.overlay {
                menu.disarm();
            }
            if let Overlay::AttachmentReview(menu) = &mut self.state.overlay {
                menu.screen = None;
            }
            if let Overlay::Export(menu) = &mut self.state.overlay {
                menu.screen = None;
                menu.armed = None;
                if matches!(event, Event::FocusLost | Event::FocusGained) {
                    menu.focused = matches!(event, Event::FocusGained);
                }
            }
            if let Overlay::Jobs(menu) = &mut self.state.overlay {
                menu.interrupt();
                if matches!(event, Event::FocusLost | Event::FocusGained) {
                    menu.focused = matches!(event, Event::FocusGained);
                }
            }
            if let Overlay::Workers(menu) = &mut self.state.overlay {
                if menu.filter_text().is_some() && !matches!(event, Event::Paste(_)) {
                    menu.disarm();
                }
                menu.terminal_screen = None;
            }
            if let Some(menu) = &mut self.state.skill_menu {
                menu.invalidate();
                if matches!(event, Event::FocusLost | Event::FocusGained) {
                    menu.focused = matches!(event, Event::FocusGained);
                }
            }
            if matches!(
                self.state.overlay,
                Overlay::Stash { .. } | Overlay::SavedDrafts(_)
            ) {
                self.state.interrupt_drafts(match event {
                    Event::FocusLost => Some(false),
                    Event::FocusGained => Some(true),
                    _ => None,
                });
            }
            if let Some(link) = &mut self.state.tab_link {
                link.screen = None;
            }
            if let Overlay::ToolOutput(menu) = &mut self.state.overlay {
                menu.invalidate_copy();
            }
            self.state.tab_lookup_ticket = None;
            if let Overlay::Tabs { painted, .. } = &mut self.state.overlay {
                *painted = None;
            }
        }
        if matches!(event, Event::Resize(_, _) | Event::FocusLost) {
            self.state.output_target = None;
            self.state.close_activity();
        }
        if matches!(&self.state.overlay, Overlay::Mcp(menu) if menu.status_only()
            && (!menu.same_status_owner(&self.state)
                || menu.session != self.session_id
                || self.state.workspace_root != self.runtime.workspace_root))
        {
            self.state.close_overlay();
            self.state.suppress_repeat = true;
            if !matches!(event, Event::Resize(_, _) | Event::FocusLost) {
                return true;
            }
        }
        if matches!(self.state.overlay, Overlay::ToolOutput(_))
            && (matches!(event, Event::FocusLost)
                || self.state.displayed_tool_output().is_none()
                || !self.owns_tool_output())
        {
            self.state.close_overlay();
            self.state.suppress_repeat = true;
            if !matches!(event, Event::Resize(_, _) | Event::FocusLost) {
                return true;
            }
        }
        let reviewing = matches!(self.state.overlay, Overlay::TurnRedo(_));
        self.expire_turn_redo();
        if reviewing && !matches!(self.state.overlay, Overlay::TurnRedo(_)) {
            return true;
        }
        if !matches!(event, Event::Mouse(_)) {
            self.state.question_pointer.cancel();
            if matches!(event, Event::Key(_) | Event::Paste(_)) {
                self.state.tab_pointer.invalidate_hits();
            } else {
                self.state.tab_pointer.clear();
            }
            self.state.scrollbar_input = None;
            if let Some(menu) = self.state.timeline_menu_mut() {
                menu.pointer.release();
            }
        }
        if matches!(event, Event::FocusLost) {
            self.state.close_attachment_review();
            // A buffered acceptance of a dismissed result must not send
            // the draft that was hidden underneath the list.
            if matches!(self.state.overlay, Overlay::Navigation { .. })
                && (self.state.timeline_menu().is_some() || self.state.navigation_page.is_some())
            {
                self.state.picker_barrier = true;
                self.state.close_overlay();
            }
            if matches!(
                self.state.overlay,
                Overlay::ChatCopy(_) | Overlay::DirectoryCopy(_) | Overlay::TurnRedo(_)
            ) || matches!(&self.state.overlay, Overlay::Mcp(menu) if menu.status_only())
            {
                self.state.close_overlay();
            }
            self.suspend_directory_view();
        } else if matches!(event, Event::FocusGained) {
            self.state.invalidate_navigation_page();
            if let Overlay::Mcp(menu) = &mut self.state.overlay {
                menu.disarm_help();
            }
            self.state.question_page = None;
            self.state.composer.invalidate_steer();
            self.state.painted_tool = None;
            self.state.painted_delete = None;
            Box::pin(self.resume_directory_view()).await;
        }
        if matches!(
            event,
            Event::Resize(_, _) | Event::FocusLost | Event::Paste(_)
        ) {
            self.state.invalidate_navigation_page();
            if !matches!(reflowed, Some(ReviewPage::Question(_))) {
                self.state.question_page = None;
            }
            // A spinner redraw can already have shown the restored draft
            // at the new size. Do not discard the next deliberate key
            // because of a single late acknowledgement of that exact frame.
            if !matches!(reflowed, Some(ReviewPage::Restored { .. })) {
                self.state.composer.invalidate_steer();
            }
            if !same_tool {
                self.state.painted_tool = None;
            }
            self.state.painted_delete = None;
            if let Some(panel) = &mut self.state.saved_search {
                panel.reset("");
            }
            if let Overlay::Media(menu) = &mut self.state.overlay {
                menu.invalidate_frame();
            }
            self.state.invalidate_local_scope();
            if let Overlay::Update(menu) = &mut self.state.overlay {
                menu.disarm();
            }
            if let Overlay::Approvals(menu) = &mut self.state.overlay {
                menu.disarm();
            }
            if let Overlay::Mcp(menu) = &mut self.state.overlay {
                menu.disarm_help();
            }
            if let Some(menu) = &mut self.state.agent_menu {
                menu.painted = false;
            }
            self.state.status_typed = false;
            self.state.status_folder = None;
        }
        if matches!(event, Event::Resize(_, _) | Event::FocusLost) {
            if let Overlay::Queue(menu) = &mut self.state.overlay {
                menu.disarm_steer();
            }
            if let Overlay::TurnRedo(menu) = &mut self.state.overlay {
                menu.reset();
            }
            if let Overlay::Fork(menu) = &mut self.state.overlay {
                menu.visible = false;
                menu.armed = None;
                if let Some(page) = &mut menu.undo {
                    *page = Default::default();
                    menu.offset = 0;
                }
                if let Some(reuse) = &mut menu.reuse {
                    reuse.page = Default::default();
                    reuse.confirming = false;
                    menu.offset = 0;
                }
            }
            if let Overlay::PendingSteers(menu) = &mut self.state.overlay {
                menu.invalidate();
            }
            if matches!(self.state.overlay, Overlay::Files { .. }) {
                self.state.file_menu.invalidate_view();
            }
            if let Overlay::Excerpt(review) = &mut self.state.overlay {
                review.visible = false;
                review.page = 0;
                review.grant_visible = None;
                review.armed = None;
            }
            if let Overlay::Workspaces(menu) = &mut self.state.overlay {
                menu.invalidate();
            }
        }
        if matches!(event, Event::Paste(_) | Event::FocusLost) {
            self.state.leader_at = None;
            self.state.interrupted_leader = None;
        }
        let clipboard = self.active_clipboard.is_some();
        if matches!(self.state.overlay, Overlay::ChatCopy(_)) {
            if !self.state.prompt_available() || clipboard || self.state.selection.active() {
                self.state.close_overlay();
                self.copy_review = None;
                self.state.clipboard_barrier = true;
                if matches!(event, Event::Key(_) | Event::Paste(_)) {
                    return true;
                }
            } else if let Event::Key(key) = event {
                Box::pin(self.chat_copy_from_key(key, super::clipboard::send_reviewed)).await;
                return true;
            } else if matches!(event, Event::Mouse(_)) {
                return true;
            }
        }
        if self.interrupt_clipboard(&event) {
            self.state.selection.clear();
            return true;
        }
        // Match the topmost prompt, before transcript selection, tabs,
        // shells or permission scrollbars can observe the gesture.
        if let Event::Mouse(mouse) = &event {
            if self.state.focused_question().is_some() || self.state.pending_secret.is_some() {
                self.state.tab_pointer.clear();
                self.state.scrollbar_input = None;
                self.state.selection.clear();
                if let Some(menu) = self.state.timeline_menu_mut() {
                    menu.pointer.release();
                }
                if clipboard || !self.state.question_mouse_active(*mouse) || !self.owns_question() {
                    self.state.question_pointer.cancel();
                    return false;
                }
                return self.state.question_mouse(*mouse);
            }
        }
        if let Some(changed) = self.pip_pointer(&event) {
            self.state.tab_pointer.clear();
            self.state.scrollbar_input = None;
            return changed;
        }
        let selected = self.state.selection.active();
        if !selected && !clipboard {
            if let Some(control) = self.state.sidebar_input(&event, sidebar_press) {
                self.state.tab_pointer.clear();
                self.state.scrollbar_input = None;
                self.inspect_sidebar(control);
                return true;
            }
        }
        if matches!(&self.state.overlay,Overlay::Settings(menu) if menu.shortcuts.is_some()) {
            self.state.selection.clear();
            if self.shortcut_input(
                &event,
                selected || clipboard || self.quitting || self.terminal_action.is_some(),
            ) {
                if let Event::Paste(text) = event {
                    drop(zeroize::Zeroizing::new(text));
                }
                return true;
            }
        }
        if matches!(self.state.overlay, Overlay::Debug(_)) {
            let interrupted = selected
                || clipboard
                || self.quitting
                || self.terminal_action.is_some()
                || self.state.session_id != Some(self.session_id)
                || self.state.workspace_root != self.runtime.workspace_root;
            self.state.selection.clear();
            if self.state.debug_input(&event, interrupted) {
                return true;
            }
        }
        if matches!(self.state.overlay, Overlay::AttachmentReview(_)) {
            // A modal attachment review never shares Ctrl+Y with clipboard
            // actions, and clicks cannot activate the transcript behind it.
            if clipboard || selected || !self.state.prompt_available() {
                self.state.selection.clear();
                self.state.close_attachment_review();
                return true;
            }
            match &event {
                Event::Key(key)
                    if key.modifiers == crossterm::event::KeyModifiers::CONTROL
                        && matches!(key.code, crossterm::event::KeyCode::Char('y' | 'Y')) =>
                {
                    if key.kind == crossterm::event::KeyEventKind::Press {
                        Box::pin(self.confirm_attachment_review()).await;
                    }
                    return true;
                }
                Event::Mouse(_) => return false,
                _ => {}
            }
        }
        if clipboard
            || self.quitting
            || self.terminal_action.is_some()
            || self.state.session_id != Some(self.session_id)
            || self.state.workspace_root != self.runtime.workspace_root
        {
            self.state.selection.clear();
        } else if self
            .selection_event(&event, super::clipboard::send_reviewed)
            .await
        {
            self.state.tab_pointer.clear();
            self.state.scrollbar_input = None;
            return true;
        }
        match event {
            Event::Key(mut key) => 'key_input: {
                let source_key = key;
                if self.state.tab_button_blocks(key, windows) {
                    return true;
                }
                if self.state.compaction_review().is_some() && self.state.prompt_available() {
                    use crossterm::event::{KeyCode, KeyEventKind, KeyModifiers};
                    if key.kind == KeyEventKind::Press {
                        let control = key.modifiers == KeyModifiers::CONTROL;
                        if key.code == KeyCode::Esc
                            || control && matches!(key.code, KeyCode::Char('c' | 'C'))
                            || super::palette::shortcut(key)
                        {
                            self.state.close_palette();
                            self.state.clipboard_barrier = true;
                        } else if !selected
                            && !clipboard
                            && control
                            && matches!(key.code, KeyCode::Char('y' | 'Y'))
                        {
                            if let Some(effect) = self.state.confirm_compaction() {
                                self.execute_effect(effect).await;
                            }
                        }
                    }
                    return true;
                }
                if let Some(effects) =
                    self.popup_shortcut(key, selected || clipboard || completion_press.is_some())
                {
                    for effect in effects {
                        self.execute_effect(effect).await;
                    }
                    // A folder fill can start a new checked search. Keep the
                    // same post-event synchronization as an ordinary key.
                    break 'key_input;
                }
                if self.completion_key(&mut key) {
                    return true;
                }
                // The user can navigate before the first draw, but only a
                // visible field or a complete review can be confirmed.
                if super::input::altgr_candidate(key, windows).is_some()
                    && (self.quitting
                        || self.terminal_action.is_some()
                        || self.state.session_id != Some(self.session_id)
                        || self.state.workspace_root != self.runtime.workspace_root
                        || self.state.pending_question.is_some() && !self.owns_question()
                        || self.state.pending_secret.is_some() && !self.owns_tool_prompt())
                {
                    return true;
                }
                if self.linked_tab_key(key) {
                    return true;
                }
                if clipboard || selected {
                    // Cancelling a read or dismissing a selection cannot
                    // authorize a second action with the same key.
                    self.state.tabs.action_frame = None;
                    if let Some(menu) = &mut self.state.agent_menu {
                        menu.painted = false;
                    }
                    if let Overlay::Export(menu) = &mut self.state.overlay {
                        menu.screen = None;
                    }
                    if let Overlay::DirectoryCopy(menu) = &mut self.state.overlay {
                        menu.disarm();
                    }
                    if let Overlay::Jobs(menu) = &mut self.state.overlay {
                        menu.interrupt();
                    }
                }
                if !clipboard && !selected && self.animation_key(key) {
                    return true;
                }
                if self.start_job_follow(key) {
                    return true;
                }
                if self
                    .copy_export_path(key, super::clipboard::send_reviewed)
                    .await
                {
                    return true;
                }
                if self
                    .tab_picker_key(key, windows, super::clipboard::send_reviewed)
                    .await
                {
                    return true;
                }
                if key.code == crossterm::event::KeyCode::Tab
                    && key.modifiers.is_empty()
                    && self.state.prompt_available()
                    && matches!(self.state.overlay, Overlay::Tabs { closed: false, .. })
                {
                    if key.kind == crossterm::event::KeyEventKind::Press && !clipboard {
                        self.insert_tab_mention();
                    }
                    return true;
                }
                if self.child_access_key(key, selected || clipboard || permission_press.is_some()) {
                    return true;
                }
                self.state.enable_question_tabs();
                if self.state.question_shortcut(key).is_some() && !self.owns_question() {
                    self.state.question_page = None;
                    return true;
                }
                if self.state.question_answer_key(key) && !self.can_answer_question() {
                    // Keep the read position if more of the form is hidden.
                    // A missing frame cannot be created by pressing Enter.
                    self.state.reject_question_answer();
                    return true;
                }
                if !selected
                    && !clipboard
                    && permission_press.is_none()
                    && (self.stop_permission_turn(key)
                        || (source_key == key && self.deny_step_reads(key))
                        || self.permission_rule_key(key)
                        || (!self.state.previewing_rule()
                            && (Box::pin(self.permission_choice_key(key)).await
                                || self.open_permission_note(key))))
                {
                    return true;
                }
                if self.state.tool_grant_key(key) && !self.can_grant_tool() {
                    self.state.painted_tool = None;
                    return true;
                }
                if self.state.delete_confirmation_key(key) && !self.take_delete_frame() {
                    return true;
                }
                if self.reuse_key(key, selected || clipboard || permission_press.is_some()) {
                    return true;
                }
                if matches!(&self.state.overlay, Overlay::Fork(menu) if menu.undo.is_some())
                    && self.state.prompt_available()
                    && key.modifiers == crossterm::event::KeyModifiers::CONTROL
                    && matches!(key.code, crossterm::event::KeyCode::Char('d' | 'D'))
                {
                    if !selected && !clipboard && key.kind == crossterm::event::KeyEventKind::Press
                    {
                        Box::pin(self.confirm_interruption_undo()).await;
                    }
                    return true;
                }
                if matches!(self.state.overlay, Overlay::TurnRedo(_))
                    && self.state.prompt_available()
                    && key.modifiers == crossterm::event::KeyModifiers::CONTROL
                    && matches!(key.code, crossterm::event::KeyCode::Char('y' | 'Y'))
                {
                    if !clipboard {
                        Box::pin(self.confirm_turn_redo(key)).await;
                        if self.state.overlay.is_none() {
                            self.state.history_barrier = true;
                        }
                    }
                    return true;
                }
                if !selected
                    && !clipboard
                    && matches!(self.state.overlay, Overlay::ToolOutput(_))
                    && Box::pin(self.tool_page_from_key(key, super::clipboard::send_reviewed)).await
                {
                    return true;
                }
                if self.state.timeline_menu().is_some()
                    && Box::pin(self.timeline_from_key(key, super::clipboard::send_reviewed)).await
                {
                    return true;
                }
                if key.code == crossterm::event::KeyCode::Enter
                    && key.kind == crossterm::event::KeyEventKind::Press
                    && key.modifiers.is_empty()
                    && self.refresh_prompt_choice()
                {
                    return true;
                }
                let prior_view = self.state.view;
                let viewing_tasks = matches!(self.state.overlay, Overlay::Todos(_));
                let reset = matches!(self.state.overlay, Overlay::Transcript { .. })
                    && matches!(key.code, crossterm::event::KeyCode::Char('r' | 'R'));
                let local = self.state.session_id == Some(self.session_id)
                    && self.state.workspace_root == self.runtime.workspace_root;
                if self.state.find_ask.is_some()
                    && super::find::active(&self.state)
                    && super::clipboard::selection::ask_key(source_key)
                {
                    if local
                        && !selected
                        && !clipboard
                        && permission_press.is_none()
                        && source_key == key
                        && key.kind == crossterm::event::KeyEventKind::Press
                    {
                        self.ask_find_passage();
                    }
                    return true;
                }
                if key.code == crossterm::event::KeyCode::Enter
                    && self.state.prompt_available()
                    && self.state.selected_prompt_history().is_some()
                {
                    if local
                        && !selected
                        && !clipboard
                        && key.modifiers.is_empty()
                        && key.kind == crossterm::event::KeyEventKind::Press
                    {
                        self.recall_from_palette();
                    }
                    return true;
                }
                if self.state.navigation_page.is_some()
                    && self.state.prompt_available()
                    && matches!(&self.state.overlay,Overlay::Navigation{timeline,..} if timeline.as_ref().is_none_or(|m|m.review.is_none()))
                    && (key.code == crossterm::event::KeyCode::Enter
                        || key.code == crossterm::event::KeyCode::Tab
                            && self.state.keymap.find_enter_cycles()
                            && super::find::active(&self.state))
                    && key.kind == crossterm::event::KeyEventKind::Press
                    && key.modifiers.is_empty()
                    && !self.state.awaiting_navigation_page()
                    && (!local
                        || self.state.timeline_menu().is_some_and(|menu| {
                            menu.revision.is_some()
                                && (!menu.current(&self.state) || !self.timeline_revision_current())
                        }))
                {
                    self.state.close_overlay();
                    self.state.push_notice(
                        NoticeKind::Warning,
                        "Conversation changed. Reopen the search.",
                    );
                    return true;
                }
                if !local
                    && self.state.prompt_available()
                    && matches!(
                        self.state.overlay,
                        Overlay::Stash { .. } | Overlay::SavedDrafts(_)
                    )
                {
                    self.state.close_overlay();
                    return true;
                }
                if !local
                    && matches!(
                        self.state.overlay,
                        Overlay::Diff(_)
                            | Overlay::Agent { .. }
                            | Overlay::Handoffs(_)
                            | Overlay::Approvals(_)
                            | Overlay::Update(_)
                            | Overlay::Aside(_)
                            | Overlay::Goal(_)
                            | Overlay::ChatCopy(_)
                            | Overlay::DirectoryCopy(_)
                            | Overlay::TurnRedo(_)
                            | Overlay::PendingSteers(_)
                    )
                {
                    self.state.close_overlay();
                    return true;
                }
                if matches!(self.state.overlay, Overlay::Skills { .. })
                    && self.state.prompt_available()
                    && key.code == crossterm::event::KeyCode::Enter
                    && (skill_press.is_some()
                        || !self
                            .state
                            .skill_menu
                            .as_ref()
                            .is_some_and(|menu| menu.pointer.complete(&self.state)))
                {
                    self.state.suppress_repeat = true;
                    return true;
                }
                if matches!(self.state.overlay, Overlay::Agent { .. })
                    && self.state.prompt_available()
                    && key.modifiers == crossterm::event::KeyModifiers::CONTROL
                    && matches!(key.code, crossterm::event::KeyCode::Char('n' | 'N'))
                    && !self.state.keymap.agent_ctrl_n_moves()
                {
                    if key.kind == crossterm::event::KeyEventKind::Press && !selected && !clipboard
                    {
                        self.new_chat_from_picker();
                    }
                    self.state.suppress_repeat = true;
                    return true;
                }
                // The host requires a painted, complete identity. The state
                // reducer separately checks that the selected profile still
                // belongs to this chat and the active roster.
                if matches!(self.state.overlay, Overlay::Agent { .. })
                    && self.state.prompt_available()
                    && matches!(
                        key.code,
                        crossterm::event::KeyCode::Enter | crossterm::event::KeyCode::Tab
                    )
                    && (self.active_job.is_some()
                        || self.active_agent != self.state.active_agent
                        || !self
                            .state
                            .current_agent_menu()
                            .is_some_and(|menu| menu.painted))
                {
                    self.state.suppress_repeat = true;
                    return true;
                }
                let show_folder = local && !clipboard && self.state.wants_status_folder(key);
                if attachment
                    .as_deref()
                    .is_some_and(|receipt| self.stale_attachment_erase(receipt, key))
                {
                    return true;
                }
                // A media take-back restores private stored bytes. Only a
                // physical key on its own fully painted review may do it.
                if self.state.prompt_available()
                    && matches!(&self.state.overlay,Overlay::Fork(menu) if menu.recovering_media())
                    && key.modifiers == crossterm::event::KeyModifiers::CONTROL
                    && matches!(key.code, crossterm::event::KeyCode::Char('y' | 'Y'))
                {
                    if local
                        && !selected
                        && !clipboard
                        && permission_press.is_none()
                        && key.kind == crossterm::event::KeyEventKind::Press
                    {
                        Box::pin(self.confirm_interrupted_media()).await;
                    }
                    return true;
                }
                let direct_key = local
                    && !clipboard
                    && !selected
                    && key.kind == crossterm::event::KeyEventKind::Press
                    && self.state.overlay.is_none()
                    && self.state.prompt_available();
                // Routing consumes a leader. Check the actual physical
                // stroke first, without translating a shortcut to Enter.
                let leader_key = self.state.leader_pending()
                    && (key.modifiers - crossterm::event::KeyModifiers::SHIFT).is_empty();
                let redo_binding = direct_key && self.state.keymap.redo_binding(key, leader_key);
                let undo_binding = direct_key && self.state.keymap.undo_binding(key, leader_key);
                let undo_painted = undo_binding
                    && permission_press.is_none()
                    && self
                        .undo_frame
                        .take()
                        .is_some_and(|frame| frame.current(self));
                // The completion owns literal /fork input until this
                // Enter. A synthetic effect or pasted command has no chain.
                let physical_enter = local
                    && !selected
                    && !clipboard
                    && completion_press.is_none()
                    && key.kind == crossterm::event::KeyEventKind::Press
                    && key.code == crossterm::event::KeyCode::Enter
                    && key.modifiers.is_empty();
                let may_open_side = physical_enter
                    && source_key == key
                    && !matches!(self.state.overlay, Overlay::Aside(_));
                let typed_command = physical_enter
                    && matches!(
                        self.state.composer.chars(),
                        ['/', 'f', 'o', 'r', 'k']
                            | ['/', 'b', 't', 'w']
                            | ['/', 's', 'i', 'd', 'e']
                    )
                    && self
                        .state
                        .command_input
                        .as_deref()
                        .is_some_and(|typed| typed.current(self));
                let typed_fork =
                    typed_command && self.state.composer.chars() == ['/', 'f', 'o', 'r', 'k'];
                let plain_send = direct_key
                    && key.code == crossterm::event::KeyCode::Enter
                    && key.modifiers.is_empty()
                    && self.active_job.is_none()
                    && !self.state.busy
                    && self.state.composer.plain_queue_input()
                    && !self.state.pending_files.has_recordings();
                let files_only = plain_send
                    && self.state.composer.is_empty()
                    && attachment
                        .as_deref()
                        .is_some_and(|frame| self.all_files_painted(frame));
                let last_queue = queue.as_ref().or(keyboard_queue.as_ref());
                // A stale cue for steering a running turn must not submit
                // a new turn if that job settled before the next repaint.
                if plain_send
                    && (self.state.busy_line.is_some()
                        || last_queue.is_some_and(|p| p.labels[super::queue::BUSY_LABEL].is_some()))
                {
                    self.state.suppress_repeat = true;
                    return true;
                }
                let edit = if direct_key {
                    self.state
                        .busy_line_edit(key, &self.checkout_owner, self.active_job)
                } else {
                    None
                };
                let stroke = (local && !selected && !clipboard && completion_press.is_none())
                    .then(|| self.command_stroke(key))
                    .flatten();
                let palette = matches!(self.state.overlay, Overlay::Palette(_));
                if !palette && key.kind != crossterm::event::KeyEventKind::Release {
                    if direct_key && super::palette::shortcut(key) {
                        if let Some(target) = &mut self.state.transcript_palette {
                            target.owner = Arc::downgrade(&self.checkout_owner);
                        }
                    } else {
                        self.state.transcript_palette = None;
                    }
                }
                let busy_enter = if direct_key
                    && key.code == crossterm::event::KeyCode::Enter
                    && key.modifiers.is_empty()
                    && self.active_job == Some(self.job_seq)
                    && self
                        .turn_runner
                        .as_ref()
                        .is_some_and(|runner| !runner.is_cancelled() && self.same_tab_route(runner))
                    && self.state.may_use_busy_enter()
                {
                    let target = last_queue.filter(|target| {
                        target.pressed.is_none() && target.editor.is_some() && target.owned(self)
                    });
                    if self.state.composer.is_empty() {
                        target.map(|_| super::queue::BusyEnter::Review)
                    } else if target.is_some_and(|t| t.labels[super::queue::BUSY_LABEL].is_some())
                        && self.busy_steer_authorized()
                    {
                        Some(super::queue::BusyEnter::Steer)
                    } else {
                        Some(super::queue::BusyEnter::Explain)
                    }
                } else {
                    None
                };
                // Only the direct key and its own resulting plain denial
                // can decline identical, still-unseen parallel reads.
                let reviewed = if local && !selected && !clipboard && permission_press.is_none() {
                    self.reviewed_read_decline(key)
                } else {
                    None
                };
                let copy_prefix =
                    copy_prefix.filter(|proof| direct_key && proof.recognizes(self, key));
                let editor = if direct_key
                    && self.state.leader_pending()
                    && self.state.keymap.prompt_editor_suffix(key)
                {
                    editor_prefix
                } else if local
                    && !selected
                    && !clipboard
                    && completion_press.is_none()
                    && key.kind == crossterm::event::KeyEventKind::Press
                    && key.modifiers.is_empty()
                    && matches!(
                        key.code,
                        crossterm::event::KeyCode::Enter | crossterm::event::KeyCode::Tab
                    )
                    && (self
                        .state
                        .command_selected(super::completions::BuiltinCommand::Editor)
                        || direct_key && self.state.composer.chars().first() == Some(&'/'))
                    && self
                        .state
                        .command_input
                        .as_deref()
                        .is_none_or(|typed| typed.current(self))
                {
                    EditorField::capture(self, true)
                } else {
                    None
                };
                let direct_enter = direct_key
                    && key.code == crossterm::event::KeyCode::Enter
                    && key.modifiers.is_empty()
                    && !self.state.leader_pending()
                    && completion_press.is_none();
                let exit_allowed = local
                    && !selected
                    && !clipboard
                    && completion_press.is_none()
                    && !self.quitting
                    && self.active_job.is_none()
                    && self.terminal_action.is_none();
                let mut submit = false;
                let mut effects = self.state.route_platform_key(
                    key,
                    Instant::now(),
                    windows,
                    busy_enter,
                    Some(super::input::LiveKey {
                        submit: &mut submit,
                        exit_allowed,
                        recall: &admission::recall_validator(
                            &self.runtime,
                            &self.workspaces,
                            self.session_id,
                            self.active_agent.as_deref(),
                        ),
                    }),
                    Some(|| {
                        if !local {
                            return Err("This chat is no longer active. Your draft was kept.");
                        }
                        excerpt_host::reference_protection(&self.runtime, &self.secret_store)
                    }),
                );
                if may_open_side && matches!(self.state.overlay, Overlay::Aside(_)) {
                    self.bind_aside_destination(typed_command);
                }
                if direct_key && matches!(self.state.overlay, Overlay::Palette(_)) {
                    self.bind_prompt_history();
                }
                let mut submission = if submit {
                    self.take_editor_prompt(direct_enter)
                        .map(|(prompt, review)| {
                            effects.push(prompt.into_effect());
                            review
                        })
                } else {
                    None
                };
                if direct_key
                    && self.state.leader_pending()
                    && self.state.keymap.is_leader(self.state.view, key)
                {
                    self.editor_prefix = EditorField::capture(self, false);
                    self.copy_prefix = self.capture_copy_prefix();
                    if let Some(frame) = &mut self.undo_frame {
                        frame.leader = self.state.leader_at;
                    }
                }
                self.remember_command(key, stroke);
                self.state.remember_busy_line(
                    key,
                    edit.filter(|_| effects.is_empty()),
                    &self.checkout_owner,
                );
                if direct_key
                    && key.code == crossterm::event::KeyCode::Char('!')
                    && self.state.user_shell == UserShell::Editing
                {
                    self.typed_shell = Some(self.session_id);
                }
                if !viewing_tasks
                    && matches!(self.state.overlay, Overlay::Todos(_))
                    && !self.state.todos.is_empty()
                {
                    let guard = local
                        .then(|| {
                            excerpt_host::reference_protection(&self.runtime, &self.secret_store)
                                .ok()
                        })
                        .flatten();
                    self.state.recheck_todos(guard.as_ref());
                }
                self.persist_view(prior_view, reset, confirm_tabs && local && !clipboard);
                let reviewed = reviewed.filter(|_| effects.len() == 1);
                let mut editor = editor.filter(|_| effects.len() == 1);
                let mut copy_prefix = copy_prefix.filter(|_| effects.len() == 1);
                for effect in effects {
                    match effect {
                        Effect::Terminal(action @ TerminalAction::Editor { slash }) => {
                            if let Some(owner) =
                                editor.take().filter(|owner| owner.current(self, slash))
                            {
                                self.editor_owner = Some(owner);
                                self.terminal_action = Some(action);
                            } else {
                                self.editor_notice();
                            }
                        }
                        Effect::AnswerPermission {
                            request_id,
                            decision: PermissionDecision::Deny,
                        } if reviewed == Some(request_id) => {
                            let accepted = self
                                .runtime
                                .permission_engine
                                .decline_reviewed(request_id, self.session_id);
                            self.finish_permission_answer(
                                request_id,
                                PermissionDecision::Deny,
                                accepted,
                            );
                        }
                        Effect::Media {
                            session,
                            action:
                                super::media::MediaAction::ReviewStaged {
                                    index,
                                    batch,
                                    forward,
                                },
                        } => {
                            if let Some(receipt) = attachment.as_deref().filter(|_| direct_key) {
                                self.review_file_from_key(receipt, session, index, batch, forward);
                            }
                        }
                        Effect::ForkPicker {
                            session,
                            action: super::fork_picker::Action::Open { slash },
                        } if (slash && typed_fork) || (!slash && direct_key) => {
                            self.execute_effect(effect).await;
                            self.bind_reuse_origin(session, slash);
                        }
                        Effect::Queue(ref request)
                            if direct_key
                                && request.enter_review(
                                    self.session_id,
                                    self.state.followups.revision(),
                                )
                                && last_queue.is_some_and(|p| {
                                    p.labels[super::queue::FRONT_LABEL].is_some()
                                }) =>
                        {
                            // The frame was taken at the start of this event.
                            // Replaying the effect alone never grants a steer.
                            if !last_queue.is_some_and(|p| self.steer_displayed_front(p)) {
                                self.state.push_notice(NoticeKind::Warning,"Could not steer the displayed line. Review the queue with /queue.");
                            }
                        }
                        Effect::SendPrompt(_) if plain_send => {
                            let before = self.runtime.repository.saved_search_revision().ok();
                            self.execute_reviewed_effect(effect, submission.take())
                                .await;
                            self.track_interruption(before, files_only);
                        }
                        Effect::CancelTurn if direct_key && self.state.cancelling => {
                            self.cancel_with_interruption_review();
                        }
                        Effect::ReviewInterruption(session) if undo_binding => {
                            self.review_interrupted_undo(session, undo_painted);
                        }
                        Effect::ReviewInterruption(session) if direct_key => {
                            self.review_interruption(session);
                        }
                        Effect::ExpandStoppedShell(source) if direct_key => {
                            self.expand_stopped_shell(*source);
                        }
                        Effect::ToggleVisibleSummary | Effect::ToggleVisibleGroup
                            if palette
                                && local
                                && !selected
                                && !clipboard
                                && key.kind == crossterm::event::KeyEventKind::Press
                                && key.code == crossterm::event::KeyCode::Enter
                                && key.modifiers.is_empty() =>
                        {
                            if matches!(effect, Effect::ToggleVisibleGroup) {
                                self.toggle_visible_group()
                            } else {
                                self.toggle_visible_summary()
                            }
                        }
                        Effect::ReviewAttachment(session) if direct_key => {
                            Box::pin(self.review_attachment(session)).await;
                        }
                        Effect::ShowStatus if show_folder => Box::pin(self.status_from_key()).await,
                        Effect::PasteClipboard(session)
                            if local && !clipboard && !selected && clipboard::paste_key(key) =>
                        {
                            self.read_clipboard(session, None, super::clipboard::image::paste)
                        }
                        Effect::Copy(target)
                            if !clipboard && key.code != crossterm::event::KeyCode::Enter =>
                        {
                            Box::pin(self.copy_shortcut_from_key(
                                key,
                                target,
                                copy_prefix.take(),
                                super::clipboard::send_reviewed,
                            ))
                            .await
                        }
                        Effect::Copy(target) if !clipboard => {
                            Box::pin(self.copy_from_key(
                                key,
                                target,
                                super::clipboard::send_reviewed,
                            ))
                            .await
                        }
                        Effect::ReviewTurnRedo(id) if !clipboard && local => {
                            self.review_turn_redo(key, id, redo_binding)
                        }
                        Effect::PendingSteer(id) if !clipboard && local => {
                            self.pending_steer_from_key(key, id)
                        }
                        Effect::CopyDirectory(id) if !clipboard => {
                            Box::pin(self.confirm_directory_copy(
                                key,
                                id,
                                super::clipboard::send_reviewed,
                            ))
                            .await
                        }
                        Effect::AsideLookup(id) => {
                            if !clipboard && !selected && local && source_key == key {
                                self.aside_lookup_key(source_key, id);
                            } else if let Overlay::Aside(menu) = &mut self.state.overlay {
                                menu.invalidate();
                            }
                        }
                        Effect::AsideSaved(id) => {
                            if !clipboard && !selected && local && source_key == key {
                                self.saved_aside_key(source_key, id);
                            } else if let Overlay::Aside(menu) = &mut self.state.overlay {
                                menu.invalidate();
                            }
                        }
                        Effect::AsideAnswer(id) if !clipboard => {
                            self.answer_from_key(key, id, super::clipboard::send_reviewed)
                                .await
                        }
                        other => self.execute_reviewed_effect(other, submission.take()).await,
                    }
                }
            }
            Event::Paste(_) if self.state.user_shell.running() => {}
            Event::Paste(text)
                if self.state.user_shell == UserShell::Editing && text.contains(['\n', '\r']) =>
            {
                self.state.push_notice(
                    NoticeKind::Warning,
                    "Paste a single command without line breaks.",
                );
            }
            Event::Paste(text)
                if self.state.displayed_diff().is_some_and(|menu| {
                    menu.filter.is_some() || menu.bases.is_some() || menu.find.is_some()
                }) =>
            {
                let text = zeroize::Zeroizing::new(text);
                if !clipboard
                    && self.state.session_id == Some(self.session_id)
                    && self.state.workspace_root == self.runtime.workspace_root
                {
                    if let Overlay::Diff(menu) = &mut self.state.overlay {
                        menu.filter_paste(&text);
                    }
                }
            }
            Event::Paste(text) => self.state.handle_paste(&zeroize::Zeroizing::new(text)),
            Event::Mouse(mouse) => {
                let prior_view = self.state.view;
                let button_target = self.state.tab_button_target(mouse);
                let dismissed = mouse.kind != MouseEventKind::Moved
                    && if button_target {
                        // The close mark itself must survive its press.
                        self.state.tab_pointer.leave_title()
                    } else {
                        self.state.tab_pointer.leave()
                    };
                let wheel = matches!(
                    mouse.kind,
                    MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
                );
                let blocked = clipboard
                    || self.quitting
                    || self.terminal_action.is_some()
                    || self.state.session_id != Some(self.session_id)
                    || self.state.workspace_root != self.runtime.workspace_root;
                if matches!(
                    self.state.overlay,
                    Overlay::Stash { .. } | Overlay::SavedDrafts(_)
                ) && self.state.prompt_available()
                {
                    self.state.tab_pointer.clear();
                    self.state.scrollbar_input = None;
                    for effect in self.draft_mouse(mouse, blocked || selected) {
                        self.execute_effect(effect).await;
                    }
                    return true;
                }
                if matches!(self.state.overlay, Overlay::Queue(_))
                    && self.state.pending_permission.is_none()
                {
                    // Never let generic wheel navigation dismiss a review or
                    // move its selection. Only a painted list accepts input.
                    self.state.tab_pointer.clear();
                    self.state.scrollbar_input = None;
                    if !blocked && !selected && self.state.prompt_available() {
                        if let Some(target) = queue {
                            self.queue_list_mouse(target, mouse);
                        }
                    }
                    return true;
                }
                if matches!(self.state.overlay, Overlay::Media(_))
                    && self.state.pending_permission.is_none()
                {
                    self.state.tab_pointer.clear();
                    self.state.scrollbar_input = None;
                    let blocked = blocked
                        || selected
                        || self.active_job.is_some()
                        || self.turn_runner.is_some()
                        || self.subtask.is_some();
                    if let Some(index) = self.state.media_card_click(mouse, blocked) {
                        self.open_media_card(index);
                        return true;
                    }
                    if let Some(changed) = self.state.media_pointer(mouse, blocked) {
                        return changed;
                    }
                    self.state.handle_mouse(mouse.kind);
                    self.start_preview();
                    return true;
                }
                if matches!(self.state.overlay, Overlay::Agent { .. })
                    && self.state.prompt_available()
                {
                    self.state.tab_pointer.clear();
                    self.state.scrollbar_input = None;
                    if let Some(effects) = self.agent_mouse(mouse, blocked || selected) {
                        for effect in effects {
                            self.execute_effect(effect).await;
                        }
                        self.state.picker_barrier = true;
                        self.state.suppress_repeat = true;
                    }
                    return true;
                }
                if matches!(&self.state.overlay, Overlay::Fork(menu) if menu.preview.is_none())
                    && self.state.prompt_available()
                {
                    self.state.tab_pointer.clear();
                    self.state.scrollbar_input = None;
                    let blocked = blocked
                        || selected
                        || self.active_job.is_some()
                        || self.turn_runner.is_some()
                        || self.subtask.is_some();
                    if let Some(effect) = self.state.fork_list_mouse(mouse, blocked) {
                        self.execute_effect(effect).await;
                    }
                    return true;
                }
                if matches!(self.state.overlay, Overlay::Palette(_))
                    && self.state.prompt_available()
                {
                    self.state.tab_pointer.clear();
                    self.state.scrollbar_input = None;
                    for effect in self.palette_mouse(mouse, blocked || selected) {
                        self.execute_effect(effect).await;
                    }
                    return true;
                }
                if matches!(self.state.overlay, Overlay::Model { .. })
                    && self.state.prompt_available()
                {
                    self.state.tab_pointer.clear();
                    self.state.scrollbar_input = None;
                    for effect in self.model_mouse(mouse, model_press, blocked || selected) {
                        self.execute_effect(effect).await;
                    }
                    return true;
                }
                if matches!(
                    self.state.overlay,
                    Overlay::Tabs { .. } | Overlay::Sessions { .. }
                ) && self.state.prompt_available()
                {
                    self.state.tab_pointer.clear();
                    self.state.scrollbar_input = None;
                    return !blocked && !selected && self.tab_picker_mouse(mouse, tab_picker).await;
                }
                if matches!(self.state.overlay, Overlay::Skills { .. })
                    && self.state.prompt_available()
                {
                    self.state.tab_pointer.clear();
                    self.state.scrollbar_input = None;
                    return !blocked && !selected && self.skill_mouse(mouse, skill_press);
                }
                if matches!(self.state.overlay, Overlay::Workspaces(_))
                    && self.state.prompt_available()
                {
                    self.state.tab_pointer.clear();
                    self.state.scrollbar_input = None;
                    return !blocked && !selected && self.state.workspace_mouse(mouse, tab_picker);
                }
                if !blocked && !selected && self.completion_mouse(mouse, completion_press) {
                    self.state.tab_pointer.clear();
                    self.state.scrollbar_input = None;
                    return true;
                }
                if let Some(target) = prompt_wheel.filter(|_| !blocked && !selected) {
                    if !wheel {
                        // Motion or a plain click can leave the frame unchanged.
                        self.prompt_wheel = Some(target);
                    } else if self.scroll_prompt(target, mouse) {
                        self.state.tab_pointer.clear();
                        self.state.scrollbar_input = None;
                        return true;
                    }
                }
                if !blocked && !wheel && !selected {
                    if let Some(target) = composer {
                        if self
                            .composer_drag(target, mouse, super::clipboard::send_reviewed)
                            .await
                        {
                            self.state.tab_pointer.clear();
                            self.state.scrollbar_input = None;
                            return true;
                        }
                    }
                    if attachment.is_some_and(|target| self.point_at_file(target, mouse))
                        || paste.is_some_and(|target| self.paste_click(target, mouse))
                    {
                        self.state.tab_pointer.clear();
                        self.state.scrollbar_input = None;
                        return true;
                    }
                    if self.state.directory_click(mouse, directory_press) {
                        if matches!(mouse.kind, crossterm::event::MouseEventKind::Up(_)) {
                            if let Some(target) = self.state.directory_pointer.take() {
                                Box::pin(self.review_clicked_directory(target)).await;
                            }
                        }
                        return true;
                    }
                    if self.state.latest_pointer.is_some() {
                        // The running list can change between press and release,
                        // even without a repaint (including a new denial).
                        if latest_press.is_some() {
                            self.sync_shell_activity();
                        }
                        if let Some(effects) = self.state.status_click(mouse, latest_press) {
                            for effect in effects {
                                self.execute_effect(effect).await;
                            }
                            return true;
                        }
                    }
                    let clicked = queue
                        .and_then(|target| self.queue_click(target, mouse))
                        .or_else(|| {
                            background.and_then(|target| self.background_click(target, mouse))
                        })
                        .or_else(|| goal.and_then(|target| self.state.goal_click(target, mouse)));
                    if let Some(effects) = clicked {
                        self.state.tab_pointer.clear();
                        self.state.scrollbar_input = None;
                        for effect in effects {
                            self.execute_effect(effect).await;
                        }
                        return true;
                    }
                }
                if let Some(pointer) = tools.filter(|_| !blocked && !wheel && !selected) {
                    if self.tool_click(pointer, mouse) {
                        self.state.tab_pointer.clear();
                        self.state.scrollbar_input = None;
                        return true;
                    }
                }
                if button_press.is_some() || button_target {
                    self.state.scrollbar_input = None;
                    if blocked || selected || !self.state.tab_pointer_ready() {
                        self.state.tab_pointer.clear();
                        return true;
                    }
                    if let Some(effect) = self.tab_button_effect(mouse, button_press) {
                        self.execute_effect(effect).await;
                        self.state.tabs.button_barrier = true;
                    }
                    if self.state.tab_pointer.button_press.is_none() {
                        self.state.tab_pointer.leave();
                    }
                    return true;
                }
                if mouse.kind == MouseEventKind::Moved {
                    if blocked || selected || !self.state.tab_pointer_ready() {
                        if self.state.tab_pointer.leave() {
                            return true;
                        }
                    } else if let Some(changed) = self.state.move_over_tabs(mouse) {
                        return changed;
                    }
                }
                if !blocked
                    && (wheel
                        || matches!(
                            mouse.kind,
                            MouseEventKind::ScrollLeft | MouseEventKind::ScrollRight
                        ))
                {
                    if let Some(changed) = self.state.scroll_tabs(mouse) {
                        self.state.scrollbar_input = None;
                        return changed || dismissed;
                    }
                }
                if blocked || !self.state.tab_pointer_ready() {
                    self.state.tab_pointer.clear();
                } else if wheel {
                    self.state.tab_pointer.invalidate_hits();
                } else if let Some(effects) = self.state.tab_mouse(mouse, || {
                    let directory =
                        crate::runtime::canonicalize_workspace(&self.runtime.loaded.paths.data_dir)
                            .ok()?;
                    workspace_host::directory_id(&directory).ok()
                }) {
                    self.state.scrollbar_input = None;
                    self.persist_view(prior_view, false, false);
                    for effect in effects {
                        self.execute_effect(effect).await;
                    }
                    return true;
                }
                if self.state.pending_permission.is_some() {
                    if blocked || selected || !self.state.view.mouse_capture {
                        return false;
                    }
                    if !wheel {
                        return Box::pin(self.permission_click(mouse, permission_press)).await;
                    }
                    self.state.handle_mouse(mouse.kind);
                    return true;
                }
                if !wheel
                    && self
                        .state
                        .timeline_menu()
                        .is_some_and(|menu| menu.review.is_none())
                {
                    use crossterm::event::MouseButton;
                    let click = matches!(
                        mouse.kind,
                        MouseEventKind::Down(MouseButton::Left)
                            | MouseEventKind::Up(MouseButton::Left)
                    );
                    let blocked = blocked
                        || !self.state.view.mouse_capture
                        || click && !self.timeline_revision_current();
                    return self.state.timeline_pick(mouse, blocked);
                }
                let review = self.state.displayed_diff().is_some();
                if let Overlay::Diff(menu) = &mut self.state.overlay {
                    if blocked || !self.state.view.mouse_capture || !review {
                        menu.invalidate_files();
                        return false;
                    }
                    if menu.find.is_some() {
                        return false;
                    }
                    if let Some(ticket) = menu.image_pointer(mouse) {
                        self.open_diff(ticket);
                        return true;
                    }
                    if menu.preview.is_some() {
                        return wheel;
                    }
                    if wheel && menu.chat.enabled && menu.page == 0 {
                        return false;
                    }
                    if menu.chat_pointer(mouse) {
                        return true;
                    }
                    if !wheel {
                        return menu.file_pointer(mouse);
                    }
                }
                if !self.state.view.mouse_capture {
                    self.state.scrollbar_input = None;
                    return false;
                }
                if self.state.overlay.is_none() && !wheel {
                    if blocked {
                        self.state.scrollbar_input = None;
                        return clipboard && self.active_clipboard.is_none();
                    }
                    return self.state.scrollbar_pointer(mouse)
                        || (selected && !self.state.selection.active())
                        || dismissed;
                }
                if matches!(self.state.overlay, Overlay::Jobs(_) | Overlay::Workers(_))
                    && self.state.prompt_available()
                {
                    self.state.tab_pointer.clear();
                    self.state.scrollbar_input = None;
                    let effects = if matches!(self.state.overlay, Overlay::Workers(_)) {
                        self.worker_mouse(mouse, blocked || selected)
                    } else {
                        self.job_mouse(mouse, blocked || selected)
                    };
                    for effect in effects {
                        self.execute_effect(effect).await;
                    }
                } else {
                    self.state.handle_mouse(mouse.kind);
                    self.start_preview();
                }
            }
            Event::Resize(_, _) => {
                self.state.summary_reflow_pending = true;
                if !same_tool {
                    self.state.invalidate_permission_frame();
                }
                if let Some(menu) = self.state.timeline_menu_mut() {
                    menu.invalidate_rows();
                    if let Some(review) = &mut menu.review {
                        review.reset();
                    }
                }
                if let Overlay::Goal(menu) = &mut self.state.overlay {
                    menu.invalidate();
                }
                if let Overlay::Aside(menu) = &mut self.state.overlay {
                    menu.invalidate();
                }
                if let Overlay::Handoffs(menu) = &mut self.state.overlay {
                    menu.disarm();
                }
                if let Overlay::Tabs { painted, .. } = &mut self.state.overlay {
                    *painted = None;
                }
                if let Overlay::Diff(menu) = &mut self.state.overlay {
                    menu.invalidate_files();
                }
                // No prior frame is a valid confirmation of a resized job panel.
                if let Overlay::Workers(menu) = &mut self.state.overlay {
                    menu.disarm();
                }
            }
            _ => {}
        }
        self.expire_turn_redo();
        self.bind_timeline();
        self.resolve_chat_lookup();
        self.sync_file_search();
        self.sync_workers();
        self.sync_jobs();
        true
    }

    async fn execute_effect(&mut self, effect: Effect) {
        self.execute_reviewed_effect(effect, None).await;
    }

    async fn execute_reviewed_effect(
        &mut self,
        effect: Effect,
        submission: Option<Box<admission::Review>>,
    ) {
        // Consume one-use selections even if a later host guard vetoes
        // them. A rejected intent must not revive after a modal closes.
        let archive = if let Effect::SetSessionArchived { id, archived } = effect {
            let Some(review) = self.state.take_picker_archive(id, archived) else {
                return;
            };
            Some(review)
        } else {
            None
        };
        let compact = if matches!(effect, Effect::Compact) {
            self.state.take_compaction_request()
        } else {
            None
        };
        let rename = if let Effect::Tab {
            action: super::state::TabAction::RenameActive(ticket),
            ..
        } = effect
        {
            self.state.take_active_rename(ticket)
        } else {
            None
        };
        let model_effort = if let Effect::ApplyModelEffort(ticket) = effect {
            let Some(pick) = self.state.model_menu.take_effort(ticket) else {
                return;
            };
            if !self.state.overlay.is_none()
                || !pick.owner_current(&self.state)
                || self.active_clipboard.is_some()
                || self.active_excerpt.is_some()
            {
                return;
            }
            Some(pick)
        } else {
            None
        };
        if let Effect::Steer { session, ticket } = effect {
            // Consume even a rejected receipt. It cannot become valid
            // later when a modal closes or the original chat returns.
            if !self.state.consume_steer(session, ticket)
                || self.active_clipboard.is_some()
                || self.active_excerpt.is_some()
                || self.session_id != session
            {
                return;
            }
        }
        self.state.close_pip();
        if matches!(self.state.overlay, Overlay::SavedDrafts(_))
            && !matches!(
                effect,
                Effect::SavedDraft(_) | Effect::Quit | Effect::CancelTurn
            )
        {
            return;
        }
        if self.state.checking_out()
            && !matches!(
                effect,
                Effect::Workspace {
                    action: super::workspace::WorkspaceAction::Checkout(_),
                    ..
                } | Effect::Quit
            )
        {
            return;
        }
        if matches!(self.state.overlay, Overlay::Credentials(_))
            && !matches!(effect, Effect::SaveCredentials(_) | Effect::Quit)
        {
            return;
        }
        if matches!(self.state.overlay, Overlay::Debug(_))
            && !matches!(
                effect,
                Effect::CopyDebug(_) | Effect::Quit | Effect::CancelTurn
            )
        {
            return;
        }
        if matches!(self.state.overlay, Overlay::McpPrompt(_))
            && !matches!(
                effect,
                Effect::FetchMcpPrompt(_) | Effect::SendMcpPrompt(_) | Effect::Quit
            )
        {
            return;
        }
        if matches!(self.state.overlay, Overlay::Mcp(_))
            && !matches!(
                effect,
                Effect::ToggleMcp(_) | Effect::McpHelp(_) | Effect::Quit
            )
        {
            return;
        }
        if matches!(self.state.overlay, Overlay::Lineage(_))
            && !matches!(effect, Effect::Lineage { .. } | Effect::Quit)
        {
            return;
        }
        if matches!(effect, Effect::Lineage { .. })
            && !matches!(self.state.overlay, Overlay::None | Overlay::Lineage(_))
        {
            return;
        }
        if matches!(
            self.state.overlay,
            Overlay::Highlights(_) | Overlay::Overview(_)
        ) && !matches!(effect, Effect::Quit | Effect::CancelTurn)
        {
            return;
        }
        if matches!(self.state.overlay, Overlay::Stats(_))
            && !matches!(
                effect,
                Effect::ReadStats(_) | Effect::Quit | Effect::CancelTurn
            )
        {
            return;
        }
        if matches!(self.state.overlay, Overlay::Fork(_))
            && !matches!(effect, Effect::ForkPicker { .. } | Effect::Quit)
        {
            return;
        }
        if matches!(self.state.overlay, Overlay::Export(_))
            && !matches!(effect, Effect::Export { .. } | Effect::Quit)
        {
            return;
        }
        if matches!(self.state.overlay, Overlay::Excerpt(_))
            && !matches!(
                effect,
                Effect::Excerpt { .. }
                    | Effect::Quit
                    | Effect::AnswerPermission {
                        decision: PermissionDecision::Allow | PermissionDecision::Deny,
                        ..
                    }
            )
        {
            return;
        }
        if matches!(
            self.state.overlay,
            Overlay::Diagnostics(_)
                | Overlay::Todos(_)
                | Overlay::Palette(_)
                | Overlay::TurnRedo(_)
                | Overlay::PendingSteers(_)
                | Overlay::ChatCopy(_)
                | Overlay::DirectoryCopy(_)
                | Overlay::AttachmentReview(_)
                | Overlay::ToolOutput(_)
        ) && !matches!(effect, Effect::Quit | Effect::CancelTurn)
        {
            return;
        }
        if matches!(self.state.overlay, Overlay::Goal(_))
            && !matches!(effect, Effect::Goal(_) | Effect::Quit | Effect::CancelTurn)
        {
            return;
        }
        if matches!(self.state.overlay, Overlay::Aside(_))
            && !matches!(effect, Effect::Aside(_) | Effect::Quit | Effect::CancelTurn)
        {
            return;
        }
        if matches!(self.state.overlay, Overlay::Update(_))
            && !matches!(
                effect,
                Effect::InstallUpdate(_) | Effect::CancelTurn | Effect::Quit
            )
        {
            return;
        }
        if matches!(self.state.overlay, Overlay::Approvals(_))
            && !matches!(
                effect,
                Effect::ForgetApprovals(_) | Effect::Quit | Effect::CancelTurn
            )
        {
            return;
        }
        if matches!(self.state.overlay, Overlay::Handoffs(_))
            && !matches!(
                effect,
                Effect::SaveHandoffs(_) | Effect::Quit | Effect::CancelTurn
            )
        {
            return;
        }
        if matches!(self.state.overlay, Overlay::Diff(_))
            && !matches!(
                effect,
                Effect::Diff(_) | Effect::DraftGitReview(_) | Effect::Quit | Effect::CancelTurn
            )
        {
            return;
        }
        if matches!(self.state.overlay, Overlay::Workers(_))
            && !matches!(
                effect,
                Effect::Workers(_) | Effect::Quit | Effect::CancelTurn
            )
        {
            return;
        }
        if matches!(self.state.overlay, Overlay::Jobs(_))
            && !matches!(
                effect,
                Effect::Jobs(_) | Effect::Quit | Effect::AnswerPermission { .. }
            )
        {
            return;
        }
        if matches!(self.state.overlay, Overlay::Media(_))
            && !matches!(
                effect,
                Effect::Media { .. } | Effect::Quit | Effect::CancelTurn
            )
        {
            return;
        }
        if matches!(self.state.overlay, Overlay::Queue(_))
            && !matches!(
                effect,
                Effect::Queue(_)
                    | Effect::QueueSteer(_)
                    | Effect::AppendQueued(_)
                    | Effect::Quit
                    | Effect::CancelTurn
            )
        {
            // A stale send, palette selection or Fast approval must not slip
            // through after the queue has taken ownership of the keyboard.
            return;
        }
        if matches!(effect, Effect::Tab { .. }) && !self.state.overlay.is_none() {
            return;
        }
        if matches!(effect, Effect::NewSession)
            && self.state.view.new_chat_launch
            && Box::pin(self.new_chat_at_launch()).await
        {
            return;
        }
        if self.handle_live_navigation(&effect) {
            return;
        }
        if matches!(effect, Effect::NewSession | Effect::LoadSession(_))
            && (!self.state.tab_idle()
                || self.active_job.is_some()
                || self.turn_runner.is_some()
                || self.subtask.is_some()
                || self.terminal_action.is_some()
                || self.quitting)
        {
            self.state.push_notice(
                NoticeKind::Warning,
                "Finish or cancel the active turn before changing chats.",
            );
            return;
        }
        if matches!(self.state.overlay, Overlay::Fast(_))
            && !matches!(effect, Effect::ConfirmFast(_))
        {
            if matches!(
                effect,
                Effect::Queue(_)
                    | Effect::ForkPicker { .. }
                    | Effect::Fork { .. }
                    | Effect::Export { .. }
                    | Effect::Media { .. }
                    | Effect::FavoriteModel(_)
                    | Effect::CycleFavorite { .. }
                    | Effect::CycleModel { .. }
                    | Effect::SwitchModel(_)
                    | Effect::ApplyModelEffort(_)
            ) {
                return;
            }
            self.state.close_overlay();
        }
        // Guard host effects too, including commands coming from a picker.
        if self.state.worker_parent.is_some()
            && matches!(
                effect,
                Effect::SendPrompt(_)
                    | Effect::SendMarkedPrompt(_)
                    | Effect::EditorLines(_)
                    | Effect::OpenMcp { .. }
                    | Effect::ShowMcpStatus(_)
                    | Effect::ReviewMcpPrompt(_)
                    | Effect::FetchMcpPrompt(_)
                    | Effect::SendMcpPrompt(_)
                    | Effect::ToggleMcp(_)
                    | Effect::McpHelp(_)
                    | Effect::Workspace { .. }
                    | Effect::RunShell { .. }
                    | Effect::OpenTerminal { .. }
                    | Effect::ChangeDirectory { .. }
                    | Effect::OpenSkills(_)
                    | Effect::InsertSkill { .. }
                    | Effect::OpenVariants
                    | Effect::SetVariant(_)
                    | Effect::CycleVariant
                    | Effect::Fork { .. }
                    | Effect::ForkPicker { .. }
                    | Effect::SendCommand(_)
                    | Effect::AttachFile { .. }
                    | Effect::AttachRecording { .. }
                    | Effect::PasteImage { .. }
                    | Effect::Queue(_)
                    | Effect::Steer { .. }
                    | Effect::BackgroundShells { .. }
                    | Effect::SetMode(_)
                    | Effect::SetAgent(_)
                    | Effect::SwitchModel(_)
                    | Effect::ApplyModelEffort(_)
                    | Effect::CycleModel { .. }
                    | Effect::FavoriteModel(_)
                    | Effect::CycleFavorite { .. }
                    | Effect::Compact
                    | Effect::Undo
                    | Effect::Redo
            )
        {
            self.state.worker_notice();
            return;
        }
        if matches!(
            effect,
            Effect::RunShell { .. }
                | Effect::SwitchModel(_)
                | Effect::CycleModel { .. }
                | Effect::CycleFavorite { .. }
                | Effect::CycleVariant
                | Effect::SaveCredentials(_)
                | Effect::ToggleMcp(_)
        ) {
            self.discard_turn_redo();
        }
        match effect {
            Effect::ChooseWorkspaceFile(id) => Box::pin(self.choose_workspace_file(id)).await,
            Effect::Excerpt { request, action } => {
                if action != super::excerpt::Action::Insert
                    || Box::pin(self.may_insert_excerpt(request)).await
                {
                    self.excerpt_action(request, action);
                }
            }
            Effect::Export { session, action } => self.export_action(session, action),
            Effect::ForkPicker { session, action } => {
                self.fork_picker_action(session, action).await
            }
            Effect::Tab {
                session,
                action: super::state::TabAction::RenameActive(_),
            } => {
                if let Some(target) = rename {
                    if let Err(message) = self.rename_active(session, target) {
                        self.state.push_notice(NoticeKind::Warning, message);
                    }
                }
            }
            Effect::Tab { session, action } => self.tab_action(session, action).await,
            Effect::MentionTab {
                session,
                ticket,
                action,
            } => {
                if Some(ticket) != self.state.tab_lookup_ticket {
                    return;
                }
                self.state.tab_lookup_ticket = None;
                if !self.mention_tab_current(session, &action) {
                    if let Overlay::Tabs { painted, .. } = &mut self.state.overlay {
                        *painted = None;
                    }
                    self.state.push_notice(
                        NoticeKind::Warning,
                        "Chat unavailable or changed. Refresh tabs with F5.",
                    );
                    return;
                }
                self.state.close_overlay();
                self.tab_action(session, action).await;
            }
            Effect::Lineage { session, ticket } => {
                Box::pin(self.lineage_action(session, ticket)).await;
            }
            // Only an original, foreground key may claim the editor.
            Effect::Terminal(TerminalAction::Editor { .. }) => {}
            #[cfg(unix)]
            Effect::Terminal(TerminalAction::Suspend) => {
                self.terminal_action = Some(TerminalAction::Suspend);
            }
            // Workspace replacement temporarily owns two hosts. Keep that
            // uncommon future off every keypress and tab's stack on Windows.
            Effect::EditorLines(id) => self.review_editor_selection(id),
            Effect::OpenCredentials { session, command } => self.open_credentials(session, command),
            Effect::ConnectModel(ticket) => self.connect_model(ticket),
            Effect::GatewayModels(ticket) => {
                self.handle_gateway(ticket, crate::gateway_models::Request::fetch)
            }
            Effect::SaveCredentials(ticket) => {
                self.file_index.clear_preferences();
                self.save_credentials(ticket);
            }
            Effect::ReviewMcpPrompt(session) => self.review_mcp_prompt(session),
            Effect::FetchMcpPrompt(ticket) => self.fetch_mcp_prompt(ticket),
            Effect::SendMcpPrompt(ticket) => self.send_mcp_prompt(ticket),
            Effect::OpenMcp { session, query } => self.show_mcp(session, query),
            Effect::ShowMcpStatus(session) => self.show_mcp_status(session),
            Effect::ToggleMcp(ticket) => self.toggle_mcp(ticket),
            Effect::McpHelp(ticket) => self.mcp_help(ticket).await,
            Effect::SavedDraft(ticket) => self.saved_draft(ticket),
            Effect::Workspace { session, action } => {
                Box::pin(self.workspace_action(session, action)).await;
            }
            Effect::ReviewFast { session, slash } => self.review_fast(session, slash),
            Effect::ConfirmFast(id) => self.confirm_fast(id),
            Effect::SendPrompt(_) | Effect::SendMarkedPrompt(_)
                if self.state.pending_files.has_recordings() =>
            {
                self.state.push_notice(
                    NoticeKind::Warning,
                    "Send the recording from its original draft.",
                )
            }
            Effect::SendPrompt(text) => self.start_submission_after(
                Submission {
                    text,
                    ..Default::default()
                },
                TurnSource::Prompt,
                None,
                submission,
            ),
            Effect::SendMarkedPrompt(prompt) => {
                self.start_submission_after(prompt, TurnSource::Prompt, None, submission)
            }
            Effect::SendRecordings(request) => self.send_recordings(&request),
            Effect::RunShell { session } => self.start_user_shell(session),
            Effect::OpenTerminal { session, action } => {
                self.open_terminal(session, action.as_deref())
            }
            Effect::ChangeDirectory { session, path } => self.start_directory_change(session, path),
            Effect::OpenSkills(query) => self.open_skills(&query).await,
            Effect::InsertSkill { ticket, index } => self.insert_checked_skill(ticket, index).await,
            Effect::OpenVariants => self.open_variants(),
            Effect::SetVariant(effort) => {
                if let Some(clear_draft) = self.state.take_variant(&effect) {
                    self.set_variant(effort, clear_draft);
                }
            }
            Effect::CycleVariant => {
                if self.state.take_variant(&effect).is_some() {
                    self.cycle_variant();
                }
            }
            Effect::ShowStatus => self.show_status(),
            Effect::OpenDocs(session) => {
                if self.session_id == session
                    && self.state.session_id == Some(session)
                    && matches!(self.state.overlay, Overlay::Help)
                    && self.state.prompt_available()
                    && !self.quitting
                    && super::docs::open().is_err()
                {
                    self.state.push_notice(
                        NoticeKind::Warning,
                        format!("Could not open a browser. Visit {}", super::docs::README),
                    );
                }
            }
            Effect::ReadStats(id) => {
                if let Some(read) = self.state.stats_reader(&self.runtime, self.session_id, id) {
                    let sender = self.bg_tx.clone();
                    tokio::spawn(async move {
                        let report = tokio::task::spawn_blocking(read).await.ok().flatten();
                        let _ = sender.send(Background::Stats { id, report });
                    });
                }
            }
            Effect::CopyDebug(ticket) => self.copy_debug(ticket, super::clipboard::send).await,
            // Only handle_terminal_event carries proof of a physical key.
            Effect::AsideAnswer(_)
            | Effect::AsideSaved(_)
            | Effect::AsideLookup(_)
            | Effect::ExpandStoppedShell(_)
            | Effect::ToggleVisibleSummary
            | Effect::ToggleVisibleGroup
            | Effect::CopyDirectory(_)
            | Effect::ReviewAttachment(_)
            | Effect::PendingSteer(_)
            | Effect::ReviewInterruption(_)
            | Effect::ReviewTurnRedo(_) => {}
            Effect::Copy(_) => self
                .state
                .push_notice(NoticeKind::Warning, super::clipboard::DIRECT),
            Effect::Media { session, action } => self.media_action(session, action),
            Effect::Jobs(id) => self.authorize_jobs(id),
            Effect::InspectToolOutput(source) => self.inspect_tool_output(*source),
            Effect::ToggleActivity(target) => self.toggle_activity(*target),
            Effect::Workers(id) => self.workers_action(id).await,
            Effect::DraftGitReview(ticket) => self.draft_git_review(ticket),
            Effect::Diff(ticket) => self.open_diff(ticket),
            Effect::CheckUpdate(session) => self.check_update(session),
            Effect::InstallUpdate(receipt) => self.install_update(receipt),
            Effect::OpenApprovals(session) => self.open_approvals(session),
            Effect::ForgetApprovals(ticket) => self.forget_approvals(ticket),
            Effect::OpenHandoffs(session) => self.open_handoffs(session),
            Effect::SaveHandoffs(ticket) => self.save_handoffs(ticket),
            Effect::Aside(ticket) => self.aside_action(ticket),
            Effect::Goal(ticket) => self.goal_action(ticket),
            Effect::QueueSteer(ticket) => self.queued_steer(ticket),
            Effect::AppendQueued(ticket) => self.append_queued(ticket),
            Effect::Queue(request) => {
                let verified = if self.state.followups.delivery_pending(request.session) {
                    request.session == self.session_id && self.fresh_pending_steers().is_some()
                } else {
                    self.prompt_owner(request.session).is_some()
                };
                if verified {
                    self.state.apply_queue_request(request, self.active_job);
                } else if self.state.session_id == Some(request.session) {
                    self.state.push_notice(
                        NoticeKind::Warning,
                        "Wait for the current operation to finish. Your prompts were kept.",
                    );
                }
            }
            Effect::Steer { session, .. } => self.steer_turn(session),
            Effect::RestoreSteer { session, receipt } => {
                self.restore_direct_steer(session, receipt)
            }
            Effect::BackgroundShells {
                session,
                message,
                calls,
            } => {
                if self
                    .active_parent(session)
                    .is_some_and(|runner| !runner.is_cancelled())
                {
                    let count = self
                        .runtime
                        .foreground_shells
                        .handoff(session, message, &calls)
                        .await;
                    let notice = match count {
                        0 => "No command moved. It may have finished, or all background slots are in use.".to_owned(),
                        1 => "Command moved to the background.".to_owned(),
                        _ => format!("Moved {count} commands to the background."),
                    };
                    self.state.push_notice(NoticeKind::Info, notice);
                }
            }
            // Ctrl+V is only authorized by the direct key path above.
            Effect::PasteClipboard(_) => {}
            Effect::PasteImage { session, slash } => {
                self.start_clipboard(session, slash, super::clipboard::image::read);
            }
            Effect::AttachFile {
                session,
                command,
                batch,
            }
            | Effect::AttachRecording {
                session,
                command,
                batch,
            } => {
                let recording = matches!(effect, Effect::AttachRecording { .. });
                if let Some(path) =
                    self.state
                        .attachment_selection(session, command)
                        .filter(|path| {
                            self.state.pending_files.batch_id() == batch
                                && recording == crate::cli::attachments::recording_path(path)
                                && self.directory_owner()
                        })
                {
                    Box::pin(self.stage_attachment(path)).await;
                } else {
                    self.state.push_notice(
                        NoticeKind::Warning,
                        "Attachment selection changed. Retype /attach and the path.",
                    );
                }
            }
            Effect::SendCommand(invocation) => self.start_command_turn(invocation),
            Effect::SetAgent(agent) => self.switch_agent(agent),
            Effect::CancelTurn => self.cancel_turn(),
            Effect::Quit => {
                self.cancel_live_tabs();
                self.questions.cancel_all();
                self.state.clear_questions();
                self.secrets.cancel_all();
                self.state.clear_secret_requests();
                self.quitting = true;
            }
            Effect::SetMode(mode) => {
                // The reducer paints the requested mode optimistically.
                // Compare storage to the runner's previous live selection.
                let requested = self.state.mode == mode;
                let previous = self.runner.mode();
                self.state.mode = previous;
                let saved = requested
                    .then(|| self.save_active_selection(mode, self.active_agent.as_deref()))
                    .flatten();
                let Some(row) = saved else {
                    // Never promote an unverified owner or leave delegated
                    // writers running after a failed read-only transition.
                    if !previous.is_read_only() {
                        self.state.mode = if mode.is_read_only() {
                            mode
                        } else {
                            AgentMode::Plan
                        };
                        self.runner.set_live_mode(self.state.mode);
                    }
                    if let Some(runner) = &self.turn_runner {
                        if !runner.mode().is_read_only() {
                            runner.set_live_mode(self.state.mode);
                        }
                        runner.cancel();
                    }
                    self.runner.cancel();
                    self.state.push_notice(
                        NoticeKind::Warning,
                        "Could not save the mode safely. Reopen the chat before continuing.",
                    );
                    return;
                };
                self.discard_turn_redo();
                self.file_index.clear_preferences();
                self.state.mode = mode;
                self.runner.set_live_mode(mode);
                // A runner opened in Plan cannot opt in to nested work. Build
                // a fresh primary on an idle, explicit transition to Build.
                // Never replace an active runner or upgrade its permissions.
                if mode == AgentMode::Build
                    && self.runner.config().mode.is_read_only()
                    && self.active_job.is_none()
                    && self.state.worker_parent.is_none()
                    && self.active_agent.is_none()
                    && self.runtime.loaded.config.subagent_depth == 2
                {
                    self.rebuild_runner();
                }
                if let Some(runner) = self
                    .turn_runner
                    .as_ref()
                    .filter(|runner| mode.is_read_only() && !runner.mode().is_read_only())
                {
                    if self.subtask.is_some() {
                        runner.cancel();
                    } else {
                        // A command may have its own main-turn runner.
                        runner.set_live_mode(mode);
                    }
                }
                if self.active_job.is_none() && self.state.worker_parent.is_none() {
                    self.remember_title_revision(&row);
                }
            }
            Effect::NewSession => self.new_session(),
            Effect::Fork { session, through } => {
                if !self.state.current_fork_command(through)
                    || !self.state.workspace_idle(session)
                    || self.prompt_owner(session).is_none()
                    || self.active_job.is_some()
                    || self.state.busy
                    || self.state.cancelling
                    || self.session_id != session
                    || self.state.has_files()
                    || self.state.queued().is_some()
                {
                    self.state.push_notice(
                        NoticeKind::Warning,
                        "Wait for the current chat to be idle before forking.",
                    );
                    return;
                }
                let Some(source) = self.current_session_record() else {
                    return;
                };
                if let Err(error) = self.check_fork_route(&source) {
                    self.state.push_notice(NoticeKind::Warning, error);
                    return;
                }
                match self.state.copy_session(&self.runtime, &source, through) {
                    Ok((fork, messages)) => {
                        if !self.open_saved_fork(&source, fork, &messages, true).await {
                            return;
                        }
                        self.state.push_notice(
                            NoticeKind::Success,
                            "Fork opened. The original chat is unchanged.",
                        );
                    }
                    Err(error) => self.state.push_notice(NoticeKind::Warning, error),
                }
            }
            Effect::OpenSessions => self.open_sessions(),
            Effect::SessionScope { session, all } => self.change_session_scope(session, all),
            Effect::OpenScopedSession { ticket, id } => {
                if let Overlay::Workspaces(menu) = &self.state.overlay {
                    let Some(target) = menu.lookup_target(ticket, id) else {
                        return;
                    };
                    if !self.state.can_change_session_scope()
                        || !self.permits_mention(id)
                        || !self.older_selection_current(menu)
                    {
                        self.state.close_overlay();
                        self.state
                            .push_notice(NoticeKind::Warning, "Chat unavailable or changed.");
                        return;
                    }
                    let session = menu.session;
                    self.state.close_overlay();
                    let action = super::workspace::WorkspaceAction::Switch(target);
                    Box::pin(self.workspace_action(session, action)).await;
                    return;
                }
                let literal = match &self.state.overlay {
                    Overlay::Sessions { query, .. } => super::sessions::chat_literal_id(query),
                    _ => return,
                };
                if literal.is_some_and(|target| target != id || !self.permits_mention(id)) {
                    self.state.invalidate_local_scope();
                    self.state
                        .push_notice(NoticeKind::Warning, "Chat unavailable or changed.");
                    return;
                }
                Box::pin(self.open_scoped_session(ticket, id)).await
            }
            Effect::FindSession { session, id } | Effect::FindMention { session, id } => {
                if self.session_id != session
                    || self.state.session_id != Some(session)
                    || !self.state.tab_idle()
                    || !self.state.overlay.is_none()
                    || self.active_job.is_some()
                    || self.quitting
                {
                    return;
                }
                self.open_sessions();
                if matches!(effect, Effect::FindMention { .. }) {
                    self.state.paste_session_filter(&format!("@session:{id}"));
                    return;
                }
                if let Overlay::Sessions {
                    sessions,
                    matches,
                    query,
                    ..
                } = &mut self.state.overlay
                {
                    *query = id.to_string();
                    // Do not open a different session with an ID-like title.
                    matches.retain(|&index| sessions.get(index).is_some_and(|row| row.id == id));
                }
            }
            Effect::SavedSearch(id) => self.search_saved(id),
            Effect::LoadSession(id) => self.load_session(id).await,
            Effect::OpenRelative { session, relative } => {
                self.open_relative(session, relative).await
            }
            Effect::SetSessionArchived { archived, .. } => {
                if let Some(review) = archive {
                    self.set_session_archived(&review, archived);
                }
            }
            Effect::SessionPin(ticket) => self.set_session_pin(ticket),
            Effect::OpenPin {
                session,
                slot,
                source,
            } => self.open_pin(session, slot, source).await,
            Effect::RenameSession { id, title } => self.confirm_picker_rename(id, &title),
            Effect::PrepareSessionDelete => self.prepare_session_delete(),
            Effect::DeleteSession { id } => self.delete_session(id).await,
            Effect::RefreshSessions => self.refresh_sessions(),
            Effect::Undo => self.undo().await,
            Effect::Redo => self.redo().await,
            Effect::Compact => {
                if !compact.is_some_and(|intent| self.start_compaction(intent)) {
                    self.state.push_notice(
                        NoticeKind::Warning,
                        "Chat or model changed. Review the active chat before compacting.",
                    );
                }
            }
            Effect::ApplyModelEffort(_) => {
                if let Some(pick) = model_effort {
                    Box::pin(self.apply_model_effort(&pick)).await;
                }
            }
            Effect::SwitchModel(model_id) => {
                if self
                    .state
                    .model_menu
                    .pending
                    .take()
                    .is_some_and(|(session, requested)| {
                        session == self.session_id && requested == model_id
                    })
                    && self.state.take_pointer_switch(&model_id)
                {
                    self.switch_model(model_id, true).await;
                }
            }
            Effect::CycleModel { reverse } => {
                self.cycle_model(self.session_id, reverse, false).await
            }
            Effect::CycleFavorite { session, reverse } => {
                self.cycle_model(session, reverse, true).await
            }
            Effect::FavoriteModel(request) => self.favorite_model(request),
            Effect::AnswerPermission {
                request_id,
                decision,
            } => {
                // A delayed approval may belong to a previous modal. Never
                // apply it to an unread or obscured file selection.
                let decision = match &self.state.overlay {
                    _ if decision != PermissionDecision::Deny
                        && (self.state.session_id != Some(self.session_id)
                            || !self.workspace_identity_matches()
                            || !self.state.permission_ready()
                            || self
                                .state
                                .pending_permission
                                .as_ref()
                                .is_none_or(|modal| modal.request.id != request_id)) =>
                    {
                        PermissionDecision::Deny
                    }
                    _ if decision != PermissionDecision::Deny
                        && (self.state.user_shell.running()
                            || self.shell_access.is_some()
                            || self.directory_access.is_some())
                        && !self.can_grant_user_shell(request_id, decision) =>
                    {
                        PermissionDecision::Deny
                    }
                    _ if decision != PermissionDecision::Deny
                        && self.state.pending_permission.as_ref().is_some_and(|modal| {
                            super::render::requires_full_review(&modal.request)
                                && (modal.request.id != request_id
                                    || decision != PermissionDecision::Allow
                                    || modal.answered != Some(decision)
                                    || !self.state.permission_view.is_some_and(|view| {
                                        view.id == request_id && view.review_complete
                                    }))
                        }) =>
                    {
                        PermissionDecision::Deny
                    }
                    Overlay::Jobs(menu)
                        if decision != PermissionDecision::Deny
                            && (decision != PermissionDecision::Allow
                                || !self.jobs_origin(menu.session, menu.turn)
                                || !self.state.permission_view.is_some_and(|view| {
                                    view.id == request_id && view.max == 0
                                })
                                || !self.state.pending_permission.as_ref().is_some_and(
                                    |modal| {
                                        modal.request.id == request_id
                                            && menu.owns(&modal.request)
                                            && modal.answered == Some(decision)
                                    },
                                )) =>
                    {
                        PermissionDecision::Deny
                    }
                    Overlay::Excerpt(review)
                        if decision == PermissionDecision::Allow
                            && (review.grant_visible != Some(request_id)
                                || !self.state.pending_permission.as_ref().is_some_and(
                                    |modal| {
                                        modal.request.id == request_id
                                            && modal.answered == Some(decision)
                                    },
                                )) =>
                    {
                        PermissionDecision::Deny
                    }
                    _ => decision,
                };
                let accepted = self
                    .runtime
                    .permission_engine
                    .respond(request_id, decision)
                    .await;
                self.finish_permission_answer(request_id, decision, accepted);
            }
            Effect::AnswerQuestion {
                question_id,
                answers,
            } => {
                self.submit_question(question_id, &answers);
                // On success the broker's `Resolved` event closes the form (and
                // promotes the next queued question) through the event loop.
            }
            Effect::SkipQuestion { question_id } => {
                if let Err(error) = self.questions.skip(question_id) {
                    self.state.question_response_lost(question_id);
                    self.state.push_notice(
                        NoticeKind::Warning,
                        format!("Could not skip the question: {error}"),
                    );
                }
            }
            Effect::AnswerSecretRequest {
                secret_request_id,
                value,
                scope,
            } => {
                // The value goes straight into the T107 store here; the broker
                // only wakes the waiting tool with the saved scope. No value is
                // stored on the state, logged or sent to the tool.
                let responder = SecretRequestResponder::new(
                    Arc::clone(&self.secrets),
                    self.secret_store.clone(),
                );
                match responder.answer(secret_request_id, &value, scope) {
                    Ok(_) => {
                        self.file_index.clear_preferences();
                        // The broker's `Resolved` event closes the overlay (and
                        // promotes the next queued request) through the loop.
                    }
                    Err(error @ crate::secrets::SecretRequestError::NotPending(_)) => {
                        // Raced cancellation: clear the stale overlay and say so.
                        self.state.secret_request_lost(secret_request_id);
                        self.state.push_notice(
                            NoticeKind::Warning,
                            format!("Could not save the secret: {error}"),
                        );
                    }
                    Err(error) => {
                        // Store rejection (invalid value / corrupt store / I/O):
                        // keep the prompt and typed value for an inline retry.
                        self.state
                            .secret_request_failed(secret_request_id, error.to_string());
                    }
                }
            }
            Effect::SkipSecretRequest { secret_request_id } => {
                if let Err(error) = self.secrets.skip(secret_request_id) {
                    self.state.secret_request_lost(secret_request_id);
                    self.state.push_notice(
                        NoticeKind::Warning,
                        format!("Could not skip the secret request: {error}"),
                    );
                }
            }
        }
    }

    fn refresh_worker_launches(&mut self) {
        self.state.bind_worker_activity(&[]);
        if !self.state.can_show_workers()
            || self.quitting
            || self.subtask.is_some()
            || self.state.session_id != Some(self.session_id)
            || self.state.workspace_root != self.runtime.workspace_root
            || !self.pending_turn.as_ref().is_some_and(|turn| {
                turn.session == self.session_id
                    && Some(turn.job) == self.active_job
                    && turn.finished.is_none()
            })
        {
            return;
        }
        let Some(runner) = &self.turn_runner else {
            return;
        };
        if runner.session_id() != self.session_id
            || runner.config().workspace_root != self.runtime.workspace_root
        {
            return;
        }
        let launches = runner.active_worker_launches();
        if !launches.is_empty()
            && self.workspace_identity_matches()
            && self
                .runtime
                .repository
                .get_session(self.session_id)
                .ok()
                .flatten()
                .is_some_and(|row| {
                    row.parent_id.is_none()
                        && row.workspace_path == self.runtime.workspace_key
                        && self.visible_copy_owner(&row)
                })
        {
            self.state.bind_worker_activity(&launches);
        }
    }

    fn active_parent(&self, session: Uuid) -> Option<&AgentRunner> {
        // An active job may also be a child subtask or compaction, and the
        // host can outlive the turn's queue while draining its final events.
        self.turn_runner.as_ref().filter(|runner| {
            self.session_id == session
                && self.state.session_id == Some(session)
                && runner.config().session_id == session
                && self.active_job.is_some()
                && self.subtask.is_none()
                && self.state.busy
                && !self.state.cancelling
                && matches!(
                    self.runtime.repository.get_session(session),
                    Ok(Some(row)) if row.parent_id.is_none() && row.workspace_path == self.runtime.workspace_key
                )
        })
    }

    /// Queue review can run during an ordinary chat turn or while idle. A
    /// shell, compaction, worker or stale workspace must never own its edits.
    fn prompt_owner(&self, session: Uuid) -> Option<SessionRecord> {
        if self.quitting
            || self.terminal_action.is_some()
            || self.subtask.is_some()
            || self.session_id != session
            || self.state.session_id != Some(session)
            || self.state.worker_parent.is_some()
            || !self.state.prompt_available()
            || self.runner.config().session_id != session
            || self.runner.config().workspace_root != self.runtime.workspace_root
            || !self.workspace_identity_matches()
        {
            return None;
        }
        match (self.active_job, &self.turn_runner) {
            (None, None) if !self.state.busy => {}
            // The reducer may have observed TurnFinished just before the host
            // gets its background result. Review must still pause that handoff.
            (Some(_), Some(runner))
                if (self.state.busy || self.state.turn_finished_seen)
                    && !runner.is_cancelled()
                    && runner.config().workspace_root == self.runtime.workspace_root
                    && runner.config().session_id == session => {}
            _ => return None,
        }
        self.runtime
            .repository
            .get_session(session)
            .ok()?
            .filter(|row| {
                row.parent_id.is_none() && row.workspace_path == self.runtime.workspace_key
            })
    }

    fn busy_steer_authorized(&self) -> bool {
        self.active_steer_target(self.session_id, self.job_seq)
            .is_some_and(|(_, guard)| {
                super::queue::plain_steer(&self.state.composer.text(), &guard)
            })
            && self.steer_keymap_current()
    }

    fn steer_keymap_current(&self) -> bool {
        super::keymap::Keymap::read(
            &self.runtime.loaded.paths.data_dir,
            &self.runtime.workspace_root,
        )
        .as_ref()
            == Some(&self.state.keymap)
    }

    fn steer_displayed_front(&mut self, frame: &QueuePointer) -> bool {
        if frame.pressed.is_some()
            || frame.editor.is_none()
            || frame.labels[super::queue::FRONT_LABEL].is_none()
            || !frame.owned(self)
            || !self.steer_keymap_current()
        {
            return false;
        }
        let Some((job, text)) = self.state.enter_front() else {
            return false;
        };
        let Some((target, guard)) = self.active_steer_target(self.session_id, job) else {
            return false;
        };
        if !super::queue::plain_steer(text, &guard) {
            return false;
        }
        if self.state.followups.has_direct(self.session_id) {
            let Ok(directory) = workspace_host::directory_id(&self.runtime.workspace_root) else {
                return false;
            };
            if frame.labels[super::queue::STEER_LABEL].is_none()
                || !self
                    .state
                    .followups
                    .pending(self.session_id)
                    .all(|row| row.belongs_to(&target, directory, job, &guard))
            {
                return false;
            }
        }
        self.submit_queued_steer(target, job, 0)
    }

    fn active_steer_target(
        &self,
        session: Uuid,
        job: u64,
    ) -> Option<(super::queue::Target, crate::runtime::aside::Guard)> {
        if self.active_job != Some(job)
            || self.handoff_wait.is_some()
            || self.proposed_move.is_some()
            || self.active_clipboard.is_some()
            || self.active_excerpt.is_some()
            || self.job_review.is_some()
            || self.worker_review.is_some()
            || !self.primary_route_current()
            || !self.runtime.handoff_settings_current()
        {
            return None;
        }
        let owner = self.prompt_owner(session)?;
        let runner = self.active_parent(session)?;
        let config = runner.config();
        if runner.is_cancelled()
            || !self.same_tab_route(runner)
            || runner.mode() != owner.mode
            || !self.live_owner_matches(&owner)
            || !self
                .state
                .tabs
                .find(session)
                .is_some_and(|tab| tab.owns(&owner))
            || self
                .runtime
                .repository
                .unarchived_session_owners(&[session], false)
                .ok()?
                != [(owner.id, owner.workspace_path.clone(), owner.created_at)]
        {
            return None;
        }
        let guard = crate::runtime::aside::Guard::new(&self.runtime, &self.secret_store).ok()?;
        if [&config.model.id, &config.model.provider]
            .into_iter()
            .map(String::as_str)
            .chain(self.active_agent.as_deref())
            .any(|name| {
                name.is_empty()
                    || name.chars().any(super::palette::unsafe_character)
                    || !guard.safe(name)
            })
        {
            return None;
        }
        Some((
            super::queue::Target {
                owner,
                agent: self.active_agent.clone(),
                model: config.model.clone(),
                route: super::aside::Route(Arc::clone(&config.provider)),
            },
            guard,
        ))
    }

    fn queued_steer_target(
        &self,
        source: super::queue::Source,
        plan: super::queue::QueuePlan,
    ) -> Option<super::queue::Target> {
        let (target, guard) = self.active_steer_target(source.session, source.job)?;
        let queue = self.state.queued()?;
        let eligible = match plan {
            super::queue::QueuePlan::Steer => {
                super::queue::plain_steer(queue.get(source.index)?, &guard)
            }
            super::queue::QueuePlan::Resume => {
                self.state.may_resume_queue()
                    && queue
                        .iter()
                        .all(|text| super::queue::plain_steer(text, &guard))
            }
        };
        eligible.then_some(target)
    }

    fn fresh_pending_steers(&self) -> Option<super::queue::withdraw::Menu> {
        let job = self.active_job?;
        let (target, guard) = self.active_steer_target(self.session_id, job)?;
        let directory = workspace_host::directory_id(&self.runtime.workspace_root).ok()?;
        let mut menu =
            super::queue::withdraw::Menu::new(&self.state, target, directory, job, &guard)?;
        menu.restart = self.restart_offer(job, guard, false).map(Arc::new);
        Some(menu)
    }

    /// Only the terminal key path can redeem this ticket. All validation
    /// precedes the runner's atomic claim. There is no await or subsequent
    /// policy check that could leave a successful withdrawal without a draft.
    fn pending_steer_from_key(&mut self, key: crossterm::event::KeyEvent, id: Uuid) {
        use crossterm::event::{KeyCode, KeyEventKind, KeyModifiers};
        if key.kind != KeyEventKind::Press {
            return;
        }
        let open = self.state.pending_steer_id() == Some(id)
            && key.modifiers == KeyModifiers::CONTROL
            && matches!(key.code, KeyCode::Char('s' | 'S'));
        if !open && self.state.pending_steer_view().is_none() {
            return;
        }
        let Some(fresh) = self.fresh_pending_steers() else {
            self.state.close_overlay();
            self.state.push_notice(
                NoticeKind::Warning,
                "Cannot verify this pending steer. No instruction was withdrawn.",
            );
            return;
        };
        if open {
            self.state.overlay = Overlay::PendingSteers(Box::new(fresh));
            self.state.suppress_repeat = true;
            return;
        }
        let Overlay::PendingSteers(menu) = &mut self.state.overlay else {
            return;
        };
        let Some((receipt, action)) = menu.redeem(id, key, &fresh) else {
            self.state.close_overlay();
            self.state.push_notice(
                NoticeKind::Warning,
                "The review changed. No instruction was withdrawn.",
            );
            return;
        };
        if action == super::queue::withdraw::Action::Restart {
            if let Some(offer) = fresh.restart {
                self.stop_for_steer(receipt, offer);
            }
            return;
        }
        let session = self.session_id;
        let removed = self.active_parent(session).is_some_and(|runner| {
            runner.withdraw_pending_steer(opencode_core::agent::SteerReceipt {
                session_id: session,
                message_id: receipt,
            })
        });
        if removed {
            self.state.pending_withdrawn(session, receipt, action);
        } else {
            // A boundary could already own the prompt. Keep its receipt
            // authoritative until the existing delivery check resolves it.
            self.state.close_overlay();
            self.state.suppress_repeat = true;
            self.state.push_notice(
                NoticeKind::Warning,
                "Could not withdraw. Check delivery before sending again.",
            );
        }
    }

    fn append_queued(&mut self, ticket: Uuid) {
        let Some(frame) = self.state.take_queue_merge(ticket) else {
            return;
        };
        let current = || {
            frame.current(&self.state, self.active_job)
                && self.active_job.is_none_or(|id| id == self.job_seq)
                && self.active_clipboard.is_none()
                && self.state.workspace_root == self.runtime.workspace_root
                && self.prompt_owner(self.session_id).is_some_and(|row| {
                    self.visible_copy_owner(&row) && self.foreground_owner_matches(&row)
                })
                && self
                    .turn_runner
                    .as_ref()
                    .is_none_or(|runner| self.same_tab_route(runner))
        };
        if current() {
            if let Ok(guard) = crate::runtime::aside::Guard::new(&self.runtime, &self.secret_store)
            {
                if current() && self.state.merge_waiting(&frame, &guard) {
                    return;
                }
            }
        }
        self.state
            .reject_queue_steer("Can't safely append. Draft and waiting prompts were kept.");
    }

    fn queued_steer(&mut self, ticket: Uuid) {
        use super::queue::{QueuePlan, Reviewed};
        let Some(Reviewed {
            source,
            plan,
            target: reviewed,
        }) = self.state.queue_ticket(ticket)
        else {
            return;
        };
        let Some(target) = self.queued_steer_target(source, plan) else {
            self.state.reject_queue_steer(match plan {
                QueuePlan::Steer => "Can't safely steer this prompt. The queue stayed paused.",
                QueuePlan::Resume => "Can't safely resume these prompts. The queue stayed paused.",
            });
            return;
        };
        let Some(reviewed) = reviewed else {
            self.state.start_queue_review(source, target, plan);
            return;
        };
        if !reviewed.same(&target) {
            self.state.reject_queue_steer(super::queue::STALE);
            return;
        }
        if plan == QueuePlan::Resume {
            self.state.resume_reviewed_queue(source);
            return;
        }
        if !self.submit_queued_steer(target, source.job, source.index) {
            self.state.reject_queue_steer(
                "This turn couldn't accept the steer. Your prompt stayed paused.",
            );
        }
    }

    fn submit_queued_steer(
        &mut self,
        target: super::queue::Target,
        job: u64,
        index: usize,
    ) -> bool {
        let receipt = self
            .active_parent(target.owner.id)
            .zip(self.state.queued().and_then(|list| list.get(index)))
            .and_then(|(runner, text)| {
                self.runtime
                    .foreground_shells
                    .steer_parent(runner, text)
                    .ok()
            });
        let Some(receipt) = receipt else {
            return false;
        };
        // This is admission only. Keep the item paused until the
        // exact receipt is persisted, including across cancellation.
        self.state
            .begin_queue_delivery(job, index, target.owner, receipt.message_id);
        true
    }

    fn steer_owner(&self, session: Uuid) -> Option<(SessionRecord, super::workspace::DirectoryId)> {
        let owner = self.prompt_owner(session)?;
        let directory = workspace_host::directory_id(&self.runtime.workspace_root).ok()?;
        self.state
            .tabs
            .find(session)?
            .owns(&owner)
            .then_some((owner, directory))
    }

    fn restore_direct_steer(&mut self, session: Uuid, receipt: Uuid) {
        let Some(item) = self
            .state
            .recoverable_steer()
            .filter(|item| item.receipt == receipt)
        else {
            return;
        };
        if self.active_job.is_some()
            || self.active_clipboard.is_some()
            || self.active_excerpt.is_some()
            || self.proposed_move.is_some()
            || self.handoff_wait.is_some()
        {
            return;
        }
        let current = || {
            self.steer_owner(session)
                .is_some_and(|(row, dir)| item.owns(&row, dir))
        };
        let Some(delivered) = current()
            .then(|| item.delivered(&self.runtime.repository))
            .filter(|_| current())
        else {
            self.state.push_notice(
                NoticeKind::Warning,
                "The project or chat changed. The steer was kept private.",
            );
            return;
        };
        // Recheck late delivery before exposing an editable copy. The
        // receipt is consumed once, and no effect can send its text.
        let Some(owner) = self.state.tabs.find(session) else {
            return;
        };
        let Some((draft, uncertain)) = self
            .state
            .followups
            .take_recovery(owner, receipt, delivered)
        else {
            self.state.push_notice(
                NoticeKind::Info,
                "Delivery confirmed. No prompt was restored.",
            );
            return;
        };
        self.state.composer.restore_steer(draft, uncertain);
        self.state.suppress_repeat = true;
    }

    fn steer_turn(&mut self, session: Uuid) {
        if let Some(warning) = self
            .state
            .direct_prompt_warning(&self.state.composer.text())
        {
            self.state.push_notice(NoticeKind::Warning, warning);
            return;
        }
        if super::clipboard::command(&self.state.composer.text()) {
            self.state
                .push_notice(NoticeKind::Warning, super::clipboard::DIRECT);
            return;
        }
        if super::excerpt::command(&self.state.composer.text()) {
            self.state
                .push_notice(NoticeKind::Warning, super::excerpt::DIRECT);
            return;
        }
        if super::goal::command(&self.state.composer.text()) {
            self.state
                .push_notice(NoticeKind::Warning, super::goal::DIRECT);
            return;
        }
        let (Some(runner), Some(job), Some((owner, directory))) = (
            self.active_parent(session),
            self.active_job,
            self.steer_owner(session),
        ) else {
            self.state.push_notice(
                NoticeKind::Warning,
                "Only an active parent turn can be steered. Your draft was kept.",
            );
            return;
        };
        let draft = self.state.composer.text();
        let hidden = self
            .live_tabs
            .values()
            .map(|peer| peer.state.followups.direct_count())
            .sum();
        if !self
            .state
            .followups
            .can_track_direct(session, hidden, &draft)
        {
            self.state.push_notice(NoticeKind::Warning,"Cannot retain another steer for recovery. Restore earlier steers or shorten this draft.");
            return;
        }
        match self.runtime.foreground_shells.steer_parent(runner, &draft) {
            Ok(receipt) => {
                let accepted = self.state.composer.take_accepted_steer(draft);
                self.state.followups.track_direct(
                    owner,
                    directory,
                    job,
                    receipt.message_id,
                    accepted,
                );
                self.state.on_submission();
                self.state
                    .push_notice(NoticeKind::Info, "Steer accepted for the next step.");
            }
            Err(error) => self.state.push_notice(
                NoticeKind::Warning,
                format!("Could not steer. {error} Your draft was kept."),
            ),
        }
    }

    async fn stage_attachment(&mut self, path: std::path::PathBuf) {
        let mut files = std::mem::take(&mut self.state.pending_files);
        let previous = files.batch_id();
        // This effect is awaited in the input loop. No subsequent
        // Enter can overtake staging or send only part of a batch.
        match tokio::task::spawn_blocking(move || {
            let result = files.append(&path);
            (files, result)
        })
        .await
        {
            Ok((files, result)) => {
                self.state.pending_files = files;
                match result {
                    Ok(()) => {
                        self.state.staged_append(self.session_id, previous, true);
                        self.state.note_staged_files();
                    }
                    Err(e) => self.state.push_notice(NoticeKind::Error, e.to_string()),
                }
            }
            Err(_) => self.state.push_notice(
                NoticeKind::Error,
                "File loading stopped. Please reattach files.",
            ),
        }
    }

    fn primary_route_current(&self) -> bool {
        self.primary_route_with_token(false)
    }

    // Only an interrupted turn's final receipt is checked before its
    // spent runner is replaced. Every ordinary action needs a live token.
    fn primary_route_with_token(&self, cancelled: bool) -> bool {
        let Some(chat) = self.prompt_owner(self.session_id) else {
            return false;
        };
        let agent = self.state.active_agent_label();
        let Some(model) = self.runtime.exact_primary_model(agent) else {
            return false;
        };
        let provider = self
            .runtime
            .custom_primary_agent(agent)
            .map_or(&self.runtime.provider, |custom| &custom.provider);
        let config = self.runner.config();
        self.state.active_agent == self.active_agent
            && matches!(self.runtime.repository.get_session_agent(self.session_id),Ok(agent) if agent==self.active_agent)
            && chat.mode == self.state.mode
            && self.runner.mode() == self.state.mode
            && chat.model_id == self.state.model_id
            && self.runtime.model.id == self.state.model_id
            && model == &config.model
            && model.id == self.state.displayed_model()
            && self
                .state
                .catalog_models
                .iter()
                .any(|candidate| candidate == model)
            && std::sync::Arc::ptr_eq(provider, &config.provider)
            && self.runner.is_cancelled() == cancelled
            && !self.mcp_runner_stale()
    }

    fn send_recordings(&mut self, request: &super::attachments::RecordingSend) {
        if request.current(&self.state) && (self.runner.is_cancelled() || self.mcp_runner_stale()) {
            self.rebuild_runner();
        }
        if !request.current(&self.state) || !self.primary_route_current() {
            self.state.push_notice(
                NoticeKind::Warning,
                "The recording draft or model changed. Check the chat and try again.",
            );
            return;
        }
        if let Some((prompt, review)) = self.take_reviewed_prompt() {
            self.start_submission_after(prompt, TurnSource::Recording, None, Some(review));
        }
    }

    fn turn_reply(&mut self, job: u64) -> TurnReply {
        self.state.fatal_notice = None;
        self.pending_turn = Some(PendingTurn {
            job,
            session: self.session_id,
            finished: None,
        });
        TurnReply {
            job,
            sender: Some(self.bg_tx.clone()),
        }
    }

    fn start_turn(&mut self, prompt: String, source: TurnSource) {
        self.start_submission(
            Submission {
                text: prompt,
                ..Default::default()
            },
            source,
        );
    }

    fn start_submission(&mut self, submission: Submission, source: TurnSource) {
        self.start_submission_after(submission, source, None, None);
    }

    fn start_submission_after(
        &mut self,
        submission: Submission,
        source: TurnSource,
        completed_job: Option<u64>,
        approval: Option<Box<admission::Review>>,
    ) {
        // A Queue tag alone cannot establish a history boundary. Only the
        // checked drain of the just-completed job supplies this receipt.
        let drained = matches!(source, TurnSource::Queue)
            && completed_job == Some(self.job_seq)
            && self.state.turn_finished_seen
            && self.state.last_stop == Some(TurnStopReason::Completed)
            && !self.state.busy;
        self.state.close_pip();
        let Submission {
            text: prompt,
            occupied,
            workers,
        } = submission;
        if let Some(warning) = self.state.direct_prompt_warning(&prompt) {
            self.state.push_notice(NoticeKind::Warning, warning);
            return;
        }
        if super::clipboard::command(&prompt) {
            self.state
                .push_notice(NoticeKind::Warning, super::clipboard::DIRECT);
            return;
        }
        if super::excerpt::command(&prompt) {
            self.state
                .push_notice(NoticeKind::Warning, super::excerpt::DIRECT);
            return;
        }
        if super::goal::command(&prompt) {
            self.state
                .push_notice(NoticeKind::Warning, super::goal::DIRECT);
            return;
        }
        // Goals and reviewed handoffs have their own atomic commit callbacks.
        let review = if matches!(source, TurnSource::Goal(_) | TurnSource::Reviewed(_)) {
            self.discard_turn_redo();
            None
        } else {
            let Some(review) = approval.or_else(|| self.review_submission()) else {
                self.reject_unstarted(&prompt);
                return;
            };
            Some(review)
        };
        self.turn_children.clear();
        self.state.busy = true;
        self.state.cancelling = false;
        self.state.last_error = None;
        self.state.failure = None;
        self.state.last_stop = None;
        self.state.turn_finished_seen = false;
        self.job_seq = self.job_seq.wrapping_add(1);
        let job_id = self.job_seq;
        self.active_job = Some(job_id);
        self.state.debug.start();
        self.state.live_tab_job = (!matches!(source, TurnSource::Goal(_))
            && self.options.mini_replay.is_none()
            && !self.options.mini_scrollback
            && self.active_agent == self.state.active_agent
            && matches!(self.state.mode, AgentMode::Build | AgentMode::Plan)
            && self.state.worker_parent.is_none())
        .then_some(job_id);
        // A forwarded prompt only becomes visible at commit. It cannot
        // establish a local context boundary at submission time.
        if !matches!(source, TurnSource::Reviewed(_) | TurnSource::Goal(_)) {
            self.state.begin_aside_turn(self.session_id, job_id);
        }
        self.state
            .followups
            .begin(self.session_id, job_id, matches!(source, TurnSource::Queue));
        if matches!(source, TurnSource::Prompt | TurnSource::Queue) && !self.state.has_files() {
            self.state.followups.enable_steering();
        }
        self.denied_at_turn_start = self.runtime.permission_tracker.is_denied();
        let runner = self
            .runner
            .clone()
            .with_skill_mention_exclusions(&prompt, occupied)
            .with_worker_mentions(&prompt, workers);
        self.begin_shell_turn(job_id);
        self.state.begin_mini_turn(job_id, &runner);
        self.turn_runner = Some(runner.clone());
        let reply = self.turn_reply(job_id);
        self.state.prompt_images = None;
        // Only this direct draft or a separately reviewed Fast draft can
        // supply recordings. Queues and handoffs do not own staged media.
        let (files, commit) = match review {
            Some(review) => {
                let send_files = !self.state.pending_files.has_recordings()
                    || matches!(source, TurnSource::Recording | TurnSource::ConfirmedFast);
                let (files, commit) = self.bind_submission(job_id, *review, send_files);
                (files, Some(commit))
            }
            None => (Vec::new(), None),
        };
        // Only ordinary direct prompt rows can become editable timeline
        // anchors. Jobs, handoffs, attachments and automatic queue drains
        // must not infer ownership from an identical string.
        self.live_prompt = None;
        self.interrupted_prompt = None;
        let observe = if drained
            || matches!(
                source,
                TurnSource::Prompt | TurnSource::Recording | TurnSource::ConfirmedFast
            ) {
            let editable = matches!(source, TurnSource::Prompt) && files.is_empty();
            self.record_live_prompt(job_id, &prompt, &files, editable)
        } else {
            None
        };
        tokio::spawn(async move {
            let result = match source {
                TurnSource::Goal(approved) => runner.run_goal_turn(approved.as_ref()).await,
                TurnSource::Reviewed(commit) => {
                    runner.run_reviewed_turn(&prompt, commit.as_ref()).await
                }
                TurnSource::Prompt
                | TurnSource::Recording
                | TurnSource::Queue
                | TurnSource::ConfirmedFast => {
                    let fast = matches!(source, TurnSource::ConfirmedFast);
                    if let Some(commit) = commit {
                        runner
                            .run_reviewed_submission(
                                &prompt,
                                files,
                                fast,
                                move |message| {
                                    if let Some(saved) = &observe {
                                        saved(message);
                                    }
                                },
                                commit.as_ref(),
                            )
                            .await
                    } else {
                        Err(AgentError::Storage(admission::STALE.to_owned()))
                    }
                }
            };
            reply.send(result);
        });
    }

    // Recheck the same project, profile, history (including hidden
    // messages), role and model settings at the point of provider use.
    fn reviewed_chat(
        &self,
        row: SessionRecord,
    ) -> Option<impl Fn() -> bool + Send + Sync + 'static> {
        let repo = self.runtime.repository.clone();
        let snapshots = self.runtime.snapshot_manager.clone();
        let root = crate::worktrees::WorkspaceDirectory::open(&self.runtime.workspace_root).ok()?;
        let loaded = &self.runtime.loaded;
        let paths = loaded.paths.clone();
        if crate::runtime::strip_verbatim_prefix(crate::runtime::database_path(&paths))
            != snapshots.db_path()
        {
            return None;
        }
        let config = loaded.config.clone();
        let catalog = loaded.catalog.clone();
        let agent = self.active_agent.clone();
        let definition = agent
            .as_ref()
            .and_then(|name| loaded.custom_agents.get(name))
            .cloned();
        let revision = repo
            .review_chat_revision(row.id, &row.workspace_path, row.created_at)
            .ok()??;
        let current = move || {
            root.is_current()
                && snapshots.history_matches(&repo)
                && opencode_integrations::config::load_config(&paths)
                    .is_ok_and(|live| live == config)
                && crate::runtime::offline_catalog(&paths).as_ref() == Some(&catalog)
                && agent.as_ref().is_none_or(|name| {
                    definition.is_some()
                        && opencode_integrations::config::load_custom_agents(&paths)
                            .is_ok_and(|live| live.agents.get(name) == definition.as_ref())
                })
                && repo
                    .try_primary_chat_pair(row.id, agent.as_deref(), row.id)
                    .is_ok_and(|pair| pair.is_some_and(|(live, _)| live == row))
                && repo
                    .chat_window_review_matches(row.id, revision)
                    .unwrap_or(false)
        };
        current().then_some(current)
    }

    // Build from the reviewed source only. An ordinary rebuild could
    // accidentally write our mode into a replacement session.
    fn refresh_reviewed_runner(&mut self, row: &SessionRecord) {
        let generation = self.runtime.mcp.tool_generation();
        self.runner = self
            .runtime
            .runner_for_agent(row, self.active_agent.as_deref());
        self.runner_mcp_generation = generation;
    }

    fn reserve_turn_redo(&mut self) -> Option<ReservedRedo> {
        self.turn_redo
            .take()
            .zip(self.state.turn_redo.take())
            .map(|(receipt, id)| ReservedRedo { receipt, id })
    }

    fn restore_turn_redo(&mut self, reserved: ReservedRedo) {
        if self.turn_redo.is_none() && self.state.turn_redo.is_none() {
            self.turn_redo = Some(reserved.receipt);
            self.state.turn_redo = Some(reserved.id);
            self.expire_turn_redo();
        }
    }

    fn start_compaction(&mut self, intent: super::state::CompactionIntent) -> bool {
        use super::state::CompactionIntent;
        if self.check_tab_origin(self.session_id).is_err()
            || !self.directory_owner()
            || !self.history_input_ready()
            || !self.live_tabs.is_empty()
            || self.state.composer.has_recall_draft()
        {
            return false;
        }
        let Some(row) = self.prompt_owner(self.session_id).filter(|row| {
            row.title == self.state.session_title
                && self
                    .state
                    .tabs
                    .find(row.id)
                    .is_some_and(|tab| tab.current_mention(row))
        }) else {
            return false;
        };
        let Some(current) = self.reviewed_chat(row.clone()) else {
            return false;
        };
        if self.runner.is_cancelled() || self.mcp_runner_stale() {
            self.refresh_reviewed_runner(&row);
        }
        if !self.primary_route_current() {
            return false;
        }
        let consume = match intent {
            CompactionIntent::Slash(_) => true,
            CompactionIntent::Preview(stamp) => {
                let Ok(Some(revision)) = self.runtime.repository.review_chat_revision(
                    row.id,
                    &row.workspace_path,
                    row.created_at,
                ) else {
                    return false;
                };
                return current() && self.state.open_compaction_review(stamp, revision);
            }
            CompactionIntent::Confirmed(revision) => {
                if !self
                    .runtime
                    .repository
                    .chat_window_review_matches(row.id, revision)
                    .unwrap_or(false)
                {
                    return false;
                }
                false
            }
        };
        if !self.state.begin_compaction() {
            return false;
        }
        if consume {
            self.state.composer.clear();
        }
        self.turn_children.clear();
        let stale = Arc::new(AtomicBool::new(false));
        self.compaction_redo = self.reserve_turn_redo().map(|reserved| {
            Box::new(CompactionRedo {
                reserved,
                stale: stale.clone(),
            })
        });
        self.job_seq = self.job_seq.wrapping_add(1);
        let job_id = self.job_seq;
        self.active_job = Some(job_id);
        self.state.debug.start();
        let runner = self.runner.clone();
        self.turn_runner = Some(runner.clone());
        let sender = self.bg_tx.clone();
        tokio::spawn(async move {
            let result = runner
                .compact_now_if_current(|| {
                    let accepted = current();
                    if !accepted {
                        stale.store(true, Ordering::Release);
                    }
                    accepted
                })
                .await;
            // Loading or persisting can also fail between two checks.
            if result.is_err() && !current() {
                stale.store(true, Ordering::Release);
            }
            let _ = sender.send(Background::Compact { job_id, result });
        });
        true
    }

    fn blocks_shell_resume(&self) -> bool {
        self.state.overlay.is_modal() && !matches!(self.state.overlay, Overlay::Fast(_))
    }

    // Only these existing review panels hold a wake-up for dismissal.
    // Closing any other modal is never a request for another model turn.
    fn defers_shell_resume(&self) -> bool {
        matches!(
            self.state.overlay,
            Overlay::Jobs(_)
                | Overlay::Workers(_)
                | Overlay::Diff(_)
                | Overlay::Handoffs(_)
                | Overlay::Approvals(_)
                | Overlay::Update(_)
                | Overlay::Aside(_)
                | Overlay::Goal(_)
                | Overlay::TurnRedo(_)
                | Overlay::PendingSteers(_)
                | Overlay::ChatCopy(_)
                | Overlay::DirectoryCopy(_)
                | Overlay::AttachmentReview(_)
                | Overlay::ToolOutput(_)
        )
    }

    // The ordinary runner collects notices by session. A pending result
    // from another workspace must not ride along with a valid completion
    // after a checkout change. Inspect only the registry metadata.
    fn pending_shell_resume(&self) -> bool {
        let mut pending = false;
        for entry in BackgroundShells::global().list(self.session_id) {
            if entry.notice_claimed() {
                continue;
            }
            // Even a live job may finish before the runner claims notices.
            if entry.workspace_root() != self.runtime.workspace_root {
                return false;
            }
            pending |= entry.status().is_finished()
                && !self
                    .shell_reviews
                    .as_ref()
                    .is_some_and(|reviews| reviews.holds(self.session_id, entry.notification_id()));
        }
        pending
    }

    /// Deliver pending background-shell notices without a user prompt. The
    /// runner checks again before its first provider step and finishes with
    /// zero steps if an inline wait or kill has already claimed the notices.
    fn start_auto_resume_turn(&mut self) {
        // All immediate and deferred wake-ups meet here. A new modal must
        // opt in explicitly. Fast already expires on a background update.
        if self.state.checking_out()
            || self.state.busy
            || self.active_job.is_some()
            || self.turn_runner.is_some()
            || self.quitting
            || self.blocks_shell_resume()
            || !self.status_review_owner(self.session_id)
            || !self.pending_shell_resume()
        {
            return;
        }
        if matches!(self.state.overlay, Overlay::Fast(_)) {
            self.state.close_overlay();
            self.state.push_notice(
                NoticeKind::Info,
                "Fast review closed for a background update. Your draft was kept.",
            );
        }
        self.turn_children.clear();
        if self.runner.is_cancelled() || self.mcp_runner_stale() {
            self.rebuild_runner();
        }
        self.runtime
            .snapshot_history
            .invalidate_redo(&self.runtime.snapshot_manager, self.session_id);
        self.state.busy = true;
        self.state.cancelling = false;
        self.state.last_error = None;
        self.state.failure = None;
        self.state.last_stop = None;
        self.state.turn_finished_seen = false;
        self.job_seq = self.job_seq.wrapping_add(1);
        let job_id = self.job_seq;
        self.active_job = Some(job_id);
        self.state.debug.start();
        self.denied_at_turn_start = self.runtime.permission_tracker.is_denied();
        let runner = self.runner.clone();
        self.begin_shell_turn(job_id);
        self.state.begin_mini_turn(job_id, &runner);
        self.turn_runner = Some(runner.clone());
        let reply = self.turn_reply(job_id);
        tokio::spawn(async move {
            let result = runner.run_background_resume_turn().await;
            reply.send(result);
        });
    }

    /// The profile is local to this picker and workspace. Never forward it
    /// through the ordinary New chat command or switch the source agent.
    fn new_chat_from_picker(&mut self) {
        let Some(id) = self.state.new_chat_agent().map(str::to_owned) else {
            return;
        };
        self.state.close_overlay();
        match self.save_agent_chat(&id) {
            Err(reason) => self.state.push_notice(NoticeKind::Warning, reason),
            Ok(session) => {
                self.remember_tab_update();
                self.cancel_active_work();
                self.restore_variant();
                self.runtime.announce_session(&session);
                self.adopt_primary_chat(&session, &[], (id != "build").then_some(id));
                self.sync_file_policy();
            }
        }
        self.state.picker_barrier = true;
    }

    fn checked_agent_profile(&self, agent: &str) -> Result<SessionRecord, &'static str> {
        use opencode_core::permission::engine::PermissionMode;
        const STALE: &str = "Chat or agent changed. Reload the project and choose an agent again.";
        self.check_tab_origin(self.session_id)?;
        let source = self.prompt_owner(self.session_id).ok_or(STALE)?;
        if !self.live_tabs.is_empty()
            || !self.state.tabs.running.is_empty()
            || self.state.auto_approve
            || self.options.auto_approve
            || self.runtime.permission_engine.mode() != PermissionMode::Interactive
            || self.state.agents != agent_choices(&self.runtime)
        {
            return Err("Choose an agent from an idle chat with interactive approvals.");
        }
        // Recheck the loaded profile, permissions and catalog, stripping
        // any temporary reasoning override from the source chat first.
        let target = self.replacement_tab_runtime(source.mode)?;
        let model = target
            .handoff_model(agent, &source.model_id)
            .map_err(|_| STALE)?;
        if !target.handoff_settings_current()
            || target.exact_primary_model(agent) != Some(&model.effective)
            || model.stored != source.model_id
            || agent != "build"
                && !target.custom_primary_agent(agent).is_some_and(|entry| {
                    target.loaded.custom_agents.get(agent) == Some(&entry.definition)
                })
            || !self.foreground_owner_matches(&source)
            || !self.visible_copy_owner(&source)
        {
            return Err(STALE);
        }
        Ok(source)
    }

    fn save_agent_chat(&self, agent: &str) -> Result<SessionRecord, &'static str> {
        let source = self.checked_agent_profile(agent)?;
        let new = NewSession::new(source.workspace_path, source.model_id).with_mode(source.mode);
        self.runtime
            .repository
            .create_session_with_settings(&new, (agent != "build").then_some(agent), None)
            .map_err(|_| "Could not create the new chat. Your original chat is still open.")
    }

    fn new_session(&mut self) {
        let (mode, agent) = match self.runtime.fresh_chat_profile(self.state.mode) {
            Ok(choice) => choice,
            Err(reason) => {
                self.state.push_notice(NoticeKind::Warning, reason);
                return;
            }
        };
        let new_session = NewSession::new(
            self.runtime.workspace_key.clone(),
            self.runtime.model.id.clone(),
        )
        .with_mode(mode);
        match self.runtime.repository.create_session_with_settings(
            &new_session,
            agent.as_deref(),
            None,
        ) {
            Ok(session) => {
                self.remember_tab_update();
                self.cancel_active_work();
                self.active_job = None;
                self.restore_variant();
                self.runtime.announce_session(&session);
                self.adopt_primary_chat(&session, &[], agent);
                self.sync_file_policy();
            }
            Err(_) => self.state.push_notice(
                NoticeKind::Error,
                "Could not create a new chat. Your original chat is still open.",
            ),
        }
    }

    /// T117: open the `/sessions` manager with a fresh repository list. An
    /// empty database still opens the manager so the empty state (with its
    /// Ctrl+N hint) is visible; a list failure becomes an error notice.
    fn open_sessions(&mut self) {
        self.delete_review = None;
        match self.session_rows() {
            Ok((sessions, markers)) => {
                self.state.open_sessions(sessions);
                self.state.set_session_archives(markers);
                self.load_session_pins(false);
            }
            Err(_) => self.state.push_notice(
                NoticeKind::Error,
                "Could not list chats. Reopen /sessions to try again.",
            ),
        }
    }

    fn session_rows(
        &self,
    ) -> Result<(Vec<SessionRecord>, super::sessions::ArchiveMarkers), StorageError> {
        let repo = &self.runtime.repository;
        let rows = repo.list_sessions_for_workspace(&self.runtime.workspace_key, None)?;
        let flags = repo.session_archives()?;
        let mut markers = super::sessions::ArchiveMarkers::default();
        for row in rows.iter().filter(|row| row.parent_id.is_none()) {
            match flags.get(&row.id) {
                Some(true) => {
                    markers.archived.insert(row.id);
                }
                Some(false) => {
                    markers.restored.insert(row.id);
                }
                None => {}
            }
        }
        Ok((rows, markers))
    }

    fn set_session_archived(&mut self, review: &super::sessions::PickerArchive, archived: bool) {
        let repo = &self.runtime.repository;
        let owner = &review.owner;
        let allowed = self.session_id == owner.id
            && self.state.session_id == Some(owner.id)
            && self.runner.config().session_id == owner.id
            && self.runner.config().workspace_root == self.runtime.workspace_root
            && self
                .state
                .tabs
                .find(owner.id)
                .is_some_and(|tab| tab.owns(owner))
            && owner.workspace_path == self.runtime.workspace_key
            && self.state.prompt_available()
            && !self.quitting
            && self.terminal_action.is_none()
            && self.workspace_identity_matches()
            && self.runtime.snapshot_manager.history_matches(repo);
        let result = if allowed {
            repo.set_picker_session_archived(owner, &review.row, review.previous, archived)
        } else {
            Ok(false)
        };
        match result {
            Ok(true) => self.refresh_sessions(),
            Ok(false) => self.state.sessions_refresh_failed(
                "That session changed or was removed. Press F5 to refresh.".into(),
            ),
            Err(_) => self.state.sessions_refresh_failed(
                "Could not update archive status. Press F5 to refresh.".into(),
            ),
        }
    }

    async fn load_session(&mut self, id: Uuid) {
        // A history decoder error can contain text copied from the
        // failing row. Keep the old view, including its draft and runner,
        // until we have all messages for the same local session.
        let Some(session) = self.runtime.repository.get_session(id).ok().flatten() else {
            self.state.push_notice(
                NoticeKind::Error,
                "Chat unavailable. Reopen /sessions to refresh the list.",
            );
            return;
        };
        if session.workspace_path != self.runtime.workspace_key
            || !self.workspace_identity_matches()
        {
            self.state.push_notice(
                NoticeKind::Error,
                "This chat does not belong to the active project. Check /workspaces.",
            );
            return;
        }
        let Ok(messages) =
            load_replay(&self.runtime.repository, &session, self.options.mini_replay)
        else {
            self.state.push_notice(
                NoticeKind::Error,
                "Could not read chat history. Your current chat is unchanged. Retry in /sessions.",
            );
            return;
        };
        if !self.workspace_identity_matches()
            || !self
                .runtime
                .repository
                .get_session(id)
                .is_ok_and(|row| row.as_ref() == Some(&session))
        {
            self.state.push_notice(
                NoticeKind::Error,
                "The chat changed while opening. Reopen /sessions to refresh the list.",
            );
            return;
        }
        self.activate_session(session, &messages).await;
    }

    async fn activate_session(&mut self, session: SessionRecord, messages: &[Message]) {
        let model = match Box::pin(self.prepare_session_model(&session)).await {
            Ok(model) => model,
            Err(error) => {
                self.state.push_notice(NoticeKind::Warning, error);
                return;
            }
        };
        self.activate_prepared_session(session, messages, model)
            .await;
    }

    async fn activate_prepared_session(
        &mut self,
        session: SessionRecord,
        messages: &[Message],
        model: SessionModel,
    ) {
        self.remember_tab_update();
        self.cancel_active_work();
        self.active_job = None;
        self.restore_variant();

        if session.parent_id.is_some() {
            // Inspect stored messages without changing models, normalizing
            // the worker's agent sidecar or reviving any pending shell.
            self.active_agent = None;
            self.session_id = session.id;
            self.state.begin_session_with(&session, messages, || {
                excerpt_host::reference_protection(&self.runtime, &self.secret_store).ok()
            });
            self.state.model_id = session.model_id;
            return;
        }

        // Use the agent checked with this destination. Never pick up a new,
        // unreviewed override during the old runtime's asynchronous shutdown.
        let missing = matches!(model, SessionModel::Missing(_));
        let stored_agent = match model {
            SessionModel::Current(agent) | SessionModel::Missing(agent) => agent,
            SessionModel::Switch(prepared, agent) => {
                let (options, runtime) = *prepared;
                Box::pin(self.install_model_runtime(options, runtime)).await;
                agent
            }
        };
        // T98: restore the session's persisted primary agent sidecar
        // (`session_agents`, same semantics as CLI `run --continue`). A deleted
        // or renamed custom agent falls back to Build with a warning and clears
        // the stale sidecar row.
        let mut agent_warnings: Vec<String> = Vec::new();
        let active_agent = match stored_agent {
            Some(name) if self.runtime.custom_primary_agent(&name).is_some() => {
                if self.runtime.exact_primary_model(&name).is_none() {
                    agent_warnings.push(AGENT_MODEL_FALLBACK.to_owned());
                }
                Some(name)
            }
            Some(stale) => {
                agent_warnings.push(format!(
                    "Session was using agent `{}`, which is no longer loaded; using the build agent",
                    self.state.agent_labels.requested(&stale)
                ));
                // The old runtime may have yielded during shutdown. Do not
                // erase a different selection made in another window.
                if self
                    .persist_selection(&session, Some(&stale), session.mode, None)
                    .is_none()
                {
                    agent_warnings.push(
                        "Could not clear the previous agent safely. Reopen this chat.".to_owned(),
                    );
                }
                None
            }
            None => None,
        };
        self.adopt_primary_chat(&session, messages, active_agent);
        if missing {
            self.state.push_notice(
                NoticeKind::Warning,
                "Saved model unavailable. This chat is using the current model.",
            );
        }
        for warning in agent_warnings {
            self.state.push_notice(NoticeKind::Warning, warning);
        }
    }

    // Search can reuse a verified compatible replay without switching
    // providers or attempting a sidecar repair.
    fn adopt_primary_chat(
        &mut self,
        session: &SessionRecord,
        messages: &[Message],
        active_agent: Option<String>,
    ) {
        let runner = self
            .runtime
            .runner_for_agent(session, active_agent.as_deref());
        self.runner = runner;
        self.active_agent = active_agent.clone();
        self.session_id = session.id;
        self.state
            .begin_saved_session(session, messages, Some(&self.runtime.repository), || {
                excerpt_host::reference_protection(&self.runtime, &self.secret_store).ok()
            });
        self.state.saved_goal = goal_host::saved(&self.runtime, session);
        self.state.set_model(&self.runtime.model.id);
        self.state.set_active_agent(active_agent);
        self.refresh_agent_choices();
    }

    // Only the open editor owns this effect. A later refresh, a different
    // editor or a replay without a new Enter cannot authorize a write.
    fn confirm_picker_rename(&mut self, id: Uuid, title: &str) {
        let selected = self.state.selected_session_record().cloned();
        let available =
            self.state.prompt_available() && !self.quitting && self.terminal_action.is_none();
        let Overlay::Sessions {
            action:
                crate::tui::sessions::SessionAction::Rename {
                    session_id,
                    editor,
                    review,
                    error,
                },
            ..
        } = &mut self.state.overlay
        else {
            return;
        };
        if !std::mem::take(&mut review.confirmed)
            || !available
            || review.changed
            || *session_id != id
            || review.row.id != id
            || editor.text().trim() != title
        {
            return;
        }
        if !selected.as_ref().is_some_and(|row| review.matches(row)) {
            review.changed = true;
            *error = Some(crate::tui::sessions::PickerRename::CHANGED.into());
            return;
        }
        let origin = review.clone();
        self.apply_picker_rename(&origin, title);
    }

    fn apply_picker_rename(&mut self, review: &crate::tui::sessions::PickerRename, title: &str) {
        let repo = &self.runtime.repository;
        let owner = review.owner.as_ref().filter(|owner| {
            self.session_id == owner.id
                && self.state.session_id == Some(owner.id)
                && self.runner.config().session_id == owner.id
                && self.runner.config().workspace_root == self.runtime.workspace_root
                && self
                    .state
                    .tabs
                    .find(owner.id)
                    .is_some_and(|tab| tab.owns(owner))
                && owner.workspace_path == self.runtime.workspace_key
                && self.workspace_identity_matches()
                && self.runtime.snapshot_manager.history_matches(repo)
        });
        let result = match owner {
            Some(owner) => repo.rename_picker_session(
                owner,
                &review.row,
                review.parent_created,
                review.archived,
                title,
            ),
            None => Ok(None),
        };
        match result {
            Ok(Some(row)) => self.state.session_renamed(&row),
            Ok(None) => {
                if let Overlay::Sessions {
                    action: crate::tui::sessions::SessionAction::Rename { review, .. },
                    ..
                } = &mut self.state.overlay
                {
                    review.changed = true;
                }
                self.state.session_rename_failed(
                    review.row.id,
                    crate::tui::sessions::PickerRename::CHANGED.into(),
                );
            }
            Err(_) => self.state.session_rename_failed(
                review.row.id,
                "Unable to save the title. Draft kept. Press Enter to retry.".into(),
            ),
        }
    }

    // Some fixtures simulate another client while an approval owns the input.
    // They still use the same workspace-scoped conditional storage write.
    #[cfg(test)]
    fn rename_session(&mut self, id: Uuid, title: String) {
        let Ok((sessions, markers)) = self.session_rows() else {
            return;
        };
        let Some(row) = sessions.iter().find(|row| row.id == id) else {
            return;
        };
        let review = crate::tui::sessions::PickerRename::new(
            row.clone(),
            self.state.session_id,
            &sessions,
            &markers.archived,
        );
        self.apply_picker_rename(&review, &title);
    }

    /// T117: F5 / Ctrl+R — re-read the session list for the open manager,
    /// keeping the filter query and highlighted session. A list failure stays
    /// inline in the manager so F5 can simply be pressed again.
    fn refresh_sessions(&mut self) {
        self.delete_review = None;
        match self.session_rows() {
            Ok((sessions, markers)) => {
                self.state.set_session_archives(markers);
                self.state.apply_sessions_refresh(sessions);
                self.load_session_pins(true);
                self.prepare_session_delete();
            }
            Err(error) => self.state.sessions_refresh_failed(format!(
                "Could not refresh sessions: {error} — press F5 to retry"
            )),
        }
    }

    // Capture the revision when the question opens or the user explicitly
    // refreshes it. A message append need not change the row timestamp.
    fn prepare_session_delete(&mut self) {
        self.delete_review = None;
        let Overlay::Sessions {
            action: crate::tui::sessions::SessionAction::ConfirmDelete { session_id, error },
            ..
        } = &mut self.state.overlay
        else {
            return;
        };
        match self
            .runtime
            .repository
            .review_session_delete(*session_id, &self.runtime.workspace_key)
        {
            Ok(review) => {
                *error = None;
                self.delete_review = Some(review);
            }
            Err(reason) => {
                *error = Some(format!(
                    "Could not check session: {reason}. Press F5 to refresh."
                ));
            }
        }
    }

    async fn delete_session(&mut self, id: Uuid) {
        let Overlay::Sessions {
            sessions, action, ..
        } = &self.state.overlay
        else {
            return;
        };
        if action.target() != Some(id)
            || !matches!(
                action,
                crate::tui::sessions::SessionAction::ConfirmDelete { .. }
            )
        {
            return;
        }
        let repo = &self.runtime.repository;
        let Some(review) = self
            .delete_review
            .as_ref()
            .filter(|review| review.root().id == id)
        else {
            self.state
                .session_delete_failed(id, "Review unavailable. Press F5 to refresh.".to_owned());
            return;
        };
        let subtree: Vec<_> = review.sessions().map(|row| row.id).collect();
        let doomed: HashSet<_> = subtree.iter().copied().collect();
        // Compare every reviewed row, including hidden descendants. Checking
        // only the set of IDs misses a worker reparented inside the same tree.
        let shown: std::collections::HashMap<_, _> =
            sessions.iter().map(|row| (row.id, row)).collect();
        if shown.len() != sessions.len()
            || session_subtree_ids(sessions, id).len() != doomed.len()
            || review
                .sessions()
                .chain(review.ancestors())
                .any(|row| shown.get(&row.id) != Some(&row))
        {
            self.state.session_delete_failed(
                id,
                "The session changed. Press F5 and review the deletion.".to_owned(),
            );
            return;
        }
        let removes_active = doomed.contains(&self.session_id);
        if std::iter::once(&*self)
            .chain(self.live_tabs.values().map(Box::as_ref))
            .any(|host| {
                (host.state.busy || host.active_job.is_some())
                    && (doomed.contains(&host.session_id)
                        || !host.turn_children.is_disjoint(&doomed)
                        || host
                            .subtask
                            .as_ref()
                            .is_some_and(|child| doomed.contains(&child.child_session_id))
                        || review
                            .ancestors()
                            .iter()
                            .any(|parent| parent.id == host.session_id))
            })
        {
            self.state
                .session_delete_failed(id, SESSION_DELETE_BUSY_MESSAGE.to_owned());
            return;
        }
        let title = session_display_title(&review.root().title).to_owned();
        let mut remaining =
            match repo.list_sessions_for_workspace(&self.runtime.workspace_key, None) {
                Ok(rows) => rows,
                Err(error) => {
                    self.state
                        .session_delete_failed(id, format!("Could not check sessions: {error}"));
                    return;
                }
            };
        remaining.retain(|row| !doomed.contains(&row.id));

        // Stage a readable fallback before deleting the displayed transcript.
        // Only create a blank row in the actual deletion transaction.
        let new = NewSession::new(
            self.runtime.workspace_key.clone(),
            self.runtime.model.id.clone(),
        )
        .with_mode(self.state.mode);
        let mut messages = Vec::new();
        let mut prepared = SessionModel::Current(None);
        let replacement = if !removes_active {
            None
        } else if let Some(next) = remaining.iter().find(|row| row.parent_id.is_none()) {
            messages = match load_replay(repo, next, self.options.mini_replay) {
                Ok(messages) => messages,
                Err(error) => {
                    self.state.session_delete_failed(
                        id,
                        format!("Could not prepare the next session: {error}"),
                    );
                    return;
                }
            };
            prepared = match Box::pin(self.prepare_session_model(next)).await {
                Ok(model) => model,
                Err(error) => {
                    self.state
                        .session_delete_failed(id, format!("Chat kept. {error}"));
                    return;
                }
            };
            Some(DeleteReplacement::Existing(next))
        } else {
            if !self.current_session_route() {
                self.state.session_delete_failed(
                    id,
                    "Chat kept. Check the current model and provider, then reload.".to_owned(),
                );
                return;
            }
            Some(DeleteReplacement::New(&new))
        };
        let replacement = match repo.delete_session_if_current(review, replacement) {
            Ok(next) => next,
            Err(error) => {
                prepared.discard().await;
                self.delete_review = None;
                self.state.session_delete_failed(
                    id,
                    format!("Could not delete the session: {error}. Press F5 to refresh."),
                );
                return;
            }
        };
        self.delete_review = None;
        BackgroundShells::global()
            .shutdown_sessions(&subtree, Duration::from_secs(3))
            .await;
        for removed in subtree {
            self.state.followups.forget(removed);
            self.runtime
                .snapshot_history
                .clear_session(&self.runtime.snapshot_manager, removed);
        }
        if let Some(next) = replacement {
            if !remaining.iter().any(|row| row.id == next.id) {
                self.runtime.announce_session(&next);
            }
            self.activate_prepared_session(next, &messages, prepared)
                .await;
        } else {
            prepared.discard().await;
            self.state.cancel_session_action();
            self.state.apply_sessions_refresh(remaining);
        }
        for removed in doomed {
            self.state.tabs.forget(removed);
        }
        self.state
            .push_notice(NoticeKind::Success, format!("Deleted session “{title}”"));
    }

    async fn undo(&mut self) {
        if self.state.busy {
            self.state.push_notice(
                NoticeKind::Warning,
                "Undo is unavailable while a turn is running — press Esc to cancel first",
            );
            return;
        }
        match undo_last_snapshot(&self.runtime, self.session_id).await {
            Ok(outcome) => {
                self.discard_turn_redo();
                self.state.reset_diagnostics();
                let list = if outcome.files.is_empty() {
                    "(no files recorded)".to_owned()
                } else {
                    outcome.files.join(", ")
                };
                self.state.push_notice(
                    NoticeKind::Success,
                    format!(
                        "Undid snapshot — restored {} file(s): {list}",
                        outcome.files.len()
                    ),
                );
            }
            Err(UndoError::NoSnapshot) => self.state.push_notice(
                NoticeKind::Warning,
                "Nothing to undo for this session yet — run a turn that edits a file first",
            ),
            Err(error) => self
                .state
                .push_notice(NoticeKind::Error, format!("Undo failed: {error}")),
        }
    }

    async fn redo(&mut self) {
        if self.state.busy {
            self.state.push_notice(
                NoticeKind::Warning,
                "Redo is unavailable while a turn is running — press Esc to cancel first",
            );
            return;
        }
        match redo_last_snapshot(&self.runtime, self.session_id).await {
            Ok(outcome) => {
                self.discard_turn_redo();
                self.state.reset_diagnostics();
                let list = if outcome.files.is_empty() {
                    "(no files recorded)".to_owned()
                } else {
                    outcome.files.join(", ")
                };
                self.state.push_notice(
                    NoticeKind::Success,
                    format!(
                        "Redid snapshot — restored {} file(s): {list}",
                        outcome.files.len()
                    ),
                );
            }
            Err(UndoError::NoRedo) => self
                .state
                .push_notice(NoticeKind::Warning, "Nothing to redo."),
            Err(error) => self
                .state
                .push_notice(NoticeKind::Error, format!("Redo failed: {error}")),
        }
    }

    fn cycle_variant(&mut self) {
        let config = self.runner.config();
        let choices = config.model.reasoning_efforts();
        if choices.is_empty() {
            self.state.push_notice(
                NoticeKind::Info,
                "This model has no adjustable reasoning effort.",
            );
            return;
        }
        let next = match config.reasoning_effort {
            None => choices.first().copied(),
            Some(current) => choices
                .iter()
                .position(|&choice| choice == current)
                .and_then(|index| choices.get(index + 1))
                .copied(),
        };
        self.set_variant(next, false);
    }

    /// Rebuild the shared runtime with a different catalog model while keeping
    /// the same workspace, config paths, SQLite database and state root. The
    /// previous runtime is shut down only after the replacement built
    /// successfully, so a bad model id leaves the current runtime intact.
    async fn switch_model_runtime(
        &mut self,
        model_id: &str,
        persist: Option<&SessionRecord>,
        effort: Option<Option<opencode_core::ReasoningEffort>>,
    ) -> Result<(), String> {
        let options = self.options.clone().with_model(model_id.to_owned());
        let runtime_options = options.runtime_options();
        let new_runtime = Runtime::build(runtime_options)
            .await
            .map_err(|error| error.to_string())?;
        if let Some(session) = persist {
            // A credential, catalog, or active-agent edit can race an
            // asynchronous rebuild. Only adopt the exact displayed route.
            let current_route = self
                .runtime
                .loaded
                .resolve_model(model_id)
                .is_ok_and(|reviewed| {
                    reviewed.model == &new_runtime.model
                        && new_runtime
                            .loaded
                            .resolve_model(model_id)
                            .is_ok_and(|now| now == reviewed)
                });
            if !self.model_owner(session.id)
                || !self
                    .runtime
                    .snapshot_manager
                    .history_matches(&new_runtime.repository)
                || self.runtime.workspace_root != new_runtime.workspace_root
                || effort.is_some()
                    && self.runtime.loaded.config.project_effort
                        != new_runtime.loaded.config.project_effort
                || self.runtime.loaded.paths.data_dir != new_runtime.loaded.paths.data_dir
                || !current_route
                || self.active_agent.as_deref().is_some_and(|name| {
                    new_runtime.custom_primary_agent(name).is_none_or(|agent| {
                        agent.definition.model.is_some() || agent.model != new_runtime.model
                    })
                })
            {
                new_runtime.shutdown().await;
                return Err("Model settings changed. Use /reload and choose again.".to_owned());
            }
            let Ok(updated) = new_runtime.repository.change_primary_model(
                session,
                self.active_agent.as_deref().unwrap_or("build"),
                model_id,
                effort.filter(|_| !new_runtime.loaded.config.project_effort),
            ) else {
                new_runtime.shutdown().await;
                return Err(
                    "Could not save the selection. Your previous model was kept.".to_owned(),
                );
            };
            self.remember_title_revision(&updated);
        }
        self.install_model_runtime(options, new_runtime).await;
        Ok(())
    }

    async fn install_model_runtime(&mut self, options: TuiOptions, mut new_runtime: Runtime) {
        // T101: the rebuilt runtime must keep the ask-user tool bound to the
        // host's long-lived broker (the old runtime is dropped below).
        new_runtime.attach_question_tool(Arc::clone(&self.questions));
        new_runtime.enable_context_estimates();
        new_runtime.attach_mcp_form_handler(self.questions.form_handler());
        // T111: rebuilds keep the request_secret tool bound to the host's
        // long-lived broker and T107 store.
        new_runtime
            .attach_request_secret_tool(Arc::clone(&self.secrets), self.secret_store.clone());
        session_control::attach(&mut new_runtime, &self.options, &self.bg_tx);
        let new_events = new_runtime.events.subscribe();
        self.variant_base = None;
        let old_runtime = std::mem::replace(&mut self.runtime, new_runtime);
        self.options = options;
        self.events = new_events;
        self.mcp_changes = self.runtime.mcp.subscribe_changes();
        self.sync_prompt_catalog();
        self.state.reset_diagnostics();
        self.state.usage.catalog(&self.runtime.loaded.catalog);
        self.state.catalog_models =
            opencode_integrations::config::selectable_model_routes(&self.runtime.loaded.catalog)
                .map(|route| route.model.clone())
                .collect();
        self.state
            .load_favorites(&self.runtime.loaded.paths.data_dir);
        old_runtime.shutdown().await;
    }

    /// Rebuild the runner for the current session (fresh cancellation token,
    /// same live mode). Used after cancellation/errors and after a model switch.
    fn rebuild_runner(&mut self) {
        if self.active_job.is_some() || self.turn_runner.is_some() {
            return;
        }
        let Some(row) = self.active_primary() else {
            self.runner.cancel();
            self.refuse_submission();
            return;
        };
        self.refresh_reviewed_runner(&row);
    }

    // -----------------------------------------------------------------------
    // T98: primary-agent switching
    // -----------------------------------------------------------------------

    /// Cancel whichever turn/subtask is active and drop the per-turn runner
    /// handles (used before creating or switching sessions).
    fn cancel_turn(&mut self) {
        self.steer_restart = None;
        self.checkout_owner = Arc::new(());
        self.handoff_wait = None;
        self.proposed_move = None;
        self.state.abort_aside_turn();
        self.state.interrupt_queue();
        self.state.followups.pause();
        // T98: command/subtask turns run on their own runner; cancel
        // whichever runner is actually active.
        if let Some(runner) = &self.turn_runner {
            runner.cancel();
        } else {
            self.runner.cancel();
        }
        // T101: resolve every waiting question as cancelled at once so
        // the tool future (and turn) winds down and no stale form stays.
        self.questions.cancel_all();
        self.state.clear_questions();
        // T111: same for any masked secret prompt; the typed value is
        // dropped with the modal.
        self.secrets.cancel_all();
        self.state.clear_secret_requests();
    }

    fn cancel_active_work(&mut self) {
        self.compaction_redo = None;
        self.directory_redo = None;
        self.submitted = None;
        self.steer_restart = None;
        self.interrupted_prompt = None;
        self.checkout_owner = Arc::new(());
        self.handoff_wait = None;
        self.proposed_move = None;
        self.state.abort_aside_turn();
        self.state.prompt_images = None;
        self.bells = Default::default();
        self.state.shell_turn = None;
        self.state.live_tab_job = None;
        self.file_index.cancel();
        self.state.file_menu.reset();
        self.active_excerpt = None;
        self.state.saved_search = None;
        if self.state.busy {
            if let Some(runner) = &self.turn_runner {
                runner.cancel();
            } else {
                self.runner.cancel();
            }
        }
        // T101: session switch / new session / subtask teardown cancels every
        // waiting question so the old turn can wind down and no overlay leaks
        // into the new session.
        self.questions.cancel_all();
        self.state.clear_questions();
        self.secrets.cancel_all();
        self.state.clear_secret_requests();
        self.turn_children.clear();
        self.turn_runner = None;
        self.subtask = None;
    }

    /// Rebuild the `/agent` rows from the runtime (Build's model follows a
    /// `/model` switch; custom definitions are loaded at runtime build).
    fn refresh_agent_choices(&mut self) {
        self.state
            .install_agent_choices(agent_choices(&self.runtime), &self.runtime.loaded.paths);
        self.state.bind_usage(&self.runner);
    }

    /// T98: apply a `/agent` selection: validate against loaded custom primary
    /// agents, persist the `session_agents` sidecar, rebuild the idle session
    /// runner and mirror the selection in state. Only allowed while idle; the
    /// current turn is never interrupted. On any persistence failure the
    /// previous selection is restored.
    fn switch_agent(&mut self, requested: Option<String>) {
        let previous = self.active_agent.clone();
        if self.state.busy || self.state.cancelling || self.active_job.is_some() {
            self.state.push_notice(
                NoticeKind::Warning,
                "Cannot switch agents while a turn is running — press Esc to cancel first",
            );
            self.state.set_active_agent(previous);
            return;
        }
        let normalized = match requested {
            Some(name) => {
                if self.runtime.custom_primary_agent(&name).is_some() {
                    Some(name)
                } else {
                    self.state.push_notice(
                        NoticeKind::Error,
                        format!(
                            "Agent `{}` is not a loaded custom primary agent; keeping `{}`",
                            self.state.agent_labels.requested(&name),
                            self.state
                                .agent_labels
                                .name(previous.as_deref().unwrap_or("build"))
                        ),
                    );
                    self.state.set_active_agent(previous);
                    return;
                }
            }
            None => None,
        };
        // The picker only knows the wired model, which may be Automatic.
        // Confirm the declaration itself before overwriting the saved choice.
        if let Err(message) =
            crate::runtime::primary_override(&self.runtime.loaded, normalized.as_deref())
        {
            self.state.set_active_agent(previous);
            self.state.push_notice(NoticeKind::Error, message);
            return;
        }
        // The picker has already advanced its marker. Match the original
        // route before atomically replacing only its sidecar.
        self.state.set_active_agent(previous);
        let Some(session) = self.save_active_selection(self.state.mode, normalized.as_deref())
        else {
            self.state.push_notice(
                NoticeKind::Warning,
                "Could not save the agent selection safely. Reopen the chat before continuing.",
            );
            return;
        };
        self.discard_turn_redo();
        self.restore_variant();
        self.active_agent = normalized.clone();
        self.state.set_active_agent(normalized.clone());
        self.refresh_reviewed_runner(&session);
        self.state.bind_usage(&self.runner);
        self.sync_file_policy();
        match normalized {
            Some(agent) if self.runtime.exact_primary_model(&agent).is_none() => {
                self.state
                    .push_notice(NoticeKind::Warning, AGENT_MODEL_FALLBACK);
            }
            Some(agent) => {
                let model = self.runtime.effective_model_for_agent(&agent).id;
                self.state.push_notice(
                    NoticeKind::Success,
                    format!(
                        "Agent switched to `{}` (model {}) — applies to your next turn",
                        self.state.agent_labels.name(&agent),
                        self.state.agent_labels.detail(&model)
                    ),
                );
            }
            None => self.state.push_notice(
                NoticeKind::Success,
                "Switched to the default Build agent — applies to your next turn",
            ),
        }
        self.state.note_staged_files();
    }

    // -----------------------------------------------------------------------
    // T98: typed custom commands — expansion, overrides and subtasks
    // -----------------------------------------------------------------------

    /// Reload the active session record (clean error notice on failure).
    fn current_session_record(&mut self) -> Option<SessionRecord> {
        match self.runtime.repository.get_session(self.session_id) {
            Ok(Some(session)) => Some(session),
            Ok(None) => {
                self.state.push_notice(
                    NoticeKind::Error,
                    "The current session no longer exists in the database",
                );
                None
            }
            Err(error) => {
                self.state.push_notice(
                    NoticeKind::Error,
                    format!("Failed to reload the session: {error}"),
                );
                None
            }
        }
    }

    /// T98: restore the composer (for editing) and report why a validated
    /// custom command could not start its turn/subtask.
    fn fail_command(&mut self, invocation: &CommandInvocation, message: &str) {
        self.state.busy = false;
        self.state.cancelling = false;
        self.state.turn_finished_seen = true;
        self.state.last_stop = Some(TurnStopReason::Error);
        self.state.last_error = Some(message.to_owned());
        self.state.push_notice(
            NoticeKind::Error,
            format!(
                "Command `/{name}` was not run: {message}",
                name = invocation.name
            ),
        );
        self.state.composer.set_text(&invocation.draft);
        self.state.refresh_completion_overlay();
    }

    /// A command's own model takes priority and is checked while preparing
    /// its runner. Otherwise review the actual agent, including inherited
    /// primaries and built-in children, before creating any child session.
    fn review_command_agent(&mut self, command: &CommandInvocation, agent: &str) -> Option<bool> {
        if command
            .model
            .as_deref()
            .is_some_and(|id| !id.trim().is_empty())
        {
            return Some(false);
        }
        match self.runtime.review_agent_model(agent) {
            Ok(review) => Some(review.uses_fallback()),
            Err(reason) => {
                self.fail_command(command, reason);
                None
            }
        }
    }

    fn begin_command(&mut self, fallback: bool) {
        self.turn_children.clear();
        self.runtime
            .snapshot_history
            .invalidate_redo(&self.runtime.snapshot_manager, self.session_id);
        if fallback {
            self.state
                .push_notice(NoticeKind::Warning, AGENT_MODEL_FALLBACK);
        }
    }

    /// T98: resolve a main-turn command `agent:` override against the runtime
    /// (`None` = the session's active primary agent, `build`/`default` =
    /// built-in Build, `plan` = read-only Plan for this turn, a custom primary
    /// = its prompt/tools/permissions, subagent-only names rejected).
    /// Returns `(agent_id, plan_mode)`.
    fn resolve_command_main_agent(
        &self,
        invocation: &CommandInvocation,
    ) -> Result<(Option<String>, bool), String> {
        match invocation.agent.as_deref() {
            None => Ok((self.active_agent.clone(), false)),
            Some("build") | Some("default") => Ok((None, false)),
            Some("plan") => Ok((None, true)),
            Some("explore") | Some("general") => Err(format!(
                "`{}` is a subagent-only agent and can only run with `subtask: true` — choose build, plan, or a custom primary agent for a main turn",
                invocation.agent.as_deref().unwrap_or_default()
            )),
            Some(name) => {
                if self.runtime.custom_primary_agent(name).is_some() {
                    Ok((Some(name.to_owned()), false))
                } else if self
                    .runtime
                    .custom_agents
                    .iter()
                    .any(|custom| custom.definition.name == name)
                {
                    Err(format!(
                        "`{name}` is a subagent-only agent and can only run with `subtask: true` — choose build, plan, or a custom primary agent for a main turn"
                    ))
                } else {
                    Err(format!(
                        "agent `{name}` is not loaded — choose build, plan, a loaded custom agent, or explore/general with `subtask: true`"
                    ))
                }
            }
        }
    }

    /// T98: start the main turn for a validated typed custom command with
    /// per-invocation agent/model/plan overrides. The session's persisted
    /// agent, mode, model, sidecar and idle runner are never changed; the
    /// overridden runner is used only for this turn's task.
    fn start_command_turn(&mut self, invocation: CommandInvocation) {
        // The key handler already set `state.busy` for this submission; only a
        // genuinely active background job means an embedder sent an overlapping
        // command effect.
        if self.active_job.is_some() {
            self.state.push_notice(
                NoticeKind::Warning,
                "Cannot start a command while a turn is running — press Esc to cancel first",
            );
            self.state.composer.set_text(&invocation.draft);
            return;
        }
        if let Some(warning) = self
            .state
            .direct_prompt_warning(&invocation.draft)
            .or_else(|| self.state.direct_prompt_warning(&invocation.prompt))
        {
            self.fail_command(&invocation, warning);
            return;
        }
        if super::clipboard::command(&invocation.draft)
            || super::clipboard::command(&invocation.prompt)
        {
            self.fail_command(&invocation, super::clipboard::DIRECT);
            return;
        }
        if super::excerpt::command(&invocation.draft) || super::excerpt::command(&invocation.prompt)
        {
            self.fail_command(&invocation, super::excerpt::DIRECT);
            return;
        }
        if super::goal::command(&invocation.draft) || super::goal::command(&invocation.prompt) {
            self.fail_command(&invocation, super::goal::DIRECT);
            return;
        }
        if invocation.subtask {
            self.start_subtask(invocation);
            return;
        }
        let Some(session) = self.current_session_record() else {
            self.fail_command(&invocation, "the current session could not be loaded");
            return;
        };
        let (agent_id, plan_mode) = match self.resolve_command_main_agent(&invocation) {
            Ok(resolved) => resolved,
            Err(message) => {
                self.fail_command(&invocation, &message);
                return;
            }
        };
        let Some(fallback) =
            self.review_command_agent(&invocation, agent_id.as_deref().unwrap_or("build"))
        else {
            return;
        };
        let turn_mode = if plan_mode {
            AgentMode::Plan
        } else {
            self.state.mode
        };
        let mut effective_session = session;
        effective_session.mode = turn_mode;
        let runner = match self.runtime.runner_for_command(
            &effective_session,
            agent_id.as_deref(),
            invocation.model.as_deref(),
        ) {
            Ok(runner) => runner,
            Err(error) => {
                self.fail_command(&invocation, &error);
                return;
            }
        };
        self.begin_command(fallback);
        let mut parts: Vec<String> = Vec::new();
        if plan_mode {
            parts.push("agent: plan (read-only Plan mode)".to_owned());
        } else if let Some(agent) = invocation.agent.as_deref() {
            let label = if agent == "default" { "build" } else { agent };
            parts.push(format!("agent: {label}"));
        }
        if let Some(model) = invocation.model.as_deref() {
            parts.push(format!("model: {model}"));
        }
        self.state.busy = true;
        self.state.cancelling = false;
        self.state.last_error = None;
        self.state.failure = None;
        self.state.last_stop = None;
        self.state.turn_finished_seen = false;
        self.state.on_submission();
        self.state.overlay = Overlay::None;
        self.state.stream_assistant = None;
        self.state.stream_reasoning = None;
        self.state.transcript.push(TranscriptEntry::User {
            text: invocation.prompt.clone(),
        });
        if !parts.is_empty() {
            self.state.push_notice(
                NoticeKind::Info,
                format!(
                    "Running `/{name}` with {summary} — this turn only; session defaults unchanged",
                    name = invocation.name,
                    summary = parts.join(" · ")
                ),
            );
        }
        self.job_seq = self.job_seq.wrapping_add(1);
        let job_id = self.job_seq;
        self.active_job = Some(job_id);
        self.state.debug.start();
        self.denied_at_turn_start = self.runtime.permission_tracker.is_denied();
        self.state.begin_mini_turn(job_id, &runner);
        self.turn_runner = Some(runner.clone());
        let reply = self.turn_reply(job_id);
        let prompt = invocation.prompt.clone();
        tokio::spawn(async move {
            let result = runner.run_turn(&prompt).await;
            reply.send(result);
        });
    }

    /// T98: resolve the child role for a `subtask: true` command (`None` = the
    /// session's active agent, `build`/`default`/`explore`/`general` built-ins,
    /// any loaded custom agent; `plan` is rejected).
    fn resolve_command_subtask_agent(
        &self,
        invocation: &CommandInvocation,
    ) -> Result<String, String> {
        match invocation.agent.as_deref() {
            None => Ok(self
                .active_agent
                .clone()
                .unwrap_or_else(|| "build".to_owned())),
            Some("build") | Some("default") => Ok("build".to_owned()),
            Some("plan") => Err(
                "`plan` cannot run as a subtask — use `explore` (read-only), `general`, `build`, or a custom agent, or turn off subtask".to_owned(),
            ),
            Some(name) if name == "explore" || name == "general" => Ok(name.to_owned()),
            Some(name) => {
                if self
                    .runtime
                    .custom_agents
                    .iter()
                    .any(|custom| custom.definition.name == name)
                {
                    Ok(name.to_owned())
                } else {
                    Err(format!(
                        "agent `{name}` is not loaded — choose build, explore, general, or a loaded custom agent for a subtask"
                    ))
                }
            }
        }
    }

    /// T98: run a `subtask: true` command as a real child task. A fresh child
    /// session (parent id, child title, resolved mode/model) runs the expanded
    /// prompt with the chosen agent/model and its prompt/tools/permissions;
    /// no parent main-model turn runs. When the child finishes its result is
    /// persisted/appended to the parent as a `subtask` tool call/result pair.
    fn start_subtask(&mut self, invocation: CommandInvocation) {
        let Some(session) = self.current_session_record() else {
            self.fail_command(&invocation, "the current session could not be loaded");
            return;
        };
        let parent_id = session.id;
        let role = match self.resolve_command_subtask_agent(&invocation) {
            Ok(role) => role,
            Err(message) => {
                self.fail_command(&invocation, &message);
                return;
            }
        };
        let Some(fallback) = self.review_command_agent(&invocation, &role) else {
            return;
        };
        let (child_model_id, child_mode) = match self
            .runtime
            .command_subtask_target_for_model(&role, invocation.model.as_deref())
            .and_then(|target| {
                self.runtime
                    .check_command_subtask(parent_id, self.state.mode, target)
            }) {
            Ok(target) => target,
            Err(error) => {
                self.fail_command(&invocation, &error);
                return;
            }
        };
        let title = if invocation.title.trim().is_empty() {
            command_child_title(&invocation.prompt)
        } else {
            invocation.title.clone()
        };
        let child_new = NewSession::new(self.runtime.workspace_key.clone(), child_model_id.clone())
            .with_parent_id(parent_id)
            .with_mode(child_mode)
            .with_title(title);
        let child = match self.runtime.repository.create_session(&child_new) {
            Ok(child) => child,
            Err(error) => {
                self.fail_command(
                    &invocation,
                    &format!("failed to create the subtask session: {error}"),
                );
                return;
            }
        };
        // A custom primary child keeps its selection if the child is opened
        // later; explore/general/build are implicit (desktop T91 semantics).
        if self.runtime.custom_primary_agent(&role).is_some() {
            if let Err(error) = self
                .runtime
                .repository
                .set_session_agent(child.id, Some(&role))
            {
                tracing::warn!(%error, "failed to persist the subtask child agent");
            }
        }
        let runner = match self.runtime.command_subtask_runner_for_model(
            &child,
            &role,
            invocation.model.as_deref(),
        ) {
            Ok(runner) => runner,
            Err(error) => {
                let _ = self.runtime.repository.delete_session(child.id);
                self.fail_command(&invocation, &error);
                return;
            }
        };
        let child_id = child.id;
        let call_id = format!("subtask-{child_id}");
        let prompt = invocation.prompt.clone();
        let agent = role.clone();
        let model_id = child_model_id.clone();
        let arguments = serde_json::json!({
            "agent": agent,
            "model": model_id,
            "session_id": child_id.to_string(),
            "prompt": prompt,
        });
        self.begin_command(fallback);
        self.job_seq = self.job_seq.wrapping_add(1);
        let job_id = self.job_seq;
        self.active_job = Some(job_id);
        self.state.debug.start();
        self.denied_at_turn_start = self.runtime.permission_tracker.is_denied();
        self.turn_runner = Some(runner.clone());
        self.subtask = Some(ActiveSubtask {
            child_session_id: child_id,
        });
        self.state.transcript.push(TranscriptEntry::User {
            text: prompt.clone(),
        });
        self.state.begin_subtask(&call_id, arguments);
        self.state.push_notice(
            NoticeKind::Info,
            format!(
                "Running `/{name}` as a subtask child (agent: {agent} · model: {model_id}) — the parent conversation is unchanged until it finishes",
                name = invocation.name
            ),
        );
        let sender = self.bg_tx.clone();
        let prompt_for_child = prompt.clone();
        let agent_for_child = agent.clone();
        let model_for_child = model_id.clone();
        let call_for_child = call_id.clone();
        tokio::spawn(async move {
            let result = runner.run_turn(&prompt_for_child).await;
            BackgroundShells::global()
                .shutdown_session(child_id, Duration::from_secs(2))
                .await;
            let _ = sender.send(Background::Subtask(Box::new(SubtaskOutcome {
                job_id,
                parent_id,
                child_id,
                call_id: call_for_child,
                agent: agent_for_child,
                model_id: model_for_child,
                prompt: prompt_for_child,
                result,
            })));
        });
    }

    fn handle_agent_event(&mut self, event: AgentEvent) {
        if matches!(&event, AgentEvent::ToolCallCompleted { session_id, is_error: true, .. }
            if *session_id == self.session_id)
        {
            self.refresh_mcp_auth_status();
        }
        // A provisional tool stream can disappear before the final
        // cancellation event. It has already gone beyond reasoning alone.
        if matches!(&event, AgentEvent::ToolInputProgress { session_id, pending_calls, .. }
            if *session_id == self.session_id && *pending_calls > 0)
        {
            self.interrupted_prompt = None;
        }
        // Keep typing, cancellation and child events live. Deferring only
        // this terminal event prevents an early Ready frame and a new Enter
        // overwriting the job whose result is still in the mailbox.
        if let (
            Some(pending),
            AgentEvent::TurnFinished {
                session_id,
                steps,
                reason,
            },
        ) = (&mut self.pending_turn, &event)
        {
            if pending.session == *session_id && self.session_id == *session_id {
                pending.finished = Some((*steps, *reason));
                return;
            }
        }
        // T101: remember sessions created by this turn's built-in `subagent`
        // calls (`SessionCreated` carries the parent id) so a question asked
        // by a read-only Explore child is routed to the parent's overlay.
        if let AgentEvent::SessionCreated {
            session_id,
            parent_id: Some(parent),
            ..
        } = &event
        {
            if self.active_job.is_some() && self.is_current_session_or_child(*parent) {
                self.turn_children.insert(*session_id);
            }
        }
        // A queued automatic title event can arrive after a manual rename.
        if let AgentEvent::SessionUpdated {
            session_id,
            title: Some(title),
            ..
        } = &event
        {
            if (self.state.session_id == Some(*session_id)
                || self.state.tabs.find(*session_id).is_some())
                && !matches!(self.runtime.repository.get_session(*session_id), Ok(Some(row)) if row.title == *title && row.workspace_path==self.runtime.workspace_key)
            {
                return;
            }
        }
        // Child asks must reach the same FIFO responder as parent asks.
        // Abandoned jobs must never solicit approval in the next session.
        if let AgentEvent::PermissionRequested { request } = &event {
            self.steer_restart = None;
            if !self.is_current_session_or_child(request.session_id) {
                let engine = self.runtime.permission_engine.clone();
                let request_id = request.id;
                tokio::spawn(async move {
                    let _ = engine.respond(request_id, PermissionDecision::Deny).await;
                });
                return;
            }
            if self.state.session_id != Some(request.session_id) {
                self.state.present_permission(request.clone());
                return;
            }
            self.track_input(request.session_id, request.id);
        }
        if let AgentEvent::PermissionResolved {
            request_id,
            decision,
        } = &event
        {
            self.bells.resolve(*request_id);
            if *decision == PermissionDecision::Deny
                && self
                    .state
                    .pending_permission
                    .as_ref()
                    .is_some_and(|modal| modal.request.id == *request_id)
            {
                self.state.followups.pause();
            }
        }
        if matches!(&event, AgentEvent::TodoListUpdated { session_id, .. }
            if self.session_id != *session_id || self.state.workspace_root != self.runtime.workspace_root)
        {
            return;
        }
        let refresh = self.state.busy
            && self.active_job.is_none()
            && matches!(&event, AgentEvent::TurnFinished { session_id, .. } if *session_id == self.session_id);
        self.state.apply_event_with(&event, || {
            excerpt_host::reference_protection(&self.runtime, &self.secret_store).ok()
        });
        // Bind only on the launch event. Redraws use the existing numeric
        // watch and never consult the process registry or shell output.
        if let AgentEvent::ToolCallProgress {
            session_id,
            call_id,
            delta,
        } = &event
        {
            if delta == "Running in foreground"
                && self.session_id == *session_id
                && self.active_job.is_some()
                && self.subtask.is_none()
                && self.turn_runner.as_ref().is_some_and(|runner| {
                    !runner.is_cancelled()
                        && runner.config().session_id == *session_id
                        && runner.config().workspace_root == self.runtime.workspace_root
                        && self.same_tab_route(runner)
                })
            {
                self.state.bind_shell_activity(
                    *session_id,
                    call_id,
                    &self.runtime.workspace_root,
                    &self.runtime.foreground_shells,
                );
            }
        }
        if let AgentEvent::PermissionRequested { request } = &event {
            if request.session_id == self.session_id
                && self.active_job.is_some()
                && self
                    .runtime
                    .permission_engine
                    .can_deny_with_feedback(request.id, self.session_id)
            {
                self.state.feedback_offer = self.active_job.map(|job| (request.id, job));
                if let Some(source) = self.permission_stop_source() {
                    self.state.bind_permission_stop(request, source);
                }
            }
        }
        if let AgentEvent::PermissionResolved { request_id, .. } = &event {
            if self
                .state
                .feedback_offer
                .is_some_and(|(id, _)| id == *request_id)
            {
                self.state.feedback_offer = None;
            }
        }
        if refresh {
            self.refresh_turn_diff();
        }
    }

    /// T101: fold a broker question lifecycle event into the ask-user overlay.
    /// Questions from the displayed session, the active foreground subtask
    /// child or a child created by this turn's `subagent` tool are presented;
    /// a question from any abandoned/unknown session is cancelled immediately
    /// so the old tool future (and turn) winds down.
    fn handle_question_event(&mut self, event: QuestionEvent) {
        match event {
            QuestionEvent::Asked(pending) => {
                self.steer_restart = None;
                // A queued announcement can outlive the waiting tool. Check
                // its complete trusted origin before putting it on screen.
                if !self.questions.pending().contains(&pending) {
                    return;
                }
                if !self.is_current_session_or_child(pending.session_id) {
                    if self.questions.abandon(pending.id) {
                        tracing::debug!(
                            question = %pending.id,
                            session = %pending.session_id,
                            "cancelled question from an abandoned session"
                        );
                    }
                    return;
                }
                self.active_excerpt = None;
                self.state.exit_excerpt();
                self.track_input(pending.session_id, pending.id);
                self.state.receive_question(pending);
            }
            QuestionEvent::Resolved(resolved) => {
                self.bells.resolve(resolved.id);
                self.state.resolve_question(&resolved);
            }
        }
    }

    /// Shared routing for permission, question and masked secret prompts.
    fn is_current_session_or_child(&self, id: Uuid) -> bool {
        self.state.session_id == Some(id)
            || self
                .subtask
                .as_ref()
                .is_some_and(|child| child.child_session_id == id)
            || (self.active_job.is_some()
                && (self.turn_children.contains(&id)
                    || self
                        .turn_runner
                        .as_ref()
                        .is_some_and(|runner| runner.is_active_child(id))))
    }

    /// T111: fold a broker secret-request lifecycle event into the masked
    /// overlay. Requests from the displayed session, the active foreground
    /// subtask child or a child created by this turn's `subagent` tool are
    /// presented; a request from any abandoned/unknown session is cancelled
    /// immediately so the old tool future (and turn) winds down.
    fn handle_secret_event(&mut self, event: SecretRequestEvent) {
        match event {
            SecretRequestEvent::Requested(pending) => {
                self.steer_restart = None;
                // Resolution can race delivery. As with forms, only a live,
                // unchanged request for this workspace may take input.
                let Ok(target) = self.secrets.target(pending.id) else {
                    return;
                };
                if target.pending != pending {
                    return;
                }
                if target.workspace_root != self.runtime.workspace_root
                    || !self.is_current_session_or_child(pending.session_id)
                {
                    if self.secrets.abandon(pending.id) {
                        tracing::debug!(
                            request = %pending.id,
                            session = %pending.session_id,
                            "cancelled secret request from an abandoned session"
                        );
                    }
                    return;
                }
                self.active_excerpt = None;
                self.state.exit_excerpt();
                self.state.present_secret_request(pending);
            }
            SecretRequestEvent::Resolved(resolved) => {
                self.state.resolve_secret_request(&resolved);
            }
        }
    }

    fn missed_events(&mut self, skipped: u64) {
        self.steer_restart = None;
        self.lagged_turn = Some((self.session_id, self.job_seq, self.state.transcript_epoch));
        self.state.usage.missed();
        self.state.reset_todos();
        if let Some(turn) = &mut self.state.mini_turn {
            turn.missed();
        }
        self.state.push_notice(
            NoticeKind::Warning,
            format!("Event stream lagged. {skipped} events were dropped."),
        );
    }

    fn can_repair_replay(&self) -> bool {
        !self.quitting
            && !self.state.cancelling
            && self.state.worker_parent.is_none()
            && self.state.session_id == Some(self.session_id)
            && self.state.workspace_root == self.runtime.workspace_root
            && self.workspace_identity_matches()
            && self
                .runtime
                .repository
                .get_session(self.session_id)
                .ok()
                .flatten()
                .is_some_and(|row| {
                    row.workspace_path == self.runtime.workspace_key
                        && row.parent_id.is_none()
                        && self
                            .state
                            .tabs
                            .find(row.id)
                            .is_some_and(|tab| tab.owns(&row))
                })
    }

    fn recover_compaction(&mut self, result: CompactionResult) {
        let cutoff = result.compacted_up_to_message_id;
        let seen = self.state.usage.has_compaction(cutoff);
        if !self.can_repair_replay() {
            return;
        }
        let Ok(rows) = self
            .runtime
            .repository
            .load_replay_messages(self.session_id, 1)
        else {
            return;
        };
        if rows.iter().any(|row| {
            row.id == result.message_id
                && row.session_id == self.session_id
                && row.role == Role::User
                && row.parts.iter().any(|part| {
                    matches!(part,
                        opencode_core::MessagePart::Compaction{summary,compacted_up_to_message_id}
                        if *compacted_up_to_message_id==cutoff && *summary==result.summary
                    )
                })
        }) {
            if !seen {
                self.state.apply_event(&AgentEvent::ContextCompacted {
                    session_id: self.session_id,
                    summary: result.summary,
                    compacted_up_to_message_id: cutoff,
                });
            }
            // An explicit summary is saved outside run_turn's row observer.
            // Keep it in the retained window even when its event arrived first.
            if let [row] = rows.as_slice() {
                if self.lagged_turn
                    != Some((self.session_id, self.job_seq, self.state.transcript_epoch))
                {
                    self.state.retain_rewind_row(row, None);
                }
            }
        }
    }

    /// A cancelled stream may persist a billed partial assistant message
    /// without publishing StepFinished. Only recover that exact final ID.
    fn recover_usage(&mut self, outcome: &TurnOutcome) {
        let lagged = self.lagged_turn.take()
            == Some((self.session_id, self.job_seq, self.state.transcript_epoch));
        let Some(id) = outcome.final_message_id else {
            return;
        };
        if outcome.session_id != self.session_id
            || self.state.session_id != Some(self.session_id)
            || self.state.workspace_root != self.runtime.workspace_root
            || self.state.worker_parent.is_some()
        {
            return;
        }
        // A dropped delta can leave a hole even when StepFinished and its
        // usage made it through. Verify the owner and read the exact durable
        // message, never the newest text from a different turn or tab.
        let repair =
            lagged && outcome.reason == TurnStopReason::Completed && self.can_repair_replay();
        if !repair && self.state.usage.has_report(id) {
            return;
        }
        if let Ok(recent) = self
            .runtime
            .repository
            .load_replay_messages(self.session_id, 1)
        {
            if let Some(message) = recent
                .iter()
                .find(|row| row.id == id && row.role == Role::Assistant)
            {
                if repair {
                    self.state
                        .repair_lagged_text(message, outcome.final_text.as_deref());
                }
                self.state.restore_usage(message);
                return;
            }
        }
        if !self.state.usage.has_report(id) {
            self.state.usage.missed();
        }
    }

    fn drain_events(&mut self) {
        loop {
            match self.events.try_recv() {
                Ok(event) => self.handle_agent_event(event),
                Err(broadcast::error::TryRecvError::Lagged(skipped)) => self.missed_events(skipped),
                Err(broadcast::error::TryRecvError::Closed)
                | Err(broadcast::error::TryRecvError::Empty) => break,
            }
        }
    }

    async fn handle_background(&mut self, message: Background) {
        if matches!(
            &message,
            Background::ShellCompleted { .. } | Background::Turn { .. }
        ) {
            self.observe_shell_review();
            if let Some(reviews) = &mut self.shell_reviews {
                reviews.retire();
            }
        }
        match message {
            Background::Clipboard { id, content } => self.finish_clipboard(id, content),
            Background::TitleSuggestion {
                ticket,
                frame,
                reply,
            } => self.finish_title_suggestion(ticket, &frame, reply.as_deref().map(String::as_str)),
            Background::McpPrompt { ticket, reply } => self.finish_mcp_prompt(ticket, reply),
            Background::Mcp { ticket, outcome } => self.finish_mcp(ticket, *outcome),
            Background::SavedSearch(reply) => self.finish_saved(*reply),
            Background::GatewayModels(reply) => self.finish_gateway(*reply),
            Background::Files { id, result } => self.file_results(id, result),
            Background::SessionControl(request) => request.handle(self),
            Background::GitDiff(reply) => self.finish_git_diff(*reply),
            Background::Rewind(reply) => self.finish_rewind_preview(reply),
            Background::ProjectWorktrees(reply) => {
                Box::pin(self.finish_project_worktrees(*reply)).await
            }
            Background::OlderChats(reply) => self.finish_older_chats(*reply),
            Background::Aside(reply) => self.finish_aside(reply),
            Background::Stats { id, report } => {
                self.state
                    .stats_loaded(&self.runtime, self.session_id, id, report);
            }
            Background::Excerpt { id, update } => self.excerpt_update(id, update),
            Background::Jobs { id, allowed } => {
                self.jobs_update(id, allowed, super::clipboard::send_reviewed)
                    .await
            }
            Background::Media {
                session,
                selection,
                preview,
            } => self.finish_preview(session, selection, preview),
            Background::Animation {
                session,
                selection,
                request,
                result,
            } => {
                self.finish_animation(session, selection, request, result);
            }
            Background::UserShell {
                job_id,
                session,
                kind,
                text,
            } => {
                self.remember_directory(job_id, session, kind);
                self.finish_user_shell(job_id, session, kind, text);
            }
            Background::ShellCompleted { session_id } => {
                if session_id != self.session_id
                    && BackgroundShells::global()
                        .list(session_id)
                        .iter()
                        .any(|job| {
                            job.workspace_root() == self.runtime.workspace_root
                                && job.status().is_finished()
                                && !job.notice_claimed()
                        })
                {
                    self.state.tabs.mark_unread(session_id);
                }
                // T90: debounced completion wake-up. Only the displayed session
                // can auto-resume in the single-session TUI, and only while it
                // is idle; inline bash_wait/bash_kill (or a user turn that
                // started during the debounce) already claimed the notice, so
                // the pending count is the final source of truth. Never retry
                // in a loop: a refused/idle-race attempt simply waits for the
                // next user turn or the next completion.
                if self.quitting
                    || self.state.busy
                    || self.state.user_shell != UserShell::Off
                    || session_id != self.session_id
                {
                    return;
                }
                if self.defers_shell_resume() {
                    if self.pending_shell_resume() {
                        self.deferred_shell = Some(session_id);
                    }
                    return;
                }
                self.deferred_shell = None;
                self.start_auto_resume_turn();
            }
            Background::Turn { job_id, result } => {
                if self.active_job != Some(job_id) {
                    return;
                }
                let restart_cancelled = self.steer_restart.is_some()
                    && self.state.cancelling
                    && self.turn_runner.as_ref().is_some_and(|runner| {
                        runner.config().session_id == self.session_id
                            && runner.is_cancelled()
                            && self.same_tab_route(runner)
                    })
                    && matches!(&result, Ok(done) if done.session_id == self.session_id && done.reason == TurnStopReason::Cancelled);
                let can_continue = !self.quitting
                    && !self.state.cancelling
                    && self.state.pending_secret.is_none()
                    && self.state.pending_question.is_none()
                    && self.subtask.is_none()
                    && self.turn_runner.as_ref().is_some_and(|runner| {
                        runner.config().session_id == self.session_id && !runner.is_cancelled()
                    })
                    && matches!(&result, Ok(outcome) if outcome.reason == TurnStopReason::Completed && outcome.session_id == self.session_id);
                let outcome = self
                    .outcome_turn(job_id)
                    .then(|| match &result {
                        Ok(turn) if turn.session_id != self.session_id => None,
                        Ok(turn) => Some(turn.reason),
                        Err(_) => Some(TurnStopReason::Error),
                    })
                    .flatten();
                let failed = !self.options.mini_scrollback
                    && self.local_turn(job_id)
                    && self.state.prompt_available()
                    && match &result {
                        Ok(turn) => {
                            turn.session_id == self.session_id
                                && turn.reason == TurnStopReason::Error
                        }
                        Err(_) => true,
                    };
                let notify = can_continue && self.bell_turn(job_id);
                self.bells.end_turn();
                self.active_job = None;
                self.state.shell_turn = None;
                self.state.live_tab_job = None;
                self.turn_runner = None;
                self.subtask = None;
                self.turn_children.clear();
                // T101: a finished turn cannot still be waiting on a form; make
                // sure any stale overlay/broker entry is resolved as cancelled.
                self.state.clear_questions();
                self.questions.cancel_all();
                // T111: same for a stale masked secret prompt.
                self.state.clear_secret_requests();
                self.secrets.cancel_all();
                // `TurnFinished` is published before `run_turn` returns; pull
                // any events still queued so the reducer sees them first.
                self.drain_events();
                // Preserve the runner's actual event for stream measurements
                // and Mini. Missing or contradictory events use the existing
                // outcome fallback. No input can interleave with settlement.
                if let Some((steps, reason)) = self
                    .pending_turn
                    .take()
                    .filter(|pending| pending.job == job_id && pending.session == self.session_id)
                    .and_then(|pending| pending.finished)
                {
                    let matches = match &result {
                        Ok(done) => {
                            done.session_id == self.session_id
                                && done.steps == steps
                                && done.reason == reason
                        }
                        Err(_) => reason == TurnStopReason::Error,
                    };
                    if matches {
                        if let Err(error) = &result {
                            let message = failure_detail(error);
                            // Lag may drop the diagnostic while preserving
                            // TurnFinished. Restore that precise failure
                            // before its summary, even after another notice.
                            if !self.state.failure_matches(&message) {
                                self.state.apply_event(&AgentEvent::Error {
                                    session_id: Some(self.session_id),
                                    message,
                                    fatal: true,
                                });
                            }
                        }
                        self.state.apply_event(&AgentEvent::TurnFinished {
                            session_id: self.session_id,
                            steps,
                            reason,
                        });
                    }
                }
                if let Some(message) = self.state.followups.settle_direct(
                    &self.runtime.repository,
                    self.session_id,
                    job_id,
                ) {
                    if self.steer_restart.is_none() {
                        self.state.push_notice(NoticeKind::Warning, message);
                    }
                }
                if let Some(warning) = self.state.followups.settle_steer(
                    &self.runtime.repository,
                    self.session_id,
                    job_id,
                ) {
                    self.state.push_notice(NoticeKind::Warning, warning);
                }
                self.state.retire_changed_queue();
                if matches!(&self.state.overlay,Overlay::Queue(menu) if menu.review.is_some()) {
                    self.state.reject_queue_steer(super::queue::STALE);
                }
                // The mailbox can deliver the finished turn before the last
                // accepted PermissionResolved event. Use the drained state,
                // while retaining the pre-finish cancellation checks above.
                let can_continue = can_continue
                    && self.state.pending_permission.is_none()
                    && self.state.permission_backlog.is_empty();
                self.state.debug.finish();
                let denied =
                    self.runtime.permission_tracker.is_denied() && !self.denied_at_turn_start;
                self.settle_interruption(job_id, result.as_ref().ok().filter(|_| !denied));
                if failed && !denied && matches!(&result, Err(AgentError::Provider(_))) {
                    self.retain_failed_prompt(job_id);
                }
                self.settle_live_prompt(
                    job_id,
                    result.as_ref().ok().filter(|_| can_continue && !denied),
                );
                match result {
                    Ok(outcome) => {
                        self.recover_usage(&outcome);
                        self.state.last_exit_code = exit_code_for(&outcome, denied);
                        if !self.state.turn_finished_seen {
                            self.state.finish_turn_from_outcome(&outcome);
                        }
                        self.state.finish_mini_turn(job_id, Some(&outcome));
                        if outcome.reason == TurnStopReason::Cancelled || self.runner.is_cancelled()
                        {
                            // The cancellation token is spent; rebuild the runner
                            // so the next prompt can run.
                            self.rebuild_runner();
                        }
                    }
                    Err(error) => {
                        self.state.last_exit_code = EXIT_ERROR;
                        if !self.state.turn_finished_seen {
                            self.state.finish_turn_with_error(&failure_detail(&error));
                        }
                        self.state.finish_mini_turn(job_id, None);
                        self.rebuild_runner();
                    }
                }
                let previous = self.finish_submission(job_id);
                if failed
                    && !denied
                    && self.state.last_stop == Some(TurnStopReason::Error)
                    && self.state.last_exit_code == EXIT_ERROR
                {
                    self.record_failure();
                }
                self.refresh_turn_diff();
                self.finish_goal(job_id);
                self.state
                    .finish_aside_turn(job_id, can_continue && !denied);
                if let Some(proposal) = self.proposed_move.take() {
                    if can_continue
                        && !denied
                        && self.state.last_exit_code == 0
                        && self.state.last_stop == Some(TurnStopReason::Completed)
                        && self.state.queued().is_none()
                        && self.handoff_wait.is_none()
                        && !proposal.offer(self, job_id).await
                    {
                        self.state.push_notice(NoticeKind::Warning,
                            "Could not review the proposed move. Your chat stayed here. Use /move when ready.");
                    }
                }
                if let Some(waiter) = self.handoff_wait.take() {
                    if can_continue && !denied && self.state.queued().is_none() {
                        waiter.complete(self, job_id);
                    }
                }
                // Recheck the source after the turn, before dispatching any
                // queued prompt. Other clients can delete this session.
                let eligible = can_continue
                    && !denied
                    && self.state.queued().is_some()
                    && self.prompt_owner(self.session_id).is_some_and(|row| {
                        row.mode == self.state.mode
                            && self.runner.mode() == self.state.mode
                            && row.model_id == self.state.model_id
                            && self.state.model_id == self.runtime.model.id
                            && self.active_agent == self.state.active_agent
                            && matches!(self.runtime.repository.get_session_agent(self.session_id),
                                Ok(agent) if agent == self.active_agent)
                    });
                let review = eligible
                    .then(|| self.review_followup(job_id, previous))
                    .flatten();
                if let Some(prompt) =
                    self.state
                        .finish_followups(self.session_id, job_id, review.is_some())
                {
                    self.start_submission_after(prompt, TurnSource::Queue, Some(job_id), review);
                } else if notify
                    && !denied
                    && self.state.last_exit_code == 0
                    && self.state.last_stop == Some(TurnStopReason::Completed)
                {
                    self.bells.finished = Some((self.session_id, job_id));
                }
                if !denied
                    && self.active_job.is_none()
                    && self.state.queued().is_none()
                    && outcome == self.state.last_stop
                {
                    use super::tabs::TerminalResult;
                    let result = match (outcome, self.state.last_exit_code) {
                        (Some(TurnStopReason::Completed), 0) if can_continue => {
                            Some(TerminalResult::Done)
                        }
                        (Some(TurnStopReason::Error), EXIT_ERROR) => Some(TerminalResult::Error),
                        _ => None,
                    };
                    self.bells.result = result.map(|value| (self.session_id, job_id, value));
                }
                self.finish_steer_restart(job_id, restart_cancelled && !denied);
            }
            Background::Compact { job_id, result } => {
                if self.active_job != Some(job_id) {
                    return;
                }
                self.active_job = None;
                self.state.shell_turn = None;
                self.state.live_tab_job = None;
                self.turn_runner = None;
                self.turn_children.clear();
                self.state.clear_questions();
                self.questions.cancel_all();
                self.state.clear_secret_requests();
                self.secrets.cancel_all();
                let mark = self.state.transcript.len();
                self.drain_events();
                self.state.debug.finish();
                self.state.busy = false;
                self.state.cancelling = false;
                let cancelled = self.runner.is_cancelled();
                if let Some(redo) = self.compaction_redo.take() {
                    if redo.stale.load(Ordering::Acquire) {
                        self.restore_turn_redo(redo.reserved);
                    }
                }
                match result {
                    Ok(Some(summary)) => {
                        // The durable result can arrive even if the event
                        // was dropped. Never add a second summary block.
                        if !cancelled {
                            self.recover_compaction(summary);
                        }
                    }
                    Ok(None) => self
                        .state
                        .push_notice(NoticeKind::Info, "Nothing to compact yet"),
                    Err(error) => {
                        if cancelled || error.to_string().contains("cancelled") {
                            self.state
                                .push_notice(NoticeKind::Warning, "Compaction cancelled");
                        } else if !self.state.has_error_notice_since(mark) {
                            self.state.push_notice(
                                NoticeKind::Error,
                                format!("Compaction failed: {error}"),
                            );
                        }
                    }
                }
                if cancelled && self.directory_owner() {
                    if let Some(row) = self.prompt_owner(self.session_id) {
                        self.refresh_reviewed_runner(&row);
                    }
                }
            }
            Background::Subtask(outcome) => {
                let SubtaskOutcome {
                    job_id,
                    parent_id,
                    child_id,
                    call_id,
                    agent,
                    model_id,
                    prompt,
                    result,
                } = *outcome;
                // Persist the outcome even when the user switched sessions
                // during cancellation. Snapshots already point to this call.
                let (output, is_error, stop) = match result {
                    Ok(outcome) => match outcome.reason {
                        TurnStopReason::Completed => match outcome.final_text {
                            Some(text) if !text.trim().is_empty() => {
                                (text, false, TurnStopReason::Completed)
                            }
                            _ => (
                                "The subtask finished without a final answer.".to_owned(),
                                true,
                                TurnStopReason::Error,
                            ),
                        },
                        TurnStopReason::Cancelled => (
                            "The subtask was cancelled.".to_owned(),
                            true,
                            TurnStopReason::Cancelled,
                        ),
                        TurnStopReason::MaxSteps => (
                            "The subtask did not finish within its step budget.".to_owned(),
                            true,
                            TurnStopReason::MaxSteps,
                        ),
                        TurnStopReason::Error => (
                            "The subtask ended with an error.".to_owned(),
                            true,
                            TurnStopReason::Error,
                        ),
                    },
                    Err(error) => (
                        format!("The subtask failed: {error}"),
                        true,
                        TurnStopReason::Error,
                    ),
                };
                let (output, truncated) = truncate_subtask_result(output);
                persist_subtask_result(
                    &self.runtime.repository,
                    SubtaskRecord {
                        parent_id,
                        call_id: &call_id,
                        child_id,
                        agent: &agent,
                        model_id: &model_id,
                        prompt: &prompt,
                        output: &output,
                        is_error,
                        cancelled: stop == TurnStopReason::Cancelled,
                        truncated,
                    },
                );
                if self.active_job != Some(job_id) {
                    return;
                }
                self.active_job = None;
                self.state.shell_turn = None;
                self.state.live_tab_job = None;
                self.turn_runner = None;
                self.subtask = None;
                self.turn_children.clear();
                self.state.clear_questions();
                self.questions.cancel_all();
                self.state.clear_secret_requests();
                self.secrets.cancel_all();
                // Pull any queued events first: this clears a child permission
                // modal that was resolved as the turn wound down and lets the
                // parent session events settle before the card completes.
                self.drain_events();
                self.state.debug.finish();
                self.state
                    .finish_subtask(&call_id, &output, is_error, truncated, stop);
            }
        }
    }
}

pub(in crate::tui) fn load_replay(
    repo: &SqliteRepository,
    session: &SessionRecord,
    limit: Option<usize>,
) -> Result<Vec<Message>, StorageError> {
    match limit {
        Some(limit) if session.parent_id.is_none() => repo.load_replay_messages(session.id, limit),
        _ => repo.load_messages(session.id),
    }
}

#[cfg(test)]
mod tests {
    use futures::StreamExt;

    mod active_admission;
    mod active_compaction;
    mod active_directory;
    mod active_recall;
    mod active_rename;
    mod agent_picker;
    mod altgr;
    mod approvals;
    mod aside;
    mod attachment_marks;
    mod attachment_navigation;
    mod attention;
    mod background_pointer;
    mod bookmarks;
    mod buffered;
    mod clipboard_image;
    mod clipboard_text;
    mod completion_choices;
    mod credentials;
    mod debug;
    mod default_agent;
    mod diagnostics;
    mod diff;
    mod diff_committed;
    mod diff_image;
    mod directory_owner;
    mod display;
    mod editor_context;
    mod excerpt;
    mod exit;
    mod export;
    mod failure;
    mod fast_mode;
    mod favorites;
    mod file_pointer;
    mod file_search;
    mod folded_prompts;
    mod fork_picker;
    mod git_diff;
    mod goal;
    mod history_load;
    mod init;
    mod jobs;
    mod keymap;
    mod lineage;
    mod live_replay;
    mod live_turns;
    mod mcp;
    mod mcp_forms;
    mod mcp_prompt;
    mod media;
    mod model_effort;
    mod model_gateway;
    mod move_session;
    mod new_location;
    mod new_worktree;
    mod open_chat;
    mod palette;
    mod paste_pointer;
    mod permission_choices;
    mod permission_feedback;
    mod permission_pointer;
    mod permission_view;
    mod pins;
    mod queue;
    mod recall;
    mod recent_models;
    mod recording;
    mod review;
    mod saved_drafts;
    mod saved_search;
    mod scrollbar;
    mod selection;
    mod session_control;
    mod session_delete;
    mod session_settings;
    mod sidebar;
    mod skill_menu;
    mod slash_pointer;
    mod stats;
    mod tab_history;
    mod tab_pointer;
    mod tabs;
    mod tabs_persistence;
    mod terminal_commands;
    mod terminals;
    mod timeline_rewind;
    mod todos;
    mod tool_output;
    mod update;
    mod usage;
    mod user_shell;
    mod worker_activity;
    mod workers;
    mod workspace_projects;

    use super::*;
    use std::collections::VecDeque;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    use opencode_core::background_shells::{ShellCompletion, ShellEntry, ShellStatus};
    use opencode_core::mode::AgentMode;
    use opencode_integrations::config::ConfigPaths;
    use opencode_integrations::env_secrets::EnvSecretScope;
    use serde_json::{json, Value};
    use tempfile::TempDir;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    use crate::questions::{PendingQuestion, QuestionAnswerInput};
    use crate::secrets::PendingSecretRequest;
    use crate::tui::state::{ToolStatus, TranscriptEntry};

    fn sse(event: &str, data: Value) -> String {
        format!("event: {event}\ndata: {data}\n\n")
    }

    /// Minimal Anthropic SSE text answer (same frame contract as the desktop
    /// scripted provider; every request gets a valid one-step text turn).
    fn text_sse(text: &str) -> String {
        [
            sse(
                "message_start",
                json!({
                    "type": "message_start",
                    "message": {
                        "id": "msg_tui_test",
                        "type": "message",
                        "role": "assistant",
                        "model": "test-model",
                        "content": [],
                        "stop_reason": null,
                        "stop_sequence": null,
                        "usage": {
                            "input_tokens": 12,
                            "cache_creation_input_tokens": 0,
                            "cache_read_input_tokens": 0,
                            "output_tokens": 1
                        }
                    }
                }),
            ),
            sse(
                "content_block_start",
                json!({
                    "type": "content_block_start",
                    "index": 0,
                    "content_block": {"type": "text", "text": ""}
                }),
            ),
            sse(
                "content_block_delta",
                json!({
                    "type": "content_block_delta",
                    "index": 0,
                    "delta": {"type": "text_delta", "text": text}
                }),
            ),
            sse(
                "content_block_stop",
                json!({"type": "content_block_stop", "index": 0}),
            ),
            sse(
                "message_delta",
                json!({
                    "type": "message_delta",
                    "delta": {"stop_reason": "end_turn", "stop_sequence": null},
                    "usage": {"output_tokens": 5}
                }),
            ),
            sse("message_stop", json!({"type": "message_stop"})),
        ]
        .concat()
    }

    /// Loopback Anthropic-compatible provider for TUI auto-resume tests. Title
    /// requests are answered immediately with a mock title and excluded from
    /// [`Self::turn_requests`].
    struct MockAnthropic {
        base_url: String,
        requests: Arc<Mutex<Vec<String>>>,
        /// T98: scripted non-title responses consumed in order; empty falls
        /// back to a plain "TUI auto response" text turn.
        responses: Arc<Mutex<VecDeque<String>>>,
        task: tokio::task::JoinHandle<()>,
    }

    impl MockAnthropic {
        async fn start() -> Self {
            Self::start_scripted(Vec::new()).await
        }

        async fn start_scripted(responses: Vec<String>) -> Self {
            Self::start_with_gate(responses, None).await
        }

        /// Hold only the first non-title response until its test releases it.
        /// Other tabs can make independent requests in the meantime.
        async fn start_with_gate(
            responses: Vec<String>,
            gate: Option<(
                tokio::sync::oneshot::Sender<()>,
                tokio::sync::oneshot::Receiver<()>,
            )>,
        ) -> Self {
            Self::scripted_mock(responses, gate, false).await
        }

        async fn scripted_mock(
            responses: Vec<String>,
            gate: Option<(
                tokio::sync::oneshot::Sender<()>,
                tokio::sync::oneshot::Receiver<()>,
            )>,
            script_titles: bool,
        ) -> Self {
            Self::scripted_stream(responses, gate, script_titles, None).await
        }

        /// Deliver a valid SSE prefix before waiting for the test's signal.
        /// This exercises cancellation after the runner consumed real events.
        async fn scripted_stream(
            responses: Vec<String>,
            gate: Option<(
                tokio::sync::oneshot::Sender<()>,
                tokio::sync::oneshot::Receiver<()>,
            )>,
            script_titles: bool,
            pause: Option<(usize, tokio::sync::oneshot::Receiver<()>)>,
        ) -> Self {
            let pause = Arc::new(Mutex::new(pause));
            let gate = Arc::new(Mutex::new(gate));
            let listener = TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind mock provider");
            let address = listener.local_addr().expect("mock provider address");
            let requests = Arc::new(Mutex::new(Vec::new()));
            let responses = Arc::new(Mutex::new(VecDeque::from(responses)));
            let recorded = Arc::clone(&requests);
            let scripted = Arc::clone(&responses);
            let task = tokio::spawn(async move {
                loop {
                    let Ok((mut stream, _)) = listener.accept().await else {
                        break;
                    };
                    let recorded = Arc::clone(&recorded);
                    let scripted = Arc::clone(&scripted);
                    let gate = Arc::clone(&gate);
                    let pause = Arc::clone(&pause);
                    tokio::spawn(async move {
                        let mut buffer: Vec<u8> = Vec::new();
                        let mut scratch = [0u8; 4096];
                        let body_start = loop {
                            if let Some(position) =
                                buffer.windows(4).position(|window| window == b"\r\n\r\n")
                            {
                                break position + 4;
                            }
                            if buffer.len() > 512 * 1024 {
                                return;
                            }
                            let Ok(read) = stream.read(&mut scratch).await else {
                                return;
                            };
                            if read == 0 {
                                return;
                            }
                            buffer.extend_from_slice(&scratch[..read]);
                        };
                        let head = String::from_utf8_lossy(&buffer[..body_start]).into_owned();
                        let content_length: usize = head
                            .lines()
                            .find_map(|line| {
                                let (name, value) = line.split_once(':')?;
                                if name.eq_ignore_ascii_case("content-length") {
                                    value.trim().parse().ok()
                                } else {
                                    None
                                }
                            })
                            .unwrap_or(0);
                        let mut body = buffer[body_start..].to_vec();
                        while body.len() < content_length {
                            let Ok(read) = stream.read(&mut scratch).await else {
                                return;
                            };
                            if read == 0 {
                                break;
                            }
                            body.extend_from_slice(&scratch[..read]);
                        }
                        body.truncate(content_length);
                        let body = String::from_utf8_lossy(&body).into_owned();
                        if let Ok(mut guard) = recorded.lock() {
                            guard.push(body.clone());
                        }
                        let is_title = body.contains("You create short titles");
                        let payload = if is_title && !script_titles {
                            text_sse("Mock TUI title")
                        } else if script_titles && !is_title {
                            text_sse("TUI auto response")
                        } else {
                            let hold = gate.lock().unwrap().take();
                            let response = scripted
                                .lock()
                                .ok()
                                .and_then(|mut queue| queue.pop_front())
                                .unwrap_or_else(|| text_sse("TUI auto response"));
                            if let Some((arrived, release)) = hold {
                                let _ = arrived.send(());
                                let _ = release.await;
                            }
                            response
                        };
                        let head = format!(
                            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                            payload.len()
                        );
                        let _ = stream.write_all(head.as_bytes()).await;
                        let split = if is_title {
                            None
                        } else {
                            pause
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner())
                                .take()
                        };
                        let mut payload = payload.as_bytes();
                        if let Some((offset, release)) = split {
                            let (start, rest) = payload.split_at(offset);
                            let _ = stream.write_all(start).await;
                            let _ = stream.flush().await;
                            let _ = release.await;
                            payload = rest;
                        }
                        let _ = stream.write_all(payload).await;
                        let _ = stream.flush().await;
                        let _ = stream.shutdown().await;
                    });
                }
            });
            Self {
                base_url: format!("http://{address}"),
                requests,
                responses,
                task,
            }
        }

        /// Queue one scripted non-title SSE response (T98).
        fn queue(&self, response: String) {
            self.responses
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push_back(response);
        }

        fn turn_requests(&self) -> Vec<String> {
            self.requests
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .iter()
                .filter(|body| !body.contains("You create short titles"))
                .cloned()
                .collect()
        }

        fn shutdown(self) {
            self.task.abort();
        }
    }

    struct TuiFixture {
        _root: TempDir,
        workspace: PathBuf,
        paths: ConfigPaths,
        state_root: PathBuf,
    }

    impl TuiFixture {
        fn new(base_url: &str) -> Self {
            let root = TempDir::new().expect("temp root");
            let workspace = root.path().join("workspace");
            let config_home = root.path().join("config-home");
            let data_home = root.path().join("data-home");
            let state_root = root.path().join("state-home");
            for dir in [&workspace, &config_home, &data_home, &state_root] {
                std::fs::create_dir_all(dir).expect("create temp dir");
            }
            let base = base_url.trim_end_matches('/');
            let models_path = root.path().join("models.toml");
            std::fs::write(
                &models_path,
                format!(
                    "[[providers]]\n\
                     id = \"anthropic\"\n\
                     kind = \"anthropic\"\n\
                     base_url = \"{base}\"\n\
                     api_key_env = \"TRUONGCODE_TUI_AUTO_RESUME_TEST_KEY\"\n\n\
                     [[models]]\n\
                     id = \"test-model\"\n\
                     provider = \"anthropic\"\n\
                     context_window = 200000\n\
                     max_output = 16384\n\
                     input_cost_per_mtok = 1.0\n\
                     output_cost_per_mtok = 2.0\n\n\
                     [[models]]\n\
                     id = \"test-cheap\"\n\
                     provider = \"anthropic\"\n\
                     context_window = 100000\n\
                     max_output = 8192\n\
                     input_cost_per_mtok = 0.5\n\
                     output_cost_per_mtok = 1.0\n"
                ),
            )
            .expect("write models.toml");
            std::fs::write(
                workspace.join("opencode.toml"),
                "default_model = \"test-model\"\n\n\
                 [agents.build]\n\
                 model = \"test-model\"\n\n\
                 [agents.plan]\n\
                 model = \"test-model\"\n\n\
                 [agents.explore]\n\
                 model = \"test-model\"\n",
            )
            .expect("write opencode.toml");
            let paths = ConfigPaths::from_roots(&config_home, &data_home, &workspace)
                .with_model_catalog(&models_path);
            paths
                .auth_store()
                .save_api_key("anthropic", "tui-test-key")
                .expect("seed temp auth");
            Self {
                _root: root,
                workspace,
                paths,
                state_root,
            }
        }

        /// Write one project custom agent (`<workspace>/.opencode/agents`).
        fn write_project_agent(&self, name: &str, content: &str) {
            let directory = self.workspace.join(".opencode").join("agents");
            std::fs::create_dir_all(&directory).expect("create agents dir");
            std::fs::write(directory.join(format!("{name}.md")), content)
                .expect("write project agent");
        }

        /// Write one project custom command (`<workspace>/.opencode/commands`).
        fn write_command(&self, name: &str, content: &str) {
            let directory = self.workspace.join(".opencode").join("commands");
            std::fs::create_dir_all(&directory).expect("create commands dir");
            std::fs::write(directory.join(format!("{name}.md")), content)
                .expect("write project command");
        }

        /// Write the global config (permissions, auto_resume, ...).
        fn write_global_config(&self, content: &str) {
            let path = &self.paths.global_config;
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).expect("create global config dir");
            }
            std::fs::write(path, content).expect("write global config");
        }

        fn write_workspace_file(&self, relative: &str, content: &str) {
            let path = self.workspace.join(relative);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).expect("create workspace file parent");
            }
            std::fs::write(path, content).expect("write workspace file");
        }

        fn read_workspace_file(&self, relative: &str) -> String {
            std::fs::read_to_string(self.workspace.join(relative)).expect("read workspace file")
        }

        fn agent_path(&self, name: &str) -> PathBuf {
            self.workspace
                .join(".opencode")
                .join("agents")
                .join(format!("{name}.md"))
        }

        fn options(&self) -> TuiOptions {
            TuiOptions::new(&self.workspace)
                .with_mode(AgentMode::Build)
                .with_paths(self.paths.clone())
                .with_state_root(&self.state_root)
        }
    }

    async fn test_host(fixture: &TuiFixture) -> Host {
        let runtime = Runtime::build(fixture.options().runtime_options())
            .await
            .expect("build TUI runtime");
        Host::new(runtime, fixture.options()).expect("build TUI host")
    }

    async fn workspace_shortcut(host: &mut Host, letter: char) {
        host_key(host, KeyCode::Char('x'), KeyModifiers::CONTROL).await;
        host_key_plain(host, KeyCode::Char(letter)).await;
    }

    fn paint_workspace_selection(host: &mut Host) {
        let screen = fork_picker::draw(host, 120, 30);
        let Overlay::Workspaces(menu) = &host.state.overlay else {
            panic!("expected a folder picker, got {screen}")
        };
        assert!(menu.visible_folder.is_some(), "{screen}");
        assert_eq!(menu.visible_folder.as_deref(), menu.selection());
    }

    fn second_workspace(fixture: &TuiFixture) -> PathBuf {
        let path = fixture._root.path().join("second project");
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("opencode.toml"),
            "default_model = \"test-cheap\"\n[agents.build]\nmodel = \"test-cheap\"\n[worktree]\nstartup = \"echo never > startup-ran\"\n[mcp.servers.untrusted]\ncommand = \"project-command-must-not-run\"\n").unwrap();
        std::fs::write(path.join("AGENTS.md"), "Second project rules").unwrap();
        crate::runtime::canonicalize_workspace(&path).unwrap()
    }

    #[tokio::test]
    async fn explicit_auto_keeps_denials_and_is_cleared_by_a_workspace_switch() {
        use opencode_core::permission::engine::PermissionMode;
        use opencode_core::permission::{PermissionAction, PermissionDecision, PermissionRequest};
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let target = second_workspace(&fixture);
        fixture.write_global_config("[permissions]\nedit = \"deny\"\nshell = \"ask\"\n");
        let mut options = fixture.options();
        options.auto_approve = true;
        let runtime = Runtime::build(options.runtime_options()).await.unwrap();
        let mut host = Host::new(runtime, options).unwrap();
        assert!(host.state.auto_approve);
        assert!(rendered_screen(&host.state).contains(" AUTO "));
        assert_eq!(
            host.runtime.permission_engine.mode(),
            PermissionMode::AutoApprove
        );
        for (action, decision) in [
            (PermissionAction::Shell, PermissionDecision::Allow),
            (PermissionAction::Edit, PermissionDecision::Deny),
        ] {
            let result = host
                .runtime
                .permission_requester
                .request(PermissionRequest {
                    id: Uuid::new_v4(),
                    session_id: host.session_id,
                    action,
                    target: "example".into(),
                    description: None,
                })
                .await
                .unwrap();
            assert_eq!(result, decision);
        }
        submit_draft(&mut host, "/reload").await;
        assert_eq!(
            host.runtime.permission_engine.mode(),
            PermissionMode::AutoApprove
        );
        host.switch_model("test-cheap".into(), true).await;
        assert_eq!(
            host.runtime.permission_engine.mode(),
            PermissionMode::AutoApprove
        );
        submit_draft(&mut host, "/open ../second project").await;
        paint_workspace_selection(&mut host);
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(host.runtime.workspace_root, target);
        assert!(!host.state.auto_approve);
        assert!(!host.options.auto_approve);
        assert_eq!(
            host.runtime.permission_engine.mode(),
            PermissionMode::Interactive
        );
        assert!(!rendered_screen(&host.state).contains(" AUTO "));
        assert!(provider.turn_requests().is_empty());
        assert!(!target.join("startup-ran").exists());
        host.runtime.shutdown().await;
        provider.shutdown();
    }

    #[tokio::test]
    async fn workspace_picker_restores_project_inputs_and_chats_without_crossing_boundaries() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let target = second_workspace(&fixture);
        let directory = std::env::current_dir().unwrap();
        let mut host = test_host(&fixture).await;
        let source = host.session_id;
        let root = host.runtime.workspace_root.clone();
        let repo = host.runtime.repository.clone();
        host.rename_session(source, "First chat".into());
        let chat = || NewSession::new(opencode_core::normalize_path(&target), "test-cheap");
        let recent = repo
            .create_session(
                &chat()
                    .with_title("Second existing chat")
                    .with_mode(AgentMode::Plan),
            )
            .unwrap();
        let hidden = repo
            .create_session(&chat().with_title("Archived chat"))
            .unwrap();
        repo.set_session_archived(hidden.id, true).unwrap();
        repo.create_session(
            &chat()
                .with_parent_id(recent.id)
                .with_title("Worker transcript"),
        )
        .unwrap();
        host.state.composer.set_text("saved draft");
        host.state.stash_draft();
        host.state.followups.begin(source, 12, false);
        host.state.composer.set_text("queued draft");
        host.state.queue_draft(source, 12);
        host.state.followups.pause();
        fixture.write_workspace_file("design.pdf", "%PDF-1.7\npayload\n%%EOF");
        submit_draft(&mut host, "/attach design.pdf").await;
        host.state.composer.set_text("draft with cursor");
        host.state.composer.move_left();
        let cursor = host.state.composer.cursor();
        workspace_shortcut(&mut host, 'p').await;
        let screen = rendered_screen(&host.state);
        assert!(
            screen.contains("Recent projects") && screen.contains("Second existing chat"),
            "{screen}"
        );
        assert!(!screen.contains("Archived chat") && !screen.contains("Worker transcript"));
        host.state.handle_paste("seCond project");
        host_key_plain(&mut host, KeyCode::F(5)).await;
        let Overlay::Workspaces(menu) = &host.state.overlay else {
            panic!("workspace picker missing")
        };
        assert_eq!(menu.matches.len(), 1);
        assert_eq!(menu.query, "seCond project");
        assert_eq!(menu.selection().unwrap().target.session, Some(recent.id));
        paint_workspace_selection(&mut host);
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(host.session_id, recent.id);
        assert_eq!(host.state.mode, AgentMode::Plan);
        assert_eq!(host.runner.config().model.id, "test-cheap");
        assert_eq!(host.runtime.workspace_root, target);
        assert_eq!(
            host.runtime.loaded.paths.project_config,
            target.join("opencode.toml")
        );
        assert_eq!(host.runtime.loaded.paths.auth_file, fixture.paths.auth_file);
        assert_eq!(
            host.runtime.loaded.paths.model_catalog,
            fixture.paths.model_catalog
        );
        assert!(host.runtime.loaded.config.mcp_servers.is_empty());
        assert!(host
            .runner
            .config()
            .system_prompt
            .contains("Second project rules"));
        assert!(!target.join("startup-ran").exists());
        assert_eq!(std::env::current_dir().unwrap(), directory);
        assert!(host.state.composer.is_empty() && host.state.composer.history().is_empty());
        assert_eq!(host.state.stash_len(), 0);
        assert!(!host.state.has_files() && host.state.queued().is_none());
        host.state.composer.set_text("second private text");
        workspace_shortcut(&mut host, 'p').await;
        host_type(&mut host, "first chat").await;
        paint_workspace_selection(&mut host);
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(host.session_id, source);
        assert_eq!(host.runtime.workspace_root, root);
        assert_eq!(host.runner.config().model.id, "test-model");
        assert_eq!(host.state.composer.text(), "draft with cursor");
        assert_eq!(host.state.composer.cursor(), cursor);
        assert_eq!(host.state.stash_len(), 1);
        assert_eq!(host.state.queued().unwrap()[0], "queued draft");
        assert!(!host.state.followups.running(source));
        assert_eq!(host.state.file_labels().next(), Some(("PDF", "design.pdf")));
        assert!(!rendered_screen(&host.state).contains("second private text"));
        let repeated = KeyEvent::new_with_kind(
            KeyCode::Enter,
            KeyModifiers::NONE,
            crossterm::event::KeyEventKind::Repeat,
        );
        assert!(host.state.handle_key(repeated, Instant::now()).is_empty());
        assert_eq!(host.state.composer.text(), "draft with cursor");
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn workspace_open_previews_paths_and_rechecks_the_destination_before_enter() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let target = second_workspace(&fixture);
        let mut host = test_host(&fixture).await;
        // Reloading pins this chat's model only. A brand new project still
        // gets its own configured default.
        submit_draft(&mut host, "/reload").await;
        let source = host.session_id;
        let original = Arc::clone(&host.runtime.lsp);
        let repo = host.runtime.repository.clone();
        let command = "/open ../second project";
        submit_draft(&mut host, command).await;
        paint_workspace_selection(&mut host);
        let screen = rendered_screen(&host.state);
        assert!(
            screen.contains("Open folder") && screen.contains("New chat"),
            "{screen}"
        );
        assert_eq!(repo.list_sessions().unwrap().len(), 1);
        assert!(Arc::ptr_eq(&original, &host.runtime.lsp));
        let previous = target.with_file_name("moved");
        std::fs::rename(&target, &previous).unwrap();
        std::fs::create_dir(&target).unwrap();
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(host.session_id, source);
        assert_eq!(repo.list_sessions().unwrap().len(), 1);
        assert!(rendered_screen(&host.state).contains("folder or selected chat changed"));
        std::fs::remove_dir(&target).unwrap();
        std::fs::rename(&previous, &target).unwrap();
        submit_draft(&mut host, command).await;
        paint_workspace_selection(&mut host);
        let created = repo
            .create_session(&NewSession::new(
                opencode_core::normalize_path(&target),
                "test-model",
            ))
            .unwrap();
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(host.session_id, source);
        assert!(Arc::ptr_eq(&original, &host.runtime.lsp));
        repo.delete_session(created.id).unwrap();
        submit_draft(&mut host, command).await;
        paint_workspace_selection(&mut host);
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert_eq!(repo.list_sessions().unwrap().len(), 1);
        submit_draft(&mut host, command).await;
        paint_workspace_selection(&mut host);
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(host.runtime.workspace_root, target);
        assert_eq!(host.runner.config().model.id, "test-cheap");
        assert_eq!(repo.list_sessions().unwrap().len(), 2);
        assert!(!target.join("startup-ran").exists());
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn workspace_actions_refuse_other_sessions_modals_and_live_shells() {
        use crate::tui::workspace::WorkspaceAction;
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let session = host.session_id;
        let old = Arc::clone(&host.runtime.lsp);
        let reload = Effect::Workspace {
            session,
            action: WorkspaceAction::Reload,
        };
        host.state.composer.set_text("private draft");
        host.execute_effect(Effect::Workspace {
            session: Uuid::new_v4(),
            action: WorkspaceAction::Reload,
        })
        .await;
        host.state.open_help();
        host.execute_effect(reload.clone()).await;
        assert!(matches!(host.state.overlay, Overlay::Help));
        host.state.close_overlay();
        host.active_job = Some(10);
        host.execute_effect(reload.clone()).await;
        host.active_job = None;
        host.state.worker_parent = Some(Uuid::new_v4());
        host.execute_effect(reload.clone()).await;
        host.state.worker_parent = None;
        host.state.user_shell = UserShell::Editing;
        host.execute_effect(reload.clone()).await;
        host.state.user_shell = UserShell::Off;
        assert!(Arc::ptr_eq(&old, &host.runtime.lsp));
        let child = saved_session(&host, "worker", Some(session));
        let entry = Arc::new(ShellEntry::new(
            child.id,
            host.runtime.workspace_root.clone(),
            "running job",
            None,
        ));
        let registry = BackgroundShells::global();
        registry.register(Arc::clone(&entry)).unwrap();
        host.execute_effect(reload.clone()).await;
        assert!(Arc::ptr_eq(&old, &host.runtime.lsp));
        assert!(entry.status().is_running() && entry.kill_reason().is_none());
        assert!(rendered_screen(&host.state).contains("background shell is still running"));
        entry.finish(ShellCompletion {
            status: ShellStatus::Exited,
            exit_code: Some(0),
            signal: None,
            completed_at: opencode_core::now_millis().max(entry.started_at() + 1),
        });
        host.execute_effect(reload).await;
        assert!(!Arc::ptr_eq(&old, &host.runtime.lsp));
        assert_eq!(registry.pending_notice_count(child.id), 1);
        assert_eq!(host.state.composer.text(), "private draft");
        registry.remove_finished(child.id);
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn workspace_git_inventory_and_refresh_never_run_setup_or_create_checkouts() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let session = host.session_id;
        assert!(std::process::Command::new("git")
            .current_dir(&fixture.workspace)
            .args(["init", "--quiet", "-b", "main"])
            .status()
            .unwrap()
            .success());
        fixture.write_workspace_file(
            "opencode.toml",
            "[worktree]\nstartup = \"echo unsafe > startup-ran\"\n",
        );
        submit_draft(&mut host, "/worktrees").await;
        let screen = rendered_screen(&host.state);
        assert!(
            screen.contains("Git worktrees")
                && screen.contains("main checkout")
                && screen.contains("[current]"),
            "{screen}"
        );
        host_key_plain(&mut host, KeyCode::Tab).await;
        assert!(rendered_screen(&host.state).contains("Recent projects"));
        host_key_plain(&mut host, KeyCode::Tab).await;
        paint_workspace_selection(&mut host);
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(host.session_id, session);
        assert!(!fixture.workspace.join("startup-ran").exists());
        assert!(!fixture.paths.data_dir.join("worktrees").exists());
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn workspace_reload_retains_explicit_launch_effort_until_a_new_chat() {
        use opencode_core::provider::ReasoningEffort;
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let catalog = fixture.paths.model_catalog.as_ref().unwrap();
        let body = std::fs::read_to_string(catalog).unwrap().replace(
            "max_output = 16384",
            "max_output = 16384\nsupports_thinking = true",
        );
        std::fs::write(catalog, body).unwrap();
        for explicit in [None, Some(ReasoningEffort::Medium)] {
            fixture.write_global_config("reasoning_effort = \"low\"\n");
            let mut runtime = Runtime::build(fixture.options().runtime_options())
                .await
                .unwrap();
            let originals = (
                runtime.reasoning_effort,
                runtime.loaded.config.reasoning_effort,
            );
            runtime.reasoning_effort = explicit;
            runtime.loaded.config.reasoning_effort = explicit;
            let mut host = Host::new(runtime, fixture.options()).unwrap();
            host.remember_launch_variant(originals.0, originals.1);
            fixture.write_global_config("reasoning_effort = \"high\"\n");
            let old = Arc::clone(&host.runtime.lsp);
            submit_draft(&mut host, "/reload").await;
            assert!(!Arc::ptr_eq(&old, &host.runtime.lsp));
            assert_eq!(host.runner.config().reasoning_effort, explicit);
            submit_draft(&mut host, "/new").await;
            assert_eq!(
                host.runner.config().reasoning_effort,
                Some(ReasoningEffort::High)
            );
        }
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn workspace_reload_rebuilds_tools_and_prompts_and_rolls_back_bad_config() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let session = host.session_id;
        host.state.tokens.input_tokens = 444;
        host.state
            .push_notice(NoticeKind::Info, "transient message");
        host.state.composer.set_text("keep this draft");
        host.set_variant(None, false);
        fixture.write_workspace_file("AGENTS.md", "Fresh instructions");
        fixture.write_workspace_file(
            ".opencode/skills/review/SKILL.md",
            "---\nname: review\ndescription: review edits\n---\nLook at changes.",
        );
        fixture.write_workspace_file("refresh.txt", "file menu");
        fixture.write_command(
            "sample",
            "---\ndescription: sample command\n---\nSample template",
        );
        fixture.write_project_agent(
            "reviewer",
            "---\nmode: primary\ndescription: Read changes\n---\nEvaluate the diff.",
        );
        fixture.write_global_config("max_steps_per_turn = 19\nlocal_artifacts = true\n[mcp.servers.trusted]\ntransport = \"stdio\"\ncommand = \"do-not-launch\"\nenabled = false\n");
        workspace_shortcut(&mut host, 'r').await;
        assert_eq!(host.session_id, session);
        assert_eq!(host.state.composer.text(), "keep this draft");
        assert_eq!(host.state.tokens.input_tokens, 444);
        assert!(host.variant_base.is_some());
        assert!(host.state.commands.iter().any(|row| row.name == "sample"));
        assert!(host.state.agents.iter().any(|row| row.id == "reviewer"));
        assert!(host
            .state
            .workspace_files
            .iter()
            .any(|path| path == "refresh.txt"));
        assert_eq!(host.runner.config().max_steps_per_turn, 19);
        assert!(host
            .runner
            .config()
            .system_prompt
            .contains("Fresh instructions"));
        assert!(host.runtime.loaded.skills.contains_key("review"));
        assert!(host
            .runtime
            .loaded
            .config
            .mcp_servers
            .contains_key("trusted"));
        for name in ["skill", "question", "request_secret", "artifact"] {
            assert_eq!(
                host.runner
                    .config()
                    .tools
                    .iter()
                    .filter(|tool| tool.name() == name)
                    .count(),
                1,
                "{name}"
            );
        }
        assert!(rendered_screen(&host.state).contains("transient message"));
        let original = Arc::clone(&host.runtime.lsp);
        fixture.write_global_config("bad = \"private-canary-value\n");
        workspace_shortcut(&mut host, 'r').await;
        assert!(Arc::ptr_eq(&original, &host.runtime.lsp));
        assert_eq!(host.state.composer.text(), "keep this draft");
        let screen = rendered_screen(&host.state);
        assert!(screen.contains("Could not load the workspace"));
        assert!(!screen.contains("private-canary-value") && !screen.contains("tui-test-key"));
        fixture.write_global_config("max_steps_per_turn = 7\n");
        host.state.composer.clear();
        submit_draft(&mut host, "/reload").await;
        assert_eq!(host.runner.config().max_steps_per_turn, 7);
        assert!(!host
            .runner
            .config()
            .tools
            .iter()
            .any(|tool| tool.name() == "artifact"));
        assert_eq!(host.runtime.repository.list_sessions().unwrap().len(), 1);
        assert!(host
            .runtime
            .repository
            .load_messages(session)
            .unwrap()
            .is_empty());
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn launch_restores_history_and_sends_one_prompt_using_the_selected_agent() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_project_agent(
            "coach",
            "---\ndescription: Coach\nmode: primary\n---\nLAUNCH_AGENT_MARKER\n",
        );
        let options = fixture.options();
        let runtime = Runtime::build(options.runtime_options())
            .await
            .expect("build");
        let session = runtime
            .create_session_with_title("Original")
            .expect("session");
        runtime
            .repository
            .append_message(&Message::new(
                session.id,
                Role::User,
                vec![MessagePart::text("INITIAL_USER_MARKER")],
                opencode_core::now_millis(),
            ))
            .expect("initial user");
        runtime
            .repository
            .append_message(&Message::new(
                session.id,
                Role::Assistant,
                vec![MessagePart::text("INITIAL_REPLY_MARKER")],
                opencode_core::now_millis(),
            ))
            .expect("initial reply");
        runtime
            .repository
            .set_session_agent(session.id, Some("coach"))
            .expect("save agent");
        let saved = runtime
            .repository
            .get_session_agent(session.id)
            .expect("load agent");
        let mut host =
            Host::open(runtime, options, Some(session.clone()), saved).expect("open session");
        assert_eq!(host.session_id, session.id);
        assert_eq!(host.state.session_title, "Original");
        assert_eq!(host.state.active_agent_label(), "coach");
        assert_eq!(host.runtime.repository.list_sessions().unwrap().len(), 1);
        assert!(rendered_screen(&host.state).contains("INITIAL_REPLY_MARKER"));
        assert!(provider.turn_requests().is_empty());
        // Command-line text is not a typed '!' key event. A launch must not
        // accidentally opt into the terminal's local shell mode.
        host.submit_initial("! explain this notation").await;
        next_turn(&mut host).await;
        let requests = provider.turn_requests();
        assert_eq!(requests.len(), 1);
        for marker in [
            "INITIAL_USER_MARKER",
            "INITIAL_REPLY_MARKER",
            "LAUNCH_AGENT_MARKER",
            "! explain this notation",
        ] {
            assert!(requests[0].contains(marker), "missing {marker}");
        }
        assert_eq!(host.runtime.repository.list_sessions().unwrap().len(), 1);
        provider.shutdown();
    }

    #[tokio::test]
    async fn window_title_review_handles_blank_and_renamed_chats_and_refuses_new_protection() {
        let fixture = TuiFixture::new("http://127.0.0.1:1");
        let mut host = test_host(&fixture).await;
        let id = host.session_id;
        host.state.view.terminal_title = true;
        assert!(host.window_session_title().is_none());
        host.options.show_chat_title = true;
        assert_eq!(
            host.window_session_title().as_deref(),
            Some("TruongCode - New session")
        );
        let repo = host.runtime.repository.clone();
        let row = repo.get_session(id).unwrap().unwrap();
        let history = [
            Message::text(id, Role::User, "Review my parser", row.created_at + 1),
            Message::text(id, Role::Assistant, "Looks good", row.created_at + 2),
        ];
        for message in &history {
            repo.append_message(message).unwrap();
        }
        host.state.begin_session(&row, &history);
        host.rename_session(id, "Review my parser".into());
        assert!(host.window_session_title().is_none());
        host.rename_session(id, "Parsing comments".into());
        assert_eq!(
            host.window_session_title().as_deref(),
            Some("TruongCode - Parsing comments")
        );
        host.state.mini_replay = Some(2);
        assert!(host.window_session_title().is_none());
        host.state.mini_replay = None;
        host.secret_store
            .set(
                &host.runtime.workspace_root,
                "TITLE_TEST",
                "Parsing comments",
                EnvSecretScope::Project,
            )
            .unwrap();
        assert!(host.window_session_title().is_none());
        host.rename_session(id, "Token ownership".into());
        // Sensitive labels never become a public window title, even if
        // they are distinct from the newly saved secret.
        assert!(host.window_session_title().is_none());
        host.rename_session(id, "Parsing imports".into());
        assert_eq!(
            host.window_session_title().as_deref(),
            Some("TruongCode - Parsing imports")
        );
        repo.update_session_title(id, "Remote rename").unwrap();
        assert!(host.window_session_title().is_none());
        host.runtime.shutdown().await;
    }

    #[tokio::test]
    async fn first_resume_prompt_requires_a_complete_visible_reply_and_the_saved_request() {
        let fixture = TuiFixture::new("http://127.0.0.1:1");
        let mut host = test_host(&fixture).await;
        let id = host.session_id;
        let repo = host.runtime.repository.clone();
        let row = repo.get_session(id).unwrap().unwrap();
        let mut history = [
            Message::text(id, Role::User, "Review this change", row.created_at + 1),
            Message::text(id, Role::Assistant, "Ready to review", row.created_at + 2),
        ];
        let guard = host.copy_guard().unwrap();
        let review = (row.clone(), guard);
        assert!(host.first_resume_prompt(&review).is_none());
        for message in &history {
            repo.append_message(message).unwrap();
        }
        host.state.begin_session(&row, &history[..1]);
        assert!(host.first_resume_prompt(&review).is_none());
        host.state.begin_session(&row, &history);
        assert_eq!(
            host.first_resume_prompt(&review),
            Some("Review this change")
        );
        host.state.busy = true;
        assert!(host.first_resume_prompt(&review).is_none());
        host.state.busy = false;
        host.state.mini_replay = Some(history.len());
        assert!(host.first_resume_prompt(&review).is_none());
        host.state.mini_replay = None;
        history[0].parts = vec![MessagePart::text("A different visible request")];
        host.state.begin_session(&row, &history);
        assert!(host.first_resume_prompt(&review).is_none());
        host.runtime.shutdown().await;
    }

    #[tokio::test]
    async fn mini_splash_rechecks_the_owner_and_protected_values_before_public_output() {
        let fixture = TuiFixture::new("http://127.0.0.1:1");
        let mut host = test_host(&fixture).await;
        assert!(host.splash_review().is_none());
        host.options.mini_replay = Some(10);
        host.state.mini_replay = Some(10);
        host.options.mini_splash = true;
        assert!(host.splash_review().is_none());
        host.options.mini_scrollback = true;
        let review = host.splash_review().unwrap();
        assert!(host.splash_current(&review));
        host.state.worker_parent = Some(Uuid::new_v4());
        assert!(host.splash_review().is_none());
        host.state.worker_parent = None;
        host.state.busy = true;
        assert!(host.splash_review().is_none());
        host.state.busy = false;
        host.secret_store
            .set(
                &host.runtime.workspace_root,
                "SPLASH_TEST",
                "protected-later",
                EnvSecretScope::Project,
            )
            .unwrap();
        assert!(!host.splash_current(&review));
        let after = host.splash_review().unwrap();
        assert!(host.splash_current(&after));
        host.state.workspace_root = fixture.state_root.clone();
        assert!(host.splash_review().is_none());
        assert!(!host.splash_current(&after));
    }

    #[tokio::test]
    async fn mini_replay_keeps_permissions_and_cancellation_across_resize() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_global_config("[permissions]\nbash = \"ask\"\n");
        let mut options = fixture.options();
        options.mini_replay = Some(0);
        let runtime = Runtime::build(options.runtime_options()).await.unwrap();
        let mut host = Host::new(runtime, options).unwrap();
        submit_draft(&mut host, "!echo denied > marker.txt").await;
        answer_read_prompt(&mut host, "echo denied > marker.txt", 'x').await;
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 14)).unwrap();
        for (width, height) in [(60, 14), (32, 10), (98, 21)] {
            terminal.backend_mut().resize(width, height);
            host.handle_terminal_event(Event::Resize(width, height))
                .await;
            terminal
                .draw(|frame| render::draw(frame, &host.state))
                .unwrap();
            assert!(host.state.pending_permission.is_some());
        }
        assert!(rendered_screen(&host.state).contains("allow once"));
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert!(finish_local_command(&mut host).await.contains("denied"));
        assert!(!fixture.workspace.join("marker.txt").exists());
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn mini_replay_bounds_the_screen_but_preserves_full_provider_context_and_forks() {
        for limit in [0, 1, 2] {
            let provider = MockAnthropic::start().await;
            let fixture = TuiFixture::new(&provider.base_url);
            let mut options = fixture.options();
            options.mini_replay = Some(limit);
            let runtime = Runtime::build(options.runtime_options()).await.unwrap();
            let session = runtime.create_session_with_title("Replayed").unwrap();
            let repo = &runtime.repository;
            for (role, text) in [
                (Role::User, "EARLIER_USER"),
                (Role::Assistant, "EARLIER_REPLY"),
                (Role::User, "RECENT_USER"),
                (Role::Assistant, "RECENT_REPLY"),
            ] {
                let msg = Message::text(session.id, role, text, opencode_core::now_millis());
                repo.append_message(&msg).unwrap();
            }
            let saved = repo.get_session(session.id).unwrap().unwrap();
            let fork = repo.fork_session_copy(&saved, "Copy", None, false).unwrap();
            assert_eq!(repo.load_messages(fork.session.id).unwrap().len(), 4);
            assert_eq!(
                repo.load_replay_messages(saved.id, limit).unwrap().len(),
                limit
            );
            let mut host = Host::open(runtime, options, Some(saved), None).unwrap();
            let screen = rendered_screen(&host.state);
            assert!(screen.contains("mini"));
            assert!(!screen.contains("EARLIER_USER"));
            assert!(!screen.contains("EARLIER_REPLY"));
            assert_eq!(screen.contains("RECENT_USER"), limit == 2);
            assert_eq!(screen.contains("RECENT_REPLY"), limit >= 1);
            assert_eq!(host.state.transcript.len(), limit);
            host.submit_initial("next question").await;
            next_turn(&mut host).await;
            let requests = provider.turn_requests();
            for marker in [
                "EARLIER_USER",
                "EARLIER_REPLY",
                "RECENT_USER",
                "RECENT_REPLY",
                "next question",
            ] {
                assert!(requests[0].contains(marker), "{marker}");
            }
            assert!(rendered_screen(&host.state).contains("next question"));
            provider.shutdown();
        }
    }

    fn rendered_screen(state: &AppState) -> String {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 30)).unwrap();
        terminal.draw(|frame| render::draw(frame, state)).unwrap();
        terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    }

    #[tokio::test]
    async fn incompatible_model_preserves_staged_bytes_history_and_the_editable_prompt() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let path = fixture.paths.model_catalog.as_ref().unwrap();
        let catalog = std::fs::read_to_string(path).unwrap().replace(
            "max_output = 16384",
            "max_output = 16384\ninput_media = { images = [], pdf = \"unsupported\" }",
        );
        std::fs::write(path, catalog).unwrap();
        let mut host = test_host(&fixture).await;
        fixture.write_workspace_file("notes.pdf", "%PDF-1.7\npayload\n%%EOF");
        submit_draft(&mut host, "/attach notes.pdf").await;
        assert!(host.state.has_files());
        let before = host.state.composer.history().to_owned();
        submit_draft(&mut host, "keep the prompt").await;
        assert!(!host.state.busy);
        assert_eq!(host.state.composer.text(), "keep the prompt");
        assert_eq!(host.state.composer.history(), before);
        assert_eq!(host.state.file_labels().next(), Some(("PDF", "notes.pdf")));
        assert!(provider.turn_requests().is_empty());
        assert!(host
            .runtime
            .repository
            .load_messages(host.session_id)
            .unwrap()
            .is_empty());
        std::fs::remove_file(fixture.workspace.join("notes.pdf")).unwrap();
        host.switch_model("test-cheap".into(), true).await;
        assert_eq!(host.state.composer.text(), "keep the prompt");
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
        assert_eq!(provider.turn_requests().len(), 1);
        assert_eq!(host.state.composer.history(), ["keep the prompt"]);
        assert!(!host.state.has_files());
        host.runtime.shutdown().await;
        provider.shutdown();
    }

    #[tokio::test]
    async fn terminal_files_stage_detach_send_in_order_and_restore_markers() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let pdf = "%PDF-1.7\npayload\n%%EOF";
        fixture.write_workspace_file("docs/report one.pdf", pdf);
        fixture.write_workspace_file("remove.pdf", pdf);
        let png = b"\x89PNG\r\n\x1a\n";
        std::fs::write(fixture.workspace.join("image.png"), png).unwrap();
        submit_draft(&mut host, "/attach docs/report one.pdf").await;
        submit_draft(&mut host, "/attach remove.pdf").await;
        submit_draft(&mut host, "/attach image.png").await;
        submit_draft(&mut host, "/detach 2").await;
        assert_eq!(host.state.pending_files.iter().len(), 2);
        assert!(provider.turn_requests().is_empty());
        let screen = rendered_screen(&host.state);
        assert!(
            screen.contains("2 staged")
                && screen.contains("1 report one.pdf")
                && screen.contains("2 image.png"),
            "{screen}"
        );
        assert!(!screen.contains("JVBER") && !screen.contains("iVBOR"));
        assert!(!format!("{:?}", host.state).contains("JVBER"));
        // Sending consumes exactly the staged bytes, even if a file changed.
        fixture.write_workspace_file("docs/report one.pdf", "changed");
        submit_draft(&mut host, "compare these").await;
        assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
        let requests = provider.turn_requests();
        assert_eq!(requests.len(), 1);
        let body = request_json(&requests[0]);
        let blocks = &body["messages"][0]["content"];
        assert_eq!(blocks[0]["text"], "compare these");
        assert_eq!(blocks[1]["type"], "document");
        assert_eq!(
            blocks[1]["source"]["data"],
            opencode_core::encode_base64(pdf.as_bytes())
        );
        assert_eq!(blocks[2]["type"], "image");
        assert_eq!(
            blocks[2]["source"]["data"],
            opencode_core::encode_base64(png)
        );
        assert_eq!(blocks.as_array().unwrap().len(), 3);
        assert_eq!(host.state.composer.history(), ["compare these"]);
        assert!(!host.state.has_files());
        let id = host.session_id;
        host.new_session();
        host.load_session(id).await;
        let screen = rendered_screen(&host.state);
        assert!(
            screen.contains("[PDF: report one.pdf]") && screen.contains("[image: image.png]"),
            "{screen}"
        );
        assert!(!screen.contains("JVBER") && !screen.contains("iVBOR"));
        provider.shutdown();
    }

    #[tokio::test]
    async fn terminal_files_incomplete_pdf_only_prompt_preserves_bytes_locally() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        fixture.write_workspace_file("a b.pdf", "%PDF-1.7");
        submit_draft(&mut host, "/attach \"a b.pdf\"").await;
        assert!(host.state.has_files());
        host.new_session();
        assert!(!host.state.has_files());
        submit_draft(&mut host, "").await;
        assert!(provider.turn_requests().is_empty() && !host.state.busy);
        submit_draft(&mut host, "/attach a b.pdf").await;
        submit_draft(&mut host, "").await;
        assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
        let requests = provider.turn_requests();
        assert_eq!(requests.len(), 1);
        let body = request_json(&requests[0]);
        let blocks = &body["messages"][0]["content"];
        assert_eq!(blocks.as_array().unwrap().len(), 1);
        assert_eq!(blocks[0]["type"], "text");
        assert!(blocks[0]["text"]
            .as_str()
            .unwrap()
            .starts_with("[PDF omitted:"));
        let encoded = opencode_core::encode_base64(b"%PDF-1.7");
        assert!(!requests[0].contains(&encoded));
        assert!(!requests[0].contains("a b.pdf"));
        let rows = host
            .runtime
            .repository
            .load_messages(host.session_id)
            .unwrap();
        assert!(
            matches!(&rows[0].parts[..], [opencode_core::MessagePart::Document { data, .. }] if data == &encoded)
        );
        assert!(host.state.composer.history().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn terminal_files_allow_pdf_only_prompt_and_forget_files_on_switch() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        fixture.write_workspace_file("a b.pdf", "%PDF-1.7");
        submit_draft(&mut host, "/attach \"a b.pdf\"").await;
        assert!(host.state.has_files());
        host.new_session();
        assert!(!host.state.has_files());
        submit_draft(&mut host, "").await;
        assert!(provider.turn_requests().is_empty() && !host.state.busy);
        // The download finishes in the meantime. Reattaching must read the complete file.
        let complete = "%PDF-1.7\npayload\n%%EOF";
        fixture.write_workspace_file("a b.pdf", complete);
        submit_draft(&mut host, "/attach a b.pdf").await;
        submit_draft(&mut host, "").await;
        assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
        let requests = provider.turn_requests();
        assert_eq!(requests.len(), 1);
        let body = request_json(&requests[0]);
        let blocks = &body["messages"][0]["content"];
        assert_eq!(blocks.as_array().unwrap().len(), 1);
        assert_eq!(blocks[0]["type"], "document");
        assert_eq!(
            blocks[0]["source"]["data"],
            opencode_core::encode_base64(complete.as_bytes())
        );
        assert!(host.state.composer.history().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn terminal_files_show_each_index_and_reuse_space_after_removal() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        for index in 1..=8 {
            let name = format!("file-{index}.pdf");
            fixture.write_workspace_file(&name, "%PDF-1.4");
            submit_draft(&mut host, &format!("/attach {name}")).await;
        }
        let screen = rendered_screen(&host.state);
        for index in 1..=8 {
            assert!(
                screen.contains(&format!("{index} file-{index}.pdf")),
                "{screen}"
            );
        }
        submit_draft(&mut host, "/attach file-1.pdf").await;
        assert_eq!(host.state.pending_files.iter().len(), 8);
        assert_eq!(host.state.composer.text(), "/attach file-1.pdf");
        host.state.composer.clear();
        submit_draft(&mut host, "/detach 1").await;
        submit_draft(&mut host, "/attach file-1.pdf").await;
        let screen = rendered_screen(&host.state);
        assert!(screen.contains("1 file-2.pdf") && screen.contains("8 file-1.pdf"));
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn terminal_files_reject_invalid_busy_and_custom_commands_without_sending() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_command(
            "review",
            "---\ndescription: Review\n---\nReview $ARGUMENTS.",
        );
        let mut host = test_host(&fixture).await;
        fixture.write_workspace_file("report.pdf", "%PDF-1.7");
        fixture.write_workspace_file("bad.pdf", "danger");
        submit_draft(&mut host, "/attach report.pdf").await;
        for draft in ["/attach bad.pdf", "/detach 2", "/review docs"] {
            submit_draft(&mut host, draft).await;
            assert_eq!(host.state.pending_files.iter().len(), 1);
            assert_eq!(host.state.composer.text(), draft);
            assert!(!host.state.busy);
            host.state.composer.clear();
        }
        host.state.busy = true;
        submit_draft(&mut host, "/attach report.pdf").await;
        assert_eq!(host.state.pending_files.iter().len(), 1);
        host.state.composer.clear();
        host.state.busy = false;
        submit_draft(&mut host, "/detach all").await;
        assert!(!host.state.has_files());
        assert!(provider.turn_requests().is_empty());
        assert!(host.state.composer.history().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn delegated_read_asks_the_user_and_obeys_both_decisions() {
        for choice in ['y', 'n'] {
            let provider = MockAnthropic::start_scripted(vec![
                tool_use_sse(
                    "delegate",
                    "subagent",
                    &json!({"agent":"explore","prompt":"inspect the notes"}),
                ),
                tool_use_sse("inspect", "read", &json!({"path":"notes.txt"})),
                text_sse("investigation complete"),
                text_sse("done"),
            ])
            .await;
            let fixture = TuiFixture::new(&provider.base_url);
            fixture.write_global_config("[permissions]\nsubagent = \"allow\"\nread = \"ask\"\n");
            fixture.write_workspace_file("notes.txt", "delegated-content-marker");
            let mut host = test_host(&fixture).await;
            submit_draft(&mut host, "delegate this").await;
            tokio::time::timeout(Duration::from_secs(5), async {
                while host.state.pending_permission.is_none() {
                    let event = host.events.recv().await.unwrap();
                    host.handle_agent_event(event);
                }
            })
            .await
            .expect("child read reaches approval dialog");
            let request = &host.state.pending_permission.as_ref().unwrap().request;
            assert!(host.turn_children.contains(&request.session_id));
            assert_ne!(request.session_id, host.session_id);
            assert!(request.target.ends_with("notes.txt"));
            assert_eq!(provider.turn_requests().len(), 2);
            host_key_plain(&mut host, KeyCode::Char(choice)).await;
            assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
            assert!(host.state.pending_permission.is_none());
            let requests = provider.turn_requests();
            assert_eq!(requests.len(), 4);
            assert_eq!(
                requests[2].contains("delegated-content-marker"),
                choice == 'y'
            );
            assert_eq!(requests[2].contains("permission denied"), choice == 'n');
            assert!(!requests[3].contains("delegated-content-marker"));
            provider.shutdown();
        }
    }

    #[tokio::test]
    async fn nested_explore_requires_its_own_delegation_and_read_approvals() {
        use opencode_core::{PermissionAction, PermissionRequest};

        async fn next_request(host: &mut Host) -> PermissionRequest {
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let event = host.events.recv().await.unwrap();
                    let asked = matches!(event, AgentEvent::PermissionRequested { .. });
                    host.handle_agent_event(event);
                    if asked {
                        return host
                            .state
                            .pending_permission
                            .as_ref()
                            .unwrap()
                            .request
                            .clone();
                    }
                }
            })
            .await
            .expect("nested request reaches active prompt")
        }

        for (delegate, read) in [('n', None), ('y', Some('n')), ('y', Some('y'))] {
            let mut script = vec![
                tool_use_sse(
                    "general",
                    "subagent",
                    &json!({"agent":"general","prompt":"review"}),
                ),
                tool_use_sse(
                    "explore",
                    "subagent",
                    &json!({"agent":"explore","prompt":"research"}),
                ),
            ];
            if read.is_some() {
                script.push(tool_use_sse(
                    "inspect",
                    "read",
                    &json!({"path":"notes.txt"}),
                ));
                script.push(text_sse("exploration complete"));
            }
            script.push(text_sse("worker done"));
            script.push(text_sse("done"));
            let provider = MockAnthropic::start_scripted(script).await;
            let fixture = TuiFixture::new(&provider.base_url);
            fixture.write_global_config(
                "[experimental]\nsubagent_depth = 2\n[permissions]\nsubagent = \"ask\"\nread = \"ask\"\n",
            );
            fixture.write_workspace_file("notes.txt", "nested-read-marker");
            let mut host = test_host(&fixture).await;
            // Reopen in Plan, then explicitly resume Build on the same chat.
            submit_draft(&mut host, "/plan").await;
            host.rebuild_runner();
            assert_eq!(host.runner.config().mode, AgentMode::Plan);
            submit_draft(&mut host, "/build").await;
            assert_eq!(host.runner.config().mode, AgentMode::Build);

            submit_draft(&mut host, "delegate this").await;
            let first = next_request(&mut host).await;
            assert_eq!(first.session_id, host.session_id);
            assert_eq!(first.action, PermissionAction::Subagent);
            assert_eq!(first.target, "general: review");
            host_key_plain(&mut host, KeyCode::Char('y')).await;

            let second = next_request(&mut host).await;
            assert_eq!(second.action, PermissionAction::Subagent);
            assert_eq!(second.target, "explore: research");
            assert_ne!(second.session_id, host.session_id);
            assert!(host.turn_children.contains(&second.session_id));
            assert_eq!(provider.turn_requests().len(), 2);
            host_key_plain(&mut host, KeyCode::Char(delegate)).await;
            if let Some(choice) = read {
                let third = next_request(&mut host).await;
                assert_eq!(third.action, PermissionAction::Read);
                assert!(third.target.ends_with("notes.txt"));
                assert!(host.turn_children.contains(&third.session_id));
                let row = host
                    .runtime
                    .repository
                    .get_session(third.session_id)
                    .unwrap()
                    .unwrap();
                assert_eq!(row.parent_id, Some(second.session_id));
                assert_eq!(row.mode, AgentMode::Explore);
                assert_eq!(provider.turn_requests().len(), 3);
                host_key_plain(&mut host, KeyCode::Char(choice)).await;
            }
            assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
            assert!(host.state.pending_permission.is_none());
            let requests = provider.turn_requests();
            assert_eq!(requests.len(), if read.is_some() { 6 } else { 4 });
            assert_eq!(
                requests
                    .iter()
                    .filter(|r| r.contains("nested-read-marker"))
                    .count(),
                usize::from(read == Some('y'))
            );
            let answer_index = if read.is_some() { 3 } else { 2 };
            assert_eq!(
                requests[answer_index].contains("permission denied"),
                read != Some('y')
            );
            assert!(!host.is_current_session_or_child(second.session_id));
            provider.shutdown();
        }
    }

    #[tokio::test]
    async fn named_child_survives_reopening_and_still_asks_before_reading() {
        let provider = MockAnthropic::start_scripted(vec![
            tool_use_sse(
                "start",
                "subagent",
                &json!({"thread":"notes","prompt":"first investigation"}),
            ),
            text_sse("child-context-marker"),
            text_sse("first parent reply"),
            tool_use_sse(
                "follow",
                "subagent",
                &json!({"thread":"notes","resume":true,"prompt":"check the notes"}),
            ),
            tool_use_sse("read_notes", "read", &json!({"path":"notes.txt"})),
            text_sse("second child reply"),
            text_sse("done"),
        ])
        .await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_global_config("[permissions]\nsubagent = \"allow\"\nread = \"ask\"\n");
        fixture.write_workspace_file("notes.txt", "private-note-marker");
        let mut host = test_host(&fixture).await;
        let id = host.session_id;
        host.rename_session(id, "named".into());
        submit_draft(&mut host, "investigate").await;
        assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
        let children = |host: &Host| {
            host.runtime
                .repository
                .list_sessions()
                .unwrap()
                .into_iter()
                .filter(|s| s.parent_id == Some(id))
                .map(|s| s.id)
                .collect::<Vec<_>>()
        };
        let initial = children(&host);
        assert_eq!(initial.len(), 1);
        drop(host);

        let mut host = test_host(&fixture).await;
        host.load_session(id).await;
        assert_eq!(host.session_id, id);
        submit_draft(&mut host, "follow up").await;
        tokio::time::timeout(Duration::from_secs(5), async {
            while host.state.pending_permission.is_none() {
                let event = host.events.recv().await.unwrap();
                host.handle_agent_event(event);
            }
        })
        .await
        .expect("resumed child should reach permission prompt");
        assert_eq!(
            host.state
                .pending_permission
                .as_ref()
                .unwrap()
                .request
                .session_id,
            initial[0]
        );
        assert!(!host.turn_children.contains(&initial[0]));
        assert!(host.is_current_session_or_child(initial[0]));
        host_key_plain(&mut host, KeyCode::Char('y')).await;
        assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
        assert!(!host.is_current_session_or_child(initial[0]));
        assert_eq!(children(&host), initial);
        let requests = provider.turn_requests();
        assert_eq!(requests.len(), 7);
        assert!(requests[4].contains("child-context-marker"));
        assert!(requests[4].contains("first investigation"));
        assert!(requests[5].contains("private-note-marker"));
        assert!(requests[6].contains("second child reply"));
        assert!(!requests[6].contains("private-note-marker"));
        provider.shutdown();
    }

    #[tokio::test]
    async fn abandoned_child_permission_is_denied_without_a_modal() {
        use opencode_core::permission::{PermissionAction, PermissionRequest, PermissionRequester};
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_global_config("[permissions]\nread = \"ask\"\n");
        let mut host = test_host(&fixture).await;
        let child = Uuid::new_v4();
        host.turn_children.insert(child);
        host.new_session();
        let request = PermissionRequest {
            id: Uuid::new_v4(),
            session_id: child,
            action: PermissionAction::Read,
            target: "notes.txt".into(),
            description: None,
        };
        let engine = host.runtime.permission_engine.clone();
        let answer = tokio::spawn(async move { engine.request(request).await });
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let event = host.events.recv().await.unwrap();
                let asked = matches!(event, AgentEvent::PermissionRequested { .. });
                host.handle_agent_event(event);
                if asked {
                    break;
                }
            }
            assert!(host.state.pending_permission.is_none());
            assert_eq!(answer.await.unwrap().unwrap(), PermissionDecision::Deny);
        })
        .await
        .expect("abandoned ask resolved");
        provider.shutdown();
    }

    #[tokio::test]
    async fn runner_sends_contiguous_read_pages_and_can_edit_the_second_page() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_global_config("[permissions]\nread = \"allow\"\nedit = \"allow\"\n");
        let mut host = test_host(&fixture).await;
        fixture.write_workspace_file(
            "source.txt",
            &format!("{}target line\n", "ordinary\n".repeat(225)),
        );
        provider.queue(tool_use_sse("first", "read", &json!({"path":"source.txt"})));
        provider.queue(tool_use_sse(
            "second",
            "read",
            &json!({"path":"source.txt", "offset":200}),
        ));
        provider.queue(tool_use_sse(
            "change",
            "edit",
            &json!({"path":"source.txt", "old_string":"target line", "new_string":"updated line"}),
        ));
        provider.queue(text_sse("done"));
        submit_draft(&mut host, "Locate the target and edit it.").await;
        assert_eq!(
            next_turn(&mut host).await.final_text.as_deref(),
            Some("done")
        );
        let bodies = provider.turn_requests();
        assert_eq!(bodies.len(), 4);
        assert!(bodies[1].contains("199: ordinary"));
        assert!(bodies[1].contains("Continue with offset=200"));
        assert!(!bodies[1].contains("226: target line"));
        assert!(bodies[2].contains("200: ordinary"));
        assert!(bodies[2].contains("226: target line"));
        assert!(!bodies[2].contains("full output saved to"));
        assert_eq!(
            fixture.read_workspace_file("source.txt"),
            format!("{}updated line\n", "ordinary\n".repeat(225))
        );
        provider.shutdown();
    }

    #[tokio::test]
    async fn workspace_reads_inject_guidance_once_and_rediscover_after_compaction() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_global_config("[permissions]\nread = \"allow\"\n");
        fixture.write_workspace_file("pkg/AGENTS.md", "NESTED_GUIDANCE_MARKER");
        fixture.write_workspace_file("pkg/lib.rs", "source");
        let mut host = test_host(&fixture).await;
        host.rename_session(host.session_id, "named".into());
        for step in 0..3 {
            if step == 1 {
                host.rebuild_runner();
            }
            if step == 2 {
                provider.queue(text_sse("earlier work"));
                host.runner.compact_now().await.unwrap().unwrap();
            }
            provider.queue(tool_use_sse(
                &format!("read-{step}"),
                "read",
                &json!({"path":"pkg/lib.rs"}),
            ));
            provider.queue(text_sse("done"));
            submit_draft(&mut host, "Inspect the file.").await;
            next_turn(&mut host).await;
            let calls = provider.turn_requests();
            assert_eq!(
                calls
                    .last()
                    .unwrap()
                    .matches("NESTED_GUIDANCE_MARKER")
                    .count(),
                1
            );
        }
        let messages = host
            .runtime
            .repository
            .load_messages(host.session_id)
            .unwrap();
        assert_eq!(messages.iter().flat_map(|m|&m.parts).filter(|p|
            matches!(p, MessagePart::ToolResult{output,..} if output.contains("NESTED_GUIDANCE_MARKER"))).count(),2);
        provider.shutdown();
    }

    async fn answer_read_prompt(host: &mut Host, target: &str, decision: char) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while host.state.pending_permission.is_none() {
                let event = host.events.recv().await.unwrap();
                host.handle_agent_event(event);
            }
        })
        .await
        .expect("history read must wait for a decision");
        assert_eq!(
            host.state
                .pending_permission
                .as_ref()
                .unwrap()
                .request
                .target,
            target
        );
        host_key_plain(host, KeyCode::Char(decision)).await;
        host.drain_events();
    }

    #[tokio::test]
    async fn history_recall_requires_consent_and_filters_before_provider_replay() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_global_config("[permissions]\nread = \"allow\"\n");
        let mut host = test_host(&fixture).await;
        let secret = "stored-history-secret-123456";
        secret_store_for(&host)
            .set(
                &host.runtime.workspace_root,
                "HISTORY_TOKEN",
                secret,
                EnvSecretScope::Project,
            )
            .unwrap();
        let saved = saved_session(&host, "Earlier research", None);
        saved_session(&host, "alien-child-marker", Some(saved.id));
        let repo = host.runtime.repository.clone();
        let foreign = repo
            .create_session(
                &NewSession::new("/elsewhere", "test-model").with_title("alien-project-marker"),
            )
            .unwrap();
        for (role, part) in [
            (Role::User, MessagePart::text("Identify the parser.")),
            (
                Role::Assistant,
                MessagePart::text(format!("Use NeedleParser. {secret}")),
            ),
            (
                Role::Assistant,
                MessagePart::reasoning("HIDDEN_MARKER", None),
            ),
            (
                Role::Tool,
                MessagePart::tool_result("c", "bash", "RAW_TOOL_MARKER", false, false),
            ),
            (
                Role::User,
                MessagePart::text("<background-result shell_id=abc>RAW_BG_MARKER"),
            ),
            (Role::System, MessagePart::text("SYSTEM_MARKER")),
        ] {
            repo.save_message(&Message::new(saved.id, role, vec![part], 1))
                .unwrap();
        }
        let saved_path = format!("history://{}", saved.id);
        let foreign_path = format!("history://{}", foreign.id);
        provider.queue(tool_use_sse(
            "lookup",
            "read",
            &json!({"path":"history://search","query":"needleparser"}),
        ));
        provider.queue(tool_use_sse(
            "look",
            "read",
            &json!({"path":saved_path,"offset":2,"limit":2}),
        ));
        provider.queue(tool_use_sse(
            "outside",
            "read",
            &json!({"path":foreign_path}),
        ));
        provider.queue(tool_use_sse(
            "list",
            "read",
            &json!({"path":"history://search"}),
        ));
        provider.queue(text_sse("done"));
        submit_draft(&mut host, "Find our earlier research").await;
        for path in [
            "history://search",
            &saved_path,
            &foreign_path,
            "history://search",
        ] {
            answer_read_prompt(&mut host, path, 'y').await;
        }
        next_turn(&mut host).await;
        let requests = provider.turn_requests();
        assert_eq!(requests.len(), 5);
        assert!(requests[1].contains("Use NeedleParser") && requests[1].contains("offset=2"));
        assert!(requests[2].contains("Identify the parser."));
        assert!(requests[3].contains("History is unavailable"));
        for forbidden in [
            secret,
            "HIDDEN_MARKER",
            "SYSTEM_MARKER",
            "RAW_TOOL_MARKER",
            "RAW_BG_MARKER",
            "alien-project-marker",
            "alien-child-marker",
        ] {
            assert!(
                !requests[4].contains(forbidden),
                "history exposed {forbidden}"
            );
        }
        provider.shutdown();
    }

    #[tokio::test]
    async fn history_resume_uses_unicode_columns_and_stops_at_the_last_entry() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_global_config("[permissions]\nread = \"allow\"\n");
        let mut host = test_host(&fixture).await;
        let saved = saved_session(&host, "Long reply", None);
        let body = format!("{}END_OF_REPLY", "🦀".repeat(8500));
        host.runtime
            .repository
            .save_message(&Message::new(
                saved.id,
                Role::Assistant,
                vec![MessagePart::text(body)],
                1,
            ))
            .unwrap();
        let path = format!("history://{}", saved.id);
        provider.queue(tool_use_sse(
            "first",
            "read",
            &json!({"path":path,"limit":1}),
        ));
        provider.queue(text_sse("first page"));
        submit_draft(&mut host, "Recall the long reply").await;
        answer_read_prompt(&mut host, &path, 'y').await;
        next_turn(&mut host).await;
        let requests = provider.turn_requests();
        let page = &requests[1];
        assert!(!page.contains("END_OF_REPLY"));
        let column: usize = page
            .split_once("offset=1 column=")
            .unwrap()
            .1
            .split('.')
            .next()
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(column, page.matches('🦀').count() + 1);
        provider.queue(tool_use_sse(
            "second",
            "read",
            &json!({"path":path,"limit":1,"column":column}),
        ));
        provider.queue(text_sse("finished"));
        submit_draft(&mut host, "Finish reading").await;
        answer_read_prompt(&mut host, &path, 'y').await;
        next_turn(&mut host).await;
        let requests = provider.turn_requests();
        let result = requests.last().unwrap();
        assert!(result.contains("END_OF_REPLY"));
        assert_eq!(result.matches('🦀').count(), 8500);
        assert!(!result.contains("Continue with offset=2"));
        provider.shutdown();
    }

    #[tokio::test]
    async fn history_recall_denial_never_returns_prior_titles() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_global_config("[permissions]\nread = \"allow\"\n");
        let mut host = test_host(&fixture).await;
        saved_session(&host, "do-not-return-marker", None);
        provider.queue(tool_use_sse(
            "lookup",
            "read",
            &json!({"path":"history://search"}),
        ));
        provider.queue(text_sse("done"));
        submit_draft(&mut host, "Find previous work").await;
        answer_read_prompt(&mut host, "history://search", 'n').await;
        next_turn(&mut host).await;
        let result = &provider.turn_requests()[1];
        assert!(result.contains("permission denied"));
        assert!(!result.contains("do-not-return-marker"));
        assert!(host.runtime.permission_tracker.is_denied());
        provider.shutdown();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn long_shell_output_reopens_on_restart_only_in_the_originating_session() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_global_config("[permissions]\nread = \"allow\"\nshell = \"allow\"\n");
        let mut host = test_host(&fixture).await;
        let id = host.session_id;
        host.rename_session(id, "named".into());
        let secret = "hidden-tool-value-123456";
        secret_store_for(&host)
            .set(
                &host.runtime.workspace_root,
                "CACHE_TOKEN",
                secret,
                EnvSecretScope::Project,
            )
            .unwrap();
        let body = (1..=500)
            .map(|i| format!("row-{i} {secret}\n"))
            .collect::<String>();
        fixture.write_workspace_file("logs.txt", &body);
        provider.queue(tool_use_sse(
            "same-call",
            "bash",
            &json!({"command":"cat logs.txt"}),
        ));
        provider.queue(text_sse("done"));
        submit_draft(&mut host, "Read the logs").await;
        next_turn(&mut host).await;
        let (preview, error) = persisted_tool_result(&host, "bash");
        assert!(!error, "{preview}");
        assert!(preview.contains("row-1 ") && preview.contains("row-500 "));
        assert!(!preview.contains("row-260 ") && !preview.contains(secret));
        let handle = preview
            .split_once("output://")
            .unwrap()
            .1
            .split_whitespace()
            .next()
            .unwrap();
        let uuid = Uuid::parse_str(handle).unwrap();
        let cached = host
            .runtime
            .repository
            .cached_output(&host.runtime.workspace_key, id, uuid)
            .unwrap()
            .unwrap();
        assert!(!cached.contains(secret));
        assert!(cached.contains("row-260 "));
        let request = json!({"path":format!("output://{uuid}"),"offset":259,"limit":5});
        drop(host);
        let mut host = test_host(&fixture).await;
        provider.queue(tool_use_sse("other", "read", &request));
        provider.queue(text_sse("done"));
        submit_draft(&mut host, "Inspect the handle").await;
        next_turn(&mut host).await;
        assert!(persisted_tool_result(&host, "read").1);
        host.load_session(id).await;
        provider.queue(tool_use_sse("more", "read", &request));
        provider.queue(text_sse("done"));
        submit_draft(&mut host, "Read the next page").await;
        next_turn(&mut host).await;
        let (page, error) = persisted_tool_result(&host, "read");
        assert!(!error, "{page}");
        assert!(page.contains("row-260 ") && !page.contains(secret));
        assert!(!page.contains("row-270 "));
        assert!(provider
            .turn_requests()
            .last()
            .unwrap()
            .contains("row-260 "));
        provider.shutdown();
    }

    fn saved_session(host: &Host, title: &str, parent: Option<Uuid>) -> SessionRecord {
        let mut new =
            NewSession::new(host.runtime.workspace_key.clone(), "test-model").with_title(title);
        new.parent_id = parent;
        host.runtime
            .repository
            .create_session(&new)
            .expect("create session")
    }

    #[tokio::test]
    async fn session_manager_archive_persists_across_restart_and_refresh_preserves_drafts() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let original = host.session_id;
        let first = saved_session(&host, "archive fixture one", None);
        saved_session(&host, "archive fixture two", None);
        let repo = host.runtime.repository.clone();
        host.state.composer.set_text("unsent draft");
        host.open_sessions();
        host_type(&mut host, "fixture").await;
        if host.state.selected_session_record().unwrap().id != first.id {
            host_key_plain(&mut host, KeyCode::Down).await;
        }
        assert_eq!(host.state.selected_session_record(), Some(&first));
        let screen = rendered_screen(&host.state);
        assert!(
            screen.contains("F3") && screen.contains("archive"),
            "{screen}"
        );
        host_key_plain(&mut host, KeyCode::F(3)).await;
        assert_eq!(host.state.selected_session_record(), Some(&first));
        assert_eq!(host.state.session_overlay_indices().len(), 2);
        assert_eq!(repo.get_session(first.id).unwrap().as_ref(), Some(&first));
        assert_eq!(host.session_id, original);
        assert_eq!(host.state.composer.text(), "unsent draft");
        let screen = rendered_screen(&host.state);
        assert!(
            screen.contains("[archived]") && screen.contains("restore"),
            "{screen}"
        );
        drop(host);

        let mut host = test_host(&fixture).await;
        host.open_sessions();
        host_type(&mut host, "fixture one").await;
        assert_eq!(host.state.selected_session_record(), Some(&first));
        assert!(host.state.session_is_archived(first.id));
        host_key_plain(&mut host, KeyCode::F(3)).await;
        assert_eq!(
            repo.session_archives().unwrap().get(&first.id),
            Some(&false)
        );
        assert!(!rendered_screen(&host.state).contains("[archived]"));
        // An external change should be visible on F5 even while renaming.
        host_key_plain(&mut host, KeyCode::F(2)).await;
        host_type(&mut host, " EDITING").await;
        host_key_plain(&mut host, KeyCode::F(3)).await;
        assert_eq!(
            repo.session_archives().unwrap().get(&first.id),
            Some(&false)
        );
        repo.set_session_archived(first.id, true).unwrap();
        host_key_plain(&mut host, KeyCode::F(5)).await;
        assert!(host.state.session_is_archived(first.id));
        assert!(rendered_screen(&host.state).contains("EDITING"));
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn session_manager_archive_rejects_children_and_outdated_rows() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let parent = saved_session(&host, "parent", None);
        let child = saved_session(&host, "worker", Some(parent.id));
        let repo = host.runtime.repository.clone();
        host.open_sessions();
        host_type(&mut host, "worker").await;
        assert_eq!(host.state.selected_session_record(), Some(&child));
        host_key_plain(&mut host, KeyCode::F(3)).await;
        assert!(rendered_screen(&host.state).contains("Only top-level chats"));
        host.open_sessions();
        host_type(&mut host, "parent").await;
        repo.update_session_title(parent.id, "parent changed")
            .unwrap();
        host_key_plain(&mut host, KeyCode::F(3)).await;
        assert!(rendered_screen(&host.state).contains("Press F5"));
        assert!(repo.session_archives().unwrap().is_empty());
        host_key_plain(&mut host, KeyCode::F(5)).await;
        assert_eq!(
            host.state.selected_session_record().unwrap().title,
            "parent changed"
        );
        repo.move_session_to_workspace(parent.id, "elsewhere")
            .unwrap();
        host_key_plain(&mut host, KeyCode::F(3)).await;
        assert!(rendered_screen(&host.state).contains("Press F5"));
        host_key_plain(&mut host, KeyCode::F(5)).await;
        assert!(host.state.selected_session_record().is_none());
        host_key_plain(&mut host, KeyCode::F(3)).await;
        assert!(repo.session_archives().unwrap().is_empty());
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn session_manager_rename_survives_restart_and_refresh_handles_stale_rows() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let id = host.session_id;
        host_key(&mut host, KeyCode::Char('l'), KeyModifiers::CONTROL).await;
        host_key_plain(&mut host, KeyCode::F(2)).await;
        host_type(&mut host, "  Résumé 界  ").await;
        host_key_plain(&mut host, KeyCode::Enter).await;
        host.handle_agent_event(AgentEvent::SessionUpdated {
            session_id: id,
            title: Some("Late automatic title".into()),
            updated_at: opencode_core::now_millis(),
        });
        assert_eq!(host.state.session_title, "Résumé 界");
        drop(host);
        let mut host = test_host(&fixture).await;
        host.load_session(id).await;
        assert_eq!(host.state.session_title, "Résumé 界");
        let stale = saved_session(&host, "temporary", None);
        host.open_sessions();
        host_type(&mut host, "temporary").await;
        host_key_plain(&mut host, KeyCode::F(2)).await;
        host.runtime.repository.delete_session(stale.id).unwrap();
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(matches!(
            &host.state.overlay,
            Overlay::Sessions {
                action: crate::tui::sessions::SessionAction::Rename { error: Some(_), .. },
                ..
            }
        ));
        host_key_plain(&mut host, KeyCode::F(5)).await;
        assert!(host.state.selected_session_record().is_none());
        assert_eq!(host.session_id, id);
        provider.shutdown();
    }

    #[tokio::test]
    async fn session_manager_rechecks_tree_and_cascades_only_confirmed_idle_history() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_workspace_file("keep.txt", "safe");
        let mut host = test_host(&fixture).await;
        let active = host.session_id;
        let parent = saved_session(&host, "parent", None);
        let child = saved_session(&host, "child", Some(parent.id));
        let repo = host.runtime.repository.clone();
        repo.set_session_agent(child.id, Some("coach")).unwrap();
        repo.save_message(&Message::text(child.id, Role::User, "saved", 1))
            .unwrap();
        host.open_sessions();
        host_type(&mut host, "parent").await;
        host_key_plain(&mut host, KeyCode::Delete).await;
        let grandchild = saved_session(&host, "grandchild", Some(child.id));
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(repo.get_session(parent.id).unwrap().is_some());
        host_key_plain(&mut host, KeyCode::F(5)).await;
        host.state.busy = true;
        host.turn_children.insert(child.id);
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(repo.get_session(child.id).unwrap().is_some());
        host.turn_children.clear();
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(host.session_id, active);
        assert!(host.state.busy);
        for removed in [parent.id, child.id, grandchild.id] {
            assert!(repo.get_session(removed).unwrap().is_none());
        }
        assert!(repo.load_messages(child.id).unwrap().is_empty());
        assert!(repo.get_session_agent(child.id).unwrap().is_none());
        assert_eq!(fixture.read_workspace_file("keep.txt"), "safe");
        assert!(host.state.selected_session_record().is_none());
        provider.shutdown();
    }

    #[tokio::test]
    async fn session_manager_active_delete_restores_workspace_runner_or_starts_fresh() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let first = host.session_id;
        host.rename_session(first, "keep".to_owned());
        host.new_session();
        let second = host.session_id;
        host.rename_session(second, "discard".to_owned());
        let other = host
            .runtime
            .repository
            .create_session(&NewSession::new("/other", "test-model"))
            .unwrap();
        host.load_session(other.id).await;
        assert_eq!(host.session_id, second);
        host.open_sessions();
        assert_eq!(host.state.session_overlay_indices().len(), 2);
        host_type(&mut host, "discard").await;
        let _shell = finish_shell(&host, "finished", false);
        host_key_plain(&mut host, KeyCode::Delete).await;
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(host.session_id, first);
        assert_eq!(host.state.session_title, "keep");
        assert_eq!(BackgroundShells::global().pending_notice_count(second), 0);
        host.open_sessions();
        host_key_plain(&mut host, KeyCode::Delete).await;
        host_key_plain(&mut host, KeyCode::Char('y')).await;
        let fresh = host.session_id;
        assert!(![first, second, other.id].contains(&fresh));
        assert!(host
            .runtime
            .repository
            .get_session(other.id)
            .unwrap()
            .is_some());
        assert_eq!(host.state.session_id, Some(fresh));
        provider.queue(text_sse("still working"));
        submit_draft(&mut host, "after delete").await;
        assert_eq!(
            next_turn(&mut host).await.final_text.as_deref(),
            Some("still working")
        );
        assert!(!host
            .runtime
            .repository
            .load_messages(fresh)
            .unwrap()
            .is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn session_manager_rejects_cross_workspace_cascade_and_rename() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let id = host.session_id;
        let child = host
            .runtime
            .repository
            .create_session(
                &NewSession::new("/other", "test-model")
                    .with_parent_id(id)
                    .with_title("outside"),
            )
            .unwrap();
        host.open_sessions();
        host.rename_session(child.id, "bad".into());
        host_key_plain(&mut host, KeyCode::Delete).await;
        host_key_plain(&mut host, KeyCode::Enter).await;
        let repo = &host.runtime.repository;
        assert_eq!(host.session_id, id);
        assert!(repo.get_session(id).unwrap().is_some());
        assert_eq!(
            repo.get_session(child.id).unwrap().unwrap().title,
            "outside"
        );
        provider.shutdown();
    }

    // --- T98 test helpers --------------------------------------------------

    /// One Anthropic SSE turn that calls a tool (input streamed as one JSON
    /// delta, exactly like the recorded cassettes).
    fn tool_use_sse(call_id: &str, name: &str, input: &Value) -> String {
        [
            sse(
                "message_start",
                json!({
                    "type": "message_start",
                    "message": {
                        "id": "msg_tui_tool_test",
                        "type": "message",
                        "role": "assistant",
                        "model": "test-model",
                        "content": [],
                        "stop_reason": null,
                        "stop_sequence": null,
                        "usage": {
                            "input_tokens": 20,
                            "cache_creation_input_tokens": 0,
                            "cache_read_input_tokens": 0,
                            "output_tokens": 1
                        }
                    }
                }),
            ),
            sse(
                "content_block_start",
                json!({
                    "type": "content_block_start",
                    "index": 0,
                    "content_block": {
                        "type": "tool_use",
                        "id": call_id,
                        "name": name,
                        "input": {}
                    }
                }),
            ),
            sse(
                "content_block_delta",
                json!({
                    "type": "content_block_delta",
                    "index": 0,
                    "delta": {
                        "type": "input_json_delta",
                        "partial_json": input.to_string()
                    }
                }),
            ),
            sse(
                "content_block_stop",
                json!({"type": "content_block_stop", "index": 0}),
            ),
            sse(
                "message_delta",
                json!({
                    "type": "message_delta",
                    "delta": {"stop_reason": "tool_use", "stop_sequence": null},
                    "usage": {"output_tokens": 9}
                }),
            ),
            sse("message_stop", json!({"type": "message_stop"})),
        ]
        .concat()
    }

    fn request_json(body: &str) -> Value {
        serde_json::from_str(body).expect("provider request body is JSON")
    }

    fn system_text(body: &Value) -> String {
        match &body["system"] {
            Value::String(text) => text.clone(),
            Value::Array(blocks) => blocks
                .iter()
                .filter_map(|block| block["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n"),
            _ => String::new(),
        }
    }

    fn tool_names(body: &Value) -> Vec<String> {
        let mut names: Vec<String> = body["tools"]
            .as_array()
            .expect("tools array")
            .iter()
            .map(|tool| {
                tool["name"]
                    .as_str()
                    .expect("tool definition name")
                    .to_owned()
            })
            .collect();
        names.sort();
        names
    }

    fn first_user_text(body: &Value) -> String {
        let Some(messages) = body["messages"].as_array() else {
            return String::new();
        };
        for message in messages {
            if message["role"].as_str() != Some("user") {
                continue;
            }
            match &message["content"] {
                Value::String(text) => return text.clone(),
                Value::Array(blocks) => {
                    let texts: Vec<String> = blocks
                        .iter()
                        .filter_map(|block| block["text"].as_str().map(str::to_owned))
                        .collect();
                    if !texts.is_empty() {
                        return texts.join("\n");
                    }
                }
                _ => {}
            }
        }
        String::new()
    }

    /// The most recent user prompt in an Anthropic request body (later turns
    /// include the prior conversation history as earlier user messages).
    fn last_user_text(body: &Value) -> String {
        let Some(messages) = body["messages"].as_array() else {
            return String::new();
        };
        for message in messages.iter().rev() {
            if message["role"].as_str() != Some("user") {
                continue;
            }
            match &message["content"] {
                Value::String(text) => return text.clone(),
                Value::Array(blocks) => {
                    let texts: Vec<String> = blocks
                        .iter()
                        .filter_map(|block| block["text"].as_str().map(str::to_owned))
                        .collect();
                    if !texts.is_empty() {
                        return texts.join("\n");
                    }
                }
                _ => {}
            }
        }
        String::new()
    }

    fn request_model(body: &Value) -> &str {
        body["model"].as_str().unwrap_or("")
    }

    fn type_into(state: &mut AppState, text: &str) {
        let now = Instant::now();
        for ch in text.chars() {
            state.handle_key(
                crossterm::event::KeyEvent::new(
                    crossterm::event::KeyCode::Char(ch),
                    crossterm::event::KeyModifiers::NONE,
                ),
                now,
            );
        }
    }

    fn press_key(state: &mut AppState, code: crossterm::event::KeyCode) -> Vec<Effect> {
        state.handle_key(
            crossterm::event::KeyEvent::new(code, crossterm::event::KeyModifiers::NONE),
            Instant::now(),
        )
    }

    /// Type a composer draft and press Enter, executing returned effects.
    async fn submit_draft(host: &mut Host, text: &str) {
        type_into(&mut host.state, text);
        let effects = press_key(&mut host.state, crossterm::event::KeyCode::Enter);
        for effect in effects {
            host.execute_effect(effect).await;
        }
    }

    /// Wait for the active turn to finish and fold its result into the host.
    async fn next_turn(host: &mut Host) -> TurnOutcome {
        let message = tokio::time::timeout(Duration::from_secs(20), host.bg_rx.recv())
            .await
            .expect("turn completes")
            .expect("background message");
        match message {
            Background::Turn { job_id, result } => {
                let outcome = match result {
                    Ok(outcome) => outcome,
                    Err(error) => panic!("turn failed: {error}"),
                };
                host.handle_background(Background::Turn {
                    job_id,
                    result: Ok(outcome.clone()),
                })
                .await;
                outcome
            }
            Background::Subtask(_) => panic!("expected a turn result, got a subtask"),
            Background::UserShell { .. } => panic!("expected a turn result, got a local command"),
            Background::Compact { .. } => panic!("expected a turn result, got compaction"),
            Background::ShellCompleted { .. } => panic!("expected a turn result, got shell wakeup"),
            Background::Clipboard { .. } => {
                panic!("expected a turn result, got a clipboard response")
            }
            Background::Media { .. } | Background::Animation { .. } => {
                panic!("expected a turn result, got a preview")
            }
            Background::Excerpt { .. } => panic!("expected a turn result, got file lines"),
            Background::Jobs { .. } => panic!("expected a turn result, got job review"),
            Background::TitleSuggestion { .. } => panic!("unexpected title suggestion"),
            Background::McpPrompt { .. } | Background::Mcp { .. } => {
                panic!("expected a turn result, got MCP")
            }
            Background::SessionControl(_) => panic!("unexpected terminal session control"),
            Background::SavedSearch(_) => panic!("unexpected saved message search"),
            Background::GatewayModels(_) => panic!("unexpected gateway listing"),
            Background::GitDiff(_) => panic!("unexpected Git review"),
            Background::Rewind(_) => panic!("unexpected rewind review"),
            Background::ProjectWorktrees(_) => panic!("unexpected worktree list"),
            Background::OlderChats(_) => panic!("unexpected older chat list"),
            Background::Aside(_) => panic!("unexpected side answer"),
            Background::Stats { .. } => panic!("expected a turn result, got statistics"),
            Background::Files { .. } => panic!("expected a turn result, got file names"),
        }
    }

    /// Wait for the active subtask child to finish, persist its result and
    /// return the child session id.
    async fn next_subtask(host: &mut Host) -> Uuid {
        let message = tokio::time::timeout(Duration::from_secs(20), host.bg_rx.recv())
            .await
            .expect("subtask completes")
            .expect("background message");
        match message {
            Background::Subtask(outcome) => {
                let child_id = outcome.child_id;
                host.handle_background(Background::Subtask(outcome)).await;
                child_id
            }
            Background::Turn { .. } => panic!("expected a subtask result, got a turn"),
            Background::UserShell { .. } => {
                panic!("expected a subtask result, got a local command")
            }
            Background::Compact { .. } => panic!("expected a subtask result, got compaction"),
            Background::Clipboard { .. } => {
                panic!("expected a turn result, got a clipboard response")
            }
            Background::Media { .. } | Background::Animation { .. } => {
                panic!("expected a subtask result, got a preview")
            }
            Background::Excerpt { .. } => panic!("expected a subtask result, got file lines"),
            Background::Jobs { .. } => panic!("expected a subtask result, got job review"),
            Background::TitleSuggestion { .. } => panic!("unexpected title suggestion"),
            Background::McpPrompt { .. } | Background::Mcp { .. } => {
                panic!("expected a subtask result, got MCP")
            }
            Background::SessionControl(_) => panic!("unexpected terminal session control"),
            Background::SavedSearch(_) => panic!("unexpected saved message search"),
            Background::GatewayModels(_) => panic!("unexpected gateway listing"),
            Background::GitDiff(_) => panic!("unexpected Git review"),
            Background::Rewind(_) => panic!("unexpected rewind review"),
            Background::ProjectWorktrees(_) => panic!("unexpected worktree list"),
            Background::OlderChats(_) => panic!("unexpected older chat list"),
            Background::Aside(_) => panic!("unexpected side answer"),
            Background::Stats { .. } => panic!("expected a subtask result, got statistics"),
            Background::Files { .. } => panic!("expected a subtask result, got file names"),
            Background::ShellCompleted { .. } => {
                panic!("expected a subtask result, got shell wakeup")
            }
        }
    }

    // --- T101 ask-user question helpers -----------------------------------

    /// Two-question fixture mirroring the desktop T43 runtime test: one
    /// single-select with descriptions, one multi-select with custom allowed.
    fn question_args_two() -> Value {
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
                    "options": [{"label": "Auth"}, {"label": "Billing"}, {"label": "Search"}],
                    "multiple": true
                }
            ]
        })
    }

    /// Single-select question fixture used by Plan / Explore policy tests.
    fn question_args_one() -> Value {
        json!({
            "questions": [{
                "question": "Which area should the plan cover first?",
                "header": "Scope",
                "options": [{"label": "Runtime"}, {"label": "UI"}]
            }]
        })
    }

    /// Drain already-queued ask-user lifecycle events. `Resolved` is emitted
    /// synchronously by `QuestionBroker::answer`/`skip`/`cancel_all`, so after
    /// executing a key effect the host can fold it without waiting.
    fn pump_question_events(host: &mut Host) {
        while let Ok(event) = host.question_rx.try_recv() {
            host.handle_question_event(event);
        }
    }

    /// Send one key through the pure state machine and execute the effects,
    /// then fold any synchronously emitted question resolution events.
    async fn host_key(host: &mut Host, code: KeyCode, modifiers: KeyModifiers) {
        let effects = host
            .state
            .handle_key(KeyEvent::new(code, modifiers), Instant::now());
        for effect in effects {
            host.execute_effect(effect).await;
        }
        pump_question_events(host);
    }

    async fn host_key_plain(host: &mut Host, code: KeyCode) {
        host_key(host, code, KeyModifiers::NONE).await;
    }

    async fn host_type(host: &mut Host, text: &str) {
        for ch in text.chars() {
            host_key_plain(host, KeyCode::Char(ch)).await;
        }
    }

    async fn finish_local_command(host: &mut Host) -> String {
        let event = tokio::time::timeout(Duration::from_secs(10), host.bg_rx.recv())
            .await
            .expect("local shell finished")
            .unwrap();
        assert!(matches!(event, Background::UserShell { .. }));
        host.handle_background(event).await;
        assert_eq!(host.state.user_shell, UserShell::Off);
        assert!(!host.state.busy);
        assert!(host.active_job.is_none());
        assert!(host.state.composer.history().is_empty());
        match host.state.transcript.last() {
            Some(TranscriptEntry::Notice { text, .. }) => text.clone(),
            other => panic!("missing local output: {other:?}"),
        }
    }

    async fn seed_shell_redo(host: &Host, fixture: &TuiFixture) -> PathBuf {
        use opencode_core::snapshot::SnapshotManager;
        let path = fixture.workspace.join("tracked.txt");
        fixture.write_workspace_file("tracked.txt", "before");
        host.runtime
            .snapshot_manager
            .snapshot(host.session_id, Uuid::new_v4(), std::slice::from_ref(&path))
            .await
            .unwrap();
        fixture.write_workspace_file("tracked.txt", "after");
        undo_last_snapshot(&host.runtime, host.session_id)
            .await
            .unwrap();
        host.runner.config().file_tracker.record(&path, "before");
        assert_shell_redo(host, &path, true);
        path
    }

    fn assert_shell_redo(host: &Host, path: &Path, retained: bool) {
        assert_eq!(
            host.runtime.snapshot_history.redo_len(host.session_id),
            usize::from(retained)
        );
        assert_eq!(
            host.runner.config().file_tracker.get(path).is_some(),
            retained
        );
    }

    #[tokio::test]
    async fn local_shell_keeps_redo_before_launch_but_clears_it_on_nonzero_exit() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_global_config("[permissions]\nbash = \"ask\"\n");
        let mut host = test_host(&fixture).await;
        let path = seed_shell_redo(&host, &fixture).await;
        let command = "echo nope > forbidden.txt";
        for decision in ['n', 'x'] {
            submit_draft(&mut host, &format!("!{command}")).await;
            answer_read_prompt(&mut host, command, decision).await;
            if decision == 'x' {
                // Cancel the turn while permission is still undecided.
                host.execute_effect(Effect::CancelTurn).await;
            }
            let message = finish_local_command(&mut host).await;
            assert!(
                message.contains(if decision == 'n' {
                    "denied"
                } else {
                    "cancelled"
                }),
                "{message}"
            );
            assert!(host.state.pending_permission.is_none());
            assert_shell_redo(&host, &path, true);
        }

        // A failure after approval still precedes launch if env resolution
        // fails. Corrupt only this test's isolated store while awaiting Ask.
        submit_draft(&mut host, &format!("!{command}")).await;
        answer_read_prompt(&mut host, command, 'x').await;
        let store = fixture.paths.secrets_file();
        std::fs::write(&store, "invalid JSON").unwrap();
        host_key_plain(&mut host, KeyCode::Char('y')).await;
        assert!(finish_local_command(&mut host)
            .await
            .contains("Could not run"));
        assert_shell_redo(&host, &path, true);
        assert!(!fixture.workspace.join("forbidden.txt").exists());
        std::fs::remove_file(store).unwrap();

        submit_draft(&mut host, "!exit 7").await;
        answer_read_prompt(&mut host, "exit 7", 'y').await;
        let output = finish_local_command(&mut host).await;
        assert!(output.contains("Exit code: 7"), "{output}");
        assert_shell_redo(&host, &path, false);
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn local_shell_clears_redo_at_launch_even_if_cancelled_while_running() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_global_config("[permissions]\nbash = \"allow\"\n");
        let mut host = test_host(&fixture).await;
        let path = seed_shell_redo(&host, &fixture).await;
        #[cfg(unix)]
        let command = "!echo ready > launched.txt; exec sleep 30";
        #[cfg(windows)]
        let command = "!echo ready > \"launched.txt\" & powershell.exe -NoProfile -NonInteractive -Command Start-Sleep -Seconds 30";
        submit_draft(&mut host, command).await;
        tokio::time::timeout(Duration::from_secs(10), async {
            while !fixture.workspace.join("launched.txt").is_file() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("child wrote a startup marker");
        assert_shell_redo(&host, &path, false);
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert!(finish_local_command(&mut host).await.contains("cancelled"));
        assert_shell_redo(&host, &path, false);
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn local_shell_is_typed_only_and_never_treats_pastes_as_keypresses() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        host.handle_terminal_event(Event::Paste("!echo pasted\r\n".into()))
            .await;
        assert_eq!(host.state.user_shell, UserShell::Off);
        assert_eq!(host.state.composer.text(), "!echo pasted\n");
        host.state.composer.clear();
        host_type(&mut host, "!").await;
        assert_eq!(host.state.user_shell, UserShell::Editing);
        assert!(rendered_screen(&host.state).contains("shell · local only"));
        host.handle_terminal_event(Event::Paste("echo injected\r\necho second".into()))
            .await;
        assert!(host.state.composer.is_empty());
        host.handle_terminal_event(Event::Paste("/new".into()))
            .await;
        assert_eq!(host.state.composer.text(), "/new");
        let id = host.session_id;
        for key in [KeyCode::Char('q'), KeyCode::Char('s'), KeyCode::Char('n')] {
            host_key(&mut host, key, KeyModifiers::CONTROL).await;
        }
        host_key_plain(&mut host, KeyCode::F(8)).await;
        assert_eq!(host.session_id, id);
        assert!(host.state.queued().is_none());
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.user_shell, UserShell::Off);
        assert!(host.state.composer.is_empty());
        assert!(!host.state.quit_armed);
        host_type(&mut host, "!").await;
        host_key_plain(&mut host, KeyCode::Backspace).await;
        assert_eq!(host.state.user_shell, UserShell::Off);
        assert!(host.active_job.is_none());
        assert!(provider.turn_requests().is_empty());
        // An in-progress turn must not absorb a user command as steering,
        // queue text or an ordinary model prompt once the turn finishes.
        host.state.busy = true;
        host_type(&mut host, "!echo unsubmitted").await;
        assert_eq!(host.state.user_shell, UserShell::Editing);
        for ch in ['q', 's'] {
            host_key(&mut host, KeyCode::Char(ch), KeyModifiers::CONTROL).await;
        }
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(host.active_job.is_none());
        assert!(host.state.queued().is_none());
        assert_eq!(host.state.composer.text(), "echo unsubmitted");
        host.state.busy = false;
        host_key_plain(&mut host, KeyCode::Esc).await;
        provider.shutdown();
    }

    #[tokio::test]
    async fn local_shell_shortcut_does_not_apply_to_initial_or_recalled_prompts() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_global_config("[permissions]\nbash = \"allow\"\n");
        let mut host = test_host(&fixture).await;
        let prompt = "!echo literal > unintended.txt";
        host.submit_initial(prompt).await;
        next_turn(&mut host).await;
        assert_eq!(host.state.user_shell, UserShell::Off);
        assert_eq!(
            last_user_text(&request_json(&provider.turn_requests()[0])),
            prompt
        );
        assert!(host.state.composer.history_prev());
        assert_eq!(host.state.composer.text(), prompt);
        assert_eq!(
            press_key(&mut host.state, KeyCode::Enter),
            [Effect::SendPrompt(prompt.to_owned())]
        );
        assert!(!fixture.workspace.join("unintended.txt").exists());
        provider.shutdown();
    }

    #[tokio::test]
    async fn local_shell_requests_one_shot_permission_and_never_persists_or_sends_a_command() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_global_config("[permissions]\nbash = \"ask\"\n");
        let mut host = test_host(&fixture).await;
        submit_draft(&mut host, "!echo private-input > denied.txt").await;
        answer_read_prompt(&mut host, "echo private-input > denied.txt", 'a').await;
        assert!(host
            .state
            .pending_permission
            .as_ref()
            .unwrap()
            .answered
            .is_none());
        assert!(!rendered_screen(&host.state).contains("allow always"));
        host_key_plain(&mut host, KeyCode::Char('n')).await;
        let denied = finish_local_command(&mut host).await;
        assert!(denied.contains("denied"));
        assert!(!denied.contains("private-input"));
        assert!(!fixture.workspace.join("denied.txt").exists());
        submit_draft(&mut host, "!echo LOCAL_ONLY").await;
        answer_read_prompt(&mut host, "echo LOCAL_ONLY", 'y').await;
        let output = finish_local_command(&mut host).await;
        assert!(output.contains("LOCAL_ONLY"), "{output}");
        assert!(output.contains("Exit code: 0"));
        assert!(rendered_screen(&host.state).contains("LOCAL_ONLY"));
        assert!(provider.turn_requests().is_empty());
        assert!(host
            .runtime
            .repository
            .load_messages(host.session_id)
            .unwrap()
            .is_empty());
        assert!(host
            .runtime
            .repository
            .list_approvals(&host.runtime.workspace_key)
            .unwrap()
            .is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn local_shell_obeys_plan_worker_and_custom_agent_exclusions() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_global_config("[permissions]\nbash = \"allow\"\n");
        fixture.write_project_agent("reader", "---\nmode: primary\ntools: read\n---\nRead only.");
        let mut host = test_host(&fixture).await;
        host_key_plain(&mut host, KeyCode::Tab).await;
        submit_draft(&mut host, "!echo forbidden > plan.txt").await;
        assert_eq!(host.state.mode, AgentMode::Plan);
        assert!(host.active_job.is_none());
        assert!(rendered_screen(&host.state).contains("requires Build"));
        host_key_plain(&mut host, KeyCode::Esc).await;
        host_key_plain(&mut host, KeyCode::Tab).await;
        host.switch_agent(Some("reader".into()));
        submit_draft(&mut host, "!echo forbidden > agent.txt").await;
        assert!(host.active_job.is_none());
        assert!(rendered_screen(&host.state).contains("does not expose"));
        host_key_plain(&mut host, KeyCode::Esc).await;
        host.state.worker_parent = Some(Uuid::new_v4());
        submit_draft(&mut host, "!echo forbidden > worker.txt").await;
        assert_eq!(host.state.user_shell, UserShell::Off);
        for name in ["worker.txt", "agent.txt", "plan.txt"] {
            assert!(!fixture.workspace.join(name).exists());
        }
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn local_shell_missing_tool_keeps_only_the_editable_command_and_blocks_typeahead() {
        use opencode_core::permission::{PermissionAction, PermissionRequest};
        let provider = MockAnthropic::start().await;
        for mini in [None, Some(20)] {
            let fixture = TuiFixture::new(&provider.base_url);
            fixture.write_global_config("[permissions]\nbash = \"allow\"\n");
            fixture
                .write_project_agent("reader", "---\nmode: primary\ntools: read\n---\nRead only.");
            let mut host = test_host(&fixture).await;
            host.state.mini_replay = mini;
            host.switch_agent(Some("reader".into()));
            let command = "echo restored Ω > never.txt";
            type_shell_keys(&mut host, command).await;
            shell_key(&mut host, KeyCode::Left).await;
            let cursor = host.state.composer.cursor();
            shell_key(&mut host, KeyCode::Enter).await;
            assert_eq!(host.state.user_shell, UserShell::Editing);
            assert_eq!(host.state.composer.text(), command);
            assert_eq!(host.state.composer.cursor(), cursor);
            assert!(host.state.picker_barrier && host.awaiting_confirmation_frame());
            let notices = host.state.transcript.clone();
            shell_key(&mut host, KeyCode::Enter).await;
            host.execute_effect(Effect::RunShell {
                session: host.session_id,
            })
            .await;
            assert_eq!(host.state.transcript, notices);
            fork_picker::draw(&mut host, 15, 6);
            assert!(host.state.picker_barrier);
            host.state.open_help();
            fork_picker::draw(&mut host, 110, 32);
            assert!(host.state.picker_barrier);
            host.state.close_overlay();
            host.state.present_permission(PermissionRequest {
                id: Uuid::new_v4(),
                session_id: host.session_id,
                action: PermissionAction::Read,
                target: "notes.txt".into(),
                description: None,
            });
            fork_picker::draw(&mut host, 110, 32);
            assert!(host.state.picker_barrier);
            assert!(host.state.pending_permission.take().is_some());
            let frame = fork_picker::draw(&mut host, 110, 32);
            assert!(
                frame.contains("does not expose") && frame.contains(command),
                "{frame}"
            );
            assert!(!host.state.picker_barrier);
            host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
                KeyCode::Enter,
                KeyModifiers::NONE,
                crossterm::event::KeyEventKind::Repeat,
            )))
            .await;
            assert_eq!(host.state.transcript, notices);
            shell_key(&mut host, KeyCode::Char('s')).await;
            assert_eq!(host.state.composer.text(), "echo restored Ω > never.txst");
            assert!(!host.state.composer.has_draft_edits());
            shell_key(&mut host, KeyCode::Esc).await;
            assert_eq!(host.state.user_shell, UserShell::Off);
            assert!(host.state.composer.is_empty());
            assert!(!host.state.composer.history_prev());
            assert!(host.active_job.is_none() && !fixture.workspace.join("never.txt").exists());
            assert!(host
                .runtime
                .repository
                .load_messages(host.session_id)
                .unwrap()
                .is_empty());
        }
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn local_shell_missing_tool_discards_sensitive_pasted_denied_and_unowned_commands() {
        let provider = MockAnthropic::start().await;
        for cause in [
            "stored secret",
            "provider key",
            "credential header",
            "paste",
            "lost focus",
            "archive",
            "agent",
            "workspace",
            "changed policy",
            "denied",
        ] {
            let fixture = TuiFixture::new(&provider.base_url);
            let effect = if cause == "denied" { "deny" } else { "allow" };
            fixture.write_global_config(&format!("[permissions]\nbash = \"{effect}\"\n"));
            fixture
                .write_project_agent("reader", "---\nmode: primary\ntools: read\n---\nRead only.");
            let mut host = test_host(&fixture).await;
            host.switch_agent(Some("reader".into()));
            let command = match cause {
                "stored secret" => "echo private-value-237",
                "provider key" => "echo tui-test-key",
                "credential header" => "echo Authorization: Bearer private",
                _ => "echo do-not-keep",
            };
            type_shell_keys(&mut host, command).await;
            let id = host.session_id;
            match cause {
                "stored secret" => {
                    host.secret_store
                        .set(
                            &host.runtime.workspace_root,
                            "LOCAL_TEST_VALUE",
                            "private-value-237",
                            EnvSecretScope::Project,
                        )
                        .unwrap();
                }
                "paste" => {
                    host.handle_terminal_event(Event::Paste(" pasted".into()))
                        .await;
                    assert!(host.state.composer.text().ends_with(" pasted"));
                }
                "lost focus" => {
                    host.handle_terminal_event(Event::FocusLost).await;
                    host.handle_terminal_event(Event::FocusGained).await;
                }
                "archive" => {
                    host.runtime
                        .repository
                        .set_session_archived(id, true)
                        .unwrap();
                }
                "agent" => {
                    host.runtime.repository.set_session_agent(id, None).unwrap();
                }
                "workspace" => {
                    let other = fixture.workspace.parent().unwrap().join("moved");
                    std::fs::create_dir(&other).unwrap();
                    host.runtime
                        .repository
                        .move_session_to_workspace(id, opencode_core::normalize_path(&other))
                        .unwrap();
                }
                "changed policy" => {
                    fixture.write_global_config("[permissions]\nbash = \"deny\"\n");
                }
                _ => {}
            }
            shell_key(&mut host, KeyCode::Enter).await;
            assert!(host.state.composer.is_empty(), "{cause}");
            assert!(
                !host.state.picker_barrier && host.active_job.is_none(),
                "{cause}"
            );
            assert!(
                !fork_picker::draw(&mut host, 110, 32).contains(command),
                "{cause}"
            );
            // Rejection leaves the user in shell mode. New edits here
            // must not enter the ordinary prompt's undo journal either.
            assert_eq!(host.state.user_shell, UserShell::Editing, "{cause}");
            shell_key(&mut host, KeyCode::Char('x')).await;
            assert_eq!(host.state.composer.text(), "x");
            assert!(!host.state.composer.has_draft_edits(), "{cause}");
            shell_key(&mut host, KeyCode::Esc).await;
            assert!(host.state.composer.is_empty());
            assert!(
                host.runtime
                    .repository
                    .load_messages(id)
                    .unwrap()
                    .is_empty(),
                "{cause}"
            );
            assert!(!host.state.composer.history_prev());
        }
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    async fn shell_key(host: &mut Host, code: KeyCode) {
        host.handle_terminal_event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)))
            .await;
    }

    async fn type_shell_keys(host: &mut Host, command: &str) {
        shell_key(host, KeyCode::Char('!')).await;
        assert_eq!(host.state.user_shell, UserShell::Editing);
        for ch in command.chars() {
            shell_key(host, KeyCode::Char(ch)).await;
        }
    }

    #[tokio::test]
    async fn local_shell_reuses_session_directory_redacts_secrets_and_recovers_after_cancel() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_global_config("[permissions]\nbash = \"allow\"\n");
        fixture.write_workspace_file("nested/input.txt", "present");
        let mut host = test_host(&fixture).await;
        let message = Message::text(
            host.session_id,
            Role::Assistant,
            "changed directory",
            opencode_core::now_millis(),
        );
        host.runtime.repository.append_message(&message).unwrap();
        assert!(host
            .runtime
            .repository
            .set_session_directory(
                host.session_id,
                message.id,
                &host.runtime.workspace_key,
                "nested"
            )
            .unwrap());
        host.secret_store
            .set(
                &host.runtime.workspace_root,
                "LOCAL_TEST_VALUE",
                "private-value-237",
                EnvSecretScope::Project,
            )
            .unwrap();

        submit_draft(&mut host, "!echo private-value-237").await;
        assert!(host.state.composer.is_empty());
        assert!(host.active_job.is_none());
        assert!(!rendered_screen(&host.state).contains("private-value-237"));
        host_key_plain(&mut host, KeyCode::Esc).await;
        #[cfg(unix)]
        let probe = "!echo $LOCAL_TEST_VALUE";
        #[cfg(windows)]
        let probe = "!echo %LOCAL_TEST_VALUE%";
        submit_draft(&mut host, probe).await;
        let output = finish_local_command(&mut host).await;
        assert!(output.contains("***"), "{output}");
        assert!(!output.contains("private-value-237"));
        #[cfg(unix)]
        let long = "!sleep 30";
        #[cfg(windows)]
        let long = "!powershell.exe -NoProfile -NonInteractive -Command Start-Sleep -Seconds 30";
        submit_draft(&mut host, long).await;
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert!(finish_local_command(&mut host).await.contains("cancelled"));
        submit_draft(&mut host, "!echo ready > done.txt").await;
        let output = finish_local_command(&mut host).await;
        assert!(output.contains("Exit code: 0"), "{output}");
        assert_eq!(
            fixture.read_workspace_file("nested/done.txt").trim(),
            "ready"
        );
        assert!(!fixture.workspace.join("done.txt").exists());
        assert_eq!(
            host.runtime
                .repository
                .load_messages(host.session_id)
                .unwrap(),
            [message]
        );
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    /// Wait for the next ask-user form to be announced and presented, returning
    /// a snapshot of its pending identity/questions (the modal stays active).
    async fn next_question_modal(host: &mut Host) -> PendingQuestion {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            // In the real event loop the agent-event branch runs before the
            // question branch, so a child's SessionCreated is observed first.
            host.drain_events();
            if let Some(modal) = &host.state.pending_question {
                return PendingQuestion {
                    id: modal.question_id,
                    session_id: modal.session_id,
                    call_id: modal.call_id.clone(),
                    questions: modal.questions.clone(),
                    mcp: modal.mcp.clone(),
                    created_at: 0,
                };
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            let event = tokio::time::timeout(remaining, host.question_rx.recv())
                .await
                .expect("question form announced in time")
                .expect("question event channel open");
            // Fold any queued agent events (e.g. a subagent child's
            // `SessionCreated`) before attributing the asked question.
            host.drain_events();
            host.handle_question_event(event);
        }
    }

    async fn queue_text(host: &mut Host, text: &str) {
        host.state.composer.set_text(text);
        host_key(host, KeyCode::Char('q'), KeyModifiers::CONTROL).await;
    }

    #[tokio::test]
    async fn terminal_queue_drains_in_order_without_consuming_the_current_draft() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        host.rename_session(host.session_id, "named".into());
        submit_draft(&mut host, "one").await;
        queue_text(&mut host, "next-request-two").await;
        host_key(&mut host, KeyCode::Char('k'), KeyModifiers::CONTROL).await;
        assert_eq!(host.state.composer.text(), "next-request-two");
        assert!(host.state.queued().is_none());
        host_key(&mut host, KeyCode::Char('q'), KeyModifiers::CONTROL).await;
        assert!(host.state.queued().is_none());
        assert_eq!(host.state.composer.text(), "next-request-two");
        assert!(fork_picker::draw(&mut host, 110, 25).contains("next-request-two"));
        host_key(&mut host, KeyCode::Char('q'), KeyModifiers::CONTROL).await;
        host_type(&mut host, "next-request-three").await;
        host_key_plain(&mut host, KeyCode::F(8)).await;
        assert!(host.state.composer.is_empty());
        let screen = rendered_screen(&host.state);
        for label in [
            "2 queued",
            "Ctrl+K",
            "next-request-two",
            "next-request-three",
            "Ctrl+Q",
        ] {
            assert!(screen.contains(label), "{screen}");
        }
        host_type(&mut host, "unsent draft").await;
        for expected_busy in [true, true, false] {
            assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
            assert_eq!(host.state.busy, expected_busy);
            assert_eq!(host.state.composer.text(), "unsent draft");
        }
        assert!(host.state.queued().is_none());
        let requests = provider.turn_requests();
        assert_eq!(requests.len(), 3);
        for (i, body) in requests.iter().enumerate() {
            assert_eq!(body.contains("next-request-two"), i >= 1);
            assert_eq!(body.contains("next-request-three"), i >= 2);
            assert!(!body.contains("unsent draft"));
        }
        provider.shutdown();
    }

    // Keep the job controlled without spawning a provider task. This lets us
    // force all the edge cases at exactly the boundary before dispatch.
    fn prepare_queue_job(host: &mut Host) {
        host.job_seq += 1;
        host.active_job = Some(host.job_seq);
        host.turn_runner = Some(host.runner.clone());
        host.state.busy = true;
        host.state.turn_finished_seen = false;
        host.state
            .followups
            .begin(host.session_id, host.job_seq, false);
    }

    fn synthetic_turn(host: &Host, reason: TurnStopReason) -> Background {
        Background::Turn {
            job_id: host.job_seq,
            result: Ok(TurnOutcome {
                session_id: host.session_id,
                reason,
                steps: 1,
                final_message_id: None,
                final_text: None,
            }),
        }
    }

    #[tokio::test]
    async fn terminal_queue_pauses_at_cancellation_failure_denial_and_blocking_modals() {
        use opencode_core::permission::{PermissionAction, PermissionRequest};
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        for case in [
            "cancel",
            "error",
            "max_steps",
            "denial",
            "modal",
            "approval",
            "staged",
        ] {
            let mut host = test_host(&fixture).await;
            prepare_queue_job(&mut host);
            queue_text(&mut host, "recover me").await;
            let mut event = synthetic_turn(&host, TurnStopReason::Completed);
            match case {
                "cancel" => {
                    host_key_plain(&mut host, KeyCode::Esc).await;
                    event = synthetic_turn(&host, TurnStopReason::Cancelled);
                }
                "error" => {
                    event = Background::Turn {
                        job_id: host.job_seq,
                        result: Err(AgentError::Storage("fixture error".into())),
                    }
                }
                "max_steps" => event = synthetic_turn(&host, TurnStopReason::MaxSteps),
                "denial" => host.runtime.permission_tracker.record_denial(),
                "modal" => host.state.open_help(),
                "approval" => host.state.present_permission(PermissionRequest {
                    id: Uuid::new_v4(),
                    session_id: host.session_id,
                    action: PermissionAction::Read,
                    target: "notes.txt".into(),
                    description: None,
                }),
                "staged" => {
                    fixture.write_workspace_file("report.pdf", "%PDF-1.7");
                    host.state
                        .pending_files
                        .append(&fixture.workspace.join("report.pdf"))
                        .unwrap();
                }
                _ => unreachable!(),
            }
            host.handle_background(event).await;
            assert!(host.active_job.is_none(), "{case}");
            assert!(!host.state.followups.running(host.session_id), "{case}");
            assert_eq!(host.state.queued().unwrap()[0], "recover me");
            host_key(&mut host, KeyCode::Char('k'), KeyModifiers::CONTROL).await;
            if matches!(case, "approval" | "modal" | "staged") {
                assert!(host.state.composer.is_empty());
                host.state.pending_permission = None;
                host.state.overlay = Overlay::None;
                host.state.pending_files = Default::default();
                host_key(&mut host, KeyCode::Char('k'), KeyModifiers::CONTROL).await;
            }
            assert_eq!(host.state.composer.text(), "recover me", "{case}");
            assert!(host.state.queued().is_none());
        }
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn terminal_queue_is_bounded_and_session_scoped_and_never_rearms_implicitly() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        prepare_queue_job(&mut host);
        for draft in [
            "/clear",
            " /attach report.pdf",
            " ",
            &"x".repeat(16 * 1024 + 1),
        ] {
            queue_text(&mut host, draft).await;
            assert_eq!(host.state.composer.text(), draft);
            assert!(host.state.queued().is_none());
        }
        for i in 1..=5 {
            queue_text(&mut host, &format!("pending {i}")).await;
        }
        queue_text(&mut host, "keep me").await;
        host_key(&mut host, KeyCode::Char('k'), KeyModifiers::CONTROL).await;
        assert_eq!(host.state.composer.text(), "keep me");
        assert_eq!(host.state.queued().unwrap().len(), 5);

        let source = host.session_id;
        let stale = synthetic_turn(&host, TurnStopReason::Completed);
        host.new_session();
        assert_ne!(source, host.session_id);
        host.handle_background(stale).await;
        assert!(host.state.queued().is_none());
        assert!(!rendered_screen(&host.state).contains("pending 1"));
        host.load_session(source).await;
        assert!(rendered_screen(&host.state).contains("5 paused"));
        submit_draft(&mut host, "manual request").await;
        next_turn(&mut host).await;
        assert_eq!(provider.turn_requests().len(), 1);
        assert!(!provider.turn_requests()[0].contains("pending 1"));
        assert!(!host.state.busy);
        host_key(&mut host, KeyCode::Char('k'), KeyModifiers::CONTROL).await;
        assert_eq!(host.state.composer.text(), "pending 1");
        assert_eq!(host.state.queued().unwrap().len(), 4);
        provider.shutdown();
    }

    #[tokio::test]
    async fn terminal_ctrl_b_transfers_a_running_process_without_submitting_the_draft() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_global_config("[permissions]\nshell = \"allow\"\n");
        let mut host = test_host(&fixture).await;
        host.rename_session(host.session_id, "named".into());
        #[cfg(windows)]
        let command = "powershell.exe -NoProfile -NonInteractive -Command Start-Sleep -Seconds 30";
        #[cfg(not(windows))]
        let command = "sleep 30";
        provider.queue(tool_use_sse(
            "foreground",
            "bash",
            &json!({"command":command}),
        ));
        provider.queue(text_sse("carried on"));
        submit_draft(&mut host, "start").await;
        tokio::time::timeout(Duration::from_secs(10), async {
            while host.state.foreground_shells().next().is_none() {
                let event = host.events.recv().await.unwrap();
                host.handle_agent_event(event);
            }
        })
        .await
        .expect("foreground command launched");
        host_type(&mut host, "unsent draft").await;
        assert!(rendered_screen(&host.state).contains("Ctrl+B"));
        host_key(&mut host, KeyCode::Char('b'), KeyModifiers::CONTROL).await;
        let outcome = next_turn(&mut host).await;
        host.drain_events();
        assert_eq!(outcome.final_text.as_deref(), Some("carried on"));
        assert_eq!(host.state.composer.text(), "unsent draft");
        assert!(host.state.foreground_shells().next().is_none());
        let jobs = BackgroundShells::global().list(host.session_id);
        assert_eq!(jobs.len(), 1);
        assert!(jobs[0].completion().is_none());
        assert!(provider.turn_requests()[1].contains(jobs[0].id()));
        host.runtime.shutdown_background_shells().await;
        assert!(jobs[0].completion().is_some());
        provider.shutdown();
    }

    #[tokio::test]
    async fn accepted_steer_preserves_the_command_and_deadline_while_queue_waits() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_global_config("[permissions]\nshell = \"allow\"\n");
        let mut host = test_host(&fixture).await;
        host.rename_session(host.session_id, "named".into());
        #[cfg(windows)]
        let command = "powershell.exe -NoProfile -NonInteractive -Command Start-Sleep -Seconds 30";
        #[cfg(not(windows))]
        let command = "sleep 30";

        for (call, input, timeout) in [
            ("steer-now", json!({"command":command}), 120_000),
            (
                "steer-yield",
                json!({"command":command,"timeout_ms":45_000,"yield_ms":30_000}),
                45_000,
            ),
        ] {
            provider.queue(tool_use_sse(call, "bash", &input));
            provider.queue(text_sse("followed up"));
            submit_draft(&mut host, "start work").await;
            tokio::time::timeout(Duration::from_secs(10), async {
                while host.state.foreground_shells().next().is_none() {
                    let event = host.events.recv().await.unwrap();
                    host.handle_agent_event(event);
                }
            })
            .await
            .unwrap();

            let (owner, running) = host.state.foreground_shells().next().unwrap();
            assert_eq!(running, call);
            host.steer_turn(Uuid::new_v4());
            host.steer_turn(host.session_id);
            queue_text(&mut host, "save for later").await;
            assert_eq!(host.state.queued().unwrap().len(), 1);
            host_key(&mut host, KeyCode::Char('k'), KeyModifiers::CONTROL).await;
            assert!(host.state.queued().is_none());
            assert_eq!(host.state.composer.text(), "save for later");
            host_key(&mut host, KeyCode::Char('s'), KeyModifiers::CONTROL).await;
            assert_eq!(host.state.composer.text(), "save for later");
            assert!(fork_picker::draw(&mut host, 110, 25).contains("save for later"));
            host.state.composer.clear();
            assert!(host
                .runtime
                .foreground_shells
                .is_running(host.session_id, owner, call));
            let revision = format!("change course {call}");
            host_type(&mut host, &revision).await;
            host_key(&mut host, KeyCode::Char('s'), KeyModifiers::CONTROL).await;
            let outcome = next_turn(&mut host).await;
            host.drain_events();
            assert_eq!(outcome.final_text.as_deref(), Some("followed up"));
            assert!(host.state.composer.is_empty());
            assert!(host.state.foreground_shells().next().is_none());
            let requests = provider.turn_requests();
            let request = requests.last().unwrap();
            assert_eq!(request.matches(&revision).count(), 1);
            assert!(request.contains(&format!("Timeout: {timeout} ms")));
            assert!(request.contains("A new user message moved this running command"));
            let jobs = BackgroundShells::global().list(host.session_id);
            assert_eq!(jobs.len(), 1);
            assert!(jobs[0].completion().is_none());
            assert!(request.contains(jobs[0].id()));
            host.runtime.shutdown_background_shells().await;
            assert!(jobs[0].completion().is_some());
        }
        provider.shutdown();
    }

    #[tokio::test]
    async fn terminal_steer_interrupts_a_wait_and_displays_the_injected_text_once() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_global_config("[permissions]\nshell = \"allow\"\n");
        let mut host = test_host(&fixture).await;
        host.rename_session(host.session_id, "named".into());
        let entry = Arc::new(ShellEntry::new(
            host.session_id,
            host.runtime.workspace_root.clone(),
            "wait for steer",
            None,
        ));
        BackgroundShells::global()
            .register(Arc::clone(&entry))
            .unwrap();
        provider.queue(tool_use_sse(
            "await-job",
            "bash_wait",
            &json!({"shell_id":entry.id(),"timeout_ms":30000}),
        ));
        provider.queue(text_sse("after steer"));
        submit_draft(&mut host, "wait").await;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let event = host.events.recv().await.unwrap();
                let waiting =
                    matches!(&event, AgentEvent::ToolCallStarted { name, .. } if name == "bash_wait");
                host.handle_agent_event(event);
                if waiting {
                    break;
                }
            }
        })
        .await
        .unwrap();

        let revision = "test revised task";
        host_type(&mut host, revision).await;
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), revision);
        assert!(rendered_screen(&host.state).contains("Ctrl+S"));
        host_key(&mut host, KeyCode::Char('s'), KeyModifiers::CONTROL).await;
        assert!(host.state.composer.is_empty());
        next_turn(&mut host).await;
        host.drain_events();
        let requests = provider.turn_requests();
        assert_eq!(requests.len(), 2);
        assert!(requests[1].contains("Wait interrupted by a new user message"));
        assert_eq!(requests[1].matches(revision).count(), 1);
        assert_eq!(
            host.state
                .transcript
                .iter()
                .filter(|line| matches!(line, TranscriptEntry::User { text } if text == revision))
                .count(),
            1
        );
        assert!(entry.completion().is_none());
        assert!(entry.claim_notice());
        entry.finish(ShellCompletion {
            status: ShellStatus::Exited,
            exit_code: Some(0),
            signal: None,
            completed_at: opencode_core::now_millis().max(entry.started_at() + 1),
        });
        BackgroundShells::global().remove_finished(host.session_id);
        provider.shutdown();
    }

    #[tokio::test]
    async fn terminal_steer_preserves_drafts_on_races_and_blocks_commands_children_and_files() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        host_type(&mut host, "Test this").await;
        assert_eq!(host.state.composer.text(), "Test this");
        host_key(&mut host, KeyCode::Char('s'), KeyModifiers::CONTROL).await;
        assert_eq!(host.state.composer.text(), "Test this");
        // The host is busy but the runner hasn't opened (or has already
        // closed) this turn's steering queue.
        host.active_job = Some(1);
        host.turn_runner = Some(host.runner.clone());
        host.state.busy = true;
        host_key(&mut host, KeyCode::Char('s'), KeyModifiers::CONTROL).await;
        assert!(
            matches!(host.state.transcript.last(), Some(TranscriptEntry::Notice { kind: NoticeKind::Warning, text }) if text.contains("No turn is running."))
        );
        assert_eq!(host.state.composer.text(), "Test this");
        host.subtask = Some(ActiveSubtask {
            child_session_id: Uuid::new_v4(),
        });
        host_key(&mut host, KeyCode::Char('s'), KeyModifiers::CONTROL).await;
        assert!(
            matches!(host.state.transcript.last(), Some(TranscriptEntry::Notice { text, .. }) if text.contains("parent turn"))
        );
        assert_eq!(host.state.composer.text(), "Test this");
        host.subtask = None;
        for draft in ["/review private", "  /attach notes.pdf", "  "] {
            host.state.composer.set_text(draft);
            host_key(&mut host, KeyCode::Char('s'), KeyModifiers::CONTROL).await;
            assert_eq!(host.state.composer.text(), draft);
            assert!(
                matches!(host.state.transcript.last(), Some(TranscriptEntry::Notice { text, .. }) if text.contains("Enter plain text"))
            );
        }
        host.state.composer.clear();
        host.state.busy = false;
        host.active_job = None;
        host.turn_runner = None;
        fixture.write_workspace_file("report.pdf", "%PDF-1.7");
        submit_draft(&mut host, "/attach report.pdf").await;
        host_type(&mut host, "test report").await;
        host.state.busy = true;
        host_key(&mut host, KeyCode::Char('s'), KeyModifiers::CONTROL).await;
        assert_eq!(host.state.composer.text(), "test report");
        assert!(host.state.has_files());
        assert!(
            matches!(host.state.transcript.last(), Some(TranscriptEntry::Notice { text, .. }) if text.contains("Detach staged files"))
        );
        assert!(host.state.composer.history().is_empty());
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    fn finish_shell(host: &Host, output: &str, claim_first: bool) -> Arc<ShellEntry> {
        let entry = Arc::new(ShellEntry::new(
            host.session_id,
            host.runtime.workspace_root.clone(),
            "printf 'TUI_AUTO_DONE\\n'",
            Some(1234),
        ));
        BackgroundShells::global()
            .register(Arc::clone(&entry))
            .expect("register shell");
        if claim_first {
            // Exactly what inline `bash_wait` / `bash_kill` do when they return
            // the final result to the model.
            assert!(entry.claim_notice());
        }
        entry.append_output(output.as_bytes());
        entry.finish(ShellCompletion {
            status: ShellStatus::Exited,
            exit_code: Some(0),
            signal: None,
            completed_at: opencode_core::now_millis().max(entry.started_at() + 1),
        });
        entry
    }

    #[test]
    fn auto_resume_enabled_reads_only_the_top_level_global_key() {
        let dir = TempDir::new().expect("temp dir");
        let path = dir.path().join("config.toml");
        assert!(auto_resume_enabled(&path), "missing config defaults to ON");
        std::fs::write(&path, "[permissions]\nshell = \"allow\"\n").expect("write");
        assert!(auto_resume_enabled(&path), "absent key defaults to ON");
        std::fs::write(
            &path,
            "auto_resume = false\n[permissions]\nshell = \"allow\"\n",
        )
        .expect("write");
        assert!(
            !auto_resume_enabled(&path),
            "explicit false disables TUI auto-resume"
        );
        std::fs::write(&path, "auto_resume = true\n").expect("write");
        assert!(auto_resume_enabled(&path));
        std::fs::write(&path, "  auto_resume = false  # desktop preference\n").expect("write");
        assert!(!auto_resume_enabled(&path), "comments are tolerated");
        std::fs::write(&path, "[background]\nauto_resume = false\n").expect("write");
        assert!(
            auto_resume_enabled(&path),
            "a nested table key is not the top-level auto_resume preference"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn tui_auto_resumes_the_idle_displayed_session_when_a_background_shell_finishes() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let session_id = host.session_id;

        // A shell owned by the displayed session exits while the TUI is idle.
        let entry = finish_shell(&host, "TUI_AUTO_DONE\n", false);
        assert_eq!(
            BackgroundShells::global().pending_notice_count(session_id),
            1
        );

        // The completion listener debounces, then wakes the host through the
        // normal background channel.
        let wake = tokio::time::timeout(Duration::from_secs(3), host.bg_rx.recv())
            .await
            .expect("debounced shell completion wake-up")
            .expect("background message");
        assert!(
            matches!(wake, Background::ShellCompleted { session_id: id } if id == session_id),
            "expected a ShellCompleted wake-up"
        );
        assert!(
            !host.state.busy,
            "the TUI is idle before the wake-up is handled"
        );
        host.handle_background(wake).await;
        assert!(host.state.busy, "the auto-resume turn started on the host");

        // The auto turn finishes like any other TUI turn.
        let turn_message = tokio::time::timeout(Duration::from_secs(10), host.bg_rx.recv())
            .await
            .expect("auto-resume turn result")
            .expect("background turn message");
        let (job_id, result) = match turn_message {
            Background::Turn { job_id, result } => (job_id, result),
            _ => panic!("expected a turn result"),
        };
        let outcome = result.expect("auto-resume turn succeeds");
        assert_eq!(outcome.reason, TurnStopReason::Completed);
        assert_eq!(outcome.steps, 1, "one provider step answers the notice");
        assert_eq!(outcome.final_text.as_deref(), Some("TUI auto response"));
        host.handle_background(Background::Turn {
            job_id,
            result: Ok(outcome),
        })
        .await;
        assert!(
            !host.state.busy,
            "the TUI is idle again after the auto turn"
        );

        // Transcript: synthetic notice + model answer, through the same
        // SteerInjected/TextDelta/TurnFinished reducer as a user turn.
        assert!(
            host.state.transcript.iter().any(|entry| matches!(
                entry,
                TranscriptEntry::User { text } if text.contains("TUI_AUTO_DONE") && text.contains("<background-result")
            )),
            "the synthetic completion notice is shown in the TUI transcript: {:?}",
            host.state.transcript
        );
        assert!(
            host.state.transcript.iter().any(|entry| matches!(
                entry,
                TranscriptEntry::Assistant { text, .. } if text.contains("TUI auto response")
            )),
            "the auto turn's assistant answer is shown in the TUI transcript"
        );
        let turn_requests = provider.turn_requests();
        assert_eq!(
            turn_requests.len(),
            1,
            "exactly one auto-resume turn request"
        );
        assert!(turn_requests[0].contains("<background-result"));
        assert!(turn_requests[0].contains("TUI_AUTO_DONE"));
        assert_eq!(
            BackgroundShells::global().pending_notice_count(session_id),
            0,
            "the notice was claimed exactly once"
        );
        assert_eq!(entry.status(), ShellStatus::Exited);
        BackgroundShells::global()
            .shutdown_session(session_id, Duration::from_millis(200))
            .await;
        drop(host);
        provider.shutdown();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn tui_inline_claim_and_busy_sessions_do_not_auto_resume() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let session_id = host.session_id;

        // 1. A notice already claimed inline (bash_wait / bash_kill) must not
        // start a turn even though the completion event still wakes the host.
        let _claimed = finish_shell(&host, "CLAIMED_INLINE\n", true);
        let wake = tokio::time::timeout(Duration::from_secs(3), host.bg_rx.recv())
            .await
            .expect("completion wake-up")
            .expect("background message");
        host.handle_background(wake).await;
        tokio::time::sleep(BACKGROUND_RESUME_DEBOUNCE * 3).await;
        assert!(!host.state.busy, "a claimed notice must not start a turn");
        assert!(
            provider.turn_requests().is_empty(),
            "a claimed notice must not call the provider"
        );

        // 2. A busy TUI (user turn / compaction in progress) never starts an
        // auto-resume turn; the pending notice stays for the next user turn.
        host.state.busy = true;
        let pending = finish_shell(&host, "BUSY_PENDING\n", false);
        let wake = tokio::time::timeout(Duration::from_secs(3), host.bg_rx.recv())
            .await
            .expect("completion wake-up while busy")
            .expect("background message");
        host.handle_background(wake).await;
        tokio::time::sleep(BACKGROUND_RESUME_DEBOUNCE * 3).await;
        assert!(provider.turn_requests().is_empty());
        assert_eq!(
            BackgroundShells::global().pending_notice_count(session_id),
            1,
            "the busy TUI leaves the notice pending: {}",
            pending.id()
        );
        assert!(host.state.busy, "the host stayed busy and started nothing");
        BackgroundShells::global()
            .shutdown_session(session_id, Duration::from_millis(200))
            .await;
        drop(host);
        provider.shutdown();
    }

    // -----------------------------------------------------------------------
    // T98: primary agents + typed custom commands (host-level, loopback SSE)
    // -----------------------------------------------------------------------

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn tui_agent_switch_applies_prompt_model_tools_temperature_permission_and_persists_sidecar(
    ) {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_global_config(
            "[permissions]\nread = \"allow\"\nedit = \"allow\"\nbash = \"allow\"\n",
        );
        fixture.write_workspace_file("greeting.txt", "hello\n");
        fixture.write_project_agent(
            "coach",
            "---\ndescription: Coach\nmode: primary\nmodel: test-cheap\ntools: read, edit\ntemperature: 0.3\npermission:\n  edit: deny\n---\nCOACH PROMPT BODY MARKER\n",
        );
        fixture.write_project_agent(
            "reviewer",
            "---\ndescription: Reviewer\nmode: subagent\n---\nREVIEWER BODY\n",
        );
        let mut host = test_host(&fixture).await;
        let session_id = host.session_id;

        // The picker/validation rows: Build first, custom agents in name order.
        assert_eq!(host.state.active_agent, None);
        assert_eq!(host.state.active_agent_label(), "build");
        let coach = host
            .state
            .agents
            .iter()
            .find(|agent| agent.id == "coach")
            .expect("coach row");
        assert!(coach.primary);
        assert_eq!(coach.description, "Coach");
        assert_eq!(coach.model, "test-cheap");
        assert_eq!(coach.tools, "Only: read, edit");
        let reviewer = host
            .state
            .agents
            .iter()
            .find(|agent| agent.id == "reviewer")
            .expect("reviewer row");
        assert!(!reviewer.primary, "subagent-only agents are not pickable");
        assert_eq!(host.state.primary_agent_indices().len(), 2, "build + coach");

        // 1) `/agent coach` selects + persists the custom primary for next turns.
        submit_draft(&mut host, "/agent coach").await;
        assert_eq!(host.state.active_agent.as_deref(), Some("coach"));
        assert_eq!(host.active_agent.as_deref(), Some("coach"));
        assert_eq!(
            host.runtime
                .repository
                .get_session_agent(session_id)
                .expect("read sidecar"),
            Some("coach".to_owned()),
            "the selection is persisted in the session_agents sidecar"
        );
        assert!(host.state.composer.is_empty());
        assert!(host.state.transcript.iter().any(|entry| matches!(
            entry,
            TranscriptEntry::Notice {
                kind: NoticeKind::Success,
                text
            } if text.contains("Agent switched to `coach`")
        )));

        // 2) The next turn runs with the coach prompt/tools/temperature/model
        //    and its T85 permission map (edit deny) — the scripted edit tool
        //    call is denied without a permission prompt.
        provider.queue(tool_use_sse(
            "toolu_coach_edit",
            "edit",
            &json!({
                "path": "greeting.txt",
                "old_string": "hello",
                "new_string": "changed"
            }),
        ));
        provider.queue(text_sse("COACH_EDIT_BLOCKED"));
        submit_draft(&mut host, "please edit the greeting").await;
        assert!(host.state.busy, "the coach turn is running");
        let outcome = next_turn(&mut host).await;
        assert_eq!(outcome.reason, TurnStopReason::Completed);
        assert_eq!(outcome.steps, 2, "edit step + final reply step");
        assert!(!host.state.busy);

        let requests = provider.turn_requests();
        assert_eq!(requests.len(), 2);
        let first = request_json(&requests[0]);
        assert_eq!(
            request_model(&first),
            "test-cheap",
            "the custom primary's resolved model override is used"
        );
        assert!(
            system_text(&first).contains("COACH PROMPT BODY MARKER"),
            "the custom primary prompt body is applied"
        );
        assert_eq!(
            tool_names(&first),
            vec!["edit".to_owned(), "read".to_owned()],
            "the agent allowlist removes every other tool"
        );
        let temperature = first["temperature"].as_f64().expect("temperature sent");
        assert!(
            (temperature - 0.3).abs() < 1e-6,
            "agent temperature applied: {temperature}"
        );
        assert_eq!(first_user_text(&first), "please edit the greeting");
        // T85 permission map: the projected agent `edit: deny` won over the
        // base global `edit = allow`, blocking the tool without a modal.
        assert!(
            host.state.pending_permission.is_none(),
            "agent deny must not open a permission prompt"
        );
        let edit_card = host
            .state
            .transcript
            .iter()
            .rev()
            .find_map(|entry| match entry {
                TranscriptEntry::Tool(card) if card.name == "edit" => Some(card.clone()),
                _ => None,
            })
            .expect("edit tool card");
        assert_eq!(edit_card.status, ToolStatus::Error);
        assert!(
            edit_card.output.contains("permission denied"),
            "agent permission map denies the edit: {}",
            edit_card.output
        );
        assert_eq!(
            fixture.read_workspace_file("greeting.txt"),
            "hello\n",
            "the denied edit must not change the workspace"
        );
        let second = request_json(&requests[1]);
        assert_eq!(request_model(&second), "test-cheap");
        assert!(
            second.to_string().contains("permission denied"),
            "the denied tool result is sent back to the model"
        );

        // 3) `/agent build` clears the sidecar and restores the Build runner.
        submit_draft(&mut host, "/agent build").await;
        assert_eq!(host.state.active_agent, None);
        assert_eq!(host.active_agent, None);
        assert_eq!(
            host.runtime
                .repository
                .get_session_agent(session_id)
                .expect("read sidecar"),
            None
        );
        provider.queue(text_sse("BUILD_REPLY"));
        submit_draft(&mut host, "hello build").await;
        let outcome = next_turn(&mut host).await;
        assert_eq!(outcome.final_text.as_deref(), Some("BUILD_REPLY"));
        let requests = provider.turn_requests();
        assert_eq!(requests.len(), 3);
        let build = request_json(&requests[2]);
        assert_eq!(request_model(&build), "test-model");
        assert!(
            !system_text(&build).contains("COACH PROMPT BODY MARKER"),
            "Build uses the default prompt, not the custom body"
        );
        let build_tools = tool_names(&build);
        for expected in ["bash", "edit", "read", "subagent", "write"] {
            assert!(
                build_tools.contains(&expected.to_owned()),
                "Build advertises `{expected}` again: {build_tools:?}"
            );
        }

        // 4) Session switch: `/new` resets to Build; loading the old session
        //    restores its persisted primary agent and runner.
        submit_draft(&mut host, "/agent coach").await;
        assert_eq!(host.active_agent.as_deref(), Some("coach"));
        host.new_session();
        assert_eq!(host.state.active_agent, None, "/new resets to Build");
        assert_eq!(host.active_agent, None);
        let new_session_id = host.session_id;
        assert_ne!(new_session_id, session_id);
        host.load_session(session_id).await;
        assert_eq!(host.session_id, session_id);
        assert_eq!(host.state.active_agent.as_deref(), Some("coach"));
        assert_eq!(host.active_agent.as_deref(), Some("coach"));
        assert_eq!(host.state.active_agent_label(), "coach");
        provider.queue(text_sse("RESTORED_COACH_REPLY"));
        submit_draft(&mut host, "restored turn").await;
        let outcome = next_turn(&mut host).await;
        assert_eq!(outcome.final_text.as_deref(), Some("RESTORED_COACH_REPLY"));
        let requests = provider.turn_requests();
        assert_eq!(requests.len(), 4);
        let restored = request_json(&requests[3]);
        assert_eq!(request_model(&restored), "test-cheap");
        assert!(system_text(&restored).contains("COACH PROMPT BODY MARKER"));

        // 5) Restart after deleting the agent: loading the session warns,
        //    falls back to Build and clears the stale sidecar row.
        drop(host);
        std::fs::remove_file(fixture.agent_path("coach")).expect("remove coach agent");
        let mut restarted = test_host(&fixture).await;
        restarted.load_session(session_id).await;
        assert_eq!(restarted.active_agent, None);
        assert_eq!(restarted.state.active_agent, None);
        assert_eq!(
            restarted
                .runtime
                .repository
                .get_session_agent(session_id)
                .expect("read sidecar"),
            None,
            "the stale sidecar row is cleared"
        );
        assert!(
            restarted.state.transcript.iter().any(|entry| matches!(
                entry,
                TranscriptEntry::Notice {
                    kind: NoticeKind::Warning,
                    text
                } if text.contains("no longer loaded") && text.contains("coach")
            )),
            "stale agent fallback warning: {:?}",
            restarted.state.transcript
        );
        provider.queue(text_sse("STALE_BUILD_REPLY"));
        submit_draft(&mut restarted, "after removal").await;
        let outcome = next_turn(&mut restarted).await;
        assert_eq!(outcome.final_text.as_deref(), Some("STALE_BUILD_REPLY"));
        let requests = provider.turn_requests();
        let fallback = request_json(requests.last().expect("fallback request"));
        assert_eq!(request_model(&fallback), "test-model");
        assert!(!system_text(&fallback).contains("COACH PROMPT BODY MARKER"));
        drop(restarted);
        provider.shutdown();
    }

    /// Run one typed custom command turn against the mock provider and return
    /// the outcome plus the request body for this command's single model step.
    async fn command_turn(
        host: &mut Host,
        provider: &MockAnthropic,
        draft: &str,
        reply: &str,
    ) -> (TurnOutcome, Value) {
        let before = provider.turn_requests().len();
        provider.queue(text_sse(reply));
        submit_draft(host, draft).await;
        assert!(
            host.state.busy,
            "typed command `{draft}` should start a turn"
        );
        let outcome = next_turn(host).await;
        let requests = provider.turn_requests();
        assert_eq!(
            requests.len(),
            before + 1,
            "typed command `{draft}` must make exactly one provider request"
        );
        (outcome, request_json(&requests[before]))
    }

    #[tokio::test]
    async fn terminal_fork_copies_turns_settings_and_directories_with_separate_recall() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_global_config("[permissions]\nread = \"allow\"\n");
        fixture.write_project_agent(
            "guide",
            "---\ndescription: Guide\nmode: primary\ntools: read, cd\n---\nExplain",
        );
        fixture.write_workspace_file("project/nested/test.txt", "example");
        let mut host = test_host(&fixture).await;
        let repo = host.runtime.repository.clone();
        let workspace = host.runtime.workspace_key.clone();
        let source = host.session_id;
        host.rename_session(source, "Investigate".into());
        submit_draft(&mut host, "/agent guide").await;
        host_key_plain(&mut host, KeyCode::Tab).await;
        for (prompt, path) in [("first request", "project"), ("second request", "nested")] {
            provider.queue(tool_use_sse(path, "cd", &json!({"path":path})));
            provider.queue(text_sse(&format!("entered {path}")));
            submit_draft(&mut host, prompt).await;
            next_turn(&mut host).await;
        }
        let before = repo.load_messages(source).unwrap();
        assert_eq!(
            repo.session_directory(source, &workspace)
                .unwrap()
                .as_deref(),
            Some("project/nested")
        );
        let sent = provider.turn_requests().len();
        submit_draft(&mut host, "/fork 1").await;
        let prefix = host.session_id;
        assert_ne!(prefix, source, "{:?}", host.state.transcript.last());
        let first = repo.load_messages(prefix).unwrap();
        assert_eq!(first.len() * 2, before.len());
        assert!(first
            .iter()
            .zip(&before)
            .all(|(copy, orig)| copy.parts == orig.parts
                && copy.id != orig.id
                && copy.session_id == prefix));
        assert_eq!(host.state.composer.history(), ["first request"]);
        assert!(host.state.composer.is_empty());
        assert_eq!(
            repo.session_directory(prefix, &workspace)
                .unwrap()
                .as_deref(),
            Some("project")
        );
        assert_eq!(host.state.mode, AgentMode::Plan);
        assert_eq!(host.active_agent.as_deref(), Some("guide"));
        assert_eq!(host.state.session_title, "Investigate (fork)");
        host.load_session(source).await;
        assert_eq!(
            host.state.composer.history(),
            ["first request", "second request"]
        );
        submit_draft(&mut host, "/fork").await;
        assert_eq!(host.session_id, source);
        assert!(fork_picker::draw(&mut host, 110, 26).contains("Full session"));
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(fork_picker::draw(&mut host, 110, 26).contains("Fork full session?"));
        host_key(&mut host, KeyCode::Char('y'), KeyModifiers::CONTROL).await;
        let full = host.session_id;
        assert_ne!(full, source);
        assert_ne!(full, prefix);
        assert_eq!(repo.load_messages(full).unwrap().len(), before.len());
        assert_eq!(
            repo.session_directory(full, &workspace).unwrap().as_deref(),
            Some("project/nested")
        );
        assert_eq!(
            repo.get_session_agent(full).unwrap().as_deref(),
            Some("guide")
        );
        assert_eq!(repo.load_messages(source).unwrap(), before);
        assert_eq!(provider.turn_requests().len(), sent);
        host.load_session(prefix).await;
        assert_eq!(host.state.composer.history(), ["first request"]);
        provider.shutdown();
    }

    #[tokio::test]
    async fn terminal_fork_rejects_bad_turns_and_active_jobs_and_keeps_staged_files() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_workspace_file("report.pdf", "%PDF-1.7");
        let mut host = test_host(&fixture).await;
        let source = host.session_id;
        for draft in ["/fork 0", "/fork 1", "/fork bad", "/fork 1 2", "/fork -1"] {
            submit_draft(&mut host, draft).await;
            assert_eq!(host.session_id, source);
            assert_eq!(host.state.composer.text(), draft);
            assert!(!host.state.busy);
            host.state.composer.clear();
        }
        submit_draft(&mut host, "/attach report.pdf").await;
        submit_draft(&mut host, "/fork").await;
        assert!(host.state.has_files());
        assert_eq!(host.state.composer.text(), "/fork");
        host.state.composer.clear();
        submit_draft(&mut host, "/detach all").await;
        submit_draft(&mut host, "active request").await;
        let active = host.active_job;
        submit_draft(&mut host, "/fork").await;
        assert_eq!(host.active_job, active);
        assert_eq!(host.session_id, source);
        next_turn(&mut host).await;
        assert_eq!(host.state.composer.text(), "/fork");
        assert_eq!(host.runtime.repository.list_sessions().unwrap().len(), 1);
        assert_eq!(provider.turn_requests().len(), 1);
        host.state.composer.clear();
        submit_draft(&mut host, "/new").await;
        assert_ne!(host.session_id, source);
        assert_eq!(provider.turn_requests().len(), 1);
        provider.shutdown();
    }

    #[tokio::test]
    async fn direct_cd_checks_permissions_retains_history_and_recovers_from_a_missing_directory() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_global_config("[permissions]\nread = \"ask\"\n");
        fixture.write_workspace_file("my dir/test.txt", "ok");
        let mut host = test_host(&fixture).await;
        let session = host.session_id;
        let repo = host.runtime.repository.clone();
        let root = host.runtime.workspace_key.clone();
        submit_draft(&mut host, "/cd ../outside").await;
        assert!(finish_local_command(&mut host)
            .await
            .contains("inside this workspace"));
        submit_draft(&mut host, "/cd my dir").await;
        answer_read_prompt(&mut host, &format!("{root}/my dir"), 'x').await;
        host.execute_effect(Effect::CancelTurn).await;
        assert!(finish_local_command(&mut host).await.contains("cancelled"));
        assert_eq!(repo.session_directory(session, &root).unwrap(), None);
        for decision in ['n', 'y'] {
            submit_draft(&mut host, "/cd my dir").await;
            answer_read_prompt(&mut host, &format!("{root}/my dir"), decision).await;
            let notice = finish_local_command(&mut host).await;
            assert!(
                notice.contains(if decision == 'n' { "denied" } else { "my dir" }),
                "{notice}"
            );
            assert_eq!(
                repo.session_directory(session, &root).unwrap().as_deref(),
                (decision == 'y').then_some("my dir")
            );
        }
        std::fs::remove_dir_all(fixture.workspace.join("my dir")).unwrap();
        submit_draft(&mut host, "/cd --reset").await;
        answer_read_prompt(&mut host, &root, 'y').await;
        assert!(finish_local_command(&mut host)
            .await
            .contains("Working directory"));
        assert_eq!(
            repo.session_directory(session, &root).unwrap().as_deref(),
            Some(".")
        );
        assert!(repo.load_messages(session).unwrap().is_empty());
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn direct_cd_obeys_custom_primary_tools_and_keeps_the_draft() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_project_agent("limited", "---\nmode: primary\ntools: read\n---\nReview.");
        let mut host = test_host(&fixture).await;
        submit_draft(&mut host, "/agent limited").await;
        assert_eq!(host.active_agent.as_deref(), Some("limited"));
        submit_draft(&mut host, "/cd --reset").await;
        assert_eq!(host.state.composer.text(), "/cd --reset");
        assert!(host.active_job.is_none());
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn recent_model_cycle_stays_in_workspace_and_wraps_without_reordering_or_sending() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let catalog = fixture.paths.model_catalog.as_ref().unwrap();
        let mut body = std::fs::read_to_string(catalog).unwrap();
        for model in ["third", "worker-only", "another-workspace"] {
            body.push_str(&format!(
                "\n[[models]]\nid = \"{model}\"\nprovider = \"anthropic\"\ncontext_window = 4096\nmax_output = 1024\n"
            ));
        }
        std::fs::write(catalog, body).unwrap();
        let mut host = test_host(&fixture).await;
        host_key_plain(&mut host, KeyCode::F(2)).await;
        assert!(matches!(host.state.overlay, Overlay::Model { .. }));
        host_key_plain(&mut host, KeyCode::Esc).await;
        let repo = host.runtime.repository.clone();
        let workspace = host.runtime.workspace_key.clone();
        for id in ["test-cheap", "third", "deleted"] {
            repo.create_session(&NewSession::new(&workspace, id))
                .unwrap();
        }
        repo.create_session(
            &NewSession::new(&workspace, "worker-only").with_parent_id(host.session_id),
        )
        .unwrap();
        repo.create_session(&NewSession::new("/other", "another-workspace"))
            .unwrap();
        drop(host);

        let mut host = test_host(&fixture).await;
        let expected = ["test-model", "third", "test-cheap"];
        assert_eq!(host.state.recent_models, expected);
        host.state.open_models();
        let screen = rendered_screen(&host.state);
        assert!(screen.contains("recent"));
        assert!(screen.find("third").unwrap() < screen.find("test-cheap").unwrap());
        host_key_plain(&mut host, KeyCode::Esc).await;
        type_into(&mut host.state, "unsent draft");
        for id in ["third", "test-cheap", "test-model"] {
            host_key_plain(&mut host, KeyCode::F(2)).await;
            assert_eq!(host.state.model_id, id);
            assert_eq!(host.runner.config().model.id, id);
            assert_eq!(host.state.recent_models, expected);
            assert_eq!(
                repo.get_session(host.session_id).unwrap().unwrap().model_id,
                id
            );
        }
        host_key(&mut host, KeyCode::F(2), KeyModifiers::SHIFT).await;
        assert_eq!(host.state.model_id, "test-cheap");
        assert_eq!(host.state.composer.text(), "unsent draft");
        host.state.open_models();
        host_key_plain(&mut host, KeyCode::Up).await;
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.model_id, "third");
        assert_eq!(
            host.state.recent_models,
            ["third", "test-model", "test-cheap"]
        );
        host.state.busy = true;
        host_key_plain(&mut host, KeyCode::F(2)).await;
        assert_eq!(host.state.model_id, "third");
        host.state.busy = false;
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn assistant_shortcuts_use_the_active_models_efforts_and_keep_the_plan_draft() {
        use opencode_core::provider::ReasoningEffort;
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let catalog = fixture.paths.model_catalog.as_ref().unwrap();
        let body = std::fs::read_to_string(catalog).unwrap().replace(
            "max_output = 8192",
            "max_output = 8192\nsupports_thinking = true",
        );
        std::fs::write(catalog, body).unwrap();
        fixture.write_project_agent(
            "alpha",
            "---\nmode: primary\nmodel: test-cheap\ntools: read\n---\nReview.",
        );
        fixture.write_project_agent("middle", "---\nmode: subagent\n---\nDelegate.");
        fixture.write_project_agent("omega", "---\nmode: all\n---\nPropose.");
        fixture.write_workspace_file("draft.pdf", "%PDF-1.7\nsource\n%%EOF");
        let mut host = test_host(&fixture).await;
        submit_draft(&mut host, "/attach draft.pdf").await;
        host_key_plain(&mut host, KeyCode::Tab).await;
        let draft = "Check these changes Δ";
        type_into(&mut host.state, draft);
        host_key_plain(&mut host, KeyCode::Left).await;
        let cursor = host.state.composer.cursor();
        host_key(&mut host, KeyCode::Char('t'), KeyModifiers::CONTROL).await;
        assert_eq!(host.runner.config().reasoning_effort, None);
        assert!(rendered_screen(&host.state).contains("no adjustable reasoning"));

        host_key(&mut host, KeyCode::Tab, KeyModifiers::SHIFT).await;
        assert_eq!(host.active_agent.as_deref(), Some("alpha"));
        assert_eq!(host.runner.config().model.id, "test-cheap");
        for effort in [
            Some(ReasoningEffort::Low),
            Some(ReasoningEffort::Medium),
            Some(ReasoningEffort::High),
            Some(ReasoningEffort::XHigh),
            Some(ReasoningEffort::Max),
            None,
        ] {
            host_key(&mut host, KeyCode::Char('t'), KeyModifiers::CONTROL).await;
            assert_eq!(host.runner.config().reasoning_effort, effort);
            assert_eq!(host.runner.mode(), AgentMode::Plan);
            assert_eq!(host.state.composer.cursor(), cursor);
            assert_eq!(host.state.composer.text(), draft);
            assert!(host.state.has_files());
        }
        let repo = host.runtime.repository.clone();
        for (key, expected) in [
            (KeyCode::BackTab, Some("omega")),
            (KeyCode::BackTab, None),
            (KeyCode::F(4), Some("omega")),
        ] {
            host_key_plain(&mut host, key).await;
            assert_eq!(host.active_agent.as_deref(), expected);
            assert_eq!(
                repo.get_session_agent(host.session_id).unwrap().as_deref(),
                expected
            );
            assert_eq!(host.runner.mode(), AgentMode::Plan);
            assert_eq!(host.state.mode, AgentMode::Plan);
            assert_eq!(host.state.composer.text(), draft);
            assert!(host.state.has_files());
        }
        assert!(repo.load_messages(host.session_id).unwrap().is_empty());
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    fn variant_fixture(endpoint: &str) -> TuiFixture {
        let fixture = TuiFixture::new(endpoint);
        let catalog = fixture.paths.model_catalog.as_ref().unwrap();
        let body = std::fs::read_to_string(catalog)
            .unwrap()
            .replace(
                "max_output = 16384",
                "max_output = 16384\nsupports_thinking = true",
            )
            .replace(
                "max_output = 8192",
                "max_output = 8192\nsupports_thinking = true",
            );
        std::fs::write(catalog, body).unwrap();
        fixture.write_global_config("reasoning_effort = 'low'\n");
        fixture.write_project_agent(
            "coach",
            "---\nmode: primary\nmodel: test-cheap\ntools: read\n---\nReview.",
        );
        fixture
    }

    #[tokio::test]
    async fn saved_variants_survive_reopen_per_primary_chat_and_agent_without_leaking_to_commands()
    {
        use opencode_core::ReasoningEffort::{High, Low, Medium};
        let provider = MockAnthropic::start().await;
        let fixture = variant_fixture(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let first = host.session_id;
        submit_draft(&mut host, "/effort high").await;
        assert_eq!(host.runner.config().reasoning_effort, Some(High));
        let source = host.current_session_record().unwrap();
        assert_eq!(
            host.runtime
                .repository
                .session_effort(&source, "build", "test-model")
                .unwrap(),
            Some(Some(High))
        );
        let forced = host
            .runtime
            .runner_for_command(&source, None, Some("test-model"))
            .unwrap();
        let command = host
            .runtime
            .command_subtask_runner(&source, "build", false)
            .unwrap();
        assert_eq!(forced.config().reasoning_effort, Some(Low));
        assert_eq!(command.config().reasoning_effort, Some(Low));
        host.switch_agent(Some("coach".into()));
        assert_eq!(host.runner.config().reasoning_effort, Some(Low));
        assert_eq!(host.runner.config().model.id, "test-cheap");
        host_key(&mut host, KeyCode::Char('t'), KeyModifiers::CONTROL).await;
        assert_eq!(host.runner.config().reasoning_effort, Some(Medium));
        assert_eq!(
            host.runtime
                .repository
                .session_effort(&source, "coach", "test-cheap")
                .unwrap(),
            Some(Some(Medium))
        );
        host.switch_agent(None);
        assert_eq!(host.runner.config().reasoning_effort, Some(High));
        host.new_session();
        let second = host.session_id;
        assert_eq!(host.runner.config().reasoning_effort, Some(Low));
        submit_draft(&mut host, "/variants default").await;
        assert_eq!(host.runner.config().reasoning_effort, None);
        drop(host);

        fixture.write_global_config("reasoning_effort = 'medium'\n");
        let mut host = test_host(&fixture).await;
        host.load_session(second).await;
        assert_eq!(host.runner.config().reasoning_effort, None);
        host.load_session(first).await;
        assert_eq!(host.runner.config().reasoning_effort, Some(High));
        host.switch_agent(Some("coach".into()));
        assert_eq!(host.runner.config().reasoning_effort, Some(Medium));
        host.switch_agent(None);
        host.switch_model("test-cheap".into(), true).await;
        assert_eq!(host.runner.config().model.id, "test-cheap");
        host.switch_model("test-model".into(), true).await;
        assert_eq!(host.runner.config().reasoning_effort, Some(Medium));
        assert_eq!(
            host.runtime
                .repository
                .session_effort(&source, "build", "test-model")
                .unwrap(),
            None
        );
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn variant_reload_keeps_project_and_launch_overrides_out_of_persistent_choices() {
        use opencode_core::ReasoningEffort::{High, Low, Medium};
        let provider = MockAnthropic::start().await;
        let fixture = variant_fixture(&provider.base_url);
        let mut host = test_host(&fixture).await;
        submit_draft(&mut host, "/effort high").await;
        let row = host.current_session_record().unwrap();
        let db = host.runtime.repository.clone();
        let stored = || db.session_effort(&row, "build", "test-model").unwrap();
        let project = std::fs::read_to_string(&fixture.paths.project_config).unwrap();
        fixture.write_workspace_file(
            "opencode.toml",
            &format!("reasoning_effort = 'default'\n{project}"),
        );
        submit_draft(&mut host, "/reload").await;
        assert!(host.runtime.loaded.config.project_effort);
        assert_eq!(host.runner.config().reasoning_effort, None);
        submit_draft(&mut host, "/variants low").await;
        assert_eq!(host.runner.config().reasoning_effort, Some(Low));
        submit_draft(&mut host, "/reload").await;
        assert_eq!(host.runner.config().reasoning_effort, Some(Low));
        assert_eq!(stored(), Some(Some(High)));
        host.new_session();
        assert!(!host.runtime.explicit_variant);
        assert_eq!(host.runner.config().reasoning_effort, None);
        host.load_session(row.id).await;
        assert_eq!(host.runner.config().reasoning_effort, None);
        fixture.write_workspace_file("opencode.toml", &project);
        submit_draft(&mut host, "/reload").await;
        assert_eq!(host.runner.config().reasoning_effort, Some(High));
        drop(host);

        let mut runtime = Runtime::build(fixture.options().runtime_options())
            .await
            .unwrap();
        let originals = (
            runtime.reasoning_effort,
            runtime.loaded.config.reasoning_effort,
        );
        runtime.explicit_variant = true;
        runtime.reasoning_effort = None;
        runtime.loaded.config.reasoning_effort = None;
        let mut host = Host::open(runtime, fixture.options(), Some(row.clone()), None).unwrap();
        host.remember_launch_variant(originals.0, originals.1);
        submit_draft(&mut host, "/reload").await;
        assert_eq!(host.runner.config().reasoning_effort, None);
        assert_eq!(stored(), Some(Some(High)));
        submit_draft(&mut host, "/effort medium").await;
        assert!(!host.runtime.explicit_variant);
        assert_eq!(host.runner.config().reasoning_effort, Some(Medium));
        assert_eq!(stored(), Some(Some(Medium)));
        host.new_session();
        assert_eq!(host.runner.config().reasoning_effort, Some(Low));
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn variant_picker_preserves_the_palette_draft_and_in_program_defaults() {
        use opencode_core::ReasoningEffort::{High, Medium};
        let provider = MockAnthropic::start().await;
        let fixture = variant_fixture(&provider.base_url);
        let runtime = Runtime::build(
            fixture
                .options()
                .runtime_options()
                .with_reasoning_effort(Some(Medium)),
        )
        .await
        .unwrap();
        let mut host = Host::new(runtime, fixture.options()).unwrap();
        host.state.composer.set_text("private Δ draft");
        host.state.composer.move_left();
        let cursor = host.state.composer.cursor();
        assert!(host.runtime.explicit_variant);
        host.execute_effect(Effect::OpenVariants).await;
        host_key_plain(&mut host, KeyCode::Down).await;
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.cursor(), cursor);
        assert_eq!(host.state.composer.text(), "private Δ draft");
        assert_eq!(host.runner.config().reasoning_effort, Some(High));
        assert_eq!(host.runtime.reasoning_effort, Some(Medium));
        host.new_session();
        assert_eq!(host.runner.config().reasoning_effort, Some(Medium));
        assert!(host.runtime.explicit_variant);
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn stale_or_replayed_variant_actions_cannot_overwrite_routes_or_drafts() {
        use opencode_core::ReasoningEffort::{Low, Medium};
        let provider = MockAnthropic::start().await;
        let fixture = variant_fixture(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let cycle = |host: &mut Host| {
            host.state
                .handle_key(
                    KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL),
                    Instant::now(),
                )
                .pop()
                .unwrap()
        };
        let stale = cycle(&mut host);
        host.new_session();
        let row = host.current_session_record().unwrap();
        let db = host.runtime.repository.clone();
        let saved = || db.session_effort(&row, "build", "test-model").unwrap();
        host.execute_effect(stale).await;
        assert_eq!(saved(), None);
        assert_eq!(host.runner.config().reasoning_effort, Some(Low));

        let stale = cycle(&mut host);
        host.switch_agent(Some("coach".into()));
        host.execute_effect(stale).await;
        assert_eq!(host.runner.config().reasoning_effort, Some(Low));
        host.switch_agent(None);
        let replay = cycle(&mut host);
        host.execute_effect(replay.clone()).await;
        host.execute_effect(replay).await;
        assert_eq!(host.runner.config().reasoning_effort, Some(Medium));
        assert_eq!(saved(), Some(Some(Medium)));

        host.state.composer.set_text("/effort high");
        let stale = press_key(&mut host.state, KeyCode::Enter).pop().unwrap();
        host.state.composer.set_text("private edit");
        host.execute_effect(stale).await;
        assert_eq!(host.state.composer.text(), "private edit");
        assert_eq!(saved(), Some(Some(Medium)));

        host.execute_effect(Effect::OpenVariants).await;
        host_key_plain(&mut host, KeyCode::Down).await;
        let stale = press_key(&mut host.state, KeyCode::Enter).pop().unwrap();
        db.set_session_agent(row.id, Some("coach")).unwrap();
        host.execute_effect(stale).await;
        db.set_session_agent(row.id, None).unwrap();
        assert_eq!(saved(), Some(Some(Medium)));
        assert_eq!(host.state.composer.text(), "private edit");

        let stale = cycle(&mut host);
        host.state.cancelling = true;
        host.execute_effect(stale.clone()).await;
        host.state.cancelling = false;
        host.execute_effect(stale).await;
        assert_eq!(saved(), Some(Some(Medium)));
        host.execute_effect(Effect::OpenVariants).await;
        host_key_plain(&mut host, KeyCode::Down).await;
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert_eq!(saved(), Some(Some(Medium)));
        assert_eq!(host.state.composer.text(), "private edit");

        let stale = cycle(&mut host);
        workspace_shortcut(&mut host, 'r').await;
        host.execute_effect(stale).await;
        assert_eq!(saved(), Some(Some(Medium)));

        let stale = cycle(&mut host);
        host.state.workspace_root = fixture.workspace.join("different");
        host.execute_effect(stale).await;
        assert_eq!(saved(), Some(Some(Medium)));
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn terminal_variants_reach_the_active_provider_and_default_resets_per_chat() {
        use opencode_core::provider::ReasoningEffort;
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let catalog = fixture.paths.model_catalog.as_ref().unwrap();
        let body = std::fs::read_to_string(catalog).unwrap().replace(
            "max_output = 16384",
            "max_output = 16384\nsupports_thinking = true",
        );
        std::fs::write(catalog, body).unwrap();
        fixture.write_global_config("reasoning_effort = \"low\"\n");
        let mut host = test_host(&fixture).await;
        assert_eq!(
            host.runner.config().reasoning_effort,
            Some(ReasoningEffort::Low)
        );
        submit_draft(&mut host, "/variants").await;
        assert!(matches!(
            host.state.overlay,
            Overlay::Variants { selected: 1, .. }
        ));
        assert!(rendered_screen(&host.state).contains("Reasoning effort"));
        host_key_plain(&mut host, KeyCode::Down).await;
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(
            host.runner.config().reasoning_effort,
            Some(ReasoningEffort::Medium)
        );
        submit_draft(&mut host, "compute this").await;
        next_turn(&mut host).await;
        assert_eq!(
            request_json(&provider.turn_requests()[0])["thinking"]["budget_tokens"],
            4096
        );
        submit_draft(&mut host, "/effort default").await;
        assert_eq!(host.runner.config().reasoning_effort, None);
        submit_draft(&mut host, "/usage").await;
        assert!(rendered_screen(&host.state).contains("Session usage"));
        submit_draft(&mut host, "/new").await;
        assert_eq!(
            host.runner.config().reasoning_effort,
            Some(ReasoningEffort::Low)
        );
        assert_eq!(provider.turn_requests().len(), 1);
        provider.shutdown();
    }

    #[tokio::test]
    async fn local_command_aliases_preserve_custom_names_and_require_explicit_quit_confirmation() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_command("q", "---\ndescription: shortcut\n---\nCustom query");
        let mut host = test_host(&fixture).await;
        for command in ["/resume", "/continue", "/models", "/agents"] {
            submit_draft(&mut host, command).await;
            match command {
                "/models" => assert!(matches!(host.state.overlay, Overlay::Model { .. })),
                "/agents" => assert!(matches!(host.state.overlay, Overlay::Agent { .. })),
                _ => assert!(matches!(host.state.overlay, Overlay::Sessions { .. })),
            }
            host_key_plain(&mut host, KeyCode::Esc).await;
        }
        submit_draft(&mut host, "/q").await;
        assert_eq!(host.state.composer.text().trim(), "Custom query");
        host.state.composer.clear();
        submit_draft(&mut host, "/exit").await;
        assert!(matches!(host.state.overlay, Overlay::ConfirmExit));
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert!(!host.quitting);
        submit_draft(&mut host, "/quit").await;
        host.state.handle_paste("y");
        assert!(!host.quitting);
        host_key_plain(&mut host, KeyCode::Char('y')).await;
        assert!(host.quitting);
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn startup_editor_text_cannot_launch_a_process_or_override_custom_commands() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        host.submit_initial("/editor retained").await;
        assert!(host.terminal_action.is_none());
        assert_eq!(host.state.composer.text(), "/editor retained");
        assert!(host.state.composer.history().is_empty());
        fixture.write_command("editor", "---\ndescription: Custom\n---\nPrepare a review");
        let mut other = test_host(&fixture).await;
        submit_draft(&mut other, "/editor").await;
        assert!(other.terminal_action.is_none());
        assert_eq!(other.state.composer.text().trim(), "Prepare a review");
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn terminal_skill_picker_filters_live_metadata_and_only_inserts_the_mention() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let add = |id: &str, description: &str| {
            let path = fixture.paths.project_skills_dir.join(id);
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(
                path.join("SKILL.md"),
                format!("---\nname: {id}\ndescription: {description}\n---\nPRIVATE BODY"),
            )
            .unwrap();
        };
        add("lint", "Quick checks");
        add("not a token", "Unsafe directory");
        let mut host = test_host(&fixture).await;
        add("review", "Verify changes");
        submit_draft(&mut host, "/skills VERIFY").await;
        let screen = rendered_screen(&host.state);
        assert!(
            screen.contains("@review") && screen.contains("Verify changes"),
            "{screen}"
        );
        assert!(!screen.contains("PRIVATE BODY") && !screen.contains("@lint"));
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), "@review ");
        let mut held = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        held.kind = crossterm::event::KeyEventKind::Repeat;
        assert!(host.state.handle_key(held, Instant::now()).is_empty());
        host.state.composer.set_text("Résumé\n文書");
        host_key_plain(&mut host, KeyCode::Left).await;
        host_key_plain(&mut host, KeyCode::F(5)).await;
        let screen = rendered_screen(&host.state);
        assert!(screen.contains("@review") && screen.contains("@lint"));
        assert!(!screen.contains("Unsafe directory"));
        host.state.handle_paste("nothing");
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(rendered_screen(&host.state).contains("No matching skills"));
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.composer.text(), "Résumé\n文書");
        host_key_plain(&mut host, KeyCode::F(5)).await;
        host_key_plain(&mut host, KeyCode::Down).await;
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), "Résumé\n文 @review 書");
        host_key_plain(&mut host, KeyCode::F(5)).await;
        host.state.handle_paste("@review");
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), "Résumé\n文 @review 書");
        assert!(host.state.composer.history().is_empty());
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn terminal_skills_preserve_custom_commands_and_drafts_without_a_loader() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_command("skills", "---\ndescription: Custom\n---\nMy command");
        let mut host = test_host(&fixture).await;
        submit_draft(&mut host, "/skills").await;
        assert_eq!(host.state.composer.text().trim(), "My command");
        host_key_plain(&mut host, KeyCode::F(5)).await;
        assert!(host.state.overlay.is_none());
        assert_eq!(host.state.composer.text().trim(), "My command");
        assert!(rendered_screen(&host.state).contains("No skills available"));
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn terminal_rename_parent_and_search_use_local_session_state_only() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_command("timeline", "---\ndescription: Custom\n---\nSaved query");
        let mut host = test_host(&fixture).await;
        let parent = host.session_id;
        let repo = host.runtime.repository.clone();
        submit_draft(&mut host, "/rename  Design chat  ").await;
        assert_eq!(host.state.session_title, "Design chat");
        assert_eq!(
            repo.get_session(parent).unwrap().unwrap().title,
            "Design chat"
        );
        let bad = format!("/rename {}", "x".repeat(121));
        submit_draft(&mut host, &bad).await;
        assert_eq!(host.state.composer.text(), bad);
        assert_eq!(host.state.session_title, "Design chat");
        host.state.composer.clear();
        submit_draft(&mut host, "/timeline").await;
        assert_eq!(host.state.composer.text().trim(), "Saved query");
        host.state.composer.clear();
        let child = repo
            .create_session(
                &NewSession::new(&host.runtime.workspace_key, host.runtime.model.id.clone())
                    .with_parent_id(parent)
                    .with_title("Worker"),
            )
            .unwrap();
        host.load_session(child.id).await;
        submit_draft(&mut host, "/find hidden").await;
        assert!(matches!(host.state.overlay, Overlay::Navigation { .. }));
        host_key_plain(&mut host, KeyCode::Esc).await;
        submit_draft(&mut host, "/parent").await;
        assert_eq!(host.session_id, parent);
        assert_eq!(host.state.session_title, "Design chat");
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn transcript_preferences_are_local_persisted_and_never_become_a_prompt() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_workspace_file("tui-view.json", r#"{"scrollbar":true}"#);
        let mut host = test_host(&fixture).await;
        let original_session = host.session_id;
        let original_model = host.runtime.model.id.clone();
        let original_mode = host.runner.mode();
        let path = host.runtime.loaded.paths.data_dir.join("tui-view.json");
        assert!(!path.exists());
        assert!(!host.state.view.scrollbar);
        host.state.composer.set_text("private-unsent-marker");
        for code in [
            KeyCode::F(3),
            KeyCode::Down,
            KeyCode::Enter,
            KeyCode::Esc,
            KeyCode::F(6),
            KeyCode::F(7),
        ] {
            host.handle_terminal_event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)))
                .await;
        }
        let view = host.state.view;
        assert!(view.scrollbar && view.hide_thinking && view.hide_tool_details);
        assert_eq!(host.state.composer.text(), "private-unsent-marker");
        assert!(host.state.composer.history().is_empty());
        assert_eq!(host.session_id, original_session);
        assert_eq!(host.runtime.model.id, original_model);
        assert_eq!(host.runner.mode(), original_mode);
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(!saved.contains("private-unsent-marker"));
        assert!(!saved.contains(&original_session.to_string()));
        assert!(host
            .runtime
            .repository
            .load_messages(original_session)
            .unwrap()
            .is_empty());
        drop(host);
        let mut reopened = test_host(&fixture).await;
        assert_eq!(reopened.state.view, view);
        submit_draft(&mut reopened, "/view").await;
        assert!(matches!(reopened.state.overlay, Overlay::Transcript { .. }));
        reopened
            .handle_terminal_event(Event::Key(KeyEvent::new(
                KeyCode::Char('r'),
                KeyModifiers::NONE,
            )))
            .await;
        assert_eq!(reopened.state.view, Default::default());
        drop(reopened);
        std::fs::write(path, "{ invalid").unwrap();
        assert_eq!(test_host(&fixture).await.state.view, Default::default());
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn worker_family_navigation_is_ordered_workspace_scoped_and_guarded() {
        use crate::tui::state::RelativeSession;
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let root = host.session_id;
        let repo = host.runtime.repository.clone();
        // Even a malformed cross-workspace family link must not resolve.
        repo.create_session(
            &NewSession::new("another-workspace", "test-model")
                .with_parent_id(root)
                .with_title("foreign worker"),
        )
        .unwrap();
        submit_draft(&mut host, "/child").await;
        assert_eq!(host.session_id, root);
        assert!(rendered_screen(&host.state).contains("no workers"));
        let mut children = [
            saved_session(&host, "Worker one", Some(root)),
            saved_session(&host, "Worker two", Some(root)),
        ];
        children.sort_by_key(|row| (row.created_at, row.id));
        let [first, second] = children;
        let grandchild = saved_session(&host, "Nested worker", Some(second.id));
        host.state.composer.set_text("keep this draft");
        host_key(&mut host, KeyCode::Char('x'), KeyModifiers::CONTROL).await;
        host_key_plain(&mut host, KeyCode::Down).await;
        assert_eq!(host.state.composer.text(), "keep this draft");
        assert_eq!(host.session_id, root);
        host.state.composer.clear();
        host.state.busy = true;
        host_key(&mut host, KeyCode::Char('x'), KeyModifiers::CONTROL).await;
        host_key_plain(&mut host, KeyCode::Down).await;
        assert_eq!(host.session_id, root);
        host.state.busy = false;
        host_key(&mut host, KeyCode::Char('x'), KeyModifiers::CONTROL).await;
        host_key_plain(&mut host, KeyCode::Down).await;
        assert_eq!(host.session_id, first.id);
        assert_eq!(host.state.worker_parent, Some(root));
        submit_draft(&mut host, "/child next").await;
        assert_eq!(host.session_id, second.id);
        host.execute_effect(Effect::OpenRelative {
            session: root,
            relative: RelativeSession::FirstChild,
        })
        .await;
        assert_eq!(host.session_id, second.id);
        submit_draft(&mut host, "/child").await;
        assert_eq!(host.session_id, grandchild.id);
        assert_eq!(host.state.worker_parent, Some(second.id));
        host_key(&mut host, KeyCode::Char('x'), KeyModifiers::CONTROL).await;
        host_key_plain(&mut host, KeyCode::Up).await;
        assert_eq!(host.session_id, second.id);
        submit_draft(&mut host, "/child prev").await;
        assert_eq!(host.session_id, first.id);
        host_key(&mut host, KeyCode::Char('x'), KeyModifiers::CONTROL).await;
        host_key_plain(&mut host, KeyCode::Left).await;
        assert_eq!(host.session_id, second.id);
        host_key(&mut host, KeyCode::Char('x'), KeyModifiers::CONTROL).await;
        host_key_plain(&mut host, KeyCode::Right).await;
        assert_eq!(host.session_id, first.id);
        submit_draft(&mut host, "/parent").await;
        assert_eq!(host.session_id, root);
        assert_eq!(host.state.worker_parent, None);
        assert!(host.state.composer.history().is_empty());
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn worker_transcript_is_inspectable_without_prompt_shortcuts_or_shell_resume() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_command("review", "---\ndescription: Review\n---\nReview $ARGUMENTS");
        let mut host = test_host(&fixture).await;
        let parent = host.session_id;
        let repo = host.runtime.repository.clone();
        let child = repo
            .create_session(
                &NewSession::new(&host.runtime.workspace_key, host.runtime.model.id.clone())
                    .with_parent_id(parent)
                    .with_mode(AgentMode::Explore)
                    .with_title("Inspect worker"),
            )
            .unwrap();
        repo.set_session_agent(child.id, Some("worker-only"))
            .unwrap();
        repo.append_message(&Message::text(
            child.id,
            Role::Assistant,
            "worker transcript content",
            opencode_core::now_millis(),
        ))
        .unwrap();
        let before = repo.get_session(child.id).unwrap();
        host.load_session(child.id).await;
        let screen = rendered_screen(&host.state);
        assert!(
            screen.contains("worker transcript content") && screen.contains("view-only"),
            "{screen}"
        );
        host_key_plain(&mut host, KeyCode::Tab).await;
        assert_eq!(host.state.mode, AgentMode::Explore);
        for draft in [
            "normal prompt",
            "/review private",
            "/agent build",
            "/build",
            "/compact",
            "/attach file.pdf",
        ] {
            host.state.composer.clear();
            submit_draft(&mut host, draft).await;
            assert_eq!(host.state.composer.text(), draft);
            for key in ['q', 's', 'u'] {
                host_key(&mut host, KeyCode::Char(key), KeyModifiers::CONTROL).await;
            }
            host_key_plain(&mut host, KeyCode::F(8)).await;
            assert!(host.state.queued().is_none());
            assert!(!host.state.busy);
            assert!(host.active_job.is_none());
        }
        host.execute_effect(Effect::SendPrompt("do not send".to_owned()))
            .await;
        host.execute_effect(Effect::SetMode(AgentMode::Build)).await;
        host.start_auto_resume_turn();
        assert!(host.active_job.is_none());
        assert_eq!(repo.get_session(child.id).unwrap(), before);
        assert_eq!(repo.load_messages(child.id).unwrap().len(), 1);
        assert_eq!(
            repo.get_session_agent(child.id).unwrap().as_deref(),
            Some("worker-only")
        );
        assert!(provider.turn_requests().is_empty());
        host.load_session(parent).await;
        submit_draft(&mut host, "ordinary parent request").await;
        next_turn(&mut host).await;
        let requests = provider.turn_requests();
        assert_eq!(requests.len(), 1);
        assert!(!requests[0].contains("worker transcript content"));
        provider.shutdown();
    }

    #[tokio::test]
    async fn opencode_subagent_command_uses_a_real_child_and_obeys_plan_mode() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_command(
            "investigate",
            "---\ndescription: Investigate\nagent: explore\nsubagent: true\n---\nReview $ARGUMENTS",
        );
        fixture.write_command(
            "writer",
            "---\ndescription: Writer\nagent: general\nsubagent: true\n---\nEdit $ARGUMENTS",
        );
        let mut host = test_host(&fixture).await;
        let root = host.session_id;
        host_key_plain(&mut host, KeyCode::Tab).await;
        submit_draft(&mut host, "/writer notes").await;
        assert_eq!(host.state.composer.text(), "/writer notes");
        assert!(!host.state.busy);
        assert_eq!(host.runtime.repository.list_sessions().unwrap().len(), 1);
        assert!(provider.turn_requests().is_empty());
        host.state.composer.clear();
        submit_draft(&mut host, "/investigate notes").await;
        assert!(host.state.busy);
        let id = next_subtask(&mut host).await;
        let child = host.runtime.repository.get_session(id).unwrap().unwrap();
        assert_eq!(child.parent_id, Some(root));
        assert_eq!(child.mode, AgentMode::Explore);
        assert_eq!(host.session_id, root);
        assert_eq!(host.state.mode, AgentMode::Plan);
        let requests = provider.turn_requests();
        assert_eq!(requests.len(), 1);
        assert!(requests[0].contains("Review notes"));
        provider.shutdown();
    }

    #[tokio::test]
    async fn command_worker_blocks_writers_in_plan_before_creating_a_child() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_command(
            "worker",
            "---\ndescription: Run a task\nsubtask: true\n---\nTask $ARGUMENTS",
        );
        fixture.write_command(
            "look",
            "---\ndescription: Explore\nagent: explore\nsubtask: true\n---\nLook $ARGUMENTS",
        );
        let mut host = test_host(&fixture).await;
        host_key_plain(&mut host, KeyCode::Tab).await;
        assert_eq!(host.state.mode, AgentMode::Plan);
        submit_draft(&mut host, "/worker edit").await;
        assert_eq!(host.state.composer.text(), "/worker edit");
        assert!(!host.state.busy);
        assert!(host
            .state
            .last_error
            .as_deref()
            .is_some_and(|error| error.contains("read-only")));
        assert!(provider.turn_requests().is_empty());
        assert_eq!(host.runtime.repository.list_sessions().unwrap().len(), 1);
        host.state.composer.clear();
        submit_draft(&mut host, "/look here").await;
        let child = next_subtask(&mut host).await;
        assert_eq!(
            host.runtime
                .repository
                .get_session(child)
                .unwrap()
                .unwrap()
                .mode,
            AgentMode::Explore
        );
        assert_eq!(host.state.mode, AgentMode::Plan);
        provider.shutdown();
    }

    #[tokio::test]
    async fn command_worker_switching_to_plan_stops_a_pending_writer() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_command(
            "worker",
            "---\ndescription: Run a task\nsubtask: true\n---\nTask $ARGUMENTS",
        );
        let mut host = test_host(&fixture).await;
        submit_draft(&mut host, "/worker change").await;
        assert!(host.subtask.is_some());
        host_key_plain(&mut host, KeyCode::Tab).await;
        assert_eq!(host.state.mode, AgentMode::Plan);
        assert!(host.turn_runner.as_ref().unwrap().is_cancelled());
        next_subtask(&mut host).await;
        assert_eq!(host.state.last_stop, Some(TurnStopReason::Cancelled));
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn command_worker_inherits_cwd_isolates_reads_and_preserves_parent_undo_on_step_limit() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_global_config(
            "max_steps_per_turn = 5\n[permissions]\nread = \"allow\"\nedit = \"allow\"\n",
        );
        fixture.write_workspace_file("project/nested/notes.txt", "original\n");
        fixture.write_command(
            "worker",
            "---\ndescription: Run a task\nsubtask: true\n---\nTask $ARGUMENTS",
        );
        let mut host = test_host(&fixture).await;
        host.rename_session(host.session_id, "named".into());
        provider.queue(tool_use_sse("parent-cd", "cd", &json!({"path":"project"})));
        provider.queue(tool_use_sse(
            "parent-read",
            "read",
            &json!({"path":"nested/notes.txt"}),
        ));
        provider.queue(text_sse("read complete"));
        submit_draft(&mut host, "inspect").await;
        next_turn(&mut host).await;
        assert!(provider.turn_requests()[2].contains("original"));
        provider.queue(tool_use_sse(
            "unread",
            "edit",
            &json!({"path":"nested/notes.txt","old_string":"original","new_string":"blocked"}),
        ));
        provider.queue(tool_use_sse("worker-cd", "cd", &json!({"path":"nested"})));
        provider.queue(tool_use_sse(
            "worker-read",
            "read",
            &json!({"path":"notes.txt"}),
        ));
        provider.queue(tool_use_sse(
            "worker-edit",
            "edit",
            &json!({"path":"notes.txt","old_string":"original","new_string":"changed"}),
        ));
        // The earlier edit must remain undoable even if the worker tries
        // another mutation on its reserved final response step.
        provider.queue(tool_use_sse(
            "worker-over-budget",
            "edit",
            &json!({"path":"notes.txt","old_string":"changed","new_string":"over-budget"}),
        ));
        submit_draft(&mut host, "/worker modify").await;
        let child = next_subtask(&mut host).await;
        let repo = &host.runtime.repository;
        let parent = host.session_id;
        let workspace = &host.runtime.workspace_key;
        assert_eq!(
            repo.session_directory(parent, workspace)
                .unwrap()
                .as_deref(),
            Some("project")
        );
        assert_eq!(
            repo.session_directory(child, workspace).unwrap().as_deref(),
            Some("project/nested")
        );
        assert!(repo
            .load_messages(child)
            .unwrap()
            .iter()
            .flat_map(|m| &m.parts)
            .any(|part| matches!(
                part, MessagePart::ToolResult { call_id, output, is_error: true, .. }
                    if call_id == "unread" && output.contains("must be read")
            )));
        assert_eq!(
            fixture.read_workspace_file("project/nested/notes.txt"),
            "changed\n"
        );
        assert_eq!(provider.turn_requests().len(), 3 + 5);
        assert!(repo
            .load_messages(child)
            .unwrap()
            .iter()
            .flat_map(|m| &m.parts)
            .any(|part| matches!(
                part, MessagePart::ToolResult { call_id, output, is_error: true, .. }
                    if call_id == "worker-over-budget" && output.contains("reserved for the final response")
            )));
        let history = repo.load_messages(parent).unwrap();
        let snapshots = repo.list_snapshots(parent).unwrap();
        assert_eq!(snapshots.len(), 1);
        assert!(repo.list_snapshots(child).unwrap().is_empty());
        assert_eq!(snapshots[0].message_id, history[history.len() - 2].id);
        assert!(matches!(&history.last().unwrap().parts[0],
            MessagePart::ToolResult { name, is_error: true, output, .. }
                if name=="subtask" && output.contains("step budget")
        ));
        undo_last_snapshot(&host.runtime, parent).await.unwrap();
        assert_eq!(
            fixture.read_workspace_file("project/nested/notes.txt"),
            "original\n"
        );
        provider.shutdown();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn tui_typed_custom_commands_expand_and_apply_agent_model_plan_overrides() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_global_config(
            "[permissions]\nread = \"allow\"\nedit = \"allow\"\nbash = \"allow\"\n",
        );
        fixture.write_workspace_file("greeting.txt", "hello\n");
        fixture.write_project_agent(
            "coach",
            "---\ndescription: Coach\nmode: primary\nmodel: test-cheap\ntools: read, edit\ntemperature: 0.3\npermission:\n  edit: deny\n---\nCOACH PROMPT BODY MARKER\n",
        );
        fixture.write_project_agent(
            "reviewer",
            "---\ndescription: Reviewer\nmode: subagent\n---\nREVIEWER BODY\n",
        );
        fixture.write_command(
            "review2",
            "---\ndescription: Review with checklist\nargument-hint: <focus>\nagent: coach\n---\nReview this carefully: $ARGUMENTS\n",
        );
        fixture.write_command(
            "compare",
            "---\ndescription: Compare two things\nagent: build\n---\nCompare $1 with $2\n",
        );
        fixture.write_command(
            "standup",
            "---\ndescription: Standup summary\n---\nSummarize today.\n",
        );
        fixture.write_command(
            "cheap",
            "---\ndescription: Cheap model run\nmodel: test-cheap\n---\nRun cheap: $ARGUMENTS\n",
        );
        fixture.write_command(
            "cmodel",
            "---\ndescription: Coach on session model\nagent: coach\nmodel: test-model\n---\nOverride: $ARGUMENTS\n",
        );
        fixture.write_command(
            "plan-review",
            "---\ndescription: Plan review\nagent: plan\n---\nPlan this: $ARGUMENTS\n",
        );
        fixture.write_command(
            "bad-model",
            "---\ndescription: Bad model\nmodel: ghost-model\n---\nNope\n",
        );
        fixture.write_command(
            "bad-agent",
            "---\ndescription: Bad agent\nagent: ghost\n---\nNope\n",
        );
        fixture.write_command(
            "subagent-main",
            "---\ndescription: Subagent as main\nagent: reviewer\n---\nNope\n",
        );
        fixture.write_command(
            "plan-subtask",
            "---\ndescription: Plan subtask\nagent: plan\nsubtask: true\n---\nNope\n",
        );
        fixture.write_command(
            "child",
            "---\ndescription: Child task\nagent: explore\nsubtask: true\n---\nExplore: $ARGUMENTS\n",
        );
        fixture.write_command(
            "coach-child",
            "---\ndescription: Coach child\nagent: coach\nsubtask: true\n---\nCoach child: $ARGUMENTS\n",
        );
        fixture.write_command(
            "general-child",
            "---\ndescription: General cheap child\nagent: general\nmodel: test-cheap\nsubtask: true\n---\nGeneral child: $ARGUMENTS\n",
        );
        let mut host = test_host(&fixture).await;
        let parent_id = host.session_id;
        let command_names: Vec<&str> = host
            .state
            .commands
            .iter()
            .map(|command| command.name.as_str())
            .collect();
        for expected in [
            "review2",
            "compare",
            "standup",
            "cheap",
            "cmodel",
            "plan-review",
            "bad-model",
            "bad-agent",
            "subagent-main",
            "plan-subtask",
            "child",
            "coach-child",
            "general-child",
        ] {
            assert!(
                command_names.contains(&expected),
                "missing command {expected}"
            );
        }
        assert_eq!(host.state.active_agent, None);

        // 1) `agent: coach` on a command: per-invocation custom prompt / tools /
        //    temperature / model, with $ARGUMENTS expanded from quoted args.
        let (outcome, body) = command_turn(
            &mut host,
            &provider,
            "/review2 focus on parser",
            "CMD_REVIEW_REPLY",
        )
        .await;
        assert_eq!(outcome.reason, TurnStopReason::Completed);
        assert_eq!(outcome.final_text.as_deref(), Some("CMD_REVIEW_REPLY"));
        assert_eq!(request_model(&body), "test-cheap");
        assert!(system_text(&body).contains("COACH PROMPT BODY MARKER"));
        assert_eq!(
            tool_names(&body),
            vec!["edit".to_owned(), "read".to_owned()]
        );
        let temperature = body["temperature"].as_f64().expect("temperature sent");
        assert!((temperature - 0.3).abs() < 1e-6, "{temperature}");
        assert_eq!(
            first_user_text(&body),
            "Review this carefully: focus on parser",
            "the expanded prompt is sent instead of the literal `/name args`"
        );
        assert_eq!(
            host.state.active_agent, None,
            "the command agent is per-invocation, not a session selection"
        );
        assert_eq!(
            host.runtime
                .repository
                .get_session_agent(parent_id)
                .expect("read sidecar"),
            None,
            "command overrides never touch the session_agents sidecar"
        );
        let record = host
            .runtime
            .repository
            .get_session(parent_id)
            .expect("read session")
            .expect("session exists");
        assert_eq!(record.model_id, "test-model", "session model unchanged");
        assert_eq!(record.mode, AgentMode::Build, "session mode unchanged");
        assert!(
            host.state.transcript.iter().any(|entry| matches!(
                entry,
                TranscriptEntry::User { text } if text == "Review this carefully: focus on parser"
            )),
            "the expanded prompt is shown as the user entry"
        );
        assert!(
            !host.state.transcript.iter().any(|entry| matches!(
                entry,
                TranscriptEntry::User { text } if text.starts_with("/review2")
            )),
            "the raw `/name args` draft is not shown/sent"
        );

        // 2) `model:` on a command without an agent: the Build turn runs on
        //    the catalog model override while the session model is unchanged.
        let (_, body) = command_turn(&mut host, &provider, "/cheap run this", "CHEAP_REPLY").await;
        assert_eq!(request_model(&body), "test-cheap");
        assert!(!system_text(&body).contains("COACH PROMPT BODY MARKER"));
        assert_eq!(last_user_text(&body), "Run cheap: run this");
        let build_tools = tool_names(&body);
        for expected in ["bash", "edit", "read", "subagent", "write"] {
            assert!(
                build_tools.contains(&expected.to_owned()),
                "Build-shaped tools for /cheap: {build_tools:?}"
            );
        }
        assert_eq!(
            host.runtime
                .repository
                .get_session(parent_id)
                .expect("read session")
                .expect("session")
                .model_id,
            "test-model",
            "the per-invocation model does not persist to the session"
        );

        // 3) Command model wins over the custom agent's own model.
        let (_, body) = command_turn(&mut host, &provider, "/cmodel hi", "CMODEL_REPLY").await;
        assert_eq!(
            request_model(&body),
            "test-model",
            "command `model:` beats the custom agent's `model:`"
        );
        assert!(
            system_text(&body).contains("COACH PROMPT BODY MARKER"),
            "the agent prompt/tools still apply with the forced model"
        );
        assert_eq!(
            tool_names(&body),
            vec!["edit".to_owned(), "read".to_owned()]
        );
        assert_eq!(host.state.active_agent, None);

        // 4) No command `agent:` = the session's active primary agent.
        submit_draft(&mut host, "/agent coach").await;
        assert_eq!(host.active_agent.as_deref(), Some("coach"));
        // A trailing space closes the completion popup so the bare command is
        // submitted (Enter on exact `/standup` prefills the template, T33).
        let (_, body) = command_turn(&mut host, &provider, "/standup ", "STANDUP_REPLY").await;
        assert_eq!(request_model(&body), "test-cheap");
        assert!(
            system_text(&body).contains("COACH PROMPT BODY MARKER"),
            "an empty command agent uses the session's active agent"
        );
        assert_eq!(last_user_text(&body), "Summarize today.");
        assert_eq!(
            host.runtime
                .repository
                .get_session_agent(parent_id)
                .expect("read sidecar")
                .as_deref(),
            Some("coach"),
            "the command does not change the session agent selection"
        );

        // 5) Explicit `agent: build` overrides the session's active agent for
        //    this invocation only, and positional args keep quoted strings
        //    whole: `/compare alpha "two words"` → "Compare alpha with two words".
        let (_, body) = command_turn(
            &mut host,
            &provider,
            "/compare alpha \"two words\"",
            "COMPARE_REPLY",
        )
        .await;
        assert_eq!(request_model(&body), "test-model");
        assert!(!system_text(&body).contains("COACH PROMPT BODY MARKER"));
        assert_eq!(last_user_text(&body), "Compare alpha with two words");
        assert!(tool_names(&body).contains(&"write".to_owned()));
        assert_eq!(
            host.state.active_agent.as_deref(),
            Some("coach"),
            "the command's agent override is per-invocation"
        );
        assert_eq!(
            host.runtime
                .repository
                .get_session_agent(parent_id)
                .expect("read sidecar")
                .as_deref(),
            Some("coach")
        );

        // 6) Append fallback when the template has no placeholder.
        let (_, body) =
            command_turn(&mut host, &provider, "/standup extra notes", "APPEND_REPLY").await;
        assert_eq!(
            last_user_text(&body),
            "Summarize today.\n\nextra notes",
            "args append after a blank line when the template has no placeholder"
        );

        // 7) `agent: plan`: read-only Plan mode for this turn only.
        submit_draft(&mut host, "/agent build").await;
        assert_eq!(host.active_agent, None);
        let (_, body) =
            command_turn(&mut host, &provider, "/plan-review do it", "PLAN_REPLY").await;
        assert_eq!(request_model(&body), "test-model");
        assert!(!system_text(&body).contains("COACH PROMPT BODY MARKER"));
        assert_eq!(last_user_text(&body), "Plan this: do it");
        let plan_tools = tool_names(&body);
        assert!(
            plan_tools.contains(&"read".to_owned()),
            "plan tools: {plan_tools:?}"
        );
        for forbidden in [
            "write",
            "edit",
            "apply_patch",
            "bash",
            "bash_output",
            "bash_wait",
            "bash_kill",
        ] {
            assert!(
                !plan_tools.contains(&forbidden.to_owned()),
                "`agent: plan` must not advertise mutating tool `{forbidden}`: {plan_tools:?}"
            );
        }
        let record = host
            .runtime
            .repository
            .get_session(parent_id)
            .expect("read session")
            .expect("session exists");
        assert_eq!(
            record.mode,
            AgentMode::Build,
            "agent: plan is per-invocation; the session mode stays Build"
        );
        assert_eq!(
            host.state.mode,
            AgentMode::Build,
            "the TUI mode indicator is unchanged by agent: plan"
        );
        assert_eq!(record.model_id, "test-model");

        // 8) Invalid agent/model overrides are rejected before any turn:
        //    error notice, no provider request, no session, composer preserved.
        let requests_before = provider.turn_requests().len();
        let sessions_before = host
            .runtime
            .repository
            .list_sessions()
            .expect("list sessions")
            .len();
        let user_entries = |state: &AppState| {
            state
                .transcript
                .iter()
                .filter(|entry| matches!(entry, TranscriptEntry::User { .. }))
                .count()
        };
        let user_before = user_entries(&host.state);
        for (draft, needle) in [
            (
                "/bad-model go",
                "model `ghost-model` is not in the current catalog",
            ),
            ("/bad-agent go", "agent `ghost` is not loaded"),
            ("/subagent-main go", "subagent-only"),
            ("/plan-subtask go", "cannot run as a subtask"),
        ] {
            submit_draft(&mut host, draft).await;
            assert_eq!(
                host.state.composer.text(),
                draft,
                "composer preserved for editing after `{draft}`"
            );
            assert!(!host.state.busy, "no turn started for `{draft}`");
            assert_eq!(
                provider.turn_requests().len(),
                requests_before,
                "no provider request for `{draft}`"
            );
            assert_eq!(
                host.runtime
                    .repository
                    .list_sessions()
                    .expect("list sessions")
                    .len(),
                sessions_before,
                "no session created for `{draft}`"
            );
            assert_eq!(user_entries(&host.state), user_before, "no user entry");
            assert!(
                host.state.transcript.iter().any(|entry| matches!(
                    entry,
                    TranscriptEntry::Notice {
                        kind: NoticeKind::Error,
                        text
                    } if text.contains("Cannot run") && text.contains(needle)
                )),
                "clean error notice for `{draft}`: {:?}",
                host.state.transcript
            );
            host.state.composer.clear();
            host.state.overlay = Overlay::None;
        }

        // 9) `subtask: true` + `agent: explore`: a real child session runs the
        //    expanded prompt; the parent gets a persisted subtask tool
        //    call/result pair and NO main-model turn.
        let requests_before = provider.turn_requests().len();
        let parent_messages_before = host
            .runtime
            .repository
            .load_messages(parent_id)
            .expect("load parent messages")
            .len();
        provider.queue(text_sse("EXPLORE_CHILD_REPLY"));
        submit_draft(&mut host, "/child notes").await;
        assert!(host.state.busy, "the subtask child is running");
        assert!(
            host.state.transcript.iter().any(|entry| matches!(
                entry,
                TranscriptEntry::Tool(card) if card.name == "subtask" && card.status == ToolStatus::Running
            )),
            "a running subtask card is shown while the child runs"
        );
        let child_id = next_subtask(&mut host).await;
        assert!(
            !host.state.busy,
            "the TUI is idle after the child completes"
        );
        assert_eq!(host.state.last_stop, Some(TurnStopReason::Completed));
        let card = host
            .state
            .transcript
            .iter()
            .rev()
            .find_map(|entry| match entry {
                TranscriptEntry::Tool(card) if card.name == "subtask" => Some(card.clone()),
                _ => None,
            })
            .expect("subtask card");
        assert_eq!(card.status, ToolStatus::Completed);
        assert!(
            card.output.contains("EXPLORE_CHILD_REPLY"),
            "{:?}",
            card.output
        );
        assert!(card.expanded, "the subtask result is visible by default");
        assert!(
            !host.state.transcript.iter().any(|entry| matches!(
                entry,
                TranscriptEntry::Assistant { text, .. } if text.contains("EXPLORE_CHILD_REPLY")
            )),
            "child stream events never enter the parent transcript"
        );
        let child = host
            .runtime
            .repository
            .get_session(child_id)
            .expect("read child")
            .expect("child session exists");
        assert_eq!(child.parent_id, Some(parent_id));
        assert_eq!(child.title, "Child task", "child title from the command");
        assert_eq!(child.mode, AgentMode::Explore);
        assert_eq!(child.model_id, "test-model");
        let child_messages = host
            .runtime
            .repository
            .load_messages(child_id)
            .expect("load child messages");
        assert_eq!(
            child_messages
                .iter()
                .filter_map(|message| match &message.parts[0] {
                    MessagePart::Text { text } if message.role == Role::User => {
                        Some(text.clone())
                    }
                    _ => None,
                })
                .collect::<Vec<_>>(),
            vec!["Explore: notes".to_owned()],
            "the child receives the expanded prompt"
        );
        assert!(child_messages.iter().any(|message| message.parts.iter().any(
            |part| matches!(part, MessagePart::Text { text } if text.contains("EXPLORE_CHILD_REPLY"))
        )));
        let parent_messages = host
            .runtime
            .repository
            .load_messages(parent_id)
            .expect("load parent messages");
        assert_eq!(
            parent_messages.len(),
            parent_messages_before + 2,
            "exactly a subtask tool call + tool result appended to the parent transcript"
        );
        let parent_pair = &parent_messages[parent_messages.len() - 2..];
        assert_eq!(parent_pair[0].role, Role::Assistant);
        assert_eq!(parent_pair[1].role, Role::Tool);
        let (call_name, call_args) = parent_pair[0]
            .parts
            .iter()
            .find_map(|part| match part {
                MessagePart::ToolCall {
                    name, arguments, ..
                } => Some((name.clone(), arguments.clone())),
                _ => None,
            })
            .expect("subtask tool call part");
        assert_eq!(call_name, "subtask");
        assert_eq!(call_args["agent"], "explore");
        assert_eq!(call_args["model"], "test-model");
        assert_eq!(call_args["session_id"], child_id.to_string());
        assert_eq!(call_args["prompt"], "Explore: notes");
        let (result_output, result_error) = parent_pair[1]
            .parts
            .iter()
            .find_map(|part| match part {
                MessagePart::ToolResult {
                    output, is_error, ..
                } => Some((output.clone(), *is_error)),
                _ => None,
            })
            .expect("subtask tool result part");
        assert!(!result_error, "successful subtask result is not an error");
        assert!(result_output.contains("EXPLORE_CHILD_REPLY"));
        assert!(
            parent_pair.iter().all(|message| !message
                .parts
                .iter()
                .any(|part| matches!(part, MessagePart::Text { .. }))),
            "no parent main-model assistant text turn was appended for the subtask"
        );
        let requests = provider.turn_requests();
        assert_eq!(
            requests.len(),
            requests_before + 1,
            "exactly one child provider request and no parent request"
        );
        let body = request_json(&requests[requests_before]);
        assert_eq!(request_model(&body), "test-model");
        assert!(system_text(&body).contains("You are a read-only Explore subagent"));
        assert!(first_user_text(&body).contains("Explore: notes"));
        let child_tools = tool_names(&body);
        for forbidden in ["write", "edit", "bash", "subagent"] {
            assert!(
                !child_tools.contains(&forbidden.to_owned()),
                "explore child must not advertise `{forbidden}`: {child_tools:?}"
            );
        }
        assert_eq!(
            host.runtime
                .repository
                .get_session_agent(parent_id)
                .expect("read sidecar"),
            None,
            "the parent sidecar is unchanged by a subtask"
        );

        // 10) Custom primary child (`agent: coach`, subtask): own prompt,
        //     model, tools, temperature and T85 permission map (edit deny);
        //     the parent still only gets the subtask tool pair.
        let before = provider.turn_requests().len();
        let parent_messages_before = host
            .runtime
            .repository
            .load_messages(parent_id)
            .expect("load parent messages")
            .len();
        provider.queue(tool_use_sse(
            "toolu_child_edit",
            "edit",
            &json!({
                "path": "greeting.txt",
                "old_string": "hello",
                "new_string": "changed"
            }),
        ));
        provider.queue(text_sse("COACH_CHILD_REPLY"));
        submit_draft(&mut host, "/coach-child do the thing").await;
        let child_id = next_subtask(&mut host).await;
        let requests = provider.turn_requests();
        assert_eq!(
            requests.len(),
            before + 2,
            "two child steps (denied edit + final answer), zero parent requests"
        );
        for body in &requests[before..] {
            let parsed = request_json(body);
            assert_eq!(request_model(&parsed), "test-cheap");
            assert!(system_text(&parsed).contains("COACH PROMPT BODY MARKER"));
            assert_eq!(
                tool_names(&parsed),
                vec!["edit".to_owned(), "read".to_owned()],
                "subtask child tools exclude subagent and unrelated tools"
            );
            let temperature = parsed["temperature"].as_f64().expect("temperature sent");
            assert!((temperature - 0.3).abs() < 1e-6, "{temperature}");
            assert!(parsed.to_string().contains("Coach child: do the thing"));
        }
        let child = host
            .runtime
            .repository
            .get_session(child_id)
            .expect("read child")
            .expect("child session exists");
        assert_eq!(child.model_id, "test-cheap");
        assert_eq!(
            child.mode,
            AgentMode::Build,
            "a read+edit custom child is write-capable"
        );
        assert_eq!(
            host.runtime
                .repository
                .get_session_agent(child_id)
                .expect("read child sidecar")
                .as_deref(),
            Some("coach"),
            "the custom primary child keeps its selection if opened later"
        );
        assert!(
            host.state.pending_permission.is_none(),
            "the child's agent permission deny needs no permission modal"
        );
        assert_eq!(
            fixture.read_workspace_file("greeting.txt"),
            "hello\n",
            "the child's denied edit must not change the workspace"
        );
        let child_messages = host
            .runtime
            .repository
            .load_messages(child_id)
            .expect("load child messages");
        assert!(child_messages
            .iter()
            .any(|message| message.parts.iter().any(|part| matches!(
                part,
                MessagePart::ToolResult {
                    is_error: true,
                    output,
                    ..
                } if output.contains("permission denied")
            ))));
        let card = host
            .state
            .transcript
            .iter()
            .rev()
            .find_map(|entry| match entry {
                TranscriptEntry::Tool(card) if card.name == "subtask" => Some(card.clone()),
                _ => None,
            })
            .expect("coach child card");
        assert!(card.output.contains("COACH_CHILD_REPLY"));
        let parent_messages = host
            .runtime
            .repository
            .load_messages(parent_id)
            .expect("load parent messages");
        assert_eq!(
            parent_messages.len(),
            parent_messages_before + 2,
            "a second subtask tool pair appended to the parent, still no parent main turn"
        );
        let parent_pair = &parent_messages[parent_messages.len() - 2..];
        assert_eq!(parent_pair[0].role, Role::Assistant);
        assert_eq!(parent_pair[1].role, Role::Tool);
        assert!(parent_pair.iter().all(|message| !message
            .parts
            .iter()
            .any(|part| matches!(part, MessagePart::Text { .. }))));

        // 11) `agent: general` with a command `model:` override on a subtask:
        //     the command model wins; the child gets the General prompt and a
        //     write-capable toolset without `subagent`.
        let before = provider.turn_requests().len();
        provider.queue(text_sse("GENERAL_CHILD_REPLY"));
        submit_draft(&mut host, "/general-child now").await;
        let child_id = next_subtask(&mut host).await;
        let requests = provider.turn_requests();
        assert_eq!(requests.len(), before + 1);
        let body = request_json(&requests[before]);
        assert_eq!(
            request_model(&body),
            "test-cheap",
            "the command model override applies to the child task"
        );
        assert!(system_text(&body).contains("You are a General subagent"));
        assert!(first_user_text(&body).contains("General child: now"));
        let general_tools = tool_names(&body);
        assert!(
            general_tools.contains(&"write".to_owned()),
            "general child tools: {general_tools:?}"
        );
        assert!(
            !general_tools.contains(&"subagent".to_owned()),
            "general child must not recurse: {general_tools:?}"
        );
        let child = host
            .runtime
            .repository
            .get_session(child_id)
            .expect("read child")
            .expect("child session exists");
        assert_eq!(child.model_id, "test-cheap");
        assert_eq!(child.mode, AgentMode::Build);
        assert_eq!(child.title, "General cheap child");
        assert_eq!(
            host.runtime
                .repository
                .get_session_agent(parent_id)
                .expect("read sidecar"),
            None
        );
        drop(host);
        provider.shutdown();
    }

    // --- T101: interactive ask-user `question` flow (real runtime + SSE) ----

    /// The persisted non-error `question` tool result output for the displayed
    /// session (the `MessagePart::ToolResult` shape, same as desktop T43).
    fn persisted_question_result(host: &Host) -> (String, bool) {
        let messages = host
            .runtime
            .repository
            .load_messages(host.session_id)
            .expect("load persisted messages");
        messages
            .iter()
            .flat_map(|message| message.parts.iter())
            .find_map(|part| match part {
                MessagePart::ToolResult {
                    name,
                    output,
                    is_error,
                    ..
                } if name == "question" => Some((output.clone(), *is_error)),
                _ => None,
            })
            .expect("question tool result persisted")
    }

    fn question_tool_card(host: &Host) -> Option<crate::tui::state::ToolCard> {
        host.state
            .transcript
            .iter()
            .rev()
            .find_map(|entry| match entry {
                TranscriptEntry::Tool(card) if card.name == "question" => Some((**card).clone()),
                _ => None,
            })
    }

    /// Two questions in one call: Q1 single-select with descriptions, Q2
    /// multi-select plus Other… (“SSO”). The turn blocks on the form without
    /// another provider step, the same turn resumes with the model-facing
    /// answers, the next request carries them, and the transcript persists the
    /// question tool call + non-error result.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn tui_question_two_questions_answer_resumes_the_same_turn_and_reaches_the_next_request()
    {
        let provider = MockAnthropic::start_scripted(vec![
            tool_use_sse("call-q-answer", "question", &question_args_two()),
            text_sse("Great - I will use Svelte with Auth, Search and SSO."),
        ])
        .await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        submit_draft(&mut host, "Help me choose a stack").await;

        let pending = next_question_modal(&mut host).await;
        assert_eq!(host.state.session_id, Some(pending.session_id));
        assert_eq!(pending.call_id, "call-q-answer");
        assert_eq!(pending.questions.len(), 2);
        assert_eq!(pending.questions[0].header.as_deref(), Some("Framework"));
        assert!(!pending.questions[0].multiple);
        assert!(pending.questions[0].custom);
        assert!(pending.questions[1].multiple);
        assert_eq!(
            pending.questions[1]
                .options
                .iter()
                .map(|option| option.label.as_str())
                .collect::<Vec<_>>(),
            vec!["Auth", "Billing", "Search"]
        );
        assert!(host.state.busy, "the same turn keeps running while waiting");
        assert_eq!(host.questions.pending().len(), 1);
        let modal = host.state.pending_question.as_ref().expect("question form");
        assert_eq!(modal.progress_label(), "Question 1 of 2");
        assert!(host.state.composer.is_empty());

        // The question tool is advertised to the model and the turn is blocked:
        // no second provider step happens until the user answers.
        tokio::time::sleep(Duration::from_millis(80)).await;
        let requests = provider.turn_requests();
        assert_eq!(
            requests.len(),
            1,
            "the next provider step must wait for the user's answer"
        );
        assert!(
            tool_names(&request_json(&requests[0])).contains(&"question".to_owned()),
            "interactive TUI advertises the question tool"
        );
        host.drain_events();
        let card = question_tool_card(&host).expect("running question tool card");
        assert_eq!(card.status, ToolStatus::Running);
        assert_eq!(host.questions.pending().len(), 1);

        // Q1: Down highlights Svelte, Space selects it, Enter advances to Q2.
        host_key_plain(&mut host, KeyCode::Down).await;
        host_key_plain(&mut host, KeyCode::Char(' ')).await;
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(
            host.state
                .pending_question
                .as_ref()
                .map(|modal| modal.index),
            Some(1),
            "Enter on Q1 advances to Q2 without submitting yet"
        );
        assert!(host
            .state
            .pending_question
            .as_ref()
            .is_some_and(|modal| modal.error.is_none()));
        assert_eq!(provider.turn_requests().len(), 1);

        // Q2: Space toggles Auth; Down, Down, Space toggles Search; Down to
        // Other…, Enter opens the editor, type SSO; Enter submits everything.
        host_key_plain(&mut host, KeyCode::Char(' ')).await;
        host_key_plain(&mut host, KeyCode::Down).await;
        host_key_plain(&mut host, KeyCode::Down).await;
        host_key_plain(&mut host, KeyCode::Char(' ')).await;
        host_key_plain(&mut host, KeyCode::Down).await;
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(host
            .state
            .pending_question
            .as_ref()
            .is_some_and(|modal| modal.editing_custom));
        host_type(&mut host, "SSO").await;
        assert_eq!(host.state.composer.text(), "", "typing goes to Other… only");
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(
            host.state.pending_question.is_none(),
            "the broker's answered resolution closes the form"
        );
        assert!(host.questions.pending().is_empty());

        let outcome = next_turn(&mut host).await;
        assert_eq!(
            outcome.reason,
            TurnStopReason::Completed,
            "the same turn continues after the answer"
        );
        assert_eq!(outcome.steps, 2, "question step + final answer step");
        assert_eq!(
            outcome.final_text.as_deref(),
            Some("Great - I will use Svelte with Auth, Search and SSO.")
        );
        assert!(!host.state.busy);
        assert!(host.state.pending_question.is_none());

        // The resumed request carries the desktop-identical answer text.
        let requests = provider.turn_requests();
        assert_eq!(requests.len(), 2, "question step + final step");
        let second = &requests[1];
        assert!(
            second.contains("User has answered your questions"),
            "answer text missing from the resumed request: {second}"
        );
        assert!(
            second.contains(r#"\"Which framework should we use?\"=\"Svelte\""#),
            "single-select answer missing: {second}"
        );
        assert!(
            second.contains(r#"\"Which features do you want?\"=\"Auth, Search, SSO\""#),
            "multi-select + custom answer missing: {second}"
        );
        assert!(second.contains("You can now continue with the user's answers in mind."));

        // Persisted transcript: non-error question tool result with the
        // answers, the completed card, and the model's final prose.
        let (output, is_error) = persisted_question_result(&host);
        assert!(!is_error, "an answered question result is not an error");
        assert!(
            output.contains(r#""Which framework should we use?"="Svelte""#),
            "{output}"
        );
        assert!(
            output.contains(r#""Which features do you want?"="Auth, Search, SSO""#),
            "{output}"
        );
        let card = question_tool_card(&host).expect("completed question tool card");
        assert_eq!(card.status, ToolStatus::Completed);
        assert!(card.output.contains("Auth, Search, SSO"));
        let messages = host
            .runtime
            .repository
            .load_messages(host.session_id)
            .expect("load messages");
        let question_calls = messages
            .iter()
            .flat_map(|message| message.parts.iter())
            .filter(|part| matches!(part, MessagePart::ToolCall { name, .. } if name == "question"))
            .count();
        assert_eq!(question_calls, 1);
        let assistant_text: String = messages
            .iter()
            .filter(|message| message.role == Role::Assistant)
            .flat_map(|message| message.parts.iter())
            .filter_map(|part| match part {
                MessagePart::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            assistant_text,
            "Great - I will use Svelte with Auth, Search and SSO."
        );

        // Reloading the session rebuilds the transcript from persisted messages:
        // the question call/result comes back as a completed tool card and no
        // live form is restored from history.
        let session_id = host.session_id;
        host.load_session(session_id).await;
        assert!(
            host.state.pending_question.is_none(),
            "a reload never resurrects a live question form"
        );
        let reloaded = question_tool_card(&host).expect("question card after session reload");
        assert_eq!(reloaded.status, ToolStatus::Completed);
        assert!(reloaded.output.contains("Auth, Search, SSO"));
        assert!(host.state.transcript.iter().any(|entry| matches!(
            entry,
            TranscriptEntry::Assistant { text, .. }
                if text.contains("Great - I will use Svelte with Auth, Search and SSO.")
        )));

        drop(host);
        provider.shutdown();
    }

    /// Esc skips the form: the tool returns a normal (non-error) declined
    /// result, the turn continues (steps still 2), and the model sees the
    /// decline instead of an "answered" message.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn tui_question_skip_continues_the_turn_with_a_declined_result() {
        let provider = MockAnthropic::start_scripted(vec![
            tool_use_sse(
                "call-q-skip",
                "question",
                &json!({"questions": [{
                    "question": "Proceed with the refactor?",
                    "header": "Confirm",
                    "options": [{"label": "Yes"}, {"label": "No"}]
                }]}),
            ),
            text_sse("Understood - I will proceed carefully on my own."),
        ])
        .await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        submit_draft(&mut host, "refactor the module").await;

        let pending = next_question_modal(&mut host).await;
        assert_eq!(pending.questions.len(), 1);
        assert_eq!(pending.questions[0].header.as_deref(), Some("Confirm"));
        assert!(!host.state.cancelling);

        // Esc (outside the Other… editor) skips the whole form.
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert!(host.state.pending_question.is_none(), "Esc closes the form");
        assert!(host.questions.pending().is_empty());
        assert!(!host.state.cancelling, "skip is not a cancel");

        let outcome = next_turn(&mut host).await;
        assert_eq!(outcome.reason, TurnStopReason::Completed);
        assert_eq!(outcome.steps, 2, "skip resumes the same turn");
        let requests = provider.turn_requests();
        assert_eq!(requests.len(), 2);
        let second = &requests[1];
        assert!(
            second.contains("The user declined to answer your questions"),
            "declined text missing: {second}"
        );
        assert!(second.contains("Proceed with the refactor?"));
        assert!(second.contains("Unanswered"));
        assert!(!second.contains("User has answered your questions"));

        let (output, is_error) = persisted_question_result(&host);
        assert!(!is_error, "a skipped question is a normal non-error result");
        assert!(output.starts_with("The user declined to answer your questions"));
        assert!(output.contains("Continue with your best judgment"));
        let card = question_tool_card(&host).expect("skipped question tool card");
        assert_eq!(card.status, ToolStatus::Completed);

        drop(host);
        provider.shutdown();
    }

    /// Ctrl+C in the form cancels the turn through the existing path: the
    /// broker resolves the pending wait as cancelled, the turn ends
    /// `Cancelled` (no hang), the stale id is gone, and the next prompt runs on
    /// the rebuilt runner.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn tui_question_ctrl_c_cancels_the_turn_and_the_next_prompt_still_runs() {
        let provider = MockAnthropic::start_scripted(vec![
            tool_use_sse("call-q-cancel", "question", &question_args_two()),
            text_sse("Next turn works."),
        ])
        .await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        submit_draft(&mut host, "ask me something").await;

        let pending = next_question_modal(&mut host).await;
        assert!(host.state.busy);
        host_key(&mut host, KeyCode::Char('c'), KeyModifiers::CONTROL).await;
        assert!(host.state.pending_question.is_none());
        assert!(host.state.cancelling);
        assert!(
            host.questions.pending().is_empty(),
            "CancelTurn resolves broker waits"
        );

        let outcome = next_turn(&mut host).await;
        assert_eq!(
            outcome.reason,
            TurnStopReason::Cancelled,
            "cancelling the form cancels the turn"
        );
        assert!(!host.state.busy);
        assert_eq!(
            provider.turn_requests().len(),
            1,
            "no provider step was requested while the form waited"
        );

        // The stale id can no longer be answered.
        let stale_id = pending.id;
        let error = host
            .questions
            .answer(
                stale_id,
                &[
                    QuestionAnswerInput {
                        selected: vec![0],
                        custom: None,
                    },
                    QuestionAnswerInput {
                        selected: vec![0],
                        custom: None,
                    },
                ],
            )
            .expect_err("stale question id after cancel");
        assert!(error.to_string().contains("no longer pending"), "{error}");

        // The next prompt runs normally; the cancelled question never leaks
        // answers or a waiting form into it.
        submit_draft(&mut host, "hello again").await;
        let outcome = next_turn(&mut host).await;
        assert_eq!(outcome.reason, TurnStopReason::Completed);
        assert_eq!(outcome.final_text.as_deref(), Some("Next turn works."));
        assert!(host.state.pending_question.is_none());
        let requests = provider.turn_requests();
        assert_eq!(requests.len(), 2);
        let second = &request_json(&requests[1]);
        assert!(last_user_text(second).contains("hello again"));
        assert!(!requests[1].contains("User has answered your questions"));

        drop(host);
        provider.shutdown();
    }

    /// Plan mode is read-only but still advertises `question`; answering the
    /// form resumes the same turn and the next request carries the answer.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn tui_question_is_offered_and_answered_in_plan_mode() {
        let provider = MockAnthropic::start_scripted(vec![
            tool_use_sse("call-q-plan", "question", &question_args_one()),
            text_sse("The plan will cover the runtime first."),
        ])
        .await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;

        // Tab toggles BUILD -> PLAN for the idle runner.
        host_key_plain(&mut host, KeyCode::Tab).await;
        assert_eq!(host.state.mode, AgentMode::Plan);
        assert_eq!(host.runner.mode(), AgentMode::Plan);

        submit_draft(&mut host, "plan the work").await;
        let _pending = next_question_modal(&mut host).await;
        let requests = provider.turn_requests();
        assert_eq!(requests.len(), 1);
        let tools = tool_names(&request_json(&requests[0]));
        assert!(
            tools.contains(&"question".to_owned()),
            "Plan advertises the read-only question tool: {tools:?}"
        );
        assert!(
            !tools.contains(&"write".to_owned()),
            "Plan stays read-only: {tools:?}"
        );
        assert!(
            !tools.contains(&"edit".to_owned()),
            "Plan stays read-only: {tools:?}"
        );
        assert!(
            !tools.contains(&"bash".to_owned()),
            "Plan stays read-only: {tools:?}"
        );

        // Enter on the highlighted single-select option selects + submits it.
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(host.state.pending_question.is_none());
        let outcome = next_turn(&mut host).await;
        assert_eq!(outcome.reason, TurnStopReason::Completed);
        let requests = provider.turn_requests();
        assert_eq!(requests.len(), 2);
        assert!(
            requests[1].contains(r#"\"Which area should the plan cover first?\"=\"Runtime\""#),
            "plan-mode answer missing from the resumed request: {}",
            requests[1]
        );
        assert!(requests[1].contains("User has answered your questions"));

        drop(host);
        provider.shutdown();
    }

    /// Explore mode (read-only, no `subagent`) still advertises `question` and
    /// a read-only turn can pause for the user and continue with the answer.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn tui_question_is_offered_and_answered_in_explore_mode() {
        let provider = MockAnthropic::start_scripted(vec![
            tool_use_sse("call-q-explore", "question", &question_args_one()),
            text_sse("Explore answer received; read-only findings follow."),
        ])
        .await;
        let fixture = TuiFixture::new(&provider.base_url);
        let options = fixture.options().with_mode(AgentMode::Explore);
        let runtime = Runtime::build(options.runtime_options())
            .await
            .expect("build Explore runtime");
        let mut host = Host::new(runtime, options).expect("build Explore host");
        assert_eq!(host.state.mode, AgentMode::Explore);

        submit_draft(&mut host, "explore and ask me first").await;
        let _pending = next_question_modal(&mut host).await;
        let requests = provider.turn_requests();
        assert_eq!(requests.len(), 1);
        let tools = tool_names(&request_json(&requests[0]));
        assert!(
            tools.contains(&"question".to_owned()),
            "Explore advertises the read-only question tool: {tools:?}"
        );
        assert!(
            !tools.contains(&"write".to_owned()),
            "Explore stays read-only: {tools:?}"
        );
        assert!(
            !tools.contains(&"subagent".to_owned()),
            "Explore never gets the subagent tool: {tools:?}"
        );

        host_key_plain(&mut host, KeyCode::Enter).await;
        let outcome = next_turn(&mut host).await;
        assert_eq!(outcome.reason, TurnStopReason::Completed);
        let requests = provider.turn_requests();
        assert_eq!(requests.len(), 2);
        assert!(
            requests[1].contains(r#"\"Which area should the plan cover first?\"=\"Runtime\""#),
            "Explore answer missing from the resumed request: {}",
            requests[1]
        );

        drop(host);
        provider.shutdown();
    }

    /// A custom primary agent inherits the `question` tool unless its `tools`
    /// allowlist excludes it; an allowlist that includes `question` keeps it
    /// and the form still resumes the turn.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn tui_question_follows_custom_primary_agent_tool_policy() {
        let provider = MockAnthropic::start_scripted(vec![
            text_sse("COACH_WITHOUT_QUESTION"),
            tool_use_sse("call-q-coach", "question", &question_args_one()),
            text_sse("COACH_WITH_QUESTION_ANSWERED"),
        ])
        .await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_project_agent(
            "reader",
            "---\ndescription: Read only coach\nmode: primary\ntools: read, glob\n---\nREADER PROMPT\n",
        );
        fixture.write_project_agent(
            "asker",
            "---\ndescription: Asking coach\nmode: primary\ntools: read, question\n---\nASKER PROMPT\n",
        );
        let mut host = test_host(&fixture).await;

        // `/agent reader` allowlist excludes question: the request advertises
        // only read + glob (plus the runner's subagent is disabled by the policy).
        submit_draft(&mut host, "/agent reader").await;
        assert_eq!(host.state.active_agent.as_deref(), Some("reader"));
        submit_draft(&mut host, "review quietly").await;
        let outcome = next_turn(&mut host).await;
        assert_eq!(outcome.reason, TurnStopReason::Completed);
        let requests = provider.turn_requests();
        assert_eq!(requests.len(), 1);
        let tools = tool_names(&request_json(&requests[0]));
        assert!(
            !tools.contains(&"question".to_owned()),
            "reader excludes question: {tools:?}"
        );
        assert!(
            tools.contains(&"read".to_owned()),
            "reader keeps read: {tools:?}"
        );

        // `/agent asker` allowlist includes question: it is advertised and the
        // form resumes the same turn.
        submit_draft(&mut host, "/agent asker").await;
        assert_eq!(host.state.active_agent.as_deref(), Some("asker"));
        submit_draft(&mut host, "ask me and continue").await;
        let _pending = next_question_modal(&mut host).await;
        let requests = provider.turn_requests();
        assert_eq!(requests.len(), 2);
        let tools = tool_names(&request_json(&requests[1]));
        assert!(
            tools.contains(&"question".to_owned()),
            "asker includes question: {tools:?}"
        );
        assert!(
            tools.contains(&"read".to_owned()),
            "asker includes read: {tools:?}"
        );
        host_key_plain(&mut host, KeyCode::Enter).await;
        let outcome = next_turn(&mut host).await;
        assert_eq!(outcome.reason, TurnStopReason::Completed);
        assert_eq!(
            outcome.final_text.as_deref(),
            Some("COACH_WITH_QUESTION_ANSWERED")
        );
        assert!(provider.turn_requests()[2].contains("User has answered your questions"));

        drop(host);
        provider.shutdown();
    }

    /// Headless/plain `Runtime::build` (what `opencode-rs run`, CLI commands and
    /// direct runtime tests use) never registers `question`: a scripted
    /// provider call to it is the normal unknown-tool error and the turn
    /// continues without hanging. Only the interactive host attaches the tool.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn tui_question_tool_is_absent_from_plain_runtime_runners_and_headless_turns() {
        let provider = MockAnthropic::start_scripted(vec![
            tool_use_sse("call-q-headless", "question", &question_args_one()),
            text_sse("Headless continued without a question UI."),
        ])
        .await;
        let fixture = TuiFixture::new(&provider.base_url);

        // Mirror headless `run`: NonInteractive permission mode, plain
        // Runtime::build, no TUI host.
        let mut runtime_options = fixture.options().runtime_options();
        runtime_options.permission_mode =
            opencode_core::permission::engine::PermissionMode::NonInteractive;
        let runtime = Runtime::build(runtime_options)
            .await
            .expect("build headless runtime");
        let live_names: Vec<String> = runtime
            .live_tools()
            .iter()
            .map(|tool| tool.name().to_owned())
            .collect();
        assert!(
            !live_names.iter().any(|name| name == "question"),
            "plain Runtime::build must not register question: {live_names:?}"
        );
        let session = runtime.create_session().expect("create session");
        let runner = runtime.runner_for(&session);
        assert!(
            !runner
                .config()
                .tools
                .iter()
                .any(|tool| tool.name() == "question"),
            "headless runner has no question tool"
        );

        // A scripted provider calling `question` gets Unknown tool and the
        // turn completes; nothing waits because there is no UI.
        let outcome =
            tokio::time::timeout(Duration::from_secs(20), runner.run_turn("ask me anything"))
                .await
                .expect("headless turn must not hang on a question")
                .expect("headless turn completes");
        assert_eq!(outcome.reason, TurnStopReason::Completed);
        assert_eq!(
            outcome.final_text.as_deref(),
            Some("Headless continued without a question UI.")
        );
        let requests = provider.turn_requests();
        assert_eq!(requests.len(), 2);
        let first_tools = tool_names(&request_json(&requests[0]));
        assert!(
            !first_tools.contains(&"question".to_owned()),
            "headless request must not advertise question: {first_tools:?}"
        );
        assert!(
            requests[1].contains("Unknown tool: question"),
            "headless question call is an unknown-tool error: {}",
            requests[1]
        );

        // The interactive host attaches the tool (and broker) to the very same
        // runtime shape, so only the UI path has the waiting tool.
        let host = Host::new(runtime, fixture.options()).expect("build TUI host");
        let attached: Vec<String> = host
            .runtime
            .live_tools()
            .iter()
            .map(|tool| tool.name().to_owned())
            .collect();
        assert!(
            attached.iter().any(|name| name == "question"),
            "interactive host attaches question: {attached:?}"
        );
        assert!(host
            .runner
            .config()
            .tools
            .iter()
            .any(|tool| tool.name() == "question"));
        drop(host);
        provider.shutdown();
    }

    /// A question asked by a read-only Explore child (launched by the built-in
    /// `subagent` tool) is routed to the parent's overlay; answering it resumes
    /// the child and the parent turn continues with the child's result.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn tui_question_from_a_read_only_explore_subagent_is_presented_and_resumed() {
        let provider = MockAnthropic::start_scripted(vec![
            tool_use_sse(
                "call-subagent",
                "subagent",
                &json!({
                    "prompt": "Research the options and ask which to pick",
                    "agent": "explore"
                }),
            ),
            tool_use_sse("call-q-child", "question", &question_args_one()),
            text_sse("Child found the Runtime should come first."),
            text_sse("Delegated research complete; runtime first."),
        ])
        .await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_global_config("[permissions]\nsubagent = \"allow\"\n");
        let mut host = test_host(&fixture).await;
        submit_draft(&mut host, "research this with a subagent").await;

        let pending = next_question_modal(&mut host).await;
        assert_ne!(
            pending.session_id, host.session_id,
            "the question comes from the Explore child session"
        );
        assert_eq!(pending.call_id, "call-q-child");
        assert!(host.state.busy);
        assert_eq!(host.questions.pending().len(), 1);
        assert!(
            host.turn_children.contains(&pending.session_id),
            "the child's SessionCreated event was tracked for this turn"
        );

        // The child request advertises the read-only question tool and holds
        // the child (and parent) turn until the user answers.
        let requests = provider.turn_requests();
        assert_eq!(
            requests.len(),
            2,
            "main subagent step + child question step"
        );
        let child_body = request_json(&requests[1]);
        assert!(
            system_text(&child_body).contains("You are a read-only Explore subagent"),
            "second request is the Explore child"
        );
        let child_tools = tool_names(&child_body);
        assert!(
            child_tools.contains(&"question".to_owned()),
            "Explore child advertises question: {child_tools:?}"
        );
        assert!(
            !child_tools.contains(&"write".to_owned()),
            "Explore child stays read-only: {child_tools:?}"
        );
        assert!(!child_tools.contains(&"subagent".to_owned()));

        // Answer the child's question through the parent overlay.
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(host.state.pending_question.is_none());
        let outcome = next_turn(&mut host).await;
        assert_eq!(outcome.reason, TurnStopReason::Completed);
        assert_eq!(
            outcome.final_text.as_deref(),
            Some("Delegated research complete; runtime first.")
        );
        let requests = provider.turn_requests();
        assert_eq!(
            requests.len(),
            4,
            "main subagent step -> child question -> child final -> main final"
        );
        assert!(
            requests[2].contains("User has answered your questions"),
            "the child's resumed request is missing the answer: {}",
            requests[2]
        );
        assert!(
            requests[2].contains(r#"\"Which area should the plan cover first?\"=\"Runtime\""#),
            "{}",
            requests[2]
        );
        assert!(
            requests[3].contains("Child found the Runtime should come first."),
            "the parent request is missing the child's result: {}",
            requests[3]
        );
        assert!(!host.state.busy);
        assert!(host.state.pending_question.is_none());

        drop(host);
        provider.shutdown();
    }

    // --- T111 masked write-only secret-prompt helpers ---------------------

    fn secret_args(name: &str, reason: Option<&str>, scope: Option<&str>) -> Value {
        let mut args = json!({"name": name});
        if let Some(reason) = reason {
            args["reason"] = json!(reason);
        }
        if let Some(scope) = scope {
            args["scope"] = json!(scope);
        }
        args
    }

    /// Drain already-queued secret lifecycle events (`Resolved` is emitted
    /// synchronously by the broker inside `execute_effect`).
    fn pump_secret_events(host: &mut Host) {
        while let Ok(event) = host.secret_rx.try_recv() {
            host.handle_secret_event(event);
        }
    }

    /// Send one key through the state machine, execute effects and fold all
    /// synchronously emitted secret/question events.
    async fn host_secret_key(host: &mut Host, code: KeyCode, modifiers: KeyModifiers) {
        let effects = host
            .state
            .handle_key(KeyEvent::new(code, modifiers), Instant::now());
        for effect in effects {
            host.execute_effect(effect).await;
        }
        pump_secret_events(host);
        pump_question_events(host);
    }

    async fn host_secret_type(host: &mut Host, text: &str) {
        for ch in text.chars() {
            host_secret_key(host, KeyCode::Char(ch), KeyModifiers::NONE).await;
        }
    }

    /// Wait for the next masked secret prompt to be announced and presented.
    async fn next_secret_modal(host: &mut Host) -> PendingSecretRequest {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            // In the real event loop the agent-event branch runs before the
            // secret branch, so a child's SessionCreated is observed first.
            host.drain_events();
            if let Some(modal) = &host.state.pending_secret {
                return PendingSecretRequest {
                    id: modal.request_id,
                    session_id: modal.session_id,
                    call_id: modal.call_id.clone(),
                    name: modal.name.clone(),
                    reason: modal.reason.clone(),
                    scope: modal.requested_scope,
                    created_at: 0,
                };
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            let event = tokio::time::timeout(remaining, host.secret_rx.recv())
                .await
                .expect("secret prompt announced in time")
                .expect("secret event channel open");
            host.drain_events();
            host.handle_secret_event(event);
        }
    }

    fn persisted_tool_result(host: &Host, tool: &str) -> (String, bool) {
        let messages = host
            .runtime
            .repository
            .load_messages(host.session_id)
            .expect("load persisted messages");
        messages
            .iter()
            .flat_map(|message| message.parts.iter())
            .find_map(|part| match part {
                MessagePart::ToolResult {
                    name,
                    output,
                    is_error,
                    ..
                } if name == tool => Some((output.clone(), *is_error)),
                _ => None,
            })
            .unwrap_or_else(|| panic!("{tool} tool result persisted"))
    }

    fn persisted_secret_result(host: &Host) -> (String, bool) {
        persisted_tool_result(host, "request_secret")
    }

    fn persisted_messages_debug(host: &Host) -> String {
        format!(
            "{:?}",
            host.runtime
                .repository
                .load_messages(host.session_id)
                .expect("load persisted messages")
        )
    }

    fn secret_store_for(host: &Host) -> opencode_integrations::env_secrets::EnvSecretStore {
        opencode_integrations::env_secrets::EnvSecretStore::from_paths(&host.runtime.loaded.paths)
    }

    fn stored_secret(host: &Host, name: &str) -> Option<String> {
        secret_store_for(host)
            .resolve(&host.runtime.workspace_root)
            .expect("resolve store")
            .remove(name)
    }

    fn secret_tool_card(host: &Host) -> Option<crate::tui::state::ToolCard> {
        host.state
            .transcript
            .iter()
            .rev()
            .find_map(|entry| match entry {
                TranscriptEntry::Tool(card) if card.name == "request_secret" => {
                    Some((**card).clone())
                }
                _ => None,
            })
    }

    /// Single masked prompt: the model asks for a missing token, the value is
    /// typed into the overlay (validated inline, masked in the buffer), saved
    /// straight into the T107 store when Enter is pressed (the user switches
    /// the scope), and the same turn resumes with only `{status:"set"}`. A
    /// following `bash` call receives the injected secret while its output is
    /// redacted to `***` before it reaches the model — the value never appears
    /// in a provider request, a tool result, the transcript or the state dump.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn tui_request_secret_saves_masked_value_write_only_and_resumes_the_same_turn() {
        let value = "tui-live-secret-value-1234567890";
        #[cfg(windows)]
        let probe = crate::runtime::windows_shell::powershell(
            "'len=' + $env:T111_TUI_TOKEN.Length; $env:T111_TUI_TOKEN",
        );
        #[cfg(not(windows))]
        let probe = "printf 'len=%s\\n' \"${#T111_TUI_TOKEN}\"; printenv T111_TUI_TOKEN";
        let provider = MockAnthropic::start_scripted(vec![
            tool_use_sse(
                "call-secret-save",
                "request_secret",
                &secret_args(
                    "T111_TUI_TOKEN",
                    Some("needed for the deploy check"),
                    Some("project"),
                ),
            ),
            tool_use_sse(
                "call-secret-bash",
                "bash",
                &json!({
                    "command": probe
                }),
            ),
            text_sse("Saved and injected."),
        ])
        .await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_global_config("[permissions]\nshell = \"allow\"\n");
        let mut host = test_host(&fixture).await;
        submit_draft(&mut host, "use the deploy token").await;

        let pending = next_secret_modal(&mut host).await;
        assert_eq!(pending.session_id, host.session_id);
        assert_eq!(pending.call_id, "call-secret-save");
        assert_eq!(pending.name, "T111_TUI_TOKEN");
        assert_eq!(
            pending.reason.as_deref(),
            Some("needed for the deploy check")
        );
        assert_eq!(pending.scope, EnvSecretScope::Project);
        assert_eq!(host.secrets.pending().len(), 1);
        assert!(host.state.busy, "the same turn keeps running while waiting");
        assert!(host.state.composer.is_empty());

        // Prompt advertised + turn blocked: no second provider step until Enter.
        tokio::time::sleep(Duration::from_millis(80)).await;
        let requests = provider.turn_requests();
        assert_eq!(
            requests.len(),
            1,
            "the next provider step must wait for the user's secret"
        );
        let first_tools = tool_names(&request_json(&requests[0]));
        assert!(
            first_tools.contains(&"request_secret".to_owned()),
            "interactive TUI advertises request_secret: {first_tools:?}"
        );
        host.drain_events();
        let card = secret_tool_card(&host).expect("running request_secret tool card");
        assert_eq!(card.status, ToolStatus::Running);
        let pending_json = serde_json::to_value(host.secrets.pending()[0].clone()).expect("json");
        assert!(
            pending_json.get("value").is_none(),
            "pending payload must not carry a value: {pending_json}"
        );

        // Inline validation: empty and whitespace-only values keep the prompt
        // open, show the store's message and never reach the model or the store.
        host_secret_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
        assert!(host.state.pending_secret.is_some());
        assert_eq!(host.secrets.pending().len(), 1);
        assert!(host
            .state
            .pending_secret
            .as_ref()
            .and_then(|modal| modal.error.as_deref())
            .is_some_and(|error| error.contains("value must not be empty")));
        host_secret_type(&mut host, "   ").await;
        host_secret_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
        assert!(host
            .state
            .pending_secret
            .as_ref()
            .and_then(|modal| modal.error.as_deref())
            .is_some_and(|error| error.contains("only whitespace")));
        for _ in 0..3 {
            host_secret_key(&mut host, KeyCode::Backspace, KeyModifiers::NONE).await;
        }

        // Type the value: it lives only in the modal state, masked; nothing
        // leaks into the composer, the store or the provider while typing.
        host_secret_type(&mut host, value).await;
        host_secret_key(&mut host, KeyCode::Char('s'), KeyModifiers::CONTROL).await;
        host_secret_key(&mut host, KeyCode::Char('q'), KeyModifiers::CONTROL).await;
        host_secret_key(&mut host, KeyCode::F(8), KeyModifiers::NONE).await;
        assert!(host.state.queued().is_none());
        let modal = host.state.pending_secret.as_ref().expect("secret modal");
        assert_eq!(modal.value, value);
        assert_eq!(modal.masked_len(), value.chars().count());
        assert!(modal.error.is_none(), "editing clears the inline error");
        assert_eq!(host.state.composer.text(), "");
        assert!(stored_secret(&host, "T111_TUI_TOKEN").is_none());
        assert_eq!(provider.turn_requests().len(), 1);

        // Tab switches the save scope from the requested project to global.
        host_secret_key(&mut host, KeyCode::Tab, KeyModifiers::NONE).await;
        assert_eq!(
            host.state.pending_secret.as_ref().expect("modal").scope,
            EnvSecretScope::Global
        );

        // Enter: the host writes the value straight into the T107 store and
        // wakes the tool with only the scope. The prompt closes; no value is
        // left in the overlay/state/composer.
        host_secret_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
        assert!(
            host.state.pending_secret.is_none(),
            "save closes the prompt"
        );
        assert!(host.secrets.pending().is_empty());
        assert_eq!(host.state.composer.text(), "");
        let store = secret_store_for(&host);
        let resolved = store
            .resolve(&host.runtime.workspace_root)
            .expect("resolve");
        assert_eq!(
            resolved.get("T111_TUI_TOKEN").map(String::as_str),
            Some(value)
        );
        let rows = store.list(&host.runtime.workspace_root).expect("list");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "T111_TUI_TOKEN");
        assert_eq!(rows[0].scope, EnvSecretScope::Global);
        let state_debug = format!("{:?}", host.state);
        assert!(
            !state_debug.contains("tui-live-secret-value"),
            "the typed value must be gone from the TUI state after save"
        );

        let outcome = next_turn(&mut host).await;
        assert_eq!(outcome.reason, TurnStopReason::Completed);
        assert_eq!(outcome.steps, 3, "secret step + bash step + final step");
        assert_eq!(outcome.final_text.as_deref(), Some("Saved and injected."));
        assert!(!host.state.busy);
        assert!(host.state.pending_secret.is_none());

        // The model-facing request carries only the confirmation (`set`, name,
        // scope) — never the value. The following bash call receives the
        // injected secret while its output is redacted to `***`.
        let requests = provider.turn_requests();
        assert_eq!(requests.len(), 3, "secret step + bash step + final step");
        assert!(
            requests[1].contains("The user saved the secret `T111_TUI_TOKEN`"),
            "set confirmation missing: {}",
            requests[1]
        );
        assert!(
            requests[1].contains("global"),
            "saved scope missing: {}",
            requests[1]
        );
        assert!(
            !requests[1].contains(value),
            "the value must never reach the model: {}",
            requests[1]
        );
        assert!(
            requests[2].contains("***"),
            "bash output must be redacted: {}",
            requests[2]
        );
        assert!(
            requests[2].contains(&format!("len={}", value.len())),
            "the shell saw the injected secret: {}",
            requests[2]
        );
        assert!(
            !requests[2].contains(value),
            "the redacted bash output leaked the value: {}",
            requests[2]
        );
        for request in &requests {
            assert!(
                !request.contains("tui-live-secret-value"),
                "value leaked into a provider request: {request}"
            );
        }

        // Persisted transcript: non-error set result with no value; the bash
        // tool result is redacted; no persisted message/state contains it.
        let (output, is_error) = persisted_secret_result(&host);
        assert!(!is_error, "a saved secret result is not an error");
        assert!(
            output.contains("The user saved the secret `T111_TUI_TOKEN`"),
            "{output}"
        );
        assert!(output.contains("global"), "{output}");
        assert!(!output.contains(value));
        let (bash_output, bash_error) = persisted_tool_result(&host, "bash");
        assert!(!bash_error, "the bash call succeeded: {bash_output}");
        assert!(bash_output.contains("***"), "{bash_output}");
        assert!(bash_output.contains(&format!("len={}", value.len())));
        assert!(!bash_output.contains(value));
        assert!(!persisted_messages_debug(&host).contains("tui-live-secret-value"));
        let card = secret_tool_card(&host).expect("completed request_secret tool card");
        assert_eq!(card.status, ToolStatus::Completed);
        assert!(
            !card.output.contains(value),
            "tool card leaked the value: {}",
            card.output
        );

        drop(host);
        provider.shutdown();
    }

    /// `already_set`: a secret that already resolves for the workspace (a
    /// global fallback or a project override) returns `{status:"already_set",
    /// scope}` without showing a modal; the turn resumes and the stored value
    /// is untouched and never echoed.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn tui_request_secret_already_set_never_prompts_and_reports_the_effective_scope() {
        let provider = MockAnthropic::start_scripted(vec![
            tool_use_sse(
                "call-secret-already",
                "request_secret",
                &secret_args("T111_ALREADY_TOKEN", Some("needed"), Some("project")),
            ),
            text_sse("Continuing with the stored token."),
        ])
        .await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let existing = "existing-global-secret-123456";
        secret_store_for(&host)
            .set(
                &host.runtime.workspace_root,
                "T111_ALREADY_TOKEN",
                existing,
                EnvSecretScope::Global,
            )
            .expect("seed global secret");
        submit_draft(&mut host, "use the already stored token").await;
        let outcome = next_turn(&mut host).await;
        assert_eq!(outcome.reason, TurnStopReason::Completed);
        assert_eq!(
            outcome.steps, 2,
            "no prompt step: the tool returns immediately"
        );
        assert!(
            host.state.pending_secret.is_none(),
            "no masked prompt is shown for an already-set secret"
        );
        assert!(host.secrets.pending().is_empty());
        let requests = provider.turn_requests();
        assert_eq!(requests.len(), 2);
        assert!(
            requests[1].contains("already set"),
            "already_set confirmation missing: {}",
            requests[1]
        );
        assert!(
            requests[1].contains("global"),
            "effective scope missing: {}",
            requests[1]
        );
        assert!(!requests[1].contains(existing));
        let (output, is_error) = persisted_secret_result(&host);
        assert!(!is_error);
        assert!(output.contains("already set"), "{output}");
        assert!(output.contains("global"), "{output}");
        assert!(!output.contains(existing));
        assert_eq!(
            stored_secret(&host, "T111_ALREADY_TOKEN").as_deref(),
            Some(existing)
        );
        assert!(!persisted_messages_debug(&host).contains("existing-global-secret"));
        drop(host);
        provider.shutdown();
    }

    /// Esc on the masked prompt is Skip (non-error): the typed draft is
    /// dropped, nothing is stored, the tool resumes with the declined result
    /// and the same turn continues.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn tui_request_secret_esc_skips_with_a_declined_result() {
        let provider = MockAnthropic::start_scripted(vec![
            tool_use_sse(
                "call-secret-skip",
                "request_secret",
                &secret_args("T111_SKIP_TOKEN", Some("needed for the skip check"), None),
            ),
            text_sse("Understood - continuing without it."),
        ])
        .await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        submit_draft(&mut host, "ask for the token").await;
        let pending = next_secret_modal(&mut host).await;
        assert_eq!(pending.name, "T111_SKIP_TOKEN");

        // A typed draft must be dropped by Skip and never reach the store or
        // the model.
        host_secret_type(&mut host, "skip-draft-value-444").await;
        host_secret_key(&mut host, KeyCode::Esc, KeyModifiers::NONE).await;
        assert!(host.state.pending_secret.is_none(), "Esc closes the prompt");
        assert!(host.secrets.pending().is_empty());
        assert!(!host.state.cancelling, "skip is not a cancel");
        assert_eq!(host.state.composer.text(), "");

        let outcome = next_turn(&mut host).await;
        assert_eq!(outcome.reason, TurnStopReason::Completed);
        assert_eq!(outcome.steps, 2, "skip resumes the same turn");
        let requests = provider.turn_requests();
        assert_eq!(requests.len(), 2);
        assert!(
            requests[1].contains("User declined to provide the secret"),
            "declined text missing: {}",
            requests[1]
        );
        assert!(requests[1].contains("T111_SKIP_TOKEN"));
        assert!(!requests[1].contains("skip-draft-value-444"));
        let (output, is_error) = persisted_secret_result(&host);
        assert!(!is_error, "a skipped secret is a normal non-error result");
        assert!(
            output.starts_with("User declined to provide the secret"),
            "{output}"
        );
        assert!(output.contains("T111_SKIP_TOKEN"));
        assert!(stored_secret(&host, "T111_SKIP_TOKEN").is_none());
        assert!(!persisted_messages_debug(&host).contains("skip-draft-value-444"));
        let card = secret_tool_card(&host).expect("skipped request_secret tool card");
        assert_eq!(card.status, ToolStatus::Completed);

        drop(host);
        provider.shutdown();
    }

    /// Ctrl+C in the masked prompt cancels the turn through the existing path:
    /// the broker resolves the pending wait as cancelled, the typed draft is
    /// dropped, nothing is stored, the turn ends `Cancelled` (no hang), and the
    /// next prompt runs on the rebuilt runner.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn tui_request_secret_ctrl_c_cancels_the_turn_and_the_next_prompt_still_runs() {
        let provider = MockAnthropic::start_scripted(vec![
            tool_use_sse(
                "call-secret-cancel",
                "request_secret",
                &secret_args("T111_CANCEL_TOKEN", None, None),
            ),
            text_sse("Next turn works."),
        ])
        .await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        submit_draft(&mut host, "ask for the token").await;
        let _pending = next_secret_modal(&mut host).await;
        assert!(host.state.busy);

        host_secret_type(&mut host, "cancel-draft-value-777").await;
        host_secret_key(&mut host, KeyCode::Char('c'), KeyModifiers::CONTROL).await;
        assert!(host.state.pending_secret.is_none());
        assert!(host.state.cancelling);
        assert!(
            host.secrets.pending().is_empty(),
            "CancelTurn resolves secret broker waits"
        );
        assert_eq!(host.state.composer.text(), "");
        assert!(
            !format!("{:?}", host.state).contains("cancel-draft-value-777"),
            "the typed draft must be dropped on cancel"
        );

        let outcome = next_turn(&mut host).await;
        assert_eq!(
            outcome.reason,
            TurnStopReason::Cancelled,
            "cancelling the prompt cancels the turn"
        );
        assert!(!host.state.busy);
        assert_eq!(
            provider.turn_requests().len(),
            1,
            "no provider step was requested while the prompt waited"
        );
        assert!(stored_secret(&host, "T111_CANCEL_TOKEN").is_none());
        assert!(!persisted_messages_debug(&host).contains("cancel-draft-value-777"));

        // The cancelled turn's runner is rebuilt: the next prompt still runs.
        submit_draft(&mut host, "next prompt").await;
        let outcome = next_turn(&mut host).await;
        assert_eq!(outcome.reason, TurnStopReason::Completed);
        assert_eq!(outcome.final_text.as_deref(), Some("Next turn works."));
        assert_eq!(provider.turn_requests().len(), 2);

        drop(host);
        provider.shutdown();
    }

    /// Plan and Explore are read-only and still advertise the read-only
    /// `request_secret` tool; a prompt from either mode saves into the store
    /// (the Explore case also switches the requested global scope to project).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn tui_request_secret_is_offered_and_answered_in_plan_and_explore_modes() {
        // Plan
        let provider = MockAnthropic::start_scripted(vec![
            tool_use_sse(
                "call-secret-plan",
                "request_secret",
                &secret_args("T111_PLAN_TOKEN", None, None),
            ),
            text_sse("Plan resumed with the token."),
        ])
        .await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        host_secret_key(&mut host, KeyCode::Tab, KeyModifiers::NONE).await;
        assert_eq!(host.state.mode, AgentMode::Plan);
        assert_eq!(host.runner.mode(), AgentMode::Plan);
        submit_draft(&mut host, "plan the work").await;
        let _pending = next_secret_modal(&mut host).await;
        let requests = provider.turn_requests();
        assert_eq!(requests.len(), 1);
        let tools = tool_names(&request_json(&requests[0]));
        assert!(
            tools.contains(&"request_secret".to_owned()),
            "Plan advertises the read-only request_secret tool: {tools:?}"
        );
        for forbidden in ["write", "edit", "bash"] {
            assert!(
                !tools.contains(&forbidden.to_owned()),
                "Plan stays read-only ({forbidden}): {tools:?}"
            );
        }
        host_secret_type(&mut host, "plan-secret-value-123").await;
        host_secret_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
        assert!(host.state.pending_secret.is_none());
        let outcome = next_turn(&mut host).await;
        assert_eq!(outcome.reason, TurnStopReason::Completed);
        let requests = provider.turn_requests();
        assert_eq!(requests.len(), 2);
        assert!(
            requests[1].contains("The user saved the secret `T111_PLAN_TOKEN`"),
            "{}",
            requests[1]
        );
        assert!(!requests[1].contains("plan-secret-value-123"));
        assert_eq!(
            stored_secret(&host, "T111_PLAN_TOKEN").as_deref(),
            Some("plan-secret-value-123")
        );
        assert_eq!(
            secret_store_for(&host)
                .list(&host.runtime.workspace_root)
                .expect("list")[0]
                .scope,
            EnvSecretScope::Project,
            "default scope is project"
        );
        drop(host);
        provider.shutdown();

        // Explore (read-only, no subagent tool), with a scope switch to project.
        let provider = MockAnthropic::start_scripted(vec![
            tool_use_sse(
                "call-secret-explore",
                "request_secret",
                &secret_args(
                    "T111_EXPLORE_TOKEN",
                    Some("explore needs it"),
                    Some("global"),
                ),
            ),
            text_sse("Explore resumed with the token."),
        ])
        .await;
        let fixture = TuiFixture::new(&provider.base_url);
        let options = fixture.options().with_mode(AgentMode::Explore);
        let runtime = Runtime::build(options.runtime_options())
            .await
            .expect("build Explore runtime");
        let mut host = Host::new(runtime, options).expect("build Explore host");
        assert_eq!(host.state.mode, AgentMode::Explore);
        submit_draft(&mut host, "explore and ask me first").await;
        let _pending = next_secret_modal(&mut host).await;
        let requests = provider.turn_requests();
        assert_eq!(requests.len(), 1);
        let tools = tool_names(&request_json(&requests[0]));
        assert!(
            tools.contains(&"request_secret".to_owned()),
            "Explore advertises the read-only request_secret tool: {tools:?}"
        );
        assert!(!tools.contains(&"write".to_owned()));
        assert!(!tools.contains(&"subagent".to_owned()));
        host_secret_type(&mut host, "explore-secret-value-456").await;
        host_secret_key(&mut host, KeyCode::Tab, KeyModifiers::NONE).await;
        assert_eq!(
            host.state.pending_secret.as_ref().expect("modal").scope,
            EnvSecretScope::Project
        );
        host_secret_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
        let outcome = next_turn(&mut host).await;
        assert_eq!(outcome.reason, TurnStopReason::Completed);
        let requests = provider.turn_requests();
        assert_eq!(requests.len(), 2);
        assert!(
            requests[1].contains("The user saved the secret `T111_EXPLORE_TOKEN`"),
            "{}",
            requests[1]
        );
        assert!(requests[1].contains("project"), "{}", requests[1]);
        assert!(!requests[1].contains("explore-secret-value-456"));
        assert_eq!(
            stored_secret(&host, "T111_EXPLORE_TOKEN").as_deref(),
            Some("explore-secret-value-456")
        );
        let rows = secret_store_for(&host)
            .list(&host.runtime.workspace_root)
            .expect("list");
        assert!(rows
            .iter()
            .any(|row| row.name == "T111_EXPLORE_TOKEN" && row.scope == EnvSecretScope::Project));

        drop(host);
        provider.shutdown();
    }

    /// A custom primary agent inherits `request_secret` unless its `tools`
    /// allowlist excludes it; an allowlist that includes it keeps it and the
    /// prompt still resumes the turn.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn tui_request_secret_follows_custom_primary_agent_tool_policy() {
        let provider = MockAnthropic::start_scripted(vec![
            text_sse("READER_WITHOUT_REQUEST_SECRET"),
            tool_use_sse(
                "call-secret-coach",
                "request_secret",
                &secret_args("T111_COACH_TOKEN", None, None),
            ),
            text_sse("ASKER_WITH_REQUEST_SECRET_ANSWERED"),
        ])
        .await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_project_agent(
            "reader",
            "---\ndescription: Read only coach\nmode: primary\ntools: read, glob\n---\nREADER PROMPT\n",
        );
        fixture.write_project_agent(
            "asker",
            "---\ndescription: Asking coach\nmode: primary\ntools: read, request_secret\n---\nASKER PROMPT\n",
        );
        let mut host = test_host(&fixture).await;

        submit_draft(&mut host, "/agent reader").await;
        assert_eq!(host.state.active_agent.as_deref(), Some("reader"));
        submit_draft(&mut host, "review quietly").await;
        let outcome = next_turn(&mut host).await;
        assert_eq!(outcome.reason, TurnStopReason::Completed);
        assert_eq!(
            outcome.final_text.as_deref(),
            Some("READER_WITHOUT_REQUEST_SECRET")
        );
        let requests = provider.turn_requests();
        assert_eq!(requests.len(), 1);
        let tools = tool_names(&request_json(&requests[0]));
        assert!(
            !tools.contains(&"request_secret".to_owned()),
            "reader excludes request_secret: {tools:?}"
        );

        submit_draft(&mut host, "/agent asker").await;
        assert_eq!(host.state.active_agent.as_deref(), Some("asker"));
        submit_draft(&mut host, "ask for the token").await;
        let pending = next_secret_modal(&mut host).await;
        assert_eq!(pending.name, "T111_COACH_TOKEN");
        let requests = provider.turn_requests();
        assert_eq!(requests.len(), 2);
        let tools = tool_names(&request_json(&requests[1]));
        assert!(
            tools.contains(&"request_secret".to_owned()),
            "asker includes request_secret: {tools:?}"
        );
        assert!(
            !tools.contains(&"write".to_owned()),
            "the allowlist still excludes write: {tools:?}"
        );
        host_secret_type(&mut host, "coach-secret-value-789").await;
        host_secret_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
        let outcome = next_turn(&mut host).await;
        assert_eq!(outcome.reason, TurnStopReason::Completed);
        assert_eq!(
            outcome.final_text.as_deref(),
            Some("ASKER_WITH_REQUEST_SECRET_ANSWERED")
        );
        let requests = provider.turn_requests();
        assert_eq!(requests.len(), 3);
        assert!(
            requests[2].contains("The user saved the secret `T111_COACH_TOKEN`"),
            "{}",
            requests[2]
        );
        assert!(!requests[2].contains("coach-secret-value-789"));

        drop(host);
        provider.shutdown();
    }

    /// Plain `Runtime::build` (headless `run` / non-interactive) never
    /// registers `request_secret`: the model gets `Unknown tool:
    /// request_secret` and the turn completes without waiting. Only the
    /// interactive `Host` attaches the tool + broker to the same runtime.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn tui_request_secret_tool_is_absent_from_plain_runtime_runners_and_headless_turns() {
        let provider = MockAnthropic::start_scripted(vec![
            tool_use_sse(
                "call-secret-headless",
                "request_secret",
                &secret_args("T111_HEADLESS_TOKEN", Some("needed"), None),
            ),
            text_sse("Headless continued without a secret UI."),
        ])
        .await;
        let fixture = TuiFixture::new(&provider.base_url);

        let mut runtime_options = fixture.options().runtime_options();
        runtime_options.permission_mode =
            opencode_core::permission::engine::PermissionMode::NonInteractive;
        let runtime = Runtime::build(runtime_options)
            .await
            .expect("build headless runtime");
        let live_names: Vec<String> = runtime
            .live_tools()
            .iter()
            .map(|tool| tool.name().to_owned())
            .collect();
        assert!(
            !live_names.iter().any(|name| name == "request_secret"),
            "plain Runtime::build must not register request_secret: {live_names:?}"
        );
        let session = runtime.create_session().expect("create session");
        let runner = runtime.runner_for(&session);
        assert!(
            !runner
                .config()
                .tools
                .iter()
                .any(|tool| tool.name() == "request_secret"),
            "headless runner has no request_secret tool"
        );

        let outcome = tokio::time::timeout(
            Duration::from_secs(20),
            runner.run_turn("ask me for a secret"),
        )
        .await
        .expect("headless turn must not hang on request_secret")
        .expect("headless turn completes");
        assert_eq!(outcome.reason, TurnStopReason::Completed);
        assert_eq!(
            outcome.final_text.as_deref(),
            Some("Headless continued without a secret UI.")
        );
        let requests = provider.turn_requests();
        assert_eq!(requests.len(), 2);
        let first_tools = tool_names(&request_json(&requests[0]));
        assert!(
            !first_tools.contains(&"request_secret".to_owned()),
            "headless request must not advertise request_secret: {first_tools:?}"
        );
        assert!(
            !first_tools.contains(&"question".to_owned()),
            "headless request must not advertise question either: {first_tools:?}"
        );
        assert!(
            requests[1].contains("Unknown tool: request_secret"),
            "headless request_secret call is an unknown-tool error: {}",
            requests[1]
        );
        assert!(!requests[1].contains("The user saved the secret"));

        let host = Host::new(runtime, fixture.options()).expect("build TUI host");
        let attached: Vec<String> = host
            .runtime
            .live_tools()
            .iter()
            .map(|tool| tool.name().to_owned())
            .collect();
        assert!(
            attached.iter().any(|name| name == "request_secret"),
            "interactive host attaches request_secret: {attached:?}"
        );
        assert!(host
            .runner
            .config()
            .tools
            .iter()
            .any(|tool| tool.name() == "request_secret"));
        assert!(host.secrets.pending().is_empty());
        drop(host);
        provider.shutdown();
    }

    /// A secret requested by a read-only Explore child (launched by the
    /// built-in `subagent` tool) is routed to the parent's masked overlay and
    /// saved for the same workspace; the child resumes with the confirmation
    /// and the parent continues with the child's result.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn tui_request_secret_from_a_read_only_explore_subagent_is_presented_and_resumed() {
        let provider = MockAnthropic::start_scripted(vec![
            tool_use_sse(
                "call-subagent",
                "subagent",
                &json!({
                    "prompt": "Research the options and ask for the token",
                    "agent": "explore"
                }),
            ),
            tool_use_sse(
                "call-secret-child",
                "request_secret",
                &secret_args(
                    "T111_CHILD_TOKEN",
                    Some("child needs the token"),
                    Some("project"),
                ),
            ),
            text_sse("Child got the secret confirmation."),
            text_sse("Delegated research complete; token is set."),
        ])
        .await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_global_config("[permissions]\nsubagent = \"allow\"\n");
        let mut host = test_host(&fixture).await;
        submit_draft(&mut host, "research this with a subagent").await;

        let pending = next_secret_modal(&mut host).await;
        assert_ne!(
            pending.session_id, host.session_id,
            "the secret request comes from the Explore child session"
        );
        assert_eq!(pending.call_id, "call-secret-child");
        assert_eq!(pending.name, "T111_CHILD_TOKEN");
        assert_eq!(pending.scope, EnvSecretScope::Project);
        assert!(host.state.busy);
        assert_eq!(host.secrets.pending().len(), 1);
        assert!(
            host.turn_children.contains(&pending.session_id),
            "the child's SessionCreated event was tracked for this turn"
        );

        let requests = provider.turn_requests();
        assert_eq!(requests.len(), 2, "main subagent step + child secret step");
        let child_body = request_json(&requests[1]);
        assert!(
            system_text(&child_body).contains("You are a read-only Explore subagent"),
            "second request is the Explore child"
        );
        let child_tools = tool_names(&child_body);
        assert!(
            child_tools.contains(&"request_secret".to_owned()),
            "Explore child advertises request_secret: {child_tools:?}"
        );
        assert!(!child_tools.contains(&"write".to_owned()));
        assert!(!child_tools.contains(&"subagent".to_owned()));

        host_secret_type(&mut host, "child-secret-value-321").await;
        host_secret_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
        assert!(host.state.pending_secret.is_none());
        assert!(host.secrets.pending().is_empty());
        let outcome = next_turn(&mut host).await;
        assert_eq!(outcome.reason, TurnStopReason::Completed);
        assert_eq!(
            outcome.final_text.as_deref(),
            Some("Delegated research complete; token is set.")
        );
        let requests = provider.turn_requests();
        assert_eq!(
            requests.len(),
            4,
            "main subagent step -> child secret -> child final -> main final"
        );
        assert!(
            requests[2].contains("The user saved the secret `T111_CHILD_TOKEN`"),
            "the child's resumed request is missing the confirmation: {}",
            requests[2]
        );
        assert!(requests[2].contains("project"), "{}", requests[2]);
        for request in &requests {
            assert!(
                !request.contains("child-secret-value-321"),
                "child secret leaked into a provider request: {request}"
            );
        }
        assert!(
            requests[3].contains("Child got the secret confirmation."),
            "the parent request is missing the child's result: {}",
            requests[3]
        );
        assert!(!host.state.busy);
        assert!(host.state.pending_secret.is_none());
        assert_eq!(
            stored_secret(&host, "T111_CHILD_TOKEN").as_deref(),
            Some("child-secret-value-321")
        );
        assert!(!persisted_messages_debug(&host).contains("child-secret-value-321"));

        drop(host);
        provider.shutdown();
    }
}
