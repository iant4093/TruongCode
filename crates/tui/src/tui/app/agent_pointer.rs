//! Pointer selection is confined to the two painted lines of a profile.
//! Hidden or abbreviated policy text never grants a click target.
use super::{Effect, Host, NoticeKind, Overlay};
use crate::tui::state::{agent_label_check, AgentChoice};
use crossterm::event::{
    Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::{Position, Rect, Size};

#[derive(PartialEq)]
pub(in crate::tui) struct Frame {
    pub(in crate::tui) screen: Size,
    pub(in crate::tui) mini: Option<usize>,
    pub(in crate::tui) page: usize,
    pub(in crate::tui) new_chat: bool,
    pub(in crate::tui) area: Rect,
    pub(in crate::tui) start: usize,
    pub(in crate::tui) selected: usize,
    pub(in crate::tui) rows: Vec<Option<AgentChoice>>,
}

#[derive(Default)]
pub(in crate::tui) struct Pointer {
    pub(in crate::tui) frame: Option<Box<Frame>>,
    pressed: Option<Position>,
    again: Option<(Size, Option<usize>, usize)>,
}

impl Pointer {
    fn disarm(&mut self) {
        self.pressed = None;
        self.again = None;
    }

    pub(super) fn screen_changed(&mut self, size: Size) -> bool {
        if self
            .frame
            .as_ref()
            .is_some_and(|frame| frame.screen != size)
        {
            *self = Self::default();
            return true;
        }
        false
    }

    pub(in crate::tui) fn finish_frame(&mut self, previous: Option<Box<Frame>>) {
        if previous.is_some() && previous != self.frame
            || self.frame.as_deref().is_none_or(|frame| {
                self.again.is_some() && !self.armed(frame.screen, frame.mini, frame.selected)
            })
        {
            self.disarm();
        }
    }

    pub(in crate::tui) fn armed(&self, screen: Size, mini: Option<usize>, index: usize) -> bool {
        self.again == Some((screen, mini, index))
    }
}

impl Host {
    pub(super) fn agent_input_blocked(&mut self, event: &Event) -> bool {
        if matches!(event, Event::Mouse(_)) || !matches!(self.state.overlay, Overlay::Agent { .. })
        {
            return false;
        }
        let available = self.state.prompt_available();
        let Some(menu) = self.state.agent_menu.as_deref_mut() else {
            return false;
        };
        let confirm = match event {
            Event::Key(key) if available && key.kind != KeyEventKind::Release => {
                matches!(key.code, KeyCode::Enter | KeyCode::Tab)
                    || key.modifiers == KeyModifiers::CONTROL
                        && matches!(key.code, KeyCode::Char('n' | 'N'))
                        && !self.state.keymap.agent_ctrl_n_moves()
            }
            _ => false,
        };
        if confirm && !menu.painted {
            return true;
        }
        let held = menu.pointer.pressed.is_some();
        menu.pointer.disarm();
        held && confirm
    }

    pub(super) fn agent_mouse(&mut self, mouse: MouseEvent, blocked: bool) -> Option<Vec<Effect>> {
        use MouseEventKind::{Down, Moved, ScrollDown, ScrollUp, Up};
        let press = self.state.agent_menu.as_deref_mut()?.pointer.pressed.take();
        if mouse.kind == Moved && press.is_none() {
            return None;
        }
        let point = Position::new(mouse.column, mouse.row);
        let wheel = matches!(mouse.kind, ScrollUp | ScrollDown);
        let hit = self.state.current_agent_menu().and_then(|menu| {
            let frame = menu.pointer.frame.as_deref()?;
            if blocked
                || !mouse.modifiers.is_empty()
                || !self.state.view.mouse_capture
                || self.state.directory_blurred
                || self.state.terminals.focused()
                || self.active_job.is_some()
                || self.active_agent != self.state.active_agent
                || !menu.painted
                || menu.invalid
                || !frame.area.contains(point)
                || frame.mini != self.state.mini_replay
                || !matches!(self.state.overlay, Overlay::Agent { selected } if selected == frame.selected)
            {
                return None;
            }
            let offset = usize::from(point.y - frame.area.y) / 2;
            let index = frame.start + offset;
            let agent = self.state.agents.get(*menu.rows.get(index)?)?;
            let shown = frame.rows.get(offset)?;
            if !wheel {
                let fields = [
                    agent.id.as_str(),
                    agent.description.as_str(),
                    agent.model.as_str(),
                    agent.tools.as_str(),
                ];
                if shown.as_ref() != Some(agent)
                    || agent.picker_fields(&self.state.agent_labels) != Some(fields)
                {
                    return None;
                }
            }
            let again = index == frame.selected
                && menu.pointer.armed(frame.screen, frame.mini, index);
            Some((index, frame.screen, frame.mini, again))
        });
        let pointer = &mut self.state.agent_menu.as_deref_mut()?.pointer;
        let Some((index, screen, mini, again)) = hit else {
            pointer.disarm();
            return None;
        };
        match mouse.kind {
            Down(MouseButton::Left) if press.is_none() => pointer.pressed = Some(point),
            Up(MouseButton::Left) if press == Some(point) && again => {
                pointer.disarm();
                return self.apply_pointed_agent();
            }
            Up(MouseButton::Left) if press == Some(point) => {
                self.state.position_agent(index);
                self.state.agent_menu.as_deref_mut()?.pointer.again = Some((screen, mini, index));
            }
            ScrollUp | ScrollDown if press.is_none() => {
                self.state
                    .move_overlay_selection(if mouse.kind == ScrollUp { -1 } else { 1 });
            }
            _ => pointer.disarm(),
        }
        None
    }

    fn apply_pointed_agent(&mut self) -> Option<Vec<Effect>> {
        let id = self.state.pointed_agent()?.to_owned();
        // The typed command also accepts aliases for Build. A click must
        // resolve to exactly the ID printed on this row.
        if id != id.trim()
            || id != "build"
                && (id.eq_ignore_ascii_case("build") || id.eq_ignore_ascii_case("default"))
        {
            return None;
        }
        let current = self.state.agents.iter().find(|agent| agent.id == id)?;
        let public = agent_label_check(&self.runtime.loaded.paths).is_some_and(|check| {
            [
                &current.id,
                &current.description,
                &current.model,
                &current.tools,
            ]
            .into_iter()
            .all(|field| check(field))
        });
        // The same checkout, model, approval and live agent definition tests
        // used by Ctrl+N run before the ordinary selection and persistence path.
        self.state.close_overlay();
        if !public || self.checked_agent_profile(&id).is_err() {
            self.state.push_notice(
                NoticeKind::Warning,
                "Chat or agent changed. Reload the project and choose an agent again.",
            );
            return Some(Vec::new());
        }
        Some(self.state.switch_agent(&id))
    }
}
