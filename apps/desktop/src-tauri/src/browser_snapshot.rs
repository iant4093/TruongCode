//! T75/T80/T106 — native browser screenshots via `WKWebView`'s snapshot API.
//!
//! On macOS the in-app browser child webviews are real `WKWebView`s. The
//! snapshot is produced natively by WebKit
//! (`takeSnapshotWithConfiguration:completionHandler:` with a
//! `WKSnapshotConfiguration` requesting a bounded width, optional view-coordinate
//! `rect` clip for T80 element/region captures, and `afterScreenUpdates = true`),
//! then encoded as PNG through
//! `NSImage.TIFFRepresentation` → `NSBitmapImageRep` →
//! `representationUsingType:PNG`. Because WebKit renders the snapshot itself it
//! includes the current page exactly as displayed — including cross-origin
//! resources, canvases and CSS — with no page JavaScript, no IPC and no file
//! writes.
//!
//! `start_snapshot` must be called on the main thread (from
//! `tauri::Webview::with_webview`, which guarantees that). The completion
//! handler runs on the main thread, converts the `NSImage` to PNG bytes there
//! and sends plain `Send` data back to the async caller through a oneshot
//! channel; the caller applies the timeout and caps.
//!
//! T106 adds [`stitch_full_page_tiles`]: long full pages are captured as
//! overlapping native tile snapshots and stitched here. The geometry (which
//! rows of each tile land where) is the pure
//! [`crate::browser_screenshot::plan_stitch`] plan; this module only decodes
//! the tile PNGs with AppKit, copies the planned rows into one RGBA canvas and
//! re-encodes the canvas as PNG through `NSBitmapImageRep` — no CoreGraphics
//! context, no scaling/resampling, so every copied pixel is byte-identical to
//! the tile snapshot.
//!
//! Non-macOS targets have no snapshot implementation in this build and return
//! a clean [`MACOS_ONLY_MESSAGE`] error (never a fake placeholder image).

use std::time::Duration;

/// T80 — a rectangle to capture in webview view coordinates (points). The
/// caller plans it from CSS pixels so it always lies inside the webview bounds;
/// `start_snapshot` additionally validates it and ignores invalid rects.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SnapshotClip {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl SnapshotClip {
    pub fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// True when every value is finite, the origin is non-negative and the
    /// rectangle has a positive area. Anything else is rejected before it can
    /// reach `WKSnapshotConfiguration.rect`.
    pub fn is_valid(&self) -> bool {
        [self.x, self.y, self.width, self.height]
            .iter()
            .all(|value| value.is_finite())
            && self.x >= 0.0
            && self.y >= 0.0
            && self.width > 0.0
            && self.height > 0.0
    }
}

/// Clamp a requested snapshot width to the 1024 pt cap. `None` means "use the
/// rect/view width"; non-finite or non-positive requests are ignored rather
/// than forwarded to WebKit.
pub fn resolve_snapshot_width(requested: Option<f64>) -> Option<f64> {
    match requested {
        Some(width) if width.is_finite() && width > 0.0 => {
            Some(width.min(MAX_SNAPSHOT_WIDTH_POINTS))
        }
        _ => None,
    }
}

/// Result of one native browser capture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserScreenshot {
    /// `image/png` (the only output format in this build).
    pub media_type: &'static str,
    /// Raw PNG bytes (not base64).
    pub bytes: Vec<u8>,
    /// Pixel width of the captured image.
    pub width: u32,
    /// Pixel height of the captured image.
    pub height: u32,
}

/// Maximum decoded screenshot size attached as a tool-result image. Matches
/// the shared per-image cap in `opencode_core::image`.
pub const MAX_SCREENSHOT_BYTES: usize = 4 * 1024 * 1024;

/// Largest requested snapshot width in points. The snapshot is only scaled
/// down (never up) when the native view is wider, which keeps retina PNGs
/// comfortably under [`MAX_SCREENSHOT_BYTES`].
pub const MAX_SNAPSHOT_WIDTH_POINTS: f64 = 1024.0;

/// How long the async caller waits for the native completion handler.
pub const SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(5);

