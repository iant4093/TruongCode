//! Bounded first-frame decoding for the terminal. This module takes only
//! previously admitted bytes. No path, URI or external renderer is involved.
pub(super) mod animation;
pub(super) mod session;

use std::{io::Cursor, path::PathBuf, sync::Arc};

use super::state::AppState;
use uuid::Uuid;

use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use opencode_core::{
    document::MAX_MESSAGE_IMAGE_BYTES,
    image::{decode_base64, image_mime_for_bytes},
};

const MAX_SIDE: u32 = 4096;
const MAX_PIXELS: u64 = 4 * 1024 * 1024;
const MAX_ALLOC: u64 = 32 * 1024 * 1024;
pub(super) const MAX_ENCODED: usize = MAX_MESSAGE_IMAGE_BYTES.div_ceil(3) * 4;

#[derive(PartialEq)]
pub(super) struct Thumbnail {
    pub(super) original: (u32, u32),
    pub(super) pixels: image::RgbaImage,
    /// Identity of a possible animation. A second decode must use exactly
    /// the approved bytes, including every frame after the still.
    pub(super) animation: Option<blake3::Hash>,
    // Only stills have an original-pixel view. Frames from an animation
    // or video must never double as a handle to another source.
    pub(super) still: Option<blake3::Hash>,
}

/// Keep decoded pixels local to an exact unsent draft. Files are limited
/// by the message attachment cap. Never keep paths to the original files.
pub(super) struct PromptImages {
    session: Uuid,
    workspace: PathBuf,
    batch: Uuid,
    pub(super) pending: Option<(Uuid, usize)>,
    pub(super) next: usize,
    pub(super) ready: Vec<(usize, Arc<Thumbnail>)>,
    /// Staged index and actual visible image cells for the most recent draw.
    pub(super) drawn: Vec<(usize, ratatui::layout::Rect)>,
}

impl std::fmt::Debug for PromptImages {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PromptImages")
            .field("count", &self.ready.len())
            .finish_non_exhaustive()
    }
}

impl PromptImages {
    pub(super) fn new(state: &AppState, session: Uuid) -> Self {
        Self {
            session,
            workspace: state.workspace_root.clone(),
            batch: state.pending_files.batch_id(),
            pending: None,
            next: 0,
            ready: Vec::new(),
            drawn: Vec::new(),
        }
    }

    pub(super) fn has_row(&self, row: usize, columns: usize) -> bool {
        self.ready.iter().any(|(index, _)| index / columns == row)
    }

    pub(super) fn row_count(&self, columns: usize) -> u16 {
        // Decoding walks the draft in order. Mixed PDF-only rows take
        // no extra space, and failed decodes keep their text labels.
        self.ready
            .chunk_by(|(left, _), (right, _)| left / columns == right / columns)
            .count() as u16
    }

    pub(super) fn matches(&self, state: &AppState) -> bool {
        state.session_id == Some(self.session)
            && state.workspace_root == self.workspace
            && state.pending_files.batch_id() == self.batch
    }
}

impl AppState {
    pub(super) fn staged_thumbnail(&self, index: usize) -> Option<&Arc<Thumbnail>> {
        let images = self.prompt_images.as_ref()?;
        if !self.can_preview_images() || !images.matches(self) {
            return None;
        }
        images
            .ready
            .iter()
            .find(|(slot, _)| *slot == index)
            .map(|(_, image)| image)
    }

    pub(super) fn can_preview_images(&self) -> bool {
        self.view.image_previews
            && self.has_files()
            && !self.monochrome()
            && self.worker_parent.is_none()
            && self.tab_idle()
            && !self.composer.rejected_setup
    }
}

fn dimensions_allowed(width: u32, height: u32) -> bool {
    width != 0
        && height != 0
        && width <= MAX_SIDE
        && height <= MAX_SIDE
        && u64::from(width) * u64::from(height) <= MAX_PIXELS
}

pub(super) fn decode(mime: &str, encoded: &str) -> Option<Thumbnail> {
    decode_image(mime, encoded, None)
}

/// With an explicit identity, keep the decoded pixels for the selected
/// still only. All background, strip and prompt thumbnails stay compact.
pub(super) fn decode_image(
    mime: &str,
    encoded: &str,
    detail: Option<blake3::Hash>,
) -> Option<Thumbnail> {
    if encoded.len() > MAX_ENCODED {
        return None;
    }
    let bytes = decode_base64(encoded).ok()?;
    raster(mime, &bytes, detail)
}

