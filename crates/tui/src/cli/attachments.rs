//! Explicit user-supplied `run --file` paths. Only the sanitized basename
//! enters history. Never interpret prompt text, URLs or stdin as file paths.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use opencode_core::agent::{DocumentAttachment, ImageAttachment, UserAttachment};
use opencode_core::document::{
    is_pdf_bytes, sanitize_document_name, MAX_DOCUMENT_BYTES, MAX_MESSAGE_ATTACHMENTS,
    MAX_MESSAGE_IMAGES, MAX_MESSAGE_IMAGE_BYTES, MAX_MESSAGE_TOTAL_ATTACHMENT_BYTES,
    MAX_MESSAGE_TOTAL_IMAGE_BYTES, PDF_MEDIA_TYPE,
};
use opencode_core::image::{encode_base64, image_mime_for_bytes, sanitize_image_name};
use opencode_core::{MessagePart, Role};

use super::CliError;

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
        _ => return None,
    })
}

pub(super) fn load(
    paths: &[PathBuf],
    context_bytes: usize,
) -> Result<Vec<UserAttachment>, CliError> {
    if paths.len() > MAX_MESSAGE_ATTACHMENTS {
        return Err(too_many());
    }
    let mut staged = PendingFiles::default();
    for path in paths {
        staged.append(path)?;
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
                MessagePart::Image { .. } | MessagePart::Document { .. }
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
                _ => return Err(INVALID),
            };
            files.stage(file, bytes);
        }
        Ok(files)
    }

    pub(crate) fn iter(&self) -> impl ExactSizeIterator<Item = &UserAttachment> {
        self.files.iter().map(|(file, _)| file)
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
        if self.files.len() >= MAX_MESSAGE_ATTACHMENTS {
            return Err(too_many());
        }
        let (remaining, image_remaining, images) = self.remaining_budget();
        let invalid =
            |message: &str| CliError::Message(format!("cannot attach {path:?}: {message}"));
        let mime = media_type(path)
            .ok_or_else(|| invalid("expected a PNG, JPEG, WebP, GIF or PDF file"))?;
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
        let bytes = read_bounded(path, limit.min(remaining))
            .map_err(|error| invalid(&error.to_string()))?;
        let name = path.file_name().and_then(|s| s.to_str());
        let attachment = if mime == PDF_MEDIA_TYPE {
            if !is_pdf_bytes(&bytes) {
                return Err(invalid("missing a valid PDF header"));
            }
            UserAttachment::Document(DocumentAttachment {
                media_type: mime.to_owned(),
                data: encode_base64(&bytes),
                name: Some(sanitize_document_name(name)),
            })
        } else {
            if image_mime_for_bytes(&bytes) != Some(mime) {
                return Err(invalid("image data does not match the file extension"));
            }
            UserAttachment::Image(ImageAttachment {
                media_type: mime.to_owned(),
                data: encode_base64(&bytes),
                name: sanitize_image_name(name),
            })
        };
        self.stage(attachment, bytes.len());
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
mod tests {
    use super::*;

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
