//! Decode only approved snapshots, off the terminal event loop.
//! A fast sequence of arrow keys coalesces into the most recent selection.
#[path = "media_host/pip.rs"]
mod pip;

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
static VIDEO_DECODER: Semaphore = Semaphore::const_new(1);

enum MotionSource {
    Image(blake3::Hash, Payload),
    Video(Arc<str>),
    SavedVideo(opencode_storage::session_media::VisibleRecording),
}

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

    /// Opening this confirmation never decodes or reads an attachment.
    pub(super) fn review_staged_file(&mut self, session: Uuid, index: usize, batch: Uuid) {
        if self.active_preview.is_none()
            && self.active_clipboard.is_none()
            && self.media_owner(session)
            && self.primary_route_current()
            && self.directory_owner()
            && self.directory_policy_current()
        {
            self.state.review_staged_removal(session, index, batch);
        }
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
            MediaAction::OpenDraft { epoch, batch } => {
                if !self.state.overlay.is_none()
                    || self.active_preview.is_some()
                    || self.active_clipboard.is_some()
                    || !self.primary_route_current()
                    || !self.directory_owner()
                    || !self.directory_policy_current()
                {
                    return;
                }
                self.state.open_draft_media(session, epoch, batch);
            }
            MediaAction::Remove(approval)
                if self.state.worker_parent.is_none()
                    && self.wheel_owner(session)
                    && self.directory_owner()
                    && self.directory_policy_current()
                    && matches!(
                        &self.state.overlay, Overlay::Media(menu) if menu.session == session
                    ) =>
            {
                self.state.remove_media(approval)
            }
            MediaAction::Preview => {}
            // Only a physical key with its matching composer frame can request this.
            MediaAction::Remove(_) | MediaAction::ReviewStaged { .. } => return,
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
        self.decode_media(permit, session, selection, mime, source, None);
    }

    fn decode_media(
        &self,
        permit: SemaphorePermit<'static>,
        session: Uuid,
        selection: Uuid,
        mime: &'static str,
        source: Payload,
        detail: Option<blake3::Hash>,
    ) {
        let staged = self.options.kitty_graphics
            && !self.options.mini_scrollback
            && !self.state.monochrome()
            && matches!(source, Payload::Resident(_))
            && (self
                .state
                .prompt_images
                .as_ref()
                .is_some_and(|batch| batch.pending.is_some_and(|(id, _)| id == selection))
                || matches!(&self.state.overlay,Overlay::Media(menu) if menu.session==session && menu.selection==selection && menu.item().is_some_and(|row|matches!(row.source,Source::Staged(_)))));
        let sender = self.bg_tx.clone();
        let repo = self.runtime.repository.clone();
        let parent = self.state.worker_parent;
        let workspace = self.runtime.workspace_key.clone();
        tokio::spawn(async move {
            let preview = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                let decode = |bytes: &str| match detail {
                    Some(_) => thumbnail::decode_image(mime, bytes, detail),
                    None if staged => thumbnail::decode_staged(mime, bytes),
                    None => thumbnail::decode(mime, bytes),
                };
                match source {
                    Payload::Resident(bytes) => decode(&bytes),
                    Payload::Saved(image) => {
                        let bytes = repo
                            .visible_image(&workspace, session, parent, &image)
                            .ok()??;
                        decode(&bytes)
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
                        None,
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
                None,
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

    fn motion_source(&self, item: &Item, identity: Option<blake3::Hash>) -> Option<MotionSource> {
        if let Some(identity) = identity {
            let payload = self
                .state
                .preview_source(item)
                .map(Payload::Resident)
                .or_else(|| self.state.saved_preview(item).map(Payload::Saved))?;
            return Some(MotionSource::Image(identity, payload));
        }
        let Source::Staged(index) = item.source else {
            return self
                .state
                .saved_recording(item)
                .map(MotionSource::SavedVideo);
        };
        let file = self.state.pending_files.iter().nth(index)?;
        let UserAttachment::Recording(recording) = file else {
            return None;
        };
        (matches!(item.mime, "video/mp4" | "video/quicktime")
            && recording.data.len() <= opencode_core::recording::MAX_ENCODED_RECORDING_LEN
            && *item == Item::staged(index, file))
        .then(|| MotionSource::Video(Arc::from(recording.data.as_str())))
    }

    // Validate the same connection again on delivery and every manual
    // action. During playback, probe a cheap revision at most twice per
    // second. Never load the recording from a redraw or timer.
    fn recording_current(&mut self, now: Instant, immediate: bool) -> bool {
        let Overlay::Media(menu) = &mut self.state.overlay else {
            return false;
        };
        let Some((revision, next)) = menu.recording_revision else {
            return true;
        };
        if !immediate && now < next {
            return true;
        }
        if self.runtime.repository.saved_search_revision().ok() == Some(revision) {
            menu.recording_revision = Some((revision, now + std::time::Duration::from_millis(500)));
            return true;
        }
        menu.motion = crate::tui::media::animation::Motion::Failed("Chat changed · Space retry");
        menu.recording_revision = None;
        menu.preview = Preview::Metadata;
        menu.view = Default::default();
        false
    }

    pub(super) fn advance_media(&mut self, now: Instant) -> bool {
        if self.state.pip.is_some() {
            return self.refresh_pip(now, false) || self.state.advance_animation(now);
        }
        !self.recording_current(now, false) || self.state.advance_animation(now)
    }

    fn pixel_key(&mut self, key: KeyEvent) -> bool {
        if !matches!(&self.state.overlay, Overlay::Media(menu) if menu.wants_detail(key))
            || !self.state.detail_visible()
        {
            return false;
        }
        let session = self.session_id;
        if key.kind != KeyEventKind::Press
            || self.active_preview.is_some()
            || !self.image_owner(session)
            || !self.media_owner(session)
        {
            return true;
        }
        let Overlay::Media(menu) = &mut self.state.overlay else {
            return false;
        };
        if menu.show_resident_pixels() {
            return true;
        }
        menu.detail = crate::tui::media::detail::Detail::Failed;
        let Some(item) = menu.item().cloned() else {
            return true;
        };
        let identity = menu.still_id();
        let Ok(permit) = DECODERS.try_acquire() else {
            return true;
        };
        let Some(MotionSource::Image(id, source)) = self.motion_source(&item, identity) else {
            return true;
        };
        let revision = if matches!(source, Payload::Saved(_)) {
            let Ok(revision) = self.runtime.repository.saved_search_revision() else {
                return true;
            };
            Some(revision)
        } else {
            None
        };
        let Overlay::Media(menu) = &mut self.state.overlay else {
            return false;
        };
        if let Some(ticket) = menu.request_detail(revision) {
            self.active_preview = Some(ticket);
            self.decode_media(permit, session, ticket, item.mime, source, Some(id));
        }
        true
    }

    // Only a physical key on a painted preview can request animation.
    // Neither a synthetic effect nor opening a gallery starts playback.
    pub(super) fn animation_key(&mut self, key: KeyEvent) -> bool {
        if self.pip_key(key) || self.pixel_key(key) {
            return true;
        }
        let Overlay::Media(menu) = &self.state.overlay else {
            return false;
        };
        let shift = key.modifiers == crossterm::event::KeyModifiers::SHIFT;
        let seek = shift && menu.video() && menu.view.fitted();
        let sound = key.modifiers.is_empty() && menu.video() && menu.motion.has_audio();
        let control = match key.code {
            KeyCode::Char('m') if sound => 'm',
            KeyCode::Up if sound && menu.view.fitted() => '↑',
            KeyCode::Down if sound && menu.view.fitted() => '↓',
            KeyCode::Char(c @ (' ' | ',' | '.')) if key.modifiers.is_empty() => c,
            KeyCode::Char(c @ ('0'..='9' | 'l')) if key.modifiers.is_empty() && menu.video() => c,
            KeyCode::Left if seek => '<',
            KeyCode::Right if seek => '>',
            _ => return false,
        };
        if !self.state.playable() {
            return false;
        }
        if key.kind != KeyEventKind::Press || self.active_preview.is_some() {
            return true;
        }
        let session = self.session_id;
        if !self.recording_current(Instant::now(), true)
            || !self.image_owner(session)
            || !self.media_owner(session)
        {
            return true;
        }
        let Overlay::Media(menu) = &mut self.state.overlay else {
            return false;
        };
        let identity = menu.animation_id();
        let pool = if menu.video() {
            &VIDEO_DECODER
        } else {
            &DECODERS
        };
        let Some(active) = menu.motion.control(control, Instant::now()) else {
            return true;
        };
        let request = *active;
        let selection = menu.selection;
        let Some(item) = menu.item().cloned() else {
            return true;
        };
        if item.recording.is_some() {
            let Ok(revision) = self.runtime.repository.saved_search_revision() else {
                self.finish_animation(session, selection, request, Err("Busy · Space retry"));
                return true;
            };
            menu.recording_revision = Some((revision, Instant::now()));
        }
        let Ok(permit) = pool.try_acquire() else {
            self.finish_animation(session, selection, request, Err("Busy · Space retry"));
            return true;
        };
        let Some(source) = self.motion_source(&item, identity) else {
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
                let (identity, image) = match source {
                    MotionSource::SavedVideo(proof) => {
                        let data = repo
                            .visible_recording_bytes(&workspace, session, parent, &proof)
                            .ok()
                            .flatten()
                            .ok_or("Video unavailable")?;
                        return thumbnail::animation::video::decode_bytes(item.mime, data, current);
                    }
                    MotionSource::Video(data) => {
                        return thumbnail::animation::video::decode(item.mime, &data, current)
                    }
                    MotionSource::Image(identity, payload) => (identity, payload),
                };
                let bytes = match image {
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
        if !matches!(&self.state.overlay,Overlay::Media(menu)
            if menu.session==session && menu.selection==selection
            && matches!(&menu.motion,crate::tui::media::animation::Motion::Loading(active) if **active==request))
        {
            return;
        }
        if !self.recording_current(Instant::now(), true) {
            return;
        }
        let owned = self.state.playable() && self.image_owner(session) && self.media_owner(session);
        if let Overlay::Media(menu) = &mut self.state.overlay {
            if menu.session == session && menu.selection == selection {
                let result = if owned {
                    result
                } else {
                    Err("Animation unavailable")
                };
                if menu.motion.complete(request, result, Instant::now()) && menu.video() {
                    if let Some(first) = menu.motion.frame() {
                        // Keep one poster for the existing pan/zoom geometry.
                        // No second decoder or copy of the recording is kept.
                        menu.preview = Preview::Ready(Arc::new(Thumbnail {
                            original: first.original,
                            pixels: first.pixels.clone(),
                            animation: None,
                            still: None,
                        }));
                    }
                }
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
        let current = self.state.detail_visible() && self.image_owner(session);
        if let Overlay::Media(menu) = &mut self.state.overlay {
            if menu.session == session
                && menu.selection == selection
                && self.state.session_id == Some(session)
            {
                menu.preview =
                    preview.map_or(Preview::Metadata, |image| Preview::Ready(Arc::new(image)));
            } else {
                menu.deliver_detail(selection, preview, current, || {
                    self.runtime.repository.saved_search_revision().ok()
                });
            }
        }
        self.start_preview();
    }
}
