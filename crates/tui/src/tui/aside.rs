//! A transient side question has its own editor, review and answer.
//! It never enters composer history or the session's tool loop.
use std::{fmt, path::PathBuf, sync::Arc};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEventKind};
use opencode_core::{AgentMode, ModelSpec, Provider};
use opencode_storage::repository::SessionRecord;
use tokio::task::AbortHandle;
use uuid::Uuid;
use zeroize::Zeroizing;

use super::state::{AppState, Effect, NoticeKind, Overlay};
use crate::worktrees::WorkspaceDirectory;

#[path = "aside_handoff.rs"]
pub(in crate::tui) mod handoff;
#[path = "aside_lookup.rs"]
pub(in crate::tui) mod lookup;
#[path = "aside_saved.rs"]
pub(in crate::tui) mod saved;

pub(super) use crate::runtime::aside::MAX_QUESTION;
pub(super) const STALE: &str = "The chat, model or permissions changed. Close and reopen /btw.";
const IDLE: &str = "Use /btw in a primary chat without --auto. Finish any pending decisions first.";
const QUESTION: &str = "Enter a question up to 2 KiB without terminal controls.";

const SPELLINGS: [&str; 2] = ["/btw", "/side"];

fn hidden(c: char) -> bool {
    matches!(c,'\u{061c}'|'\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2060}'..='\u{206f}'|'\u{feff}')
}

// Recognize private input before validating it. A pasted assignment or a
// formatting control must not route a question through an ordinary prompt.
fn argument(text: &str) -> Option<&str> {
    let separator = |c: char| c.is_whitespace() || c.is_control() || hidden(c);
    let text = text.trim_start_matches(separator);
    let end = text
        .find(|c| separator(c) || c == '=')
        .unwrap_or(text.len());
    SPELLINGS
        .iter()
        .any(|name| text[..end].eq_ignore_ascii_case(name))
        .then(|| text[end..].trim())
}

pub(super) fn command(text: &str) -> bool {
    argument(text).is_some()
}

pub(super) fn printable(text: &str) -> bool {
    text.chars()
        .all(|c| (!c.is_control() || matches!(c, '\n' | '\t')) && !hidden(c))
}

/// The prompt is visible before the main runner starts. A side question
/// can include that prompt and prior replies, never an unfinished response.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Turn {
    pub session: Uuid,
    pub job: u64,
    pub entries: usize,
    epoch: u64,
}

impl Turn {
    fn current(self, state: &AppState) -> bool {
        state.session_id == Some(self.session)
            && state.transcript_epoch == self.epoch
            && state.transcript.len() >= self.entries
    }
}

pub(super) struct Route(pub Arc<dyn Provider>);

