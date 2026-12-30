//! User-operated terminals. The PTY screen is separate from the transcript,
//! so model input, chat persistence and Mini scrollback cannot capture it.
mod control;
mod input;
mod paint;
mod screen;
#[cfg(test)]
mod screen_tests;
mod session;

#[cfg(test)]
mod tests;

use crate::runtime::TerminalAccess;
use opencode_core::{agent::AgentRunner, FileTracker};
use ratatui::layout::{Position, Rect, Size as Window};
use screen::Size;
use session::{Phase, Prepared, Session};
use std::{
    fmt,
    path::Path,
    sync::{Arc, Weak},
};
use tokio::task::JoinHandle;

const LIMIT: usize = 4;

#[derive(Debug, Default, PartialEq, Eq)]
enum Mode {
    #[default]
    Hidden,
    // Only the workbench receives keyboard input. A shortcut or deliberate
    // click on the terminal hands focus back after a fresh private paint.
    Docked,
    Focused,
    Menu,
    Open,
    Close,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Intent {
    Pass,
    Taken,
    New,
    Open,
}

/// Only rows actually shown in the last complete list are selectable.
/// Layout, attachment and exit changes invalidate an in-flight click.
struct MenuFrame {
    rows: Rect,
    phases: [Option<Phase>; LIMIT],
    selected: usize,
    pressed: Option<Position>,
}

#[derive(Default)]
pub(super) struct Panel {
    owner: Option<Weak<dyn FileTracker>>,
    sessions: Vec<Session>,
    active: usize,
    selected: usize,
    menu: Option<MenuFrame>,
    menu_keys: super::keymap::TerminalMenuKeys,
    mode: Mode,
    prepared: Option<Box<Prepared>>,
    typed: usize,
    notice: Option<&'static str>,
    painted: Option<Window>,
    armed: bool,
    barrier: bool,
    phase: Option<Phase>,
    closing: Vec<JoinHandle<bool>>,
}

// Never expose the child's buffers, shell, path or approval text in Debug.
impl fmt::Debug for Panel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Panel")
            .field("mode", &self.mode)
            .field("sessions", &self.sessions.len())
            .finish_non_exhaustive()
    }
}

impl Panel {
    #[cfg(test)]
    pub(super) fn docked_fixture() -> (Self, impl Sized) {
        let (session, receiver) = Session::fixture();
        let mut panel = Self::default();
        panel.sessions.push(session);
        panel.poll();
        panel.switch(Mode::Docked);
        (panel, receiver)
    }

    pub(super) fn bound(&self) -> bool {
        self.owner.is_some()
    }

    pub(super) fn owns(&self, runner: &AgentRunner) -> bool {
        self.owner
            .as_ref()
            .is_some_and(|owner| owner.ptr_eq(&Arc::downgrade(&runner.config().file_tracker)))
    }

    pub(super) fn visible(&self) -> bool {
        self.mode != Mode::Hidden
    }

    pub(super) fn private(&self) -> bool {
        self.visible() || self.barrier
    }

    // A modal or native Mini frame also counts as a completed handoff
    // after hiding. Never strand the next prompt behind a stale barrier.
    pub(super) fn painted_chat(&mut self) {
        if !self.visible() {
            self.barrier = false;
            self.painted = None;
        }
    }

    pub(super) fn waiting(&self) -> bool {
        self.barrier
    }

    fn current(&self) -> Option<&Session> {
        self.sessions.get(if self.mode == Mode::Close {
            self.selected
        } else {
            self.active
        })
    }

    fn can_add(&self) -> bool {
        self.sessions.len() < LIMIT && self.sessions.len() + self.closing.len() < LIMIT * 2
    }

    /// A profile change invalidates the old menu's pressed row. Do not
    /// accept a replacement key until the matching hints have painted.
    pub(super) fn sync_menu_keys(&mut self, map: &super::keymap::Keymap) {
        if self.mode == Mode::Menu {
            let next = super::keymap::TerminalMenuKeys::from_map(map);
            if self.menu_keys != next {
                self.menu_keys = next;
                self.invalidate();
            }
        }
    }

    fn menu_rows(&self) -> usize {
        self.sessions.len() + usize::from(self.can_add())
    }

    fn menu_phases(&self) -> [Option<Phase>; LIMIT] {
        std::array::from_fn(|i| self.sessions.get(i).map(Session::phase))
    }

    fn invalidate(&mut self) {
        self.typed = 0;
        self.menu = None;
        self.painted = None;
        self.armed = false;
        self.barrier = true;
    }

