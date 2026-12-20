//! Only an explicit composer action can start a local clipboard read.
//! No draft or session data crosses into the platform worker.
use super::{Background, Event, Host, NoticeKind, SessionRecord, Uuid};
use crate::cli::attachments::ClipboardImage;
use crossterm::event::{KeyCode, KeyEventKind, MouseEventKind};
use std::future::Future;
use zeroize::Zeroizing;

pub(super) struct Active {
    id: Uuid,
    owner: SessionRecord,
    model: String,
    agent: Option<String>,
    job: u64,
    slash: bool,
    draft: Zeroizing<String>,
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
        if self.active_clipboard.is_some()
            || self.state.composer.rejected_setup
            || self.state.composer.has_recall_draft()
        {
            return;
        }
        let Ok(owner) = self.check_workspace_owner(session) else {
            return;
        };
        let draft = Zeroizing::new(self.state.composer.text());
        if self.state.discard_inline_credentials()
            || (slash && (draft.trim() != "/paste-image" || draft.contains(['\r', '\n'])))
        {
            return;
        }
        let limit = match self.state.clipboard_image_limit() {
            Ok(limit) => limit,
            Err(message) => {
                self.state.push_notice(NoticeKind::Warning, message);
                return;
            }
        };
        let id = Uuid::new_v4();
        let sender = self.bg_tx.clone();
        let task = tokio::spawn(async move {
            let image = read(limit).await;
            let _ = sender.send(Background::Clipboard { id, image });
        });
        self.active_clipboard = Some(Active {
            id,
            owner,
            model: self.state.displayed_model().to_owned(),
            agent: self.state.active_agent.clone(),
            job: self.job_seq,
            slash,
            draft,
            abort: task.abort_handle(),
        });
        self.state
            .push_notice(NoticeKind::Info, "Reading clipboard image… Esc cancels.");
    }

    /// Never send a partial draft when Enter races the worker. Other edits
    /// cancel the attachment and continue through their normal input path.
    pub(super) fn interrupt_clipboard(&mut self, event: &Event) -> bool {
        if self.active_clipboard.is_none() {
            return false;
        }
        let consume = match event {
            Event::Key(key) if key.kind != KeyEventKind::Release => {
                matches!(key.code, KeyCode::Enter | KeyCode::Esc)
            }
            Event::Paste(_) | Event::FocusLost => false,
            Event::Mouse(mouse) if matches!(mouse.kind, MouseEventKind::Down(_)) => false,
            _ => return false,
        };
        self.active_clipboard = None;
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

    pub(super) fn finish_clipboard(
        &mut self,
        id: Uuid,
        image: Result<ClipboardImage, &'static str>,
    ) {
        let Some(pending) = self.active_clipboard.take_if(|pending| pending.id == id) else {
            return;
        };
        if self.job_seq != pending.job
            || self.state.active_agent != pending.agent
            || self.state.displayed_model() != pending.model
            || self.state.composer.rejected_setup
            || self.state.composer.has_recall_draft()
            || !pending
                .draft
                .chars()
                .eq(self.state.composer.chars().iter().copied())
            || self.check_workspace_owner(pending.owner.id).as_ref() != Ok(&pending.owner)
        {
            return;
        }
        let staged = image.and_then(|image| {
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
            self.state.pending_files.append_clipboard_image(image)
        });
        match staged {
            Ok(()) => {
                if pending.slash {
                    self.state.composer.clear();
                }
                self.state.push_notice(
                    NoticeKind::Info,
                    "Clipboard image staged. Use /media to review or /detach to remove.",
                );
            }
            Err(message) => self.state.push_notice(NoticeKind::Warning, message),
        }
    }
}
