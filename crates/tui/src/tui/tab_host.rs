//! One interactive runner owns the foreground. Switching tabs never detaches
//! or cancels that runner, starts a turn, or acknowledges a completion notice.
use super::{load_replay, Host, NoticeKind, Uuid};
use crate::tui::state::TabAction;

const STALE: &str = "That tab changed or left this workspace. Use /sessions to check saved chats.";

impl Host {
    pub(super) fn remember_tab_update(&mut self) {
        if let Ok(Some(row)) = self.runtime.repository.get_session(self.session_id) {
            if row.workspace_path == self.runtime.workspace_key {
                // Do not flag a turn completed in the foreground as unread
                // when the user returns to the tab list later.
                self.state.tabs.rename(&row);
            }
        }
    }

    pub(super) async fn tab_action(&mut self, session: Uuid, action: TabAction) {
        if let Err(message) = self.try_tab_action(session, action).await {
            self.state.push_notice(NoticeKind::Warning, message);
        }
    }

    async fn try_tab_action(
        &mut self,
        session: Uuid,
        action: TabAction,
    ) -> Result<(), &'static str> {
        if self.session_id != session
            || self.state.session_id != Some(session)
            || !self.state.overlay.is_none()
            || !self.state.tab_idle()
            || self.terminal_action.is_some()
            || self.active_job.is_some()
            || self.turn_runner.is_some()
            || self.subtask.is_some()
            || self.quitting
        {
            return Err("Only an idle chat can change tabs.");
        }
        if self.state.worker_parent.is_none() {
            self.check_workspace_owner(session).map_err(|_| STALE)?;
        } else if !self.workspace_identity_matches() {
            return Err(STALE);
        }

        // Resolve slot shortcuts before refreshing. A deleted first tab must
        // not change which conversation the user selected by number.
        let action = if let TabAction::Slot(index) = action {
            let tab = self
                .state
                .tabs
                .open
                .get(index)
                .ok_or("No tab at that number. Use /tabs to browse.")?;
            TabAction::Select(tab.id)
        } else {
            action
        };
        let repo = self.runtime.repository.clone();
        let rows = repo
            .list_sessions_for_workspace(&self.runtime.workspace_key, None)
            .map_err(|_| "Could not read saved chats. No tabs were changed.")?;
        let current = rows.iter().find(|row| row.id == session).ok_or(STALE)?;
        if current.parent_id != self.state.worker_parent
            || !self
                .state
                .tabs
                .find(session)
                .is_some_and(|tab| tab.owns(current))
        {
            return Err(STALE);
        }
        self.state.tabs.refresh(&rows, session);

        let (target, close_current) = match action {
            TabAction::Browse { query, focus } => {
                self.state.browse_tabs(query, focus);
                return Ok(());
            }
            TabAction::Select(id) => (self.state.tabs.find(id).ok_or(STALE)?.id, false),
            TabAction::Slot(_) => return Err(STALE),
            TabAction::Cycle { reverse, unread } => {
                let Some(id) = self.state.tabs.cycle(session, reverse, unread) else {
                    let text = if unread {
                        "No unread tabs."
                    } else {
                        "One open tab. Ctrl+N opens another chat."
                    };
                    self.state.push_notice(NoticeKind::Info, text);
                    return Ok(());
                };
                (id, false)
            }
            TabAction::Reopen => {
                let Some(tab) = self.state.tabs.recently_closed() else {
                    self.state
                        .push_notice(NoticeKind::Info, "No recently closed tabs.");
                    return Ok(());
                };
                (tab.id, false)
            }
            TabAction::Close(id) => {
                if self.state.tabs.find(id).is_none() {
                    return Err(STALE);
                }
                if id != session {
                    self.close_parked_tab(id);
                    return Ok(());
                }
                let Some(next) = self.state.tabs.neighbor(session) else {
                    // A terminal always needs a primary chat. Prepare a fresh
                    // one before closing the final view, preserving its draft.
                    self.new_session();
                    if self.session_id != session {
                        self.close_parked_tab(session);
                    }
                    return Ok(());
                };
                (next, true)
            }
        };
        if target == session {
            return Ok(());
        }
        let next = rows.iter().find(|row| row.id == target).ok_or(STALE)?;
        let messages = load_replay(&repo, next, self.options.mini_replay)
            .map_err(|_| "Could not reopen this chat. The current draft was kept.")?;
        if ![current, next].into_iter().all(
            |expected| matches!(repo.get_session(expected.id),Ok(Some(ref row)) if row == expected),
        ) {
            return Err(STALE);
        }
        self.activate_session(next.clone(), &messages).await;
        self.state.suppress_repeat = true;
        if close_current && self.session_id == target {
            self.close_parked_tab(session);
        }
        Ok(())
    }

    fn close_parked_tab(&mut self, id: Uuid) {
        self.state.tabs.close(id);
        self.state.suppress_repeat = true;
        self.state.push_notice(
            NoticeKind::Info,
            "Tab closed · Ctrl+X U to reopen · saved chat retained",
        );
    }
}
