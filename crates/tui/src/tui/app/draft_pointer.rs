//! Pointer gestures retain row identities and geometry only. Typed input
//! remains the sole route to save, delete or confirm a marked copy.
use super::{AppState, Effect, Host, Overlay};
use crate::tui::{
    state::stash::{saved::Mode, Stamp},
    tabs::Identity,
};
use crossterm::event::{Event, KeyCode, KeyEventKind, MouseButton, MouseEvent, MouseEventKind};
use ratatui::{
    layout::{Position, Rect, Size},
    text::Line,
};
use uuid::Uuid;

#[derive(Clone, PartialEq)]
struct Selection {
    tab: Identity,
    draft: Stamp,
    mini: Option<usize>,
    screen: Size,
    saved: bool,
    index: usize,
    id: Uuid,
}

impl Selection {
    fn current(state: &AppState, screen: Size) -> Option<Self> {
        if !state.view.mouse_capture
            || !state.tab_idle()
            || !state.prompt_available()
            || !state.stash_available()
            || state.draft_picker_blurred()
            || state.directory_blurred
            || state.terminals.focused()
        {
            return None;
        }
        let session = state.session_id?;
        let (saved, index) = match &state.overlay {
            Overlay::Stash {
                selected,
                deleting: false,
            } => (false, *selected),
            Overlay::SavedDrafts(panel)
                if panel.session == session
                    && panel.mode == Mode::List
                    && panel.pending.is_none() =>
            {
                (true, panel.selected)
            }
            _ => return None,
        };
        Some(Self {
            tab: state.tabs.find(session)?.identity(),
            draft: state.stash_stamp(),
            mini: state.mini_replay,
            screen,
            saved,
            index,
            id: state.draft_point(index, "")?.0,
        })
    }
}

#[derive(PartialEq)]
struct Row {
    index: usize,
    id: Uuid,
    complete: bool,
}

#[derive(PartialEq)]
pub(in crate::tui) struct Frame {
    owner: Selection,
    inner: Rect,
    rows: Rect,
    targets: Vec<Row>,
}

impl Frame {
    pub(in crate::tui) fn capture(
        state: &AppState,
        screen: Size,
        inner: Rect,
        indices: &[usize],
        lines: &[Line<'_>],
    ) -> Option<Box<Self>> {
        if indices.is_empty() || inner.width < 38 {
            return None;
        }
        let owner = Selection::current(state, screen)?;
        let header = usize::from(state.draft_filter_active());
        let height = u16::try_from(indices.len()).ok()?;
        if height + header as u16 > inner.height || !indices.contains(&owner.index) {
            return None;
        }
        let rows = Rect::new(inner.x, inner.y + header as u16, inner.width, height);
        let mut targets = Vec::with_capacity(indices.len());
        for (offset, &index) in indices.iter().enumerate() {
            let line = lines.get(header + offset)?;
            if line.width() > usize::from(inner.width) {
                return None;
            }
            let (id, complete) = state.draft_point(index, &line.to_string())?;
            targets.push(Row {
                index,
                id,
                complete,
            });
        }
        Some(Box::new(Self {
            owner,
            inner,
            rows,
            targets,
        }))
    }

    fn hit(&self, point: Position, state: &AppState) -> Option<&Row> {
        if !self.rows.contains(point) {
            return None;
        }
        let row = self.targets.get(usize::from(point.y - self.rows.y))?;
        (state.draft_point(row.index, "")?.0 == row.id).then_some(row)
    }
}

#[derive(Default)]
pub(in crate::tui) struct Pointer {
    frame: Option<Box<Frame>>,
    pressed: Option<Position>,
    again: Option<Selection>,
}

impl Pointer {
    pub(in crate::tui) fn paint(&mut self, frame: Option<Box<Frame>>) {
        if frame.is_none() || self.frame.is_some() && self.frame != frame {
            *self = Self::default();
        }
        if self
            .again
            .as_ref()
            .is_some_and(|target| frame.as_ref().is_none_or(|shown| target != &shown.owner))
        {
            self.again = None;
        }
        self.frame = frame;
    }
}

impl Host {
    pub(super) fn draft_input_blocked(&mut self, event: &Event) -> bool {
        if matches!(event, Event::Mouse(_)) {
            return false;
        }
        let ready = self.state.prompt_available()
            && matches!(
                self.state.overlay,
                Overlay::Stash { .. } | Overlay::SavedDrafts(_)
            );
        let pointer = self.state.draft_pointer();
        let held = pointer.pressed.is_some();
        let waiting = pointer.frame.is_none() && pointer.again.is_some();
        let confirm = matches!(event,Event::Key(key) if key.kind!=KeyEventKind::Release && matches!(key.code,KeyCode::Enter|KeyCode::Tab));
        if !(waiting && confirm) {
            *pointer = Pointer::default();
        }
        ready && (waiting || held) && confirm
    }

