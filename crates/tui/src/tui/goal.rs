//! A session goal requires a foreground, one-use review. No slash command,
//! pasted decision or background event can grant spending authority.
use std::{
    fmt,
    path::PathBuf,
    sync::{Arc, OnceLock},
};

use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use opencode_core::{agent::MAX_GOAL_OBJECTIVE, AgentMode};
use ratatui::layout::{Rect, Size};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::{
    aside::{printable, Paint},
    state::{AppState, Composer, Effect, NoticeKind, Overlay},
};
use crate::runtime::goal::{GoalReview, GoalStatus};

pub(super) const DIRECT: &str =
    "Type /goal here or choose Manage goal from Ctrl+P. No prompt was sent.";
pub(super) const IDLE: &str =
    "Use /goal in an interactive primary chat. Finish other work and remove staged files first.";
pub(super) const STALE: &str = "The goal or chat changed. Open /goal again to review it.";
const OBJECTIVE: &str = "Type 1–4,000 characters without hidden controls.";

pub(super) fn command(text: &str) -> bool {
    text.split_whitespace()
        .next()
        .is_some_and(|name| name.eq_ignore_ascii_case("/goal"))
}

// Remember only the current physically edited slash line. Replacing it with
// identical text via history, paste or a tool must not inherit its identity.
#[derive(Clone)]
pub(super) struct Typed {
    id: Uuid,
    line: Zeroizing<String>,
}

impl fmt::Debug for Typed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TypedGoal(..)")
    }
}

impl Typed {
    pub(super) fn capture(input: &Composer) -> Option<Box<Self>> {
        let chars = input.chars();
        if chars.first() != Some(&'/') || chars.len() > MAX_GOAL_OBJECTIVE + 6 {
            return None;
        }
        let line = Zeroizing::new(input.text());
        (command(&line) || "/goal".starts_with(&line.to_ascii_lowercase())).then(|| {
            Box::new(Self {
                id: Uuid::new_v4(),
                line,
            })
        })
    }

    pub(super) fn matches(&self, input: &Composer) -> Option<Uuid> {
        input
            .chars()
            .iter()
            .copied()
            .eq(self.line.chars())
            .then_some(self.id)
    }
}

pub(super) struct Run {
    pub objective: Zeroizing<String>,
    pub session: Uuid,
    pub job: u64,
    pub source: Option<Uuid>,
    pub committed: Arc<OnceLock<Uuid>>,
}

impl fmt::Debug for Run {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunningGoal")
            .field("job", &self.job)
            .finish_non_exhaustive()
    }
}

/// Do not cache the objective or the review reason in a terminal footer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Saved {
    pub session: Uuid,
    pub revision: Uuid,
    pub complete: bool,
}

/// An idle badge identifies one saved revision. A running badge belongs
/// to a foreground job, whose progress may change between paints.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Badge {
    Saved(Saved),
    Running(u64),
}

impl Badge {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Saved(saved) if saved.complete => "◎ goal complete",
            Self::Saved(_) => "◎ goal paused",
            Self::Running(_) => "◎ goal running",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Hint {
    pub screen: Size,
    pub hit: Rect,
    session: Uuid,
    badge: Badge,
    epoch: u64,
    pressed: Option<(u16, u16)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    Open,
    Inspect(Badge),
    Review,
    Resume,
    Clear,
    Pause,
    Confirm,
}

#[derive(Clone, PartialEq)]
pub(super) enum Phase {
    Status,
    Edit,
    Review(Arc<GoalReview>, bool),
    Clear,
}

#[derive(Clone, PartialEq)]
pub struct Menu {
    pub(super) session: Uuid,
    pub(super) active: Option<u64>,
    pub(super) source: Option<Uuid>,
    workspace: PathBuf,
    pub(super) mode: AgentMode,
    model: String,
    pub(super) agent: Option<String>,
    pub(super) status: Option<GoalStatus>,
    pub(super) phase: Phase,
    pub(super) text: Zeroizing<String>,
    pub(super) cursor: usize,
    pub(super) paint: Paint,
    pub(super) error: Option<&'static str>,
    pub(super) pending: Option<(Uuid, Action)>,
}

impl fmt::Debug for Menu {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GoalMenu")
            .field("session", &self.session)
            .finish_non_exhaustive()
    }
}

impl Menu {
    fn action(&mut self, action: Action) -> Vec<Effect> {
        let ticket = Uuid::new_v4();
        self.pending = Some((ticket, action));
        vec![Effect::Goal(ticket)]
    }

    pub(super) fn invalidate(&mut self) {
        self.paint = Paint::default();
        self.pending = None;
    }

    pub(super) fn check_screen(&mut self, size: Size) {
        if (self.paint.width, self.paint.height) != (size.width, size.height) {
            self.invalidate();
        }
    }

