//! T80 — pure planning and validation for the `browser_screenshot` modes.
//!
//! `browser_screenshot` keeps its T75 viewport capture as the default and adds
//! three explicitly selected modes:
//!
//! * **full page** (`full_page: true`) — the whole scrollable document,
//!   captured by temporarily resizing the tab's native webview to the measured
//!   content height (bounded) and taking one native snapshot;
//! * **element** (`selector` CSS selector or `ref` = `@eN` from
//!   `browser_snapshot`) — the element is scrolled into view and its exact
//!   bounding box is captured with `WKSnapshotConfiguration.rect`;
//! * **region** (`region: { x, y, width, height }` in viewport CSS pixels) —
//!   one viewport rectangle captured with `WKSnapshotConfiguration.rect`.
//!
//! Modes are mutually exclusive and every argument-shape / numeric check runs
//! **before** the browser permission prompt and before any page script. This
//! module is pure (no Tauri, no page, no snapshot) so the geometry, caps and
//! error copy are unit-testable; `browser_tools.rs` supplies the page scripts
//! and the native capture calls live in `browser.rs` / `browser_snapshot.rs`.
//!
//! Caps (deliberately small and explicit — a screenshot is an LLM-bound
//! tool-result image capped at 4 MiB by `opencode_core::image`):
//!
//! * full-page content height: [`MAX_FULL_PAGE_HEIGHT_CSS`] CSS pixels;
//! * estimated output raster: [`MAX_SCREENSHOT_PIXELS`] pixels (width after
//!   the 1024 pt snapshot-width cap × device pixel ratio × height);
//! * element captures must fit inside the current viewport (a clean error
//!   suggests `region` / `full_page` for larger elements);
//! * region coordinates must lie inside the viewport in CSS pixels.

use serde::Deserialize;
use serde_json::Value;

/// Maximum document `scrollHeight` (CSS pixels) for `full_page: true`.
pub const MAX_FULL_PAGE_HEIGHT_CSS: f64 = 6000.0;
/// Maximum estimated output raster area (pixels) for any screenshot mode.
pub const MAX_SCREENSHOT_PIXELS: u64 = 12_000_000;
/// Maximum length of a `selector` / `ref` argument.
pub const MAX_SELECTOR_CHARS: usize = 512;
/// Largest accepted region edge (CSS pixels), a sanity bound before the
/// viewport check.
pub const MAX_REGION_EDGE_CSS: f64 = 100_000.0;
/// Snapshot width cap in points (matches `browser_snapshot::MAX_SNAPSHOT_WIDTH_POINTS`).
pub const MAX_SNAPSHOT_WIDTH_POINTS: f64 = 1024.0;
/// Native full-page view height cap in points: 6000 CSS px at 100% zoom.
pub const MAX_FULL_PAGE_HEIGHT_POINTS: f64 = 12_000.0;

/// Exact clean error for a full page taller than [`MAX_FULL_PAGE_HEIGHT_CSS`].
pub const FULL_PAGE_TOO_TALL_ERROR: &str =
    "Page is too tall for a full-page screenshot (max 6000 px); capture a region or element instead.";

/// Clean error for a full page whose estimated raster exceeds
/// [`MAX_SCREENSHOT_PIXELS`].
pub const FULL_PAGE_TOO_LARGE_ERROR: &str =
    "Page is too large for a full-page screenshot (over 12 megapixels at this width); capture a region or element instead.";

/// Clean error for a region/element whose estimated raster exceeds
/// [`MAX_SCREENSHOT_PIXELS`].
pub const CLIP_TOO_LARGE_ERROR: &str =
    "That screenshot is too large (over 12 megapixels); capture a smaller region or element instead.";

/// `region` argument: a viewport-relative rectangle in CSS pixels.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct ScreenshotRegionArgs {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// One validated screenshot mode. The default (no selector/region/`full_page`)
/// is [`ScreenshotMode::Viewport`], exactly the T75 behaviour.
#[derive(Debug, Clone, PartialEq)]
pub enum ScreenshotMode {
    Viewport,
    FullPage,
    Element {
        selector: Option<String>,
        /// `@eN` snapshot ref (the leading `@` is kept for display).
        reference: Option<String>,
    },
    Region(ScreenshotRegionArgs),
}

impl ScreenshotMode {
    /// Short mode word used in the tool output text.
    pub fn label(&self) -> &'static str {
        match self {
            Self::Viewport => "viewport",
            Self::FullPage => "full page",
            Self::Element { .. } => "element",
            Self::Region(_) => "region",
        }
    }

    /// Predictable `PermissionAction::Browser` target for each mode. The
    /// viewport target is the T75 `"screenshot page"` (unchanged).
    pub fn permission_target(&self) -> &'static str {
        match self {
            Self::Viewport => "screenshot page",
            Self::FullPage => "screenshot full page",
            Self::Element { .. } => "screenshot element",
            Self::Region(_) => "screenshot region",
        }
    }
}

