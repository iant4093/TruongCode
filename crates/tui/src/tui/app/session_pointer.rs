//! A mouse visit must never switch providers, repair a missing agent,
//! resolve an ambiguous ID or trigger another session-manager action.
use super::{load_replay, Guard, Host, Overlay, SessionRecord, Uuid};

impl Host {
    fn manager_row(&self, id: Uuid) -> Option<&SessionRecord> {
        let Overlay::Sessions {
            sessions,
            action,
            error: None,
            ..
        } = &self.state.overlay
        else {
            return None;
        };
        if !action.is_browse()
            || self.state.local_scope.is_some()
            || self.state.saved_search.is_some()
        {
            return None;
        }
        sessions.iter().find(|row| row.id == id)
    }

    pub(super) fn checked_manager_row(
        &self,
        id: Uuid,
        owner: &SessionRecord,
        guard: &Guard,
    ) -> Option<()> {
        let row = self.manager_row(id)?;
        let repo = &self.runtime.repository;
        if self.manager_row(self.session_id)? != owner
            || self.active_agent.is_some()
            || !self.state.tabs.accepts_chat(row)
            || !self.idle_tab_target(row)
            || self.state.session_is_archived(id)
            || !guard.safe(&row.title)
            || repo.get_session(id).ok()?.as_ref() != Some(row)
        {
            return None;
        }
        let current = repo.unarchived_session_owners(&[id], false).ok()?;
        let [(key, path, created)] = current.as_slice() else {
            return None;
        };
        (*key == id && path == &row.workspace_path && *created == row.created_at).then_some(())
    }

    pub(super) fn visit_manager_row(&mut self, id: Uuid, revision: (i64, u64)) {
        if id == self.session_id {
            self.state.close_overlay();
            return;
        }
        let Some(row) = self.manager_row(id).cloned() else {
            return;
        };
        let Ok(messages) = load_replay(&self.runtime.repository, &row, self.options.mini_replay)
        else {
            return;
        };
        // Reject even an automatic first title or an unrelated storage
        // revision. Only this exact, reviewed row may adopt the replay.
        if self.picker_revision(id, false) != Some(revision) {
            return;
        }
        self.state.close_overlay();
        self.remember_tab_update();
        self.cancel_active_work();
        self.restore_variant();
        self.adopt_primary_chat(&row, &messages, None);
        self.protect_tab_titles();
    }
}
