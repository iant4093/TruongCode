//! Read an image only in response to an explicit local prompt action.
//! No shell, fallback to text/file URLs, temporary files or terminal queries.
use std::io::{self, Cursor, Write};
use std::time::{Duration, Instant};

use image::{
    codecs::png::PngEncoder, DynamicImage, ImageDecoder, ImageEncoder, ImageFormat, ImageReader,
    Limits,
};
use opencode_core::document::MAX_MESSAGE_IMAGE_BYTES;
use opencode_core::image::image_mime_for_bytes;
use tokio::sync::{oneshot, Semaphore};

use crate::cli::attachments::ClipboardImage;

#[cfg(any(windows, test))]
mod dib;
#[cfg(any(target_os = "linux", all(test, unix)))]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(test)]
mod tests;
#[cfg(any(target_os = "macos", test))]
mod tiff;
#[cfg(windows)]
mod windows;

type Result<T> = std::result::Result<T, &'static str>;

const MAX_SIDE: u32 = 8192;
const MAX_PIXELS: u64 = 16 * 1024 * 1024;
const MAX_ALLOC: u64 = MAX_PIXELS * 4;
#[cfg(any(windows, target_os = "macos", test))]
const MAX_BITMAP: usize = MAX_ALLOC as usize + 64 * 1024;
const TIMEOUT: Duration = Duration::from_secs(2);
const BUSY: &str = "Another clipboard read is still finishing.";
const TIMEOUT_MESSAGE: &str = "Clipboard timed out. Try /attach with a saved image.";
const UNAVAILABLE: &str = "Local clipboard unavailable. Try /attach with a saved image.";
const EMPTY: &str = "No supported image on the clipboard. Copy a PNG or use /attach.";
const INVALID: &str = "Invalid or unsupported clipboard image. Try /attach with a saved PNG.";
const TOO_LARGE: &str = "Clipboard image too large. Use a smaller image or /detach.";
static READS: Semaphore = Semaphore::const_new(1);

pub(in crate::tui) async fn read(limit: usize) -> Result<ClipboardImage> {
    if ["SSH_CONNECTION", "SSH_TTY", "SSH_CLIENT"]
        .iter()
        .any(|key| std::env::var_os(key).is_some())
    {
        return Err("Local image paste is unavailable over SSH. Use /attach.");
    }
    read_with(&READS, TIMEOUT, limit, platform).await
}

/// OS pasteboards may block on the owner providing delayed data. Keep all
/// platform calls and image processing off the event loop. A stuck native
/// call retains the only slot until it actually exits.
async fn read_with(
    reads: &'static Semaphore,
    timeout: Duration,
    limit: usize,
    fetch: impl FnOnce(Instant) -> Result<Source> + Send + 'static,
) -> Result<ClipboardImage> {
    let permit = reads.try_acquire().map_err(|_| BUSY)?;
    let (tx, rx) = oneshot::channel();
    let deadline = Instant::now() + timeout;
    let worker = move || {
        if tx.is_closed() {
            return;
        }
        if Instant::now() >= deadline {
            let _ = tx.send(Err(TIMEOUT_MESSAGE));
            return;
        }
        let image = fetch(deadline).and_then(|source| {
            if tx.is_closed() || Instant::now() >= deadline {
                return Err(TIMEOUT_MESSAGE);
            }
            prepare(source, limit)
        });
        drop(permit);
        let _ = tx.send(if Instant::now() < deadline {
            image
        } else {
            Err(TIMEOUT_MESSAGE)
        });
    };
    // Tokio waits for a bounded helper to be killed and reaped even if
    // the user quits while a read is pending. Uninterruptible native IPC
    // has no subprocess to reap and must never hold up runtime shutdown.
    #[cfg(target_os = "linux")]
    drop(tokio::task::spawn_blocking(worker));
    #[cfg(not(target_os = "linux"))]
    std::thread::Builder::new()
        .name("clipboard-image".into())
        .spawn(worker)
        .map_err(|_| UNAVAILABLE)?;
    tokio::time::timeout_at(deadline.into(), rx)
        .await
        .map_err(|_| TIMEOUT_MESSAGE)?
        .map_err(|_| UNAVAILABLE)?
}

