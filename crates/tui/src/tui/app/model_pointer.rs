//! A pointer can select only rows painted on the model picker or its
//! reasoning page. A second gesture needs a fresh, complete review.
use super::{AppState, Effect, Host, Overlay};
use crate::tui::models::{Expansion, ModelEffort, PickerRow};
use crossterm::event::{Event, MouseButton, MouseEvent, MouseEventKind};
use opencode_core::model::ModelSpec;
use ratatui::layout::{Position, Rect, Size};

#[derive(Debug, PartialEq)]
struct Review {
    choice: PickerRow<Box<ModelEffort>, Box<Expansion>>,
    detail: bool,
    index: usize,
    mini: Option<usize>,
}

impl Review {
    fn selected(state: &AppState) -> Option<Self> {
        let Overlay::Model { selected } = state.overlay else {
            return None;
        };
        let detail = state.model_menu.effort.as_deref();
        let choice = match detail {
            Some(menu) if menu.current(state) => PickerRow::Model(Box::new(menu.clone())),
            Some(_) => return None,
            None => match state.model_pick() {
                Some(model) => PickerRow::Model(Box::new(model)),
                None => PickerRow::More(state.expansion_offer()?),
            },
        };
        Some(Self {
            index: detail.map_or(selected, |menu| menu.selected),
            detail: detail.is_some(),
            choice,
            mini: state.mini_replay,
        })
    }

    fn current(&self, state: &AppState) -> bool {
        state.view.mouse_capture && Self::selected(state).as_ref() == Some(self)
    }
}

#[derive(Debug, PartialEq)]
pub(in crate::tui) struct Frame {
    screen: Size,
    rows: Rect,
    start: usize,
    selected: Review,
    models: Vec<PickerRow<Box<ModelSpec>>>,
    complete: bool,
}

impl Frame {
    pub(in crate::tui) fn new(
        state: &AppState,
        screen: Size,
        rows: Rect,
        start: usize,
        models: Vec<PickerRow<Box<ModelSpec>>>,
        complete: bool,
    ) -> Option<Self> {
        let selected = Review::selected(state)?;
        Some(Self {
            screen,
            rows,
            start,
            selected,
            models,
            complete,
        })
    }

    fn hit(&self, state: &AppState, point: Position) -> Option<(usize, usize)> {
        if !self.rows.contains(point) || !self.selected.current(state) {
            return None;
        }
        let row = usize::from(point.y - self.rows.y);
        let index = self.start + row;
        if self.selected.detail {
            let PickerRow::Model(menu) = &self.selected.choice else {
                return None;
            };
            menu.choices.get(index)?;
            return Some((index, menu.choices.len()));
        }
        let rows = state.model_picker_entries();
        (rows.get(index)?.snapshot() == *self.models.get(row)?).then_some((index, rows.len()))
    }
}

#[derive(Debug, Default)]
pub(in crate::tui) struct Pointer {
    frame: Option<Box<Frame>>,
    pressed: Option<Position>,
    review: Option<Box<Review>>,
    second: Option<Size>,
}

impl Pointer {
    pub(in crate::tui) fn interrupt(&mut self) {
        self.pressed = None;
        self.frame = None;
        self.second = None;
    }

    pub(in crate::tui) fn reviewing(&self) -> bool {
        self.review.is_some()
    }

    pub(in crate::tui) fn waiting(&self) -> bool {
        self.review.is_some() && self.frame.is_none()
    }

    pub(in crate::tui) fn paint(&mut self, frame: Option<Frame>) {
        if frame.is_none()
            || self
                .second
                .is_some_and(|size| frame.as_ref().is_none_or(|shown| shown.screen != size))
            || self
                .frame
                .as_deref()
                .is_some_and(|old| Some(old) != frame.as_ref())
        {
            self.interrupt();
        }
        self.frame = frame.map(Box::new);
    }

    pub(in crate::tui) fn can_click_again(&self) -> bool {
        self.second.is_some()
            && self.frame.as_deref().is_some_and(|frame| {
                frame.complete && self.review.as_deref() == Some(&frame.selected)
            })
    }