/// Clean error returned on platforms without the native snapshot path.
pub const MACOS_ONLY_MESSAGE: &str =
    "Browser screenshots are only available on macOS in this build.";

/// Error for a capture that produced more bytes than the tool-result image cap.
pub const TOO_LARGE_MESSAGE: &str =
    "The browser screenshot is too large to attach (over the 4 MiB image limit).";

/// Clean error when the stitched RGBA canvas cannot be allocated.
pub const STITCH_MEMORY_ERROR: &str =
    "Not enough memory for a full-page screenshot of this size; capture a region or element instead.";

/// T106 — stitch overlapping tile snapshots into one full-page PNG.
///
/// `tiles` are the native PNG snapshots in planner order (`tiles[i]` belongs to
/// `spans[i]`); the pure [`crate::browser_screenshot::plan_stitch`] plan
/// derives the canvas size and the exact source-row ranges from the actual
/// tile pixel sizes. Every full tile must decode to 8-bit, non-planar
/// 4-sample RGBA (alpha first or last, non-premultiplied) — the format
/// `NSBitmapImageRep` produces for the snapshots' PNGs; anything else is
/// rejected cleanly rather than mis-copied. Rows are copied verbatim (no
/// resampling, no colour-space conversion) into a single `NSBitmapImageRep`
/// backed by the caller-owned RGBA buffer, then encoded as PNG and checked
/// against the 4 MiB cap.
///
/// Must run on the main thread (AppKit); callers invoke it from
/// `Webview::with_webview` / the main-thread completion path. The whole
/// decode/copy/encode sequence runs inside an autorelease pool.
#[cfg(target_os = "macos")]
pub fn stitch_full_page_tiles(
    tiles: Vec<BrowserScreenshot>,
    spans: &[crate::browser_screenshot::TileSpan],
) -> Result<BrowserScreenshot, String> {
    use crate::browser_screenshot::{plan_stitch, TILE_STITCH_ERROR};
    use objc2::rc::autoreleasepool;
    use objc2::AnyThread;
    use objc2_app_kit::{
        NSBitmapFormat, NSBitmapImageFileType, NSBitmapImageRep, NSDeviceRGBColorSpace,
    };
    use objc2_foundation::{NSData, NSDictionary};

    let pixels: Vec<(u32, u32)> = tiles.iter().map(|tile| (tile.width, tile.height)).collect();
    let plan = plan_stitch(spans, &pixels)?;
    let stitch_failed = || TILE_STITCH_ERROR.to_owned();
    let width = usize::try_from(plan.width_px).map_err(|_| stitch_failed())?;
    let height = usize::try_from(plan.height_px).map_err(|_| stitch_failed())?;
    let stride = width.checked_mul(4).ok_or_else(stitch_failed)?;
    let buffer_len = stride.checked_mul(height).ok_or_else(stitch_failed)?;
    let mut buffer: Vec<u8> = Vec::new();
    buffer
        .try_reserve_exact(buffer_len)
        .map_err(|_| STITCH_MEMORY_ERROR.to_owned())?;
    buffer.resize(buffer_len, 0);
    let width_i = isize::try_from(plan.width_px).map_err(|_| stitch_failed())?;
    let height_i = isize::try_from(plan.height_px).map_err(|_| stitch_failed())?;
    let stride_i = isize::try_from(stride).map_err(|_| stitch_failed())?;

    autoreleasepool(|_| -> Result<BrowserScreenshot, String> {
        for (index, tile) in tiles.into_iter().enumerate() {
            let Some(copy) = plan.copies.iter().find(|copy| copy.tile == index) else {
                return Err(stitch_failed());
            };
            // SAFETY: the tile bytes are a PNG produced by `encode_snapshot`
            // (or a test fixture); `initWithData:` either returns a decoded
            // bitmap rep or `None`. Every pointer/row range below is bounds
            // checked against the decoded rep and the stitched canvas before
            // it is read/written.
            unsafe {
                let data = NSData::from_vec(tile.bytes);
                let rep = NSBitmapImageRep::initWithData(NSBitmapImageRep::alloc(), &data)
                    .ok_or_else(stitch_failed)?;
                let tile_width = u32::try_from(rep.pixelsWide()).map_err(|_| stitch_failed())?;
                let tile_height = u32::try_from(rep.pixelsHigh()).map_err(|_| stitch_failed())?;
                if tile_width != tile.width || tile_height != tile.height {
                    return Err(stitch_failed());
                }
                let format = rep.bitmapFormat();
                if rep.isPlanar()
                    || rep.samplesPerPixel() != 4
                    || rep.bitsPerSample() != 8
                    || rep.bitsPerPixel() != 32
                    || !format.contains(NSBitmapFormat::AlphaNonpremultiplied)
                {
                    return Err(stitch_failed());
                }
                let alpha_first = format.contains(NSBitmapFormat::AlphaFirst);
                let src = rep.bitmapData();
                if src.is_null() {
                    return Err(stitch_failed());
                }
                let src_stride = usize::try_from(rep.bytesPerRow()).map_err(|_| stitch_failed())?;
                let copy_rows = usize::try_from(copy.rows).map_err(|_| stitch_failed())?;
                let src_start = usize::try_from(copy.source_row).map_err(|_| stitch_failed())?;
                let dst_start = usize::try_from(copy.output_row).map_err(|_| stitch_failed())?;
                if src_stride < stride
                    || src_start + copy_rows
                        > usize::try_from(tile_height).map_err(|_| stitch_failed())?
                    || dst_start + copy_rows > height
                {
                    return Err(stitch_failed());
                }
                for row in 0..copy_rows {
                    let src_row = src.add((src_start + row) * src_stride);
                    let dst_offset = (dst_start + row) * stride;
                    let dst_row = &mut buffer[dst_offset..dst_offset + stride];
                    if alpha_first {
                        // Normalise ARGB rows to the RGBA layout of the
                        // destination bitmap (alpha last, non-premultiplied).
                        let source = std::slice::from_raw_parts(src_row, stride);
                        for (source_px, dest_px) in
                            source.chunks_exact(4).zip(dst_row.chunks_exact_mut(4))
                        {
                            dest_px[0] = source_px[1];
                            dest_px[1] = source_px[2];
                            dest_px[2] = source_px[3];
                            dest_px[3] = source_px[0];
                        }
                    } else {
                        std::ptr::copy_nonoverlapping(src_row, dst_row.as_mut_ptr(), stride);
                    }
                }
            }
        }
        // SAFETY: `planes` holds one valid pointer to the live, zero-initialised
        // RGBA buffer (width*height*4 bytes, `stride` bytes per row). The
        // bitmap rep references this memory until it is encoded below; the
        // buffer is not mutated or dropped while the rep is alive.
        unsafe {
            let mut planes: [*mut u8; 1] = [buffer.as_mut_ptr()];
            let output = NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bitmapFormat_bytesPerRow_bitsPerPixel(
                NSBitmapImageRep::alloc(),
                planes.as_mut_ptr(),
                width_i,
                height_i,
                8,
                4,
                true,
                false,
                NSDeviceRGBColorSpace,
                NSBitmapFormat::AlphaNonpremultiplied,
                stride_i,
                32,
            )
            .ok_or_else(|| "The stitched full-page bitmap could not be created.".to_owned())?;
            let properties = NSDictionary::new();
            let png = output
                .representationUsingType_properties(NSBitmapImageFileType::PNG, &properties)
                .ok_or_else(|| {
                    "The stitched full-page screenshot could not be encoded as PNG.".to_owned()
                })?;
            let bytes = png.to_vec();
            if bytes.is_empty() {
                return Err("The stitched full-page screenshot produced an empty PNG.".to_owned());
            }
            if bytes.len() > MAX_SCREENSHOT_BYTES {
                return Err(TOO_LARGE_MESSAGE.to_owned());
            }
            Ok(BrowserScreenshot {
                media_type: "image/png",
                bytes,
                width: plan.width_px,
                height: plan.height_px,
            })
        }
    })
}

