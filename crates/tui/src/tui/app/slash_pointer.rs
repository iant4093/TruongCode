//! A click only moves a slash or path completion highlight. The draft, including
//! provenance of local commands, stays untouched until a fresh keyboard action.
use super::Host;
use crate::tui::{
    completions::{SlashCommand, SlashCommandKind},
    state::{AppState, Overlay},
    tabs::Identity,
};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Rect, Size};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    sync::{Arc, Weak},
};

#[derive(Debug, PartialEq, Eq)]
pub(in crate::tui) struct Labels {
    pub(in crate::tui) panel: Rect,
    rows: Vec<(Rect, Target)>,
    abbreviated: Vec<(Rect, Target)>,
    arguments: Option<Target>,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
enum Source {
    Command(usize),
    Path,
    Worker,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
struct Target {
    position: usize,
    source: Source,
    stamp: u64,
}

impl Target {
    // Detect replacement of a rendered command (including its overrides)
    // without retaining any template, argument text or MCP connection.
    fn new(position: usize, index: usize, command: &SlashCommand) -> Option<Self> {
        if command
            .template
            .as_deref()
            .is_some_and(|body| body.len() > opencode_integrations::config::COMMAND_BODY_MAX_BYTES)
        {
            return None;
        }
        let mut hash = DefaultHasher::new();
        command.name.hash(&mut hash);
        command.description.hash(&mut hash);
        command.hint.hash(&mut hash);
        command.template.hash(&mut hash);
        command.agent.hash(&mut hash);
        command.model.hash(&mut hash);
        command.subtask.hash(&mut hash);
        std::mem::discriminant(&command.kind).hash(&mut hash);
        match &command.kind {
            SlashCommandKind::Builtin(verb) => verb.name().hash(&mut hash),
            SlashCommandKind::McpPrompt(binding) => {
                binding.connection.hash(&mut hash);
                Arc::as_ptr(&binding.info).hash(&mut hash);
            }
            SlashCommandKind::Custom => {}
        }
        Some(Self {
            position,
            source: Source::Command(index),
            stamp: hash.finish(),
        })
    }

    fn at(state: &AppState, position: usize) -> Option<Self> {
        match &state.overlay {
            Overlay::Slash { matches, .. } => {
                let index = *matches.get(position)?;
                Self::new(position, index, state.commands.get(index)?)
            }
            Overlay::Files { matches, .. } => {
                if let Some(file) = matches.get(position) {
                    return Some(Self::path(position, &file.path));
                }
                let name = state.file_menu.workers.get(matches.len(), position)?;
                Some(Self::worker(position, name))
            }
            _ => None,
        }
    }

    fn path(position: usize, path: &str) -> Self {
        let mut stamp = DefaultHasher::new();
        path.hash(&mut stamp);
        Self {
            position,
            source: Source::Path,
            stamp: stamp.finish(),
        }
    }

    fn worker(position: usize, name: &str) -> Self {
        Self {
            source: Source::Worker,
            ..Self::path(position, name)
        }
    }

    fn selection(state: &AppState) -> Option<usize> {
        match &state.overlay {
            Overlay::Slash { selected, .. } | Overlay::Files { selected, .. } => Some(*selected),
            _ => None,
        }
    }
}

impl Labels {
    pub(in crate::tui) fn new(panel: Rect) -> Self {
        Self {
            panel,
            rows: Vec::new(),
            abbreviated: Vec::new(),
            arguments: None,
        }
    }
    pub(in crate::tui) fn offer_arguments(
        &mut self,
        position: usize,
        index: usize,
        command: &SlashCommand,
    ) {
        self.arguments = Target::new(position, index, command);
    }
    pub(in crate::tui) fn add_path(
        &mut self,
        area: Rect,
        position: usize,
        path: &str,
        complete: bool,
    ) {
        // Abbreviations are wheel targets only. A fresh Enter needs the
        // full row or an explicit switch back to keyboard navigation.
        let rows = if complete {
            &mut self.rows
        } else {
            &mut self.abbreviated
        };
        rows.push((area, Target::path(position, path)));
    }
    pub(in crate::tui) fn add_worker(&mut self, area: Rect, position: usize, name: &str) {
        self.rows.push((area, Target::worker(position, name)));
    }
    pub(in crate::tui) fn add(
        &mut self,
        area: Rect,
        position: usize,
        index: usize,
        command: &SlashCommand,
    ) {
        if let Some(row) = Target::new(position, index, command) {
            self.rows.push((area, row));
        }
    }
}

#[derive(Debug, Clone)]
struct Owner {
    tab: Identity,
    workspace: Weak<()>,
    job: u64,
    stamp: u64,
}

impl Owner {
    fn capture(host: &Host) -> Option<Self> {
        host.state.view.mouse_capture.then_some(())?;
        Self::completion(host)
    }