/// Validate and resolve the mode arguments. Every error here is a plain
/// message the tool layer turns into `ToolError::InvalidInput` **before** the
/// permission gate and before any page script runs.
pub fn validate_screenshot_mode(
    full_page: bool,
    selector: Option<&str>,
    reference: Option<&str>,
    region: Option<ScreenshotRegionArgs>,
) -> Result<ScreenshotMode, String> {
    let has_selector = selector.is_some();
    let has_ref = reference.is_some();
    if has_selector && has_ref {
        return Err(
            "`selector` and `ref` are mutually exclusive; pass one element target.".to_owned(),
        );
    }
    let has_element = has_selector || has_ref;
    let modes = usize::from(full_page) + usize::from(has_element) + usize::from(region.is_some());
    if modes > 1 {
        return Err(
            "Choose only one screenshot mode: full_page, selector/ref or region.".to_owned(),
        );
    }
    if full_page {
        return Ok(ScreenshotMode::FullPage);
    }
    if has_element {
        let selector = match selector {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Err("`selector` must be a non-empty CSS selector.".to_owned());
                }
                if trimmed.chars().count() > MAX_SELECTOR_CHARS {
                    return Err(format!(
                        "`selector` is too long (max {MAX_SELECTOR_CHARS} characters)."
                    ));
                }
                if trimmed.chars().any(char::is_control) {
                    return Err("`selector` must not contain control characters.".to_owned());
                }
                Some(trimmed.to_owned())
            }
            None => None,
        };
        let reference = match reference {
            Some(raw) => {
                let trimmed = raw.trim();
                let valid = trimmed.len() > 1
                    && trimmed.len() <= 64
                    && trimmed.starts_with('@')
                    && trimmed[1..]
                        .chars()
                        .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-');
                if !valid {
                    return Err(
                        "Element ref must look like @e3 (from browser_snapshot).".to_owned()
                    );
                }
                Some(trimmed.to_owned())
            }
            None => None,
        };
        return Ok(ScreenshotMode::Element {
            selector,
            reference,
        });
    }
    match region {
        Some(region) => {
            validate_region(&region)?;
            Ok(ScreenshotMode::Region(region))
        }
        None => Ok(ScreenshotMode::Viewport),
    }
}

/// Validate the `region` numbers independent of the page viewport.
pub fn validate_region(region: &ScreenshotRegionArgs) -> Result<(), String> {
    let values = [region.x, region.y, region.width, region.height];
    if values.iter().any(|value| !value.is_finite()) {
        return Err("Region coordinates must be finite numbers.".to_owned());
    }
    if region.x < 0.0 || region.y < 0.0 {
        return Err("Region x/y must be non-negative viewport pixels.".to_owned());
    }
    if region.width < 1.0 || region.height < 1.0 {
        return Err("Region width/height must be at least 1 pixel.".to_owned());
    }
    if region.width > MAX_REGION_EDGE_CSS || region.height > MAX_REGION_EDGE_CSS {
        return Err(format!(
            "Region is too large (max {MAX_REGION_EDGE_CSS} px per edge; the viewport is smaller)."
        ));
    }
    let area = region.width * region.height;
    if !area.is_finite() || area > MAX_SCREENSHOT_PIXELS as f64 {
        return Err(CLIP_TOO_LARGE_ERROR.to_owned());
    }
    Ok(())
}

/// Page viewport / scroll metrics measured by the constant page script
/// (`JS_SCREENSHOT_METRICS` / the element resolver). All lengths are CSS
/// pixels; `dpr` is `window.devicePixelRatio`.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct ViewMetrics {
    pub vw: f64,
    pub vh: f64,
    pub sw: f64,
    pub sh: f64,
    #[serde(default)]
    pub scroll_x: f64,
    #[serde(default)]
    pub scroll_y: f64,
    #[serde(default = "default_dpr")]
    pub dpr: f64,
}

fn default_dpr() -> f64 {
    1.0
}

impl ViewMetrics {
    /// Parse and sanity-check the JSON returned by the page metrics script.
    pub fn parse(value: &Value) -> Result<Self, String> {
        let metrics: Self = serde_json::from_value(value.clone())
            .map_err(|_| "The page did not report a usable viewport size.".to_owned())?;
        let finite = [
            metrics.vw,
            metrics.vh,
            metrics.sw,
            metrics.sh,
            metrics.scroll_x,
            metrics.scroll_y,
            metrics.dpr,
        ]
        .iter()
        .all(|value| value.is_finite());
        if !finite || metrics.vw <= 0.0 || metrics.vh <= 0.0 || metrics.dpr <= 0.0 {
            return Err("The page did not report a usable viewport size.".to_owned());
        }
        Ok(metrics)
    }
}

