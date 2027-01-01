//! On-demand, offline diagnostic snapshots. Files never supply paths, logs,
//! labels, or content to render. A replay wraps these same flat snapshots
//! with elapsed milliseconds. Only a new file chosen in a native dialog
//! can be written. Keep the scalar schema in sync with lib/diagnostics.ts.

pub(crate) mod replay;
pub(crate) mod support;

use std::fs::{self, Metadata, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};
use tauri::{Runtime, Webview};
use tauri_plugin_dialog::DialogExt;

const MAX_BYTES: u64 = 4096;
const INVALID: &str = "Choose a valid TruongCode v1 diagnostics file.";
const SAVE_FAILED: &str = "Choose a new .tcdiag file in a writable folder.";
pub(crate) const MAIN_ONLY: &str = "Diagnostics require the main app window.";
static PICKER: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[derive(Serialize, Deserialize)]
enum Format {
    #[serde(rename = "truongcode.diagnostics.v1")]
    V1,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Platform {
    Mac,
    Windows,
    Other,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Host {
    Desktop,
    Preview,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Activity {
    Idle,
    Running,
    Cancelling,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Layout {
    Compact,
    Regular,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiagnosticCapture {
    format: Format,
    version: String,
    platform: Platform,
    runtime: Host,
    layout: Layout,
    activity: Activity,
    running: u16,
    warnings: u16,
    models: u16,
    agents: u16,
    lsp_errors: u16,
    lsp_warnings: u16,
    thinking: bool,
    caching: bool,
    fast: bool,
}

fn valid_version(version: &str) -> bool {
    version == "unavailable"
        || (version.len() <= 17
            && version.split('.').count() == 3
            && version.split('.').all(|part| {
                (1..=5).contains(&part.len())
                    && (part == "0" || !part.starts_with('0'))
                    && part.bytes().all(|byte| byte.is_ascii_digit())
            }))
}

fn decode(bytes: &[u8]) -> Result<DiagnosticCapture, &'static str> {
    if bytes.len() as u64 > MAX_BYTES {
        return Err(INVALID);
    }
    // Decode directly first to reject duplicate fields. Require the precise
    // JSON shape too: serde can also decode structs from positional arrays and
    // enums from objects, neither of which is part of the capture format.
    let data: DiagnosticCapture = serde_json::from_slice(bytes).map_err(|_| INVALID)?;
    if !valid_version(&data.version)
        || serde_json::from_slice::<serde_json::Value>(bytes).map_err(|_| INVALID)?
            != serde_json::to_value(&data).map_err(|_| INVALID)?
    {
        return Err(INVALID);
    }
    Ok(data)
}

fn valid_path(path: &Path) -> bool {
    local_file(path, "tcdiag")
}

fn local_file(path: &Path, extension: &str) -> bool {
    if !path.is_absolute()
        || !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case(extension))
        || path
            .file_name()
            .is_none_or(|name| name.to_string_lossy().contains(':'))
    {
        return false;
    }
    #[cfg(windows)]
    {
        // Reject device, network, alternate-stream and reserved paths before
        // probing metadata. The picker only accepts local drive paths.
        use std::path::{Component, Prefix};
        let Some(Component::Prefix(prefix)) = path.components().next() else {
            return false;
        };
        if !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
            || opencode_tools::path_guard::validate_windows_input(path, path).is_err()
        {
            return false;
        }
    }
    true
}

fn small_file(metadata: &Metadata, limit: u64) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return false;
        }
    }
    metadata.is_file() && metadata.len() <= limit
}

fn read_capture(path: &Path) -> Result<DiagnosticCapture, &'static str> {
    let bytes = read_local(path, "tcdiag", MAX_BYTES)?;
    decode(&bytes)
}

fn read_local(path: &Path, extension: &str, limit: u64) -> Result<Vec<u8>, &'static str> {
    if !local_file(path, extension)
        || !small_file(&fs::symlink_metadata(path).map_err(|_| INVALID)?, limit)
    {
        return Err(INVALID);
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path).map_err(|_| INVALID)?;
    if !small_file(&file.metadata().map_err(|_| INVALID)?, limit) {
        return Err(INVALID);
    }
    let mut data = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut data)
        .map_err(|_| INVALID)?;
    if data.len() as u64 > limit {
        return Err(INVALID);
    }
    Ok(data)
}