    pub(super) fn scroll(&mut self, code: KeyCode) {
        if self.pending.is_some() || matches!(self.phase, Phase::Edit) {
            return;
        }
        let p = &mut self.paint;
        let next = match code {
            KeyCode::Up | KeyCode::Char('k') => p.offset.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => p.offset.saturating_add(1),
            KeyCode::PageUp => p.offset.saturating_sub(p.page),
            KeyCode::PageDown | KeyCode::Char(' ') => p.offset.saturating_add(p.page),
            KeyCode::Home => 0,
            KeyCode::End => p.max,
            _ => return,
        }
        .min(p.max);
        if next != p.offset {
            p.offset = next;
            p.visible = false;
            p.complete = false;
        }
    }

    fn edit(&mut self, key: KeyEvent) -> Vec<Effect> {
        let previous = self.text[..self.cursor]
            .char_indices()
            .next_back()
            .map_or(0, |(i, _)| i);
        let next = self.cursor
            + self.text[self.cursor..]
                .chars()
                .next()
                .map_or(0, char::len_utf8);
        let plain = key.modifiers.is_empty();
        self.error = None;
        match key.code {
            KeyCode::Enter if plain && self.paint.visible => {
                if self.text.trim().is_empty() {
                    self.error = Some(OBJECTIVE);
                } else {
                    return self.action(Action::Review);
                }
            }
            KeyCode::Left if plain => self.cursor = previous,
            KeyCode::Right if plain => self.cursor = next,
            KeyCode::Home if plain => self.cursor = 0,
            KeyCode::End if plain => self.cursor = self.text.len(),
            KeyCode::Backspace if plain => {
                self.text.replace_range(previous..self.cursor, "");
                self.cursor = previous;
            }
            KeyCode::Delete if plain => self.text.replace_range(self.cursor..next, ""),
            KeyCode::Char('u' | 'U') if key.modifiers == KeyModifiers::CONTROL => {
                self.text.clear();
                self.cursor = 0;
            }
            code => {
                let ch = match code {
                    KeyCode::Enter if key.modifiers == KeyModifiers::SHIFT => '\n',
                    KeyCode::Char(ch) if plain || key.modifiers == KeyModifiers::SHIFT => ch,
                    _ => return Vec::new(),
                };
                if self.text.chars().count() < MAX_GOAL_OBJECTIVE
                    && printable(ch.encode_utf8(&mut [0; 4]))
                {
                    self.text.insert(self.cursor, ch);
                    self.cursor += ch.len_utf8();
                } else {
                    self.error = Some(OBJECTIVE);
                }
            }
        }
        self.invalidate();
        Vec::new()
    }
}

impl AppState {
    pub(super) fn goal_active(&self) -> bool {
        self.goal_run
            .as_ref()
            .is_some_and(|run| self.session_id == Some(run.session))
            && self.busy
            && !self.cancelling
            && !self.turn_finished_seen
    }

    pub(super) fn goal_available(&self) -> bool {
        self.prompt_available()
            && !self.auto_approve
            && !self.has_files()
            && self.worker_parent.is_none()
            && self.tabs.running.is_empty()
            && (self.goal_active()
                || !self.busy
                    && self.goal_run.is_none()
                    && self.queued().is_none()
                    && self
                        .session_id
                        .is_some_and(|id| !self.followups.running(id)))
    }

    pub(super) fn goal_badge(&self) -> Option<Badge> {
        if self.goal_run.is_none() && self.saved_goal.is_none()
            || !self.overlay.is_none()
            || !self.goal_available()
            || self.leader_pending()
            || self.can_close_shell_review()
            || self.quit_armed
            || self.status_location().is_some()
            || self.restored_review().is_some()
            || self.has_fast_prefix()
        {
            return None;
        }
        if let Some(run) = &self.goal_run {
            return Some(Badge::Running(run.job));
        }
        self.saved_goal
            .filter(|saved| self.session_id == Some(saved.session))
            .map(Badge::Saved)
    }

    pub(super) fn paint_goal_hint(
        &self,
        hit: Rect,
        screen: Size,
        prior: Option<Hint>,
    ) -> Option<Hint> {
        if !self.view.mouse_capture
            || self.selection.active()
            || self.directory_blurred
            || self.terminals.focused()
        {
            return None;
        }
        let mut hint = Hint {
            hit,
            screen,
            session: self.session_id?,
            badge: self.goal_badge()?,
            epoch: self.transcript_epoch,
            pressed: None,
        };
        hint.pressed = prior.and_then(|mut old| {
            let pressed = old.pressed.take();
            (old == hint).then_some(pressed).flatten()
        });
        Some(hint)
    }

