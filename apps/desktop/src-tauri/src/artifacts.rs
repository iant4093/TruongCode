//! Read local, session-owned deliverables. Saving an individual file requires a
//! native user choice and always writes a new plain-text file.

use std::io::Write;
use std::path::Path;
use std::sync::Arc;

use opencode_tools::artifact::{ArtifactContent, ArtifactInfo};
use tauri::{AppHandle, Runtime, State};
use tauri_plugin_dialog::DialogExt;
use uuid::Uuid;

use crate::{dto::SettingsOverview, AppRuntime};

#[tauri::command]
pub async fn set_local_artifacts(
    state: State<'_, Arc<AppRuntime>>,
    enabled: bool,
) -> Result<SettingsOverview, String> {
    state.set_local_artifacts(enabled).await
}

#[tauri::command]
pub async fn list_artifacts(
    state: State<'_, Arc<AppRuntime>>,
    session_id: Uuid,
    workspace: String,
) -> Result<Vec<ArtifactInfo>, String> {
    let store = state.displayed_artifacts(session_id, &workspace).await?;
    let items = tokio::task::spawn_blocking(move || store.list(session_id))
        .await
        .map_err(|_| "Could not list artifacts.")?
        .map_err(|e| e.to_string())?;
    state.displayed_artifacts(session_id, &workspace).await?;
    Ok(items)
}

async fn read(
    state: &AppRuntime,
    session: Uuid,
    workspace: &str,
    id: String,
    version: Option<u32>,
) -> Result<ArtifactContent, String> {
    let store = state.displayed_artifacts(session, workspace).await?;
    let content = tokio::task::spawn_blocking(move || store.read(session, &id, version))
        .await
        .map_err(|_| "Could not read the artifact.")?
        .map_err(|e| e.to_string())?;
    state.displayed_artifacts(session, workspace).await?;
    Ok(content)
}

#[tauri::command]
pub async fn read_artifact(
    state: State<'_, Arc<AppRuntime>>,
    session_id: Uuid,
    workspace: String,
    id: String,
    version: Option<u32>,
) -> Result<ArtifactContent, String> {
    read(&state, session_id, &workspace, id, version).await
}

#[tauri::command]
pub async fn save_artifact_text<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, Arc<AppRuntime>>,
    session_id: Uuid,
    workspace: String,
    id: String,
    version: u32,
    path: String,
) -> Result<bool, String> {
    // Validate the requested member before opening a dialog. Never accept a
    // destination or bytes from the webview, or treat a member as an OS path.
    let content = read(&state, session_id, &workspace, id.clone(), Some(version)).await?;
    if !content.files.contains_key(&path) {
        return Err("Unknown artifact file.".into());
    }
    let destination = tokio::task::spawn_blocking(move || {
        app.dialog()
            .file()
            .set_title("Save artifact as plain text")
            .set_file_name("artifact.txt")
            .add_filter("Plain text", &["txt"])
            .blocking_save_file()
    })
    .await
    .map_err(|_| "The save dialog could not open.")?;
    let Some(destination) = destination else {
        return Ok(false);
    };
    let destination = destination
        .into_path()
        .map_err(|_| "Choose a local file.")?;
    // Recheck session ownership and live redactions after the dialog.
    let mut content = read(&state, session_id, &workspace, id, Some(version)).await?;
    let text = content
        .files
        .remove(&path)
        .ok_or("Unknown artifact file.")?;
    tokio::task::spawn_blocking(move || write_new_text(&destination, &text))
        .await
        .map_err(|_| "Could not save the artifact.")??;
    Ok(true)
}

fn is_device_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let base = lower.split('.').next().unwrap_or_default().trim_end();
    matches!(base, "con" | "aux" | "prn" | "nul" | "conin$" | "conout$")
        || base
            .strip_prefix("com")
            .or_else(|| base.strip_prefix("lpt"))
            .is_some_and(|number| {
                matches!(
                    number,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
}

fn write_new_text(destination: &Path, body: &str) -> Result<(), String> {
    write_document(destination, body, "txt")
}

pub(crate) fn write_transcript(destination: &Path, body: &str) -> Result<(), String> {
    write_document(destination, body, "md")
}

fn write_document(destination: &Path, body: &str, extension: &str) -> Result<(), String> {
    if !destination.is_absolute()
        || !destination
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case(extension))
        || destination
            .file_name()
            .and_then(|name| name.to_str())
            .is_none_or(|name| {
                name.contains(':') || name.chars().any(char::is_control) || is_device_name(name)
            })
    {
        return Err(format!("Choose a new .{extension} file."));
    }
    // Publish only after writing and syncing the entire file. A failed
    // write must not leave a truncated document or reserve the chosen name.
    let parent = destination.parent().ok_or("Choose a local folder.")?;
    let mut output =
        tempfile::NamedTempFile::new_in(parent).map_err(|_| "Could not create the text file.")?;
    output
        .write_all(body.as_bytes())
        .and_then(|()| output.as_file().sync_all())
        .map_err(|_| "Could not finish writing the text file.")?;
    output
        .persist_noclobber(destination)
        .map_err(|e| match e.error.kind() {
            std::io::ErrorKind::AlreadyExists => "Choose a new file name. Existing files are kept.",
            _ => "Could not save the text file.",
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_plain_text_never_overwrites_or_selects_a_runnable_file() {
        let temp = tempfile::tempdir().unwrap();
        let dest = temp.path().join("notes.txt");
        write_new_text(&dest, "hello λ").unwrap();
        assert!(write_new_text(&dest, "replacement").is_err());
        assert_eq!(std::fs::read_to_string(&dest).unwrap(), "hello λ");
        for name in [
            "script.cmd",
            "script.html",
            "file:ads.txt",
            "archive",
            "NUL.txt",
            "lpt9.backup.txt",
            "COM².txt",
        ] {
            assert!(write_new_text(&temp.path().join(name), "data").is_err());
        }
        assert!(write_new_text(Path::new("relative.txt"), "data").is_err());
        assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(dest).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }
}
