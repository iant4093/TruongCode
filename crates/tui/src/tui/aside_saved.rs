//! Explicit, versioned local copies of complete side exchanges.
//! The paid question and its draft stay underneath this private review.
use super::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, Menu, MouseEventKind, Paint, Phase, Route, Uuid,
};
use crate::{
    runtime::aside::{PrivateText, SideHistory, SideThreadKey, SideThreadSummary},
    tui::{state::Effect, tabs::Identity},
    worktrees::WorkspaceDirectory,
};
use opencode_core::{AgentMode, ModelSpec};
use std::sync::Arc;

#[derive(PartialEq)]
pub(in crate::tui) struct Owner {
    pub tab: Identity,
    pub job: u64,
    pub epoch: u64,
    pub workspace: WorkspaceDirectory,
    pub route: Route,
    pub model: ModelSpec,
    pub mode: AgentMode,
}

#[derive(PartialEq)]
pub(in crate::tui) struct Origin {
    pub owner: Arc<Owner>,
    pub key: SideThreadKey,
    pub history: SideHistory,
}

#[derive(Clone, PartialEq)]
pub(in crate::tui) struct Entry {
    pub key: SideThreadKey,
    pub updated_at: i64,
    pub count: usize,
    pub label: Option<PrivateText>,
}

impl From<SideThreadSummary> for Entry {
    fn from(value: SideThreadSummary) -> Self {
        Self {
            key: value.key,
            updated_at: value.updated_at,
            count: value.count,
            label: value.first_question,
        }
    }
}

#[derive(Clone, PartialEq)]
pub(in crate::tui) enum View {
    List {
        rows: Vec<Entry>,
        selected: usize,
    },
    Read {
        row: Entry,
        history: SideHistory,
    },
    Delete(Entry),
    Draft(super::handoff::Draft),
    Write {
        previous: Option<SideThreadKey>,
        history: SideHistory,
        dropped: bool,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::tui) struct Mark {
    token: Uuid,
    key: Option<SideThreadKey>,
}

#[derive(Clone, PartialEq)]
pub(in crate::tui) struct Panel {
    token: Uuid,
    pub owner: Arc<Owner>,
    pub view: View,
}

impl Panel {
    pub(in crate::tui) fn new(owner: Arc<Owner>, view: View) -> Self {
        Self {
            token: Uuid::new_v4(),
            owner,
            view,
        }
    }

    pub(in crate::tui) fn mark(&self) -> Mark {
        let key = match &self.view {
            View::List { rows, selected } => rows.get(*selected).map(|row| row.key),
            View::Read { row, .. } | View::Delete(row) => Some(row.key),
            View::Write { previous, .. } => *previous,
            View::Draft(draft) => draft.previous.as_deref().map(|(row, _)| row.key),
        };
        Mark {
            token: self.token,
            key,
        }
    }