impl PartialEq for Route {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Identity only for the parked input. The selection retains just the
/// chosen span, with the original saved message and chat revision.
pub(super) struct SelectionProof {
    pub passage: super::clipboard::selection::Passage,
    pub revision: Uuid,
    pub editor: super::app::EditorField,
    pub history: std::sync::Weak<()>,
    pub queue: Uuid,
    pub mini: Option<usize>,
    pub view: super::display::TranscriptDisplay,
}

#[derive(Clone)]
pub(super) struct Selected(pub Arc<SelectionProof>);

impl PartialEq for Selected {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

#[derive(PartialEq)]
pub(super) struct Review {
    pub selection: Option<Selected>,
    pub row: SessionRecord,
    pub workspace: WorkspaceDirectory,
    pub route: Route,
    pub model: ModelSpec,
    // The same two zeroes may identify a published free route or a
    // gateway without rates. Keep that distinction in the approved value.
    pub pricing_known: bool,
    pub body: Zeroizing<String>,
    // With no prior results, an opted-in and an ordinary request may
    // have identical text. The enabled methods still change the request.
    pub exploration: Option<crate::runtime::aside::explore::Exploration>,
    pub entries: usize,
    pub exchanges: usize,
    pub limit: u32,
}

// The worker does not hold this handle. Escape, interruption and terminal
// teardown all drop it, cancelling the stream and finalizing its usage.
pub(super) struct Running {
    pub id: Uuid,
    pub task: AbortHandle,
    // Recheck against this snapshot as well as the current credentials.
    // A rotated key must not reappear in a delayed answer.
    pub guard: crate::runtime::aside::Guard,
}

impl PartialEq for Running {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum AnswerView {
    Plain,
    Markdown,
    Source,
}

// Only a source containing tabs needs escaping. Quote backslashes there
// too so a literal \t is distinct from an actual tab in the copied text.
pub(super) fn escaped_source(answer: &str) -> Option<Zeroizing<String>> {
    if !answer.contains('\t') {
        return None;
    }
    let mut escaped = Zeroizing::new(String::with_capacity(answer.len()));
    for ch in answer.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '\t' => escaped.push_str("\\t"),
            _ => escaped.push(ch),
        }
    }
    Some(escaped)
}

#[derive(Clone, PartialEq)]
pub(super) enum Phase {
    Edit,
    Review(Arc<Review>),
    Waiting(Arc<Review>, Arc<Running>),
    Lookup(Arc<Review>, Arc<lookup::Plan>),
    Looking(Arc<Review>, Arc<Running>),
    Answer(Arc<Review>, Zeroizing<String>, AnswerView),
    Failed(&'static str),
}

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) struct Paint {
    pub screen: Option<ratatui::layout::Size>,
    pub saved: Option<saved::Mark>,
    pub empty_edit: bool,
    pub width: u16,
    pub height: u16,
    pub page: usize,
    pub max: usize,
    pub offset: usize,
    pub reviewed: usize,
    pub complete: bool,
    pub visible: bool,
}

/// Scoped to the originating session. Debug intentionally omits all text.
#[derive(Clone, PartialEq)]
pub struct Menu {
    pub(super) session: Uuid,
    pub(super) turn: Option<Turn>,
    pub(super) settled: bool,
    workspace: PathBuf,
    model: String,
    mode: AgentMode,
    pub(super) slash: Option<Zeroizing<String>>,
    pub(super) question: Zeroizing<String>,
    pub(super) history: crate::runtime::aside::SideHistory,
    pub(super) saved: saved::Saved,
    pub(super) destination: Option<handoff::Target>,
    pub(super) cursor: usize,
    pub(super) include: bool,
    pub(super) selection: Option<Selected>,
    pub(super) phase: Phase,
    pub(super) error: Option<&'static str>,
    pub(super) expanded: bool,
    pub(super) paint: Paint,
    pub(super) pending: Option<Uuid>,
    pub(super) answer_key: Option<KeyCode>,
    lookup_ticket: Option<lookup::Ticket>,
    pub(super) check_lookup_page: bool,
}

impl fmt::Debug for Menu {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SideQuestion").finish_non_exhaustive()
    }
}

impl Menu {
    pub(super) fn invalidate(&mut self) {
        self.saved.invalidate();
        self.lookup_ticket = None;
        self.check_lookup_page = true;
        self.pending = None;
        self.answer_key = None;
        self.paint = Paint::default();
    }

    pub(super) fn set_phase(&mut self, phase: Phase) {
        self.local_view(None);
        if matches!(phase, Phase::Failed(_)) {
            self.selection = None;
        }
        if matches!(phase, Phase::Failed(_)) && self.saved.origin.is_some() {
            self.saved.origin = None;
            self.history = Default::default();
        }
        self.phase = phase;
    }

    fn request(&mut self) -> Vec<Effect> {
        let id = Uuid::new_v4();
        self.pending = Some(id);
        vec![Effect::Aside(id)]
    }

    pub(super) fn paste(&mut self, text: &str) {
        if self.selection.is_some() && matches!(self.phase, Phase::Edit) && !self.paint.visible {
            return;
        }
        if self.saved.panel.is_some() || self.saved.pending() {
            self.local_view(None);
            self.error = Some("Paste cancelled the local review.");
            return;
        }
        if matches!(self.phase, Phase::Answer(..) | Phase::Lookup(..))
            || matches!(&self.phase, Phase::Review(review)
                if review.exploration.is_some() || review.selection.is_some())
        {
            self.invalidate();
            return;
        }
        if !matches!(self.phase, Phase::Edit) || self.pending.is_some() {
            return;
        }
        if self.question.len().saturating_add(text.len()) > MAX_QUESTION || !printable(text) {
            self.error = Some(QUESTION);
            return;
        }
        self.error = None;
        self.question.insert_str(self.cursor, text);
        self.cursor += text.len();
    }

