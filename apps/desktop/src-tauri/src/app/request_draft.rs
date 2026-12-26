//! The main window can explicitly stage a stored user request for editing.
//! Read one exact row. This operation never runs a command, changes a session,
//! opens a path or asks a provider to do anything.
use super::{AppRuntime, Inner, Runtime, SessionOwner};
use crate::attachments::{validate_attachments_owned, AttachmentInput};
use crate::dto::MessageDto;
use opencode_core::agent::AgentRunner;
use opencode_core::document::{sanitize_document_name, PDF_MEDIA_TYPE};
use opencode_core::image::{sanitize_image_name, ALLOWED_IMAGE_TYPES};
use opencode_core::recording::{recording_kind, sanitize_recording_name};
use opencode_core::{Message, MessagePart};
use std::sync::{atomic::Ordering, Arc, Weak};
use uuid::Uuid;

const INVALID: &str = "This request cannot be reused as a draft.";
const CHANGED: &str = "This chat changed. Select the message again.";

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Target {
    pub workspace: String,
    pub session_id: Uuid,
    pub session_created_at: i64,
    pub message_id: Uuid,
    pub message_created_at: i64,
}

pub(super) struct Owner {
    pub(super) session: SessionOwner,
    runtime: Weak<Runtime>,
    runner: Weak<AgentRunner>,
    pub(super) document: u64,
}

impl Owner {
    pub(super) fn capture(
        state: &Inner,
        app: &AppRuntime,
        workspace: &str,
        id: Uuid,
        created_at: i64,
    ) -> Option<Self> {
        let row = state.session.as_ref()?;
        if row.parent_id.is_some()
            || row.id != id
            || row.created_at != created_at
            || row.workspace_path != workspace
        {
            return None;
        }
        Some(Self {
            session: SessionOwner::capture(row),
            runtime: Arc::downgrade(state.runtime.as_ref()?),
            runner: Arc::downgrade(state.runner.as_ref()?),
            document: app.review_window.load(Ordering::Acquire),
        })
    }

    pub(super) fn owns(&self, state: &Inner) -> bool {
        let id = self.session.id;
        !state.retired
            && !state.transitioning
            && !state.display_switching
            && !state.pending_new_session
            && state.user_shell.is_none()
            && state.aside.is_none()
            && state.goal_review.is_none()
            && state.context_picker.strong_count() == 0
            && state.check_worktree_removal().is_ok()
            && !state.pending_turns.contains(&id)
            && !state.running.contains_key(&id)
            && !state
                .running
                .values()
                .any(|turn| turn.command_parent == Some(id))
            && !state.auto_scheduled.contains(&id)
            && !state
                .pending_handoffs
                .iter()
                .any(|(session, token)| *session == id && token.strong_count() > 0)
            && state
                .session
                .as_ref()
                .is_some_and(|row| self.session.matches(row))
            && state.runtime.as_ref().is_some_and(|active| {
                active.workspace_key == self.session.workspace
                    && self.runtime.ptr_eq(&Arc::downgrade(active))
            })
            && state
                .runner
                .as_ref()
                .is_some_and(|runner| self.runner.ptr_eq(&Arc::downgrade(runner)))
    }

    pub(super) fn current(&self, state: &Inner, app: &AppRuntime) -> bool {
        self.owns(state)
            && !state.busy
            && self.document == app.review_window.load(Ordering::Acquire)
            && app
                .pending_permissions
                .lock()
                .is_ok_and(|pending| pending.is_empty())
            && app.questions.pending().is_empty()
            && app.secrets.pending().is_empty()
    }

    /// Return the complete original row only for a canonical, safe draft.
    /// For a fork it must match the exact row in the reviewed prefix.
    pub(super) fn read(
        &self,
        runtime: &Runtime,
        message_id: Uuid,
        message_created_at: i64,
        expected: Option<&Message>,
    ) -> Result<MessageDto, &'static str> {
        let db = &runtime.repository;
        let reviewed = db
            .read_user_request(
                &self.session.workspace,
                self.session.id,
                self.session.created_at,
                message_id,
                message_created_at,
            )
            .map_err(|_| INVALID)?
            .ok_or(INVALID)?;
        if expected.is_some_and(|item| item != reviewed.message()) {
            return Err(CHANGED);
        }
        validate(runtime, reviewed.message())?;
        if !reviewed.is_current(db).map_err(|_| CHANGED)? {
            return Err(CHANGED);
        }
        Ok(MessageDto::from(reviewed.message()))
    }
}

