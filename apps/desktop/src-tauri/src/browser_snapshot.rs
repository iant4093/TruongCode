//! T75/T80 — native browser screenshots via `WKWebView`'s snapshot API.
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
    }
}
