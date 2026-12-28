//! Safe on-disk writer for session JSON exports (T20).
//!
//! The frontend gets the pretty, deterministic export payload from
//! `export_session_json` and hands it to `write_session_export` after the user
//! picks a destination in the native save dialog. This module is deliberately
//! narrow: it only writes valid UTF-8 JSON to an absolute `.json` path whose
//! parent directory already exists, never targets a directory, caps the
//! payload size and replaces the destination atomically through a
//! same-directory temp file. A failed write therefore never truncates an
//! existing export, and no temp files are left behind on the error paths we
//! can clean up.
//!
//! No runtime state is needed here, so the writer is a plain sync function and
//! can be unit-tested with `tempfile::TempDir` without booting the host.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use uuid::Uuid;

/// Maximum accepted export payload (32 MiB). Larger payloads are rejected
/// before any filesystem work starts.
pub const MAX_SESSION_EXPORT_BYTES: usize = 32 * 1024 * 1024;

/// Resolve and validate the user-selected export path.
///
/// * The path must be absolute and name a file (no trailing separator).
/// * A missing extension gets `.json` appended; `.json` (any case) is kept;
///   any other extension is rejected so an export never silently lands in a
///   non-JSON file.
/// * The final path must not be an existing directory or other non-file.
/// * The parent must already exist and be a directory.
pub fn resolve_export_path(raw: &str) -> Result<PathBuf, String> {
    if raw.trim().is_empty() {
        return Err("Choose a file path for the session export.".to_owned());
    }
    if raw.contains('\0') {
        return Err("The export path is invalid.".to_owned());
    }
    let path = Path::new(raw);
    if !path.is_absolute() {
        return Err("Choose an absolute path for the session export.".to_owned());
    }
    if path.file_name().is_none() {
        return Err("Choose a file name for the session export.".to_owned());
    }
    let resolved = match path.extension() {
        Some(extension) if extension.eq_ignore_ascii_case("json") => path.to_path_buf(),
        Some(extension) if !extension.is_empty() => {
            return Err(format!(
                "Choose a .json file for the session export (got .{}).",
                extension.to_string_lossy()
            ));
        }
        _ => {
            let mut name = path.as_os_str().to_os_string();
            name.push(".json");
            PathBuf::from(name)
        }
    };
    match fs::metadata(&resolved) {
        Ok(metadata) if metadata.is_dir() => {
            return Err(format!(
                "Cannot save the session export to {}: that path is a directory.",
                resolved.display()
            ));
        }
        Ok(metadata) if !metadata.is_file() => {
            return Err(format!(
                "Cannot save the session export to {}: that path is not a regular file.",
                resolved.display()
            ));
        }
        Ok(_) | Err(_) => {}
    }
    let parent = resolved.parent().ok_or_else(|| {
        "Choose a file inside an existing folder for the session export.".to_owned()
    })?;
    match fs::metadata(parent) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => {
            return Err(format!(
                "Could not save the session export: {} is not a folder.",
                parent.display()
            ));
        }
        Err(_) => {
            return Err(format!(
                "Could not save the session export: the folder {} does not exist.",
                parent.display()
            ));
        }
    }
    Ok(resolved)
}

/// Validate `json`, then atomically write it to `raw_path` (see
/// [`resolve_export_path`]). Returns the final path actually written (with
/// `.json` appended when the selected path had no extension).
///
/// The destination is replaced by renaming a freshly written, fsynced temp
/// file in the same directory, so readers never observe a partial export and
/// an existing file survives a failed write untouched.
pub fn write_session_export_file(raw_path: &str, json: &str) -> Result<PathBuf, String> {
    if json.trim().is_empty() {
        return Err("The session export is empty.".to_owned());
    }
    if json.len() > MAX_SESSION_EXPORT_BYTES {
        return Err(format!(
            "The session export is too large to save ({} MiB limit).",
            MAX_SESSION_EXPORT_BYTES / (1024 * 1024)
        ));
    }
    let payload = serde_json::from_str::<serde_json::Value>(json)
        .map_err(|_| "The session export is not valid JSON.".to_owned())?;
    // Session exports with recordings always use the native Save As path.
    // Check the actual wire envelope, never arbitrary text or tool arguments.
    if payload
        .get("messages")
        .and_then(|m| m.as_array())
        .is_some_and(|messages| {
            messages.iter().any(|message| {
                message
                    .get("parts")
                    .and_then(|p| p.as_array())
                    .is_some_and(|parts| {
                        parts.iter().any(|part| {
                            part.get("type").and_then(|v| v.as_str()) == Some("recording")
                        })
                    })
            })
        })
    {
        return Err("Use Save As to save a session with recordings.".to_owned());
    }
    drop(payload);
    let path = resolve_export_path(raw_path)?;
    let parent = path.parent().ok_or_else(|| {
        "Choose a file inside an existing folder for the session export.".to_owned()
    })?;
    let file_name = path
        .file_name()
        .ok_or_else(|| "Choose a file name for the session export.".to_owned())?;
    let temp_path = parent.join(format!(
        ".{}.{}.tmp",
        file_name.to_string_lossy(),
        Uuid::new_v4()
    ));
    let write_result = (|| -> std::io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)?;
        file.write_all(json.as_bytes())?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(error) = write_result {
        let _ = fs::remove_file(&temp_path);
        return Err(format!(
            "Could not write the session export to {}: {error}",
            parent.display()
        ));
    }
    if let Err(error) = fs::rename(&temp_path, &path) {
        let _ = fs::remove_file(&temp_path);
        return Err(format!(
            "Could not save the session export to {}: {error}",
            path.display()
        ));
    }
    Ok(path)
}

