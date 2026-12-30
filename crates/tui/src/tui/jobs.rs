//! Session-scoped shell review. This state contains only opaque identities,
//! timings and an explicitly requested, filtered snapshot. It never holds
//! command arguments, environment values, process handles or paths to logs.
use super::{AppState, Effect, NoticeKind, Overlay};
use crate::tui::app::job_pointer::{Choice, Pointer};
use crate::tui::completions::{BuiltinCommand, SlashCommandKind};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use opencode_core::{background_shells::ShellStatus, PermissionAction, PermissionRequest};
use ratatui::layout::Size;
use std::{
    fmt,
    ops::Range,
    sync::{Arc, Weak},
    time::Instant,
};
use uuid::Uuid;

pub(in crate::tui) const STALE: &str = "Job changed. Press F5 to refresh before trying again.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::tui) struct Key {
    pub(in crate::tui) id: String,
    pub(in crate::tui) notification: Uuid,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::tui) struct Row {
    pub(in crate::tui) key: Key,
    pub(in crate::tui) status: ShellStatus,
    pub(in crate::tui) exit_code: Option<i32>,
    pub(in crate::tui) signal: Option<i32>,
    pub(in crate::tui) stopping: bool,
    pub(in crate::tui) elapsed_ms: i64,
}

impl Row {
    pub(in crate::tui) fn can_stop(&self) -> bool {
        self.status.is_running() && !self.stopping
    }
    pub(in crate::tui) fn outcome(&self) -> Option<String> {
        if self.status.is_running() {
            return None;
        }
        match (self.exit_code, self.signal) {
            // Match the report shown in the transcript. A Windows process
            // can use all 32 bits of its exit code.
            (Some(code), None) => Some(format!("exit {}", code.cast_unsigned())),
            (None, Some(signal)) if signal > 0 => Some(format!("signal {signal}")),
            _ => None,
        }
    }
    pub(in crate::tui) fn label(&self) -> &'static str {
        if self.stopping && self.status.is_running() {
            "stopping"
        } else {
            self.status.as_str()
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::tui) enum Action {
    List,
    Output(Key),
    Copy(Key, Page),
    Stop(Key),
}

#[derive(Clone, PartialEq, Eq)]
pub(in crate::tui) struct Pending {
    pub(in crate::tui) id: Uuid,
    pub(in crate::tui) action: Action,
    pub(in crate::tui) checks: Vec<(Uuid, String)>,
    pub(in crate::tui) pointed: Option<Box<Choice>>,
}

impl Pending {
    pub(in crate::tui) fn new(action: Action) -> Self {
        Self {
            id: Uuid::new_v4(),
            action,
            checks: Vec::new(),
            pointed: None,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(in crate::tui) struct Tail {
    pub(in crate::tui) captured: bool,
    pub(in crate::tui) lines: Arc<[String]>,
    pub(in crate::tui) clipped: bool,
    /// Earlier records were evicted or did not fit the display budget.
    pub(in crate::tui) earlier: bool,
    /// An active shell has yet to finish its last line. No bytes of it
    /// are retained on this page, even when it ends inside a UTF-8 scalar.
    pub(in crate::tui) pending_line: bool,
}

/// A page can only be created by rendering an authorized output snapshot.
/// Keep the original lines, never a request for a new range of shell output.
#[derive(Clone, PartialEq, Eq)]
pub(in crate::tui) struct Page {
    pub(in crate::tui) key: Key,
    pub(in crate::tui) snapshot: Tail,
    pub(in crate::tui) offset: usize,
    pub(in crate::tui) rows: usize,
    pub(in crate::tui) width: usize,
}

impl fmt::Debug for Page {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReviewedPage").finish_non_exhaustive()
    }
}

/// Only byte ranges and a weak identity survive invalidation. The cache
/// cannot keep the text alive when permissions or selection change.
pub(in crate::tui) struct OutputLayout {
    pub(in crate::tui) source: Weak<[String]>,
    pub(in crate::tui) width: usize,
    pub(in crate::tui) rows: Vec<(usize, Range<usize>)>,
}

impl PartialEq for OutputLayout {
    fn eq(&self, other: &Self) -> bool {
        self.width == other.width && self.source.ptr_eq(&other.source) && self.rows == other.rows
    }
}
impl Eq for OutputLayout {}

#[derive(Clone, PartialEq, Eq)]
pub struct Menu {
    pub(in crate::tui) session: Uuid,
    pub(in crate::tui) turn: Option<u64>,
    pub(in crate::tui) rows: Vec<Row>,
    pub(in crate::tui) selected: usize,
    pub(in crate::tui) pending: Option<Pending>,
    pub(in crate::tui) confirm: Option<Key>,
    pub(in crate::tui) output: Option<Tail>,
    pub(in crate::tui) layout: Option<Arc<OutputLayout>>,
    pub(in crate::tui) reviewed: Option<Page>,
    pub(in crate::tui) pointer: Pointer,
    pub(in crate::tui) review_interrupted: bool,
    pub(in crate::tui) screen: Option<Size>,
    pub(in crate::tui) focused: bool,
    pub(in crate::tui) follow: Option<Instant>,
    pub(in crate::tui) notice: Option<&'static str>,
    pub(in crate::tui) offset: usize,
    pub(in crate::tui) page: usize,
    pub(in crate::tui) limit: usize,
}

impl fmt::Debug for Menu {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Jobs")
            .field("rows", &self.rows.len())
            .field("selected", &self.selected)
            .finish_non_exhaustive()
    }
}

impl Menu {
    fn new(session: Uuid, turn: Option<u64>) -> Self {
        Self {
            session,
            turn,
            rows: Vec::new(),
            selected: 0,
            pending: None,
            confirm: None,
            output: None,
            layout: None,
            reviewed: None,
            pointer: Pointer::default(),
            review_interrupted: false,
            screen: None,
            focused: true,
            follow: None,
            notice: None,
            offset: 0,
            page: 1,
            limit: 0,
        }
    }

