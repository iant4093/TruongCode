//! A fork review is bound to one current, primary chat. Attachment data is
//! validated from stored bytes at both review and confirmation. No filesystem
//! lookup, command dispatch, permission answer or model call is involved.
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use std::sync::{Arc, Weak};

use opencode_core::{
    agent::{validate_model_attachments, UserAttachment},
    Message, MessagePart,
};
use opencode_storage::history::{ForkReview, HistoryError};
use uuid::Uuid;

use super::{Host, NoticeKind, Overlay, SessionRecord};
use crate::{
    cli::{attachments::PendingFiles, run_fork_title},
    tui::{
        editor::{self, ProtectedValues},
        find::timeline::Source,
        fork_picker::{
            prompt_text, unsafe_character, Action, Picker, Preview, Row, BUSY, INVALID, STALE,
        },
        media::safe_name,
    },
};

// A physical picker opening can offer a separate, in-place draft.
// A synthetic picker, timeline fork or interruption has no such receipt.
// Keep neither attachment bytes nor their original names in this binding.
struct Origin {
    checkout: Weak<()>,
    editor: Weak<()>,
    draft: crate::tui::state::stash::Stamp,
    review: ForkReview,
    revision: (i64, u64),
    job: u64,
    queue: Uuid,
    model: opencode_core::ModelSpec,
    provider: Weak<dyn opencode_core::Provider>,
    mini: Option<usize>,
    slash: bool,
}

#[derive(Clone)]
pub(in crate::tui) struct ReuseOrigin(Arc<Origin>);
impl PartialEq for ReuseOrigin {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for ReuseOrigin {}

impl Preview {
    fn safe_interrupted_media(&self, protected: &ProtectedValues) -> bool {
        let redactor = protected.output_redactor();
        self.reusable_media()
            && std::iter::once(self.text.as_ref())
                .chain(self.files.iter().map(String::as_str))
                .all(|value| {
                    !protected.contains_diff_value(value) && redactor.redact(value) == value
                })
    }

    fn reusable_media(&self) -> bool {
        self.before.is_some()
            && !self.files.is_empty()
            && crate::tui::fork_picker::plain_media_text(&self.text)
    }
}

fn history_error(error: HistoryError) -> &'static str {
    match error {
        HistoryError::ForkTooLarge => {
            "This chat is too large for interactive review. Use /fork N to copy through a turn."
        }
        HistoryError::StaleFork => STALE,
        _ => "Could not prepare the fork. Your current chat was kept.",
    }
}

fn stage(
    messages: Vec<Message>,
    row: &Row,
    protected: &ProtectedValues,
) -> Result<(Preview, PendingFiles), &'static str> {
    let mut preview = Preview {
        before: row.before,
        number: row.number,
        text: Arc::from(""),
        files: Vec::new(),
    };
    let Some(id) = row.before else {
        preview.text=format!(
            "Copy the full history ({} messages), including anything outside the current view. The new chat opens with an empty draft.",
            messages.len()
        ).into();
        return Ok((preview, PendingFiles::default()));
    };
    let message = messages
        .into_iter()
        .find(|message| message.id == id)
        .ok_or(STALE)?;
    preview.text = prompt_text(&message, protected)?.into();
    let mut media = Vec::new();
    for mut part in message.parts {
        if let MessagePart::Recording {
            media_type, name, ..
        } = &mut part
        {
            *name = Some(opencode_core::recording::sanitize_recording_name(
                media_type,
                name.as_deref(),
            ));
        }
        match &mut part {
            MessagePart::Text { .. } => continue,
            MessagePart::Image { name, .. }
            | MessagePart::Document { name, .. }
            | MessagePart::Recording { name, .. } => {
                *name = safe_name(name.as_deref());
                if name.as_deref().is_some_and(|label| {
                    label.chars().any(unsafe_character) || protected.contains(label)
                }) {
                    return Err(INVALID);
                }
            }
            _ => return Err(INVALID),
        }
        media.push(part);
    }
    let files = PendingFiles::from_stored_media(media)?;
    for file in files.iter() {
        let (kind, name) = match file {
            UserAttachment::Image(image) => ("Image", image.name.as_deref()),
            UserAttachment::Document(pdf) => ("PDF", pdf.name.as_deref()),
            UserAttachment::Recording(file) => (
                if file.media_type.starts_with("audio/") {
                    "Audio"
                } else {
                    "Video"
                },
                file.name.as_deref(),
            ),
        };
        let name = safe_name(name).unwrap_or_else(|| kind.to_owned());
        if protected.contains(&name) {
            return Err(INVALID);
        }
        preview.files.push(format!("{kind} · {name}"));
    }
    if preview.files.len() != row.files
        || preview.text.trim().is_empty() && preview.files.is_empty()
    {
        return Err(INVALID);
    }
    Ok((preview, files))
}

