//! Review the current chat's waiting prompts in memory. Opening the editor
//! pauses the waiting items. Only a separate, fully reviewed steer can
//! deliver an item to the already running primary turn.
pub(super) mod pointer;
pub(super) mod withdraw;

use super::find::timeline::Page;
use super::keymap::Action;
use opencode_core::model::ModelSpec;
use opencode_storage::repository::SessionRecord;
use std::{collections::VecDeque, fmt, sync::Arc};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use uuid::Uuid;

use super::state::{AppState, Effect, NoticeKind, Overlay};

pub(super) const STEER_LABEL: usize = 2;
pub(super) const WAITING_LABEL: usize = STEER_LABEL + 1;
// The final slots describe keyboard cues, never mouse targets.
pub(super) const ENTER_LABEL: usize = WAITING_LABEL + 1;
pub(super) const BUSY_LABEL: usize = ENTER_LABEL + 1;
pub(super) const FRONT_LABEL: usize = BUSY_LABEL + 1;
pub(super) type Labels = [Option<ratatui::layout::Rect>; FRONT_LABEL + 1];

const QUERY_CHARS: usize = 256;
const OCCUPIED: &str = "Empty the draft and detach files before restoring a follow-up.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum QueueAction {
    Add,
    Inspect { slash: bool },
    First,
    Restore,
    Remove,
    Move { earlier: bool },
}

#[derive(Clone, Copy, PartialEq)]
enum QueueFocus {
    First,
    Label(usize),
    Latest,
}

/// A single request bound to a queue revision. A snapshot guards operations
/// that clear the composer, and is never included in diagnostics.
#[derive(Clone, PartialEq)]
pub struct QueueRequest {
    pub(super) session: Uuid,
    revision: Uuid,
    action: QueueAction,
    focus: QueueFocus,
    row: Option<(usize, Uuid)>,
    draft: Option<String>,
}

impl QueueRequest {
    pub(super) fn enter_review(&self, session: Uuid, revision: Uuid) -> bool {
        self.action == QueueAction::Inspect { slash: false }
            && self.session == session
            && self.revision == revision
            && self.focus == QueueFocus::Label(ENTER_LABEL)
            && self.row.is_none()
            && self.draft.is_none()
    }
}

impl fmt::Debug for QueueRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QueueRequest")
            .field("action", &self.action)
            .field("row", &self.row)
            .finish_non_exhaustive()
    }
}

/// Rows index a bounded, versioned list. Never copy queued text here.
#[derive(Clone, PartialEq)]
pub struct QueueMenu {
    session: Uuid,
    reserved: Option<(usize, Uuid)>,
    revision: Uuid,
    selection_id: Uuid,
    pub(super) query: String,
    pub(super) filter_rejected: bool,
    pub(super) matches: Vec<usize>,
    pub(super) selected: usize,
    pub(super) click_wait: bool,
    pub(super) deleting: bool,
    pub(super) confirmation_visible: bool,
    pub(super) warning: Option<&'static str>,
    pub(super) offset: usize,
    pub(super) preview_size: (usize, usize),
    pub(super) painted: Option<Source>,
    pub(super) pointer: Option<Box<pointer::Frame>>,
    job: Option<u64>,
    pub(super) merge: Option<Box<MergeFrame>>,
    ticket: Option<(Uuid, Source, QueuePlan)>,
    pub(super) review: Option<Box<Review>>,
}

impl fmt::Debug for QueueMenu {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QueueMenu")
            .field("rows", &self.matches.len())
            .finish_non_exhaustive()
    }
}

impl QueueMenu {
    pub(super) fn read_only(&self) -> bool {
        self.reserved.is_some()
    }

    pub(super) fn ordinal(&self, index: usize) -> usize {
        index + 1 - usize::from(self.reserved.is_some_and(|(held, _)| held < index))
    }

    pub(super) fn selection(&self) -> Option<usize> {
        self.matches.get(self.selected).copied()
    }

    pub(super) fn reset_selection(&mut self) {
        self.disarm_steer();
        self.selection_id = Uuid::new_v4();
        self.deleting = false;
        self.confirmation_visible = false;
        self.warning = None;
        self.offset = 0;
    }

    fn filter(&mut self, followups: &super::followups::Followups, fold: bool) {
        self.reset_selection();
        let query = self.query.to_lowercase();
        let count = followups.list(self.session).map_or(0, VecDeque::len);
        self.matches = (0..count)
            .filter_map(|index| {
                if self.reserved.is_some_and(|(held, _)| held == index) {
                    return None;
                }
                let text = followups.summary(self.session, index, fold)?.to_lowercase();
                query
                    .split_whitespace()
                    .all(|word| text.contains(word))
                    .then_some(index)
            })
            .collect();
        self.selected = self.selected.min(self.matches.len().saturating_sub(1));
    }
}

/// Only a physical, unmodified Enter can request an explanation or
/// review the fresh queue receipt belonging to this editor and job.
pub(super) enum BusyEnter {
    Explain,
    Review,
    Steer,
}

// Direct host keystrokes only. Never infer authorship from the draft's
// contents or keep a second copy of the user's line.
#[derive(Debug)]
pub(super) struct BusyLine {
    owner: std::sync::Weak<()>,
    editor: std::sync::Weak<()>,
    session: Uuid,
    job: u64,
    revision: Uuid,
    epoch: u64,
}

pub(super) struct Guidance {
    editor: std::sync::Weak<()>,
    cursor: usize,
    session: Uuid,
    epoch: u64,
    revision: Uuid,
    queue_possible: bool,
}

impl fmt::Debug for Guidance {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Guidance").finish_non_exhaustive()
    }
}