    pub(in crate::tui) fn owns(&self, request: &PermissionRequest) -> bool {
        request.session_id == self.session
            && request.action == PermissionAction::Shell
            && self.pending.as_ref().is_some_and(|op| {
                op.checks
                    .iter()
                    .any(|(id, target)| *id == request.id && *target == request.target)
            })
    }

    pub(in crate::tui) fn row(&self) -> Option<&Row> {
        self.rows.get(self.selected)
    }

    pub(in crate::tui) fn disarm(&mut self) {
        self.pointer = Pointer::default();
        self.reviewed = None;
        self.confirm = None;
        self.screen = None;
        self.follow = None;
    }

    pub(in crate::tui) fn check_screen(&mut self, size: Size) {
        if self.screen.is_some_and(|painted| painted != size)
            || self
                .pending
                .as_ref()
                .and_then(|op| op.pointed.as_deref())
                .is_some_and(|pick| pick.screen() != size)
        {
            self.interrupt();
        }
    }

    /// Keep any in-flight permission owned until its decision is consumed.
    /// A resize or paste invalidates the reviewed page even after dispatch.
    pub(in crate::tui) fn interrupt(&mut self) {
        self.disarm();
        if self
            .pending
            .as_ref()
            .is_some_and(|op| op.pointed.is_some() || matches!(op.action, Action::Copy(..)))
        {
            self.review_interrupted = true;
        }
    }

    fn begin(&mut self, action: Action) -> Vec<Effect> {
        self.disarm();
        self.review_interrupted = false;
        self.notice = None;
        self.output = None;
        self.offset = 0;
        let op = Pending::new(action);
        let id = op.id;
        self.pending = Some(op);
        vec![Effect::Jobs(id)]
    }

    pub(in crate::tui) fn request_output(&mut self, pointed: Option<Box<Choice>>) -> Vec<Effect> {
        let Some(row) = self.row() else {
            return Vec::new();
        };
        if pointed.as_ref().is_some_and(|target| &target.row != row) {
            return Vec::new();
        }
        let effects = self.begin(Action::Output(row.key.clone()));
        if let Some(op) = &mut self.pending {
            op.pointed = pointed;
        }
        effects
    }

    pub(in crate::tui) fn step(&mut self, down: bool, page: bool) {
        self.disarm();
        if self.pending.is_some() {
            return;
        }
        let delta = if page { self.page.max(1) } else { 1 };
        let (index, max) = if self.output.is_some() {
            self.notice = None;
            (&mut self.offset, self.limit)
        } else {
            (&mut self.selected, self.rows.len().saturating_sub(1))
        };
        *index = if down {
            index.saturating_add(delta).min(max)
        } else {
            index.saturating_sub(delta)
        };
    }
}

impl AppState {
    pub(in crate::tui) fn typed_jobs(&mut self) -> Option<Vec<Effect>> {
        let draft = self.composer.text();
        if !draft
            .split_whitespace()
            .next()?
            .eq_ignore_ascii_case("/jobs")
            || !self
                .commands
                .iter()
                .any(|row| row.kind == SlashCommandKind::Builtin(BuiltinCommand::Jobs))
        {
            return None;
        }
        if !draft.trim().eq_ignore_ascii_case("/jobs") {
            self.push_notice(
                NoticeKind::Warning,
                "Use /jobs without arguments. Your draft was kept.",
            );
            return Some(Vec::new());
        }
        Some(self.request_jobs(true))
    }

