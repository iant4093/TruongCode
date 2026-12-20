//! Direct, workspace-local fork navigation. The picker reads only session
//! metadata before selection. Tab handoff preserves the existing draft.
use std::{fmt, sync::Arc};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use opencode_storage::{
    fork_origin::{ForkBoundary, ForkOrigin},
    repository::SessionRecord,
};
use ratatui::layout::Rect;
use uuid::Uuid;

use super::state::{AppState, Effect, NoticeKind, Overlay};

#[derive(Clone, PartialEq)]
pub(super) struct Row {
    pub(super) session: SessionRecord,
    pub(super) origin: ForkOrigin,
    pub(super) source: bool,
}

impl Row {
    pub(super) fn cut(&self, wide: bool) -> String {
        let id = |id: Uuid| {
            if wide {
                id.to_string()
            } else {
                id.to_string()[..8].to_owned()
            }
        };
        let cut = match self.origin.boundary {
            ForkBoundary::Through { message_id } => format!("Through {}", id(message_id)),
            ForkBoundary::Before { message_id } => format!("Before {}", id(message_id)),
            ForkBoundary::Empty => "Empty source".to_owned(),
        };
        let count = self.origin.copied_messages;
        let noun = if count == 1 { "message" } else { "messages" };
        format!("{cut} · {count} {noun} copied")
    }
}

#[derive(Clone, PartialEq)]
pub struct Picker {
    pub(super) owner: SessionRecord,
    pub(super) rows: Vec<Row>,
    pub(super) selected: usize,
    armed: Option<(Uuid, Uuid)>,
    visible: bool,
    page: usize,
    draft: Arc<[char]>,
    cursor: usize,
    files: Vec<(&'static str, String)>,
}

impl fmt::Debug for Picker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Lineage")
            .field("links", &self.rows.len())
            .finish_non_exhaustive()
    }
}

impl Picker {
    pub(super) fn new(state: &AppState, owner: SessionRecord, rows: Vec<Row>) -> Self {
        Self {
            owner,
            rows,
            selected: 0,
            armed: None,
            visible: false,
            page: 1,
            draft: state.composer.chars().into(),
            cursor: state.composer.cursor(),
            files: state
                .file_labels()
                .map(|(kind, name)| (kind, name.to_owned()))
                .collect(),
        }
    }

    pub(super) fn current(&self, state: &AppState) -> bool {
        self.visible
            && self.draft.as_ref() == state.composer.chars()
            && self.cursor == state.composer.cursor()
            && self
                .files
                .iter()
                .map(|(kind, name)| (*kind, name.as_str()))
                .eq(state.file_labels())
    }

    pub(super) fn armed_for(&self, ticket: Uuid) -> bool {
        self.rows
            .get(self.selected)
            .is_some_and(|row| self.armed == Some((ticket, row.session.id)))
    }

    pub(super) fn disarm(&mut self) {
        self.armed = None;
        self.visible = false;
    }

    pub(super) fn select(&mut self, index: usize) {
        self.disarm();
        self.selected = index;
    }

    pub(super) fn capacity(area: Rect) -> usize {
        if area.width < 44 || area.height < 9 {
            return 0;
        }
        usize::from((area.height - 5) / 2).min(9)
    }

    pub(super) fn prepare(&mut self, area: Rect, clear: bool) {
        let capacity = Self::capacity(area);
        self.page = capacity.max(1);
        self.visible = clear && capacity > 0 && self.selected < self.rows.len();
        if !self.visible {
            self.armed = None;
        }
    }
}

impl AppState {
    pub(super) fn request_lineage(&mut self, slash: bool) -> Vec<Effect> {
        self.suppress_repeat = true;
        let Some(session) = self.session_id else {
            return Vec::new();
        };
        if !self.workspace_idle(session) {
            self.push_notice(
                NoticeKind::Warning,
                "Browse forks from an idle primary chat.",
            );
            return Vec::new();
        }
        if slash {
            let text = self.composer.text();
            if self.composer.has_recall_draft()
                || self.composer.cursor() != self.composer.chars().len()
                || !text.starts_with('/')
                || text.chars().any(char::is_control)
                || text.trim_end().chars().any(char::is_whitespace)
            {
                self.push_notice(
                    NoticeKind::Warning,
                    "Draft kept. Use Ctrl+P to browse forks.",
                );
                return Vec::new();
            }
            self.composer.clear();
        }
        self.overlay = Overlay::None;
        vec![Effect::Lineage {
            session,
            ticket: None,
        }]
    }

    pub(super) fn lineage_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let Overlay::Lineage(menu) = &mut self.overlay else {
            return Vec::new();
        };
        if key.code == KeyCode::Esc
            || (key.modifiers == KeyModifiers::CONTROL
                && matches!(key.code, KeyCode::Char('c' | 'C')))
        {
            self.close_overlay();
            self.suppress_repeat = true;
            return Vec::new();
        }
        if !key.modifiers.is_empty() {
            return Vec::new();
        }
        let last = menu.rows.len().saturating_sub(1);
        match key.code {
            KeyCode::Up => self.move_overlay_selection(-1),
            KeyCode::Down | KeyCode::Tab => self.move_overlay_selection(1),
            KeyCode::Home => menu.select(0),
            KeyCode::End => menu.select(last),
            KeyCode::PageUp => menu.select(menu.selected.saturating_sub(menu.page)),
            KeyCode::PageDown => menu.select(menu.selected.saturating_add(menu.page).min(last)),
            KeyCode::Enter if key.kind == KeyEventKind::Press && menu.visible => {
                let token = Uuid::new_v4();
                let Some(row) = menu.rows.get(menu.selected) else {
                    return Vec::new();
                };
                menu.armed = Some((token, row.session.id));
                self.suppress_repeat = true;
                return vec![Effect::Lineage {
                    session: menu.owner.id,
                    ticket: Some(token),
                }];
            }
            _ => {}
        }
        Vec::new()
    }
}