impl AppState {
    fn busy_line_job(&self) -> Option<u64> {
        if !self.busy
            || !self.keymap.busy_enter_steers()
            || self.selected_tool.is_some()
            || self.terminals.focused()
            || self.composer.cursor() != self.composer.chars().len()
            || self.composer.chars().len() > 512
            || !self.may_use_busy_enter()
        {
            return None;
        }
        self.followups.active_steer_job(self.session_id?)
    }

    fn current_busy_line(&self) -> Option<&BusyLine> {
        let line = self.busy_line.as_deref()?;
        (self.session_id == Some(line.session)
            && self.transcript_epoch == line.epoch
            && self.followups.revision() == line.revision
            && self.busy_line_job() == Some(line.job)
            && line.editor.ptr_eq(&self.composer.projection_revision()))
        .then_some(line)
    }

    pub(super) fn busy_line_belongs(&self, owner: &Arc<()>, job: Option<u64>) -> bool {
        self.current_busy_line()
            .is_some_and(|line| job == Some(line.job) && line.owner.ptr_eq(&Arc::downgrade(owner)))
    }

    pub(super) fn busy_line_edit(
        &self,
        key: KeyEvent,
        owner: &Arc<()>,
        job: Option<u64>,
    ) -> Option<usize> {
        if self.busy_line_job()? != job?
            || !self.composer.is_empty() && !self.busy_line_belongs(owner, job)
        {
            return None;
        }
        let length = self.composer.chars().len();
        match key.code {
            KeyCode::Char(ch)
                if !ch.is_control() && (key.modifiers - KeyModifiers::SHIFT).is_empty() =>
            {
                Some(length + 1)
            }
            KeyCode::Backspace if key.modifiers.is_empty() => self.composer.typed_backspace_end(),
            _ => None,
        }
    }

    pub(super) fn remember_busy_line(
        &mut self,
        key: KeyEvent,
        expected: Option<usize>,
        owner: &Arc<()>,
    ) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        self.busy_line = None;
        let chars = self.composer.chars();
        if expected != Some(chars.len())
            || chars.is_empty()
            || matches!(key.code,KeyCode::Char(ch) if chars.last()!=Some(&ch))
        {
            return;
        }
        if let (Some(session), Some(job)) = (self.session_id, self.busy_line_job()) {
            self.busy_line = Some(Box::new(BusyLine {
                owner: Arc::downgrade(owner),
                editor: self.composer.projection_revision(),
                session,
                job,
                revision: self.followups.revision(),
                epoch: self.transcript_epoch,
            }));
        }
    }

    pub(super) fn may_steer_by_enter(&self) -> bool {
        if self.current_busy_line().is_none() {
            return false;
        }
        Self::plain_enter_line(&self.composer.text())
    }

    pub(super) fn enter_front(&self) -> Option<(u64, &str)> {
        if !self.keymap.queued_enter_steers()
            || !self.empty_queue_input()
            || self.terminals.focused()
        {
            return None;
        }
        let (job, text) = self.followups.enter_front(self.session_id?)?;
        (text.chars().count() <= 512 && Self::plain_enter_line(text)).then_some((job, text))
    }

    fn plain_enter_line(text: &str) -> bool {
        text.trim() == text
            && !text.contains('@')
            && !text.chars().any(super::palette::unsafe_character)
            && super::followups::plain_prompt(text)
            && !super::credentials::reserved(text)
            && !super::editor::sensitive_line(text)
            && !opencode_core::agent::contains_background_result(text)
            && !text.starts_with("[Forwarded from chat ")
    }

    pub(super) fn may_use_busy_enter(&self) -> bool {
        self.busy
            && !self.turn_finished_seen
            && !self.directory_blurred
            && !self.picker_barrier
            && !self.clipboard_barrier
            && !self.history_barrier
            && !self.context_paint_pending()
            && self.worker_parent.is_none()
            && self.overlay.is_none()
            && self.prompt_available()
            && !self.leader_pending()
            && !self.quit_armed
            && self.status_location().is_none()
            && self.restored_review().is_none()
            && !self.has_files()
            && !self.selection.active()
            && !self.composer.has_recall_draft()
            && self.composer.plain_queue_input()
            && self
                .session_id
                .is_some_and(|s| self.followups.running(s) && !self.followups.delivery_pending(s))
    }

    fn empty_queue_input(&self) -> bool {
        self.composer.is_empty()
            && self.selected_tool.is_none()
            && self.queued().is_some()
            && self.may_use_busy_enter()
    }

    pub(super) fn may_review_by_enter(&self) -> bool {
        self.empty_queue_input() && self.pending_steer_id().is_none()
    }

    pub(super) fn queue_enter_available(&self) -> bool {
        self.may_review_by_enter() || self.enter_front().is_some()
    }

    pub(super) fn explain_busy_enter(&mut self) {
        let Some(session) = self.session_id else {
            return;
        };
        let draft = self.composer.text();
        if !self.may_use_busy_enter() || !super::followups::plain_prompt(&draft) {
            return;
        }
        self.queue_help = Some(Guidance {
            editor: self.composer.projection_revision(),
            cursor: self.composer.cursor(),
            session,
            epoch: self.transcript_epoch,
            revision: self.followups.revision(),
            queue_possible: self.queue_limit(&draft).is_none(),
        });
    }

    /// Only generated keyboard labels are shown. Never retain or repeat
    /// any draft contents, including when the regular footer is clipped.
    pub(super) fn busy_enter_help(&self, width: usize) -> Option<String> {
        let info = self.queue_help.as_ref()?;
        if self.session_id != Some(info.session)
            || self.transcript_epoch != info.epoch
            || self.followups.revision() != info.revision
            || self.composer.cursor() != info.cursor
            || !info.editor.ptr_eq(&self.composer.projection_revision())
            || !self.may_use_busy_enter()
        {
            return None;
        }
        let mut hint = String::from(if width < 10 { "Kept" } else { "Draft kept" });
        let mut append = |key: &str, action: &str| {
            if !key.is_empty() && hint.len() + key.len() + action.len() + 4 <= width {
                hint.push_str(" - ");
                hint.push_str(key);
                hint.push(' ');
                hint.push_str(action);
            }
        };
        // Ctrl+S and Ctrl+Q are reserved, even if the extra "prompt.queue"
        // binding has been replaced or disabled.
        append(
            "Ctrl+S",
            if self.pending_steer_id().is_some() {
                "review pending"
            } else {
                "steer"
            },
        );
        if info.queue_possible {
            let configured = self.short_hint("prompt.queue", "Ctrl+X Enter", "Ctrl+Q");
            let key = if configured == "Ctrl+X Enter" {
                "Ctrl+Q"
            } else {
                &configured
            };
            append(key, "queue");
        }
        Some(hint)
    }
}

