//! Explicit user-supplied `run --file` paths. Only the sanitized basename
//! enters history. Never interpret prompt text, URLs or stdin as file paths.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use opencode_core::agent::{
    DocumentAttachment, ImageAttachment, RecordingAttachment, UserAttachment,
};
use opencode_core::document::{
    is_pdf_bytes, sanitize_document_name, MAX_DOCUMENT_BYTES, MAX_MESSAGE_ATTACHMENTS,
    MAX_MESSAGE_IMAGES, MAX_MESSAGE_IMAGE_BYTES, MAX_MESSAGE_TOTAL_ATTACHMENT_BYTES,
    MAX_MESSAGE_TOTAL_IMAGE_BYTES, PDF_MEDIA_TYPE,
};
use opencode_core::image::{encode_base64, image_mime_for_bytes, sanitize_image_name};
use opencode_core::recording::{
    recording_kind, recording_mime_for_extension, recording_mime_for_file, sanitize_recording_name,
    MAX_MESSAGE_RECORDINGS, MAX_RECORDING_BYTES,
};
use opencode_core::{MessagePart, Role};

use super::{CliError, RunStage};

/// Recognized media must always take the strict binary validation path.
pub(super) fn media_type(path: &Path) -> Option<&'static str> {
    let extension = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    Some(match extension.to_ascii_lowercase().as_str() {
        "pdf" => PDF_MEDIA_TYPE,
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        _ => return recording_mime_for_extension(extension),
    })
}

pub(crate) fn recording_path(path: &Path) -> bool {
    media_type(path).and_then(recording_kind).is_some()
}

/// Keep local validation details, but never copy a path from an OS diagnostic.
pub(super) fn read_reason(error: io::Error) -> String {
    match error.kind() {
        io::ErrorKind::NotFound => "file not found".into(),
        io::ErrorKind::PermissionDenied => "permission denied".into(),
        io::ErrorKind::InvalidData | io::ErrorKind::Other if error.raw_os_error().is_none() => {
            error.to_string()
        }
        _ => error.kind().to_string(),
    }
}

/// Stage only the media from the original --file selections. Text and
/// folder listings have already been validated and count toward the budget.
pub(super) fn load(
    paths: &[PathBuf],
    context_bytes: usize,
    mut compatibility: Option<&mut RunStage>,
) -> Result<Vec<UserAttachment>, CliError> {
    if paths.len() > MAX_MESSAGE_ATTACHMENTS {
        return Err(too_many());
    }
    let mut staged = PendingFiles::default();
    for (index, path) in paths.iter().enumerate() {
        if media_type(path).is_some() {
            staged.append(path).map_err(|error| {
                if let Some(stage) = compatibility.as_deref_mut() {
                    *stage = RunStage::File(index + 1);
                }
                CliError::Message(format!("cannot attach --file #{} ({error})", index + 1))
            })?;
        }
    }
    if context_bytes > staged.remaining_budget().0 {
        return Err(CliError::Message(
            "Text and media attachments exceed 20 MiB in total.".into(),
        ));
    }
    Ok(staged.take())
}

/// Own the validated snapshot of each explicitly selected local file. Paths
/// are discarded at staging time. No send or removal reopens the other files.
#[derive(Default)]
pub(crate) struct PendingFiles {
    files: Vec<(UserAttachment, usize)>,
    batch: uuid::Uuid,
}

impl std::fmt::Debug for PendingFiles {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingFiles")
            .field("count", &self.files.len())
            .finish()
    }
}

/// A freshly encoded clipboard PNG. Keep both fields private so the
/// accounting cannot diverge from the bytes staged on the worker.
pub(crate) struct ClipboardImage {
    file: UserAttachment,
    size: usize,
}

/// File selection and byte validation happen off the input loop. Only the
/// original attachment batch can accept the verified, bounded result.
pub(crate) struct ReviewedFile {
    batch: uuid::Uuid,
    file: UserAttachment,
    size: usize,
}

