//! The prompt can own the keyboard while one already admitted movie stays
//! on the private screen. Move the actual viewer, including its audio lease.
//! Neither a clone nor an item name is proof of a playable recording.
use super::{
    animation::Motion, AppState, Item, MediaViewer, Overlay, Preview, Source, TranscriptEntry,
};
use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEventKind};
use ratatui::layout::{Position, Rect, Size};
use std::{
    fmt,
    path::PathBuf,
    time::{Duration, Instant},
};

pub(in crate::tui) const CHECK: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::tui) enum Control {
    Move,
    Play,
    Expand,
    Close,
}

impl Control {
    pub(in crate::tui) const ALL: [Self; 4] = [Self::Play, Self::Expand, Self::Move, Self::Close];

    // The normal prompt uses plain function keys. A user binding still
    // has priority over a temporary movie control.
    pub(in crate::tui) fn key(self, state: &AppState) -> Option<KeyEvent> {
        let code = KeyCode::F(match self {
            Self::Move => 4,
            Self::Play => 5,
            Self::Expand => 6,
            Self::Close => 7,
        });
        [
            KeyModifiers::SHIFT,
            KeyModifiers::SHIFT | KeyModifiers::CONTROL,
        ]
        .into_iter()
        .map(|mods| KeyEvent::new(code, mods))
        .find(|key| state.keymap.unassigned(*key))
    }

    pub(in crate::tui) fn label(self, state: &AppState, playing: bool) -> String {
        let action = match self {
            Self::Move => "Move",
            Self::Play if playing => "Pause",
            Self::Play => "Play",
            Self::Expand => "Full",
            Self::Close => "Close",
        };
        let Some(KeyEvent {
            code: KeyCode::F(n),
            modifiers,
            ..
        }) = self.key(state)
        else {
            return action.into();
        };
        let prefix = if modifiers.contains(KeyModifiers::CONTROL) {
            "Ctrl+⇧"
        } else {
            "Shift"
        };
        format!("{prefix}+F{n} {action}")
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::tui) enum Action {
    Button(Control),
    Seek(u8),
    Loop,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::tui) struct Paint {
    pub(in crate::tui) area: Rect,
    pub(in crate::tui) playing: bool,
    pub(in crate::tui) buttons: [Rect; 4],
    pub(in crate::tui) track: Rect,
    pub(in crate::tui) repeat: Rect,
}

impl Paint {
    fn action(self, at: Position) -> Option<Action> {
        if self.track.contains(at) {
            let step = (at.x - self.track.x) * 10 / self.track.width;
            return Some(Action::Seek(step as u8));
        }
        if self.repeat.contains(at) {
            return Some(Action::Loop);
        }
        self.buttons
            .into_iter()
            .position(|hit| hit.contains(at))
            .map(|index| Action::Button(Control::ALL[index]))
    }
}

pub(in crate::tui) enum Pointer {
    Outside,
    Consume,
    Activate(Action),
}

struct Press {
    frame: Paint,
    start: Position,
    dragging: bool,
}

pub(in crate::tui) struct Player {
    pub(in crate::tui) viewer: MediaViewer,
    pub(in crate::tui) screen: Size,
    pub(in crate::tui) painted: Option<Paint>,
    press: Option<Press>,
    pub(in crate::tui) left: bool,
    pub(in crate::tui) revision: (i64, u64),
    pub(in crate::tui) check_at: Instant,
    entries: usize,
    root: PathBuf,
    mode: opencode_core::AgentMode,
    model: String,
    agent: Option<String>,
    mini: Option<usize>,
}

impl fmt::Debug for Player {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Player").finish_non_exhaustive()
    }
}

fn item_current(state: &AppState, viewer: &MediaViewer) -> bool {
    if !viewer.video()
        || !matches!(viewer.preview, Preview::Ready(_))
        || !matches!(viewer.motion, Motion::Loaded { .. })
        || viewer.opened_epoch != state.transcript_epoch
        || viewer.staged_batch != state.pending_files.batch_id()
        || state.session_id != Some(viewer.session)
    {
        return false;
    }
    let Some(item) = viewer.item() else {
        return false;
    };
    match item.source {
        Source::Staged(index) => state
            .pending_files
            .iter()
            .nth(index)
            .is_some_and(|file| item == &Item::staged(index, file)),
        Source::User(index) => {
            matches!(
                state.transcript.get(index),
                Some(TranscriptEntry::User { text }) if text == &format!("[video: {}]", item.name)
            ) && state
                .media_history
                .items
                .get(&index)
                .is_some_and(|sent| &sent.item == item)
        }
        Source::Tool(..) => false,
    }
}

impl Player {
    pub(in crate::tui) fn bind(&mut self, frame: Paint) {
        if self.painted != Some(frame) {
            self.press = None;
        }
        self.painted = Some(frame);
    }