enum Source {
    Png(Vec<u8>),
    #[cfg(any(target_os = "macos", test))]
    Jpeg(Vec<u8>),
    #[cfg(any(target_os = "macos", test))]
    Tiff(Vec<u8>),
    #[cfg(any(windows, test))]
    Dib(Vec<u8>),
}

fn platform(_deadline: Instant) -> Result<Source> {
    #[cfg(target_os = "macos")]
    {
        macos::read()
    }
    #[cfg(windows)]
    {
        windows::read()
    }
    #[cfg(target_os = "linux")]
    {
        linux::read(_deadline)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        Err(UNAVAILABLE)
    }
}

fn dimensions(width: u32, height: u32) -> Result<()> {
    if width == 0 || height == 0 {
        return Err(INVALID);
    }
    if width > MAX_SIDE || height > MAX_SIDE || u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(TOO_LARGE);
    }
    Ok(())
}

fn png_complete(bytes: &[u8]) -> bool {
    // Follow chunk boundaries. An IEND marker inside metadata does not
    // terminate a PNG. Native HGLOBAL allocations may have tail padding.
    let Some(mut chunks) = bytes.get(8..) else {
        return false;
    };
    while let Some(size) = chunks.first_chunk::<4>() {
        let length = u32::from_be_bytes(*size) as usize;
        if chunks.get(4..8) == Some(b"IEND") {
            return chunks.starts_with(b"\0\0\0\0IEND\xaeB\x60\x82");
        }
        let Some(next) = length
            .checked_add(12)
            .and_then(|offset| chunks.get(offset..))
        else {
            return false;
        };
        chunks = next;
    }
    false
}

fn decode(bytes: &[u8], format: ImageFormat) -> Result<DynamicImage> {
    if bytes.len() > MAX_MESSAGE_IMAGE_BYTES {
        return Err(TOO_LARGE);
    }
    if image_mime_for_bytes(bytes) != Some(format.to_mime_type()) {
        return Err(INVALID);
    }
    // Decoders may accept a truncated stream once the last row is
    // readable. Reject missing end markers, including delayed short reads.
    match format {
        ImageFormat::Png if !png_complete(bytes) => return Err(INVALID),
        ImageFormat::Jpeg if !bytes.ends_with(&[0xff, 0xd9]) => return Err(INVALID),
        _ => {}
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_ALLOC);
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|_| INVALID)?;
    let (width, height) = decoder.dimensions();
    dimensions(width, height)?;
    if decoder.total_bytes() > MAX_ALLOC {
        return Err(TOO_LARGE);
    }
    let orientation = decoder.orientation().map_err(|_| INVALID)?;
    let mut image = DynamicImage::from_decoder(decoder).map_err(|_| INVALID)?;
    image.apply_orientation(orientation);
    Ok(image)
}

/// Re-encode just the displayed pixels. Original metadata, hidden streams,
/// clipboard padding, file names and other pasteboard formats stay local.
fn prepare(source: Source, limit: usize) -> Result<ClipboardImage> {
    let image = match source {
        Source::Png(bytes) => decode(&bytes, ImageFormat::Png)?,
        #[cfg(any(target_os = "macos", test))]
        Source::Jpeg(bytes) => decode(&bytes, ImageFormat::Jpeg)?,
        #[cfg(any(windows, test))]
        Source::Dib(bytes) => dib::decode(&bytes)?,
        #[cfg(any(target_os = "macos", test))]
        Source::Tiff(bytes) => tiff::decode(&bytes)?,
    };
    let mut out = Capped {
        bytes: Vec::new(),
        limit: limit.min(MAX_MESSAGE_IMAGE_BYTES),
    };
    let (width, height) = (image.width(), image.height());
    let encoder = PngEncoder::new(&mut out);
    if image.color().has_alpha() {
        encoder.write_image(
            &image.into_rgba8(),
            width,
            height,
            image::ExtendedColorType::Rgba8,
        )
    } else {
        encoder.write_image(
            &image.into_rgb8(),
            width,
            height,
            image::ExtendedColorType::Rgb8,
        )
    }
    .map_err(|_| TOO_LARGE)?;
    ClipboardImage::from_png(&out.bytes)
}

struct Capped {
    bytes: Vec<u8>,
    limit: usize,
}

impl Write for Capped {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.limit.saturating_sub(self.bytes.len()) {
            return Err(io::Error::other(TOO_LARGE));
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