    pub(super) fn take_press(&mut self, event: &Event) -> Option<Position> {
        // Enter buffered with the first click cannot approve a hidden row.
        // Discard it without losing the highlight's next deliberate click.
        let buffered = self.waiting()
            && matches!(event,Event::Key(key)
            if key.code==crossterm::event::KeyCode::Enter && key.modifiers.is_empty() && key.kind==crossterm::event::KeyEventKind::Press);
        if !buffered && !matches!(event, Event::Mouse(_)) {
            self.second = None;
        }
        self.pressed.take()
    }
}

impl AppState {
    pub(in crate::tui) fn pointer_model_ready(&self) -> bool {
        let pointer = &self.model_menu.pointer;
        self.model_menu.gateway.is_none()
            && !self.model_input_pending()
            && pointer.pressed.is_none()
            && pointer.review.as_deref().is_none_or(|review| {
                pointer.frame.as_deref().is_some_and(|frame| {
                    frame.complete && frame.selected == *review && review.current(self)
                })
            })
    }

    fn point_to_model(&mut self, index: usize, click: Option<Size>) {
        if let Some(detail) = self.model_menu.effort.as_mut() {
            detail.selected = index;
            self.model_menu.interrupt_effort();
        } else {
            self.overlay = Overlay::Model { selected: index };
            self.model_menu.invalidate();
        }
        let Some(target) = Review::selected(self) else {
            self.close_overlay();
            return;
        };
        self.model_menu.pointer.review = Some(Box::new(target));
        self.model_menu.pointer.second = click;
    }

    // Validate the owner again if the effect outlives the input handler.
    pub(super) fn take_pointer_switch(&mut self, id: &str) -> bool {
        let Some(review) = self.model_menu.pointer.review.take() else {
            return true;
        };
        let PickerRow::Model(choice) = &review.choice else {
            return false;
        };
        self.model_menu
            .pointer
            .frame
            .take()
            .is_some_and(|frame| frame.complete && frame.selected == *review)
            && !review.detail
            && choice.model.id == id
            && self.overlay.is_none()
            && self.view.mouse_capture
            && self.mini_replay == review.mini
            && choice.owner_current(self)
    }
}

impl Host {
    pub(super) fn model_mouse(
        &mut self,
        mouse: MouseEvent,
        pressed: Option<Position>,
        blocked: bool,
    ) -> Vec<Effect> {
        use MouseEventKind::{Down, Moved, ScrollDown, ScrollUp, Up};
        if self.state.model_menu.gateway.is_some() {
            return Vec::new();
        }
        if mouse.kind == Moved && pressed.is_none() {
            return Vec::new();
        }
        let point = Position::new(mouse.column, mouse.row);
        let hit = self
            .state
            .model_menu
            .pointer
            .frame
            .as_deref()
            .filter(|_| {
                !blocked
                    && mouse.modifiers.is_empty()
                    && self.state.view.mouse_capture
                    && self.active_job.is_none()
                    && self.turn_runner.is_none()
                    && self.subtask.is_none()
                    && self.model_owner(self.session_id)
                    && self
                        .runtime
                        .snapshot_manager
                        .history_matches(&self.runtime.repository)
            })
            .and_then(|frame| {
                let (index, total) = frame.hit(&self.state, point)?;
                Some((index, frame.selected.index, total, frame.screen))
            });
        let Some((index, selected, total, screen)) = hit else {
            self.state.model_menu.pointer.interrupt();
            return Vec::new();
        };
        match mouse.kind {
            Down(MouseButton::Left) if pressed.is_none() => {
                self.state.model_menu.pointer.pressed = Some(point)
            }
            Up(MouseButton::Left) if pressed == Some(point) => {
                if index == selected
                    && self.state.model_menu.pointer.second == Some(screen)
                    && self.state.pointer_model_ready()
                {
                    self.state.suppress_repeat = true;
                    return self.state.commit_model_choice();
                }
                self.state.point_to_model(index, Some(screen));
            }
            ScrollUp | ScrollDown if pressed.is_none() && total > 0 => {
                let next = if mouse.kind == ScrollUp {
                    selected.checked_sub(1).unwrap_or(total - 1)
                } else {
                    (selected + 1) % total
                };
                self.state.point_to_model(next, None);
            }
            _ => self.state.model_menu.pointer.interrupt(),
        }
        Vec::new()
    }
}