/// Begin a native snapshot on the main thread and deliver the PNG bytes via
/// `sender`. Must be called from `Webview::with_webview` on macOS.
#[cfg(target_os = "macos")]
pub fn start_snapshot(
    webview_ptr: *mut std::ffi::c_void,
    snapshot_width_points: Option<f64>,
    clip: Option<SnapshotClip>,
    sender: tokio::sync::oneshot::Sender<Result<BrowserScreenshot, String>>,
) {
    use block2::RcBlock;
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSImage;
    use objc2_foundation::{NSError, NSNumber, NSPoint, NSRect, NSSize};
    use objc2_web_kit::{WKSnapshotConfiguration, WKWebView};

    if let Some(clip) = clip {
        if !clip.is_valid() {
            let _ = sender.send(Err("The screenshot clip rectangle is invalid.".to_owned()));
            return;
        }
    }

    if webview_ptr.is_null() {
        let _ = sender.send(Err(
            "The browser view is not available for a screenshot.".to_owned()
        ));
        return;
    }
    let Some(mtm) = MainThreadMarker::new() else {
        let _ = sender.send(Err(
            "The browser screenshot must be requested on the main thread.".to_owned(),
        ));
        return;
    };
    // SAFETY: `Webview::with_webview` invokes this on the main thread while the
    // tab's child webview is alive; the pointer is its WKWebView handle.
    unsafe {
        let view: &WKWebView = &*webview_ptr.cast::<WKWebView>();
        let configuration = WKSnapshotConfiguration::new(mtm);
        configuration.setAfterScreenUpdates(true);
        if let Some(width) = resolve_snapshot_width(snapshot_width_points) {
            configuration.setSnapshotWidth(Some(&NSNumber::new_f64(width)));
        }
        if let Some(clip) = clip {
            // WKWebView is a flipped view: view coordinates have their origin at
            // the top-left, matching `getBoundingClientRect()` / `scrollIntoView`
            // arithmetic in `browser_screenshot.rs`. Only the visible viewport
            // (after scrolling) can be clipped — full-page uses a resized view.
            configuration.setRect(NSRect::new(
                NSPoint::new(clip.x, clip.y),
                NSSize::new(clip.width, clip.height),
            ));
        }
        // The completion block is `Fn` (WebKit could in principle invoke it
        // more than once), so the oneshot sender is taken out on first call and
        // later calls are no-ops.
        let sender = std::sync::Mutex::new(Some(sender));
        let block = RcBlock::new(move |image: *mut NSImage, error: *mut NSError| {
            // SAFETY: WebKit passes either a valid NSImage or a valid NSError;
            // this closure is lexically inside the `unsafe` block above. The
            // pool drains the autoreleased NSImage/TIFF/PNG temporaries as soon
            // as the conversion finishes instead of waiting for the run loop.
            let outcome = objc2::rc::autoreleasepool(|_| encode_snapshot(image, error));
            let sender = sender.lock().ok().and_then(|mut guard| guard.take());
            if let Some(sender) = sender {
                let _ = sender.send(outcome);
            }
        });
        view.takeSnapshotWithConfiguration_completionHandler(Some(&configuration), &block);
    }
}

