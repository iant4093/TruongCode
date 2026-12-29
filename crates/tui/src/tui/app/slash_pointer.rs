//! A click only moves a slash or path completion highlight. The draft, including
//! provenance of local commands, stays untouched until a fresh keyboard action.
use super::Host;
use crate::tui::{
    completions::{SlashCommand, SlashCommandKind},
    keymap::{Action, PopupKey},
    state::{AppState, Effect, Overlay},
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
    revision: Weak<()>,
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
        state.pending_files.batch_id().hash(&mut hash);
        state.worker_parent.hash(&mut hash);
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
            revision: state.composer.projection_revision(),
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
            && self.revision.ptr_eq(&other.revision)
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
    // Filled by an alias, awaiting a fresh physical Enter. No template,
    // filename or command arguments are retained with this receipt.
    prefill: Option<(Owner, Target)>,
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
        self.waiting |= self.choice.is_some() || self.prefill.is_some();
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
        let next = (self.state.view.mouse_capture || self.state.keymap.has_popup_keys())
            .then(|| Owner::completion(self))
            .flatten()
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
        if !self.state.view.mouse_capture || !self.state.prompt_available() {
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
        self.completion_pointer.prefill = None;
        self.completion_pointer.choice = Some((frame.owner.clone(), target));
        true
    }

    // Resolve an alternate key against the exact painted row, not just its
    // index. Navigation may start on an abbreviated path. Choosing it still
    // requires a complete visible label and the normal checked file picker.
    fn popup_target(&self, navigation: bool) -> Option<Target> {
        let pointer = &self.completion_pointer;
        if pointer.waiting
            || self.state.picker_barrier
            || self.state.context_paint_pending()
            || self.state.directory_blurred
            || self.state.leader_pending()
            || self.state.worker_parent.is_some()
            || !self.state.tab_idle()
            || self.active_job.is_some()
        {
            return None;
        }
        let frame = pointer.frame.as_ref()?;
        let pos = Target::selection(&self.state)?;
        let row = Target::at(&self.state, pos)?;
        if frame.selected != pos
            || Owner::completion(self).as_ref() != Some(&frame.owner)
            || !frame
                .labels
                .rows
                .iter()
                .chain(frame.labels.abbreviated.iter().filter(|_| navigation))
                .any(|(_, shown)| *shown == row)
            || pointer
                .choice
                .as_ref()
                .is_some_and(|(owner, target)| *owner != frame.owner || *target != row)
            || !self.directory_owner()
            || !self.directory_policy_current()
        {
            return None;
        }
        Some(row)
    }

    fn fill_slash_suggestion(&mut self, index: usize) {
        let Some(command) = self.state.commands.get(index) else {
            return;
        };
        // Never convert an abbreviation to a different local alias, expand
        // a template, run a command, or claim that generated text was typed.
        if opencode_integrations::config::validate_command_name_format(&command.name).is_err()
            || self
                .state
                .local_alias(&command.name)
                .is_some_and(|name| name != command.name)
            || self
                .state
                .commands
                .iter()
                .filter(|row| row.name.eq_ignore_ascii_case(&command.name))
                .count()
                != 1
        {
            return;
        }
        let text = format!("/{}", command.name);
        if !self.state.composer.chars().iter().copied().eq(text.chars()) {
            let end = self.state.composer.chars().len();
            self.state.composer.replace_token(0, end, &text);
            self.state.command_input = None;
            self.state.refresh_completion_overlay();
        }
        let Overlay::Slash {
            matches, selected, ..
        } = &mut self.state.overlay
        else {
            return;
        };
        let Some(position) = matches.iter().position(|i| *i == index) else {
            return;
        };
        *selected = position;
        self.completion_pointer.prefill =
            Owner::completion(self).zip(Target::at(&self.state, position));
    }

    // Returning None preserves the original key event and physical ownership
    // checks. An alternate shortcut never creates an Enter or Tab event.
    pub(super) fn popup_shortcut(
        &mut self,
        key: KeyEvent,
        interrupted: bool,
    ) -> Option<Vec<Effect>> {
        use Action::*;
        if !self.state.overlay.is_completion()
            || !self.state.prompt_available()
            || self.state.leader_pending()
        {
            return None;
        }
        let enter = key.code == KeyCode::Enter && key.modifiers.is_empty();
        // An unselected /cd argument is a literal path. Only a deliberate
        // row choice moves the physical Enter into the completion scope.
        if enter
            && self.state.file_menu.directory
            && !self.state.file_menu.navigated
            && matches!(&self.state.overlay,Overlay::Files{query,..} if !query.is_empty())
        {
            return None;
        }
        let confirming = self.completion_pointer.prefill.is_some() && enter;
        // A hidden, empty or ineligible list cannot offer a mapped dismissal.
        // Preserve a way out even if Escape has been replaced in this profile.
        if key.kind == KeyEventKind::Press
            && key.code == KeyCode::Esc
            && key.modifiers.is_empty()
            && (self.completion_pointer.frame.is_none()
                || self.state.command_input.is_none()
                    && self.completion_pointer.prefill.is_none()
                    && matches!(self.state.overlay, Overlay::Slash { .. }))
        {
            return None;
        }
        if self.completion_pointer.prefill.is_some() && key.code == KeyCode::Tab {
            return Some(Vec::new());
        }
        let action = if confirming {
            AutocompleteSelect
        } else {
            match self.state.keymap.popup_key(key) {
                Some(PopupKey::Assigned(action)) => action,
                Some(PopupKey::Disabled) => return Some(Vec::new()),
                None => {
                    if key.kind == KeyEventKind::Press
                        && !matches!(key.code, KeyCode::Modifier(_) | KeyCode::Up | KeyCode::Down)
                    {
                        self.completion_pointer.prefill = None;
                    }
                    return None;
                }
            }
        };
        if key.kind != KeyEventKind::Press || interrupted {
            return Some(Vec::new());
        }
        let navigate = matches!(
            action,
            AutocompleteNext | AutocompletePrevious | AutocompleteHide
        );
        let Some(row) = self.popup_target(navigate) else {
            return Some(Vec::new());
        };
        // Moving through suggestions must not transfer confirmation from
        // the command that was filled to the newly highlighted row.
        let filled = self
            .completion_pointer
            .prefill
            .as_ref()
            .filter(|(owner, _)| {
                self.completion_pointer
                    .frame
                    .as_ref()
                    .is_some_and(|frame| frame.owner == *owner)
            });
        if confirming && !filled.is_some_and(|(_, target)| row == *target) {
            return Some(Vec::new());
        }
        if matches!(row.source, Source::Command(_))
            && filled.is_none()
            && !self
                .state
                .command_input
                .as_ref()
                .is_some_and(|typed| typed.current(self))
        {
            return Some(Vec::new());
        }
        if enter || key.modifiers.is_empty() && matches!(key.code, KeyCode::Tab | KeyCode::Esc) {
            self.completion_pointer.prefill = None;
            return None;
        }
        self.state.reset_interrupt();
        self.state.clear_variant_request();
        self.state.file_menu.cancel_forget();
        self.state.suppress_repeat = true;
        if let Some(typed) = &mut self.state.command_input {
            typed.clear_paint();
        }
        let prefill = self.completion_pointer.prefill.take();
        self.completion_pointer = Pointer {
            waiting: true,
            ..Pointer::default()
        };
        match action {
            AutocompletePrevious | AutocompleteNext => {
                self.completion_pointer.prefill = prefill;
                self.state
                    .move_overlay_selection(if action == AutocompleteNext { 1 } else { -1 });
            }
            AutocompleteHide => {
                self.state.close_overlay();
                self.state.command_input = None;
            }
            AutocompleteSelect | AutocompleteComplete => match row.source {
                Source::Command(index) => self.fill_slash_suggestion(index),
                Source::Path | Source::Worker => {
                    if action == AutocompleteComplete {
                        if let Some(effects) = self.state.expand_folder() {
                            return Some(effects);
                        }
                    }
                    return Some(self.state.accept_overlay_selection());
                }
            },
            _ => {}
        }
        Some(Vec::new())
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