/// A staged still can open directly from the cached prompt. Retain up
/// to one MiB per image when the user opts into Kitty rendering.
pub(super) fn decode_staged(mime: &str, encoded: &str) -> Option<Thumbnail> {
    if encoded.len() > MAX_ENCODED {
        return None;
    }
    let bytes = decode_base64(encoded).ok()?;
    raster_size(mime, &bytes, None, true)
}

/// Already authorized local bytes. A thumbnail is always bounded and
/// animations contribute only their first frame.
pub(super) fn raster(mime: &str, bytes: &[u8], detail: Option<blake3::Hash>) -> Option<Thumbnail> {
    raster_size(mime, bytes, detail, false)
}

fn raster_size(
    mime: &str,
    bytes: &[u8],
    detail: Option<blake3::Hash>,
    staged: bool,
) -> Option<Thumbnail> {
    let format = match mime {
        "image/png" => ImageFormat::Png,
        "image/jpeg" => ImageFormat::Jpeg,
        "image/gif" => ImageFormat::Gif,
        "image/webp" => ImageFormat::WebP,
        _ => return None,
    };
    if bytes.len() > MAX_MESSAGE_IMAGE_BYTES || image_mime_for_bytes(bytes) != Some(mime) {
        return None;
    }
    let animation = animation::identity(mime, bytes);
    let still = animation.is_none().then(|| blake3::hash(bytes));
    if detail.is_some() && still != detail {
        return None;
    }
    let limits = image_limits();
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits);
    let decoder = reader.into_decoder().ok()?;
    let (width, height) = decoder.dimensions();
    if !dimensions_allowed(width, height) || decoder.total_bytes() > MAX_ALLOC {
        return None;
    }
    // DynamicImage consumes the decoder's still image, never an animation
    // iterator. The detail view keeps at most MAX_PIXELS * 4 bytes.
    // Normal previews shrink before converting to RGBA.
    let image = DynamicImage::from_decoder(decoder).ok()?;
    Some(Thumbnail {
        original: (width, height),
        pixels: if detail.is_some() {
            image.into_rgba8()
        } else if staged && still.is_some() {
            if width > 512 || height > 512 {
                image.thumbnail(512, 512).into_rgba8()
            } else {
                image.into_rgba8()
            }
        } else {
            fit(image)
        },
        animation,
        still,
    })
}

fn image_limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_ALLOC);
    limits
}

fn fit(image: DynamicImage) -> image::RgbaImage {
    if image.width() > 96 || image.height() > 64 {
        image.thumbnail(96, 64)
    } else {
        image
    }
    .into_rgba8()
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencode_core::image::encode_base64;

    #[test]
    fn bounds_both_axes_the_pixel_product_and_invalid_or_mismatched_bytes() {
        assert!(dimensions_allowed(2048, 2048));
        for (width, height) in [
            (0, 1),
            (1, 0),
            (4097, 1),
            (1, 4097),
            (2048, 2049),
            (u32::MAX, u32::MAX),
        ] {
            assert!(!dimensions_allowed(width, height));
        }
        for encoded in ["", "not base64", "iVBORw0KGgo=", "AA=="] {
            assert!(decode("image/png", encoded).is_none());
        }
        let bytes = encode_base64(b"GIF89a\xff\xff\xff\xff\0\0\0;");
        assert!(decode("image/gif", &bytes).is_none());
        assert!(decode("application/pdf", &bytes).is_none());
        assert!(decode("image/png", &"a".repeat(MAX_ENCODED + 1)).is_none());
    }

    #[test]
    fn static_thumbnails_fit_the_terminal_budget_for_each_supported_format() {
        for (format, mime) in [
            (ImageFormat::Png, "image/png"),
            (ImageFormat::Gif, "image/gif"),
            (ImageFormat::Jpeg, "image/jpeg"),
            (ImageFormat::WebP, "image/webp"),
        ] {
            let image = DynamicImage::new_rgb8(256, 128);
            let mut out = Cursor::new(Vec::new());
            image.write_to(&mut out, format).unwrap();
            let data = encode_base64(out.get_ref());
            let thumbnail = decode(mime, &data).unwrap();
            assert_eq!(thumbnail.original, (256, 128));
            assert_eq!(thumbnail.pixels.dimensions(), (96, 48));
            assert!(decode("image/svg+xml", &data).is_none());
        }
    }
}