    pub(super) fn draft_mouse(&mut self, mouse: MouseEvent, blocked: bool) -> Vec<Effect> {
        use MouseEventKind::{Down, Moved, ScrollDown, ScrollUp, Up};
        let pointer = self.state.draft_pointer();
        if mouse.kind == Moved && pointer.pressed.is_none() {
            return vec![];
        }
        let Pointer {
            frame,
            pressed,
            again,
        } = std::mem::take(pointer);
        let Some(frame) = frame else { return vec![] };
        let screen = frame.owner.screen;
        let point = Position::new(mouse.column, mouse.row);
        if blocked
            || !mouse.modifiers.is_empty()
            || !frame.inner.contains(point)
            || !self.state.draft_frame_ready(screen)
            || Selection::current(&self.state, screen).as_ref() != Some(&frame.owner)
            || self.active_job.is_some()
            || self.turn_runner.is_some()
            || self.subtask.is_some()
            || self.active_clipboard.is_some()
            || self.active_excerpt.is_some()
        {
            return vec![];
        }
        if matches!(mouse.kind, ScrollUp | ScrollDown) && pressed.is_none() {
            self.state
                .move_overlay_selection(if mouse.kind == ScrollUp { -1 } else { 1 });
            if let Overlay::Stash {
                selected,
                deleting: false,
            } = self.state.overlay
            {
                self.state.page_stash(selected);
            }
            return vec![];
        }
        let Some(row) = frame.hit(point, &self.state) else {
            return vec![];
        };
        match mouse.kind {
            Down(MouseButton::Left) if pressed.is_none() => {
                *self.state.draft_pointer() = Pointer {
                    frame: Some(frame),
                    pressed: Some(point),
                    again,
                };
            }
            Up(MouseButton::Left) if pressed == Some(point) => {
                let id = frame.owner.tab.id;
                if !self.primary_route_current()
                    || !self
                        .runtime
                        .repository
                        .try_primary_chat_pair(id, self.active_agent.as_deref(), id)
                        .is_ok_and(|pair| {
                            pair.is_some_and(|(row, _)| {
                                self.state.tabs.find(id).is_some_and(|tab| tab.owns(&row))
                            })
                        })
                {
                    return vec![];
                }
                self.state.suppress_repeat = true;
                if row.index == frame.owner.index && again.as_ref() == Some(&frame.owner) {
                    if self.state.restore_blocked().is_some()
                        || !self.state.composer.plain_queue_input()
                    {
                        return vec![];
                    }
                    if let Overlay::SavedDrafts(panel) = &mut self.state.overlay {
                        if row.complete || panel.marked() {
                            return panel.choose(self.state.transcript_epoch);
                        }
                    } else if row.complete && self.state.pointer_restorable(row.index) {
                        return self.state.accept_overlay_selection();
                    }
                    return vec![];
                }
                if let Overlay::SavedDrafts(panel) = &mut self.state.overlay {
                    panel.selected = row.index;
                    panel.disarm();
                } else {
                    self.state.page_stash(row.index);
                }
                let target = Selection::current(&self.state, screen);
                self.state.draft_pointer().again = target;
            }
            _ => {}
        }
        vec![]
    }
}