impl AppState {
    /// Never let a request for approval leave a destructive confirmation
    /// behind it, or let resolving that request restart a waiting queue.
    pub(super) fn interrupt_queue(&mut self) {
        self.queue_help = None;
        if let Some(session) = self.session_id {
            self.followups.interrupt(session);
        }
        if matches!(self.overlay, Overlay::Queue(_) | Overlay::PendingSteers(_)) {
            self.close_queue();
        }
    }

    fn dock_available(&self) -> bool {
        self.view.mouse_capture
            && self.overlay.is_none()
            && self.worker_parent.is_none()
            && self.prompt_available()
            && !self.leader_pending()
            && self.status_location().is_none()
            && self.restored_review().is_none()
            && !self.selection.active()
    }

    pub(super) fn dock_ready(&self) -> bool {
        self.queue_label_ready() || (self.dock_available() && self.steer_label().is_some())
    }

    // A steer taken from the queue retains its slot while pending and
    // follows the direct receipts. Show only a count and receipt identity.
    pub(super) fn steer_label(&self) -> Option<(Uuid, usize)> {
        self.pending_steer_id()?;
        self.followups
            .pending(self.session_id?)
            .enumerate()
            .last()
            .map(|(i, item)| (item.receipt, i + 1))
    }

    pub(super) fn queue_label_ready(&self) -> bool {
        self.dock_available()
            && self.queued().is_some()
            && self
                .session_id
                .is_some_and(|s| !self.followups.delivery_pending(s))
    }

    pub(super) fn waiting_count(&self) -> usize {
        self.queued()
            .map_or(0, |items| items.len())
            .saturating_sub(usize::from(
                self.session_id
                    .is_some_and(|s| self.followups.delivery_pending(s)),
            ))
    }

    fn may_browse(&self, action: QueueAction) -> bool {
        matches!(action, QueueAction::Inspect { slash: false })
            && self.pending_steer_id().is_some()
            && self.waiting_count() > 0
    }

    pub(super) fn browsing_waiting(&self) -> bool {
        matches!(&self.overlay,Overlay::Queue(menu) if menu.read_only())
    }

    pub(super) fn retire_changed_queue(&mut self) {
        if matches!(&self.overlay,Overlay::Queue(menu) if menu.read_only()
            && (!self.busy || self.turn_finished_seen || self.session_id!=Some(menu.session)
            || menu.revision!=self.followups.revision()
            || self.followups.reserved_row(menu.session)!=menu.reserved))
        {
            self.close_queue();
        }
    }

    pub(super) fn inspect_clicked_prompt(&mut self, index: usize) -> Vec<Effect> {
        self.focus_queue(QueueFocus::Label(index))
    }

    pub(super) fn review_latest_queued(&mut self) -> Vec<Effect> {
        self.focus_queue(QueueFocus::Latest)
    }

    fn focus_queue(&mut self, focus: QueueFocus) -> Vec<Effect> {
        let mut effects = self.queue_request(QueueAction::Inspect { slash: false });
        if let [Effect::Queue(request)] = effects.as_mut_slice() {
            request.focus = focus;
        }
        effects
    }

    pub(super) fn queue_review_hint(&self, session: Uuid) -> Option<String> {
        use super::completions::{BuiltinCommand, SlashCommandKind};

        if self.session_id != Some(session)
            || self.queued().is_none()
            || self.worker_parent.is_some()
            || !self.prompt_available()
            || self.overlay.is_modal()
            || self.followups.delivery_pending(session)
        {
            return None;
        }
        let native = self
            .commands
            .iter()
            .any(|row| row.kind == SlashCommandKind::Builtin(BuiltinCommand::Queue));
        if let Some(key) = self.queue_review_key(native) {
            return Some(key);
        }
        if !native {
            return None;
        }
        // A slash command needs the draft. The palette keeps the draft
        // and its cursor, even when entered from an existing completion.
        let mut named = self
            .commands
            .iter()
            .filter(|row| row.name.eq_ignore_ascii_case("queue"));
        let slash = self.overlay.is_none()
            && self.composer.is_empty()
            && !self.composer.has_recall_draft()
            && !self.has_files()
            && named
                .next()
                .is_some_and(|row| row.kind == SlashCommandKind::Builtin(BuiltinCommand::Queue))
            && named.next().is_none();
        Some(
            if slash {
                "/queue"
            } else {
                "Ctrl+P → Review queued prompts"
            }
            .into(),
        )
    }

