//! MCP content is untrusted. Accept only bounded inline, assistant-visible
//! images. Never download a link, echo a server filename or copy source bytes
//! straight to the provider. Decode one still and re-encode its pixels to
//! remove embedded metadata, hidden frames and trailing data.

use std::io::{Cursor, Write};

use image::{
    codecs::jpeg::JpegEncoder,
    codecs::png::{CompressionType, FilterType, PngEncoder},
    DynamicImage, ImageDecoder, ImageEncoder, ImageFormat, ImageReader, Limits,
};
use opencode_core::image::{
    image_mime_for_bytes, MAX_ENCODED_TOOL_IMAGE_LEN, MAX_TOOL_RESULT_IMAGES,
    MAX_TOOL_RESULT_IMAGE_BYTES, MAX_TOOL_RESULT_TOTAL_IMAGE_BYTES,
};
use opencode_core::{decode_base64, encode_base64, ToolResultImage};
use serde_json::Value;
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

use super::{protocol::assistant_content, resources::app_part};

const SIDE: u32 = 8192;
const PIXELS: u64 = 8_388_608;
const ALLOC: u64 = 48 * 1024 * 1024;
const ATTEMPTS: usize = MAX_TOOL_RESULT_IMAGES * 2;
static SLOTS: Semaphore = Semaphore::const_new(2);

type Candidate<'a> = (&'static str, ImageFormat, &'a str);

fn candidate(part: &Value) -> Option<Candidate<'_>> {
    if !assistant_content(part) || app_part(part.as_object()?) {
        return None;
    }
    let (block, payload) = match part["type"].as_str()? {
        "image" => (part, "data"),
        "resource" => {
            let resource = &part["resource"];
            if !assistant_content(resource)
                || app_part(resource.as_object()?)
                || resource.get("text").is_some()
                || resource["uri"].as_str()?.trim().is_empty()
            {
                return None;
            }
            (resource, "blob")
        }
        _ => return None,
    };
    media(block, payload)
}

pub(super) fn image_type(value: &str) -> bool {
    value
        .trim_start()
        .get(..6)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("image/"))
}

/// Return a constant from the allowlist. Never include a server-provided
/// parameter (for example an original filename) in a text marker.
pub(super) fn image_mime(value: &str) -> Option<&'static str> {
    let kind = bare_mime(value)?;
    opencode_core::image::ALLOWED_IMAGE_TYPES
        .into_iter()
        .find(|mime| mime.eq_ignore_ascii_case(kind))
}

/// Validate the bounded resource type and omit all remote parameters.
pub(super) fn bare_mime(value: &str) -> Option<&str> {
    if value.len() > super::limits::MAX_MIME_CHARS || value.chars().any(char::is_control) {
        return None;
    }
    let mut parts = value.splitn(2, ';');
    let kind = parts.next()?.trim();
    if let Some(params) = parts.next() {
        // A literal escaped newline is never a parameter name either.
        let (key, value) = params.split_once('=')?;
        let key = key.trim();
        if key.is_empty()
            || value.trim().is_empty()
            || !key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.+".contains(&b))
        {
            return None;
        }
    }
    Some(kind)
}

fn media<'a>(block: &'a Value, payload: &str) -> Option<Candidate<'a>> {
    let mime = image_mime(block["mimeType"].as_str()?)?;
    let format = match mime {
        "image/png" => ImageFormat::Png,
        "image/jpeg" => ImageFormat::Jpeg,
        "image/webp" => ImageFormat::WebP,
        "image/gif" => ImageFormat::Gif,
        _ => return None,
    };
    let data = block[payload].as_str()?;
    (!data.is_empty() && data.len() <= MAX_ENCODED_TOOL_IMAGE_LEN).then_some((mime, format, data))
}

pub(super) async fn collect(result: &Value) -> Vec<ToolResultImage> {
    if result.get("isError").is_some_and(|value| value != false) || !assistant_content(result) {
        return Vec::new();
    }
    let Some(content) = result["content"].as_array() else {
        return Vec::new();
    };
    let candidates = content
        .iter()
        .enumerate()
        .filter_map(|(index, part)| Some((index, candidate(part)?)))
        .take(ATTEMPTS)
        .collect::<Vec<_>>();
    normalize(candidates)
        .await
        .into_iter()
        .map(|(_, image)| image)
        .collect()
}

/// Preserve the exact content index even if an earlier blob was rejected.
/// Callers supply only assistant-visible parts in the bounded read projection.
pub(super) async fn resource_stills(parts: Vec<(usize, &Value)>) -> Vec<(usize, ToolResultImage)> {
    let candidates = parts
        .into_iter()
        .filter_map(|(index, part)| Some((index, media(part, "blob")?)))
        .take(ATTEMPTS)
        .collect();
    normalize(candidates).await
}

