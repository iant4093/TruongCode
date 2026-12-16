//! T75 — native browser screenshots via `WKWebView`'s snapshot API.
//!
//! On macOS the in-app browser child webviews are real `WKWebView`s. The
//! snapshot is produced natively by WebKit
//! (`takeSnapshotWithConfiguration:completionHandler:` with a
//! `WKSnapshotConfiguration` requesting a bounded width and
//! `afterScreenUpdates = true`), then encoded as PNG through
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
    sender: tokio::sync::oneshot::Sender<Result<BrowserScreenshot, String>>,
) {
    use block2::RcBlock;
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSImage;
    use objc2_foundation::{NSError, NSNumber};
    use objc2_web_kit::{WKSnapshotConfiguration, WKWebView};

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
        if let Some(width) = snapshot_width_points {
            configuration.setSnapshotWidth(Some(&NSNumber::new_f64(width)));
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
    fn non_macos_platforms_report_an_honest_error() {
        #[cfg(not(target_os = "macos"))]
        assert!(MACOS_ONLY_MESSAGE.contains("only available on macOS"));
        #[cfg(target_os = "macos")]
        assert!(MACOS_ONLY_MESSAGE.contains("only available on macOS"));
        assert!(TOO_LARGE_MESSAGE.contains("4 MiB"));
    }
}