    fn edit(&mut self, key: KeyEvent) -> Vec<Effect> {
        let previous = self.question[..self.cursor]
            .char_indices()
            .next_back()
            .map_or(0, |(index, _)| index);
        let next = self.cursor
            + self.question[self.cursor..]
                .chars()
                .next()
                .map_or(0, char::len_utf8);
        let plain = key.modifiers.is_empty();
        match key.code {
            KeyCode::Enter if plain && key.kind == KeyEventKind::Press && self.paint.visible => {
                if self.question.trim().is_empty() {
                    self.error = Some(QUESTION);
                } else {
                    return self.request();
                }
            }
            KeyCode::Char('n' | 'N')
                if key.modifiers == KeyModifiers::CONTROL
                    && key.kind == KeyEventKind::Press
                    && self.paint.visible
                    && (!self.history.is_empty() || self.saved.origin.is_some()) =>
            {
                self.saved.origin = None;
                self.history = Default::default();
                self.error =
                    Some("Previous side answers removed. Your current question is unchanged.");
                self.invalidate();
            }
            KeyCode::Char('u' | 'U') if key.modifiers == KeyModifiers::CONTROL => {
                self.question.clear();
                self.cursor = 0;
                self.error = None;
            }
            KeyCode::Left if plain => self.cursor = previous,
            KeyCode::Right if plain => self.cursor = next,
            KeyCode::Home if plain => self.cursor = 0,
            KeyCode::End if plain => self.cursor = self.question.len(),
            KeyCode::Backspace if plain => {
                self.question.replace_range(previous..self.cursor, "");
                self.cursor = previous;
                self.error = None;
            }
            KeyCode::Delete if plain => {
                self.question.replace_range(self.cursor..next, "");
                self.error = None;
            }
            KeyCode::Enter if key.modifiers == KeyModifiers::SHIFT => self.paste("\n"),
            KeyCode::Char(ch) if plain || key.modifiers == KeyModifiers::SHIFT => {
                self.paste(ch.encode_utf8(&mut [0; 4]))
            }
            _ => {}
        }
        Vec::new()
    }

    pub(super) fn answer_gesture(&self, key: KeyEvent) -> bool {
        let Phase::Answer(_, _, view) = &self.phase else {
            return false;
        };
        self.saved.panel.is_none()
            && self.paint.saved.is_none()
            && self.paint.visible
            && key.kind == KeyEventKind::Press
            && (key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT)
            && match key.code {
                KeyCode::Char('c' | 'C') => *view == AnswerView::Markdown || self.paint.complete,
                KeyCode::Char('s' | 'S') => *view != AnswerView::Plain,
                KeyCode::Char('r' | 'R' | 'f' | 'F') => true,
                _ => false,
            }
    }

    fn scroll(&mut self, code: KeyCode, step: usize) {
        let p = &mut self.paint;
        let offset = match code {
            KeyCode::Up => p.offset.saturating_sub(step),
            KeyCode::Down => p.offset.saturating_add(step).min(p.max),
            KeyCode::PageUp => p.offset.saturating_sub(p.page),
            KeyCode::PageDown => p.offset.saturating_add(p.page).min(p.max),
            KeyCode::Home => 0,
            KeyCode::End => p.max,
            _ => return,
        };
        if offset != p.offset {
            p.visible = false;
            self.check_lookup_page = true;
            p.offset = offset;
            self.pending = None;
            self.lookup_ticket = None;
        }
    }