async fn normalize(candidates: Vec<(usize, Candidate<'_>)>) -> Vec<(usize, ToolResultImage)> {
    if candidates.is_empty() {
        return Vec::new();
    }
    let Ok(slot) = SLOTS.acquire().await else {
        return Vec::new();
    };
    // Acquire before cloning wire bytes. A cancelled task retains its worker
    // slot only until the current bounded decode returns.
    let items = candidates
        .into_iter()
        .map(|(index, (mime, format, text))| (index, mime, format, text.to_owned()))
        .collect::<Vec<_>>();
    let stop = CancellationToken::new();
    let _guard = stop.clone().drop_guard();
    tokio::task::spawn_blocking(move || {
        let _slot = slot;
        let mut budget = MAX_TOOL_RESULT_TOTAL_IMAGE_BYTES;
        let mut images = Vec::new();
        for (index, mime, format, text) in items {
            if stop.is_cancelled() || images.len() >= MAX_TOOL_RESULT_IMAGES || budget == 0 {
                break;
            }
            if let Some((normalized, bytes)) =
                still(mime, format, &text, budget.min(MAX_TOOL_RESULT_IMAGE_BYTES))
            {
                budget -= bytes.len();
                images.push((
                    index,
                    ToolResultImage::new(normalized, encode_base64(&bytes), None),
                ));
            }
        }
        images
    })
    .await
    .unwrap_or_default()
}

// Stop encoding on the first write over budget, including compressed
// input that expands substantially in its normalized still format.
struct Limited {
    bytes: Vec<u8>,
    max: usize,
    failed: bool,
}
impl Write for Limited {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        if self.failed || self.bytes.len().saturating_add(data.len()) > self.max {
            self.failed = true;
            return Err(std::io::Error::other("Image exceeds output limit"));
        }
        self.bytes.extend_from_slice(data);
        Ok(data.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn still(
    mime: &str,
    format: ImageFormat,
    text: &str,
    limit: usize,
) -> Option<(&'static str, Vec<u8>)> {
    let bytes = decode_base64(text).ok()?;
    if bytes.len() > MAX_TOOL_RESULT_IMAGE_BYTES || image_mime_for_bytes(&bytes) != Some(mime) {
        return None;
    }
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(SIDE);
    limits.max_image_height = Some(SIDE);
    limits.max_alloc = Some(ALLOC);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    let (w, h) = decoder.dimensions();
    if w == 0
        || h == 0
        || w > SIDE
        || h > SIDE
        || u64::from(w) * u64::from(h) > PIXELS
        || decoder.total_bytes() > ALLOC
    {
        return None;
    }
    let orientation = decoder.orientation().ok()?;
    let mut pixels = DynamicImage::from_decoder(decoder).ok()?;
    pixels.apply_orientation(orientation);
    let mut out = Limited {
        bytes: Vec::new(),
        max: limit,
        failed: false,
    };
    let normalized = if format == ImageFormat::Jpeg {
        JpegEncoder::new_with_quality(&mut out, 92)
            .encode_image(&pixels)
            .ok()?;
        "image/jpeg"
    } else {
        let rgba = pixels.into_rgba8();
        PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::Adaptive)
            .write_image(
                &rgba,
                rgba.width(),
                rgba.height(),
                image::ExtendedColorType::Rgba8,
            )
            .ok()?;
        "image/png"
    };
    // The PNG encoder may finalize its trailer during Drop. A failed
    // trailer write must also reject the entire attachment.
    (!out.failed).then_some((normalized, out.bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::GenericImageView;
    use serde_json::json;

    fn fixture(format: ImageFormat, w: u32, h: u32) -> String {
        let mut out = Cursor::new(Vec::new());
        DynamicImage::new_rgb8(w, h)
            .write_to(&mut out, format)
            .unwrap();
        encode_base64(out.get_ref())
    }

    #[test]
    fn cap_output_axis_and_input_size_before_exposing_an_attachment() {
        let mime = "image/png";
        let format = ImageFormat::Png;
        let text = fixture(format, 1, 1);
        let (_, bytes) = still(mime, format, &text, 4096).unwrap();
        assert!(still(mime, format, &text, bytes.len()).is_some());
        assert!(still(mime, format, &text, bytes.len() - 1).is_none());
        assert!(still(mime, format, &fixture(format, SIDE + 1, 1), 4096).is_none());
        assert!(candidate(
            &json!({"type":"image","mimeType":mime,"data":"A".repeat(MAX_ENCODED_TOOL_IMAGE_LEN+1)})
        )
        .is_none());
    }

    #[test]
    fn normalize_only_an_exact_bounded_image_type() {
        assert_eq!(image_mime(" IMAGE/JPEG ; name=sample"), Some("image/jpeg"));
        assert_eq!(image_mime("image/png; charset=utf-8"), Some("image/png"));
        for bad in [
            "image/png0",
            "image/ png",
            "application/xml;type=image/png",
            "image/png;\\nfilename=local",
            "image/png, image/webp",
            "image/svg+xml",
            "image/png;\rx=y",
            "image/png;name=x\n",
            "image/png;broken",
        ] {
            assert_eq!(image_mime(bad), None, "{bad:?}");
        }
        assert!(image_mime(&format!("image/png;{}", "a".repeat(129))).is_none());
    }

    #[test]
    fn four_supported_containers_become_decodable_stills() {
        for (format, mime, output) in [
            (ImageFormat::Png, "image/png", "image/png"),
            (ImageFormat::Jpeg, "image/jpeg", "image/jpeg"),
            (ImageFormat::Gif, "image/gif", "image/png"),
            (ImageFormat::WebP, "image/webp", "image/png"),
        ] {
            let (typ, bytes) = still(mime, format, &fixture(format, 9, 5), 4096).unwrap();
            assert_eq!(typ, output);
            assert_eq!(image_mime_for_bytes(&bytes), Some(output));
            assert_eq!(
                image::load_from_memory(&bytes).unwrap().dimensions(),
                (9, 5)
            );
        }
    }
}