/// Convert the `NSImage` handed to the completion handler into PNG bytes and
/// pixel dimensions. Runs on the main thread inside the completion handler.
#[cfg(target_os = "macos")]
unsafe fn encode_snapshot(
    image: *mut objc2_app_kit::NSImage,
    error: *mut objc2_foundation::NSError,
) -> Result<BrowserScreenshot, String> {
    use objc2::AllocAnyThread;
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSImage};
    use objc2_foundation::NSDictionary;

    if !error.is_null() {
        let message = (*error).localizedDescription().to_string();
        return Err(format!("Browser snapshot failed: {message}"));
    }
    if image.is_null() {
        return Err("Browser snapshot returned no image.".to_owned());
    }
    let image: &NSImage = &*image;
    let tiff = image
        .TIFFRepresentation()
        .ok_or_else(|| "Browser snapshot returned no image data.".to_owned())?;
    let bitmap = NSBitmapImageRep::initWithData(NSBitmapImageRep::alloc(), &tiff)
        .ok_or_else(|| "Browser snapshot image could not be decoded.".to_owned())?;
    let width = u32::try_from(bitmap.pixelsWide()).unwrap_or(0);
    let height = u32::try_from(bitmap.pixelsHigh()).unwrap_or(0);
    if width == 0 || height == 0 {
        return Err("Browser snapshot returned an empty image.".to_owned());
    }
    let properties = NSDictionary::new();
    let png = bitmap
        .representationUsingType_properties(NSBitmapImageFileType::PNG, &properties)
        .ok_or_else(|| "Browser snapshot could not be encoded as PNG.".to_owned())?;
    let bytes = png.to_vec();
    if bytes.is_empty() {
        return Err("Browser snapshot produced an empty PNG.".to_owned());
    }
    if bytes.len() > MAX_SCREENSHOT_BYTES {
        return Err(TOO_LARGE_MESSAGE.to_owned());
    }
    Ok(BrowserScreenshot {
        media_type: "image/png",
        bytes,
        width,
        height,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screenshot_constants_match_the_shared_tool_result_image_cap() {
        assert_eq!(
            MAX_SCREENSHOT_BYTES,
            opencode_core::image::MAX_TOOL_RESULT_IMAGE_BYTES
        );
        assert!(SNAPSHOT_TIMEOUT >= Duration::from_secs(1));
        assert_eq!(MAX_SNAPSHOT_WIDTH_POINTS, 1024.0);
    }

    #[test]
    fn snapshot_clip_validation_rejects_bad_rects_before_webkit() {
        assert!(SnapshotClip::new(0.0, 0.0, 10.0, 10.0).is_valid());
        assert!(SnapshotClip::new(5.5, 6.25, 0.5, 0.5).is_valid());
        for bad in [
            SnapshotClip::new(-1.0, 0.0, 10.0, 10.0),
            SnapshotClip::new(0.0, -0.1, 10.0, 10.0),
            SnapshotClip::new(0.0, 0.0, 0.0, 10.0),
            SnapshotClip::new(0.0, 0.0, 10.0, -2.0),
            SnapshotClip::new(f64::NAN, 0.0, 10.0, 10.0),
            SnapshotClip::new(0.0, 0.0, f64::INFINITY, 10.0),
        ] {
            assert!(!bad.is_valid(), "{bad:?}");
        }
    }

    #[test]
    fn snapshot_width_is_clamped_to_the_1024pt_cap_and_never_negative() {
        assert_eq!(resolve_snapshot_width(None), None);
        assert_eq!(resolve_snapshot_width(Some(300.0)), Some(300.0));
        assert_eq!(resolve_snapshot_width(Some(1024.0)), Some(1024.0));
        assert_eq!(resolve_snapshot_width(Some(4000.0)), Some(1024.0));
        assert_eq!(resolve_snapshot_width(Some(0.0)), None);
        assert_eq!(resolve_snapshot_width(Some(-5.0)), None);
        assert_eq!(resolve_snapshot_width(Some(f64::NAN)), None);
        assert_eq!(resolve_snapshot_width(Some(f64::INFINITY)), None);
    }

    #[test]
    fn non_macos_platforms_report_an_honest_error() {
        #[cfg(not(target_os = "macos"))]
        assert!(MACOS_ONLY_MESSAGE.contains("only available on macOS"));
        #[cfg(target_os = "macos")]
        assert!(MACOS_ONLY_MESSAGE.contains("only available on macOS"));
        assert!(TOO_LARGE_MESSAGE.contains("4 MiB"));
        assert!(STITCH_MEMORY_ERROR.contains("Not enough memory"));
    }

    /// Build a tiny RGBA PNG tile with `rows.len()` rows of one solid colour
    /// per row (width pixels wide), the same AppKit bitmap path the snapshot
    /// encoder uses.
    #[cfg(target_os = "macos")]
    fn solid_tile_png(width: u32, rows: &[[u8; 4]]) -> BrowserScreenshot {
        use objc2::rc::autoreleasepool;
        use objc2::AnyThread;
        use objc2_app_kit::{
            NSBitmapFormat, NSBitmapImageFileType, NSBitmapImageRep, NSDeviceRGBColorSpace,
        };
        use objc2_foundation::NSDictionary;

        let height = u32::try_from(rows.len()).expect("rows");
        let mut pixels: Vec<u8> = Vec::with_capacity((width * height * 4) as usize);
        for row in rows {
            for _ in 0..width {
                pixels.extend_from_slice(row);
            }
        }
        autoreleasepool(|_| {
            // SAFETY: `pixels` is a live width*height*4 RGBA buffer and the rep
            // only references it until the PNG encode below finishes.
            unsafe {
                let mut planes: [*mut u8; 1] = [pixels.as_mut_ptr()];
                let rep = NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bitmapFormat_bytesPerRow_bitsPerPixel(
                    NSBitmapImageRep::alloc(),
                    planes.as_mut_ptr(),
                    isize::try_from(width).expect("width"),
                    isize::try_from(height).expect("height"),
                    8,
                    4,
                    true,
                    false,
                    NSDeviceRGBColorSpace,
                    NSBitmapFormat::AlphaNonpremultiplied,
                    isize::try_from(width * 4).expect("stride"),
                    32,
                )
                .expect("tile bitmap");
                let png = rep
                    .representationUsingType_properties(
                        NSBitmapImageFileType::PNG,
                        &NSDictionary::new(),
                    )
                    .expect("tile png");
                BrowserScreenshot {
                    media_type: "image/png",
                    bytes: png.to_vec(),
                    width,
                    height,
                }
            }
        })
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn stitch_full_page_tiles_copies_planned_rows_without_resampling() {
        use crate::browser_screenshot::TileSpan;
        use objc2::rc::autoreleasepool;
        use objc2::AnyThread;
        use objc2_app_kit::NSBitmapImageRep;
        use objc2_foundation::NSData;

        let red = [224u8, 32, 32, 255];
        let green = [34, 170, 68, 255];
        let blue = [32, 80, 224, 255];
        // Tile A: 4 CSS px tall (1 px per CSS px), rows red, red, green, green.
        let tile_a = solid_tile_png(4, &[red, red, green, green]);
        // Tile B starts at CSS y = 2 and covers CSS 2..4 with blue rows.
        let tile_b = solid_tile_png(4, &[blue, blue]);
        let spans = [
            TileSpan {
                top_css: 0.0,
                view_height_css: 4.0,
            },
            TileSpan {
                top_css: 2.0,
                view_height_css: 2.0,
            },
        ];
        let stitched = stitch_full_page_tiles(vec![tile_a, tile_b], &spans).expect("stitch");
        assert_eq!(stitched.media_type, "image/png");
        assert_eq!((stitched.width, stitched.height), (4, 4));
        assert!(stitched.bytes.starts_with(&[0x89, b'P', b'N', b'G']));
        // Rows 2..4 come from tile B (the seam), rows 0..2 from tile A: the
        // overlap rows in tile A (green at CSS y=2..4) are cropped away.
        autoreleasepool(|_| {
            // SAFETY: the stitched bytes are a PNG we just encoded; the decoded
            // rep is only read here.
            unsafe {
                let data = NSData::from_vec(stitched.bytes);
                let rep = NSBitmapImageRep::initWithData(NSBitmapImageRep::alloc(), &data)
                    .expect("decode stitched");
                assert_eq!((rep.pixelsWide(), rep.pixelsHigh()), (4, 4));
                let bitmap = rep.bitmapData();
                assert!(!bitmap.is_null());
                let stride = usize::try_from(rep.bytesPerRow()).expect("stride");
                for (row, expected) in [red, red, blue, blue].into_iter().enumerate() {
                    let mut pixel = [0u8; 4];
                    std::ptr::copy_nonoverlapping(bitmap.add(row * stride), pixel.as_mut_ptr(), 4);
                    assert_eq!(pixel, expected, "row {row}");
                }
            }
        });
    }
}