    pub(super) fn wheel(&mut self, kind: MouseEventKind) {
        if self.saved.panel.is_some() {
            self.local_wheel(kind);
            return;
        }
        if matches!(
            self.phase,
            Phase::Review(_) | Phase::Lookup(..) | Phase::Answer(..)
        ) {
            let rows = self.paint.page.min(3);
            match kind {
                MouseEventKind::ScrollUp => self.scroll(KeyCode::Up, rows),
                MouseEventKind::ScrollDown => self.scroll(KeyCode::Down, rows),
                _ => {}
            }
        }
    }
}

impl AppState {
    pub(super) fn begin_aside_turn(&mut self, session: Uuid, job: u64) {
        self.abort_aside_turn();
        self.aside_turn = Some(Turn {
            session,
            job,
            entries: self.transcript.len(),
            epoch: self.transcript_epoch,
        });
    }

    pub(super) fn abort_aside_turn(&mut self) {
        self.aside_turn = None;
        if matches!(self.overlay, Overlay::Aside(_)) {
            self.close_overlay();
        }
    }

    pub(super) fn finish_aside_turn(&mut self, job: u64, completed: bool) {
        let Some(turn) = self.aside_turn.filter(|turn| turn.job == job) else {
            return;
        };
        self.aside_turn = None;
        let valid = completed && turn.current(self);
        let Overlay::Aside(menu) = &mut self.overlay else {
            return;
        };
        if !valid || menu.turn != Some(turn) {
            self.close_overlay();
            return;
        }
        // An approved question still owns its original snapshot after the
        // foreground turn settles. A pending review needs a fresh decision.
        if matches!(menu.phase, Phase::Review(_) | Phase::Edit) && !menu.owns_paid_question() {
            menu.turn = None;
            menu.set_phase(Phase::Edit);
            menu.error = Some("Turn finished. Enter reviews the updated chat.");
        } else {
            menu.settled = true;
        }
    }

    fn aside_available(&self) -> bool {
        self.prompt_available()
            && !self.auto_approve
            && self.active_agent.is_none()
            && self.worker_parent.is_none()
            && self.tabs.running.is_empty()
    }

    fn aside_start(&self) -> bool {
        self.aside_available()
            && if self.busy {
                !self.turn_finished_seen && self.aside_turn.is_some_and(|turn| turn.current(self))
            } else {
                self.aside_turn.is_none()
                    && self
                        .session_id
                        .is_some_and(|id| !self.followups.running(id))
            }
    }

    fn aside_owner(&self, menu: &Menu) -> bool {
        match menu.turn {
            None => !self.busy && self.aside_start(),
            Some(turn) => {
                self.aside_available()
                    && turn.current(self)
                    && if menu.settled {
                        self.aside_turn.is_none() && !self.busy
                    } else {
                        self.aside_turn == Some(turn) && (self.busy || self.turn_finished_seen)
                    }
            }
        }
    }

    fn passage_ready(&self) -> bool {
        self.aside_start()
            && !self.directory_blurred
            && self.permission_note.is_none()
            && self.pip.is_none()
            && !self.terminals.private()
            && !self.history_barrier
            && !self.picker_barrier
            && !self.clipboard_barrier
    }

    pub(super) fn may_ask_selection(&self) -> bool {
        self.passage_ready() && self.selection.can_ask(self)
    }

    pub(super) fn may_ask_found(&self) -> bool {
        super::find::active(self)
            && self.passage_ready()
            && self.passage_frame_ready()
            && !self.selection.active()
    }

