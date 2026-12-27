//! Session sidebar input. Keep the default connection summary anonymous.
//! Read the live catalog outside frame rendering, only reveal labels on request.
mod servers;
use super::state::{AppState, Overlay};
use crate::runtime::Runtime;
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind,
};
use opencode_core::todo::{TodoItem, TodoStatus};
use ratatui::layout::{Position, Rect, Size};
pub(super) use servers::SERVER_LIMIT;
use std::path::PathBuf;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct McpOverview {
    pub(super) workspace: PathBuf,
    revision: (u64, u64),
    pub(super) configured: usize,
    pub(super) connected: usize,
    pub(super) issues: usize,
    pub(super) tools: usize,
    pub(super) prompts: usize,
    health: [Option<servers::Health>; SERVER_LIMIT],
}

impl McpOverview {
    fn revision(runtime: &Runtime) -> (u64, u64) {
        (
            runtime.mcp.tool_generation(),
            runtime.mcp.catalog_generation(),
        )
    }

    pub(super) fn capture(runtime: &Runtime) -> Self {
        let registrations = &runtime.loaded.config.mcp_servers;
        let mut summary = Self {
            workspace: runtime.workspace_root.clone(),
            revision: Self::revision(runtime),
            configured: registrations.len(),
            connected: 0,
            issues: 0,
            tools: 0,
            prompts: 0,
            health: [None; SERVER_LIMIT],
        };
        let servers = runtime.mcp.servers();
        for (index, status) in
            super::mcp::connections(runtime, &servers, super::mcp::View::Status).enumerate()
        {
            if let Some(slot) = summary.health.get_mut(index) {
                *slot = Some(servers::Health::of(&status));
            }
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

#[derive(Debug, Default, PartialEq, Eq)]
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
    Overview,
    Tasks,
    Servers,
    Setup(Setup, Picker),
    FoldTasks,
    FoldServers,
    TaskLabels { screen: Size, show: bool },
    ServerLabels { screen: Size, show: bool },
}

/// Bind the first-chat shortcuts to an actual primary and its empty
/// transcript. There is no model, provider or agent choice in this receipt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Setup {
    owner: super::tabs::Identity,
    epoch: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Picker {
    Model,
    Agent,
}

impl Setup {
    pub(super) fn capture(state: &AppState) -> Option<Self> {
        if !state.sidebar_enabled()
            || !state.tab_idle()
            || !state.transcript.is_empty()
            || state.rewind_window.message_count() != 0
            || state.queued().is_some()
            || state.catalog_models.is_empty()
            || state.followups.running(state.session_id?)
        {
            return None;
        }
        Some(Self {
            owner: state.sidebar_owner()?,
            epoch: state.transcript_epoch,
        })
    }
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Folds {
    pub(super) tasks: bool,
    pub(super) servers: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Press(Action, Position);

// Task replacement also retires the panel, including when the new rows
// have the same counts. No row names or content enter a click receipt.
#[derive(Debug, PartialEq, Eq)]
struct Drawer {
    owner: super::tabs::Identity,
    mini: bool,
    tasks: TaskCounts,
    servers: McpOverview,
}

impl Drawer {
    fn capture(state: &AppState) -> Option<Self> {
        let Overlay::Overview(menu) = &state.overlay else {
            return None;
        };
        if !menu.current(state)
            || !state.view.mouse_capture
            || state.directory_blurred
            || state.permission_note.is_some()
            || state.terminals.visible()
            || state.selection.active()
        {
            return None;
        }
        let servers = state
            .mcp_overview
            .as_ref()
            .filter(|s| s.workspace == state.workspace_root)?;
        Some(Self {
            owner: state.tabs.find(state.session_id?)?.identity(),
            mini: state.mini_replay.is_some(),
            tasks: TaskCounts::from_list(state.current_todos()),
            servers: servers.clone(),
        })
    }
}

/// A press can cross an animation redraw only if the same controls still
/// occupy the same cells on the same chat. No task or server text is cached.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Panel {
    session: Uuid,
    workspace: PathBuf,
    pub(super) screen: Size,
    pub(super) area: Rect,
    folds: Folds,
    drawer: Option<Drawer>,
    servers: Option<Box<servers::Scope>>,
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
                drawer: None,
                servers: None,
                targets: Vec::with_capacity(5),
                pressed: None,
            })
        })
    }

    pub(super) fn links(
        state: &AppState,
        screen: Size,
        area: Rect,
        tasks: Rect,
        servers: Rect,
    ) -> Option<Box<Self>> {
        let drawer = Drawer::capture(state)?;
        Some(Box::new(Self {
            session: drawer.owner.id,
            workspace: state.workspace_root.clone(),
            screen,
            area,
            folds: state.sidebar_folds(),
            drawer: Some(drawer),
            servers: None,
            targets: vec![(tasks, Action::Tasks), (servers, Action::Servers)],
            pressed: None,
        }))
    }

    pub(super) fn catalog_changed(&self, runtime: &Runtime) -> bool {
        self.drawer
            .as_ref()
            .is_some_and(|links| links.servers.revision != McpOverview::revision(runtime))
            || self
                .servers
                .as_ref()
                .is_some_and(|s| s.generation_changed(runtime))
    }

    fn current(&self, state: &AppState) -> bool {
        if Some(self.session) != state.session_id
            || self.workspace != state.workspace_root
            || self.folds != state.sidebar_folds()
        {
            return false;
        }
        match &self.drawer {
            Some(links) => {
                matches!(&state.overlay, Overlay::Overview(menu) if menu.page>0 && menu.end==0)
                    && Drawer::capture(state).as_ref() == Some(links)
            }
            None => {
                state.sidebar_enabled()
                    && self
                        .servers
                        .as_ref()
                        .is_none_or(|s| s.current(state, self.screen))
            }
        }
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

/// Keep only the visible readings and their source, never titles, tasks or
/// prompt text. Rounded labels alone cannot distinguish two usage updates.
#[derive(PartialEq)]
struct Reading {
    owner: super::tabs::Identity,
    workspace: PathBuf,
    transcript: u64,
    view: super::display::TranscriptDisplay,
    mini: Option<usize>,
    quiet: bool,
    turn: Option<u64>,
    model: String,
    effective: String,
    agent: Option<String>,
    mode: opencode_core::mode::AgentMode,
    totals: super::state::TokenTotals,
    total_tokens: u64,
    tokens: String,
    cost: String,
    context: Option<(String, Option<String>, bool)>,
}

impl Reading {
    fn current(state: &AppState) -> Option<Self> {
        if !state.offers_usage() {
            return None;
        }
        Some(Self {
            owner: state.tabs.find(state.session_id?)?.identity(),
            workspace: state.workspace_root.clone(),
            transcript: state.transcript_epoch,
            view: state.view,
            mini: state.mini_replay,
            quiet: state.quiet_mini(),
            turn: state.shell_turn,
            model: state.model_id.clone(),
            effective: state.displayed_model().to_owned(),
            agent: state.active_agent.clone(),
            mode: state.mode,
            totals: state.tokens,
            total_tokens: state.total_tokens(),
            tokens: state.token_label(),
            cost: state.status_cost(),
            context: state.meter().map(|m| (m.context, m.cache, m.warning)),
        })
    }
}

#[derive(PartialEq)]
pub(super) struct UsageMeter {
    source: Reading,
    pub(super) screen: Size,
    hits: Vec<Rect>,
    pressed: Option<Press>,
}

impl std::fmt::Debug for UsageMeter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UsageMeter").finish_non_exhaustive()
    }
}

