//! Decode only approved snapshots, off the terminal event loop.
//! A fast sequence of arrow keys coalesces into the most recent selection.
use super::{Background, Host, NoticeKind, Overlay, Uuid};
use crate::tui::{
    media::{Item, MediaAction, Preview, Source},
    render,
    thumbnail::{self, session::SessionImages, PromptImages, Thumbnail},
};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind};
use opencode_core::agent::UserAttachment;
use ratatui::layout::Rect;
use std::{sync::Arc, time::Instant};
use tokio::sync::{Semaphore, SemaphorePermit};

// A discarded workspace may still be finishing its last decode.
static DECODERS: Semaphore = Semaphore::const_new(2);

enum Payload {
    Resident(Arc<str>),
    Saved(opencode_storage::session_media::VisibleImage),
}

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

    pub(super) fn open_clicked_image(&mut self, source: Source, image: Arc<Thumbnail>) {
        let session = self.session_id;
        if self.active_preview.is_some()
            || self.active_clipboard.is_some()
            || !self.live_tabs.is_empty()
            || !self.state.selectable_chat()
            || !self.image_owner(session)
            || !self.media_owner(session)
            || !self.directory_owner()
            || !self.directory_policy_current()
        {
            return;
        }
        if let Source::Staged(index) = source {
            if !self.primary_route_current()
                || !self
                    .state
                    .staged_thumbnail(index)
                    .is_some_and(|ready| Arc::ptr_eq(ready, &image))
            {
                return;
            }
        }
        // Reuse the exact decoded pixels. No file, attachment, history
        // lookup or asynchronous selection may replace the clicked item.
        self.state
            .open_media_at(session, false, Some((source, image)));
    }

    /// Same approval boundary as keyboard navigation. A card with an
    /// admitted staged thumbnail can open it without decoding again.
    pub(super) fn open_media_card(&mut self, index: usize) {
        if !self.state.media_visible() || !self.media_owner(self.session_id) {
            return;
        }
        let Overlay::Media(menu) = &self.state.overlay else {
            return;
        };
        if menu.panel.is_some()
            || menu.removing()
            || index == menu.selected
            || index >= menu.rows.len()
        {
            return;
        }
        let cached = crate::tui::media::strip::cached(&self.state, menu, index).cloned();
        if let Overlay::Media(menu) = &mut self.state.overlay {
            menu.select(index);
            if let Some(image) = cached {
                menu.preview = Preview::Ready(image);
            }
        }
        self.start_preview();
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
        let Some((mime, source)) = menu.item().and_then(|item| {
            let payload = self
                .state
                .preview_source(item)
                .map(Payload::Resident)
                .or_else(|| self.state.saved_preview(item).map(Payload::Saved))?;
            Some((item.mime, payload))
        }) else {
            self.metadata_only();
            return;
        };
        let (session, selection) = (menu.session, menu.selection);
        self.active_preview = Some(selection);
        self.decode_media(permit, session, selection, mime, source);
    }

    fn decode_media(
        &self,
        permit: SemaphorePermit<'static>,
        session: Uuid,
        selection: Uuid,
        mime: &'static str,
        source: Payload,
    ) {
        let sender = self.bg_tx.clone();
        let repo = self.runtime.repository.clone();
        let parent = self.state.worker_parent;
        let workspace = self.runtime.workspace_key.clone();
        tokio::spawn(async move {
            let preview = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                match source {
                    Payload::Resident(bytes) => thumbnail::decode(mime, &bytes),
                    Payload::Saved(image) => {
                        let bytes = repo
                            .visible_image(&workspace, session, parent, &image)
                            .ok()??;
                        thumbnail::decode(mime, &bytes)
                    }
                }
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

    /// Only an exact live runner can display previews. This path never
    /// resolves names or queries storage during a redraw.
    fn image_owner(&self, session: Uuid) -> bool {
        self.state.session_id == Some(session)
            && !self.quitting
            && self.terminal_action.is_none()
            && self.active_job.is_none()
            && self.turn_runner.is_none()
            && self.subtask.is_none()
            && self.session_id == session
            && self.state.session_id == Some(session)
            && self.runner.config().session_id == session
            && self.runner.config().workspace_root == self.runtime.workspace_root
            && self.state.workspace_root == self.runtime.workspace_root
    }

    fn prompt_image_owner(&self, session: Uuid) -> bool {
        self.state.can_preview_images() && self.image_owner(session)
    }

    pub(super) fn prepare_session_images(&mut self) {
        if !self.state.can_show_session_images() || !self.image_owner(self.session_id) {
            self.state.session_images = None;
            return;
        }
        let mut cache = self
            .state
            .session_images
            .take()
            .filter(|cache| cache.current(&self.state))
            .unwrap_or_else(|| SessionImages::new(&self.state, self.session_id));
        cache.visible.clear();
        self.state.session_images = Some(cache);
    }

    /// The painted transcript, never a path or a transcript-wide scan,
    /// determines which snapshots are eligible for background decoding.
    pub(super) fn request_session_image(&mut self) {
        let Some(mut cache) = self.state.session_images.take() else {
            return;
        };
        if !cache.current(&self.state) || !self.image_owner(self.session_id) {
            return;
        }
        cache.retain(&self.state);
        if !cache.visible.is_empty() {
            if let Ok(permit) = DECODERS.try_acquire() {
                if let Some((selection, mime, source)) = cache.next(&self.state) {
                    self.decode_media(
                        permit,
                        self.session_id,
                        selection,
                        mime,
                        Payload::Resident(source),
                    );
                }
            }
        }
        self.state.session_images = Some(cache);
    }

    /// Called only for dirty alternate-screen frames. Each completion wakes
    /// the normal event loop to admit at most one more decode for this draft.
    pub(super) fn sync_prompt_images(&mut self, area: Rect) {
        if !self.prompt_image_owner(self.session_id) {
            self.state.prompt_images = None;
            return;
        }
        if self
            .state
            .prompt_images
            .as_ref()
            .is_some_and(|batch| !batch.matches(&self.state))
        {
            self.state.prompt_images = None;
        }
        let count = self.state.pending_files.iter().len();
        if self
            .state
            .prompt_images
            .as_ref()
            .is_some_and(|batch| batch.pending.is_some() || batch.next >= count)
            || !render::fits_prompt_images(&self.state, area)
        {
            return;
        }

        let mut batch = self
            .state
            .prompt_images
            .take()
            .unwrap_or_else(|| PromptImages::new(&self.state, self.session_id));
        let mut request = None;
        for (index, file) in self.state.pending_files.iter().enumerate().skip(batch.next) {
            batch.next = index + 1;
            if !matches!(file, UserAttachment::Image(_)) {
                continue;
            }
            let item = Item::staged(index, file);
            let Ok(permit) = DECODERS.try_acquire() else {
                // A busy decoder is never a reason to block the editor.
                batch.next = index;
                break;
            };
            let Some(source) = self.state.preview_source(&item) else {
                continue;
            };
            let selection = Uuid::new_v4();
            batch.pending = Some((selection, index));
            request = Some((permit, selection, item.mime, source));
            break;
        }
        self.state.prompt_images = Some(batch);
        if let Some((permit, selection, mime, source)) = request {
            self.decode_media(
                permit,
                self.session_id,
                selection,
                mime,
                Payload::Resident(source),
            );
        }
    }

    fn finish_prompt_image(&mut self, session: Uuid, selection: Uuid, preview: Option<Thumbnail>) {
        let Some(batch) = &self.state.prompt_images else {
            return;
        };
        let Some((ticket, index)) = batch.pending else {
            return;
        };
        if ticket != selection {
            return;
        }
        if !self.prompt_image_owner(session) || !batch.matches(&self.state) {
            self.state.prompt_images = None;
            return;
        }
        if let Some(batch) = &mut self.state.prompt_images {
            batch.pending = None;
            if let Some(image) = preview {
                batch.ready.push((index, Arc::new(image)));
            }
        }
    }

    // Only a physical key on a painted preview can request animation.
    // Neither a synthetic effect nor opening a gallery starts playback.
    pub(super) fn animation_key(&mut self, key: KeyEvent) -> bool {
        let KeyCode::Char(control @ (' ' | ',' | '.')) = key.code else {
            return false;
        };
        if !key.modifiers.is_empty() || !self.state.playable() {
            return false;
        }
        if key.kind != KeyEventKind::Press || self.active_preview.is_some() {
            return true;
        }
        let session = self.session_id;
        if !self.image_owner(session) || !self.media_owner(session) {
            return true;
        }
        let Overlay::Media(menu) = &mut self.state.overlay else {
            return false;
        };
        let Some(identity) = menu.animation_id() else {
            return false;
        };
        let Some(active) = menu.motion.control(control, Instant::now()) else {
            return true;
        };
        let request = *active;
        let selection = menu.selection;
        let Some(item) = menu.item().cloned() else {
            return true;
        };
        let Ok(permit) = DECODERS.try_acquire() else {
            self.finish_animation(session, selection, request, Err("Busy · Space retry"));
            return true;
        };
        let Some(source) = self
            .state
            .preview_source(&item)
            .map(Payload::Resident)
            .or_else(|| self.state.saved_preview(&item).map(Payload::Saved))
        else {
            self.finish_animation(session, selection, request, Err("Animation unavailable"));
            return true;
        };
        let current = Arc::downgrade(&active);
        let sender = self.bg_tx.clone();
        let repo = self.runtime.repository.clone();
        let parent = self.state.worker_parent;
        let workspace = self.runtime.workspace_key.clone();
        tokio::spawn(async move {
            let result = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                let current = || current.strong_count() != 0;
                if !current() {
                    return Err("Animation unavailable");
                }
                let bytes = match source {
                    Payload::Resident(data) => data,
                    Payload::Saved(saved) => repo
                        .visible_image(&workspace, session, parent, &saved)
                        .ok()
                        .flatten()
                        .map(Arc::from)
                        .ok_or("Animation unavailable")?,
                };
                thumbnail::animation::decode(item.mime, &bytes, identity, current)
            })
            .await
            .unwrap_or(Err("Animation unavailable"));
            let _ = sender.send(Background::Animation {
                session,
                selection,
                request,
                result,
            });
        });
        true
    }

    pub(super) fn finish_animation(
        &mut self,
        session: Uuid,
        selection: Uuid,
        request: Uuid,
        result: thumbnail::animation::Decoded,
    ) {
        let owned = self.state.playable() && self.image_owner(session) && self.media_owner(session);
        if let Overlay::Media(menu) = &mut self.state.overlay {
            if menu.session == session && menu.selection == selection {
                let result = if owned {
                    result
                } else {
                    Err("Animation unavailable")
                };
                menu.motion.complete(request, result, Instant::now());
            }
        }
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
        if self
            .state
            .session_images
            .as_ref()
            .is_some_and(|cache| cache.pending(selection))
        {
            if let Some(mut cache) = self.state.session_images.take() {
                if cache.current(&self.state) && self.image_owner(session) {
                    cache.finish(&self.state, selection, preview);
                    self.state.session_images = Some(cache);
                }
            }
            return;
        }
        if self.active_preview != Some(selection) {
            self.finish_prompt_image(session, selection, preview);
            return;
        }
        self.active_preview = None;
        if !matches!(&self.state.overlay,Overlay::Media(menu) if menu.session==self.session_id) {
            return;
        }
        if !self.media_owner(self.session_id) {
            self.metadata_only();
            return;
        }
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
