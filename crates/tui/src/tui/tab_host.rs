//! One interactive runner owns the foreground. Switching tabs never detaches
//! or cancels that runner, starts a turn, or acknowledges a completion notice.
use super::{load_replay, Host, NoticeKind, Overlay, Uuid};
use crate::tui::{
    lineage::{Picker, Row},
    state::TabAction,
};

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

const STALE_FORK: &str = "The fork or workspace changed. Your draft was kept. Reopen /lineage.";

impl Host {
    pub(super) async fn lineage_action(&mut self, session: Uuid, ticket: Option<Uuid>) {
        let result = if let Some(ticket) = ticket {
            let Overlay::Lineage(menu) = &self.state.overlay else {
                return;
            };
            if menu.owner.id != session || !menu.armed_for(ticket) {
                return;
            }
            let Overlay::Lineage(menu) = std::mem::replace(&mut self.state.overlay, Overlay::None)
            else {
                return;
            };
            self.state.suppress_repeat = true;
            self.visit_fork(&menu).await
        } else {
            if !self.state.overlay.is_none() {
                return;
            }
            self.browse_forks(session)
        };
        if let Err(message) = result {
            self.state.push_notice(NoticeKind::Warning, message);
        }
    }

    fn browse_forks(&mut self, session: Uuid) -> Result<(), &'static str> {
        use opencode_storage::fork_origin::ForkOrigin;
        let owner = self
            .check_workspace_owner(session)
            .map_err(|_| STALE_FORK)?;
        let repo = &self.runtime.repository;
        let workspace = &self.runtime.workspace_key;
        let links = repo
            .session_lineage(session, workspace)
            .map_err(|_| STALE_FORK)?
            .ok_or(STALE_FORK)?;
        let mut rows = Vec::new();
        if let Some(origin) = links.origin {
            let source = repo
                .get_session(origin.session_id)
                .map_err(|_| STALE_FORK)?
                .filter(|s| s.workspace_path == *workspace && s.parent_id.is_none())
                .ok_or(STALE_FORK)?;
            rows.push(Row {
                session: source,
                origin,
                source: true,
            });
        }
        if !links.forks.is_empty() {
            // Use one metadata query for all copies, newest first.
            let mut copies = links
                .forks
                .iter()
                .copied()
                .map(|f| (f.session_id, f))
                .collect::<std::collections::HashMap<_, _>>();
            for record in repo
                .list_sessions_for_workspace(workspace, None)
                .map_err(|_| STALE_FORK)?
            {
                if record.parent_id.is_some() {
                    continue;
                }
                if let Some(copy) = copies.remove(&record.id) {
                    rows.push(Row {
                        session: record,
                        origin: ForkOrigin {
                            session_id: session,
                            boundary: copy.boundary,
                            copied_messages: copy.copied_messages,
                        },
                        source: false,
                    });
                }
            }
            if !copies.is_empty() {
                return Err(STALE_FORK);
            }
        }
        // A concurrent move can invalidate a link between the title lookup
        // and display. Drop that snapshot before rendering private titles.
        if self.check_workspace_owner(session).as_ref() != Ok(&owner)
            || repo
                .session_lineage(session, workspace)
                .map_err(|_| STALE_FORK)?
                .as_ref()
                != Some(&links)
        {
            return Err(STALE_FORK);
        }
        self.state.overlay = Overlay::Lineage(Box::new(Picker::new(&self.state, owner, rows)));
        Ok(())
    }

    async fn visit_fork(&mut self, menu: &Picker) -> Result<(), &'static str> {
        let owner = &menu.owner;
        let target = menu.rows.get(menu.selected).ok_or(STALE_FORK)?;
        let next = &target.session;
        let copy = if target.source { owner.id } else { next.id };
        let repo = &self.runtime.repository;
        // Validate both session snapshots and the exact edge again after
        // replay. Never substitute a different row after a move or rename.
        let valid = || {
            menu.current(&self.state)
                && self.check_workspace_owner(owner.id).as_ref() == Ok(owner)
                && self
                    .state
                    .tabs
                    .find(owner.id)
                    .is_some_and(|tab| tab.owns(owner))
                && next.workspace_path == self.runtime.workspace_key
                && next.parent_id.is_none()
                && matches!(repo.get_session(next.id), Ok(Some(ref row)) if row == next)
                && matches!(
                    repo.session_fork_origin(copy, &self.runtime.workspace_key),
                    Ok(Some(link)) if link == target.origin
                )
        };
        if !valid() {
            return Err(STALE_FORK);
        }
        let messages = load_replay(repo, next, self.options.mini_replay).map_err(|_| STALE_FORK)?;
        if !valid() {
            return Err(STALE_FORK);
        }
        self.activate_session(next.clone(), &messages).await;
        self.state.suppress_repeat = true;
        Ok(())
    }
}