    // One press and release on the same fully painted label. The title
    // alone can be dragged across the transcript to switch docking sides.
    pub(in crate::tui) fn pointer(&mut self, event: &Event, capture: bool) -> Pointer {
        use MouseEventKind::{Down, Drag, Up};
        let prior = self.press.take();
        let Event::Mouse(mouse) = event else {
            return Pointer::Outside;
        };
        let Some(frame) = self.painted else {
            return Pointer::Consume;
        };
        let at = Position::new(mouse.column, mouse.row);
        let inside = frame.area.contains(at);
        if !inside && prior.is_none() {
            return Pointer::Outside;
        }
        if !capture || frame.track.is_empty() || !mouse.modifiers.is_empty() {
            return Pointer::Consume;
        }
        let left = MouseButton::Left;
        if mouse.kind == Down(left) && inside && prior.is_none() {
            self.press = Some(Press {
                frame,
                start: at,
                dragging: false,
            });
        } else if let Some(mut press) = prior.filter(|press| press.frame == frame) {
            if press.start.y == frame.area.y {
                if mouse.kind == Drag(left) {
                    press.dragging = true;
                    self.press = Some(press);
                } else if mouse.kind == Up(left)
                    && press.dragging
                    && at.y >= frame.area.y
                    && at.y < frame.area.bottom()
                    && at.x < self.screen.width
                    && (at.x < self.screen.width / 2) != self.left
                {
                    return Pointer::Activate(Action::Button(Control::Move));
                }
            } else if mouse.kind == Up(left) && press.start == at {
                if let Some(action) = frame.action(at) {
                    return Pointer::Activate(action);
                }
            }
        }
        Pointer::Consume
    }

    pub(in crate::tui) fn current(&self, state: &AppState) -> bool {
        state.overlay.is_none()
            && state.pip_allowed()
            && self.entries == state.transcript.len()
            && self.root == state.workspace_root
            && self.mode == state.mode
            && self.model == state.model_id
            && self.agent == state.active_agent
            && self.mini == state.mini_replay
            && item_current(state, &self.viewer)
    }
}

impl AppState {
    pub(in crate::tui) fn pip_allowed(&self) -> bool {
        self.tab_idle()
            && self.worker_parent.is_none()
            && self.stream_assistant.is_none()
            && self.tabs.running.is_empty()
            && !self.terminals.visible()
            && !self.selection.active()
            && !self.debug.panel
            && !self.quit_armed
            && !self.composer.rejected_setup
            && !self.mini_shell_review
            && !self.leader_pending()
            && (self.view.mouse_capture
                || Control::ALL
                    .into_iter()
                    .all(|action| action.key(self).is_some()))
    }

    pub(in crate::tui) fn dock_movie(&mut self, revision: (i64, u64), now: Instant) {
        if !self.playable() || !self.pip_allowed() || self.pip.is_some() {
            return;
        }
        let Overlay::Media(menu) = &self.overlay else {
            return;
        };
        let Some(frame) = menu.frame.filter(|frame| frame.dock) else {
            return;
        };
        if !item_current(self, menu) {
            return;
        }
        let Overlay::Media(mut viewer) = std::mem::replace(&mut self.overlay, Overlay::None) else {
            return;
        };
        // invalidate_frame() would forcibly mute the active output.
        viewer.frame = None;
        viewer.view.painted = None;
        viewer.pointer.clear();
        self.close_overlay();
        self.pip = Some(Box::new(Player {
            screen: frame.screen,
            viewer,
            painted: None,
            press: None,
            left: false,
            revision,
            check_at: now + CHECK,
            entries: self.transcript.len(),
            root: self.workspace_root.clone(),
            mode: self.mode,
            model: self.model_id.clone(),
            agent: self.active_agent.clone(),
            mini: self.mini_replay,
        }));
        self.suppress_repeat = true;
        self.picker_barrier = true;
    }

    pub(in crate::tui) fn close_pip(&mut self) -> bool {
        if let Some(mut player) = self.pip.take() {
            player.viewer.motion.pause();
            return true;
        }
        false
    }

    pub(in crate::tui) fn check_pip(&mut self, size: Size) -> bool {
        self.pip
            .as_ref()
            .is_some_and(|p| p.screen != size || !p.current(self))
            && self.close_pip()
    }

    pub(in crate::tui) fn pip_control(&mut self, action: Action, now: Instant, physical: bool) {
        let Some(player) = self.pip.as_mut() else {
            return;
        };
        if player.painted.take().is_none() {
            return;
        }
        match action {
            Action::Button(Control::Move) => player.left = !player.left,
            Action::Button(Control::Play) if physical => {
                player.viewer.motion.control(' ', now);
            }
            Action::Button(Control::Play) => player.viewer.motion.pointer_control(' ', now),
            Action::Loop => player.viewer.motion.pointer_control('l', now),
            Action::Seek(step) => {
                if let Some(key) = char::from_digit(u32::from(step), 10) {
                    player.viewer.motion.pointer_control(key, now);
                }
            }
            Action::Button(Control::Expand) => {
                if let Some(player) = self.pip.take() {
                    self.overlay = Overlay::Media(player.viewer);
                }
            }
            Action::Button(Control::Close) => {
                self.close_pip();
            }
        }
        self.suppress_repeat = true;
    }
}
