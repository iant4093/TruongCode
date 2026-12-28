//! Native-only transfer of recording-bearing sessions. The webview supplies
//! a row identity and receives a path on success, never the field payloads.
use super::AppRuntime;
use crate::{
    dto::{MessageDto, SessionDto, SessionExport},
    export_file::{write_recorded_session, MAX_SESSION_EXPORT_BYTES},
    session_import::parse_session_import,
    worktrees::WorkspaceDirectory,
};
use opencode_core::{
    recording::{recording_kind, sanitize_recording_name},
    MessagePart,
};
use opencode_storage::repository::SessionExportHistory;
use opencode_tui::runtime::Runtime;
use std::{
    io::{self, Write},
    path::PathBuf,
    sync::{atomic::Ordering, Arc},
};
use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;
use uuid::Uuid;

pub(super) const SAVE_REQUIRED: &str = "Save the session as JSON to include recordings.";
pub(super) const STALE: &str = "The session or project changed. Choose the session again.";
pub(super) const FAILED: &str = "Could not read the saved conversation.";
const LARGE: &str = "The session is too large to save as JSON (32 MiB limit).";
const INVALID: &str = "This conversation cannot be saved as a restorable JSON file.";

#[tauri::command]
pub async fn save_recorded_session_json<R: tauri::Runtime>(
    app: AppHandle<R>,
    state: State<'_, Arc<AppRuntime>>,
    session_id: Uuid,
    workspace: String,
    created_at: i64,
) -> Result<Option<String>, String> {
    save(&state, session_id, workspace, created_at, move || {
        app.dialog()
            .file()
            .set_title("Save full session JSON including recordings")
            .set_file_name(format!(
                "TruongCode-{:08x}-with-recordings.json",
                session_id.as_fields().0
            ))
            .add_filter("JSON including recordings", &["json"])
            .blocking_save_file()
            .map(|path| {
                path.into_path()
                    .map_err(|_| "Choose a local file.".to_owned())
            })
            .transpose()
    })
    .await
}

// Stored JSON excludes envelope metadata and pretty printing. Enforce the
// final file size during serialization as well as at the SQLite read.
#[derive(Default)]
struct Body(Vec<u8>);

impl Write for Body {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.len() > MAX_SESSION_EXPORT_BYTES - self.0.len() {
            return Err(io::Error::other(LARGE));
        }
        self.0.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn capture(runtime: &Runtime, id: Uuid, created_at: i64) -> Result<Vec<u8>, &'static str> {
    let session = runtime
        .repository
        .get_session(id)
        .map_err(|_| FAILED)?
        .filter(|row| row.created_at == created_at && row.workspace_path == runtime.workspace_key)
        .ok_or(STALE)?;
    let messages = match runtime
        .repository
        .session_export_history(&session, Some(MAX_SESSION_EXPORT_BYTES))
        .map_err(|_| FAILED)?
    {
        Some(SessionExportHistory::Messages(messages)) => messages,
        Some(SessionExportHistory::TooLarge) => return Err(LARGE),
        _ => return Err(STALE),
    };
    for part in messages.iter().flat_map(|row| &row.parts) {
        if let MessagePart::Recording {
            media_type, name, ..
        } = part
        {
            if recording_kind(media_type).is_none()
                || name
                    .as_deref()
                    .is_some_and(|n| sanitize_recording_name(media_type, Some(n)) != n)
            {
                return Err(INVALID);
            }
        }
    }
    let export = SessionExport {
        session: SessionDto::from(&session),
        workspace_path: runtime.workspace_key.clone(),
        messages: messages.iter().map(MessageDto::from).collect(),
    };
    drop(messages);
    let mut body = Body::default();
    serde_json::to_writer_pretty(&mut body, &export).map_err(|error| {
        if error.is_io() {
            LARGE
        } else {
            FAILED
        }
    })?;
    drop(export);
    Ok(body.0)
}

pub(super) struct Owner {
    pub(super) runtime: Arc<Runtime>,
    directory: WorkspaceDirectory,
    document: u64,
}

impl Owner {
    pub(super) async fn open(state: &AppRuntime, workspace: &str) -> Result<Self, &'static str> {
        let document = state.review_window.load(Ordering::Acquire);
        let runtime = state.require_runtime().await.map_err(|_| STALE)?;
        if runtime.workspace_key != workspace {
            return Err(STALE);
        }
        let owner = Owner {
            directory: WorkspaceDirectory::open(&runtime.workspace_root).map_err(|_| STALE)?,
            runtime,
            document,
        };
        owner.check(state).await?;
        Ok(owner)
    }

    pub(super) async fn check(&self, state: &AppRuntime) -> Result<(), &'static str> {
        let current = state.inner.lock().await;
        self.check_current(state, &current)
    }

    pub(super) fn check_current(
        &self,
        state: &AppRuntime,
        current: &super::Inner,
    ) -> Result<(), &'static str> {
        if current.retired
            || current.transitioning
            || current.display_switching
            || state.review_window.load(Ordering::Acquire) != self.document
            || !current
                .runtime
                .as_ref()
                .is_some_and(|r| Arc::ptr_eq(r, &self.runtime))
            || !self.directory.is_current()
        {
            return Err(STALE);
        }
        Ok(())
    }
}

pub(crate) async fn save(
    state: &AppRuntime,
    id: Uuid,
    workspace: String,
    created_at: i64,
    choose: impl FnOnce() -> Result<Option<PathBuf>, String> + Send + 'static,
) -> Result<Option<String>, String> {
    let _guard = state
        .session_save
        .try_lock()
        .map_err(|_| "A session export is already open.")?;
    let owner = Owner::open(state, &workspace).await?;
    let runtime = Arc::clone(&owner.runtime);
    // Nothing from the transcript remains in the pending native dialog.
    // The authoritative second read must match every public export byte.
    let digest = tokio::task::spawn_blocking(move || {
        let body = capture(&runtime, id, created_at)?;
        let json = std::str::from_utf8(&body).map_err(|_| FAILED)?;
        parse_session_import(json).map_err(|_| INVALID)?;
        Ok::<_, &'static str>(blake3::hash(&body))
    })
    .await
    .map_err(|_| FAILED)??;
    owner.check(state).await?;
    let destination = tokio::task::spawn_blocking(choose)
        .await
        .map_err(|_| "The save dialog could not open.")??;
    let Some(destination) = destination else {
        return Ok(None);
    };
    owner.check(state).await?;
    let runtime = Arc::clone(&owner.runtime);
    let body = tokio::task::spawn_blocking(move || {
        let body = capture(&runtime, id, created_at)?;
        if blake3::hash(&body) != digest {
            return Err(STALE);
        }
        Ok(body)
    })
    .await
    .map_err(|_| FAILED)??;
    owner.check(state).await?;
    tokio::task::spawn_blocking(move || write_recorded_session(&destination, &body).map(Some))
        .await
        .map_err(|_| "Could not save the session.")?
}
