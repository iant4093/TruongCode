//! Keyboard routes for the two local activity panels. Suggestions, history,
//! tool cards and pending decisions retain priority over these defaults.
use super::{AppState, Effect, Overlay};
use crate::tui::completions::{BuiltinCommand, SlashCommandKind};
use opencode_core::AgentMode;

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

    pub(in crate::tui) fn activity_switch_available(&self) -> bool {
        if !self.prompt_available() || self.worker_parent.is_some() {
            return false;
        }
        match &self.overlay {
            Overlay::Workers(menu) => {
                self.session_id == Some(menu.session)
                    && menu.visible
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