    fn completion(host: &Host) -> Option<Self> {
        let state = &host.state;
        let chars = state.composer.chars();
        let (query, count, file_stamp) = match &state.overlay {
            Overlay::Slash { query, matches, .. }
                if state.composer.plain_queue_input()
                    && state.composer.cursor() == chars.len()
                    && chars.first() == Some(&'/')
                    && chars[1..].iter().copied().eq(query.chars()) =>
            {
                (query, matches.len(), None)
            }
            Overlay::Files { query, matches, .. } if host.file_pointer_current() => (
                query,
                matches.len() + state.file_menu.workers.names().len(),
                Some(state.pointer_file_stamp()?),
            ),
            _ => return None,
        };
        if !state.prompt_available()
            || state.leader_pending()
            || state.selection.active()
            || state.debug.panel
            || state.quit_armed
            || state.session_id != Some(host.session_id)
            || state.workspace_root != host.runtime.workspace_root
            || state.active_agent != host.active_agent
            || host.quitting
            || host.terminal_action.is_some()
            || host.active_clipboard.is_some()
            || state.clipboard_barrier
            || state.history_barrier
            || count == 0
        {
            return None;
        }
        let mut hash = DefaultHasher::new();
        state.transcript_epoch.hash(&mut hash);
        state.workspace_root.hash(&mut hash);
        state.active_agent.hash(&mut hash);
        state.mode.as_str().hash(&mut hash);
        state.displayed_model().hash(&mut hash);
        state.mini_replay.hash(&mut hash);
        state.busy.hash(&mut hash);
        host.active_job.hash(&mut hash);
        query.hash(&mut hash);
        count.hash(&mut hash);
        file_stamp.hash(&mut hash);
        Some(Self {
            tab: state.tabs.find(host.session_id)?.identity(),
            workspace: Arc::downgrade(&host.checkout_owner),
            job: host.job_seq,
            stamp: hash.finish(),
        })
    }
}
impl PartialEq for Owner {
    fn eq(&self, other: &Self) -> bool {
        self.tab == other.tab
            && self.job == other.job
            && self.stamp == other.stamp
            && self.workspace.ptr_eq(&other.workspace)
    }
}

// Only the direct keyboard path can extend this chain. A paste, history,
// programmatic draft, undo or even an identical replacement loses it.
#[derive(Debug)]
pub(in crate::tui) struct Typed {
    owner: Owner,
    revision: Weak<()>,
    painted: Option<(Size, Target)>,
}

impl Typed {
    pub(in crate::tui) fn matches(&self, state: &AppState) -> bool {
        self.revision.ptr_eq(&state.composer.projection_revision())
            && state.session_id == Some(self.owner.tab.id)
            && state
                .tabs
                .find(self.owner.tab.id)
                .is_some_and(|tab| tab.identity() == self.owner.tab)
    }

    pub(super) fn current(&self, host: &Host) -> bool {
        self.matches(&host.state) && Owner::completion(host).as_ref() == Some(&self.owner)
    }

    pub(super) fn clear_paint(&mut self) {
        self.painted = None;
    }

    pub(super) fn check_size(&mut self, screen: Size) {
        if self.painted.is_some_and(|(prior, _)| prior != screen) {
            self.painted = None;
        }
    }
}

#[derive(Debug, PartialEq)]
struct Frame {
    screen: Size,
    owner: Owner,
    selected: usize,
    labels: Labels,
}

#[derive(Default)]
pub(super) struct Pointer {
    frame: Option<Box<Frame>>,
    pressed: Option<(u16, u16)>,
    choice: Option<(Owner, Target)>,
    pub(super) waiting: bool,
}

impl Pointer {
    pub(super) fn screen_changed(&self, size: Size) -> bool {
        self.frame
            .as_ref()
            .is_some_and(|frame| frame.screen != size)
    }

    pub(super) fn invalidate(&mut self) {
        self.frame = None;
        self.pressed = None;
        self.waiting |= self.choice.is_some();
    }

    pub(super) fn take_press(&mut self) -> Option<(u16, u16)> {
        self.pressed.take()
    }
}

impl Host {
    fn accepts_command_input(&self) -> bool {
        self.state.accepts_command_input()
            && self.active_job.is_none()
            && !self.completion_pointer.waiting
            && self.completion_pointer.choice.is_none()
    }