    fn navigate(&mut self, code: KeyCode, step: usize, page: usize) -> bool {
        let View::List { rows, selected } = &mut self.view else {
            return false;
        };
        let end = rows.len().saturating_sub(1);
        let next = match code {
            KeyCode::Up => selected.saturating_sub(step),
            KeyCode::Down => selected.saturating_add(step).min(end),
            KeyCode::PageUp => selected.saturating_sub(page),
            KeyCode::PageDown => selected.saturating_add(page).min(end),
            KeyCode::Home => 0,
            KeyCode::End => end,
            _ => return false,
        };
        if next != *selected {
            *selected = next;
            self.token = Uuid::new_v4();
        }
        true
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(in crate::tui) enum Action {
    Browse(Option<SideThreadKey>),
    Read(SideThreadKey),
    Continue(SideThreadKey),
    ReviewDelete(SideThreadKey),
    Delete(SideThreadKey),
    ReviewSave,
    Save,
    ReviewDraft,
    Insert,
}

#[derive(Clone, Copy, PartialEq)]
struct Request {
    key: KeyEvent,
    action: Action,
    paint: Paint,
}

#[derive(Clone, Default, PartialEq)]
pub(in crate::tui) struct Saved {
    pub origin: Option<Arc<Origin>>,
    pub panel: Option<Box<Panel>>,
    request: Option<Request>,
    pub check_page: bool,
}

impl Saved {
    pub(in crate::tui) fn pending(&self) -> bool {
        self.request.is_some()
    }
    pub(super) fn invalidate(&mut self) {
        self.request = None;
        self.check_page = self.panel.is_some();
    }
}

impl Menu {
    pub(in crate::tui) fn can_browse(&self) -> bool {
        self.selection.is_none()
            && matches!(self.phase, Phase::Edit)
            && self.question.is_empty()
            && self.history.is_empty()
            && self.saved.origin.is_none()
    }

    pub(in crate::tui) fn local_view(&mut self, panel: Option<Panel>) {
        self.invalidate();
        self.error = None;
        self.saved.panel = panel.map(Box::new);
        self.saved.check_page = false;
    }

    pub(in crate::tui) fn check_size(&mut self, size: ratatui::layout::Size) {
        if self.paint.screen.is_some_and(|previous| previous != size) {
            self.invalidate();
        }
    }

    fn local_action(&self, key: KeyEvent) -> Option<Action> {
        if key.kind != KeyEventKind::Press || !self.paint.visible || self.paint.screen.is_none() {
            return None;
        }
        let ctrl = key.modifiers == KeyModifiers::CONTROL;
        let plain = key.modifiers.is_empty();
        let handoff = self.destination.is_some()
            && self.paint.complete
            && (plain || key.modifiers == KeyModifiers::SHIFT)
            && matches!(key.code, KeyCode::Char('h' | 'H'));
        let Some(panel) = self.saved.panel.as_deref() else {
            if handoff && self.paint.saved.is_none() && matches!(self.phase, Phase::Answer(..)) {
                return Some(Action::ReviewDraft);
            }
            if self.paint.saved.is_none() && ctrl && matches!(key.code, KeyCode::Char('s' | 'S')) {
                if self.can_browse() && self.paint.empty_edit {
                    return Some(Action::Browse(None));
                }
                if matches!(self.phase, Phase::Answer(..)) {
                    return Some(Action::ReviewSave);
                }
            }
            return None;
        };
        if self.paint.saved != Some(panel.mark()) {
            return None;
        }
        if plain && key.code == KeyCode::Esc {
            return Some(Action::Browse(panel.mark().key));
        }
        let confirm = ctrl && matches!(key.code, KeyCode::Char('y' | 'Y')) && self.paint.complete;
        match &panel.view {
            View::List { rows, selected } => {
                let row = rows.get(*selected)?;
                if plain && key.code == KeyCode::Enter && row.label.is_some() {
                    Some(Action::Read(row.key))
                } else if ctrl && matches!(key.code, KeyCode::Char('d' | 'D')) {
                    Some(Action::ReviewDelete(row.key))
                } else {
                    None
                }
            }
            View::Read { row, .. }
                if (plain || key.modifiers == KeyModifiers::SHIFT)
                    && matches!(key.code, KeyCode::Char('f' | 'F'))
                    && self.paint.complete =>
            {
                Some(Action::Continue(row.key))
            }
            View::Read { .. } if handoff => Some(Action::ReviewDraft),
            View::Draft(_) if confirm => Some(Action::Insert),
            View::Delete(row) if confirm => Some(Action::Delete(row.key)),
            View::Write { .. } if confirm => Some(Action::Save),
            _ => None,
        }
    }

    // A synthetic Effect has no corresponding physical input. Even the
    // original ticket is single use, tied to one painted selection and key.
    pub(in crate::tui) fn take_local(&mut self, key: KeyEvent, id: Uuid) -> Option<Action> {
        if self.pending != Some(id) {
            return None;
        }
        let request = self.saved.request.take()?;
        self.pending = None;
        let action = self.local_action(key)?;
        (request
            == Request {
                action,
                key,
                paint: self.paint,
            })
        .then_some(action)
    }

    fn local_scroll(&mut self, code: KeyCode, step: usize) {
        let Some(panel) = self.saved.panel.as_mut() else {
            return;
        };
        if panel.navigate(code, step, self.paint.page.max(1)) {
            self.error = None;
            self.invalidate();
        } else {
            let old = self.paint.offset;
            self.scroll(code, step);
            self.saved.check_page |= old != self.paint.offset;
        }
    }

    pub(super) fn local_wheel(&mut self, kind: MouseEventKind) {
        let code = match kind {
            MouseEventKind::ScrollUp => KeyCode::Up,
            MouseEventKind::ScrollDown => KeyCode::Down,
            _ => return,
        };
        if self.paint.visible && self.pending.is_none() {
            self.local_scroll(code, 3);
        }
    }

    pub(super) fn local_key(&mut self, key: KeyEvent) -> Option<Vec<Effect>> {
        let escape =
            key.kind == KeyEventKind::Press && key.code == KeyCode::Esc && key.modifiers.is_empty();
        if escape {
            match self.saved.panel.as_deref().map(|p| &p.view) {
                None => return None,
                Some(View::Draft(_)) => {
                    self.leave_handoff();
                    return Some(Vec::new());
                }
                Some(View::List { .. } | View::Write { .. }) => {
                    self.local_view(None);
                    return Some(Vec::new());
                }
                _ if !self.paint.visible => {
                    self.local_view(None);
                    return Some(Vec::new());
                }
                _ => {}
            }
        }
        if self.pending.is_some() {
            return Some(Vec::new());
        }
        if let Some(action) = self.local_action(key) {
            let id = Uuid::new_v4();
            self.pending = Some(id);
            self.saved.request = Some(Request {
                action,
                key,
                paint: self.paint,
            });
            return Some(vec![Effect::AsideSaved(id)]);
        }
        self.saved.panel.as_ref()?;
        if key.modifiers.is_empty() && key.kind == KeyEventKind::Press && self.paint.visible {
            let code = match key.code {
                KeyCode::Char('k') => KeyCode::Up,
                KeyCode::Char('j') => KeyCode::Down,
                code => code,
            };
            self.local_scroll(code, 1);
        }
        Some(Vec::new())
    }
}