impl ClipboardImage {
    pub(crate) fn from_png(png: &[u8]) -> Result<Self, &'static str> {
        if png.len() > MAX_MESSAGE_IMAGE_BYTES || image_mime_for_bytes(png) != Some("image/png") {
            return Err("Clipboard image is invalid or too large.");
        }
        Ok(Self {
            file: UserAttachment::Image(ImageAttachment {
                media_type: "image/png".into(),
                data: encode_base64(png),
                name: Some("clipboard.png".into()),
            }),
            size: png.len(),
        })
    }

    pub(crate) fn attachment(&self) -> &UserAttachment {
        &self.file
    }
}

impl PendingFiles {
    /// A preview belongs to one exact staging operation, even when two
    /// different drafts happen to contain identical names and bytes.
    pub(crate) fn batch_id(&self) -> uuid::Uuid {
        self.batch
    }

    fn stage(&mut self, file: UserAttachment, size: usize) {
        self.files.push((file, size));
        self.batch = uuid::Uuid::new_v4();
    }

    /// Restore stored bytes without resolving names or reopening any file.
    /// The import validator checks every signature, base64 payload, name,
    /// per-file cap and aggregate budget before anything becomes a draft.
    pub(crate) fn from_stored_media(mut parts: Vec<MessagePart>) -> Result<Self, &'static str> {
        const INVALID: &str = "A saved attachment is missing or invalid. The chat was not forked.";
        if parts.iter().any(|part| {
            !matches!(
                part,
                MessagePart::Image { .. }
                    | MessagePart::Document { .. }
                    | MessagePart::Recording { .. }
            )
        }) {
            return Err(INVALID);
        }
        super::transfer::validate_parts(
            1,
            Role::User,
            &mut parts,
            &std::collections::HashMap::new(),
        )
        .map_err(|_| INVALID)?;
        let mut files = Self::default();
        // Strict padded base64 was already decoded by validate_parts.
        let size = |data: &str| {
            data.len() / 4 * 3
                - usize::from(data.ends_with('='))
                - usize::from(data.ends_with("=="))
        };
        for part in parts {
            let (file, bytes) = match part {
                MessagePart::Image {
                    media_type,
                    data,
                    name,
                } => {
                    let bytes = size(&data);
                    (
                        UserAttachment::Image(ImageAttachment {
                            media_type,
                            data,
                            name,
                        }),
                        bytes,
                    )
                }
                MessagePart::Document {
                    media_type,
                    data,
                    name,
                } => {
                    let bytes = size(&data);
                    (
                        UserAttachment::Document(DocumentAttachment {
                            media_type,
                            data,
                            name,
                        }),
                        bytes,
                    )
                }
                MessagePart::Recording {
                    media_type,
                    data,
                    name,
                } => {
                    let bytes = size(&data);
                    (
                        UserAttachment::Recording(RecordingAttachment {
                            media_type,
                            data,
                            name,
                        }),
                        bytes,
                    )
                }
                _ => return Err(INVALID),
            };
            files.stage(file, bytes);
        }
        Ok(files)
    }

    pub(crate) fn iter(&self) -> impl ExactSizeIterator<Item = &UserAttachment> {
        self.files.iter().map(|(file, _)| file)
    }

    pub(crate) fn has_recordings(&self) -> bool {
        self.iter()
            .any(|file| matches!(file, UserAttachment::Recording(_)))
    }

    pub(crate) fn remove(&mut self, index: usize) -> bool {
        if index >= self.files.len() {
            return false;
        }
        self.files.remove(index);
        self.batch = uuid::Uuid::new_v4();
        true
    }

    pub(crate) fn take(&mut self) -> Vec<UserAttachment> {
        self.batch = uuid::Uuid::nil();
        self.files.drain(..).map(|(file, _)| file).collect()
    }

    fn remaining_budget(&self) -> (usize, usize, usize) {
        let mut remaining = MAX_MESSAGE_TOTAL_ATTACHMENT_BYTES;
        let mut image_remaining = MAX_MESSAGE_TOTAL_IMAGE_BYTES;
        let mut images = 0;
        for (file, size) in &self.files {
            remaining -= size;
            if matches!(file, UserAttachment::Image(_)) {
                image_remaining -= size;
                images += 1;
            }
        }
        (remaining, image_remaining, images)
    }

    pub(crate) fn clipboard_image_limit(&self) -> Result<usize, &'static str> {
        let (remaining, image_remaining, images) = self.remaining_budget();
        let limit = remaining.min(image_remaining).min(MAX_MESSAGE_IMAGE_BYTES);
        if self.files.len() >= MAX_MESSAGE_ATTACHMENTS || images >= MAX_MESSAGE_IMAGES || limit == 0
        {
            return Err("Attachment limit reached. Use /detach before pasting another image.");
        }
        Ok(limit)
    }

    pub(crate) fn append_clipboard_image(
        &mut self,
        image: ClipboardImage,
    ) -> Result<(), &'static str> {
        if image.size > self.clipboard_image_limit()? {
            return Err("Clipboard image exceeds the remaining attachment budget.");
        }
        self.stage(image.file, image.size);
        Ok(())
    }

    pub(crate) fn append(&mut self, path: &Path) -> Result<(), CliError> {
        if recording_path(path) {
            if self.files.len() >= MAX_MESSAGE_ATTACHMENTS {
                return Err(too_many());
            }
            return self.append_recording(path, self.remaining_budget().0.min(MAX_RECORDING_BYTES));
        }
        let (mime, limit) = self.image_or_document(path)?;
        let bytes =
            read_bounded(path, limit).map_err(|error| CliError::Message(read_reason(error)))?;
        let file = Self::validate_file(path, mime, &bytes)?;
        self.stage(file, bytes.len());
        Ok(())
    }

    /// Read only a previously authorized handle. No path is reopened and
    /// no attachment is staged until the host has rechecked the review.
    pub(crate) fn prepare_review(
        &self,
        path: &Path,
    ) -> Option<impl FnOnce(&File) -> Option<ReviewedFile> + Send + 'static> {
        let (mime, limit) = self.image_or_document(path).ok()?;
        let batch = self.batch;
        let path = path.to_owned();
        Some(move |file: &File| {
            let bytes = read_opened(file, limit).ok()?;
            Some(ReviewedFile {
                batch,
                file: Self::validate_file(&path, mime, &bytes).ok()?,
                size: bytes.len(),
            })
        })
    }

    pub(crate) fn accept_review(&mut self, result: ReviewedFile) -> bool {
        if self.batch != result.batch {
            return false;
        }
        self.stage(result.file, result.size);
        true
    }

    pub(crate) fn image_or_document(&self, path: &Path) -> Result<(&'static str, usize), CliError> {
        if self.files.len() >= MAX_MESSAGE_ATTACHMENTS {
            return Err(too_many());
        }
        let (remaining, image_remaining, images) = self.remaining_budget();
        let invalid = |message: &str| CliError::Message(message.to_owned());
        let mime = media_type(path)
            .filter(|mime| recording_kind(mime).is_none())
            .ok_or_else(|| invalid("expected a PNG, JPEG, WebP, GIF, PDF, audio or video file"))?;
        let limit = if mime == PDF_MEDIA_TYPE {
            MAX_DOCUMENT_BYTES
        } else {
            if images >= MAX_MESSAGE_IMAGES {
                return Err(invalid(&format!(
                    "attach at most {MAX_MESSAGE_IMAGES} images per message"
                )));
            }
            MAX_MESSAGE_IMAGE_BYTES.min(image_remaining)
        };
        Ok((mime, limit.min(remaining)))
    }

    fn validate_file(path: &Path, mime: &str, bytes: &[u8]) -> Result<UserAttachment, CliError> {
        let invalid = |message: &str| CliError::Message(message.to_owned());
        let name = path.file_name().and_then(|s| s.to_str());
        let attachment = if mime == PDF_MEDIA_TYPE {
            if !is_pdf_bytes(bytes) {
                return Err(invalid("missing a valid PDF header"));
            }
            UserAttachment::Document(DocumentAttachment {
                media_type: mime.to_owned(),
                data: encode_base64(bytes),
                name: Some(sanitize_document_name(name)),
            })
        } else {
            if image_mime_for_bytes(bytes) != Some(mime) {
                return Err(invalid("image data does not match the file extension"));
            }
            UserAttachment::Image(ImageAttachment {
                media_type: mime.to_owned(),
                data: encode_base64(bytes),
                name: sanitize_image_name(name),
            })
        };
        Ok(attachment)
    }

    // No filesystem path or file contents in diagnostics. Reuse the
    // context reader's no-follow handles and stable file identity checks.
    fn append_recording(&mut self, path: &Path, limit: usize) -> Result<(), CliError> {
        use crate::local_context::{file, validate_user_path};
        if self
            .iter()
            .filter(|file| matches!(file, UserAttachment::Recording(_)))
            .count()
            >= MAX_MESSAGE_RECORDINGS
        {
            return Err(CliError::Message(format!(
                "Attach at most {MAX_MESSAGE_RECORDINGS} audio or video files per message."
            )));
        }
        let unavailable = || {
            CliError::Message(
                "Select an unchanged regular recording file through a local path without links."
                    .into(),
            )
        };
        let extension = path
            .extension()
            .and_then(|s| s.to_str())
            .ok_or_else(unavailable)?;
        validate_user_path(path).map_err(|_| unavailable())?;
        let absolute = std::path::absolute(path).map_err(|_| unavailable())?;
        let selected = file::stamp(&absolute, false).map_err(|_| unavailable())?;
        if selected.length > limit as u64 {
            return Err(CliError::Message(format!(
                "Recording exceeds the remaining attachment budget ({limit} bytes)."
            )));
        }
        let opened = file::open(&absolute, false).map_err(|_| unavailable())?;
        file::verify(&absolute, &opened, selected).map_err(|_| unavailable())?;
        let bytes = read_opened(&opened, limit).map_err(|_| unavailable())?;
        file::verify(&absolute, &opened, selected).map_err(|_| unavailable())?;
        let mime = recording_mime_for_file(extension, &bytes)
            .map_err(|error| CliError::Message(error.to_string()))?;
        let name = path.file_name().and_then(|s| s.to_str());
        self.stage(
            UserAttachment::Recording(RecordingAttachment {
                media_type: mime.into(),
                name: Some(sanitize_recording_name(mime, name)),
                data: encode_base64(&bytes),
            }),
            bytes.len(),
        );
        Ok(())
    }
}

