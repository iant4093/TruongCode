//! Capture only the bound WebView2 child. The two fixed protocol calls go
//! through its in-process COM controller, with no debugging port or page IPC.
use crate::browser_screenshot::{
    MAX_FULL_PAGE_HEIGHT_CSS, MAX_FULL_PAGE_PIXELS, MAX_SCREENSHOT_PIXELS,
};
use crate::browser_snapshot::{
    BrowserScreenshot, SnapshotClip, MAX_SCREENSHOT_BYTES, MAX_SNAPSHOT_WIDTH_POINTS,
    TOO_LARGE_MESSAGE,
};
use serde_json::{json, Value};

const INVALID: &str = "WebView2 returned invalid screenshot data.";
const LAYOUT: &str =
    "Cannot determine the WebView2 page bounds. Wait for the page to finish loading.";

fn parameters(
    layout: &Value,
    bounds: (f64, f64),
    clip: Option<SnapshotClip>,
    full: bool,
) -> Result<Value, &'static str> {
    let viewport = &layout["cssVisualViewport"];
    let positive = |v: &Value| {
        v.as_f64()
            .filter(|n| n.is_finite() && *n > 0.0)
            .ok_or(LAYOUT)
    };
    let vw = positive(&viewport["clientWidth"])?;
    let vh = positive(&viewport["clientHeight"])?;
    let mut x = viewport["pageX"].as_f64().ok_or(LAYOUT)?;
    let mut y = viewport["pageY"].as_f64().ok_or(LAYOUT)?;
    let (width, height) = if full {
        x = 0.0;
        y = 0.0;
        (vw, positive(&layout["cssContentSize"]["height"])?.max(vh))
    } else if let Some(rect) = clip {
        if !rect.is_valid()
            || rect.x + rect.width > bounds.0 + 0.5
            || rect.y + rect.height > bounds.1 + 0.5
        {
            return Err(LAYOUT);
        }
        // The shared clip planner uses logical view points. The WebView2
        // compositor expects absolute document coordinates in CSS pixels.
        let sx = vw / bounds.0;
        let sy = vh / bounds.1;
        x += rect.x * sx;
        y += rect.y * sy;
        (rect.width * sx, rect.height * sy)
    } else {
        (vw, vh)
    };
    let budget = if full {
        MAX_FULL_PAGE_PIXELS
    } else {
        MAX_SCREENSHOT_PIXELS
    };
    if !SnapshotClip::new(x, y, width, height).is_valid()
        || height > MAX_FULL_PAGE_HEIGHT_CSS
        || width.ceil() * height.ceil() > budget as f64
    {
        return Err("The screenshot exceeds the capture limits. Try a smaller region.");
    }
    let scale = (MAX_SNAPSHOT_WIDTH_POINTS / width).min(1.0);
    Ok(
        json!({"format":"png", "fromSurface":true, "captureBeyondViewport":full,
              "clip":{"x":x, "y":y, "width":width, "height":height, "scale":scale}}),
    )
}

fn decode(response: &Value, full: bool) -> Result<BrowserScreenshot, &'static str> {
    let data = response["data"].as_str().ok_or(INVALID)?;
    if data.len() > MAX_SCREENSHOT_BYTES.div_ceil(3) * 4 {
        return Err(TOO_LARGE_MESSAGE);
    }
    let bytes = opencode_core::image::decode_base64(data).map_err(|_| INVALID)?;
    if bytes.len() > MAX_SCREENSHOT_BYTES {
        return Err(TOO_LARGE_MESSAGE);
    }
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR")
        || !bytes.ends_with(b"\0\0\0\0IEND\xaeB`\x82")
        || bytes.len() < 45
    {
        return Err(INVALID);
    }
    let width = u32::from_be_bytes(bytes[16..20].try_into().map_err(|_| INVALID)?);
    let height = u32::from_be_bytes(bytes[20..24].try_into().map_err(|_| INVALID)?);
    let limit = if full {
        MAX_FULL_PAGE_PIXELS
    } else {
        MAX_SCREENSHOT_PIXELS
    };
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > limit {
        return Err(INVALID);
    }
    Ok(BrowserScreenshot {
        media_type: "image/png",
        bytes,
        width,
        height,
    })
}

