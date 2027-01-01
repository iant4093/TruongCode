//! Portable playback of status snapshots. The recording itself and its
//! transient provider notices remain in the workbench. No retry fields,
//! commands, file names, free text or absolute timestamps cross this IPC.
use super::{
    local_file, persist_bounded, read_local, valid_version, DiagnosticCapture, Host, MAIN_ONLY,
    PICKER,
};
use serde::{Deserialize, Serialize};
use std::path::Path;
use tauri::{Runtime, Webview};
use tauri_plugin_dialog::DialogExt;

const EXTENSION: &str = "tcreplay";
const LIMIT: u64 = 128 * 1024;
const FRAMES: usize = 240;
const WINDOW_MS: u32 = 60_000;
pub(super) const INVALID_REPLAY: &str = "Choose a valid TruongCode v1 replay file.";
const SAVE: &str = "Choose a new .tcreplay file in a writable folder.";

#[derive(Serialize, Deserialize)]
enum Format {
    #[serde(rename = "truongcode.replay.v1")]
    V1,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Frame {
    offset_ms: u32,
    capture: DiagnosticCapture,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Replay {
    format: Format,
    frames: Vec<Frame>,
}

fn decode(bytes: &[u8]) -> Result<Replay, &'static str> {
    if bytes.len() as u64 > LIMIT {
        return Err(INVALID_REPLAY);
    }
    let replay: Replay = serde_json::from_slice(bytes).map_err(|_| INVALID_REPLAY)?;
    if replay.frames.len()>FRAMES || replay.frames.first().is_none_or(|first|first.offset_ms!=0)
        || replay.frames.windows(2).any(|pair|pair[0].offset_ms>=pair[1].offset_ms)
        || replay.frames.iter().any(|frame|frame.offset_ms>=WINDOW_MS ||
            !matches!(frame.capture.runtime,Host::Desktop) || !valid_version(&frame.capture.version))
        // Direct decoding above rejects duplicate fields. This comparison
        // also rejects positional arrays and object encodings of unit enums.
        || serde_json::from_slice::<serde_json::Value>(bytes).map_err(|_|INVALID_REPLAY)?
          !=serde_json::to_value(&replay).map_err(|_|INVALID_REPLAY)?
    {
        return Err(INVALID_REPLAY);
    }
    Ok(replay)
}

fn read(path: &Path) -> Result<Replay, &'static str> {
    let bytes = read_local(path, EXTENSION, LIMIT).map_err(|_| INVALID_REPLAY)?;
    decode(&bytes)
}

fn write(path: &Path, replay: &Replay) -> Result<(), &'static str> {
    if !local_file(path, EXTENSION) {
        return Err(SAVE);
    }
    // Only typed, verified status counters and elapsed times leave the host.
    let bytes = serde_json::to_vec(replay).map_err(|_| SAVE)?;
    persist_bounded(path, &bytes, LIMIT).map_err(|_| SAVE)
}

#[tauri::command]
pub async fn save_diagnostics_replay<R: Runtime>(
    webview: Webview<R>,
    replay: String,
) -> Result<bool, String> {
    if webview.label() != "main" {
        return Err(MAIN_ONLY.into());
    }
    let verified = decode(replay.as_bytes())?;
    tokio::task::spawn_blocking(move || {
        let _lock = PICKER.try_lock().map_err(|_| SAVE)?;
        let Some(file) = webview
            .dialog()
            .file()
            .set_parent(&webview.window())
            .set_title("Save replay to a new file")
            .set_file_name("TruongCode.tcreplay")
            .add_filter("TruongCode replay", &[EXTENSION])
            .blocking_save_file()
        else {
            return Ok(false);
        };
        write(&file.into_path().map_err(|_| SAVE)?, &verified)?;
        Ok(true)
    })
    .await
    .map_err(|_| SAVE)?
}

#[tauri::command]
pub async fn open_diagnostics_replay<R: Runtime>(
    webview: Webview<R>,
) -> Result<Option<Replay>, String> {
    if webview.label() != "main" {
        return Err(MAIN_ONLY.into());
    }
    tokio::task::spawn_blocking(move || {
        let _lock = PICKER.try_lock().map_err(|_| INVALID_REPLAY)?;
        let Some(file) = webview
            .dialog()
            .file()
            .set_parent(&webview.window())
            .set_title("Open a replay")
            .add_filter("TruongCode replay", &[EXTENSION])
            .blocking_pick_file()
        else {
            return Ok(None);
        };
        Ok(Some(read(&file.into_path().map_err(|_| INVALID_REPLAY)?)?))
    })
    .await
    .map_err(|_| INVALID_REPLAY)?
}

#[cfg(test)]
mod tests;