/// CSS-pixel rectangle (element bounding box or region).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CssRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Native `WKSnapshotConfiguration.rect` in view points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClipRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Plan for a clipped (element or region) native snapshot.
#[derive(Debug, Clone, PartialEq)]
pub struct ClipPlan {
    /// Rectangle handed to `WKSnapshotConfiguration.rect` (view points).
    pub clip: ClipRect,
    /// `snapshotWidth` when the clip is wider than the 1024 pt cap.
    pub snapshot_width_points: Option<f64>,
    /// Estimated output raster in device pixels.
    pub estimated_pixels: (u32, u32),
}

/// Plan for a full-page capture (temporarily resized webview snapshot).
#[derive(Debug, Clone, PartialEq)]
pub struct FullPagePlan {
    /// Webview width kept as-is (view points).
    pub width_points: f64,
    /// Temporary webview height = content height converted to view points.
    pub height_points: f64,
    /// `snapshotWidth` when the view is wider than the 1024 pt cap.
    pub snapshot_width_points: Option<f64>,
    /// Estimated output raster in device pixels.
    pub estimated_pixels: (u32, u32),
    /// `scrollHeight` reported by the page (CSS pixels).
    pub content_height_css: f64,
    /// Viewport width reported by the page (CSS pixels).
    pub viewport_width_css: f64,
}

/// View points per CSS pixel on each axis. At 100% browser zoom this is 1.0;
/// browser page zoom (50%–200%) and DPR make it differ. `bounds` are the
/// logical-pixel webview bounds measured by the frontend; a 1×1 default means
/// the Browser panel has never been laid out.
pub fn view_scale(
    metrics: &ViewMetrics,
    bounds_width: f64,
    bounds_height: f64,
) -> Result<(f64, f64), String> {
    if bounds_width < 2.0 || bounds_height < 2.0 {
        return Err(
            "The browser view has not been laid out yet — open the Browser panel and try again."
                .to_owned(),
        );
    }
    let sx = bounds_width / metrics.vw;
    let sy = bounds_height / metrics.vh;
    if !sx.is_finite()
        || !sy.is_finite()
        || !(0.05..=8.0).contains(&sx)
        || !(0.05..=8.0).contains(&sy)
    {
        return Err(
            "The browser view and the page viewport disagree; reload the page and try again."
                .to_owned(),
        );
    }
    Ok((sx, sy))
}

fn effective_dpr(dpr: f64) -> f64 {
    // A retina macOS webview snapshots at 2×; clamp the estimate so a bogus
    // devicePixelRatio cannot bypass the raster cap.
    if dpr.is_finite() {
        dpr.clamp(1.0, 2.0)
    } else {
        1.0
    }
}

fn estimate_pixels(
    width_points: f64,
    height_points: f64,
    snapshot_width_points: Option<f64>,
    dpr: f64,
) -> (u32, u32) {
    let snapshot_width = snapshot_width_points.unwrap_or(width_points);
    let ratio = if width_points > 0.0 {
        snapshot_width / width_points
    } else {
        1.0
    };
    let dpr = effective_dpr(dpr);
    let width_px = (snapshot_width * dpr)
        .round()
        .clamp(1.0, f64::from(u32::MAX));
    let height_px = ((height_points * ratio) * dpr)
        .round()
        .clamp(1.0, f64::from(u32::MAX));
    (width_px as u32, height_px as u32)
}

fn raster_area(pixels: (u32, u32)) -> u64 {
    u64::from(pixels.0) * u64::from(pixels.1)
}

fn clip_snapshot_width(width_points: f64) -> Option<f64> {
    (width_points > MAX_SNAPSHOT_WIDTH_POINTS).then_some(MAX_SNAPSHOT_WIDTH_POINTS)
}

/// Format a CSS-pixel number for display: whole values without a decimal,
/// fractional values to one decimal place.
pub fn format_css(value: f64) -> String {
    let rounded = value.round();
    if (value - rounded).abs() < 0.05 {
        format!("{}", rounded as i64)
    } else {
        format!("{value:.1}")
    }
}

/// Plan a full-page capture: keep the viewport width, temporarily resize the
/// webview to the document height, one native snapshot.
pub fn plan_full_page(
    metrics: &ViewMetrics,
    bounds_width: f64,
    bounds_height: f64,
) -> Result<FullPagePlan, String> {
    let (_sx, sy) = view_scale(metrics, bounds_width, bounds_height)?;
    let content_height = metrics.sh.max(metrics.vh);
    if !content_height.is_finite() || content_height <= 0.0 {
        return Err(
            "The page did not report a usable height for a full-page screenshot.".to_owned(),
        );
    }
    if content_height > MAX_FULL_PAGE_HEIGHT_CSS + 0.5 {
        return Err(FULL_PAGE_TOO_TALL_ERROR.to_owned());
    }
    let height_points = content_height * sy;
    if !height_points.is_finite()
        || height_points <= 0.0
        || height_points > MAX_FULL_PAGE_HEIGHT_POINTS
    {
        return Err(FULL_PAGE_TOO_TALL_ERROR.to_owned());
    }
    let snapshot_width_points = clip_snapshot_width(bounds_width);
    let estimated_pixels = estimate_pixels(
        bounds_width,
        height_points,
        snapshot_width_points,
        metrics.dpr,
    );
    if raster_area(estimated_pixels) > MAX_SCREENSHOT_PIXELS {
        return Err(FULL_PAGE_TOO_LARGE_ERROR.to_owned());
    }
    Ok(FullPagePlan {
        width_points: bounds_width,
        height_points,
        snapshot_width_points,
        estimated_pixels,
        content_height_css: content_height,
        viewport_width_css: metrics.vw,
    })
}

