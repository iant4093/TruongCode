//! The worker picker lists only verified metadata. Opening a bounded
//! text snapshot needs a separate action from the details screen.
//! Cancellation handles and session authority never enter the display.
use super::{AppState, Effect, NoticeKind, Overlay};
use crate::tui::completions::{BuiltinCommand, SlashCommandKind};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use opencode_core::AgentMode;
use uuid::Uuid;

pub(in crate::tui) const STALE: &str = "Worker changed. Press F5 to refresh.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::tui) enum Action {
    List,
    Open(Uuid),
    Inspect(Uuid),
    History(Uuid),
    Stop(Uuid),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::tui) struct Row {
    pub(in crate::tui) id: Uuid,
    pub(in crate::tui) parent: Option<Uuid>,
    pub(in crate::tui) mode: AgentMode,
    pub(in crate::tui) created_at: i64,
    pub(in crate::tui) unknown: bool,
    pub(in crate::tui) active: bool,
    pub(in crate::tui) cancel: bool,
    pub(in crate::tui) requested: bool,
    pub(in crate::tui) cost: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::tui) struct Details {
    pub(in crate::tui) id: Uuid,
    pub(in crate::tui) parents: Vec<Uuid>,
    pub(in crate::tui) offset: usize,
    pub(in crate::tui) children: usize,
    pub(in crate::tui) descendants: usize,
    pub(in crate::tui) running: usize,
    pub(in crate::tui) unknown: usize,
    pub(in crate::tui) history: Option<History>,
}