    pub(super) fn queue_request(&mut self, action: QueueAction) -> Vec<Effect> {
        self.suppress_repeat = true;
        let Some(session) = self.session_id else {
            return Vec::new();
        };
        if self.followups.delivery_pending(session) && !self.may_browse(action) {
            self.push_notice(
                NoticeKind::Info,
                "Waiting for steer delivery. The queue is paused.",
            );
            return Vec::new();
        }
        if self.worker_parent.is_some() {
            self.worker_notice();
            return Vec::new();
        }
        if !self.prompt_available() || (action == QueueAction::First && self.queued().is_none()) {
            return Vec::new();
        }
        let row = match action {
            QueueAction::Restore | QueueAction::Remove | QueueAction::Move { .. } => {
                let Overlay::Queue(menu) = &self.overlay else {
                    return Vec::new();
                };
                if menu.click_wait {
                    return Vec::new();
                }
                let Some(row) = menu.selection() else {
                    return Vec::new();
                };
                Some((row, menu.selection_id))
            }
            _ => None,
        };
        let draft = matches!(
            action,
            QueueAction::Add | QueueAction::Inspect { slash: true }
        )
        .then(|| self.composer.text());
        vec![Effect::Queue(QueueRequest {
            session,
            revision: self.followups.revision(),
            action,
            focus: QueueFocus::First,
            row,
            draft,
        })]
    }

    pub(super) fn apply_queue_request(&mut self, request: QueueRequest, job: Option<u64>) {
        let QueueRequest {
            session,
            revision,
            action,
            focus,
            row,
            draft,
        } = request;
        if self.session_id != Some(session)
            || (self.followups.delivery_pending(session) && !self.may_browse(action))
            || self.followups.revision() != revision
            || draft
                .as_ref()
                .is_some_and(|old| old != &self.composer.text())
        {
            return;
        }
        if let Some((index, selection_id)) = row {
            let Overlay::Queue(menu) = &self.overlay else {
                return;
            };
            if menu.read_only()
                || menu.review.is_some()
                || menu.ticket.is_some()
                || menu.click_wait
                || menu.session != session
                || menu.revision != revision
                || menu.selection_id != selection_id
                || menu.selection() != Some(index)
                || menu.deleting != (action == QueueAction::Remove)
                || (menu.deleting && !menu.confirmation_visible)
            {
                return;
            }
        } else if self.overlay.is_modal() {
            return;
        }
        if draft.is_some() && self.composer.has_recall_draft() {
            let hint = self.next_prompt_key().map_or_else(
                || "Use Ctrl+P → Return to draft first.".to_owned(),
                |key| format!("Return to your draft with {key} first."),
            );
            self.push_notice(NoticeKind::Warning, hint);
            return;
        }
        let row = row.map(|(index, _)| index);
        match action {
            QueueAction::Add => {
                if let Some(job) = job.filter(|_| self.busy) {
                    self.queue_draft(session, job);
                }
            }
            QueueAction::Inspect { slash } => {
                let reserved = self.followups.reserved_row(session);
                let clicked = match focus {
                    QueueFocus::Label(index) => Some(index),
                    QueueFocus::Latest
                        if slash || !self.turn_shortcut_ready() || self.waiting_count() == 0 =>
                    {
                        return
                    }
                    _ => None,
                };
                if clicked.is_some_and(|index| {
                    slash
                        || if index == ENTER_LABEL {
                            self.queue_labels[index].is_none() || !self.may_review_by_enter()
                        } else if reserved.is_some() {
                            index != WAITING_LABEL || !self.dock_available()
                        } else {
                            index >= STEER_LABEL
                                || !self.queue_label_ready()
                                || self.queued().is_none_or(|items| index >= items.len())
                        }
                }) {
                    return;
                }
                let mut query = String::new();
                if slash {
                    if self.composer.cursor() != self.composer.chars().len() {
                        let hint = self.queue_review_hint(session).map_or_else(
                            || "Move to the end of the draft.".to_owned(),
                            |key| format!("Move to the end of the draft or use {key}."),
                        );
                        self.push_notice(NoticeKind::Warning, hint);
                        return;
                    }
                    let Some(command) = draft.as_deref().and_then(|s| s.strip_prefix('/')) else {
                        return;
                    };
                    if !command.chars().all(super::find::safe_character) {
                        self.push_notice(NoticeKind::Warning, "Use one line to search the queue.");
                        return;
                    }
                    if let Some((_, args)) = command.split_once(char::is_whitespace) {
                        let args = args.trim();
                        if args.chars().nth(QUERY_CHARS).is_some() {
                            self.push_notice(NoticeKind::Warning, "Use up to 256 characters to search the queue. Your draft was kept.");
                            return;
                        }
                        query.push_str(args);
                    }
                    self.composer.clear();
                    self.close_overlay();
                }
                if self.queued().is_none() {
                    self.push_notice(
                        NoticeKind::Info,
                        if self.keymap.queue_on_f8() {
                            "No waiting prompts. Queue text with Ctrl+Q or F8 during a turn."
                        } else {
                            "No waiting prompts. Queue text with Ctrl+Q during a turn."
                        },
                    );
                    return;
                }
                if reserved.is_none() {
                    self.followups.pause();
                }
                let mut menu = QueueMenu {
                    session,
                    reserved,
                    revision: self.followups.revision(),
                    selection_id: Uuid::new_v4(),
                    query,
                    filter_rejected: false,
                    matches: Vec::new(),
                    selected: clicked
                        .filter(|&index| reserved.is_none() && index != ENTER_LABEL)
                        .unwrap_or_default(),
                    click_wait: focus != QueueFocus::First,
                    deleting: false,
                    confirmation_visible: false,
                    warning: None,
                    offset: 0,
                    preview_size: (0, 0),
                    painted: None,
                    pointer: None,
                    job,
                    merge: None,
                    ticket: None,
                    review: None,
                };
                menu.filter(&self.followups, self.view.paste_summary);
                // Filter first so a steer that still owns its row can
                // never be selected. Wait for this exact row to paint.
                if focus == QueueFocus::Latest {
                    menu.selected = menu.matches.len().saturating_sub(1);
                }
                self.overlay = Overlay::Queue(menu);
            }
            QueueAction::First | QueueAction::Restore => {
                if !self.composer.is_empty() || self.has_files() || self.composer.has_recall_draft()
                {
                    if let Overlay::Queue(menu) = &mut self.overlay {
                        menu.warning = Some(OCCUPIED);
                    } else {
                        self.followups.pause();
                        self.push_notice(NoticeKind::Warning, OCCUPIED);
                    }
                    return;
                }
                if let Some((draft, origin)) =
                    self.followups.take_draft(session, row.unwrap_or_default())
                {
                    if self.queued().is_some() {
                        self.followups.pause();
                    }
                    self.close_overlay();
                    self.composer.restore_queued(&draft, origin);
                    // Both Ctrl+K and picker restoration can leave an Enter
                    // or steer key buffered before the draft becomes visible.
                    self.picker_barrier = true;
                }
            }
            QueueAction::Remove | QueueAction::Move { .. } => {
                let Some(index) = row else { return };
                let Overlay::Queue(menu) = &mut self.overlay else {
                    return;
                };
                if let QueueAction::Move { earlier } = action {
                    if !menu.query.trim().is_empty() {
                        menu.warning = Some("Clear the filter before moving a prompt.");
                        return;
                    }
                    let Some(next) = self.followups.move_prompt(session, index, earlier) else {
                        return;
                    };
                    menu.selected = next;
                } else {
                    self.followups.remove(session, index);
                }
                if self.followups.list(session).is_some() {
                    menu.revision = self.followups.revision();
                    menu.filter(&self.followups, self.view.paste_summary);
                } else {
                    self.close_queue();
                }
            }
        }
    }

