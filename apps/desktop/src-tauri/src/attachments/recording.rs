//! Explicit recording input. Picker paths and in-memory drops share a
//! bounded container check. No player, codec subprocess, URL or path lookup
//! is involved in drop inspection.

use opencode_core::{
    agent::{RecordingAttachment, UserAttachment},
    recording::{
        recording_mime_for_extension, recording_mime_for_file, sanitize_recording_name,
        validate_recording_payload, RecordingError, MAX_ENCODED_RECORDING_LEN, MAX_RECORDING_BYTES,
    },
};
use std::path::{Component, Path};

use super::AttachmentInput;

pub(crate) const INVALID: &str = "Choose a supported audio or video file.";
pub(crate) const TOO_LARGE: &str = "This recording exceeds the 16 MiB limit.";
pub(crate) const TOO_MANY: &str = "Attach at most 4 recordings per message.";
const UNREADABLE: &str = "Could not read that recording.";

#[derive(serde::Serialize)]
pub(crate) struct RecordingInfo {
    media_type: &'static str,
    name: String,
    size: usize,
}

#[derive(serde::Serialize)]
pub(crate) struct ReadRecordingAttachment {
    #[serde(flatten)]
    info: RecordingInfo,
    data: String,
}

fn invalid(error: RecordingError) -> String {
    if error == RecordingError::TooLarge {
        TOO_LARGE
    } else {
        INVALID
    }
    .to_owned()
}

pub(super) fn validate(
    mime: &str,
    input: AttachmentInput,
) -> Result<(UserAttachment, usize), String> {
    let name = sanitize_recording_name(mime, input.name.as_deref());
    let size = if Path::new(&name)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("m4v"))
    {
        // A pending attachment can outlive the original picker. Recheck its
        // container and canonical MIME on send, just as on a fresh drop.
        let checked = inspect(&name, &input.data)?;
        if checked.media_type != mime {
            return Err(INVALID.into());
        }
        checked.size
    } else {
        validate_recording_payload(mime, &input.data).map_err(invalid)?
    };
    Ok((
        UserAttachment::Recording(RecordingAttachment {
            media_type: mime.to_owned(),
            name: Some(name),
            data: input.data,
        }),
        size,
    ))
}

fn extension(name: &str) -> Result<&str, &'static str> {
    if name.len() > 4096 || name.contains('\0') {
        return Err(INVALID);
    }
    let base = name.rsplit(['/', '\\']).next().ok_or(INVALID)?;
    let extension = Path::new(base)
        .extension()
        .and_then(|ext| ext.to_str())
        .ok_or(INVALID)?;
    recording_mime_for_extension(extension).ok_or(INVALID)?;
    Ok(extension)
}

fn describe(name: &str, extension: &str, bytes: &[u8]) -> Result<RecordingInfo, String> {
    let media_type = recording_mime_for_file(extension, bytes).map_err(invalid)?;
    Ok(RecordingInfo {
        name: sanitize_recording_name(media_type, Some(name)),
        media_type,
        size: bytes.len(),
    })
}

pub(crate) fn inspect(name: &str, data: &str) -> Result<RecordingInfo, String> {
    let ext = extension(name)?;
    if data.len() > MAX_ENCODED_RECORDING_LEN {
        return Err(TOO_LARGE.into());
    }
    let bytes = opencode_core::decode_base64(data).map_err(|_| INVALID)?;
    if bytes.len() > MAX_RECORDING_BYTES {
        return Err(TOO_LARGE.into());
    }
    describe(name, ext, &bytes)
}

fn regular_metadata(path: &Path) -> Result<std::fs::Metadata, &'static str> {
    let meta = path.symlink_metadata().map_err(|_| UNREADABLE)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(UNREADABLE);
        }
    }
    Ok(meta)
}

/// Reject ambiguous spellings before Path components or a default extension
/// can silently erase a dot segment supplied by the picker.
pub(crate) fn check_spelling(path: &Path) -> Result<(), &'static str> {
    let raw = path.to_str().ok_or(UNREADABLE)?;
    if !path.is_absolute() || raw.ends_with(['/', '\\']) || raw.contains('\0') || raw.len() > 32_768
    {
        return Err(UNREADABLE);
    }
    if raw
        .split(|ch| ch == '/' || (cfg!(windows) && ch == '\\'))
        .any(|part| matches!(part, "." | ".."))
    {
        return Err(UNREADABLE);
    }
    #[cfg(windows)]
    {
        use std::path::Prefix;
        if !matches!(path.components().next(), Some(Component::Prefix(prefix))
            if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
            || opencode_tools::path_guard::validate_windows_input(path, path).is_err()
        {
            return Err(UNREADABLE);
        }
    }
    Ok(())
}

/// Restrict both native dialogs to local files with an existing, plain
/// parent chain. Verify the selected file separately when reading.
pub(crate) fn checked_parent(path: &Path) -> Result<(std::path::PathBuf, &Path), &'static str> {
    check_spelling(path)?;
    let root = path.ancestors().last().ok_or(UNREADABLE)?;
    let relative = path.strip_prefix(root).map_err(|_| UNREADABLE)?;
    if !relative
        .components()
        .all(|part| matches!(part, Component::Normal(_)))
    {
        return Err(UNREADABLE);
    }
    // Start at the filesystem root. Canonicalizing the selected parent
    // itself would admit a symlinked ancestor or Windows junction.
    let root = root.canonicalize().map_err(|_| UNREADABLE)?;
    let mut cursor = root.clone();
    for part in relative.parent().ok_or(UNREADABLE)?.iter() {
        cursor.push(part);
        if !regular_metadata(&cursor)?.is_dir() {
            return Err(UNREADABLE);
        }
    }
    Ok((root, relative))
}

pub(crate) fn read(raw: &str) -> Result<ReadRecordingAttachment, String> {
    let path = Path::new(raw);
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or(INVALID)?;
    let ext = extension(name)?;
    let (root, relative) = checked_parent(path)?;
    let meta = regular_metadata(&root.join(relative))?;
    if !meta.is_file() {
        return Err(UNREADABLE.into());
    }
    if meta.len() > MAX_RECORDING_BYTES as u64 {
        return Err(TOO_LARGE.into());
    }
    // The no-follow reader pins each component and compares the file
    // identity around the bounded read, even if it changed since stat.
    let bytes = opencode_storage::guarded_file::read_regular_prefix(
        &root,
        relative,
        MAX_RECORDING_BYTES + 1,
    )
    .ok_or(UNREADABLE)?;
    if bytes.len() > MAX_RECORDING_BYTES {
        return Err(TOO_LARGE.into());
    }
    let info = describe(name, ext, &bytes)?;
    Ok(ReadRecordingAttachment {
        info,
        data: opencode_core::encode_base64(&bytes),
    })
}

pub(crate) async fn process<T: Send + 'static>(
    check: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    // A large batch of IPC calls must not create an unbounded queue
    // retaining the base64 for every pending drop.
    static SLOTS: tokio::sync::Semaphore =
        tokio::sync::Semaphore::const_new(opencode_core::recording::MAX_MESSAGE_RECORDINGS);
    let permit = SLOTS.try_acquire().map_err(|_| UNREADABLE)?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        check()
    })
    .await
    .map_err(|_| UNREADABLE)?
}