#[derive(Clone, PartialEq, Eq)]
pub(in crate::tui) struct History {
    pub(in crate::tui) lines: Vec<(&'static str, zeroize::Zeroizing<String>)>,
    pub(in crate::tui) limited: bool,
    pub(in crate::tui) from_bottom: usize,
    pub(in crate::tui) max: usize,
}

impl std::fmt::Debug for History {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("History")
            .field("count", &self.lines.len())
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Menu {
    pub(in crate::tui) session: Uuid,
    pub(in crate::tui) prefer_busy: bool,
    pub(in crate::tui) ticket: Uuid,
    pub(in crate::tui) rows: Vec<Row>,
    pub(in crate::tui) active: bool,
    pub(in crate::tui) truncated: bool,
    pub(in crate::tui) selected: usize,
    pub(in crate::tui) page: usize,
    pub(in crate::tui) pending: Option<(Uuid, Action)>,
    pub(in crate::tui) confirm: Option<Uuid>,
    pub(in crate::tui) details: Option<Details>,
    pub(in crate::tui) visible: bool,
    pub(in crate::tui) terminal_screen: Option<ratatui::layout::Size>,
    pub(in crate::tui) notice: Option<&'static str>,
}

impl Menu {
    pub(in crate::tui) fn filtered(&self) -> impl Iterator<Item = &Row> {
        self.rows.iter().filter(|row| row.active == self.active)
    }
    pub(in crate::tui) fn row(&self) -> Option<&Row> {
        self.filtered().nth(self.selected)
    }
    pub(in crate::tui) fn disarm(&mut self) {
        self.confirm = None;
        self.visible = false;
        self.terminal_screen = None;
    }
    pub(in crate::tui) fn check_terminal_screen(&mut self, size: ratatui::layout::Size) {
        if self.terminal_screen != Some(size) {
            self.terminal_screen = None;
        }
    }
    pub(in crate::tui) fn update(&mut self, rows: Vec<Row>, truncated: bool) {
        let selected = self.row().map(|r| r.id);
        // A settled worker moves filters. Follow the same verified session,
        // never whichever row now occupies its old position.
        if let Some(previous) = rows.iter().find(|r| Some(r.id) == selected) {
            self.active = previous.active;
        } else if self.rows.is_empty() {
            self.active = rows.is_empty() || rows.iter().any(|r| r.active);
        }
        self.rows = rows;
        self.truncated = truncated;
        let next = self
            .filtered()
            .position(|row| Some(row.id) == selected)
            .unwrap_or(0);
        self.selected = next;
        self.disarm();
        self.details = None;
        self.notice = None;
        self.ticket = Uuid::new_v4();
    }
    pub(in crate::tui) fn invalidate(&mut self, message: &'static str) {
        self.disarm();
        self.pending = None;
        self.details = None;
        self.rows.clear();
        self.selected = 0;
        self.truncated = false;
        self.notice = Some(message);
    }
    pub(in crate::tui) fn inspect(&mut self, id: Uuid, offset: usize) -> Result<(), &'static str> {
        let row = self.row().filter(|r| r.id == id).ok_or(STALE)?;
        let mut parents = Vec::new();
        let mut current = row;
        while let Some(parent) = current.parent {
            if parents.len() >= self.rows.len() {
                return Err(STALE);
            }
            parents.push(parent);
            current = self.rows.iter().find(|r| r.id == parent).ok_or(STALE)?;
        }
        parents.push(self.session);
        let mut details = Details {
            id,
            parents,
            offset,
            children: 0,
            descendants: 0,
            running: 0,
            unknown: 0,
            history: None,
        };
        // Inventory guarantees parent-first order, including a truncated
        // prefix. Count only verified descendants, not siblings or events.
        let mut family = std::collections::HashSet::from([id]);
        for row in &self.rows {
            if let Some(parent) = row.parent.filter(|parent| family.contains(parent)) {
                family.insert(row.id);
                details.children += usize::from(parent == id);
                details.descendants += 1;
                details.running += usize::from(row.active);
                details.unknown += usize::from(row.unknown);
            }
        }
        self.details = Some(details);
        Ok(())
    }
    pub(in crate::tui) fn has_unknown(&self) -> bool {
        self.rows.iter().any(|row| row.unknown)
    }
    fn action(&mut self, action: Action) -> Vec<Effect> {
        self.disarm();
        let id = Uuid::new_v4();
        self.pending = Some((id, action));
        vec![Effect::Workers(id)]
    }
    pub(in crate::tui) fn step(&mut self, down: bool, page: bool) {
        self.disarm();
        let delta = if page { self.page.max(1) } else { 1 };
        if let Some(details) = &mut self.details {
            if let Some(history) = &mut details.history {
                history.from_bottom = if down {
                    history.from_bottom.saturating_sub(delta)
                } else {
                    history.from_bottom.saturating_add(delta).min(history.max)
                };
                return;
            }
            details.offset = if down {
                details
                    .offset
                    .saturating_add(delta)
                    .min(details.parents.len().saturating_sub(self.page))
            } else {
                details.offset.saturating_sub(delta)
            };
            return;
        }
        self.selected = if down {
            self.selected
                .saturating_add(delta)
                .min(self.filtered().count().saturating_sub(1))
        } else {
            self.selected.saturating_sub(delta)
        };
    }
}

impl AppState {
    pub(in crate::tui) fn typed_workers(&mut self) -> Option<Vec<Effect>> {
        let text = self.composer.text();
        if !text
            .split_whitespace()
            .next()?
            .eq_ignore_ascii_case("/workers")
            || !self
                .commands
                .iter()
                .any(|row| row.kind == SlashCommandKind::Builtin(BuiltinCommand::Workers))
        {
            return None;
        }
        if !text.trim().eq_ignore_ascii_case("/workers") {
            self.push_notice(
                NoticeKind::Warning,
                "Use /workers without arguments. Your draft was kept.",
            );
            return Some(Vec::new());
        }
        Some(self.request_workers(true))
    }

    pub(in crate::tui) fn request_workers(&mut self, slash: bool) -> Vec<Effect> {
        self.suppress_repeat = true;
        let Some(session) = self.session_id else {
            return Vec::new();
        };
        if self.overlay.is_modal() || !self.prompt_available() {
            return Vec::new();
        }
        if self.worker_parent.is_some() {
            self.push_notice(
                NoticeKind::Info,
                "Use /parent to return to the primary chat.",
            );
            return Vec::new();
        }
        if slash {
            if self.composer.has_recall_draft()
                || self.composer.cursor() != self.composer.chars().len()
                || self.composer.selection().is_some()
                || self.composer.chars().iter().any(|c| c.is_control())
            {
                self.push_notice(
                    NoticeKind::Warning,
                    "Use Ctrl+P to review workers without changing this draft.",
                );
                return Vec::new();
            }
            self.composer.clear();
        }
        let mut menu = Box::new(Menu {
            session,
            ticket: Uuid::new_v4(),
            prefer_busy: false,
            rows: Vec::new(),
            active: true,
            truncated: false,
            selected: 0,
            page: 1,
            pending: None,
            confirm: None,
            details: None,
            visible: false,
            terminal_screen: None,
            notice: None,
        });
        let request = menu.action(Action::List);
        self.overlay = Overlay::Workers(menu);
        request
    }