fn write_capture(path: &Path, data: &DiagnosticCapture) -> Result<(), &'static str> {
    if !valid_path(path) || !valid_version(&data.version) {
        return Err(SAVE_FAILED);
    }
    // Always re-encode the verified struct. Never write webview bytes directly.
    let bytes = serde_json::to_vec_pretty(data).map_err(|_| SAVE_FAILED)?;
    persist_private(path, &bytes)
}

fn persist_private(path: &Path, bytes: &[u8]) -> Result<(), &'static str> {
    persist_bounded(path, bytes, MAX_BYTES)
}

fn persist_bounded(path: &Path, bytes: &[u8], limit: u64) -> Result<(), &'static str> {
    if bytes.len() as u64 > limit {
        return Err(SAVE_FAILED);
    }
    let parent = path.parent().ok_or(SAVE_FAILED)?;
    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(|_| SAVE_FAILED)?;
    file.write_all(bytes)
        .and_then(|()| file.as_file().sync_all())
        .map_err(|_| SAVE_FAILED)?;
    file.persist_noclobber(path).map_err(|_| SAVE_FAILED)?;
    Ok(())
}

#[tauri::command]
pub async fn save_diagnostics_capture<R: Runtime>(
    webview: Webview<R>,
    capture: String,
) -> Result<bool, String> {
    if webview.label() != "main" {
        return Err(MAIN_ONLY.into());
    }
    // Bound and validate before showing a native dialog. Errors are static
    // and never include user data, names, paths or parser excerpts.
    let data = decode(capture.as_bytes())?;
    tokio::task::spawn_blocking(move || {
        let _lock = PICKER.try_lock().map_err(|_| SAVE_FAILED)?;
        let Some(file) = webview
            .dialog()
            .file()
            .set_parent(&webview.window())
            .set_title("Save diagnostics to a new file")
            .set_file_name("TruongCode.tcdiag")
            .add_filter("TruongCode diagnostics", &["tcdiag"])
            .blocking_save_file()
        else {
            return Ok(false);
        };
        let path = file.into_path().map_err(|_| SAVE_FAILED)?;
        write_capture(&path, &data)?;
        Ok(true)
    })
    .await
    .map_err(|_| SAVE_FAILED)?
}