    pub(super) fn command_stroke(&self, key: KeyEvent) -> Option<usize> {
        if key.kind != KeyEventKind::Press || !key.modifiers.is_empty() {
            return None;
        }
        let len = self.state.composer.chars().len();
        if len == 0
            && key.code == KeyCode::Char('/')
            && self.state.overlay.is_none()
            && self.accepts_command_input()
        {
            return Some(1);
        }
        if !self.state.command_input.as_deref()?.current(self) || !self.accepts_command_input() {
            return None;
        }
        match key.code {
            KeyCode::Char('a'..='z' | '0'..='9' | '-' | '_') => Some(len + 1),
            KeyCode::Backspace if len > 1 => Some(len - 1),
            KeyCode::Up | KeyCode::Down => Some(len),
            _ => None,
        }
    }

    pub(super) fn remember_command(&mut self, key: KeyEvent, expected: Option<usize>) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        self.state.command_input = None;
        let chars = self.state.composer.chars();
        if expected != Some(chars.len())
            || matches!(key.code,KeyCode::Char(ch) if chars.last() != Some(&ch))
            || !matches!(self.state.overlay, Overlay::Slash { .. })
            || !self.accepts_command_input()
        {
            return;
        }
        if let Some(owner) = Owner::completion(self) {
            self.state.command_input = Some(Box::new(Typed {
                owner,
                revision: self.state.composer.projection_revision(),
                painted: None,
            }));
        }
    }

    fn invocation_name(&self) -> Option<String> {
        let typed = self.state.command_input.as_deref()?;
        let (_, row) = typed.painted?;
        let Source::Command(index) = row.source else {
            return None;
        };
        if !self.accepts_command_input()
            || !typed.current(self)
            || Target::selection(&self.state) != Some(row.position)
            || Target::at(&self.state, row.position) != Some(row)
        {
            return None;
        }
        let command = self.state.argument_choice(index)?;
        let definition = self.runtime.loaded.commands.get(&command.name)?;
        if SlashCommand::from_definition(definition) != *command || !self.directory_owner() {
            return None;
        }
        let protection =
            super::excerpt_host::reference_protection(&self.runtime, &self.secret_store).ok()?;
        if [&command.name, &command.description]
            .into_iter()
            .chain(&command.hint)
            .chain(&command.agent)
            .chain(&command.model)
            .chain(&command.template)
            .any(|s| {
                crate::tui::editor::validate(s, &protection).is_err()
                    || protection.contains_diff_value(s)
            })
        {
            return None;
        }
        Some(format!("/{} ", command.name))
    }

    pub(super) fn paint_completions(&mut self, screen: Size) {
        if let Some(typed) = self.state.command_input.as_mut() {
            typed.painted = self
                .state
                .completion_labels
                .as_ref()
                .and_then(|labels| labels.arguments)
                .map(|row| (screen, row));
        }
        let Some(selected) = Target::selection(&self.state) else {
            self.completion_pointer = Pointer::default();
            return;
        };
        let next = Owner::capture(self)
            .and_then(|owner| {
                self.state
                    .completion_labels
                    .take()
                    .map(|labels| (owner, labels))
            })
            .map(|(owner, labels)| {
                Box::new(Frame {
                    screen,
                    owner,
                    selected,
                    labels,
                })
            });
        let pointer = &mut self.completion_pointer;
        if pointer.frame != next {
            pointer.pressed = None;
        }
        pointer.frame = next;
        pointer.waiting = false;
    }

