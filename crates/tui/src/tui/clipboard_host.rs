//! A parsed copy effect is not authorization. Dispatch only from the same
//! physical Enter that submitted an eligible draft in the foreground chat.
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind};

use super::{Host, NoticeKind};
use crate::{
    runtime::aside::Guard,
    tui::{
        clipboard::{checked, selection::Action, Intent, DIRECT},
        state::CopyTarget,
    },
};

impl Host {
    // Another client can archive or move this chat while it is still
    // on screen. Check identity and the primary chat's archive state.
    pub(super) fn visible_copy_owner(&self, row: &super::SessionRecord) -> bool {
        if !self
            .state
            .tabs
            .find(row.id)
            .is_some_and(|tab| tab.owns(row))
        {
            return false;
        }
        let primary = row.parent_id.unwrap_or(row.id);
        self.runtime.repository.unarchived_session_owners(&[primary],false)
            .is_ok_and(|owners| matches!(owners.as_slice(), [(id,path,created)]
                if *id==primary && path==&row.workspace_path && (row.parent_id.is_some() || *created==row.created_at)))
    }

    fn clipboard_text(
        &mut self,
        key: KeyEvent,
        target: CopyTarget,
    ) -> Result<zeroize::Zeroizing<String>, &'static str> {
        let state = &mut self.state;
        let Some(intent) = state.composer.copy_intent.take() else {
            return Err(DIRECT);
        };
        if key.kind != KeyEventKind::Press
            || key.code != KeyCode::Enter
            || !key.modifiers.is_empty()
            || !intent.matches(target)
            || !state.composer.copy_origin()
            || Intent::current(state).as_ref() != Some(&intent)
        {
            return Err(DIRECT);
        }
        checked(&self.state, target, &self.copy_guard()?)
    }

    fn copy_guard(&self) -> Result<Guard, &'static str> {
        let state = &self.state;
        const STALE: &str = "Copy requires an idle, visible chat. Your draft was kept.";
        if self.quitting
            || self.active_job.is_some()
            || self.turn_runner.is_some()
            || self.subtask.is_some()
            || self.active_clipboard.is_some()
            || self.terminal_action.is_some()
            || !state.tab_idle()
            || !state.overlay.is_none()
            || !state.tabs.running.is_empty()
            || state.session_id != Some(self.session_id)
            || state.workspace_root != self.runtime.workspace_root
            || !self.workspace_identity_matches()
            || !self.live_tabs.is_empty()
        {
            return Err(STALE);
        }
        let owner = self
            .runtime
            .repository
            .get_session(self.session_id)
            .ok()
            .flatten()
            .ok_or(STALE)?;
        if owner.workspace_path != self.runtime.workspace_key
            || owner.parent_id != self.state.worker_parent
            || !self.visible_copy_owner(&owner)
        {
            return Err(STALE);
        }
        Guard::new(&self.runtime, &self.secret_store)
    }

    pub(super) async fn selection_event(
        &mut self,
        event: &Event,
        send: impl AsyncFnOnce(&str) -> std::io::Result<&'static str>,
    ) -> bool {
        match self.state.selection_action(event) {
            Action::Skip => return false,
            Action::Changed => return true,
            Action::Copy => {}
        }
        let text = self
            .copy_guard()
            .and_then(|guard| self.state.selection.checked(&self.state, &guard));
        self.state.selection.clear();
        let (kind, notice) = match text {
            Err(reason) => (NoticeKind::Warning, reason),
            Ok(text) => match send(&text).await {
                Ok(note) => (NoticeKind::Info, note),
                Err(_) => (NoticeKind::Error, "Clipboard unavailable."),
            },
        };
        self.state.push_notice(kind, notice);
        true
    }

    pub(super) async fn copy_from_key(
        &mut self,
        key: KeyEvent,
        target: CopyTarget,
        send: impl AsyncFnOnce(&str) -> std::io::Result<&'static str>,
    ) {
        match self.clipboard_text(key, target) {
            Err(reason) => self.state.push_notice(NoticeKind::Warning, reason),
            Ok(text) => match send(&text).await {
                Ok(note) => {
                    self.state.composer.clear();
                    self.state.push_notice(NoticeKind::Info, note);
                }
                Err(_) => self
                    .state
                    .push_notice(NoticeKind::Error, "Clipboard unavailable."),
            },
        }
    }
}
