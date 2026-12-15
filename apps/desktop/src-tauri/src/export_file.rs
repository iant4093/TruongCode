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
    if serde_json::from_str::<serde_json::Value>(json).is_err() {
        return Err("The session export is not valid JSON.".to_owned());
    }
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