    pub(super) fn completion_mouse(
        &mut self,
        mouse: MouseEvent,
        pressed: Option<(u16, u16)>,
    ) -> bool {
        use MouseEventKind::{Down, ScrollDown, ScrollUp, Up};
        if !self.state.prompt_available() {
            return false;
        }
        let point = (mouse.column, mouse.row);
        let Some(frame) = &self.completion_pointer.frame else {
            // Protected drafts still draw a menu. Wheel here must never
            // move the transcript hidden underneath.
            let inside = self
                .state
                .completion_labels
                .as_ref()
                .is_some_and(|list| list.panel.contains(point.into()));
            if inside
                && matches!(self.state.overlay, Overlay::Files { .. })
                && mouse.modifiers.is_empty()
                && matches!(
                    mouse.kind,
                    Down(MouseButton::Left) | Up(MouseButton::Left) | ScrollUp | ScrollDown
                )
            {
                // A click on an ineligible path must not let buffered input
                // accept a different row or execute a typed path underneath.
                self.completion_pointer.waiting = true;
                return true;
            }
            return inside && matches!(mouse.kind, ScrollUp | ScrollDown);
        };
        if !frame.labels.panel.contains(point.into()) {
            return false;
        }
        let wheel = matches!(mouse.kind, ScrollUp | ScrollDown);
        let current = if wheel && self.completion_pointer.waiting {
            self.completion_pointer
                .choice
                .as_ref()
                .map_or(frame.selected, |(_, row)| row.position)
        } else {
            frame.selected
        };
        if mouse.modifiers.is_empty()
            && (wheel || matches!(mouse.kind, Down(MouseButton::Left) | Up(MouseButton::Left)))
        {
            self.completion_pointer.waiting = true;
        }
        if !mouse.modifiers.is_empty()
            || !matches!(
                mouse.kind,
                Down(MouseButton::Left) | Up(MouseButton::Left) | ScrollUp | ScrollDown
            )
            || Target::selection(&self.state) != Some(current)
            || Owner::capture(self).as_ref() != Some(&frame.owner)
        {
            return wheel;
        }
        let Some((_, row)) = frame
            .labels
            .rows
            .iter()
            .chain(frame.labels.abbreviated.iter().filter(|_| wheel))
            .find(|(area, _)| area.contains(point.into()))
        else {
            return wheel;
        };
        if Target::at(&self.state, row.position) != Some(*row) {
            return wheel;
        }
        if mouse.kind == Down(MouseButton::Left) {
            self.state.file_menu.cancel_forget();
            self.completion_pointer.pressed = Some(point);
            return true;
        }
        let target = if wheel {
            let delta = if mouse.kind == ScrollUp { -1 } else { 1 };
            self.state.move_overlay_selection(delta);
            let Some(target) =
                Target::selection(&self.state).and_then(|p| Target::at(&self.state, p))
            else {
                self.state.move_overlay_selection(-delta);
                return true;
            };
            target
        } else {
            if pressed != Some(point) {
                return false;
            }
            match &mut self.state.overlay {
                Overlay::Slash { selected, .. } => *selected = row.position,
                Overlay::Files { selected, .. } => {
                    *selected = row.position;
                    self.state.file_menu.navigate(true);
                }
                _ => return false,
            }
            *row
        };
        self.completion_pointer.choice = Some((frame.owner.clone(), target));
        true
    }

    pub(super) fn completion_key(&mut self, key: &mut KeyEvent) -> bool {
        // A question, permission or secret prompt can temporarily cover
        // the completion list. Its own fresh-key policy takes priority.
        if !self.state.prompt_available() {
            self.completion_pointer.invalidate();
            self.state.command_input = None;
            return false;
        }
        if key.code == KeyCode::Right && key.kind == KeyEventKind::Press && key.modifiers.is_empty()
        {
            if let Some(prefix) = self.invocation_name() {
                let end = self.state.composer.chars().len();
                self.state.composer.replace_token(0, end, &prefix);
                self.state.close_overlay();
                self.state.command_input = None;
                self.state.picker_barrier = true;
                self.state.suppress_repeat = true;
                self.completion_pointer = Pointer::default();
                return true;
            }
        }
        // A paste or editor key can dismiss the palette before the frame.
        // Don't let an already-buffered submit fall through to the draft.
        let waiting = self.completion_pointer.waiting && !self.state.overlay.is_modal();
        let submit = key.modifiers.is_empty()
            && matches!(key.code, KeyCode::Enter | KeyCode::Tab | KeyCode::F(8))
            || key.modifiers == crossterm::event::KeyModifiers::CONTROL
                && matches!(key.code, KeyCode::Char('q' | 'Q' | 's' | 'S'));
        let forget = self.state.file_menu.directory
            && key.modifiers == crossterm::event::KeyModifiers::CONTROL
            && matches!(key.code, KeyCode::Char('d' | 'D'));
        if waiting && (submit || forget) {
            return true;
        }
        let Some((owner, row)) = &self.completion_pointer.choice else {
            return false;
        };
        if !self.state.overlay.is_completion() {
            self.completion_pointer = Pointer {
                waiting,
                ..Pointer::default()
            };
            return false;
        }
        if key.code == KeyCode::Tab && !key.modifiers.is_empty() {
            return true;
        }
        if !matches!(key.code, KeyCode::Enter | KeyCode::Tab) || !key.modifiers.is_empty() {
            if key.kind == KeyEventKind::Press && !matches!(key.code, KeyCode::Modifier(_)) {
                self.completion_pointer = Pointer {
                    waiting,
                    ..Pointer::default()
                };
            }
            return false;
        }
        if key.kind != KeyEventKind::Press
            || Owner::capture(self).as_ref() != Some(owner)
            || Target::at(&self.state, row.position).as_ref() != Some(row)
            || Target::selection(&self.state) != Some(row.position)
            || !self.completion_pointer.frame.as_ref().is_some_and(|frame| {
                frame.owner == *owner
                    && frame.selected == row.position
                    && frame.labels.rows.iter().any(|(_, r)| r == row)
            })
        {
            return true;
        }
        self.completion_pointer = Pointer::default();
        // A slash click confirms the highlighted suggestion, never an
        // ambiguous typed verb. For files, Enter fills and Tab drills.
        if matches!(self.state.overlay, Overlay::Slash { .. }) {
            key.code = KeyCode::Tab;
        }
        false
    }
}