impl UsageMeter {
    pub(super) fn new(state: &AppState, screen: Size, hits: Vec<Rect>) -> Option<Box<Self>> {
        if hits.is_empty() {
            return None;
        }
        Some(Box::new(Self {
            source: Reading::current(state)?,
            screen,
            hits,
            pressed: None,
        }))
    }

    pub(super) fn redraw(&mut self, old: &mut Self) {
        let pressed = old.pressed.take();
        if *self == *old {
            self.pressed = pressed;
        }
    }
}

/// A shortcut acts on the space available in the last private chat frame.
/// Do not infer it from a transcript already narrowed by a dock or tabs.
#[derive(Debug, PartialEq)]
pub(super) struct Dock {
    owner: super::tabs::Identity,
    workspace: PathBuf,
    mini: bool,
    available: bool,
}

#[derive(Default, Debug)]
pub(super) struct Sidebar {
    pub(super) dock: Option<Box<Dock>>,
    pub(super) panel: Option<Box<Panel>>,
    pub(super) meter: Option<Box<UsageMeter>>,
    // A transient view, never labels. A new task list retires both the
    // open preview and a press that has not yet reached mouse-up.
    labels: Option<(Uuid, Size)>,
    server_preview: Option<Box<servers::Preview>>,
}

impl AppState {
    pub(super) fn retire_task_labels(&mut self) {
        self.sidebar.labels = None;
        self.sidebar.server_preview = None;
        self.sidebar.panel = None;
        self.sidebar.meter = None;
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
        if self.sidebar.server_preview.is_some()
            && !self.sidebar.panel.as_ref().is_some_and(|panel| {
                panel
                    .targets
                    .iter()
                    .any(|(_, action)| matches!(action, Action::ServerLabels { show: false, .. }))
            })
        {
            self.sidebar.server_preview = None;
        }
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
        Folds {
            tasks: self.view.sidebar_tasks_folded,
            servers: self.view.sidebar_servers_folded,
        }
    }

