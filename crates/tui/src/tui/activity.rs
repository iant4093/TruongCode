//! Keyboard and pointer routes for the two local activity panels. Suggestions, history,
//! tool cards and pending decisions retain priority over these defaults.
use super::{AppState, Effect, Overlay};
use crate::tui::completions::{BuiltinCommand, SlashCommandKind};
use opencode_core::AgentMode;
use uuid::Uuid;

#[derive(Clone, PartialEq)]
enum ShellIds {
    Running(Vec<String>),
    Results(Vec<Uuid>),
}

impl ShellIds {
    fn count(&self) -> usize {
        match self {
            Self::Running(ids) => ids.len(),
            Self::Results(ids) => ids.len(),
        }
    }

    fn eligible(&self, state: &AppState) -> bool {
        state.can_show_shells()
            && (matches!(self, Self::Running(_)) || (!state.busy && !state.directory_blurred))
    }
}

/// Opaque registrations only. A replacement shell with the same count
/// cannot inherit a mouse press from the previous list.
#[derive(Clone)]
pub(super) struct ShellActivity {
    session: Uuid,
    workspace: std::path::PathBuf,
    turn: Option<u64>,
    epoch: u64,
    ids: ShellIds,
    stamp: Uuid,
}

impl std::fmt::Debug for ShellActivity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShellActivity").finish_non_exhaustive()
    }
}

impl ShellActivity {
    fn current(&self, state: &AppState) -> bool {
        state.session_id == Some(self.session)
            && state.workspace_root == self.workspace
            && state.shell_turn == self.turn
            && state.transcript_epoch == self.epoch
            && self.ids.eligible(state)
    }
}

impl AppState {
    fn native_activity(&self, command: BuiltinCommand) -> bool {
        self.commands
            .iter()
            .any(|c| c.kind == SlashCommandKind::Builtin(command))
    }

    pub(in crate::tui) fn jobs_available(&self) -> bool {
        self.prompt_available()
            && self.worker_parent.is_none()
            && self.mode == AgentMode::Build
            && if self.busy {
                self.shell_turn.is_some() && self.active_agent.is_none() && !self.turn_finished_seen
            } else {
                self.shell_turn.is_none()
            }
    }

    pub(in crate::tui) fn down_opens_activity(&self) -> bool {
        self.session_id.is_some()
            && self.worker_parent.is_none()
            && self.prompt_available()
            && self.overlay.is_none()
            && self.composer.is_empty()
            && self.composer.history_pos.is_none()
            && self.composer.selection().is_none()
            && self.tool_count() == 0
            && self.selected_tool.is_none()
            && !self.has_files()
            && self.queued().is_none()
            && self.current_editor().is_none()
            && self.native_activity(BuiltinCommand::Workers)
    }

    pub(in crate::tui) fn open_activity(&mut self) -> Vec<Effect> {
        let effects = self.request_workers(false);
        if let Overlay::Workers(menu) = &mut self.overlay {
            menu.prefer_busy = self.active_agent.is_none();
        }
        effects
    }

    pub(in crate::tui) fn activity_has_jobs(&self) -> bool {
        self.native_activity(BuiltinCommand::Jobs) && self.jobs_available()
    }

    pub(in crate::tui) fn can_show_shells(&self) -> bool {
        self.offers_latest()
            && self.activity_has_jobs()
            && self.active_agent.is_none()
            && !self.cancelling
            && !self.view.hide_tool_details
            && !self.quiet_mini()
    }

    pub(in crate::tui) fn update_shell_activity(&mut self, ids: Vec<String>) -> bool {
        self.show_shells(ShellIds::Running(ids))
    }

    pub(in crate::tui) fn update_shell_results(&mut self, notices: Vec<Uuid>) -> bool {
        self.show_shells(ShellIds::Results(notices))
    }

    fn show_shells(&mut self, ids: ShellIds) -> bool {
        let Some(session) = self
            .session_id
            .filter(|_| ids.count() > 0 && ids.eligible(self))
        else {
            return self.shell_activity.take().is_some();
        };
        if self
            .shell_activity
            .as_ref()
            .is_some_and(|previous| previous.ids == ids && previous.current(self))
        {
            return false;
        }
        self.shell_activity = Some(ShellActivity {
            session,
            workspace: self.workspace_root.clone(),
            turn: self.shell_turn,
            epoch: self.transcript_epoch,
            stamp: Uuid::new_v4(),
            ids,
        });
        true
    }

