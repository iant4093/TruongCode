//! Animated previews are requested separately from thumbnails. No frame
//! iteration happens on an ordinary conversation, gallery or strip paint.

#[path = "video.rs"]
pub(in crate::tui) mod video;

use super::{
    decode_base64, dimensions_allowed, fit, image_limits, image_mime_for_bytes, Cursor,
    DynamicImage, ImageDecoder, Thumbnail, MAX_ENCODED, MAX_MESSAGE_IMAGE_BYTES,
};
use image::{
    codecs::{gif::GifDecoder, png::PngDecoder, webp::WebPDecoder},
    AnimationDecoder, Frames,
};
use std::{sync::Arc, time::Duration};

const MAX_FRAMES: usize = 240;
const MAX_TOTAL_PIXELS: u64 = 64 * 1024 * 1024;
const MAX_DURATION: Duration = Duration::from_secs(180);
const UNSUPPORTED: &str = "Animation unavailable";
const LIMITED: &str = "Animation exceeds preview limits";

#[derive(PartialEq)]
pub(in crate::tui) struct Clip {
    pub(in crate::tui) frames: Vec<(Thumbnail, Duration)>,
    pub(in crate::tui) loops: Option<u32>,
    pub(in crate::tui) audio: Option<Arc<video::audio::Soundtrack>>,
}

pub(in crate::tui) type Decoded = Result<Arc<Clip>, &'static str>;

// This header check only enables the play affordance. The format decoder
// validates every frame after the user chooses to play. Never interpret a
// compressed pixel byte as a GIF descriptor or an embedded PNG as an APNG.
pub(super) fn identity(mime: &str, bytes: &[u8]) -> Option<blake3::Hash> {
    let animated = match mime {
        "image/gif" => multiple_gif_frames(bytes).unwrap_or(false),
        "image/png" => apng(bytes).unwrap_or(false),
        "image/webp" => {
            bytes.get(12..16) == Some(b"VP8X") && bytes.get(20).is_some_and(|flags| flags & 2 != 0)
        }
        _ => false,
    };
    animated.then(|| blake3::hash(bytes))
}

fn apng(bytes: &[u8]) -> Option<bool> {
    let mut rest = bytes.get(8..)?;
    loop {
        let size = u32::from_be_bytes(rest.get(..4)?.try_into().ok()?) as usize;
        match rest.get(4..8)? {
            b"acTL" => return Some(size == 8),
            b"IDAT" | b"IEND" => return Some(false),
            _ => rest = rest.get(size.checked_add(12)?..)?,
        }
    }
}

fn multiple_gif_frames(bytes: &[u8]) -> Option<bool> {
    fn palette(packed: u8) -> usize {
        if packed & 0x80 == 0 {
            0
        } else {
            6 << (packed & 7)
        }
    }
    let mut chunk = bytes.get(13 + palette(*bytes.get(10)?)..)?;
    let mut first = true;
    loop {
        chunk = match chunk.first()? {
            0x21 => chunk.get(2..)?,
            0x2c if !first => return Some(true),
            0x2c => {
                first = false;
                // Descriptor, optional local color table, LZW size.
                chunk.get(11 + palette(*chunk.get(9)?)..)?
            }
            _ => return Some(false),
        };
        while let Some((&length, data)) = chunk.split_first() {
            chunk = data.get(usize::from(length)..)?;
            if length == 0 {
                break;
            }
        }
    }
}

pub(in crate::tui) fn decode(
    mime: &str,
    encoded: &str,
    identity: blake3::Hash,
    current: impl Fn() -> bool,
) -> Decoded {
    if encoded.len() > MAX_ENCODED || !current() {
        return Err(UNSUPPORTED);
    }
    let bytes = decode_base64(encoded).map_err(|_| UNSUPPORTED)?;
    if bytes.len() > MAX_MESSAGE_IMAGE_BYTES
        || image_mime_for_bytes(&bytes) != Some(mime)
        || blake3::hash(&bytes) != identity
    {
        return Err(UNSUPPORTED);
    }
    let cursor = Cursor::new(bytes);
    let play = |size, frames, loops| {
        let loops = match loops {
            image::metadata::LoopCount::Infinite => None,
            image::metadata::LoopCount::Finite(count) => Some(count.get()),
        };
        collect(size, frames, current, loops)
    };
    match mime {
        "image/gif" => {
            let mut gif = GifDecoder::new(cursor).map_err(|_| UNSUPPORTED)?;
            gif.set_limits(image_limits()).map_err(|_| LIMITED)?;
            let loops = gif.loop_count();
            play(gif.dimensions(), gif.into_frames(), loops)
        }
        "image/png" => {
            let png = PngDecoder::with_limits(cursor, image_limits()).map_err(|_| UNSUPPORTED)?;
            if !png.is_apng().map_err(|_| UNSUPPORTED)? {
                return Err(UNSUPPORTED);
            }
            let size = png.dimensions();
            let apng = png.apng().map_err(|_| UNSUPPORTED)?;
            let loops = apng.loop_count();
            play(size, apng.into_frames(), loops)
        }
        "image/webp" => {
            let mut webp = WebPDecoder::new(cursor).map_err(|_| UNSUPPORTED)?;
            webp.set_limits(image_limits()).map_err(|_| LIMITED)?;
            if !webp.has_animation() {
                return Err(UNSUPPORTED);
            }
            let loops = webp.loop_count();
            play(webp.dimensions(), webp.into_frames(), loops)
        }
        _ => Err(UNSUPPORTED),
    }
}

fn collect(
    size: (u32, u32),
    mut frames: Frames<'_>,
    current: impl Fn() -> bool,
    loops: Option<u32>,
) -> Decoded {
    let (width, height) = size;
    if !dimensions_allowed(width, height) {
        return Err(LIMITED);
    }
    let pixels = u64::from(width) * u64::from(height);
    let mut duration = Duration::ZERO;
    let mut result = Vec::new();
    loop {
        if !current() {
            return Err(UNSUPPORTED);
        }
        let Some(next) = frames.next() else { break };
        if result.len() >= MAX_FRAMES || pixels * (result.len() as u64 + 1) > MAX_TOTAL_PIXELS {
            return Err(LIMITED);
        }
        let frame = next.map_err(|_| UNSUPPORTED)?;
        if frame.buffer().dimensions() != size {
            return Err(UNSUPPORTED);
        }
        let delay = Duration::from(frame.delay());
        let delay = if delay.is_zero() {
            Duration::from_millis(100)
        } else {
            delay.max(Duration::from_millis(40))
        };
        duration = duration.saturating_add(delay);
        if duration > MAX_DURATION {
            return Err(LIMITED);
        }
        // Drop each full-resolution canvas before requesting the next one.
        result.push((
            Thumbnail {
                original: size,
                pixels: fit(DynamicImage::ImageRgba8(frame.into_buffer())),
                animation: None,
                still: None,
            },
            delay,
        ));
    }
    if result.len() < 2 {
        return Err(UNSUPPORTED);
    }
    Ok(Arc::new(Clip {
        frames: result,
        loops,
        audio: None,
    }))
}

#[cfg(test)]
mod tests;
