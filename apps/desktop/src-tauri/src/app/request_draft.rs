//! The main window can explicitly stage a stored user request for editing.
//! Read one exact row. This operation never runs a command, changes a session,
//! opens a path or asks a provider to do anything.
use super::{AppRuntime, Inner, Runtime};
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
    target: Target,
    runtime: Weak<Runtime>,
    runner: Weak<AgentRunner>,
    document: u64,
}

impl Owner {
    pub(super) fn owns(&self, state: &Inner) -> bool {
        let id = self.target.session_id;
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
            && state.session.as_ref().is_some_and(|row| {
                row.id == id
                    && row.parent_id.is_none()
                    && row.created_at == self.target.session_created_at
                    && row.workspace_path == self.target.workspace
            })
            && state.runtime.as_ref().is_some_and(|active| {
                active.workspace_key == self.target.workspace
                    && self.runtime.ptr_eq(&Arc::downgrade(active))
            })
            && state
                .runner
                .as_ref()
                .is_some_and(|runner| self.runner.ptr_eq(&Arc::downgrade(runner)))
    }

    fn current(&self, state: &Inner, app: &AppRuntime) -> bool {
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
        let (owner, runtime) = {
            let mut state = self.inner.lock().await;
            let runtime = state.runtime.clone().ok_or(CHANGED)?;
            let runner = state.runner.as_ref().ok_or(CHANGED)?;
            let owner = Arc::new(Owner {
                target,
                document: self.review_window.load(Ordering::Acquire),
                runtime: Arc::downgrade(&runtime),
                runner: Arc::downgrade(runner),
            });
            if state.request_draft.strong_count() > 0 || !owner.current(&state, self) {
                return Err(CHANGED.into());
            }
            state.request_draft = Arc::downgrade(&owner);
            (owner, runtime)
        };
        let read = owner.clone();
        let message = tokio::task::spawn_blocking(move || {
            let target = &read.target;
            let db = &runtime.repository;
            let reviewed = db
                .read_user_request(
                    &target.workspace,
                    target.session_id,
                    target.session_created_at,
                    target.message_id,
                    target.message_created_at,
                )
                .map_err(|_| INVALID)?
                .ok_or(INVALID)?;
            validate(&runtime, reviewed.message())?;
            if !reviewed.is_current(db).map_err(|_| CHANGED)? {
                return Err(CHANGED);
            }
            Ok(MessageDto::from(reviewed.message()))
        })
        .await
        .map_err(|_| INVALID)??;
        let state = self.inner.lock().await;
        if !state.request_draft.ptr_eq(&Arc::downgrade(&owner)) || !owner.current(&state, self) {
            return Err(CHANGED.into());
        }
        Ok(message)
    }
}