    fn sidebar_owner(&self) -> Option<super::tabs::Identity> {
        if self.worker_parent.is_some()
            || self.directory_blurred
            || !self.overlay.is_none()
            || !self.prompt_available()
            || self.permission_note.is_some()
            || self.terminals.visible()
            || self.selection.active()
        {
            return None;
        }
        Some(self.tabs.find(self.session_id?)?.identity())
    }

    pub(super) fn bind_sidebar_dock(&mut self, available: bool) {
        self.sidebar.dock = self.sidebar_owner().map(|owner| {
            Box::new(Dock {
                owner,
                workspace: self.workspace_root.clone(),
                mini: self.mini_replay.is_some(),
                available,
            })
        });
    }

    pub(super) fn toggle_session_sidebar(&mut self) {
        let Some(dock) = self.sidebar.dock.as_ref() else {
            return;
        };
        if Some(dock.owner) != self.sidebar_owner()
            || dock.workspace != self.workspace_root
            || dock.mini != self.mini_replay.is_some()
        {
            return;
        }
        if dock.available {
            self.change_view(super::display::Setting::Sidebar, false);
        } else {
            self.open_overview();
        }
    }

    pub(super) fn offers_usage(&self) -> bool {
        self.view.mouse_capture
            && self.worker_parent.is_none()
            && !self.terminals.visible()
            && !self.directory_blurred
            && self.permission_note.is_none()
            && self.pending_jump.is_none()
            && self.offers_latest()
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
        if self.session_id.is_none() || !self.sidebar_enabled() {
            return;
        }
        match action {
            Action::FoldTasks => self.view.sidebar_tasks_folded ^= true,
            Action::FoldServers => self.view.sidebar_servers_folded ^= true,
            _ => return,
        }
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
            self.sidebar.dock = None;
            if let Overlay::Overview(menu) = &mut self.overlay {
                menu.page = 0;
            }
        }
        let meter = self.sidebar.meter.as_mut().and_then(|m| m.pressed.take());
        let panel = self.sidebar.panel.as_mut().and_then(|p| p.pressed.take());
        meter.or(panel)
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
        if !mouse.modifiers.is_empty()
            || !matches!(
                mouse.kind,
                MouseEventKind::Down(MouseButton::Left) | MouseEventKind::Up(MouseButton::Left)
            )
        {
            return None;
        }
        let position = Position::new(mouse.column, mouse.row);
        let (action, pressed) = if self
            .sidebar
            .meter
            .as_ref()
            .is_some_and(|m| m.hits.iter().any(|rect| rect.contains(position)))
        {
            let reading = Reading::current(self)?;
            let meter = self.sidebar.meter.as_mut()?;
            if meter.source != reading {
                return None;
            }
            (Action::Overview, &mut meter.pressed)
        } else {
            if !self.sidebar.panel.as_ref()?.current(self) {
                return None;
            }
            let panel = self.sidebar.panel.as_mut()?;
            let (_, action) = panel
                .targets
                .iter()
                .find(|(rect, _)| rect.contains(position))?;
            (*action, &mut panel.pressed)
        };
        let press = Press(action, position);
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                *pressed = Some(press);
                Some(Control::Pressed)
            }
            MouseEventKind::Up(MouseButton::Left) if prior == Some(press) => {
                Some(Control::Activate(action))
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