    fn close_queue(&mut self) {
        self.close_overlay();
        self.suppress_repeat = true;
        self.refresh_completion_overlay();
    }

    pub(super) fn edit_queue_query(&mut self, text: Option<&str>) {
        let Overlay::Queue(menu) = &mut self.overlay else {
            return;
        };
        if menu.click_wait || menu.filter_rejected && text.is_some() {
            return;
        }
        menu.reset_selection();
        if menu.filter_rejected {
            // Never retain the rejected text. A deliberate Backspace
            // reopens the previous filter, with the same fresh-frame
            // requirement as a row opened from the transcript.
            menu.filter_rejected = false;
            menu.click_wait = true;
        } else if let Some(text) = text {
            if text.len() > QUERY_CHARS * 4
                || !text.chars().all(super::find::safe_character)
                || menu.query.chars().count() + text.chars().count() > QUERY_CHARS
            {
                menu.matches.clear();
                menu.filter_rejected = true;
                return;
            }
            menu.query.push_str(text);
            menu.selected = 0;
        } else {
            let end = ratatui::text::Span::raw(menu.query.as_str())
                .styled_graphemes(ratatui::style::Style::new())
                .last()
                .map_or(0, |cluster| menu.query.len() - cluster.symbol.len());
            menu.query.truncate(end);
            menu.selected = 0;
        }
        menu.filter(&self.followups, self.view.paste_summary);
    }