#[cfg(windows)]
async fn call(view: &tauri::Webview, method: &'static str, args: Value) -> Result<Value, String> {
    use webview2_com::{CallDevToolsProtocolMethodCompletedHandler, CoTaskMemPWSTR};
    let (tx, rx) = tokio::sync::oneshot::channel();
    view.with_webview(move |platform| {
        if tx.is_closed() {
            return;
        }
        let method = CoTaskMemPWSTR::from(method);
        let args = CoTaskMemPWSTR::from(args.to_string().as_str());
        // SAFETY: Tauri runs this closure on the owning UI thread. The
        // controller and COM strings stay alive for the call. WebView2 keeps
        // a reference to the callback until completion. Only owned data
        // crosses back to the async task, even on cancellation.
        unsafe {
            let Ok(webview) = platform.controller().CoreWebView2() else {
                return;
            };
            let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(
                move |result, body| {
                    let _ = tx.send(result.map(|()| body).map_err(|err| err.to_string()));
                    Ok(())
                },
            ));
            // Immediate failure drops the callback, closing the receiver.
            let _ = webview.CallDevToolsProtocolMethod(
                *method.as_ref().as_pcwstr(),
                *args.as_ref().as_pcwstr(),
                &handler,
            );
        }
    })
    .map_err(|err| err.to_string())?;
    let data = rx
        .await
        .map_err(|_| "WebView2 screenshot request was cancelled.")??;
    if data.len() > MAX_SCREENSHOT_BYTES.div_ceil(3) * 4 + 1024 {
        return Err(TOO_LARGE_MESSAGE.into());
    }
    serde_json::from_str(&data).map_err(|_| INVALID.into())
}

#[cfg(windows)]
pub(super) async fn capture(
    view: &tauri::Webview,
    bounds: (f64, f64),
    clip: Option<SnapshotClip>,
    full: bool,
) -> Result<BrowserScreenshot, String> {
    let layout = call(view, "Page.getLayoutMetrics", json!({})).await?;
    let params = parameters(&layout, bounds, clip, full)?;
    let result = call(view, "Page.captureScreenshot", params).await?;
    decode(&result, full).map_err(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scaled_and_scrolled_clips_stay_inside_the_bound_view() {
        let layout = json!({"cssVisualViewport":{"pageX":50,"pageY":200,"clientWidth":1200,"clientHeight":800},"cssContentSize":{"height":10000}});
        let bounds = (600., 400.);
        let region = parameters(
            &layout,
            bounds,
            Some(SnapshotClip::new(10., 15., 120., 80.)),
            false,
        )
        .expect("clip");
        assert_eq!(
            region["clip"],
            json!({"x":70.0,"y":230.0,"width":240.0,"height":160.0,"scale":1.0})
        );
        assert_eq!(region["captureBeyondViewport"], false);
        let full = parameters(&layout, bounds, None, true).expect("full");
        assert_eq!(full["clip"]["y"], 0.);
        assert_eq!(full["clip"]["height"], 10000.);
        assert_eq!(full["clip"]["scale"], 1024. / 1200.);
        assert_eq!(full["captureBeyondViewport"], true);
        assert!(parameters(
            &layout,
            bounds,
            Some(SnapshotClip::new(550., 0., 80., 30.)),
            false
        )
        .is_err());
        let mut bad = layout.clone();
        bad["cssContentSize"]["height"] = json!(20_001);
        assert!(parameters(&bad, bounds, None, true).is_err());
        assert!(parameters(&Value::Null, bounds, None, false).is_err());
    }

    #[test]
    fn webview2_rejects_malformed_and_oversized_pngs() {
        let body = json!({"data":"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="});
        let image = decode(&body, false).expect("PNG");
        assert_eq!((image.width, image.height), (1, 1));
        let mut bytes = image.bytes;
        bytes[16..20].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(decode(
            &json!({"data":opencode_core::image::encode_base64(&bytes)}),
            true
        )
        .is_err());
        assert!(decode(&json!({"data":"not-a-png"}), false).is_err());
        assert_eq!(
            decode(&json!({"data":"A".repeat(MAX_SCREENSHOT_BYTES*2)}), false),
            Err(TOO_LARGE_MESSAGE)
        );
    }
}