fn eligible(text: &str) -> bool {
    let head = text.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    !head.is_empty()
        && !head.starts_with(['/', '!'])
        && !opencode_core::agent::starts_with_background_result(head)
        && !matches!(
            head.trim_end(),
            "[image]" | "[PDF]" | "[recording]" | "[audio]" | "[video]"
        )
        && !head.starts_with("[image: ")
        && !head.starts_with("[PDF: ")
        && !head.starts_with("[audio: ")
        && !head.starts_with("[video: ")
        && !text.contains('\0')
}

fn validate(runtime: &Runtime, message: &Message) -> Result<(), &'static str> {
    let mut media = Vec::new();
    for part in &message.parts {
        let (media_type, name, data) = match part {
            MessagePart::Text { text } if eligible(text) && runtime.can_forward_verbatim(text) => {
                continue
            }
            MessagePart::Image {
                media_type,
                name,
                data,
            } if ALLOWED_IMAGE_TYPES.contains(&media_type.as_str())
                && sanitize_image_name(name.as_deref()) == *name =>
            {
                (media_type, name, data)
            }
            MessagePart::Document {
                media_type,
                name,
                data,
            } if media_type == PDF_MEDIA_TYPE
                && name
                    .as_ref()
                    .is_none_or(|n| sanitize_document_name(Some(n)) == *n) =>
            {
                (media_type, name, data)
            }
            MessagePart::Recording {
                media_type,
                name,
                data,
            } if recording_kind(media_type).is_some()
                && name
                    .as_ref()
                    .is_none_or(|n| sanitize_recording_name(media_type, Some(n)) == *n) =>
            {
                (media_type, name, data)
            }
            _ => return Err(INVALID),
        };
        if name
            .as_deref()
            .is_some_and(|n| !runtime.can_forward_verbatim(n))
        {
            return Err(INVALID);
        }
        media.push(AttachmentInput {
            media_type: media_type.clone(),
            name: name.clone(),
            data: data.clone(),
        });
    }
    validate_attachments_owned(media).map_err(|_| INVALID)?;
    Ok(())
}

impl AppRuntime {
    pub(crate) async fn read_user_draft(&self, target: Target) -> Result<MessageDto, String> {
        self.read_selected_request(target, |owner, runtime, message, created| {
            owner.read(runtime, message, created, None)
        })
        .await
        .map_err(String::from)
    }

    /// Drafts and explicit recording playback share a single in-flight slot.
    /// A navigation, turn or window reload retires the original selection
    /// even if the same chat is selected again before the read finishes.
    pub(super) async fn read_selected_request<T: Send + 'static>(
        &self,
        target: Target,
        read: impl FnOnce(&Owner, &Runtime, Uuid, i64) -> Result<T, &'static str> + Send + 'static,
    ) -> Result<T, &'static str> {
        let document = self.review_window.load(Ordering::Acquire);
        let (owner, runtime) = {
            let mut state = self.inner.lock().await;
            let runtime = state.runtime.clone().ok_or(CHANGED)?;
            let owner = Arc::new(
                Owner::capture(
                    &state,
                    self,
                    &target.workspace,
                    target.session_id,
                    target.session_created_at,
                )
                .ok_or(CHANGED)?,
            );
            if document != owner.document
                || state.request_draft.strong_count() > 0
                || !owner.current(&state, self)
            {
                return Err(CHANGED);
            }
            state.request_draft = Arc::downgrade(&owner);
            (owner, runtime)
        };
        let held = owner.clone();
        let message = tokio::task::spawn_blocking(move || {
            read(
                &held,
                &runtime,
                target.message_id,
                target.message_created_at,
            )
        })
        .await
        .map_err(|_| INVALID)??;
        #[cfg(test)]
        {
            let hook = self.inner.lock().await.review_read_hook.take();
            if let Some(hook) = hook {
                hook();
            }
        }
        let state = self.inner.lock().await;
        if !state.request_draft.ptr_eq(&Arc::downgrade(&owner)) || !owner.current(&state, self) {
            return Err(CHANGED);
        }
        Ok(message)
    }
}
