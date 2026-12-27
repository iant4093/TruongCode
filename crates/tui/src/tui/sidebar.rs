//! Session sidebar input. Keep connection information aggregate-only
//! and refresh it with the live catalog, never during frame rendering.
use super::state::{AppState, Overlay};
use crate::runtime::Runtime;
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind,
};
use opencode_core::todo::{TodoItem, TodoStatus};
use ratatui::layout::{Position, Rect, Size};
use std::path::PathBuf;
use uuid::Uuid;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct McpOverview {
    pub(super) workspace: PathBuf,
    pub(super) configured: usize,
    pub(super) connected: usize,
    pub(super) issues: usize,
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
            issues: 0,
            tools: 0,
            prompts: 0,
        };
        let servers = runtime.mcp.servers();
        for status in super::mcp::connections(runtime, &servers, super::mcp::View::Status) {
            summary.issues += usize::from(status.issue.is_some());
            if let Some(server) = status.active {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    Tasks,
    Servers,
    FoldTasks,
    FoldServers,
    TaskLabels { screen: Size, show: bool },
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Folds {
    pub(super) tasks: bool,
    pub(super) servers: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Press(Action, Position);

/// A press can cross an animation redraw only if the same controls still
/// occupy the same cells on the same chat. No task or server text is cached.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Panel {
    session: Uuid,
    workspace: PathBuf,
    pub(super) screen: Size,
    pub(super) area: Rect,
    folds: Folds,
    targets: Vec<(Rect, Action)>,
    pressed: Option<Press>,
}

impl Panel {
    pub(super) fn new(state: &AppState, area: Rect, screen: Size) -> Option<Box<Self>> {
        let session = state.session_id?;
        state.sidebar_enabled().then(|| {
            Box::new(Self {
                session,
                workspace: state.workspace_root.clone(),
                screen,
                area,
                folds: state.sidebar_folds(),
                targets: Vec::with_capacity(5),
                pressed: None,
            })
        })
    }

    pub(super) fn add(&mut self, line: usize, width: usize, action: Action) {
        if line < self.area.height as usize && width > 0 && width <= self.area.width as usize {
            self.targets.push((
                Rect::new(self.area.x, self.area.y + line as u16, width as u16, 1),
                action,
            ));
        }
    }

    pub(super) fn redraw(&mut self, old: &mut Self) {
        let pressed = old.pressed.take();
        if *self == *old {
            self.pressed = pressed;
        }
    }
}

#[derive(Default, Debug)]
pub(super) struct Sidebar {
    folds: Option<(Uuid, Folds)>,
    pub(super) panel: Option<Box<Panel>>,
    // A transient view, never labels. A new task list retires both the
    // open preview and a press that has not yet reached mouse-up.
    labels: Option<(Uuid, Size)>,
}

impl AppState {
    pub(super) fn retire_task_labels(&mut self) {
        self.sidebar.labels = None;
        self.sidebar.panel = None;
    }

    pub(super) fn labels_visible(&self, screen: Size) -> bool {
        self.sidebar
            .labels
            .is_some_and(|(session, size)| Some(session) == self.session_id && size == screen)
    }

    pub(super) fn show_task_labels(&mut self, screen: Size) {
        if let Some(session) = self.session_id.filter(|_| {
            self.sidebar_enabled()
                && !self.view.hide_tool_details
                && !self.current_todos().is_empty()
        }) {
            self.sidebar.labels = Some((session, screen));
        }
    }

    // A covered or absent sidebar must never reveal a previous preview
    // once the draft, focus, size or layout returns.
    pub(super) fn finish_sidebar_frame(&mut self) {
        if self.sidebar.labels.is_some()
            && !self.sidebar.panel.as_ref().is_some_and(|panel| {
                panel
                    .targets
                    .iter()
                    .any(|(_, action)| matches!(action, Action::TaskLabels { show: false, .. }))
            })
        {
            self.sidebar.labels = None;
        }
    }

    pub(super) fn sidebar_folds(&self) -> Folds {
        self.sidebar
            .folds
            .filter(|(id, _)| Some(*id) == self.session_id)
            .map(|(_, s)| s)
            .unwrap_or_default()
    }

    fn sidebar_enabled(&self) -> bool {
        self.view.sidebar
            && self.view.mouse_capture
            && !self.terminals.visible()
            && self.mini_replay.is_none()
            && self.worker_parent.is_none()
            && self.overlay.is_none()
            && self.prompt_available()
            && self.permission_note.is_none()
            && !self.directory_blurred
            && !self.selection.active()
            && self.leader_at.is_none()
    }

    pub(super) fn fold_sidebar(&mut self, action: Action) {
        let Some(session) = self.session_id else {
            return;
        };
        let mut folds = self.sidebar_folds();
        match action {
            Action::FoldTasks => folds.tasks = !folds.tasks,
            Action::FoldServers => folds.servers = !folds.servers,
            _ => return,
        }
        self.sidebar.folds = Some((session, folds));
        self.sidebar.panel = None;
    }

    // Take the previous press before any other surface can consume input.
    pub(super) fn sidebar_press(&mut self, event: &Event) -> Option<Press> {
        if !matches!(event, Event::Mouse(_)) {
            self.retire_task_labels();
        }
        if matches!(
            event,
            Event::Resize(..) | Event::FocusLost | Event::FocusGained | Event::Paste(_)
        ) {
            if let Overlay::Overview(menu) = &mut self.overlay {
                menu.page = 0;
            }
        }
        self.sidebar.panel.as_mut()?.pressed.take()
    }

    pub(super) fn sidebar_input(&mut self, event: &Event, prior: Option<Press>) -> Option<Control> {
        if self.directory_blurred || self.permission_note.is_some() {
            return None;
        }
        if let (Overlay::Overview(menu), Event::Key(key)) = (&self.overlay, event) {
            if !menu.current(self)
                || menu.page == 0
                || key.kind != KeyEventKind::Press
                || !key.modifiers.is_empty()
            {
                return None;
            }
            return match key.code {
                KeyCode::Char('t') => Some(Control::Activate(Action::Tasks)),
                KeyCode::Char('m') => Some(Control::Activate(Action::Servers)),
                _ => None,
            };
        }
        let Event::Mouse(mouse) = event else {
            return None;
        };
        if !mouse.modifiers.is_empty() || !self.sidebar_enabled() {
            return None;
        }
        let folds = self.sidebar_folds();
        let panel = self.sidebar.panel.as_mut()?;
        if Some(panel.session) != self.session_id
            || panel.workspace != self.workspace_root
            || panel.folds != folds
        {
            return None;
        }
        let position = Position::new(mouse.column, mouse.row);
        let (_, action) = panel
            .targets
            .iter()
            .find(|(rect, _)| rect.contains(position))?;
        let press = Press(*action, position);
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                panel.pressed = Some(press);
                Some(Control::Pressed)
            }
            MouseEventKind::Up(MouseButton::Left) if prior == Some(press) => {
                Some(Control::Activate(*action))
            }
            _ => None,
        }
    }
}

pub(super) enum Control {
    Pressed,
    Activate(Action),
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
