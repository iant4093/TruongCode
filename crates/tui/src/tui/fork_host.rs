//! A fork review is bound to one current, primary chat. Attachment data is
//! validated from stored bytes at both review and confirmation. No filesystem
//! lookup, command dispatch, permission answer or model call is involved.
use std::sync::Arc;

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
            self.state.mini_replay,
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
        let id = prompt.message.ok_or(STALE)?;
        let source = self.fork_source(self.session_id)?;
        let protected = self.fork_protected()?;
        let (review, messages) = self.reviewed_messages(&source)?;
        let mut selected = messages.iter().filter(|m| m.id == id);
        let row = selected.next().ok_or(STALE)?;
        if selected.next().is_some()
            || row.session_id != source.id
            || !matches!(row.parts.as_slice(),[MessagePart::Text{text}] if text==prompt.text.as_str())
        {
            return Err(STALE);
        }
        let mut menu = Box::new(Picker::new(
            source.id,
            review,
            &messages,
            None,
            self.state.mini_replay,
            &protected,
        ));
        // Apply the same visibility and size limits as /fork. Retain
        // one exact row so this gesture cannot create a full-chat fork.
        let row = menu
            .rows
            .iter()
            .find(|r| r.before == Some(id) && r.available && r.files == 0)
            .ok_or(STALE)?
            .clone();
        let (preview, _) = stage(messages, &row, &protected)?;
        if preview.text.as_ref() != prompt.text.as_str() || !preview.files.is_empty() {
            return Err(STALE);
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
        validate_model_attachments(&self.runner.config().model, files.iter()).map_err(|_| {
            "This model cannot accept the saved files. Choose a compatible model first."
        })?;
        Ok((preview, files))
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
        if menu.session != session || menu.armed.take() != Some(action) {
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
                menu.preview = Some(preview);
                return Ok(false);
            }
            Action::Confirm(_)
                if menu.undo.is_none() && menu.preview.as_ref() == Some(&preview) => {}
            _ => return Err(STALE),
        }
        let (fork, copied) = self
            .runtime
            .repository
            .fork_session_copy_before(&menu.review, preview.before, run_fork_title(&source.title))
            .map_err(history_error)?;
        self.state.remember_fork(&fork.session, &copied);
        if menu.command.is_some() {
            self.state.composer.clear();
        }
        // The normal tab transition parks any source draft, its cursor and
        // its attachments. Install the selected prompt only in the new tab.
        self.runtime.announce_session(&fork.session);
        self.activate_session(fork.session, &copied).await;
        if preview.before.is_some() {
            if menu.command.as_deref() == Some("") {
                self.unsent_rewind_prompt(&preview.text);
            } else {
                self.state.composer.set_text(&preview.text);
            }
            self.state.pending_files = files;
            self.state.note_staged_files();
            self.state.push_notice(
                NoticeKind::Success,
                "Fork opened. Edit the restored prompt before sending.",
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
