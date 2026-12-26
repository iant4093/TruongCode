//! Session sidebar input. Keep connection information aggregate-only
//! and refresh it with the live catalog, never during frame rendering.
use super::state::{AppState, Overlay};
use crate::runtime::Runtime;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use opencode_core::todo::{TodoItem, TodoStatus};
use std::path::PathBuf;
use uuid::Uuid;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct McpOverview {
    pub(super) workspace: PathBuf,
    pub(super) configured: usize,
    pub(super) connected: usize,
    pub(super) tools: usize,
    pub(super) prompts: usize,
}

impl McpOverview {
    pub(super) fn capture(runtime: &Runtime) -> Self {
        let registrations = &runtime.loaded.config.mcp_servers;
        let mut summary = Self {
            workspace: runtime.workspace_root.clone(),
            configured: registrations.len(),
            connected: 0,
            tools: 0,
            prompts: 0,
        };
        for server in runtime.mcp.servers() {
            if registrations.contains_key(&server.name) {
                summary.connected += 1;
                summary.tools = summary.tools.saturating_add(server.tool_count);
                summary.prompts = summary.prompts.saturating_add(server.prompt_count);
            }
        }
        summary
    }
}

#[derive(Default)]
pub(super) struct TaskCounts {
    pub(super) pending: usize,
    pub(super) active: usize,
    pub(super) completed: usize,
    pub(super) cancelled: usize,
}

impl TaskCounts {
    pub(super) fn from_list(tasks: &[TodoItem]) -> Self {
        let mut counts = Self::default();
        for task in tasks {
            match task.status {
                TodoStatus::Pending => counts.pending += 1,
                TodoStatus::InProgress => counts.active += 1,
                TodoStatus::Completed => counts.completed += 1,
                TodoStatus::Cancelled => counts.cancelled += 1,
            }
        }
        counts
    }
}

/// Transient, read-only session drawer. Never persist the scroll offset
/// or change the wide chat sidebar preference.
#[derive(Clone, PartialEq)]
pub struct Overview {
    session: Uuid,
    workspace: PathBuf,
    pub(super) offset: usize,
    page: usize,
    end: usize,
}

impl std::fmt::Debug for Overview {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Overview").finish_non_exhaustive()
    }
}

impl Overview {
    pub(super) fn current(&self, state: &AppState) -> bool {
        Some(self.session) == state.session_id
            && self.workspace == state.workspace_root
            && state.prompt_available()
            && state.worker_parent.is_none()
    }

    pub(super) fn layout(&mut self, (page, end): (usize, usize)) {
        self.page = page;
        self.end = end;
        self.offset = self.offset.min(end);
    }

    pub(super) fn scroll(&mut self, delta: isize) {
        self.offset = self.offset.saturating_add_signed(delta).min(self.end);
    }
}

impl AppState {
    pub(super) fn open_overview(&mut self) {
        self.suppress_repeat = true;
        let Some(session) = self.session_id else {
            return;
        };
        if self.overlay.is_modal() || !self.prompt_available() || self.worker_parent.is_some() {
            return;
        }
        self.reset_interrupt();
        self.overlay = Overlay::Overview(Box::new(Overview {
            session,
            workspace: self.workspace_root.clone(),
            offset: 0,
            page: 0,
            end: 0,
        }));
    }

    pub(super) fn overview_key(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        let Overlay::Overview(menu) = &self.overlay else {
            return;
        };
        let close = (key.modifiers.is_empty()
            && matches!(key.code, KeyCode::Esc | KeyCode::Char('q')))
            || (key.modifiers == KeyModifiers::CONTROL
                && matches!(key.code, KeyCode::Char('c' | 'C')));
        if close || !menu.current(self) {
            if key.kind == KeyEventKind::Press {
                self.close_overlay();
                self.suppress_repeat = true;
                self.refresh_completion_overlay();
            }
            return;
        }
        if !key.modifiers.is_empty() {
            return;
        }
        let step = menu.page.max(1) as isize;
        let delta = match key.code {
            KeyCode::Up | KeyCode::Char('k') => -1,
            KeyCode::Down | KeyCode::Char('j') => 1,
            KeyCode::PageUp => -step,
            KeyCode::PageDown | KeyCode::Char(' ') => step,
            KeyCode::Home => isize::MIN,
            KeyCode::End => isize::MAX,
            _ => return,
        };
        self.move_overlay_selection(delta);
    }
}
