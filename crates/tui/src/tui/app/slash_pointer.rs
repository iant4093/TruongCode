//! A click can only move the slash palette highlight. The draft, including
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
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
struct Target {
    position: usize,
    index: usize,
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
            index,
            stamp: hash.finish(),
        })
    }

    fn at(state: &AppState, position: usize) -> Option<Self> {
        let Overlay::Slash { matches, .. } = &state.overlay else {
            return None;
        };
        let index = *matches.get(position)?;
        Self::new(position, index, state.commands.get(index)?)
    }
}

impl Labels {
    pub(in crate::tui) fn new(panel: Rect) -> Self {
        Self {
            panel,
            rows: Vec::new(),
        }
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
        let state = &host.state;
        let Overlay::Slash { query, matches, .. } = &state.overlay else {
            return None;
        };
        let chars = state.composer.chars();
        if !state.prompt_available()
            || !state.view.mouse_capture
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
            || !state.composer.plain_queue_input()
            || state.composer.cursor() != chars.len()
            || matches.is_empty()
            || chars.first() != Some(&'/')
            || !chars[1..].iter().copied().eq(query.chars())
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
        matches.len().hash(&mut hash);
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
    pub(super) fn paint_slash(&mut self, screen: Size) {
        let Overlay::Slash { selected, .. } = &self.state.overlay else {
            self.slash_pointer = Pointer::default();
            return;
        };
        let next = Owner::capture(self)
            .and_then(|owner| self.state.slash_labels.take().map(|labels| (owner, labels)))
            .map(|(owner, labels)| {
                Box::new(Frame {
                    screen,
                    owner,
                    selected: *selected,
                    labels,
                })
            });
        let pointer = &mut self.slash_pointer;
        if pointer.frame != next {
            pointer.pressed = None;
        }
        pointer.frame = next;
        pointer.waiting = false;
    }

    pub(super) fn slash_mouse(&mut self, mouse: MouseEvent, pressed: Option<(u16, u16)>) -> bool {
        use MouseEventKind::{Down, ScrollDown, ScrollUp, Up};
        if !self.state.prompt_available() {
            return false;
        }
        let point = (mouse.column, mouse.row);
        let Some(frame) = &self.slash_pointer.frame else {
            // Protected drafts still draw a menu. Wheel here must never
            // move the transcript hidden underneath.
            return matches!(mouse.kind, ScrollUp | ScrollDown)
                && self
                    .state
                    .slash_labels
                    .as_ref()
                    .is_some_and(|list| list.panel.contains(point.into()));
        };
        if !frame.labels.panel.contains(point.into()) {
            return false;
        }
        let wheel = matches!(mouse.kind, ScrollUp | ScrollDown);
        let current = if wheel && self.slash_pointer.waiting {
            self.slash_pointer
                .choice
                .as_ref()
                .map_or(frame.selected, |(_, row)| row.position)
        } else {
            frame.selected
        };
        if mouse.modifiers.is_empty()
            && (wheel || matches!(mouse.kind, Down(MouseButton::Left) | Up(MouseButton::Left)))
        {
            self.slash_pointer.waiting = true;
        }
        if !mouse.modifiers.is_empty()
            || !matches!(
                mouse.kind,
                Down(MouseButton::Left) | Up(MouseButton::Left) | ScrollUp | ScrollDown
            )
            || !matches!(&self.state.overlay,Overlay::Slash{selected,..} if *selected==current)
            || Owner::capture(self).as_ref() != Some(&frame.owner)
        {
            return wheel;
        }
        let Some((_, row)) = frame
            .labels
            .rows
            .iter()
            .find(|(area, _)| area.contains(point.into()))
        else {
            return wheel;
        };
        if Target::at(&self.state, row.position) != Some(*row) {
            return wheel;
        }
        if mouse.kind == Down(MouseButton::Left) {
            self.slash_pointer.pressed = Some(point);
            return true;
        }
        let target = if wheel {
            let delta = if mouse.kind == ScrollUp { -1 } else { 1 };
            self.state.move_overlay_selection(delta);
            let Overlay::Slash { selected, .. } = &self.state.overlay else {
                return true;
            };
            let Some(target) = Target::at(&self.state, *selected) else {
                self.state.move_overlay_selection(-delta);
                return true;
            };
            target
        } else {
            if pressed != Some(point) {
                return false;
            }
            if let Overlay::Slash { selected, .. } = &mut self.state.overlay {
                *selected = row.position;
            }
            *row
        };
        self.slash_pointer.choice = Some((frame.owner.clone(), target));
        true
    }

    // Slash dispatch gives a few exact typed verbs priority over fuzzy
    // selections on Enter. A deliberate click always confirms the highlighted
    // suggestion via the same route as unmodified Tab.
    pub(super) fn slash_key(&mut self, key: &mut KeyEvent) -> bool {
        // A question, permission or secret prompt can temporarily cover
        // the completion list. Its own fresh-key policy takes priority.
        if !self.state.prompt_available() {
            self.slash_pointer.invalidate();
            return false;
        }
        // A paste or editor key can dismiss the palette before the frame.
        // Don't let an already-buffered submit fall through to the draft.
        let waiting = self.slash_pointer.waiting && !self.state.overlay.is_modal();
        let submit = key.modifiers.is_empty()
            && matches!(key.code, KeyCode::Enter | KeyCode::Tab | KeyCode::F(8))
            || key.modifiers == crossterm::event::KeyModifiers::CONTROL
                && matches!(key.code, KeyCode::Char('q' | 'Q' | 's' | 'S'));
        if waiting && submit {
            return true;
        }
        let Some((owner, row)) = &self.slash_pointer.choice else {
            return false;
        };
        if !matches!(self.state.overlay, Overlay::Slash { .. }) {
            self.slash_pointer = Pointer {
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
                self.slash_pointer = Pointer {
                    waiting,
                    ..Pointer::default()
                };
            }
            return false;
        }
        if key.kind != KeyEventKind::Press
            || Owner::capture(self).as_ref() != Some(owner)
            || Target::at(&self.state, row.position).as_ref() != Some(row)
            || !matches!(&self.state.overlay,Overlay::Slash{selected,..} if *selected==row.position)
            || !self.slash_pointer.frame.as_ref().is_some_and(|frame| {
                frame.owner == *owner
                    && frame.selected == row.position
                    && frame.labels.rows.iter().any(|(_, r)| r == row)
            })
        {
            return true;
        }
        self.slash_pointer = Pointer::default();
        key.code = KeyCode::Tab;
        false
    }
}