    pub(in crate::tui) fn request_jobs(&mut self, slash: bool) -> Vec<Effect> {
        let Some(session) = self.session_id else {
            return Vec::new();
        };
        self.suppress_repeat = true;
        if !self.jobs_available() || self.overlay.is_modal() {
            self.push_notice(
                NoticeKind::Warning,
                "Review jobs in the primary chat when idle or during a regular Build turn.",
            );
            return Vec::new();
        }
        if slash {
            if self.composer.has_recall_draft()
                || self.composer.cursor() != self.composer.chars().len()
                || self.composer.selection().is_some()
                || self.composer.chars().iter().any(|ch| ch.is_control())
            {
                self.push_notice(
                    NoticeKind::Warning,
                    "Use Ctrl+P to review jobs without changing this draft.",
                );
                return Vec::new();
            }
            self.composer.clear();
        }
        let mut menu = Box::new(Menu::new(session, self.shell_turn));
        let effects = menu.begin(Action::List);
        self.overlay = Overlay::Jobs(menu);
        effects
    }

    pub(in crate::tui) fn handle_jobs_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let Overlay::Jobs(menu) = &mut self.overlay else {
            return Vec::new();
        };
        // The confirmation has exactly one physical accept key. Never
        // transform it, or allow panel bindings to apply to a second view.
        let key = if menu.confirm.is_some() {
            key
        } else {
            let Some(key) =
                crate::tui::keymap::Activity::Jobs.event(&self.keymap, key, menu.output.is_none())
            else {
                self.suppress_repeat = true;
                return Vec::new();
            };
            key
        };
        let plain = key.modifiers.is_empty();
        let ctrl = key.modifiers == KeyModifiers::CONTROL;
        let press = key.kind == KeyEventKind::Press;
        let close = plain && key.code == KeyCode::Esc;
        let cancel = ctrl && matches!(key.code, KeyCode::Char('c' | 'C'));
        if let Some(target) = menu.confirm.clone() {
            if press
                && ctrl
                && matches!(key.code, KeyCode::Char('y' | 'Y'))
                && menu.screen.is_some()
                && menu.row().is_some_and(|r| r.key == target && r.can_stop())
            {
                self.suppress_repeat = true;
                return menu.begin(Action::Stop(target));
            }
            menu.disarm();
            self.suppress_repeat = true;
            return Vec::new();
        }
        if press && (close || cancel) {
            if close && menu.output.take().is_some() {
                menu.offset = 0;
                menu.notice = None;
                menu.disarm();
            } else {
                self.close_overlay();
                self.refresh_completion_overlay();
            }
            self.suppress_repeat = true;
            return Vec::new();
        }
        if menu.pending.is_some() {
            return Vec::new();
        }
        // Copy never borrows permission or a frame from live output. A new
        // paint and a separate key are required on the paused snapshot.
        if press && plain && key.code == KeyCode::Char('o') && menu.follow.is_some() {
            menu.disarm();
            menu.notice = Some("Paused. Review this page before copying.");
            return Vec::new();
        }
        if plain
            && matches!(
                key.code,
                KeyCode::Up | KeyCode::Down | KeyCode::PageUp | KeyCode::PageDown
            )
        {
            menu.step(
                matches!(key.code, KeyCode::Down | KeyCode::PageDown),
                matches!(key.code, KeyCode::PageUp | KeyCode::PageDown),
            );
            return Vec::new();
        }
        if !press || menu.screen.is_none() {
            return Vec::new();
        }
        if plain && matches!(key.code, KeyCode::Home | KeyCode::End) {
            menu.disarm();
            menu.notice = None;
            let end = key.code == KeyCode::End;
            if menu.output.is_some() {
                menu.offset = if end { menu.limit } else { 0 };
            } else {
                menu.selected = if end {
                    menu.rows.len().saturating_sub(1)
                } else {
                    0
                };
            }
            return Vec::new();
        }
        if plain && key.code == KeyCode::F(5) && menu.output.is_none() {
            self.suppress_repeat = true;
            return menu.begin(Action::List);
        }
        let Some(row) = menu.row() else {
            return Vec::new();
        };
        if plain
            && (key.code == KeyCode::Enter && menu.output.is_none() || key.code == KeyCode::F(5))
        {
            self.suppress_repeat = true;
            return menu.request_output(None);
        }
        if plain && key.code == KeyCode::Char('o') {
            if let Some(page) = menu.reviewed.as_ref().filter(|page| {
                page.key == row.key
                    && page.offset == menu.offset
                    && page.rows == menu.page
                    && menu.output.as_ref().is_some_and(|tail| {
                        tail.captured && Arc::ptr_eq(&tail.lines, &page.snapshot.lines)
                    })
            }) {
                self.suppress_repeat = true;
                return menu.begin(Action::Copy(row.key.clone(), page.clone()));
            }
        }
        if ctrl && matches!(key.code, KeyCode::Char('d' | 'D')) && row.can_stop() {
            menu.confirm = Some(row.key.clone());
            menu.follow = None;
            menu.screen = None;
            self.suppress_repeat = true;
        }
        Vec::new()
    }
}