    pub(super) fn request_aside(&mut self, slash: bool) -> Vec<Effect> {
        self.suppress_repeat = true;
        if self.overlay.is_modal() {
            return Vec::new();
        }
        let Some(session) = self.session_id.filter(|_| self.aside_start()) else {
            self.push_notice(NoticeKind::Warning, IDLE);
            return Vec::new();
        };
        let draft = slash.then(|| Zeroizing::new(self.composer.text()));
        let mut question = Zeroizing::new(String::new());
        if let Some(line) = &draft {
            if self.composer.has_recall_draft()
                || self.composer.selection().is_some()
                || self.composer.cursor() != self.composer.chars().len()
                || !command(line)
                    && !SPELLINGS.iter().any(|name| {
                        name.get(..line.len())
                            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(line))
                    })
            {
                self.push_notice(
                    NoticeKind::Warning,
                    "Use Ctrl+P to ask a side question without changing this draft.",
                );
                return Vec::new();
            }
            let body = argument(line).unwrap_or_default();
            if body.len() > MAX_QUESTION || !printable(body) {
                self.push_notice(NoticeKind::Warning, QUESTION);
                return Vec::new();
            }
            question.push_str(body);
        }
        let mut menu = Menu {
            session,
            turn: self.aside_turn,
            settled: false,
            workspace: self.workspace_root.clone(),
            model: self.model_id.clone(),
            mode: self.mode,
            slash: draft,
            cursor: question.len(),
            question,
            history: Default::default(),
            saved: Default::default(),
            destination: None,
            include: true,
            selection: None,
            phase: Phase::Edit,
            error: None,
            expanded: false,
            paint: Paint::default(),
            pending: None,
            answer_key: None,
            lookup_ticket: None,
            check_lookup_page: false,
        };
        let effects = if menu.question.is_empty() {
            Vec::new()
        } else {
            menu.request()
        };
        self.overlay = Overlay::Aside(Box::new(menu));
        effects
    }

    pub(super) fn displayed_aside(&self) -> Option<&Menu> {
        let Overlay::Aside(menu) = &self.overlay else {
            return None;
        };
        (self.aside_owner(menu)
            && self.session_id == Some(menu.session)
            && self.workspace_root == menu.workspace
            && self.mode == menu.mode
            && self.model_id == menu.model
            && menu
                .slash
                .as_ref()
                .is_none_or(|line| self.composer.chars().iter().copied().eq(line.chars())))
        .then_some(menu)
    }

    pub(super) fn aside_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        use super::keymap::Action;
        let press = key.kind == KeyEventKind::Press;
        if self.displayed_aside().is_none()
            || !self.directory_blurred && self.keymap.modal_shortcut(Action::AsideClose, key)
            || press
                && key.modifiers == KeyModifiers::CONTROL
                && matches!(key.code, KeyCode::Char('c' | 'C'))
        {
            self.close_overlay();
            self.suppress_repeat = true;
            return Vec::new();
        }
        let Overlay::Aside(menu) = &mut self.overlay else {
            return Vec::new();
        };
        if !self.directory_blurred && self.keymap.modal_shortcut(Action::AsideFullscreen, key) {
            // Keep the conversation, cursor and live request. Old line numbers
            // can no longer prove which portions have actually been seen.
            menu.expanded = !menu.expanded;
            menu.invalidate();
            self.suppress_repeat = true;
            return Vec::new();
        }
        if let Some(actions) = menu.local_key(key) {
            self.suppress_repeat = true;
            return actions;
        }
        if press && key.code == KeyCode::Esc {
            self.close_overlay();
            self.suppress_repeat = true;
            return Vec::new();
        }
        if matches!(menu.phase, Phase::Edit) {
            if menu.selection.is_some() && !menu.paint.visible {
                return Vec::new();
            }
            return menu.edit(key);
        }
        if menu.answer_gesture(key) {
            let id = Uuid::new_v4();
            menu.pending = Some(id);
            menu.answer_key = Some(key.code);
            return vec![Effect::AsideAnswer(id)];
        }
        if let Some(action) = menu.lookup_key(key) {
            self.suppress_repeat = true;
            return vec![action];
        }
        if matches!(&menu.phase, Phase::Review(review) if review.exploration.is_none())
            && press
            && menu.paint.visible
        {
            if key.modifiers.is_empty() && key.code == KeyCode::Tab && menu.selection.is_none() {
                menu.include = !menu.include;
                menu.set_phase(Phase::Edit);
                return menu.request();
            }
            if key.modifiers == KeyModifiers::CONTROL
                && matches!(key.code, KeyCode::Char('y' | 'Y'))
                && menu.paint.complete
            {
                return menu.request();
            }
        }
        if key.modifiers.is_empty() {
            let code = match key.code {
                KeyCode::Char('k') => KeyCode::Up,
                KeyCode::Char('j') => KeyCode::Down,
                code => code,
            };
            menu.scroll(code, 1);
        }
        Vec::new()
    }
}