/// Plan an element capture. The element must fit in the current viewport
/// (after `scrollIntoView`); its exact bounding box is clipped to the
/// viewport edges within sub-pixel rounding tolerance.
pub fn plan_element(
    metrics: &ViewMetrics,
    bounds_width: f64,
    bounds_height: f64,
    rect: &CssRect,
) -> Result<ClipPlan, String> {
    let (sx, sy) = view_scale(metrics, bounds_width, bounds_height)?;
    let finite = [rect.x, rect.y, rect.width, rect.height]
        .iter()
        .all(|value| value.is_finite());
    if !finite {
        return Err("The element returned an invalid bounding box.".to_owned());
    }
    if rect.width < 1.0 || rect.height < 1.0 {
        return Err(
            "The element has no visible size (0×0) and cannot be screenshotted.".to_owned(),
        );
    }
    if rect.width > metrics.vw + 0.5 || rect.height > metrics.vh + 0.5 {
        return Err(format!(
            "Element is larger than the viewport ({}×{} px vs viewport {}×{} px); capture a region or full_page screenshot instead.",
            format_css(rect.width),
            format_css(rect.height),
            format_css(metrics.vw),
            format_css(metrics.vh)
        ));
    }
    let left = rect.x.max(0.0);
    let top = rect.y.max(0.0);
    let right = (rect.x + rect.width).min(metrics.vw);
    let bottom = (rect.y + rect.height).min(metrics.vh);
    let width = right - left;
    let height = bottom - top;
    if width < 1.0 || height < 1.0 {
        return Err(
            "The element is outside the visible viewport and cannot be captured; scroll it into view or use region/full_page."
                .to_owned(),
        );
    }
    finish_clip(
        metrics,
        bounds_width,
        bounds_height,
        sx,
        sy,
        CssRect {
            x: left,
            y: top,
            width,
            height,
        },
    )
}

/// Plan a viewport-relative region capture in CSS pixels.
pub fn plan_region(
    metrics: &ViewMetrics,
    bounds_width: f64,
    bounds_height: f64,
    region: &ScreenshotRegionArgs,
) -> Result<ClipPlan, String> {
    validate_region(region)?;
    let (sx, sy) = view_scale(metrics, bounds_width, bounds_height)?;
    if region.x + region.width > metrics.vw + 0.5 || region.y + region.height > metrics.vh + 0.5 {
        return Err(format!(
            "Region ({}, {}, {}×{}) must be inside the viewport (0, 0, {}×{}).",
            format_css(region.x),
            format_css(region.y),
            format_css(region.width),
            format_css(region.height),
            format_css(metrics.vw),
            format_css(metrics.vh)
        ));
    }
    let left = region.x.max(0.0);
    let top = region.y.max(0.0);
    let right = (region.x + region.width).min(metrics.vw);
    let bottom = (region.y + region.height).min(metrics.vh);
    let width = right - left;
    let height = bottom - top;
    if width < 1.0 || height < 1.0 {
        return Err("Region must be at least 1×1 px inside the viewport.".to_owned());
    }
    finish_clip(
        metrics,
        bounds_width,
        bounds_height,
        sx,
        sy,
        CssRect {
            x: left,
            y: top,
            width,
            height,
        },
    )
}

fn finish_clip(
    metrics: &ViewMetrics,
    bounds_width: f64,
    bounds_height: f64,
    sx: f64,
    sy: f64,
    rect: CssRect,
) -> Result<ClipPlan, String> {
    let mut clip = ClipRect {
        x: (rect.x * sx).clamp(0.0, bounds_width),
        y: (rect.y * sy).clamp(0.0, bounds_height),
        width: rect.width * sx,
        height: rect.height * sy,
    };
    // Keep the rect inside the view bounds (rounding at the exact right/bottom
    // edge must not exceed the webview frame).
    clip.width = clip.width.min(bounds_width - clip.x).max(0.0);
    clip.height = clip.height.min(bounds_height - clip.y).max(0.0);
    if clip.width < 0.5 || clip.height < 0.5 {
        return Err("That screenshot region is too small to capture.".to_owned());
    }
    let snapshot_width_points = clip_snapshot_width(clip.width);
    let estimated_pixels =
        estimate_pixels(clip.width, clip.height, snapshot_width_points, metrics.dpr);
    if raster_area(estimated_pixels) > MAX_SCREENSHOT_PIXELS {
        return Err(CLIP_TOO_LARGE_ERROR.to_owned());
    }
    Ok(ClipPlan {
        clip,
        snapshot_width_points,
        estimated_pixels,
    })
}