    pub(super) fn handle_queue_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        self.retire_changed_queue();
        let Overlay::Queue(menu) = &mut self.overlay else {
            return Vec::new();
        };
        let press = key.kind == KeyEventKind::Press;
        let plain = key.modifiers.is_empty();
        let ctrl = key.modifiers == KeyModifiers::CONTROL;
        // A rejected query has no target. A clicked or repaired row
        // must be visible before any buffered shortcut can act on it.
        if menu.click_wait || menu.filter_rejected {
            if press
                && ((plain && key.code == KeyCode::Esc)
                    || (ctrl && matches!(key.code, KeyCode::Char('c' | 'C'))))
            {
                self.close_queue();
            } else if menu.filter_rejected && press && plain && key.code == KeyCode::Backspace {
                self.edit_queue_query(None);
            }
            return Vec::new();
        }
        // During delivery only search, paging and dismissal work. In
        // particular, no remapped key may restore, append or delete a row.
        if menu.read_only() {
            if ctrl && matches!(key.code, KeyCode::Char('c' | 'C'))
                || plain && key.code == KeyCode::Esc
            {
                self.close_queue();
                return Vec::new();
            }
            if !press
                || self.keymap.queued_action(key).is_some()
                || !(plain
                    && matches!(
                        key.code,
                        KeyCode::Up
                            | KeyCode::Down
                            | KeyCode::Home
                            | KeyCode::End
                            | KeyCode::PageUp
                            | KeyCode::PageDown
                            | KeyCode::Backspace
                    )
                    || (plain || key.modifiers == KeyModifiers::SHIFT)
                        && matches!(key.code, KeyCode::Char(_)))
            {
                return Vec::new();
            }
        }
        if menu.review.is_some()
            || menu.ticket.is_some()
            || (!menu.deleting
                && ctrl
                && (matches!(key.code, KeyCode::Char('s' | 'S'))
                    || matches!(key.code, KeyCode::Char('r' | 'R'))
                        && self.keymap.queued_action(key).is_none()))
        {
            return self.queue_steer_key(key);
        }
        let shortcut = self.keymap.queued_action(key);
        let undo = shortcut == Some(Action::QueueUndo);
        if !menu.deleting && undo && (!self.composer.is_empty() || menu.merge.is_some()) {
            if press {
                if let Some(merge) = menu.merge.as_mut().filter(|m| m.ticket.is_none()) {
                    let id = Uuid::new_v4();
                    merge.ticket = Some(id);
                    self.suppress_repeat = true;
                    return vec![Effect::AppendQueued(id)];
                }
            }
            return Vec::new();
        }
        menu.merge = None;
        let delete =
            (plain && key.code == KeyCode::Delete) || shortcut == Some(Action::QueueDelete);
        if ctrl && matches!(key.code, KeyCode::Char('c' | 'C')) {
            self.close_queue();
        } else if delete {
            if press && menu.selection().is_some() {
                if menu.deleting && menu.confirmation_visible {
                    return self.queue_request(QueueAction::Remove);
                }
                menu.disarm_steer();
                menu.deleting = true;
                menu.warning = None;
            }
        } else if menu.deleting {
            menu.reset_selection();
            self.suppress_repeat = true;
        } else if plain && key.code == KeyCode::Esc {
            self.close_queue();
        } else if press && ((plain && key.code == KeyCode::Enter) || undo) {
            return self.accept_overlay_selection();
        } else if matches!(key.code, KeyCode::Up | KeyCode::Down) {
            let earlier = key.code == KeyCode::Up;
            if plain {
                self.move_overlay_selection(if earlier { -1 } else { 1 });
            } else if press && matches!(key.modifiers, KeyModifiers::SHIFT | KeyModifiers::ALT) {
                return self.queue_request(QueueAction::Move { earlier });
            }
        } else if plain && press && matches!(key.code, KeyCode::Home | KeyCode::End) {
            let target = if key.code == KeyCode::Home {
                0
            } else {
                menu.matches.len().saturating_sub(1)
            };
            if menu.selected != target {
                menu.reset_selection();
                menu.selected = target;
                // A buffered restore or delete still belongs to the old row.
                menu.click_wait = true;
            }
        } else if plain && matches!(key.code, KeyCode::PageUp | KeyCode::PageDown) {
            let (width, rows) = menu.preview_size;
            if let Some(draft) = menu.selection().and_then(|index| {
                self.followups
                    .summary(menu.session, index, self.view.paste_summary)
            }) {
                let lines = super::markdown::render_text_block(
                    &draft,
                    width.max(1),
                    Default::default(),
                    &[],
                );
                let max = lines.len().saturating_sub(rows);
                menu.offset = menu.offset.min(max);
                if key.code == KeyCode::PageUp {
                    menu.offset = menu.offset.saturating_sub(rows);
                } else {
                    menu.offset = menu.offset.saturating_add(rows).min(max);
                }
            }
        } else if plain && key.code == KeyCode::Backspace {
            self.edit_queue_query(None);
        } else if let KeyCode::Char(c) = key.code {
            if (plain || key.modifiers == KeyModifiers::SHIFT) && !c.is_control() {
                self.edit_queue_query(Some(&c.to_string()));
            }
        }
        Vec::new()
    }
}

// Bind one visible append shortcut to a specific paused row and
// composer. Keep private text out of both effects and diagnostics.
#[derive(Clone, PartialEq)]
pub(super) struct MergeFrame {
    pub(super) screen: ratatui::layout::Size,
    origin: super::tabs::Identity,
    revision: Uuid,
    selection: Uuid,
    index: usize,
    job: Option<u64>,
    stamp: u64,
    ticket: Option<Uuid>,
}

impl AppState {
    pub(super) fn queue_merge_available(&self) -> bool {
        let Overlay::Queue(menu) = &self.overlay else {
            return false;
        };
        let Some(index) = menu.selection() else {
            return false;
        };
        let Some(row) = self.queued().and_then(|rows| rows.get(index)) else {
            return false;
        };
        let draft = self.composer.chars();
        self.session_id == Some(menu.session)
            && draft.len() <= super::followups::MAX_BYTES
            && draft
                .iter()
                .find(|c| !c.is_whitespace())
                .is_some_and(|&c| !matches!(c, '/' | '!'))
            && draft.iter().map(|c| c.len_utf8()).sum::<usize>() + row.len() + 2
                <= super::followups::MAX_BYTES
            && self.composer.plain_queue_input()
            && self.keymap.queue_undo_enabled()
            && !self.has_files()
            && !self.clipboard_barrier
            && self.worker_parent.is_none()
            && self.prompt_available()
            && !menu.deleting
            && menu.ticket.is_none()
            && menu.warning.is_none()
            && menu.review.is_none()
            && menu.revision == self.followups.revision()
            && !self.followups.running(menu.session)
            && !self.followups.delivery_pending(menu.session)
            && self.followups.mergeable(menu.session, index)
            && menu.job.is_some() == self.busy
            && menu.job.is_none_or(|job| {
                !self.turn_finished_seen
                    && self
                        .aside_turn
                        .is_some_and(|turn| turn.job == job && turn.session == menu.session)
            })
    }

    pub(super) fn queue_merge_frame(&self, screen: ratatui::layout::Size) -> Option<MergeFrame> {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let Overlay::Queue(menu) = &self.overlay else {
            return None;
        };
        if !self.queue_merge_available() {
            return None;
        }
        let mut stamp = DefaultHasher::new();
        self.workspace_root.hash(&mut stamp);
        self.transcript_epoch.hash(&mut stamp);
        self.active_agent.hash(&mut stamp);
        self.displayed_model().hash(&mut stamp);
        self.mode.as_str().hash(&mut stamp);
        self.composer.chars().hash(&mut stamp);
        self.composer.cursor().hash(&mut stamp);
        menu.offset.hash(&mut stamp);
        Some(MergeFrame {
            screen,
            origin: self.tabs.find(menu.session)?.identity(),
            index: menu.selection()?,
            selection: menu.selection_id,
            revision: menu.revision,
            job: menu.job,
            stamp: stamp.finish(),
            ticket: None,
        })
    }