    pub(in crate::tui) fn visible_shells(&self) -> Option<(Uuid, usize)> {
        self.shell_activity
            .as_ref()
            .filter(|scope| scope.current(self))
            .map(|scope| (scope.stamp, scope.ids.count()))
    }

    pub(in crate::tui) fn running_shells(&self) -> Option<(Uuid, usize)> {
        match &self.shell_activity.as_ref()?.ids {
            ShellIds::Running(_) => self.visible_shells(),
            ShellIds::Results(_) => None,
        }
    }

    pub(in crate::tui) fn shell_results(&self) -> Option<usize> {
        match &self.shell_activity.as_ref()?.ids {
            ShellIds::Results(_) => self.visible_shells().map(|(_, count)| count),
            ShellIds::Running(_) => None,
        }
    }

    pub(in crate::tui) fn worker_link(&self) -> bool {
        self.native_activity(BuiltinCommand::Workers)
            && self.offers_latest()
            && self.active_agent.is_none()
    }

    pub(in crate::tui) fn activity_switch_available(&self) -> bool {
        if !self.prompt_available() || self.worker_parent.is_some() {
            return false;
        }
        match &self.overlay {
            Overlay::Workers(menu) => {
                self.session_id == Some(menu.session)
                    && menu.visible
                    && !menu.filtering()
                    && menu.confirm.is_none()
                    && menu.pending.is_none()
                    && menu.details.is_none()
                    && self.activity_has_jobs()
            }
            Overlay::Jobs(menu) => {
                self.session_id == Some(menu.session)
                    && menu.screen.is_some()
                    && menu.confirm.is_none()
                    && menu.pending.is_none()
                    && menu.output.is_none()
                    && self.native_activity(BuiltinCommand::Workers)
            }
            _ => false,
        }
    }

    pub(in crate::tui) fn activity_tab(&self) -> Option<BuiltinCommand> {
        if !self.view.mouse_capture
            || self.directory_blurred
            || self.selection.active()
            || self.quit_armed
            || self.leader_pending()
            || !self.activity_switch_available()
        {
            return None;
        }
        match &self.overlay {
            Overlay::Workers(_) => Some(BuiltinCommand::Jobs),
            Overlay::Jobs(menu) if menu.focused => Some(BuiltinCommand::Workers),
            _ => None,
        }
    }

    pub(in crate::tui) fn activity_terminal_available(&self) -> bool {
        !self.directory_blurred
            && !self.selection.active()
            && !self.quit_armed
            && !self.leader_pending()
            && !self.view.hide_tool_details
            && !self.quiet_mini()
            && self.shell_turn.is_none()
            && self.terminal_available()
            && self.terminal_command_present()
            && self.activity_switch_available()
            && match &self.overlay {
                Overlay::Workers(_) => true,
                Overlay::Jobs(menu) => menu.focused && menu.turn.is_none(),
                _ => false,
            }
    }

    pub(in crate::tui) fn activity_terminal_ready(&self) -> bool {
        self.activity_terminal_available()
            && match &self.overlay {
                Overlay::Workers(menu) => menu.terminal_screen.is_some(),
                Overlay::Jobs(menu) => menu.screen.is_some(),
                _ => false,
            }
    }

    /// The smaller Jobs list can fit where the two-tab switch cannot.
    /// Bind the terminal affordance to the list actually on screen.
    pub(in crate::tui) fn terminal_link_owner(&self) -> Option<BuiltinCommand> {
        if !self.view.mouse_capture || !self.activity_terminal_ready() {
            return None;
        }
        match &self.overlay {
            Overlay::Workers(_) => Some(BuiltinCommand::Workers),
            Overlay::Jobs(_) => Some(BuiltinCommand::Jobs),
            _ => None,
        }
    }

    pub(in crate::tui) fn select_activity_terminal(&mut self) -> Vec<Effect> {
        use crate::tui::terminal_commands::{Control, Request};
        if !self.activity_terminal_ready() {
            return Vec::new();
        }
        self.close_overlay();
        self.request_terminal(Request::Control(Control::List))
    }

    pub(in crate::tui) fn switch_activity(&mut self) -> Vec<Effect> {
        let shells = matches!(self.overlay, Overlay::Workers(_));
        self.close_overlay();
        if shells {
            self.request_jobs(false)
        } else {
            self.request_workers(false)
        }
    }
}