/// Result of the element resolver script (`JS_ELEMENT_SCREENSHOT`): either the
/// element's bounding box + page metrics, or a structured failure token.
#[derive(Debug, Clone, PartialEq)]
pub enum ElementResolution {
    Found { rect: CssRect, metrics: ViewMetrics },
    NotFound,
    InvalidSelector { message: String },
    StaleRef,
    Unexpected,
}

/// Parse the raw JSON value returned by the element resolver script. Page data
/// is untrusted: unknown shapes and non-finite numbers become [`ElementResolution::Unexpected`].
pub fn parse_element_resolution(value: &Value) -> ElementResolution {
    let ok = value.get("ok").and_then(Value::as_bool).unwrap_or(false);
    if !ok {
        return match value.get("error").and_then(Value::as_str) {
            Some("not-found") => ElementResolution::NotFound,
            Some("invalid-selector") => ElementResolution::InvalidSelector {
                message: value
                    .get("message")
                    .and_then(Value::as_str)
                    .map(|raw| {
                        raw.chars()
                            .filter(|ch| !ch.is_control())
                            .take(200)
                            .collect()
                    })
                    .unwrap_or_default(),
            },
            Some("stale-ref") => ElementResolution::StaleRef,
            _ => ElementResolution::Unexpected,
        };
    }
    let Some(rect_value) = value.get("rect") else {
        return ElementResolution::Unexpected;
    };
    let rect: CssRect = match serde_json::from_value::<ScreenshotRegionArgs>(rect_value.clone()) {
        Ok(region) => CssRect {
            x: region.x,
            y: region.y,
            width: region.width,
            height: region.height,
        },
        Err(_) => return ElementResolution::Unexpected,
    };
    let metrics = match ViewMetrics::parse(value) {
        Ok(metrics) => metrics,
        Err(_) => return ElementResolution::Unexpected,
    };
    let finite = [rect.x, rect.y, rect.width, rect.height]
        .iter()
        .all(|value| value.is_finite());
    if !finite {
        return ElementResolution::Unexpected;
    }
    ElementResolution::Found { rect, metrics }
}