/// Save a native, validated recording export into a new local file only.
/// The destination comes directly from the Save As dialog. Never use the
/// webview-controlled legacy replacement writer for recording bytes.
pub(crate) fn write_recorded_session(path: &Path, body: &[u8]) -> Result<String, String> {
    write_new_json(
        path,
        body,
        "Could not save the recorded session.",
        || Ok(()),
    )
}

/// Save a bounded native JSON payload. Repeat the caller's owner check after
/// flushing the temp file, immediately before the no-clobber commit.
pub(crate) fn write_new_json(
    path: &Path,
    body: &[u8],
    failed: &'static str,
    validate: impl FnOnce() -> Result<(), String>,
) -> Result<String, String> {
    use crate::attachments::recording::check_spelling;
    const INVALID: &str = "Choose a new local .json file.";
    if body.is_empty() || body.len() > MAX_SESSION_EXPORT_BYTES {
        return Err(failed.into());
    }
    // Reject directory syntax before adding a default extension.
    check_spelling(path).map_err(|_| INVALID)?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or(INVALID)?;
    if name.contains([':', '\\'])
        || name.chars().any(char::is_control)
        || name.ends_with(['.', ' '])
    {
        return Err(INVALID.into());
    }
    let path = match path.extension() {
        None => path.with_extension("json"),
        Some(ext) if ext.eq_ignore_ascii_case("json") => path.to_path_buf(),
        _ => return Err(INVALID.into()),
    };
    write_new_local(&path, body, INVALID, failed, validate)?;
    Ok(path.to_string_lossy().into_owned())
}

/// Write only to a new local path selected by the native save dialog.
/// Callers validate the extension and size for their own export type.
pub(crate) fn write_new_local(
    path: &Path,
    body: &[u8],
    invalid: &'static str,
    failed: &'static str,
    validate: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    use crate::attachments::recording::checked_parent;
    use crate::worktrees::WorkspaceDirectory;
    let parent = path.parent().ok_or(invalid)?;
    #[cfg(not(windows))]
    let directory = {
        checked_parent(path).map_err(|_| invalid)?;
        WorkspaceDirectory::open(parent).map_err(|_| invalid)?
    };
    #[cfg(windows)]
    let (_pins, directory) = {
        let (root, relative) = checked_parent(path).map_err(|_| invalid)?;
        // Hold the exact selected chain first. WorkspaceDirectory compares
        // ordinary drive paths, while a native picker can also return the
        // verbatim form. Preserve the selection for all file operations.
        let pins =
            opencode_storage::guarded_file::pin_local_parent(&root, relative).ok_or(invalid)?;
        let verified =
            opencode_tui::runtime::canonicalize_workspace(parent).map_err(|_| invalid)?;
        (
            pins,
            WorkspaceDirectory::open(&verified).map_err(|_| invalid)?,
        )
    };
    if !matches!(fs::symlink_metadata(path),Err(error) if error.kind()==std::io::ErrorKind::NotFound)
    {
        return Err(invalid.into());
    }
    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(|_| failed)?;
    if !directory.is_current() {
        return Err(invalid.into());
    }
    file.write_all(body)
        .and_then(|()| file.as_file().sync_all())
        .map_err(|_| failed)?;
    validate()?;
    checked_parent(path).map_err(|_| invalid)?;
    if !directory.is_current() {
        return Err(invalid.into());
    }
    file.persist_noclobber(path)
        .map_err(|error| match error.error.kind() {
            std::io::ErrorKind::AlreadyExists => invalid,
            _ => failed,
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn replacement_writer_rejects_typed_recordings_before_checking_paths() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("keep.json");
        fs::write(&file, b"original").unwrap();
        let nested = json!({"type":"recording","data":"private","name":"private.wav"});
        let plain = json!({"type":"tool_call","arguments":nested});
        let raw = json!({"messages":[{"parts":[plain]}, {"parts":[{"type":"text","text":"recording"},nested]}]});
        for path in [file.to_str().unwrap(), "relative.json"] {
            let err = write_session_export_file(path, &raw.to_string()).unwrap_err();
            assert_eq!(err, "Use Save As to save a session with recordings.");
        }
        assert_eq!(fs::read(&file).unwrap(), b"original");
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
        let ok = json!({"messages":[{"parts":[plain]}]}).to_string();
        write_session_export_file(file.to_str().unwrap(), &ok).unwrap();
        assert_eq!(fs::read_to_string(file).unwrap(), ok);
    }
}