    fn switch(&mut self, mode: Mode) {
        if let Some(session) = self.current() {
            session.blur();
        }
        // A close review targets the highlighted row. Cancelling it must
        // leave the previously focused terminal unchanged.
        if mode != Mode::Close || self.mode != Mode::Menu {
            self.selected = self.active;
        }
        self.mode = mode;
        self.prepared = None;
        self.notice = None;
        self.invalidate();
        if !self.visible() && self.sessions.is_empty() {
            self.owner = None;
        }
    }

    pub(super) fn hide(&mut self) {
        if self.visible() {
            self.switch(Mode::Hidden);
        }
    }

    fn focus(&mut self, position: usize) {
        self.switch(Mode::Focused);
        self.active = position;
    }

    fn stop(&mut self, mut session: Session) {
        if let Some(job) = session.close() {
            self.closing.push(job);
        }
    }

    fn remove(&mut self) {
        if self.mode != Mode::Close || self.current().is_none() {
            self.hide();
            return;
        }
        let session = self.sessions.remove(self.selected);
        self.stop(session);
        if self.selected < self.active {
            self.active -= 1;
        }
        self.active = self.active.min(self.sessions.len().saturating_sub(1));
        if self.sessions.is_empty() {
            self.hide();
        } else {
            self.switch(Mode::Menu);
        }
    }

    pub(super) fn retire(&mut self) {
        self.hide();
        self.owner = None;
        self.active = 0;
        while let Some(session) = self.sessions.pop() {
            self.stop(session);
        }
    }

    pub(super) async fn shutdown(&mut self) -> bool {
        self.retire();
        let mut clean = true;
        for job in self.closing.drain(..) {
            clean &= matches!(job.await, Ok(true));
        }
        clean
    }

    /// Consume dirty bits on the UI thread. A shell can attach or exit
    /// between a paint and the very next input. Such a change disarms any
    /// outstanding input receipt, even in the absence of a tick.
    pub(super) fn poll(&mut self) -> bool {
        self.closing.retain(|job| !job.is_finished());
        let mut dirty = false;
        for (i, session) in self.sessions.iter_mut().enumerate() {
            if session.changed() && (i == self.active || self.mode == Mode::Menu) {
                dirty = true;
            }
        }
        let phase = self.current().map(Session::phase);
        let changed_menu = self.menu.as_ref().is_some_and(|menu| {
            menu.phases != self.menu_phases() || usize::from(menu.rows.height) != self.menu_rows()
        });
        if self.phase != phase || changed_menu {
            self.phase = phase;
            if self.visible() {
                self.invalidate();
                dirty = true;
            }
        }
        dirty && self.visible()
    }

    /// The list belongs to this runner even with no attached terminals.
    /// The normal hide path releases the weak binding on dismissal.
    pub(super) fn first_menu(&mut self, runner: &AgentRunner) -> Result<(), &'static str> {
        if self.private() || self.bound() || !self.sessions.is_empty() || !self.can_add() {
            return Err("Wait for terminal cleanup before opening the list.");
        }
        self.owner = Some(Arc::downgrade(&runner.config().file_tracker));
        self.active = 0;
        self.switch(Mode::Menu);
        Ok(())
    }

    pub(super) fn propose(
        &mut self,
        runner: &AgentRunner,
        access: TerminalAccess,
        root: &Path,
        shell: Option<&str>,
    ) -> Result<(), &'static str> {
        if !self.can_add() {
            return Err("Close a terminal and wait for it to finish before starting another.");
        }
        if self.bound() && !self.owns(runner) {
            self.retire();
            return Err("The active chat changed. Open the terminal again.");
        }
        let prepared = Prepared::prepare(access, root, shell)?;
        self.switch(Mode::Open);
        self.owner = Some(Arc::downgrade(&runner.config().file_tracker));
        self.prepared = Some(Box::new(prepared));
        Ok(())
    }

    /// Only the event loop can call this in response to a physical Enter.
    /// The worker revalidates the approval at actual PTY launch and attach.
    pub(super) fn launch(&mut self, window: Window) -> Result<(), &'static str> {
        if self.mode != Mode::Open
            || self.typed != self.word().len()
            || self.painted != Some(window)
            || !self.armed
            || self.barrier
        {
            self.hide();
            return Err("Review the terminal again.");
        }
        let result = match (
            self.prepared.take(),
            Size::fit(paint::body(Rect::new(0, 0, window.width, window.height))),
        ) {
            (Some(prepared), Some(size)) => prepared.start(size),
            _ => Err("The terminal window changed. Open it again."),
        };
        match result {
            Ok(session) => {
                self.sessions.push(session);
                self.focus(self.sessions.len() - 1);
                Ok(())
            }
            Err(error) => {
                self.hide();
                Err(error)
            }
        }
    }
}