#[tauri::command]
pub async fn open_diagnostics_capture<R: Runtime>(
    webview: Webview<R>,
) -> Result<Option<DiagnosticCapture>, String> {
    if webview.label() != "main" {
        return Err(MAIN_ONLY.into());
    }
    tokio::task::spawn_blocking(move || {
        let _lock = PICKER.try_lock().map_err(|_| INVALID)?;
        let Some(file) = webview
            .dialog()
            .file()
            .set_parent(&webview.window())
            .set_title("Open diagnostics")
            .add_filter("TruongCode diagnostics", &["tcdiag"])
            .blocking_pick_file()
        else {
            return Ok(None);
        };
        let path = file.into_path().map_err(|_| INVALID)?;
        Ok(Some(read_capture(&path)?))
    })
    .await
    .map_err(|_| INVALID)?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{invoke_ipc, mock_context_with_updater_plugin};
    use serde_json::{json, Value};
    use tauri::{test::mock_builder, WebviewWindowBuilder};

    pub(super) fn sample() -> Value {
        json!({
            "format": "truongcode.diagnostics.v1",
            "version": "0.88.3",
            "platform": "windows",
            "runtime": "desktop",
            "layout": "compact",
            "activity": "running",
            "running": 1,
            "warnings": 0,
            "models": 65535,
            "agents": 3,
            "lsp_errors": 2,
            "lsp_warnings": 1,
            "thinking": true,
            "caching": true,
            "fast": false,
        })
    }

    #[test]
    fn diagnostics_schema_rejects_unknown_fields_types_versions_duplicates_and_oversize() {
        let data = sample();
        let raw = data.to_string();
        let valid = decode(raw.as_bytes()).unwrap();
        assert_eq!(serde_json::to_value(valid).unwrap(), data);
        for (name, value) in [
            ("prompt", json!("private")),
            ("format", json!("truongcode.diagnostics.v2")),
            ("platform", json!("custom")),
            ("runtime", json!({"desktop": null})),
            ("activity", json!(3)),
            ("layout", json!(null)),
            ("version", json!("1.2.3+private")),
            ("version", json!("00.1.2")),
            ("version", json!("1.2.123456")),
            ("agents", json!(-1)),
            ("models", json!(1.5)),
            ("running", json!(65536)),
            ("fast", json!("true")),
        ] {
            let mut invalid = data.clone();
            invalid[name] = value;
            assert_eq!(decode(invalid.to_string().as_bytes()).err(), Some(INVALID));
        }
        let mut missing = data;
        missing.as_object_mut().unwrap().remove("activity");
        assert_eq!(decode(missing.to_string().as_bytes()).err(), Some(INVALID));
        let duplicate = raw.replacen('{', "{\"running\":1,", 1);
        assert_eq!(decode(duplicate.as_bytes()).err(), Some(INVALID));
        assert_eq!(decode(&[0xff]).err(), Some(INVALID));
        let mut large = raw.into_bytes();
        large.resize(MAX_BYTES as usize + 1, b' ');
        assert_eq!(decode(&large).err(), Some(INVALID));
    }

    #[test]
    fn diagnostics_files_are_bounded_private_new_and_read_only_on_open() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("sample.tcdiag");
        let data = decode(sample().to_string().as_bytes()).unwrap();
        write_capture(&path, &data).unwrap();
        let mut changed = decode(sample().to_string().as_bytes()).unwrap();
        changed.version = "unavailable".into();
        assert_eq!(write_capture(&path, &changed), Err(SAVE_FAILED));
        let loaded = read_capture(&path).unwrap();
        assert_eq!(serde_json::to_value(loaded).unwrap(), sample());
        assert!(!valid_path(Path::new("relative.tcdiag")));
        for name in ["wrong.exe", "missing", "test:ads.tcdiag"] {
            assert_eq!(
                write_capture(&folder.path().join(name), &data),
                Err(SAVE_FAILED)
            );
        }
        #[cfg(windows)]
        for name in ["NUL.tcdiag", "COM9.tcdiag", "LPT³.tcdiag"] {
            assert!(!valid_path(&folder.path().join(name)));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::{symlink, PermissionsExt};
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
            let link = folder.path().join("link.tcdiag");
            symlink(&path, &link).unwrap();
            assert_eq!(read_capture(&link).err(), Some(INVALID));
            assert_eq!(write_capture(&link, &changed), Err(SAVE_FAILED));
        }
        let directory = folder.path().join("folder.tcdiag");
        fs::create_dir(&directory).unwrap();
        assert_eq!(read_capture(&directory).err(), Some(INVALID));
        let mut oversized = sample().to_string().into_bytes();
        oversized.resize(MAX_BYTES as usize + 1, b' ');
        fs::write(&path, oversized).unwrap();
        assert_eq!(read_capture(&path).err(), Some(INVALID));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn diagnostics_ipc_forbids_secondary_webviews_and_invalid_saves_before_picking() {
        let app = crate::with_commands(mock_builder())
            .build(mock_context_with_updater_plugin())
            .unwrap();
        let child = WebviewWindowBuilder::new(&app, "browser-1", Default::default())
            .build()
            .unwrap();
        let main = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        let args = json!({"capture": sample().to_string()});
        for command in [
            "save_diagnostics_capture",
            "open_diagnostics_capture",
            "save_diagnostics_replay",
            "open_diagnostics_replay",
            "preview_support_log",
        ] {
            assert_eq!(
                invoke_ipc(&child, command, args.clone()),
                Err(json!(MAIN_ONLY))
            );
        }
        assert_eq!(
            invoke_ipc(
                &main,
                "save_diagnostics_replay",
                json!({"replay":sample().to_string()})
            ),
            Err(json!(replay::INVALID_REPLAY))
        );
        let preview = invoke_ipc(&main, "preview_support_log", args.clone()).unwrap();
        let ticket = json!({"ticket":preview["ticket"]});
        for command in ["save_support_log", "discard_support_log"] {
            assert_eq!(
                invoke_ipc(&child, command, ticket.clone()),
                Err(json!(MAIN_ONLY))
            );
        }
        invoke_ipc(&main, "discard_support_log", ticket.clone()).unwrap();
        assert!(invoke_ipc(&main, "save_support_log", ticket).is_err());
        let mut invalid = sample();
        invalid["workspace"] = json!("PRIVATE");
        let args = json!({"capture": invalid.to_string()});
        assert_eq!(
            invoke_ipc(&main, "preview_support_log", args.clone()),
            Err(json!(INVALID))
        );
        assert_eq!(
            invoke_ipc(&main, "save_diagnostics_capture", args),
            Err(json!(INVALID))
        );
    }
}