impl Host {
    pub(super) fn fork_source(&self, session: Uuid) -> Result<SessionRecord, &'static str> {
        if self.active_job.is_some() || !self.state.tab_idle() || self.state.queued().is_some() {
            return Err(BUSY);
        }
        let source = self.prompt_owner(session).ok_or(STALE)?;
        if source.mode != self.state.mode
            || self.runner.mode() != self.state.mode
            || source.model_id != self.state.model_id
            || source.model_id != self.runtime.model.id
            || self.state.active_agent != self.active_agent
            || self
                .active_agent
                .as_deref()
                .is_some_and(|name| self.runtime.custom_primary_agent(name).is_none())
        {
            return Err(STALE);
        }
        Ok(source)
    }

    fn reviewed_messages(
        &self,
        source: &SessionRecord,
    ) -> Result<(ForkReview, Vec<Message>), &'static str> {
        self.runtime
            .repository
            .review_fork(source, self.active_agent.as_deref())
            .map_err(history_error)
    }

    pub(super) fn fork_protected(&self) -> Result<ProtectedValues, &'static str> {
        let stored = self
            .secret_store
            .redaction_values(&self.runtime.workspace_root)
            .map_err(|_| "Could not check saved secrets. The chat was kept.")?;
        editor::protected_values(&self.runtime.loaded, stored)
    }

    fn reuse_destination(&self, session: Uuid, slash: bool) -> bool {
        let state = &self.state;
        let draft = &state.composer;
        state.session_id == Some(session)
            && self.session_id == session
            && state.tab_idle()
            && state.worker_parent.is_none()
            && self.active_job.is_none()
            && self.check_rewind_idle().is_ok()
            && !state.selection.active()
            && !state.directory_blurred
            && !state.history_barrier
            && !state.clipboard_barrier
            && !state.picker_barrier
            && !state.terminals.focused()
            && !state.has_files()
            && draft.plain_queue_input()
            && !draft.has_recall_draft()
            && if slash {
                draft.cursor() == 5 && draft.chars() == ['/', 'f', 'o', 'r', 'k']
            } else {
                draft.is_empty() && !draft.has_draft_edits()
            }
    }

    pub(super) fn bind_reuse_origin(&mut self, session: Uuid, slash: bool) {
        let Overlay::Fork(menu) = &self.state.overlay else {
            return;
        };
        if menu.session != session
            || menu.preview.is_some()
            || menu.interruption.is_some()
            || menu.command.as_deref() != slash.then_some("/fork")
            || !self.reuse_destination(session, slash)
        {
            return;
        }
        let Ok(revision) = self.runtime.repository.saved_search_revision() else {
            return;
        };
        let config = self.runner.config();
        let origin = ReuseOrigin(Arc::new(Origin {
            checkout: Arc::downgrade(&self.checkout_owner),
            editor: self.state.composer.projection_revision(),
            draft: self.state.stash_stamp(),
            review: menu.review.clone(),
            revision,
            job: self.job_seq,
            queue: self.state.followups.revision(),
            model: config.model.clone(),
            provider: Arc::downgrade(&config.provider),
            mini: self.state.mini_replay,
            slash,
        }));
        if let Overlay::Fork(menu) = &mut self.state.overlay {
            menu.origin = Some(origin);
        }
    }

    fn reuse_current(&self, menu: &Picker) -> bool {
        let Some(ReuseOrigin(origin)) = &menu.origin else {
            return false;
        };
        let config = self.runner.config();
        menu.interruption.is_none()
            && menu.undo.is_none()
            && menu.review == origin.review
            && menu.command.as_deref() == origin.slash.then_some("/fork")
            && self.reuse_destination(menu.session, origin.slash)
            && origin
                .checkout
                .ptr_eq(&Arc::downgrade(&self.checkout_owner))
            && origin
                .editor
                .ptr_eq(&self.state.composer.projection_revision())
            && origin.draft == self.state.stash_stamp()
            && origin.mini == self.state.mini_replay
            && origin.job == self.job_seq
            && origin.queue == self.state.followups.revision()
            && origin.model == config.model
            && origin.provider.ptr_eq(&Arc::downgrade(&config.provider))
            && self.primary_route_current()
            && self.directory_owner()
            && crate::runtime::aside::settings_current(&self.runtime.loaded)
            && self.runtime.repository.saved_search_revision().ok() == Some(origin.revision)
    }

    fn checked_reuse(&self, menu: &Picker) -> Option<(Preview, PendingFiles)> {
        if !self.reuse_current(menu) {
            return None;
        }
        let source = self.fork_source(menu.session).ok()?;
        let (preview, files) = self.stage_fork(menu, &source).ok()?;
        (menu.preview.as_ref() == Some(&preview)
            && preview.reusable_media()
            && self.reuse_current(menu))
        .then_some((preview, files))
    }

    /// The host accepts only the physical review and confirmation keys.
    /// Neither a picker effect nor a second fork confirmation can stage files.
    pub(super) fn reuse_key(&mut self, key: KeyEvent, blocked: bool) -> bool {
        let Overlay::Fork(menu) = &self.state.overlay else {
            return false;
        };
        if menu.reuse.is_none() || !self.state.prompt_available() {
            return false;
        }
        let confirm =
            key.modifiers == KeyModifiers::CONTROL && matches!(key.code, KeyCode::Char('d' | 'D'));
        let review = (key.modifiers - KeyModifiers::SHIFT).is_empty()
            && matches!(key.code, KeyCode::Char('r' | 'R'));
        if !review && !confirm {
            return false;
        }
        if blocked
            || key.kind != KeyEventKind::Press
            || menu.confirming_reuse() != confirm
            || !menu.reuse_ready()
        {
            return true;
        }
        let Some((preview, files)) = self.checked_reuse(menu) else {
            self.state.close_overlay();
            self.state.picker_barrier = true;
            self.state.push_notice(
                NoticeKind::Warning,
                "Could not verify this saved prompt. Your draft was kept.",
            );
            return true;
        };
        self.state.suppress_repeat = true;
        if confirm {
            self.state.close_overlay();
            if preview.text.is_empty() {
                // An attachment-only draft paints its file chips, not
                // the restored text footer, before the next input.
                self.state.composer.set_external_prompt("");
            } else {
                self.unsent_rewind_prompt(&preview.text);
            }
            self.state.pending_files = files;
            self.state.note_staged_files();
            self.state.picker_barrier = true;
            self.state.push_notice(
                NoticeKind::Success,
                "Saved attachments added to this draft. Nothing was sent.",
            );
        } else if let Overlay::Fork(menu) = &mut self.state.overlay {
            menu.visible = false;
            if let Some(reuse) = &mut menu.reuse {
                reuse.confirming = true;
            }
        }
        true
    }

    fn open_fork_picker(&mut self, session: Uuid, slash: bool) -> Result<(), &'static str> {
        if !self.state.workspace_idle(session) || slash && self.state.has_files() {
            return Err(BUSY);
        }
        let source = self.fork_source(session)?;
        let command = if slash {
            let current = self.state.composer.text();
            if self.state.composer.has_recall_draft()
                || self.state.composer.cursor() != self.state.composer.chars().len()
                || current.chars().any(char::is_control)
                || !current.starts_with('/')
                || current.trim_end().chars().any(char::is_whitespace)
            {
                return Err(STALE);
            }
            current
                .trim_end()
                .eq_ignore_ascii_case("/fork")
                .then_some(current)
        } else {
            None
        };
        let protected = self.fork_protected()?;
        let (review, messages) = self.reviewed_messages(&source)?;
        self.state.overlay = Overlay::Fork(Box::new(Picker::new(
            session,
            review,
            &messages,
            command,
            &self.state,
            &protected,
        )));
        Ok(())
    }

    // The prompt was selected by its original message ID. Text is only
    // an equality check against that ID, never a way to recover one.
    pub(super) fn timeline_fork_picker(
        &self,
        prompt: &Source,
    ) -> Result<Box<Picker>, &'static str> {
        self.checked_prompt_fork(prompt, 0, |_| true)
    }

    pub(super) fn checked_prompt_fork(
        &self,
        prompt: &Source,
        file_count: usize,
        current: impl FnOnce(&[Message]) -> bool,
    ) -> Result<Box<Picker>, &'static str> {
        let id = prompt.message.ok_or(STALE)?;
        let source = self.fork_source(self.session_id)?;
        let protected = self.fork_protected()?;
        let (review, messages) = self.reviewed_messages(&source)?;
        if !current(&messages) {
            return Err(STALE);
        }
        let mut selected = messages.iter().filter(|m| m.id == id);
        let row = selected.next().ok_or(STALE)?;
        let parts = match row.parts.as_slice() {
            [MessagePart::Text { text }, files @ ..]
                if text == prompt.text.as_str() && !text.is_empty() =>
            {
                files
            }
            files if file_count > 0 && prompt.text.is_empty() => files,
            _ => return Err(STALE),
        };
        if selected.next().is_some()
            || row.session_id != source.id
            || parts.len() != file_count
            || !parts.iter().all(|part| match part {
                MessagePart::Image { name, .. } | MessagePart::Document { name, .. } => {
                    &safe_name(name.as_deref()) == name
                }
                _ => false,
            })
        {
            return Err(STALE);
        }
        let mut menu = Box::new(Picker::new(
            source.id,
            review,
            &messages,
            None,
            &self.state,
            &protected,
        ));
        // Apply the same visibility and size limits as /fork. Retain
        // one exact row so this gesture cannot create a full-chat fork.
        let row = menu
            .rows
            .iter()
            .find(|r| r.before == Some(id) && r.available && r.files == file_count)
            .ok_or(STALE)?
            .clone();
        let (preview, files) = stage(messages, &row, &protected)?;
        if preview.text.as_ref() != prompt.text.as_str() || preview.files.len() != file_count {
            return Err(STALE);
        }
        if file_count > 0 {
            validate_model_attachments(&self.runner.config().model, files.iter())
                .map_err(|_| INVALID)?;
            if !preview.safe_interrupted_media(&protected) {
                return Err(INVALID);
            }
            menu.review_media(&preview);
        }
        menu.rows = vec![row].into();
        menu.matches = vec![0];
        menu.preview = Some(preview);
        Ok(menu)
    }

    pub(super) async fn confirm_timeline_fork(&mut self, mut menu: Box<Picker>, prompt: &Source) {
        let matches = prompt.message.is_some()
            && menu.session == self.session_id
            && menu.preview.as_ref().is_some_and(|p| {
                p.before == prompt.message
                    && p.text.as_ref() == prompt.text.as_str()
                    && p.files.is_empty()
            });
        let result = if matches {
            self.apply_fork_picker(&mut menu, Action::Confirm(Uuid::new_v4()))
                .await
        } else {
            Err(STALE)
        };
        if let Err(error) = result {
            self.state.push_notice(NoticeKind::Warning, error);
        }
    }

    pub(super) fn stage_fork(
        &self,
        menu: &Picker,
        source: &SessionRecord,
    ) -> Result<(Preview, PendingFiles), &'static str> {
        let row = menu.current().filter(|row| row.available).ok_or(INVALID)?;
        let protected = self.fork_protected()?;
        let (checkpoint, messages) = self.reviewed_messages(source)?;
        if checkpoint != menu.review {
            return Err(STALE);
        }
        let (preview, files) = stage(messages, row, &protected)?;
        if menu.recovering_media() && !preview.safe_interrupted_media(&protected) {
            return Err(INVALID);
        }
        validate_model_attachments(&self.runner.config().model, files.iter()).map_err(|_| {
            "This model cannot accept the saved files. Choose a compatible model first."
        })?;
        Ok((preview, files))
    }

    pub(super) async fn confirm_interrupted_media(&mut self) {
        let Overlay::Fork(menu) = &self.state.overlay else {
            return;
        };
        if !menu.recovery_ready() || self.state.directory_blurred || self.state.picker_barrier {
            return;
        }
        let mut menu = menu.clone();
        self.state.suppress_repeat = true;
        let result = self
            .apply_fork_picker(&mut menu, Action::Confirm(Uuid::new_v4()))
            .await;
        self.interrupted_prompt = None;
        if !matches!(result, Ok(true)) {
            self.state.close_overlay();
            self.state.push_notice(NoticeKind::Warning, STALE);
        }
        self.state.picker_barrier = true;
    }

    pub(super) async fn fork_picker_action(&mut self, session: Uuid, action: Action) {
        if let Action::Open { slash } = action {
            if let Err(error) = self.open_fork_picker(session, slash) {
                self.state.push_notice(NoticeKind::Warning, error);
            }
            return;
        }
        let Overlay::Fork(menu) = &mut self.state.overlay else {
            return;
        };
        if menu.recovering_media() || menu.session != session || menu.armed.take() != Some(action) {
            return;
        }
        let mut menu = menu.clone();
        match self.apply_fork_picker(&mut menu, action).await {
            Ok(true) => return,
            Ok(false) => {}
            Err(error) => menu.reset(Some(error)),
        }
        self.state.overlay = Overlay::Fork(menu);
    }

    async fn apply_fork_picker(
        &mut self,
        menu: &mut Picker,
        action: Action,
    ) -> Result<bool, &'static str> {
        let source = self.fork_source(menu.session)?;
        if menu.command.as_ref().is_some_and(|current| {
            self.state.composer.text() != *current
                || self.state.composer.cursor() != self.state.composer.chars().len()
                || self.state.composer.has_recall_draft()
                || current.is_empty() && !self.interruption_idle()
                || self.state.has_files()
        }) {
            return Err(STALE);
        }
        let (preview, files) = self.stage_fork(menu, &source)?;
        match action {
            Action::Preview(_) if menu.preview.is_none() => {
                menu.reset(None);
                if preview.reusable_media() && self.reuse_current(menu) {
                    menu.review_media(&preview);
                }
                menu.preview = Some(preview);
                return Ok(false);
            }
            Action::Confirm(_)
                if menu.undo.is_none()
                    && !menu.confirming_reuse()
                    && menu.preview.as_ref() == Some(&preview) => {}
            _ => return Err(STALE),
        }
        if menu.command.as_deref() == Some("") && !self.interruption_fork_current(menu, &files) {
            return Err(STALE);
        }
        self.check_fork_route(&source)?;
        let (fork, copied) = self
            .runtime
            .repository
            .fork_session_copy_before(&menu.review, preview.before, run_fork_title(&source.title))
            .map_err(history_error)?;
        // The normal tab transition parks any source draft, its cursor and
        // its attachments. Install the selected prompt only in the new tab.
        if !self
            .open_saved_fork(&source, fork.session, &copied, menu.command.is_some())
            .await
        {
            return Ok(true);
        }
        if preview.before.is_some() {
            if menu.recovering_media() && preview.text.is_empty() {
                // Empty prompts have no text footer. The existing picker
                // barrier waits for a fresh draft frame instead.
                self.state.composer.set_external_prompt("");
            } else if menu.command.as_deref() == Some("") {
                self.unsent_rewind_prompt(&preview.text);
            } else {
                self.state.composer.set_text(&preview.text);
            }
            self.state.pending_files = files;
            self.state.note_staged_files();
            self.state.push_notice(
                NoticeKind::Success,
                if menu.recovering_media() && preview.text.is_empty() {
                    "Fork opened. Review the restored files before sending."
                } else {
                    "Fork opened. Edit the restored prompt before sending."
                },
            );
        } else {
            self.state.push_notice(
                NoticeKind::Success,
                "Fork opened. The original chat is unchanged.",
            );
        }
        Ok(true)
    }
}