/// Clean user/model-facing message for an unresolved element target.
pub fn element_error_message(
    resolution: &ElementResolution,
    selector: Option<&str>,
    reference: Option<&str>,
) -> String {
    match resolution {
        ElementResolution::NotFound => {
            let target = selector.unwrap_or("(selector)");
            format!("No element matches selector {target:?}.")
        }
        ElementResolution::InvalidSelector { message } => {
            let target = selector.unwrap_or("(selector)");
            if message.is_empty() {
                format!("Invalid CSS selector {target:?}.")
            } else {
                format!("Invalid CSS selector {target:?}: {message}")
            }
        }
        ElementResolution::StaleRef => {
            let target = reference.unwrap_or("@e?");
            format!("Element reference {target} is no longer on the page; call browser_snapshot again.")
        }
        ElementResolution::Unexpected => {
            "The page returned an unexpected element result; take a fresh browser_snapshot and try again."
                .to_owned()
        }
        ElementResolution::Found { .. } => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn metrics(vw: f64, vh: f64, sw: f64, sh: f64) -> ViewMetrics {
        ViewMetrics {
            vw,
            vh,
            sw,
            sh,
            scroll_x: 0.0,
            scroll_y: 0.0,
            dpr: 2.0,
        }
    }

    fn region(x: f64, y: f64, width: f64, height: f64) -> ScreenshotRegionArgs {
        ScreenshotRegionArgs {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn default_mode_is_viewport_with_the_unchanged_permission_target() {
        let mode = validate_screenshot_mode(false, None, None, None).expect("default");
        assert_eq!(mode, ScreenshotMode::Viewport);
        assert_eq!(mode.label(), "viewport");
        assert_eq!(mode.permission_target(), "screenshot page");
    }

    #[test]
    fn each_mode_has_a_predictable_permission_target() {
        let full = validate_screenshot_mode(true, None, None, None).expect("full");
        assert_eq!(full, ScreenshotMode::FullPage);
        assert_eq!(full.permission_target(), "screenshot full page");
        let element = validate_screenshot_mode(false, Some(" #box "), None, None).expect("element");
        assert_eq!(
            element,
            ScreenshotMode::Element {
                selector: Some("#box".to_owned()),
                reference: None
            }
        );
        assert_eq!(element.permission_target(), "screenshot element");
        let by_ref = validate_screenshot_mode(false, None, Some("@e3"), None).expect("ref");
        assert_eq!(by_ref.permission_target(), "screenshot element");
        let region_mode =
            validate_screenshot_mode(false, None, None, Some(region(1.0, 2.0, 30.0, 40.0)))
                .expect("region");
        assert_eq!(region_mode.permission_target(), "screenshot region");
        assert_eq!(region_mode.label(), "region");
    }

    #[test]
    fn modes_are_mutually_exclusive_and_conflicts_fail_before_any_page_work() {
        // full_page + selector / region / ref
        for error in [
            validate_screenshot_mode(true, Some("#a"), None, None).expect_err("full+selector"),
            validate_screenshot_mode(true, None, Some("@e1"), None).expect_err("full+ref"),
            validate_screenshot_mode(true, None, None, Some(region(0.0, 0.0, 10.0, 10.0)))
                .expect_err("full+region"),
            validate_screenshot_mode(false, Some("#a"), None, Some(region(0.0, 0.0, 10.0, 10.0)))
                .expect_err("selector+region"),
        ] {
            assert!(error.contains("only one screenshot mode"), "{error}");
        }
        let both =
            validate_screenshot_mode(false, Some("#a"), Some("@e1"), None).expect_err("both");
        assert_eq!(
            both,
            "`selector` and `ref` are mutually exclusive; pass one element target."
        );
    }

    #[test]
    fn selector_and_ref_are_validated() {
        assert_eq!(
            validate_screenshot_mode(false, Some("   "), None, None).expect_err("blank"),
            "`selector` must be a non-empty CSS selector."
        );
        let long = "a".repeat(MAX_SELECTOR_CHARS + 1);
        assert!(validate_screenshot_mode(false, Some(&long), None, None)
            .expect_err("long")
            .contains("too long"));
        assert!(validate_screenshot_mode(false, Some("a\nb"), None, None)
            .expect_err("control")
            .contains("control characters"));
        let long_ref = format!("@{}", "e".repeat(80));
        for bad in ["e3", "@", "@e 3", "@e3; drop", long_ref.as_str()] {
            assert!(
                validate_screenshot_mode(false, None, Some(bad), None)
                    .expect_err("bad ref")
                    .contains("@e3"),
                "{bad:?}"
            );
        }
        assert!(validate_screenshot_mode(false, None, Some(" @e12 "), None).is_ok());
    }

    #[test]
    fn region_numbers_are_validated_without_a_page() {
        for (bad, needle) in [
            (region(-1.0, 0.0, 10.0, 10.0), "non-negative"),
            (region(0.0, -2.0, 10.0, 10.0), "non-negative"),
            (region(0.0, 0.0, 0.0, 10.0), "at least 1 pixel"),
            (region(0.0, 0.0, 10.0, 0.5), "at least 1 pixel"),
            (region(f64::NAN, 0.0, 10.0, 10.0), "finite"),
            (region(0.0, 0.0, f64::INFINITY, 10.0), "finite"),
            (
                region(0.0, 0.0, MAX_REGION_EDGE_CSS + 1.0, 10.0),
                "too large",
            ),
        ] {
            let error =
                validate_screenshot_mode(false, None, None, Some(bad)).expect_err("bad region");
            assert!(error.contains(needle), "{bad:?}: {error}");
        }
    }

    #[test]
    fn full_page_plan_keeps_viewport_width_and_resizes_to_content_height() {
        // 519 CSS px viewport measured as 519 logical points → scale 1; DPR 2.
        let m = metrics(519.0, 588.0, 519.0, 2600.0);
        let plan = plan_full_page(&m, 519.0, 588.0).expect("plan");
        assert_eq!(plan.width_points, 519.0);
        assert_eq!(plan.height_points, 2600.0);
        assert_eq!(plan.snapshot_width_points, None);
        assert_eq!(plan.estimated_pixels, (1038, 5200));
        assert_eq!(plan.content_height_css, 2600.0);
        assert!(raster_area(plan.estimated_pixels) <= MAX_SCREENSHOT_PIXELS);
    }

    #[test]
    fn full_page_plan_honors_browser_zoom_and_the_1024pt_snapshot_cap() {
        // Wide viewport: 1280 logical points measured while the page reports
        // 1024 CSS px (125% zoom) → 1.25 view points per CSS px.
        let m = metrics(1024.0, 600.0, 1024.0, 2000.0);
        let plan = plan_full_page(&m, 1280.0, 750.0).expect("plan");
        assert_eq!(plan.height_points, 2500.0);
        assert_eq!(plan.snapshot_width_points, Some(1024.0));
        // 1024pt snapshot × DPR 2 = 2048 px wide; height scales by 1024/1280.
        assert_eq!(plan.estimated_pixels, (2048, 4000));
    }

    #[test]
    fn full_page_height_cap_uses_the_exact_clean_error() {
        let m = metrics(519.0, 588.0, 519.0, 6001.0);
        let error = plan_full_page(&m, 519.0, 588.0).expect_err("too tall");
        assert_eq!(error, FULL_PAGE_TOO_TALL_ERROR);
        assert_eq!(
            error,
            "Page is too tall for a full-page screenshot (max 6000 px); capture a region or element instead."
        );
        // Exactly 6000 CSS px at this small width is allowed (area 1038×12000 ≈
        // 12.46M > 12M) → the raster cap catches it with the area message.
        let m = metrics(519.0, 588.0, 519.0, 6000.0);
        let error = plan_full_page(&m, 519.0, 588.0).expect_err("area cap");
        assert_eq!(error, FULL_PAGE_TOO_LARGE_ERROR);
        // A 500-CSS-px-wide viewport at 6000 px stays under the 12 MP cap.
        let narrow = metrics(500.0, 588.0, 500.0, 6000.0);
        let plan = plan_full_page(&narrow, 500.0, 588.0).expect("6000 fits narrow");
        assert_eq!(plan.height_points, 6000.0);
        assert_eq!(plan.estimated_pixels, (1000, 12000));
    }

    #[test]
    fn full_page_plan_requires_a_laid_out_browser_view() {
        let m = metrics(519.0, 588.0, 519.0, 2600.0);
        let error = plan_full_page(&m, 1.0, 1.0).expect_err("unlaid");
        assert!(error.contains("not been laid out yet"), "{error}");
        let error = plan_full_page(&m, 519.0, 1.0).expect_err("unlaid height");
        assert!(error.contains("not been laid out yet"), "{error}");
    }

    #[test]
    fn region_plan_converts_css_pixels_to_view_points_and_scales_output() {
        let m = metrics(519.0, 588.0, 519.0, 2600.0);
        let plan =
            plan_region(&m, 519.0, 588.0, &region(10.0, 20.0, 300.0, 200.0)).expect("region");
        assert_eq!(
            plan.clip,
            ClipRect {
                x: 10.0,
                y: 20.0,
                width: 300.0,
                height: 200.0
            }
        );
        assert_eq!(plan.snapshot_width_points, None);
        assert_eq!(plan.estimated_pixels, (600, 400));
        // At 50% zoom: 519 logical points show 1038 CSS px → 0.5 pt per CSS px.
        let zoomed = metrics(1038.0, 1176.0, 1038.0, 3000.0);
        let plan =
            plan_region(&zoomed, 519.0, 588.0, &region(100.0, 200.0, 400.0, 300.0)).expect("zoom");
        assert_eq!(
            plan.clip,
            ClipRect {
                x: 50.0,
                y: 100.0,
                width: 200.0,
                height: 150.0
            }
        );
        assert_eq!(plan.estimated_pixels, (400, 300));
    }

    #[test]
    fn region_must_lie_inside_the_viewport_with_a_clean_error() {
        let m = metrics(519.0, 588.0, 519.0, 2600.0);
        let error = plan_region(&m, 519.0, 588.0, &region(400.0, 0.0, 200.0, 100.0))
            .expect_err("x overflow");
        assert_eq!(
            error,
            "Region (400, 0, 200×100) must be inside the viewport (0, 0, 519×588)."
        );
        let error = plan_region(&m, 519.0, 588.0, &region(0.0, 500.0, 100.0, 100.0))
            .expect_err("y overflow");
        assert!(error.contains("must be inside the viewport"), "{error}");
    }

    #[test]
    fn region_plan_caps_oversized_output() {
        // A tall 1200-CSS-px-wide viewport at DPR 2: the 1024 pt snapshot cap
        // keeps the output 2048 px wide, so a 1200×5000 region is ~17.5 MP.
        let m = metrics(1200.0, 6000.0, 1200.0, 6000.0);
        let error = plan_region(&m, 1200.0, 6000.0, &region(0.0, 0.0, 1200.0, 5000.0))
            .expect_err("over 12MP");
        assert_eq!(error, CLIP_TOO_LARGE_ERROR);
        // 1200×1200 is ~4.2 MP and allowed.
        assert!(plan_region(&m, 1200.0, 6000.0, &region(0.0, 0.0, 1200.0, 1200.0)).is_ok());
    }

    #[test]
    fn element_plan_captures_the_exact_visible_bounding_box() {
        let m = metrics(519.0, 588.0, 519.0, 2600.0);
        let rect = CssRect {
            x: 100.0,
            y: 120.0,
            width: 300.0,
            height: 300.0,
        };
        let plan = plan_element(&m, 519.0, 588.0, &rect).expect("element");
        assert_eq!(
            plan.clip,
            ClipRect {
                x: 100.0,
                y: 120.0,
                width: 300.0,
                height: 300.0
            }
        );
        assert_eq!(plan.estimated_pixels, (600, 600));
        // Cropped by the viewport edge within sub-pixel tolerance.
        let edge = CssRect {
            x: 500.0,
            y: 580.0,
            width: 19.3,
            height: 8.4,
        };
        let plan = plan_element(&m, 519.0, 588.0, &edge).expect("edge");
        assert_eq!(plan.clip.x, 500.0);
        assert_eq!(plan.clip.width, 19.0);
        assert_eq!(plan.clip.height, 8.0);
    }

    #[test]
    fn element_larger_than_the_viewport_is_a_clean_limit() {
        let m = metrics(519.0, 588.0, 519.0, 2600.0);
        let wide = CssRect {
            x: 0.0,
            y: 0.0,
            width: 800.0,
            height: 200.0,
        };
        let error = plan_element(&m, 519.0, 588.0, &wide).expect_err("too wide");
        assert_eq!(
            error,
            "Element is larger than the viewport (800×200 px vs viewport 519×588 px); capture a region or full_page screenshot instead."
        );
        let tall = CssRect {
            x: 0.0,
            y: 0.0,
            width: 300.0,
            height: 700.0,
        };
        assert!(plan_element(&m, 519.0, 588.0, &tall)
            .expect_err("too tall")
            .contains("larger than the viewport"));
        let zero = CssRect {
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 0.0,
        };
        assert!(plan_element(&m, 519.0, 588.0, &zero)
            .expect_err("zero")
            .contains("no visible size"));
        let offscreen = CssRect {
            x: 0.0,
            y: 600.0,
            width: 50.0,
            height: 50.0,
        };
        assert!(plan_element(&m, 519.0, 588.0, &offscreen)
            .expect_err("offscreen")
            .contains("outside the visible viewport"));
    }

    #[test]
    fn element_resolution_parses_found_and_structured_failures() {
        let found = json!({
            "ok": true,
            "rect": { "x": 100.0, "y": 120.0, "width": 300.0, "height": 300.0 },
            "vw": 519.0, "vh": 588.0, "sw": 519.0, "sh": 2600.0,
            "scroll_x": 0.0, "scroll_y": 300.0, "dpr": 2.0
        });
        assert!(matches!(
            parse_element_resolution(&found),
            ElementResolution::Found { rect, metrics }
                if rect == CssRect { x: 100.0, y: 120.0, width: 300.0, height: 300.0 }
                    && metrics.sh == 2600.0
                    && metrics.scroll_y == 300.0
        ));
        assert_eq!(
            parse_element_resolution(&json!({"ok": false, "error": "not-found"})),
            ElementResolution::NotFound
        );
        assert_eq!(
            parse_element_resolution(&json!({"ok": false, "error": "stale-ref"})),
            ElementResolution::StaleRef
        );
        assert_eq!(
            parse_element_resolution(
                &json!({"ok": false, "error": "invalid-selector", "message": "bad\u{0007}selector"})
            ),
            ElementResolution::InvalidSelector {
                message: "badselector".to_owned()
            }
        );
        assert_eq!(
            parse_element_resolution(&json!({"ok": false, "error": "other"})),
            ElementResolution::Unexpected
        );
        assert_eq!(
            parse_element_resolution(&json!("nope")),
            ElementResolution::Unexpected
        );
        // Non-finite / missing metrics never become a Found result.
        assert_eq!(
            parse_element_resolution(
                &json!({"ok": true, "rect": {"x": 0, "y": 0, "width": 1, "height": 1}})
            ),
            ElementResolution::Unexpected
        );
    }

    #[test]
    fn element_error_messages_name_the_target_and_next_step() {
        assert_eq!(
            element_error_message(&ElementResolution::NotFound, Some("#missing"), None),
            "No element matches selector \"#missing\"."
        );
        assert_eq!(
            element_error_message(
                &ElementResolution::InvalidSelector {
                    message: "unexpected token".to_owned()
                },
                Some("##bad"),
                None
            ),
            "Invalid CSS selector \"##bad\": unexpected token"
        );
        assert_eq!(
            element_error_message(&ElementResolution::StaleRef, None, Some("@e9")),
            "Element reference @e9 is no longer on the page; call browser_snapshot again."
        );
        assert!(
            element_error_message(&ElementResolution::Unexpected, Some("#x"), None)
                .contains("unexpected element result")
        );
    }

    #[test]
    fn metrics_parse_rejects_missing_or_unusable_viewport() {
        let ok = json!({"vw": 519, "vh": 588, "sw": 519, "sh": 2600, "dpr": 2});
        let parsed = ViewMetrics::parse(&ok).expect("metrics");
        assert_eq!(parsed.vw, 519.0);
        assert_eq!(parsed.scroll_x, 0.0);
        for bad in [
            json!({}),
            json!({"vw": 0, "vh": 588, "sw": 0, "sh": 100}),
            json!({"vw": 519, "vh": -1, "sw": 519, "sh": 100}),
            json!({"vw": 519, "vh": 588, "sw": 519, "sh": 100, "dpr": 0}),
            json!("nope"),
        ] {
            assert!(ViewMetrics::parse(&bad).is_err(), "{bad}");
        }
    }
}
