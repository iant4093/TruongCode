//! A native Save As operation. The webview supplies the reviewed row identity,
//! never a destination or transcript bytes.
use std::{path::PathBuf, sync::Arc};

use opencode_storage::repository::SessionRecord;
use opencode_tui::{runtime::Runtime, tui::session_markdown};
use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;
use uuid::Uuid;

use super::AppRuntime;

const STALE: &str = "The session or project changed. Choose the session again.";
const FAILED: &str = "Could not read the saved conversation.";

#[tauri::command]
pub async fn save_session_markdown<R: tauri::Runtime>(
    app: AppHandle<R>,
    state: State<'_, Arc<AppRuntime>>,
    session_id: Uuid,
    workspace: String,
    created_at: i64,
) -> Result<Option<String>, String> {
    save(&state, session_id, workspace, created_at, move || {
        app.dialog()
            .file()
            .set_title("Save conversation as Markdown")
            .set_file_name(format!("TruongCode-{:08x}.md", session_id.as_fields().0))
            .add_filter("Markdown", &["md"])
            .blocking_save_file()
            .map(|path| {
                path.into_path()
                    .map_err(|_| "Choose a local file.".to_owned())
            })
            .transpose()
    })
    .await
}

#[derive(PartialEq)]
struct Snapshot {
    session: SessionRecord,
    body: Arc<str>,
}

async fn capture(runtime: &Arc<Runtime>, id: Uuid, created_at: i64) -> Result<Snapshot, String> {
    let runtime = Arc::clone(runtime);
    tokio::task::spawn_blocking(move || {
        let history = runtime
            .repository
            .session_transcript(id, &runtime.workspace_key, created_at)
            .map_err(|_| FAILED)?
            .ok_or(STALE)?;
        let body = session_markdown(&runtime, &history)?;
        Ok(Snapshot {
            session: history.session,
            body,
        })
    })
    .await
    .map_err(|_| FAILED)?
}

pub(crate) async fn save(
    state: &AppRuntime,
    id: Uuid,
    workspace: String,
    created_at: i64,
    choose: impl FnOnce() -> Result<Option<PathBuf>, String> + Send + 'static,
) -> Result<Option<String>, String> {
    let runtime = state.require_runtime().await.map_err(|_| STALE)?;
    if runtime.workspace_key != workspace {
        return Err(STALE.into());
    }
    let snapshot = capture(&runtime, id, created_at).await?;
    let selected = tokio::task::spawn_blocking(choose)
        .await
        .map_err(|_| "The save dialog could not open.")??;
    let Some(destination) = selected else {
        return Ok(None);
    };
    // A native dialog can stay open across a project switch, a new reply,
    // or a credential change. Re-resolve both the owner and protected values.
    if !Arc::ptr_eq(&runtime, &state.require_runtime().await.map_err(|_| STALE)?)
        || capture(&runtime, id, created_at).await? != snapshot
        || !Arc::ptr_eq(&runtime, &state.require_runtime().await.map_err(|_| STALE)?)
    {
        return Err(STALE.into());
    }
    tokio::task::spawn_blocking(move || {
        crate::artifacts::write_transcript(&destination, &snapshot.body)?;
        Ok(Some(destination.to_string_lossy().into_owned()))
    })
    .await
    .map_err(|_| "Could not save the transcript.")?
}