    pub(super) fn goal_click(&mut self, mut hint: Hint, mouse: MouseEvent) -> Option<Vec<Effect>> {
        let point = (mouse.column, mouse.row);
        let pressed = hint.pressed.take();
        if self.paint_goal_hint(hint.hit, hint.screen, None) != Some(hint) {
            return None;
        }
        if mouse.kind == MouseEventKind::Moved {
            // A hover need not cause a fresh frame. Disarm the press
            // while retaining this painted target for a new click.
            self.goal_hint = Some(hint);
            return None;
        }
        if !mouse.modifiers.is_empty() || !hint.hit.contains(point.into()) {
            return None;
        }
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                hint.pressed = Some(point);
                self.goal_hint = Some(hint);
                Some(Vec::new())
            }
            MouseEventKind::Up(MouseButton::Left) if pressed == Some(point) => {
                Some(self.open_goal(false, Action::Inspect(hint.badge)))
            }
            _ => None,
        }
    }

    pub(super) fn consume_goal_slash(&mut self, source: Option<Uuid>) {
        if source.is_some() && self.composer.goal_id() == source {
            self.composer.clear();
        }
    }

    pub(super) fn goal_receipt(&mut self) {
        if let Some(run) = self.goal_run.as_mut() {
            if self.session_id == Some(run.session) && run.committed.get().is_some() {
                let source = run.source.take();
                self.consume_goal_slash(source);
            }
        }
    }

    pub(super) fn request_goal(&mut self, slash: bool) -> Vec<Effect> {
        self.open_goal(slash, Action::Open)
    }

    fn open_goal(&mut self, slash: bool, mut action: Action) -> Vec<Effect> {
        self.suppress_repeat = true;
        if self.overlay.is_modal() {
            return Vec::new();
        }
        let Some(session) = self.session_id.filter(|_| self.goal_available()) else {
            self.push_notice(NoticeKind::Warning, IDLE);
            return Vec::new();
        };
        let mut text = Zeroizing::new(String::new());
        let mut source = None;
        if slash {
            source = self.composer.goal_id();
            if source.is_none() {
                self.push_notice(
                    NoticeKind::Warning,
                    if self.composer.chars().len() > MAX_GOAL_OBJECTIVE + 6 {
                        OBJECTIVE
                    } else {
                        DIRECT
                    },
                );
                return Vec::new();
            }
            let line = Zeroizing::new(self.composer.text());
            let body = line
                .split_once(char::is_whitespace)
                .map_or("", |(_, args)| args);
            match body.trim() {
                "" => {}
                word if word.eq_ignore_ascii_case("pause") => action = Action::Pause,
                word if word.eq_ignore_ascii_case("resume") => action = Action::Resume,
                word if word.eq_ignore_ascii_case("clear") => action = Action::Clear,
                _ => {
                    text.push_str(body);
                    action = Action::Review;
                }
            }
        }
        let mut menu = Menu {
            session,
            active: self.goal_run.as_ref().map(|run| run.job),
            source,
            workspace: self.workspace_root.clone(),
            mode: self.mode,
            model: self.model_id.clone(),
            agent: self.active_agent.clone(),
            status: None,
            phase: Phase::Status,
            cursor: text.len(),
            text,
            paint: Paint::default(),
            error: None,
            pending: None,
        };
        let effects = menu.action(action);
        self.overlay = Overlay::Goal(Box::new(menu));
        effects
    }

    pub(super) fn displayed_goal(&self) -> Option<&Menu> {
        let Overlay::Goal(menu) = &self.overlay else {
            return None;
        };
        (self.goal_available()
            && menu.active == self.goal_run.as_ref().map(|run| run.job)
            && self.session_id == Some(menu.session)
            && self.workspace_root == menu.workspace
            && self.mode == menu.mode
            && self.model_id == menu.model
            && self.active_agent == menu.agent
            && menu
                .source
                .is_none_or(|id| self.composer.goal_id() == Some(id)))
        .then_some(menu)
    }

    pub(super) fn goal_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        if key.kind != KeyEventKind::Press {
            return Vec::new();
        }
        if self.displayed_goal().is_none()
            || key.code == KeyCode::Esc
            || key.modifiers == KeyModifiers::CONTROL
                && matches!(key.code, KeyCode::Char('c' | 'C'))
        {
            self.close_overlay();
            self.suppress_repeat = true;
            return Vec::new();
        }
        let Overlay::Goal(menu) = &mut self.overlay else {
            return Vec::new();
        };
        if menu.pending.is_some() {
            return Vec::new();
        }
        if matches!(menu.phase, Phase::Edit) {
            return menu.edit(key);
        }
        if menu.paint.visible {
            if matches!(menu.phase, Phase::Review(..) | Phase::Clear)
                && menu.paint.complete
                && key.modifiers == KeyModifiers::CONTROL
                && matches!(key.code, KeyCode::Char('y' | 'Y'))
            {
                return menu.action(Action::Confirm);
            }
            if matches!(menu.phase, Phase::Status)
                && (key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT)
            {
                match key.code {
                    KeyCode::Char('p' | 'P') if menu.active.is_some() => {
                        return menu.action(Action::Pause)
                    }
                    KeyCode::Char('n' | 'N') if menu.active.is_none() => {
                        menu.phase = Phase::Edit;
                        menu.invalidate();
                        return Vec::new();
                    }
                    KeyCode::Char('r' | 'R')
                        if menu.active.is_none()
                            && menu.status.as_ref().is_some_and(|s| !s.complete) =>
                    {
                        return menu.action(Action::Resume)
                    }
                    KeyCode::Char('c' | 'C' | 'x' | 'X')
                        if menu.active.is_none() && menu.status.is_some() =>
                    {
                        return menu.action(Action::Clear)
                    }
                    _ => {}
                }
            }
        }
        if key.modifiers.is_empty() {
            menu.scroll(key.code);
        }
        Vec::new()
    }
}
