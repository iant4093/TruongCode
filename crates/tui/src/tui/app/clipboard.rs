//! Only an explicit composer action can start a local clipboard read.
//! No draft or session data crosses into the platform worker.
use super::excerpt_host;
use super::{Background, Event, Host, NoticeKind, SessionRecord, Uuid};
use crate::{
    cli::attachments::ClipboardImage,
    tui::{clipboard::image::Paste, editor},
};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEventKind};
use std::future::Future;
use std::sync::Arc;
use zeroize::Zeroizing;

pub(super) fn paste_key(key: KeyEvent) -> bool {
    key.kind == KeyEventKind::Press
        && key.modifiers == KeyModifiers::CONTROL
        && matches!(key.code, KeyCode::Char('v' | 'V'))
}

pub(super) struct Active {
    id: Uuid,
    owner: SessionRecord,
    model: String,
    agent: Option<String>,
    job: u64,
    // None means native paste. A dedicated image request can never carry text.
    slash: Option<bool>,
    draft: Zeroizing<String>,
    cursor: usize,
    attachment_right: usize,
    selection: Option<std::ops::Range<usize>>,
    epoch: u64,
    batch: Uuid,
    provider: Arc<dyn opencode_core::Provider>,
    runtime: Arc<()>,
    abort: tokio::task::AbortHandle,
}

impl Drop for Active {
    fn drop(&mut self) {
        self.abort.abort();
    }
}

impl Host {
    pub(super) fn start_clipboard<F, T>(&mut self, session: Uuid, slash: bool, read: F)
    where
        F: FnOnce(usize) -> T + Send + 'static,
        T: Future<Output = Result<ClipboardImage, &'static str>> + Send,
    {
        self.read_clipboard(session, Some(slash), move |limit| async move {
            read(limit?).await.map(Paste::Image)
        });
    }

    fn clipboard_owner(&self, session: Uuid) -> Option<SessionRecord> {
        let row = self.check_workspace_owner(session).ok()?;
        (self.visible_copy_owner(&row) && self.foreground_owner_matches(&row)).then_some(row)
    }

