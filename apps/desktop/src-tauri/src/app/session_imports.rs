//! Consent for one local import. A pending review keeps a file identity
//! and fingerprint, never attachment bytes, titles or transcript text.
use opencode_core::MessagePart;
use std::{
    path::PathBuf,
    sync::{Arc, Weak},
    time::{Duration, Instant},
};
use tauri_plugin_dialog::FilePath;
use uuid::Uuid;

use super::{
    local_context::{Owner, PickReply},
    AppRuntime, Inner,
};
use crate::{
    dto::WorkspaceSnapshot,
    session_import::{parse_session_import, read_session_import_file, ParsedSessionImport, Target},
    worktrees::WorkspaceDirectory,
};
use opencode_tui::cli::transfer::{parse_opencode_media, parse_opencode_text};

pub(super) const BUSY: &str = "Turn is running. Stop it first, then import.";
const CHANGED: &str = "The destination or file changed. Review the session again.";
const INVALID: &str = "Choose a readable OpenCode session export with supported attachments.";
const TTL: Duration = Duration::from_secs(5 * 60);

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Preview {
    pub(crate) ticket: Uuid,
    messages: usize,
    images: usize,
    documents: usize,
    recordings: usize,
    attachment_bytes: usize,
}

impl Preview {
    fn new(parsed: &ParsedSessionImport) -> Self {
        let mut preview = Self {
            ticket: Uuid::new_v4(),
            messages: parsed.messages.len(),
            images: 0,
            documents: 0,
            recordings: 0,
            attachment_bytes: 0,
        };
        for part in parsed.messages.iter().flat_map(|message| &message.parts) {
            let data = match part {
                MessagePart::Image { data, .. } => {
                    preview.images += 1;
                    data
                }
                MessagePart::Document { data, .. } => {
                    preview.documents += 1;
                    data
                }
                MessagePart::Recording { data, .. } => {
                    preview.recordings += 1;
                    data
                }
                _ => continue,
            };
            // Already verified standard padded base64. Avoid decoding twice.
            preview.attachment_bytes += data.trim_end_matches('=').len() * 3 / 4;
        }
        preview
    }
}

pub(super) struct Binding {
    target: Target,
    picker: Arc<Owner>,
    directory: WorkspaceDirectory,
}

impl Binding {
    pub(super) fn check(&self, app: &AppRuntime, state: &Inner) -> Result<(), String> {
        self.picker.check(state, app).map_err(|_| CHANGED)?;
        let runtime = state.runtime.as_ref().ok_or(CHANGED)?;
        if !self.directory.is_current() {
            return Err(CHANGED.into());
        }
        if let Some(session) = &state.session {
            let owners = runtime
                .repository
                .unarchived_session_owners(&[session.id], false)
                .map_err(|_| CHANGED)?;
            if !owners.iter().any(|(id, workspace, created)| {
                *id == session.id
                    && *workspace == runtime.workspace_key
                    && *created == session.created_at
            }) {
                return Err(CHANGED.into());
            }
        }
        if state.pending_new_session
            || self
                .target
                .session_id
                .is_some_and(|id| state.session_turn_busy(id))
        {
            return Err(BUSY.into());
        }
        Ok(())
    }
}

pub(super) struct Review {
    ticket: Uuid,
    binding: Binding,
    started: Instant,
    file: Source,
}

impl Review {
    pub(super) fn document(&self) -> u64 {
        self.binding.picker.document()
    }

    pub(super) fn current(&self, state: &Inner) -> bool {
        self.started.elapsed() < TTL
            && self.binding.picker.owns(state)
            && !state.pending_new_session
            && self
                .binding
                .target
                .session_id
                .is_none_or(|id| !state.session_turn_busy(id))
    }
}

#[derive(PartialEq, Eq)]
struct Source {
    path: PathBuf,
    identity: String,
    digest: blake3::Hash,
}

impl Source {
    fn read(path: PathBuf) -> Result<(Self, String), &'static str> {
        let json = read_session_import_file(path.to_str().ok_or(INVALID)?).map_err(|_| INVALID)?;
        let identity = crate::file_identity::stamp(&path, false, true).ok_or(INVALID)?;
        let digest = blake3::hash(json.as_bytes());
        Ok((
            Self {
                path,
                identity,
                digest,
            },
            json,
        ))
    }

    fn confirmed(self) -> Result<ParsedSessionImport, &'static str> {
        let (current, json) = Self::read(self.path.clone()).map_err(|_| CHANGED)?;
        if self != current {
            return Err(CHANGED);
        }
        parse_opencode_media(&json).map_err(|_| INVALID)
    }
}