fn too_many() -> CliError {
    CliError::Message(format!(
        "attach at most {MAX_MESSAGE_ATTACHMENTS} files per message"
    ))
}

pub(crate) fn read_bounded(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    crate::local_context::validate_user_path(path)?;
    // Check before opening to avoid blocking on a FIFO, then check the
    // opened file as well. Reject symlinks at the selected filename.
    let selected = fs::symlink_metadata(path)?;
    if !selected.is_file() || crate::local_context::is_link(&selected) {
        return Err(io::Error::other("expected a regular file"));
    }
    let mut options = File::options();
    options.read(true);
    // A FIFO swapped in after the metadata check must not block the client.
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || crate::local_context::is_link(&metadata) {
        return Err(io::Error::other("expected a regular file"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (selected.dev(), selected.ino()) != (metadata.dev(), metadata.ino()) {
            return Err(io::Error::other("selected file changed while opening"));
        }
    }
    read_opened(&file, limit)
}

/// Read from an already verified handle. Callers opening workspace files
/// must guard the target and apply read permissions before accessing bytes.
pub(crate) fn read_opened(file: &File, limit: usize) -> io::Result<Vec<u8>> {
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::other("expected a regular file"));
    }
    let too_large = || io::Error::other(format!("file too large (up to {limit} bytes available)"));
    if metadata.len() > limit as u64 {
        return Err(too_large());
    }
    // Enforce the remaining per-file and per-message budget even if the
    // file grows after stat. The extra byte distinguishes overflow from EOF.
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(too_large());
    }
    if bytes.is_empty() {
        return Err(io::Error::other("file is empty"));
    }
    Ok(bytes)
}