    pub(super) fn take_queue_merge(&mut self, id: Uuid) -> Option<Box<MergeFrame>> {
        let Overlay::Queue(menu) = &mut self.overlay else {
            return None;
        };
        if menu.merge.as_ref()?.ticket != Some(id) {
            return None;
        }
        let mut frame = menu.merge.take()?;
        frame.ticket = None;
        Some(frame)
    }

    pub(super) fn merge_waiting(
        &mut self,
        frame: &MergeFrame,
        guard: &crate::runtime::aside::Guard,
    ) -> bool {
        let session = frame.origin.id;
        let Some(text) = self.queued().and_then(|list| list.get(frame.index)) else {
            return false;
        };
        let draft = self.composer.text();
        if draft.len() + 2 + text.len() > super::followups::MAX_BYTES
            || [&draft, text].into_iter().any(|part| {
                !super::find::timeline::reusable_prompt_text(part)
                    || !plain_steer(part.trim(), guard)
            })
            || !guard.automatic(&format!("{draft}\n\n{text}"))
        {
            return false;
        }
        let Some(prompt) = self.followups.remove(session, frame.index) else {
            return false;
        };
        self.composer
            .append_waiting(frame.origin, frame.index, &prompt);
        self.close_overlay();
        // A queued Enter, Ctrl+Q, Ctrl+S or legacy Ctrl+U must wait until
        // the merged text has actually reached the interactive screen.
        self.history_barrier = true;
        self.clipboard_barrier = true;
        self.suppress_repeat = true;
        self.push_notice(
            NoticeKind::Info,
            "Appended to draft. Undo returns the prompt to the paused queue.",
        );
        true
    }
}

impl MergeFrame {
    pub(super) fn current(&self, state: &AppState, job: Option<u64>) -> bool {
        job == self.job && state.queue_merge_frame(self.screen).as_ref() == Some(self)
    }
}

pub(super) fn plain_steer(text: &str, guard: &crate::runtime::aside::Guard) -> bool {
    !text.is_empty()
        && text.trim() == text
        && !text.starts_with(['/', '!'])
        && !text.starts_with("[Forwarded from chat ")
        && !opencode_core::agent::contains_background_result(text)
        && !super::credentials::reserved(text)
        && guard.automatic(text)
}

const UNAVAILABLE: &str = "Steer needs a running text turn in this chat. Your queue stayed paused.";
pub(super) const STALE: &str = "The turn or selection changed. Your queue stayed paused.";

/// Identifies one rendered row of the same paused queue and foreground job.
/// No extra copy of queued text is kept in a modal or submitted effect.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Source {
    pub session: Uuid,
    pub job: u64,
    pub index: usize,
    revision: Uuid,
    selection: Uuid,
    epoch: u64,
}

#[derive(PartialEq)]
pub(super) struct Target {
    pub owner: SessionRecord,
    pub agent: Option<String>,
    pub model: ModelSpec,
    pub route: super::aside::Route,
}

