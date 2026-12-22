//! Explicit terminal gestures only. Copying a directory additionally
//! requires a separate physical confirmation of its complete local path.
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind};

use super::{Host, NoticeKind};
use crate::{
    runtime::aside::Guard,
    tui::{
        clipboard::{checked, selection::Action, DirectoryCopy, Intent, DIRECT},
        state::{CopyTarget, Overlay},
        workspace::DirectoryId,
    },
};
use uuid::Uuid;
use zeroize::Zeroizing;

const UNAVAILABLE: &str = "Folder unavailable or changed. Nothing copied.";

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

    fn clipboard_intent(
        &mut self,
        key: KeyEvent,
        target: CopyTarget,
    ) -> Result<Box<Intent>, &'static str> {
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
        Ok(intent)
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
        let intent = self.clipboard_intent(key, target);
        if target == CopyTarget::Directory {
            let result = match intent {
                Ok(intent) => self.review_directory_copy(intent).await,
                Err(reason) => Err(reason),
            };
            if let Err(reason) = result {
                self.state.push_notice(NoticeKind::Warning, reason);
            }
            return;
        }
        match intent.and_then(|_| checked(&self.state, target, &self.copy_guard()?)) {
            Err(reason) => self.state.push_notice(NoticeKind::Warning, reason),
            Ok(text) => self.send_copy(&text, send).await,
        }
    }

    /// Only the final native spelling can reach the clipboard. The location
    /// can change outside this terminal, so obtain fresh guarded metadata
    /// both when opening the review and after the confirming key.
    async fn clipboard_directory(&self) -> Result<(Zeroizing<String>, DirectoryId), &'static str> {
        if !self.state.overlay.is_none()
            || self.active_clipboard.is_some()
            || self.state.has_files()
            || !self.live_tabs.is_empty()
            || !self.state.tabs.running.is_empty()
            || !self.directory_owner()
        {
            return Err(UNAVAILABLE);
        }
        let (listing, _) = self.guarded_directory().await.ok_or(UNAVAILABLE)?;
        let (path, id) = listing.copy_path().ok_or(UNAVAILABLE)?;
        let guard = self.copy_guard()?;
        if !guard.safe(path)
            || !guard.safe(&opencode_core::normalize_path(std::path::Path::new(path)))
            || !self.directory_policy_current()
            || !self.directory_owner()
            || !self.still_here(&listing)
        {
            return Err(UNAVAILABLE);
        }
        Ok((Zeroizing::new(path.to_owned()), id))
    }

    async fn review_directory_copy(&mut self, intent: Box<Intent>) -> Result<(), &'static str> {
        let (path, identity) = self.clipboard_directory().await?;
        if Intent::current(&self.state).as_ref() != Some(&intent)
            || !self.state.composer.copy_origin()
        {
            return Err(DIRECT);
        }
        self.state.composer.copy_intent = Some(intent.clone());
        let review = DirectoryCopy::new(&self.state, intent, path, identity);
        self.state.overlay = Overlay::DirectoryCopy(Box::new(review));
        self.state.suppress_repeat = true;
        Ok(())
    }

    pub(super) async fn confirm_directory_copy(
        &mut self,
        key: KeyEvent,
        ticket: Uuid,
        send: impl AsyncFnOnce(&str) -> std::io::Result<&'static str>,
    ) {
        if !matches!(&self.state.overlay,Overlay::DirectoryCopy(menu) if menu.ticket==Some(ticket))
        {
            return;
        }
        let Overlay::DirectoryCopy(menu) =
            std::mem::replace(&mut self.state.overlay, Overlay::None)
        else {
            return;
        };
        self.state.reset_interrupt();
        self.state.suppress_repeat = true;
        if !DirectoryCopy::confirms(key) || !menu.current(&self.state) {
            return;
        }
        let current = self.clipboard_directory().await;
        if !menu.current(&self.state) {
            return;
        }
        self.state.composer.copy_intent = None;
        if !current.is_ok_and(|(path, identity)| identity == menu.identity && path == menu.path) {
            self.state.push_notice(NoticeKind::Warning, UNAVAILABLE);
            return;
        }
        self.send_copy(&menu.path, send).await;
    }

    async fn send_copy(
        &mut self,
        text: &str,
        send: impl AsyncFnOnce(&str) -> std::io::Result<&'static str>,
    ) {
        match send(text).await {
            Ok(note) => {
                self.state.composer.clear();
                self.state.push_notice(NoticeKind::Info, note);
            }
            Err(_) => self
                .state
                .push_notice(NoticeKind::Error, "Clipboard unavailable."),
        }
    }
}
