//! Attach the private terminal pane to physical input and to the exact
//! displayed runner. Background events can revoke an approval, never give it.
use super::{AgentMode, Event, Host, NoticeKind, Uuid};
use crate::tui::terminal_pane::Intent;
use opencode_tools::terminal::ALLOWED_SHELL_IDS;
use ratatui::layout::Size;

impl Host {
    fn current_terminal_runner(&self) -> bool {
        !self.quitting
            && self.state.session_id == Some(self.session_id)
            && self.state.worker_parent.is_none()
            && self.state.active_agent == self.active_agent
            && self.state.mode == AgentMode::Build
            && self.runner.mode() == AgentMode::Build
            && !self.runner.is_cancelled()
            && self.runner.session_id() == self.session_id
            && self.state.displayed_model() == self.runner.config().model.id
            && self.runtime.workspace_root == self.state.workspace_root
            && self.runtime.workspace_root == self.runner.config().workspace_root
    }

    fn same_terminal_owner(&self) -> bool {
        self.current_terminal_runner() && self.state.terminals.owns(&self.runner)
    }

    fn terminal_ready(&self) -> bool {
        self.state.terminal_available()
            && !self.state.directory_blurred
            && self.state.overlay.is_none()
            && self.active_clipboard.is_none()
            && self.active_job.is_none()
            && self.terminal_action.is_none()
            && self.turn_runner.is_none()
            && self.subtask.is_none()
    }

    pub(super) fn sync_terminals(&mut self) -> bool {
        let was_visible = self.state.terminals.visible();
        if self.state.terminals.bound() {
            if !self.same_terminal_owner() {
                self.state.terminals.retire();
            } else if was_visible && !self.terminal_ready() {
                self.state.terminals.hide();
            }
        }
        self.state.terminals.poll()
            || self.state.terminals.waiting()
            || was_visible != self.state.terminals.visible()
    }

    fn terminal_warning(&mut self, message: &'static str) {
        self.state.terminals.hide();
        self.state.push_notice(NoticeKind::Warning, message);
    }

    fn clear_terminal_pointers(&mut self) {
        self.background_pointer = None;
        self.queue_pointer = None;
        self.state.latest_pointer = None;
        self.state.directory_pointer = None;
        self.state.tool_pointer = None;
        self.state.tabs.picker = None;
        self.state.tab_pointer.clear();
        self.state.selection.clear();
        self.state.scrollbar_input = None;
        self.state.close_activity();
        self.completion_pointer.invalidate();
        self.state.interrupt_leader();
        self.state.suppress_repeat = true;
    }

    pub(super) fn open_terminal(&mut self, session: Uuid, action: Option<&str>) {
        if session != self.session_id || !self.terminal_ready() {
            return;
        }
        let Some(owner) = self.local_owner() else {
            self.state.terminals.retire();
            self.terminal_warning("The active chat changed. Open the terminal again.");
            return;
        };
        if !self.current_terminal_runner()
            || (self.state.terminals.bound() && !self.state.terminals.owns(&self.runner))
        {
            self.state.terminals.retire();
            self.terminal_warning("The terminal no longer belongs to this chat.");
            return;
        }
        self.clear_terminal_pointers();
        let authorize = || {
            self.runtime.prepare_terminal_session(
                &self.runner,
                &owner,
                self.active_agent.as_deref(),
            )
        };
        if action == Some("list") && !self.state.terminals.bound() {
            // Check current policy, but retain no launch access. Choosing
            // New later repeats authorization before preparing the review.
            let result = authorize()
                .map(drop)
                .and_then(|()| self.state.terminals.first_menu(&self.runner));
            if let Err(message) = result {
                self.terminal_warning(message);
            }
            return;
        }
        let result = self.state.terminals.command(action).and_then(|new| {
            if !new {
                return Ok(());
            }
            let shell = action.filter(|name| ALLOWED_SHELL_IDS.contains(name));
            let access = authorize()?;
            self.state
                .terminals
                .propose(&self.runner, access, &self.runtime.workspace_root, shell)
        });
        if let Err(message) = result {
            self.terminal_warning(message);
        }
    }

    pub(super) fn terminal_input(&mut self, event: &Event, window: Size, mouse: bool) -> bool {
        if !self.state.terminals.private() {
            return false;
        }
        if !mouse && matches!(event, Event::Mouse(_)) {
            return true;
        }
        self.sync_terminals();
        self.state.terminals.sync_menu_keys(&self.state.keymap);
        match self.state.terminals.input(event, window) {
            Intent::Pass => return false,
            Intent::Taken => {}
            Intent::New => self.open_terminal(self.session_id, Some("new")),
            Intent::Open => {
                if !self.terminal_ready()
                    || !self.same_terminal_owner()
                    || self.local_owner().is_none()
                {
                    self.state.terminals.retire();
                    self.terminal_warning("This review expired. Open the terminal again.");
                } else if let Err(message) = self.state.terminals.launch(window) {
                    self.terminal_warning(message);
                }
            }
        }
        if self.state.terminals.waiting() {
            self.clear_terminal_pointers();
        }
        true
    }
}
