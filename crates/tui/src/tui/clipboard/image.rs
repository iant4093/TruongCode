//! One local clipboard worker. Ctrl+V explicitly requests text or an image.
//! Dedicated image actions never request text. No shell, file URLs, temporary
//! files, arbitrary formats or terminal queries.
use std::io::{self, Cursor, Write};
use std::time::{Duration, Instant};

use image::{
    codecs::png::PngEncoder, DynamicImage, ImageDecoder, ImageEncoder, ImageFormat, ImageReader,
    Limits,
};
use opencode_core::document::MAX_MESSAGE_IMAGE_BYTES;
use opencode_core::image::image_mime_for_bytes;
use tokio::sync::{oneshot, Semaphore};

use crate::{
    cli::attachments::ClipboardImage,
    tui::paste::{normalize, MAX_PASTE_BYTES},
};
use zeroize::Zeroizing;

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

const BAD_TEXT: &str = "Clipboard text is invalid or contains unsafe controls. Draft unchanged.";
const LARGE_TEXT: &str = "Clipboard text exceeds 64 KiB or 1,000 lines. Draft unchanged.";
const NO_PASTE: &str = "No supported plain text or image on the clipboard.";
const FILES: &str = "Use /attach for files. Clipboard files were not opened.";

pub(in crate::tui) enum Paste {
    Image(ClipboardImage),
    Text(Zeroizing<String>),
    Styled(Zeroizing<String>),
}

fn remote() -> bool {
    ["SSH_CONNECTION", "SSH_TTY", "SSH_CLIENT"]
        .iter()
        .any(|key| std::env::var_os(key).is_some())
}

pub(in crate::tui) async fn paste(limit: Result<usize>) -> Result<Paste> {
    if remote() {
        return Err("Local clipboard paste is unavailable over SSH. Use terminal paste.");
    }
    paste_with(&READS, TIMEOUT, limit, |deadline| platform(deadline, true)).await
}

async fn paste_with(
    reads: &'static Semaphore,
    timeout: Duration,
    limit: Result<usize>,
    fetch: impl FnOnce(Instant) -> Result<Source> + Send + 'static,
) -> Result<Paste> {
    receive(reads, timeout, fetch, move |source| match source {
        Source::Text(text) => Ok(Paste::Text(text)),
        Source::Styled(text) => Ok(Paste::Styled(text)),
        image => prepare(image, limit?).map(Paste::Image),
    })
    .await
}

pub(in crate::tui) async fn read(limit: usize) -> Result<ClipboardImage> {
    if remote() {
        return Err("Local image paste is unavailable over SSH. Use /attach.");
    }
    read_with(&READS, TIMEOUT, limit, |deadline| platform(deadline, false)).await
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
    receive(reads, timeout, fetch, move |source| prepare(source, limit)).await
}

async fn receive<T: Send + 'static>(
    reads: &'static Semaphore,
    timeout: Duration,
    fetch: impl FnOnce(Instant) -> Result<Source> + Send + 'static,
    finish: impl FnOnce(Source) -> Result<T> + Send + 'static,
) -> Result<T> {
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
        let content = fetch(deadline).and_then(|source| {
            if tx.is_closed() || Instant::now() >= deadline {
                return Err(TIMEOUT_MESSAGE);
            }
            finish(source)
        });
        drop(permit);
        let _ = tx.send(if Instant::now() < deadline {
            content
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
        .name("clipboard-read".into())
        .spawn(worker)
        .map_err(|_| UNAVAILABLE)?;
    tokio::time::timeout_at(deadline.into(), rx)
        .await
        .map_err(|_| TIMEOUT_MESSAGE)?
        .map_err(|_| UNAVAILABLE)?
}

fn text_source(text: &str) -> Result<Source> {
    if text.is_empty() {
        return Err(NO_PASTE);
    }
    if text.len() > MAX_PASTE_BYTES {
        return Err(LARGE_TEXT);
    }
    let plain = crate::tui::paste::without_colors(text);
    let text = plain.as_ref().map_or(text, |s| s.as_str());
    if text.is_empty() {
        return Err(NO_PASTE);
    }
    if text.chars().any(|ch| {
        !matches!(ch, '\r' | '\n' | '\t') && crate::questions::unsupported_answer_char(ch)
    }) {
        return Err(BAD_TEXT);
    }
    let value = normalize(text).ok_or(LARGE_TEXT)?;
    Ok(if plain.is_some() {
        Source::Styled(value)
    } else {
        Source::Text(value)
    })
}

#[cfg(any(target_os = "macos", target_os = "linux", test))]
fn utf8(bytes: Vec<u8>) -> Result<Source> {
    let bytes = Zeroizing::new(bytes);
    text_source(std::str::from_utf8(&bytes).map_err(|_| BAD_TEXT)?)
}

#[cfg(any(windows, test))]
const UTF16_LIMIT: usize = 2 * (MAX_PASTE_BYTES + 1);

#[cfg(any(windows, test))]
fn utf16(bytes: Vec<u8>) -> Result<Source> {
    let bytes = Zeroizing::new(bytes);
    if bytes.len() > UTF16_LIMIT {
        return Err(LARGE_TEXT);
    }
    let units = bytes
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]));
    // CF_UNICODETEXT is NUL terminated. GlobalSize includes possible
    // allocator padding and cannot be used as the text length.
    let end = units.clone().position(|unit| unit == 0).ok_or(BAD_TEXT)?;
    let mut text = Zeroizing::new(String::with_capacity(end));
    for decoded in char::decode_utf16(units.take(end)) {
        let ch = decoded.map_err(|_| BAD_TEXT)?;
        if text.len() + ch.len_utf8() > MAX_PASTE_BYTES {
            return Err(LARGE_TEXT);
        }
        text.push(ch);
    }
    text_source(&text)
}

enum Source {
    Text(Zeroizing<String>),
    Styled(Zeroizing<String>),
    Png(Vec<u8>),
    #[cfg(any(target_os = "macos", test))]
    Jpeg(Vec<u8>),
    #[cfg(any(target_os = "macos", test))]
    Tiff(Vec<u8>),
    #[cfg(any(windows, test))]
    Dib(Vec<u8>),
}

fn platform(_deadline: Instant, _allow_text: bool) -> Result<Source> {
    #[cfg(target_os = "macos")]
    {
        macos::read(_allow_text)
    }
    #[cfg(windows)]
    {
        windows::read(_allow_text)
    }
    #[cfg(target_os = "linux")]
    {
        linux::read(_deadline, _allow_text)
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
        Source::Text(_) | Source::Styled(_) => return Err(EMPTY),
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
