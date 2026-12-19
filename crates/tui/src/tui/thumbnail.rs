//! Bounded first-frame decoding for the terminal. This module takes only
//! previously admitted bytes. No path, URI or external renderer is involved.
use std::io::Cursor;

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
}

fn dimensions_allowed(width: u32, height: u32) -> bool {
    width != 0
        && height != 0
        && width <= MAX_SIDE
        && height <= MAX_SIDE
        && u64::from(width) * u64::from(height) <= MAX_PIXELS
}

pub(super) fn decode(mime: &str, encoded: &str) -> Option<Thumbnail> {
    let format = match mime {
        "image/png" => ImageFormat::Png,
        "image/jpeg" => ImageFormat::Jpeg,
        "image/gif" => ImageFormat::Gif,
        "image/webp" => ImageFormat::WebP,
        _ => return None,
    };
    if encoded.len() > MAX_ENCODED {
        return None;
    }
    let bytes = decode_base64(encoded).ok()?;
    if bytes.len() > MAX_MESSAGE_IMAGE_BYTES || image_mime_for_bytes(&bytes) != Some(mime) {
        return None;
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_ALLOC);
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits);
    let decoder = reader.into_decoder().ok()?;
    let (width, height) = decoder.dimensions();
    if !dimensions_allowed(width, height) || decoder.total_bytes() > MAX_ALLOC {
        return None;
    }
    // DynamicImage consumes the decoder's still image, never an animation
    // iterator. Shrink before converting 16-bit or indexed colors to RGBA.
    let image = DynamicImage::from_decoder(decoder).ok()?;
    let pixels = if width > 96 || height > 64 {
        image.thumbnail(96, 64)
    } else {
        image
    }
    .into_rgba8();
    Some(Thumbnail {
        original: (width, height),
        pixels,
    })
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
