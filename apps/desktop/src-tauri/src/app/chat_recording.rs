//! Explicit playback of one saved user recording. Resolve its displayed
//! metadata back to the exact stored part, never a filename or URL.
use super::{request_draft::Target, AppRuntime};
use opencode_core::{
    document::MAX_DOCUMENT_NAME_CHARS,
    recording::{recording_kind, sanitize_recording_name},
};
use sha2::{Digest, Sha256};

pub(crate) const UNAVAILABLE: &str =
    "This recording is unavailable. Select it again in the current chat.";

#[derive(serde::Serialize)]
pub(crate) struct Playback {
    media_type: String,
    name: String,
    size: usize,
    data: String,
}

impl AppRuntime {
    pub(crate) async fn read_chat_recording(
        &self,
        target: Target,
        ordinal: usize,
        sha256: String,
        media_type: String,
        name: String,
    ) -> Result<Playback, String> {
        if sha256.len() != 64
            || !sha256
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            || recording_kind(&media_type).is_none()
            || name.len() > MAX_DOCUMENT_NAME_CHARS * 4
            || sanitize_recording_name(&media_type, Some(&name)) != name
        {
            return Err(UNAVAILABLE.into());
        }
        let (playback, repository, revision) = self
            .read_selected_request(target, move |owner, runtime, message, created| {
                let session = &owner.session;
                let repository = runtime.repository.clone();
                let revision = repository
                    .saved_search_revision()
                    .map_err(|_| UNAVAILABLE)?;
                let (data, size) = repository
                    .reviewed_recording(
                        &session.workspace,
                        (session.id, session.created_at),
                        (message, created),
                        ordinal,
                        |mime, original, encoded| {
                            // The normal projection uses a display fallback only for
                            // unnamed media. Never substitute a scrubbed private name.
                            mime == media_type
                                && original.is_none_or(|value| value == name)
                                && sanitize_recording_name(mime, original) == name
                                && format!("{:x}", Sha256::digest(encoded.as_bytes())) == sha256
                                && runtime.can_forward_verbatim(&name)
                        },
                    )
                    .map_err(|_| UNAVAILABLE)?
                    .ok_or(UNAVAILABLE)?;
                Ok((
                    Playback {
                        media_type,
                        name,
                        size,
                        data,
                    },
                    repository,
                    revision,
                ))
            })
            .await
            .map_err(|_| UNAVAILABLE)?;
        // The application can yield after the blocking read while reacquiring
        // its owner. A second connection may hide the chat in that interval.
        if repository.saved_search_revision().ok() != Some(revision) {
            return Err(UNAVAILABLE.into());
        }
        Ok(playback)
    }
}