impl Target {
    pub(super) fn same(&self, other: &Self) -> bool {
        let (a, b) = (&self.owner, &other.owner);
        // A live turn can persist a step or a new title during review.
        a.id == b.id
            && a.created_at == b.created_at
            && a.workspace_path == b.workspace_path
            && a.mode == b.mode
            && a.model_id == b.model_id
            && self.agent == other.agent
            && self.model == other.model
            && self.route == other.route
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum QueuePlan {
    Steer,
    Resume,
}

pub(super) struct Reviewed {
    pub source: Source,
    pub plan: QueuePlan,
    pub target: Option<Arc<Target>>,
}

#[derive(Clone, PartialEq)]
pub(super) struct Review {
    pub plan: QueuePlan,
    pub target: Arc<Target>,
    pub source: Source,
    pub page: Page,
    pub visible: bool,
}

impl QueueMenu {
    pub(super) fn disarm_steer(&mut self) {
        self.painted = None;
        self.pointer = None;
        self.merge = None;
        self.ticket = None;
        self.review = None;
    }
}

impl AppState {
    pub(super) fn queue_source(&self) -> Option<Source> {
        let Overlay::Queue(menu) = &self.overlay else {
            return None;
        };
        let session = self.session_id?;
        if menu.read_only() {
            return None;
        }
        let job = self.followups.steer_job(session)?;
        let index = menu.selection()?;
        self.queued()?.get(index)?;
        (self.busy
            && !self.turn_finished_seen
            && self.prompt_available()
            && self.worker_parent.is_none()
            && !self.has_files()
            && !menu.deleting
            && menu.session == session
            && menu.revision == self.followups.revision()
            && self
                .aside_turn
                .is_some_and(|turn| turn.job == job && turn.session == session))
        .then_some(Source {
            session,
            job,
            index,
            revision: menu.revision,
            selection: menu.selection_id,
            epoch: self.transcript_epoch,
        })
    }

    /// Ctrl+R only reviews the complete ordered list for this foreground
    /// turn. A filter, another owner's receipt or a special draft is never
    /// silently included in a batch of ordinary follow-ups.
    pub(super) fn may_resume_queue(&self) -> bool {
        let Some(source) = self.queue_source() else {
            return false;
        };
        let Overlay::Queue(menu) = &self.overlay else {
            return false;
        };
        let key = KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL);
        self.keymap.queued_action(key).is_none()
            && !self.directory_blurred
            && !self.cancelling
            && !menu.filter_rejected
            && !menu.click_wait
            && menu.query.is_empty()
            && self.followups.can_resume(source.session, source.job)
            && self.queued().is_some_and(|queue| {
                !queue.is_empty()
                    && menu.matches.iter().copied().eq(0..queue.len())
                    && queue.iter().enumerate().all(|(idx, text)| {
                        self.followups.mergeable(source.session, idx)
                            && Self::plain_enter_line(text)
                            && !text.contains(['\r', '\n', '\t'])
                    })
            })
    }

    pub(super) fn resume_reviewed_queue(&mut self, source: Source) {
        if self.queue_source() == Some(source)
            && self.may_resume_queue()
            && self.followups.resume(source.session, source.job)
        {
            self.close_queue();
            self.push_notice(
                NoticeKind::Info,
                "Queue resumed. Each follow-up waits for the previous turn to succeed.",
            );
        } else {
            self.reject_queue_steer(STALE);
        }
    }

    pub(super) fn awaiting_queue_frame(&self) -> bool {
        matches!(&self.overlay,Overlay::Queue(menu)
            if menu.click_wait || menu.deleting && !menu.confirmation_visible
                || menu.review.as_ref().is_some_and(|review| !review.visible)
                || menu.review.is_none() && menu.painted.is_none() && self.queue_source().is_some()
                || menu.merge.is_none() && self.queue_merge_available())
    }

    pub(super) fn displayed_queue_steer(&self) -> Option<(&Review, &str)> {
        let source = self.queue_source()?;
        let Overlay::Queue(menu) = &self.overlay else {
            return None;
        };
        let review = menu.review.as_deref()?;
        let target = &review.target;
        (review.source == source
            && (review.plan != QueuePlan::Resume || self.may_resume_queue())
            && self.active_agent == target.agent
            && self.mode == target.owner.mode
            && self.model_id == target.owner.model_id
            && self.displayed_model() == target.model.id
            && self
                .tabs
                .find(source.session)
                .is_some_and(|tab| tab.owns(&target.owner)))
        .then_some((review, self.queued()?.get(source.index)?.as_str()))
    }

    pub(super) fn reject_queue_steer(&mut self, message: &'static str) {
        if let Overlay::Queue(menu) = &mut self.overlay {
            menu.disarm_steer();
            menu.warning = Some(message);
        }
    }

    pub(super) fn queue_ticket(&mut self, id: Uuid) -> Option<Reviewed> {
        let Overlay::Queue(menu) = &mut self.overlay else {
            return None;
        };
        let (ticket, source, plan) = menu.ticket?;
        if ticket != id {
            return None;
        }
        menu.ticket = None;
        let review = menu
            .review
            .as_ref()
            .map(|review| Arc::clone(&review.target));
        let valid = if review.is_some() {
            self.displayed_queue_steer()
                .is_some_and(|(r, _)| r.plan == plan && r.visible && r.page.complete())
        } else {
            menu.painted == Some(source)
        };
        if !valid
            || Some(source) != self.queue_source()
            || plan == QueuePlan::Resume && !self.may_resume_queue()
        {
            self.reject_queue_steer(STALE);
            return None;
        }
        Some(Reviewed {
            source,
            plan,
            target: review,
        })
    }

    pub(super) fn start_queue_review(&mut self, source: Source, target: Target, plan: QueuePlan) {
        if let Overlay::Queue(menu) = &mut self.overlay {
            menu.disarm_steer();
            menu.warning = None;
            menu.review = Some(Box::new(Review {
                plan,
                source,
                target: Arc::new(target),
                page: Page::default(),
                visible: false,
            }));
        }
    }

    pub(super) fn begin_queue_delivery(
        &mut self,
        job: u64,
        index: usize,
        owner: SessionRecord,
        receipt: Uuid,
    ) {
        self.followups.wait_for_delivery(owner, job, index, receipt);
        self.close_queue();
        self.push_notice(
            NoticeKind::Info,
            "Steer accepted. The prompt stays paused until delivery.",
        );
    }

    fn queue_steer_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        if key.kind != KeyEventKind::Press {
            return Vec::new();
        }
        self.suppress_repeat = true;
        let source = self.queue_source();
        let Overlay::Queue(menu) = &mut self.overlay else {
            return Vec::new();
        };
        let ctrl = key.modifiers == KeyModifiers::CONTROL;
        if ctrl && matches!(key.code, KeyCode::Char('c' | 'C')) {
            self.close_queue();
            return Vec::new();
        }
        if key.modifiers.is_empty() && key.code == KeyCode::Esc {
            menu.disarm_steer();
            return Vec::new();
        }
        if menu.ticket.is_some() {
            return Vec::new();
        }
        let Some(source) = source else {
            self.reject_queue_steer(UNAVAILABLE);
            return Vec::new();
        };
        if let Some(review) = &mut menu.review {
            if review.source != source || !review.visible {
                return Vec::new();
            }
            if key.modifiers.is_empty() && matches!(key.code, KeyCode::PageUp | KeyCode::PageDown) {
                let page = &mut review.page;
                page.top = if key.code == KeyCode::PageUp {
                    page.top.saturating_sub(page.size)
                } else {
                    (page.top + page.size).min(page.total.saturating_sub(page.size))
                };
                review.visible = false;
                return Vec::new();
            }
            if !ctrl || !matches!(key.code, KeyCode::Char('y' | 'Y')) || !review.page.complete() {
                return Vec::new();
            }
        } else if menu.painted != Some(source) {
            menu.warning = Some("Show the selected row before steering.");
            return Vec::new();
        }
        let plan = menu.review.as_ref().map_or_else(
            || {
                if matches!(key.code, KeyCode::Char('r' | 'R')) {
                    QueuePlan::Resume
                } else {
                    QueuePlan::Steer
                }
            },
            |r| r.plan,
        );
        let id = Uuid::new_v4();
        menu.ticket = Some((id, source, plan));
        vec![Effect::QueueSteer(id)]
    }
}
