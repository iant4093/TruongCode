//! Decode only the selected in-memory image, off the terminal event loop.
//! A fast sequence of arrow keys coalesces into the most recent selection.
use super::{Background, Host, NoticeKind, Overlay, Uuid};
use crate::tui::{
    media::{MediaAction, Preview},
    thumbnail::{self, Thumbnail},
};
use std::sync::Arc;
use tokio::sync::Semaphore;

// A discarded workspace may still be finishing its last decode.
static DECODERS: Semaphore = Semaphore::const_new(2);

impl Host {
    fn media_owner(&self, session: Uuid) -> bool {
        !self.quitting
            && self.terminal_action.is_none()
            && self.active_job.is_none()
            && self.turn_runner.is_none()
            && self.subtask.is_none()
            && self.state.tab_idle()
            && self.session_id == session
            && self.state.session_id == Some(session)
            && self.workspace_identity_matches()
            && matches!(self.runtime.repository.get_session(session),
                Ok(Some(row)) if row.workspace_path == self.runtime.workspace_key
                    && row.parent_id == self.state.worker_parent)
    }

    pub(super) fn media_action(&mut self, session: Uuid, action: MediaAction) {
        if !self.media_owner(session) {
            if self.state.session_id == Some(session) {
                self.state.push_notice(
                    NoticeKind::Warning,
                    "Wait for the current operation to finish. Attachments were kept.",
                );
            }
            return;
        }
        match action {
            MediaAction::Open { slash } => self.state.open_media(session, slash),
            MediaAction::Remove(approval)
                if self.state.worker_parent.is_none()
                    && matches!(
                        &self.state.overlay, Overlay::Media(menu) if menu.session == session
                    ) =>
            {
                self.state.remove_media(approval)
            }
            MediaAction::Preview => {}
            MediaAction::Remove(_) => return,
        }
        self.start_preview();
    }

    pub(super) fn start_preview(&mut self) {
        let Overlay::Media(menu) = &self.state.overlay else {
            return;
        };
        if !matches!(menu.preview, Preview::Pending)
            || menu.session != self.session_id
            || self.state.session_id != Some(menu.session)
            || !self.state.tab_idle()
        {
            return;
        }
        if !menu
            .item()
            .is_some_and(|row| row.mime.starts_with("image/"))
        {
            self.metadata_only();
            return;
        }
        if self.active_preview.is_some() {
            return;
        }
        let Ok(permit) = DECODERS.try_acquire() else {
            self.metadata_only();
            return;
        };
        let Some((mime, source)) = menu
            .item()
            .and_then(|item| Some((item.mime, self.state.preview_source(item)?)))
        else {
            self.metadata_only();
            return;
        };
        let (session, selection) = (menu.session, menu.selection);
        self.active_preview = Some(selection);
        let sender = self.bg_tx.clone();
        tokio::spawn(async move {
            let preview = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                thumbnail::decode(mime, &source)
            })
            .await
            .ok()
            .flatten();
            let _ = sender.send(Background::Media {
                session,
                selection,
                preview,
            });
        });
    }

    fn metadata_only(&mut self) {
        if let Overlay::Media(menu) = &mut self.state.overlay {
            menu.preview = Preview::Metadata;
        }
    }

    pub(super) fn finish_preview(
        &mut self,
        session: Uuid,
        selection: Uuid,
        preview: Option<Thumbnail>,
    ) {
        if self.active_preview != Some(selection) {
            return;
        }
        self.active_preview = None;
        if let Overlay::Media(menu) = &mut self.state.overlay {
            if menu.session == session
                && menu.selection == selection
                && self.state.session_id == Some(session)
            {
                menu.preview =
                    preview.map_or(Preview::Metadata, |image| Preview::Ready(Arc::new(image)));
            }
        }
        self.start_preview();
    }
}