impl AppRuntime {
    async fn bind_import(&self, target: Target) -> Result<Binding, String> {
        let picker = self
            .claim_picker(&target.workspace_path, target.session_id)
            .await
            .map_err(|_| CHANGED)?;
        let mut state = self.inner.lock().await;
        let runtime = state.runtime.as_ref().ok_or(CHANGED)?;
        let directory = WorkspaceDirectory::open(&runtime.workspace_root).map_err(|_| CHANGED)?;
        let binding = Binding {
            target,
            picker,
            directory,
        };
        binding.check(self, &state)?;
        state.pending_import = None;
        Ok(binding)
    }

    pub(crate) async fn import_selected_session(
        &self,
        path: String,
        from_opencode: bool,
        target: Option<Target>,
    ) -> Result<WorkspaceSnapshot, String> {
        // Older callers omit the destination. Pin their current display
        // before the potentially expensive file read as well.
        let target = match target {
            Some(target) => target,
            None => {
                let state = self.inner.lock().await;
                Target {
                    workspace_path: state.runtime.as_ref().ok_or(CHANGED)?.workspace_key.clone(),
                    session_id: state.session.as_ref().map(|s| s.id),
                }
            }
        };
        let binding = self.bind_import(target).await?;
        let parsed = tokio::task::spawn_blocking(move || {
            let json = read_session_import_file(&path)?;
            if from_opencode {
                parse_opencode_text(&json).map_err(|err| err.to_string())
            } else {
                parse_session_import(&json)
            }
        })
        .await
        .map_err(|_| "Could not read the session file.")??;
        self.import_parsed_session(parsed, Some(&binding)).await
    }

    pub(crate) async fn review_opencode_import_with(
        &self,
        target: Target,
        choose: impl FnOnce(PickReply),
    ) -> Result<Option<Preview>, String> {
        let binding = self.bind_import(target).await?;
        let (send, receive) = tokio::sync::oneshot::channel();
        let guard = binding.picker.clone();
        choose(Box::new(move |picked| {
            let _ = send.send(picked);
            drop(guard);
        }));
        let Some(selected) = receive.await.map_err(|_| INVALID)? else {
            return Ok(None);
        };
        binding.check(self, &*self.inner.lock().await)?;
        let FilePath::Path(path) = selected else {
            return Err(INVALID.into());
        };
        let (file, preview) = tokio::task::spawn_blocking(move || {
            let (file, json) = Source::read(path)?;
            let parsed = parse_opencode_media(&json).map_err(|_| INVALID)?;
            Ok::<_, &'static str>((file, Preview::new(&parsed)))
        })
        .await
        .map_err(|_| INVALID)??;
        let mut state = self.inner.lock().await;
        binding.check(self, &state)?;
        // The modal has its own lifecycle. Never occupy a native picker
        // slot if the user leaves it open or the WebView reloads.
        state.context_picker = Weak::new();
        state.pending_import = Some(Review {
            ticket: preview.ticket,
            binding,
            started: Instant::now(),
            file,
        });
        Ok(Some(preview))
    }

    pub(crate) async fn cancel_opencode_import(&self, ticket: Uuid) {
        let mut state = self.inner.lock().await;
        if state
            .pending_import
            .as_ref()
            .is_some_and(|review| review.ticket == ticket)
        {
            state.pending_import = None;
        }
    }

    pub(crate) async fn confirm_opencode_import(
        &self,
        target: Target,
        ticket: Uuid,
    ) -> Result<WorkspaceSnapshot, String> {
        let review = {
            let mut state = self.inner.lock().await;
            let pending = state.pending_import.as_ref().ok_or(CHANGED)?;
            if pending.ticket != ticket
                || pending.binding.target != target
                || state.context_picker.strong_count() > 0
            {
                return Err(CHANGED.into());
            }
            let review = state.pending_import.take().ok_or(CHANGED)?;
            if !review.current(&state) {
                return Err(CHANGED.into());
            }
            review.binding.check(self, &state)?;
            state.context_picker = Arc::downgrade(&review.binding.picker);
            review
        };
        let parsed = tokio::task::spawn_blocking(move || review.file.confirmed())
            .await
            .map_err(|_| INVALID)??;
        if review.started.elapsed() >= TTL {
            return Err(CHANGED.into());
        }
        self.import_parsed_session(parsed, Some(&review.binding))
            .await
    }
}