    pub(super) fn read_clipboard<F, T>(&mut self, session: Uuid, slash: Option<bool>, read: F)
    where
        F: FnOnce(Result<usize, &'static str>) -> T + Send + 'static,
        T: Future<Output = Result<Paste, &'static str>> + Send,
    {
        if self.active_clipboard.is_some()
            || self.state.composer.rejected_setup
            || self.state.composer.has_recall_draft()
        {
            return;
        }
        let Some(owner) = self.clipboard_owner(session) else {
            return;
        };
        let draft = Zeroizing::new(self.state.composer.text());
        if self.state.discard_inline_credentials()
            || (slash == Some(true)
                && (draft.as_str() != "/paste-image" || self.state.direct_command_id().is_none()))
        {
            return;
        }
        // A text-only model can still accept a plain-text paste. Never
        // turn unsupported image data into text or a file reference.
        let limit = self.state.clipboard_image_limit();
        if let (Some(_), Err(message)) = (slash, limit) {
            self.state.push_notice(NoticeKind::Warning, message);
            return;
        }
        let id = Uuid::new_v4();
        let sender = self.bg_tx.clone();
        let task = tokio::spawn(async move {
            let content = read(limit).await;
            let _ = sender.send(Background::Clipboard { id, content });
        });
        self.active_clipboard = Some(Active {
            id,
            owner,
            model: self.state.displayed_model().to_owned(),
            agent: self.state.active_agent.clone(),
            job: self.job_seq,
            slash,
            draft,
            cursor: self.state.composer.cursor(),
            attachment_right: self.state.composer.attachment_right(),
            selection: self.state.composer.selection(),
            epoch: self.state.transcript_epoch,
            batch: self.state.pending_files.batch_id(),
            provider: self.runner.config().provider.clone(),
            runtime: self.checkout_owner.clone(),
            abort: task.abort_handle(),
        });
        self.state.push_notice(
            NoticeKind::Info,
            if slash.is_some() {
                "Reading clipboard image… Esc cancels."
            } else {
                "Reading clipboard… Esc cancels."
            },
        );
    }

    /// Never send a partial draft when Enter races the worker. Other edits
    /// cancel the attachment and continue through their normal input path.
    pub(super) fn interrupt_clipboard(&mut self, event: &Event) -> bool {
        let Some(pending) = &self.active_clipboard else {
            return false;
        };
        let native = pending.slash.is_none();
        let consume = match event {
            Event::Key(key) if key.kind != KeyEventKind::Release => {
                matches!(key.code, KeyCode::Enter | KeyCode::Esc) || paste_key(*key)
            }
            Event::Paste(_) | Event::FocusLost => false,
            Event::Mouse(mouse) if matches!(mouse.kind, MouseEventKind::Down(_)) => false,
            _ => return false,
        };
        self.active_clipboard = None;
        self.state.clipboard_barrier |= native;
        // Never eat a key belonging to a later question, secret or other modal.
        if !self.state.tab_idle() || !self.state.overlay.is_none() {
            return false;
        }
        self.state.push_notice(
            NoticeKind::Info,
            "Clipboard read cancelled. Your draft was kept.",
        );
        if consume {
            self.state.suppress_repeat = true;
        }
        consume
    }

    pub(super) fn finish_clipboard(&mut self, id: Uuid, content: Result<Paste, &'static str>) {
        let Some(pending) = self.active_clipboard.take_if(|pending| pending.id == id) else {
            return;
        };
        self.state.clipboard_barrier |=
            pending.slash.is_none() && self.session_id == pending.owner.id;
        if self.job_seq != pending.job
            || pending.epoch != self.state.transcript_epoch
            || pending.batch != self.state.pending_files.batch_id()
            || pending.cursor != self.state.composer.cursor()
            || pending.attachment_right != self.state.composer.attachment_right()
            || pending.selection != self.state.composer.selection()
            || !Arc::ptr_eq(&pending.runtime, &self.checkout_owner)
            || !Arc::ptr_eq(&pending.provider, &self.runner.config().provider)
            || self.state.active_agent != pending.agent
            || self.state.displayed_model() != pending.model
            || self.state.composer.rejected_setup
            || self.state.composer.has_recall_draft()
            || !pending
                .draft
                .chars()
                .eq(self.state.composer.chars().iter().copied())
            || self.clipboard_owner(pending.owner.id).as_ref() != Some(&pending.owner)
        {
            return;
        }
        let staged = content.and_then(|content| {
            let image = match content {
                Paste::Text(text) if pending.slash.is_none() => {
                    self.paste_native_text(&text)?;
                    return Ok(None);
                }
                Paste::Styled(text) if pending.slash.is_none() => {
                    if self.state.formatted_command(&text) {
                        return Err("Paste the command as plain text. Draft unchanged.");
                    }
                    self.paste_native_text(&text)?;
                    return Ok(None);
                }
                Paste::Text(_) | Paste::Styled(_) => {
                    return Err("Expected an image. Draft unchanged.")
                }
                Paste::Image(image) => image,
            };
            self.state.clipboard_image_limit()?;
            let model = self
                .state
                .catalog_models
                .iter()
                .find(|candidate| candidate.id == pending.model)
                .ok_or("Choose a known model before pasting an image.")?;
            let files = self
                .state
                .pending_files
                .iter()
                .chain(std::iter::once(image.attachment()));
            opencode_core::agent::validate_model_attachments(model, files)
                .map_err(|_| "Clipboard image exceeds this model’s attachment limits.")?;
            self.state
                .pending_files
                .append_clipboard_image(image)
                .map(Some)
        });
        match staged {
            Ok(None) => {}
            Ok(Some(())) => {
                self.state.staged_append(
                    pending.owner.id,
                    pending.batch,
                    pending.slash == Some(true),
                );
                self.state.push_notice(
                    NoticeKind::Info,
                    "Clipboard image staged. Use /media to review or /detach to remove.",
                );
            }
            Err(message) => self.state.push_notice(NoticeKind::Warning, message),
        }
    }

    fn paste_native_text(&mut self, text: &str) -> Result<(), &'static str> {
        const PRIVATE: &str = "Clipboard text may be sensitive. Draft unchanged.";
        let composer = &self.state.composer;
        let cursor = composer.cursor();
        let selection = composer.selection().unwrap_or(cursor..cursor);
        let draft = Zeroizing::new(
            composer.chars()[..selection.start]
                .iter()
                .copied()
                .chain(text.chars())
                .chain(composer.chars()[selection.end..].iter().copied())
                .collect::<String>(),
        );
        // Check the resulting draft too. A value or command may straddle
        // the cursor or the two edges of a replaced selection.
        let protected = excerpt_host::reference_protection(&self.runtime, &self.secret_store)
            .map_err(|_| PRIVATE)?;
        let redactor = protected.output_redactor();
        if crate::tui::credentials::reserved(&draft)
            || draft.lines().any(editor::sensitive_line)
            || protected.contains_diff_value(&draft)
            || (redactor.is_active() && redactor.redact(&draft) != draft.as_str())
        {
            return Err(PRIVATE);
        }
        let directory = self.state.accepts_directory_paste()
            && draft
                .split_whitespace()
                .next()
                .is_some_and(|verb| verb.eq_ignore_ascii_case("/cd"));
        let command = !directory && draft.trim_start().starts_with(['/', '!']);
        self.state.handle_paste_from(text, false);
        if command || !directory && text.trim_start().starts_with(['/', '!']) {
            self.state.composer.mark_clipboard_command();
        }
        if command {
            self.state.push_notice(
                NoticeKind::Info,
                "Clipboard command kept as text. Add a prompt before it to send.",
            );
        }
        Ok(())
    }
}
