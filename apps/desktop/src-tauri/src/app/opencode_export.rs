//! The main window chooses a chat and a disclosure level. Only native
//! code reads the data, displays a save dialog, and writes a new file.
use super::{
    recording_export::{Owner, FAILED, STALE},
    AppRuntime,
};
use crate::export_file::write_new_json;
use opencode_tui::{cli::transfer::reviewed_opencode_transfer, runtime::Runtime};
use std::{path::PathBuf, sync::Arc};
use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;
use uuid::Uuid;

#[tauri::command]
pub async fn save_opencode_session<R: tauri::Runtime>(
    app: AppHandle<R>,
    state: State<'_, Arc<AppRuntime>>,
    session_id: Uuid,
    workspace: String,
    created_at: i64,
    sanitize: bool,
) -> Result<Option<String>, String> {
    save(
        &state,
        session_id,
        workspace,
        created_at,
        sanitize,
        move || {
            let (title, name) = if sanitize {
                ("Save redacted OpenCode JSON", "OpenCode-redacted.json")
            } else {
                ("Save text as OpenCode JSON", "OpenCode-conversation.json")
            };
            app.dialog()
                .file()
                .set_title(title)
                .set_file_name(name)
                .add_filter("OpenCode JSON", &["json"])
                .blocking_save_file()
                .map(|path| {
                    path.into_path()
                        .map_err(|_| "Choose a local file.".to_owned())
                })
                .transpose()
        },
    )
    .await
}

fn capture(
    runtime: &Runtime,
    id: Uuid,
    created_at: i64,
    sanitize: bool,
) -> Result<(String, blake3::Hash), &'static str> {
    let session = runtime
        .repository
        .get_session(id)
        .map_err(|_| FAILED)?
        .filter(|session| {
            session.created_at == created_at && session.workspace_path == runtime.workspace_key
        })
        .ok_or(STALE)?;
    reviewed_opencode_transfer(runtime, &session, sanitize)
}

pub(crate) async fn save(
    state: &Arc<AppRuntime>,
    id: Uuid,
    workspace: String,
    created_at: i64,
    sanitize: bool,
    choose: impl FnOnce() -> Result<Option<PathBuf>, String> + Send + 'static,
) -> Result<Option<String>, String> {
    let _guard = state
        .session_save
        .try_lock()
        .map_err(|_| "A session export is already open.")?;
    let owner = Owner::open(state, &workspace).await?;
    let runtime = Arc::clone(&owner.runtime);
    let reviewed = tokio::task::spawn_blocking(move || {
        capture(&runtime, id, created_at, sanitize).map(|(_, digest)| digest)
    })
    .await
    .map_err(|_| FAILED)??;
    owner.check(state).await?;
    let Some(destination) = tokio::task::spawn_blocking(choose)
        .await
        .map_err(|_| "The save dialog could not open.")??
    else {
        return Ok(None);
    };
    owner.check(state).await?;
    let app = Arc::clone(state);
    tokio::task::spawn_blocking(move || {
        let (json, digest) = capture(&owner.runtime, id, created_at, sanitize)?;
        if digest != reviewed {
            return Err(STALE.to_owned());
        }
        write_new_json(
            &destination,
            json.as_bytes(),
            "Could not save the OpenCode copy.",
            || {
                let current = app.inner.blocking_lock();
                owner.check_current(&app, &current).map_err(str::to_owned)
            },
        )
        .map(Some)
    })
    .await
    .map_err(|_| "Could not save the OpenCode copy.")?
}