#[cfg(test)]
pub(crate) mod recording_fixture {
    pub(crate) const WAVE:&[u8]=b"RIFF\x26\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\x02\0\0\0\0\0";
    pub(crate) const VIDEO:&[u8]=b"\x1A\x45\xDF\xA3\x87\x42\x82\x84webm\x18\x53\x80\x67\xff\x16\x54\xae\x6b\x85\xae\x83\x83\x81\x01\x1f\x43\xb6\x75\x81\x00";
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn m4v_paths_stage_only_checked_video_with_the_original_leaf() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::runtime::strip_verbatim_prefix(dir.path().canonicalize().unwrap());
        let selected = root.join("旅行.M4v");
        let data = b"\0\0\0\x10ftypM4V \0\0\0\0\0\0\0\x2cmoov\0\0\0\x24trak\0\0\0\x1cmdia\0\0\0\x14hdlr\0\0\0\0\0\0\0\0vide\0\0\0\x09mdatx";
        assert!(recording_path(&selected));
        assert_eq!(media_type(&selected), Some("video/mp4"));
        fs::write(&selected, data).unwrap();
        let files = load(std::slice::from_ref(&selected), 0, None).unwrap();
        assert!(matches!(files.as_slice(), [UserAttachment::Recording(file)]
            if file.name.as_deref() == Some("旅行.M4v") && file.media_type == "video/mp4"
                && file.data == encode_base64(data)));
        for bytes in [
            recording_fixture::VIDEO,
            recording_fixture::WAVE,
            b"not video",
        ] {
            fs::write(&selected, bytes).unwrap();
            let error = load(std::slice::from_ref(&selected), 0, None).unwrap_err();
            assert!(!error.to_string().contains("旅行"));
        }
    }

    #[test]
    fn recordings_are_staged_once_in_explicit_order_and_share_both_count_and_byte_budgets() {
        use recording_fixture::{VIDEO, WAVE};
        let dir = tempfile::tempdir().unwrap();
        let root = crate::runtime::strip_verbatim_prefix(dir.path().canonicalize().unwrap());
        let inputs = [
            ("audio.WAV", WAVE),
            ("x.gif", &b"GIF89a"[..]),
            ("clip.webm", VIDEO),
            ("plan.pdf", &b"%PDF-1.7\n"[..]),
        ];
        for (path, data) in inputs {
            fs::write(root.join(path), data).unwrap();
        }
        let paths = inputs.map(|(path, _)| root.join(path));
        let total = inputs.iter().map(|(_, data)| data.len()).sum::<usize>();
        let budget = MAX_MESSAGE_TOTAL_ATTACHMENT_BYTES - total;
        let staged = load(&paths, budget, None).unwrap();
        assert!(
            matches!(&staged[..],[UserAttachment::Recording(a),UserAttachment::Image(_),UserAttachment::Recording(v),UserAttachment::Document(_)] if a.media_type=="audio/wav" && a.name.as_deref()==Some("audio.WAV") && a.data==encode_base64(WAVE) && v.media_type=="video/webm" && v.name.as_deref()==Some("clip.webm") && v.data==encode_base64(VIDEO))
        );
        assert!(load(&paths, budget + 1, None)
            .unwrap_err()
            .to_string()
            .contains("20 MiB"));
        let mut audio_webm = VIDEO.to_vec();
        audio_webm[26] = 2;
        fs::write(root.join("sound.webm"), &audio_webm).unwrap();
        let mut files = PendingFiles::default();
        for _ in 0..MAX_MESSAGE_RECORDINGS {
            files.append(&root.join("sound.webm")).unwrap();
        }
        let id = files.batch_id();
        let err = files
            .append(&root.join("PRIVATE_missing.wav"))
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("at most 4") && !err.contains("PRIVATE"),
            "{err}"
        );
        assert_eq!(id, files.batch_id());
        assert!(files.remove(0));
        fs::remove_file(root.join("sound.webm")).unwrap();
        files.append(&paths[2]).unwrap();
        assert!(
            matches!(files.iter().next(),Some(UserAttachment::Recording(a)) if a.media_type=="audio/webm" && a.data==encode_base64(&audio_webm))
        );
        assert!(
            matches!(files.iter().last(),Some(UserAttachment::Recording(v)) if v.media_type=="video/webm")
        );
    }

    #[test]
    fn recording_staging_rejects_changed_linked_mislabeled_and_over_limit_inputs_without_paths() {
        use recording_fixture::{VIDEO, WAVE};
        let dir = tempfile::tempdir().unwrap();
        let root = crate::runtime::strip_verbatim_prefix(dir.path().canonicalize().unwrap());
        let selected = root.join("private");
        fs::create_dir(&selected).unwrap();
        fs::write(selected.join("a.wav"), WAVE).unwrap();
        fs::write(selected.join("b.mp4"), WAVE).unwrap();
        fs::write(selected.join("c.weba"), VIDEO).unwrap();
        fs::write(selected.join("d.wav"), "private raw content").unwrap();
        fs::write(selected.join("empty.wav"), []).unwrap();
        fs::create_dir(selected.join("folder.mp3")).unwrap();
        File::create(selected.join("large.mp3"))
            .unwrap()
            .set_len((MAX_RECORDING_BYTES + 1) as u64)
            .unwrap();
        let mut staged = PendingFiles::default();
        staged.append(&selected.join("a.wav")).unwrap();
        let id = staged.batch_id();
        for name in [
            "missing.wav",
            "b.mp4",
            "c.weba",
            "d.wav",
            "empty.wav",
            "folder.mp3",
            "large.mp3",
        ] {
            let error = staged.append(&selected.join(name)).unwrap_err().to_string();
            assert!(
                !error.contains("private") && !error.contains(name) && !error.contains("UklG"),
                "{error}"
            );
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&selected, root.join("link")).unwrap();
            std::os::unix::fs::symlink(selected.join("a.wav"), root.join("link.wav")).unwrap();
            assert!(staged.append(&root.join("link/a.wav")).is_err());
            assert!(staged.append(&root.join("link.wav")).is_err());
            fs::hard_link(selected.join("a.wav"), root.join("hard.wav")).unwrap();
            assert!(staged.append(&root.join("hard.wav")).is_err());
        }
        assert_eq!(id, staged.batch_id());
        assert_eq!(staged.iter().len(), 1);
    }

    #[test]
    fn batch_id_tracks_restore_restage_clipboard_removal_and_take() {
        let png = b"\x89PNG\r\n\x1a\n";
        let restore = || {
            PendingFiles::from_stored_media(vec![MessagePart::Image {
                media_type: "image/png".into(),
                data: encode_base64(png),
                name: Some("picture.png".into()),
            }])
            .unwrap()
        };
        let mut staged = restore();
        let restored = staged.batch_id();
        assert_ne!(restored, restore().batch_id());
        assert!(!staged.remove(99));
        assert_eq!(staged.batch_id(), restored);
        assert!(staged.remove(0));
        let removed = staged.batch_id();
        assert_ne!(removed, restored);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("picture.png");
        std::fs::write(&path, png).unwrap();
        staged.append(&path).unwrap();
        let restaged = staged.batch_id();
        assert_ne!(restaged, removed);
        assert_ne!(restaged, restored);
        staged
            .append_clipboard_image(ClipboardImage::from_png(png).unwrap())
            .unwrap();
        let pasted = staged.batch_id();
        assert_ne!(pasted, restaged);
        assert_eq!(staged.take().len(), 2);
        assert_ne!(staged.batch_id(), pasted);
    }

    #[test]
    fn clipboard_shares_image_and_document_byte_budgets_and_checks_again_on_append() {
        // Represent prior large files by their accounted sizes. Never allocate
        // full-sized images or PDFs just to exercise aggregate limits.
        let png = || {
            UserAttachment::Image(ImageAttachment {
                media_type: "image/png".into(),
                data: String::new(),
                name: None,
            })
        };
        let pdf = || {
            UserAttachment::Document(DocumentAttachment {
                media_type: PDF_MEDIA_TYPE.into(),
                data: String::new(),
                name: None,
            })
        };
        let image_total = MAX_MESSAGE_TOTAL_IMAGE_BYTES - 512;
        let mut staged = PendingFiles::default();
        staged.stage(png(), MAX_MESSAGE_IMAGE_BYTES);
        staged.stage(png(), image_total - MAX_MESSAGE_IMAGE_BYTES);
        assert_eq!(staged.clipboard_image_limit(), Ok(512));
        staged.stage(
            pdf(),
            MAX_MESSAGE_TOTAL_ATTACHMENT_BYTES - image_total - 256,
        );
        assert_eq!(staged.clipboard_image_limit(), Ok(256));
        let prepared = |size| ClipboardImage { file: png(), size };
        assert!(staged.append_clipboard_image(prepared(257)).is_err());
        assert_eq!(staged.iter().len(), 3);
        staged.append_clipboard_image(prepared(256)).unwrap();
        assert!(staged.clipboard_image_limit().is_err());
        let mut filled = PendingFiles::default();
        for _ in 0..MAX_MESSAGE_ATTACHMENTS {
            filled.stage(pdf(), 1);
        }
        assert!(filled.clipboard_image_limit().is_err());
    }
}