    pub(in crate::tui) fn handle_workers_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let Overlay::Workers(menu) = &mut self.overlay else {
            return Vec::new();
        };
        // The confirmation has exactly one physical accept key. Never
        // transform it, or allow panel bindings to apply to a second view.
        let key = if menu.confirm.is_some() {
            key
        } else {
            let Some(key) = crate::tui::keymap::Activity::Workers.event(
                &self.keymap,
                key,
                menu.details.is_none(),
            ) else {
                self.suppress_repeat = true;
                return Vec::new();
            };
            key
        };
        let press = key.kind == KeyEventKind::Press;
        let ctrl = key.modifiers == KeyModifiers::CONTROL;
        let plain = key.modifiers.is_empty();
        let cancel = ctrl && matches!(key.code, KeyCode::Char('c' | 'C'));
        self.suppress_repeat = true;
        if let Some(id) = menu.confirm {
            if press
                && ctrl
                && matches!(key.code, KeyCode::Char('y' | 'Y'))
                && menu.visible
                && menu
                    .row()
                    .is_some_and(|row| row.id == id && row.active && row.cancel)
            {
                return menu.action(Action::Stop(id));
            }
            menu.disarm();
            return Vec::new();
        }
        if press && (plain && key.code == KeyCode::Esc || cancel) {
            if !cancel
                && menu
                    .details
                    .as_mut()
                    .and_then(|d| d.history.take())
                    .is_some()
            {
                menu.pending = None;
                menu.disarm();
                return Vec::new();
            }
            if !cancel && menu.details.take().is_some() {
                menu.pending = None;
                menu.disarm();
                return Vec::new();
            }
            self.close_overlay();
            self.refresh_completion_overlay();
            return Vec::new();
        }
        if menu.pending.is_some() {
            return Vec::new();
        }
        if plain
            && matches!(
                key.code,
                KeyCode::Up | KeyCode::Down | KeyCode::PageUp | KeyCode::PageDown
            )
        {
            self.suppress_repeat = false;
            menu.step(
                matches!(key.code, KeyCode::Down | KeyCode::PageDown),
                matches!(key.code, KeyCode::PageDown | KeyCode::PageUp),
            );
            return Vec::new();
        }
        if !press || !menu.visible {
            return Vec::new();
        }
        if menu.details.is_none() && ctrl && matches!(key.code, KeyCode::Char('a' | 'A')) {
            menu.active = !menu.active;
            menu.selected = 0;
            menu.disarm();
            return Vec::new();
        }
        if let Some(details) = &mut menu.details {
            if details.history.is_some() {
                if plain && key.code == KeyCode::Tab {
                    details.history = None;
                    menu.disarm();
                    return Vec::new();
                }
                if plain && key.code == KeyCode::F(5) {
                    let id = details.id;
                    return menu.action(Action::History(id));
                }
                // Do not let a key in the text viewer open a session
                // or arm a stop request for a worker in the background.
                return Vec::new();
            }
            if plain && key.code == KeyCode::Char('t') {
                let id = details.id;
                return menu.action(Action::History(id));
            }
        }
        if plain && key.code == KeyCode::F(5) {
            let action = menu
                .details
                .as_ref()
                .map_or(Action::List, |d| Action::Inspect(d.id));
            return menu.action(action);
        }
        let Some(row) = menu.row() else {
            return Vec::new();
        };
        if plain && key.code == KeyCode::Tab {
            if menu.details.is_none() {
                return menu.action(Action::Inspect(row.id));
            }
            menu.details = None;
            menu.disarm();
            return Vec::new();
        }
        if menu.details.is_none() && plain && key.code == KeyCode::Enter {
            let action = if row.active || self.busy {
                Action::Inspect(row.id)
            } else {
                Action::Open(row.id)
            };
            return menu.action(action);
        }
        if ctrl && matches!(key.code, KeyCode::Char('d' | 'D')) && row.active && row.cancel {
            menu.confirm = Some(row.id);
            menu.visible = false;
        }
        Vec::new()
    }
}
