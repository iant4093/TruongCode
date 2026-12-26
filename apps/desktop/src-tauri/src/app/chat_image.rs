//! Chat Save As never accepts paths or content from the webview. Resolve
//! the selected image on the native side and recheck it after the picker.
use super::{
    file_copy::{valid_leaf, BUSY, FAILED, INVALID},
    file_outline::Owner,
    AppRuntime, Uuid,
};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use opencode_core::{
    document::MAX_MESSAGE_IMAGE_BYTES,
    image::{decode_base64, image_mime_for_bytes, MAX_TOOL_RESULT_IMAGE_BYTES},
};
use opencode_storage::repository::ChatImageSource;
use sha2::{Digest, Sha256};
use std::{
    io::Cursor,
    path::PathBuf,
    sync::{atomic::Ordering, Arc},
};

const CHANGED: &str = "The chat or image changed. Open the saved image again.";
const UNSUPPORTED: &str = "This image is too large, incomplete or unsupported.";
const MAX_SIDE: u32 = 8192;
const MAX_PIXELS: u64 = 16 * 1024 * 1024;
const MAX_ALLOC: u64 = MAX_PIXELS * 4;

struct Selection {
    owner: Arc<Owner>,
    message: Uuid,
    call: Option<String>,
}

impl Selection {
    fn current(&self, app: &AppRuntime) -> Result<(), String> {
        let state = app.inner.blocking_lock();
        if !self.owner.matches(&state)
            || self.owner.document != app.review_window.load(Ordering::Acquire)
            || !state.image_copy.ptr_eq(&Arc::downgrade(&self.owner))
        {
            return Err(CHANGED.into());
        }
        Ok(())
    }

    fn source(&self, app: &AppRuntime) -> Result<ChatImageSource, String> {
        self.current(app)?;
        let session = &self.owner.session;
        let runtime = self.owner.runtime.upgrade().ok_or(CHANGED)?;
        let source = runtime
            .repository
            .chat_image_source(
                &session.workspace,
                session.id,
                session.created_at,
                self.message,
                self.call.as_deref(),
            )
            .map_err(|_| CHANGED)?
            .ok_or(CHANGED)?;
        self.current(app)?;
        Ok(source)
    }
}

// Decode the first frame under limits to verify the saved raster. Copy the
// original bytes so animated images and metadata survive without transcoding.
fn checked_image(media_type: &str, data: &str, cap: usize) -> Option<(Vec<u8>, &'static str)> {
    if data.len() > cap.div_ceil(3) * 4 {
        return None;
    }
    let bytes = decode_base64(data).ok()?;
    if bytes.len() > cap {
        return None;
    }
    let extension = checked_raster(media_type, &bytes)?;
    Some((bytes, extension))
}

pub(super) fn checked_raster(media_type: &str, bytes: &[u8]) -> Option<&'static str> {
    if image_mime_for_bytes(bytes)? != media_type {
        return None;
    }
    let (format, extension) = match media_type {
        "image/png" => (ImageFormat::Png, "png"),
        "image/jpeg" => (ImageFormat::Jpeg, "jpg"),
        "image/webp" => (ImageFormat::WebP, "webp"),
        "image/gif" => (ImageFormat::Gif, "gif"),
        _ => return None,
    };
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_ALLOC);
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits);
    let decoder = reader.into_decoder().ok()?;
    let (w, h) = decoder.dimensions();
    if w == 0
        || h == 0
        || w > MAX_SIDE
        || h > MAX_SIDE
        || u64::from(w) * u64::from(h) > MAX_PIXELS
        || decoder.total_bytes() > MAX_ALLOC
    {
        return None;
    }
    DynamicImage::from_decoder(decoder).ok()?;
    Some(extension)
}

impl AppRuntime {
    pub(crate) async fn save_chat_image(
        self: &Arc<Self>,
        workspace: &str,
        session: Uuid,
        message: Uuid,
        call: Option<String>,
        sha256: String,
        choose: impl FnOnce(&str, &str) -> Result<Option<PathBuf>, String> + Send + 'static,
    ) -> Result<bool, String> {
        if sha256.len() != 64
            || !sha256
                .bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        {
            return Err(CHANGED.into());
        }
        let permit = self
            .copy_dialog
            .clone()
            .try_acquire_owned()
            .map_err(|_| BUSY)?;
        let selection = {
            let mut state = self.inner.lock().await;
            let owner = Arc::new(
                Owner::displayed(self, &state, workspace)
                    .filter(|o| o.session.id == session)
                    .ok_or(CHANGED)?,
            );
            state.image_copy = Arc::downgrade(&owner);
            Selection {
                owner,
                message,
                call,
            }
        };
        let app = Arc::clone(self);
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let source = selection.source(&app)?;
            let revision = source.revision;
            let chosen = source
                .images
                .into_iter()
                .find(|item| format!("{:x}", Sha256::digest(item.data.as_bytes())) == sha256)
                .ok_or(CHANGED)?;
            let cap = if selection.call.is_some() {
                MAX_TOOL_RESULT_IMAGE_BYTES
            } else {
                MAX_MESSAGE_IMAGE_BYTES
            };
            let (bytes, ext) =
                checked_image(&chosen.media_type, &chosen.data, cap).ok_or(UNSUPPORTED)?;
            drop(chosen);
            selection.current(&app)?;
            let Some(path) = choose(&format!("image.{ext}"), ext)? else {
                return Ok(false);
            };
            let verify = || {
                if selection.source(&app)?.revision != revision {
                    return Err(CHANGED.into());
                }
                Ok(())
            };
            verify()?;
            crate::attachments::recording::check_spelling(&path).map_err(|_| INVALID)?;
            if !path
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|leaf| valid_leaf(leaf, ext))
            {
                return Err(INVALID.into());
            }
            crate::export_file::write_new_local(&path, &bytes, INVALID, FAILED, verify)?;
            Ok(true)
        })
        .await
        .map_err(|_| FAILED)?
    }
}

#[cfg(test)]
mod tests;
