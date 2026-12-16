//! T80/T106 — pure planning and validation for the `browser_screenshot` modes.
//!
//! `browser_screenshot` keeps its T75 viewport capture as the default and adds
//! three explicitly selected modes:
//!
//! * **full page** (`full_page: true`) — the whole scrollable document,
//!   captured by temporarily resizing the tab's native webview to the measured
//!   content height (bounded) and taking one native snapshot. T106: pages
//!   taller than 6000 CSS px are captured as overlapping tiles (one resized
//!   webview per tile, scrolled to the tile's document offset) and stitched at
//!   pixel boundaries; short pages keep the T80 single-snapshot path;
//! * **element** (`selector` CSS selector or `ref` = `@eN` from
//!   `browser_snapshot`) — the element is scrolled into view and its exact
//!   bounding box is captured with `WKSnapshotConfiguration.rect`;
//! * **region** (`region: { x, y, width, height }` in viewport CSS pixels) —
//!   one viewport rectangle captured with `WKSnapshotConfiguration.rect`.
//!
//! Modes are mutually exclusive and every argument-shape / numeric check runs
//! **before** the browser permission prompt and before any page script. This
//! module is pure (no Tauri, no page, no snapshot) so the geometry, caps, tile
//! spans, stitch pixel rows and error copy are unit-testable;
//! `browser_tools.rs` supplies the page scripts and the native capture calls
//! live in `browser.rs` / `browser_snapshot.rs`.
//!
//! Caps (deliberately small and explicit — a screenshot is an LLM-bound
//! tool-result image capped at 4 MiB by `opencode_core::image`):
//!
//! * full-page content height: [`MAX_FULL_PAGE_HEIGHT_CSS`] CSS pixels (T106:
//!   20,000; T80 was 6000) — taller pages get the exact clean "too tall" error;
//! * full-page estimated output raster: [`MAX_FULL_PAGE_PIXELS`] pixels (T106:
//!   40 MP; T80 was 12 MP), estimated as snapshot width after the 1024 pt cap ×
//!   DPR (clamped 1–2) × height;
//! * element/region estimated output raster: [`MAX_SCREENSHOT_PIXELS`] pixels
//!   (unchanged 12 MP);
//! * element captures must fit inside the current viewport (a clean error
//!   suggests `region` / `full_page` for larger elements);
//! * region coordinates must lie inside the viewport in CSS pixels.

use serde::Deserialize;
use serde_json::Value;

/// Maximum document `scrollHeight` (CSS pixels) for `full_page: true`.
///
/// T106 raised this from T80's 6000 to 20,000; content above this returns
/// [`FULL_PAGE_TOO_TALL_ERROR`].
pub const MAX_FULL_PAGE_HEIGHT_CSS: f64 = 20_000.0;
/// Maximum estimated output raster area (pixels) for element/region clips.
pub const MAX_SCREENSHOT_PIXELS: u64 = 12_000_000;
/// Maximum estimated output raster area (pixels) for a full-page capture.
///
/// T106: long pages are tiled, so the whole stitched image may use up to
/// 40 megapixels (the 12 MP clip cap above is unchanged for element/region).
pub const MAX_FULL_PAGE_PIXELS: u64 = 40_000_000;
/// Pages at or below this CSS height keep T80's single-snapshot full-page
/// capture (pixel-identical behaviour for short pages).
pub const FULL_PAGE_SINGLE_SHOT_MAX_HEIGHT_CSS: f64 = 6_000.0;
/// CSS height of one tiled capture viewport. A full tile also captures
/// [`FULL_PAGE_TILE_OVERLAP_CSS`] extra CSS rows below it so the stitched
/// pixel boundaries always have spare rows to crop from.
pub const FULL_PAGE_TILE_HEIGHT_CSS: f64 = 3_000.0;
/// CSS overlap captured at the bottom of each non-final tile and cropped away
/// when stitching (the next tile's first row is the seam).
pub const FULL_PAGE_TILE_OVERLAP_CSS: f64 = 2.0;
/// If the final tile would be shorter than this, it is shifted up to capture a
/// full [`FULL_PAGE_TILE_HEIGHT_CSS`] viewport instead of a tiny one.
pub const FULL_PAGE_MIN_LAST_TILE_CSS: f64 = 1_000.0;
/// Hard cap on the number of tiles in one full-page capture (defense in depth;
/// 20,000 CSS px at 3000 px per tile needs at most 8).
pub const MAX_FULL_PAGE_TILES: usize = 12;
/// Maximum length of a `selector` / `ref` argument.
pub const MAX_SELECTOR_CHARS: usize = 512;
/// Largest accepted region edge (CSS pixels), a sanity bound before the
/// viewport check.
pub const MAX_REGION_EDGE_CSS: f64 = 100_000.0;
/// Snapshot width cap in points (matches `browser_snapshot::MAX_SNAPSHOT_WIDTH_POINTS`).
pub const MAX_SNAPSHOT_WIDTH_POINTS: f64 = 1024.0;
/// Native full-page view height cap in points: 20,000 CSS px at the largest
/// accepted zoom scale (8 view points per CSS px). Defense in depth for the
/// native resize; the planner enforces the CSS-pixel and raster caps first.
pub const MAX_FULL_PAGE_HEIGHT_POINTS: f64 = MAX_FULL_PAGE_HEIGHT_CSS * 8.0;

/// Exact clean error for a full page taller than [`MAX_FULL_PAGE_HEIGHT_CSS`].
pub const FULL_PAGE_TOO_TALL_ERROR: &str =
    "Page is too tall for a full-page screenshot (max 20000 px); capture a region or element instead.";

/// Clean error for a full page whose estimated raster exceeds
/// [`MAX_FULL_PAGE_PIXELS`].
pub const FULL_PAGE_TOO_LARGE_ERROR: &str =
    "Page is too large for a full-page screenshot (over 40 megapixels at this width); capture a region or element instead.";

/// Clean error when the browser hands the stitcher tiles that do not line up
/// (empty, mismatched widths/heights, a short tile or a gap between spans).
/// The page may have changed layout mid-capture; the view is still restored.
pub const TILE_STITCH_ERROR: &str =
    "The browser returned screenshot tiles that could not be stitched into a full-page screenshot; the page may have changed while capturing. Try again or capture a region or element instead.";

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

/// T106 — one tile's CSS-document geometry. `top_css` is where the temporary
/// webview is scrolled to (and therefore which document row becomes row 0 of
/// the tile image); `view_height_css` is the CSS height the native view is
/// resized to for the snapshot.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TileSpan {
    pub top_css: f64,
    pub view_height_css: f64,
}

/// T106 — native request for a tiled full-page capture: the planned tile spans
/// plus the view-point width, vertical CSS→view-point scale, optional snapshot
/// width cap and the original page scroll offset to restore afterwards.
#[derive(Debug, Clone, PartialEq)]
pub struct TiledFullPageRequest {
    pub tiles: Vec<TileSpan>,
    pub width_points: f64,
    pub view_scale_y: f64,
    pub snapshot_width_points: Option<f64>,
    pub restore_scroll: (f64, f64),
}

/// Plan for a full-page capture: either T80's one resized snapshot (short
/// pages) or T106's overlapping tiles that are cropped and stitched (longer
/// pages).
#[derive(Debug, Clone, PartialEq)]
pub struct FullPagePlan {
    /// Webview width kept as-is (view points).
    pub width_points: f64,
    /// Single-snapshot path: temporary webview height = content height in view
    /// points. Tiled path: viewport height of a full tile (`tile_height +
    /// overlap` CSS px converted to view points).
    pub height_points: f64,
    /// `snapshotWidth` when the view is wider than the 1024 pt cap.
    pub snapshot_width_points: Option<f64>,
    /// Estimated output raster in device pixels (whole stitched image).
    pub estimated_pixels: (u32, u32),
    /// `scrollHeight` reported by the page (CSS pixels).
    pub content_height_css: f64,
    /// Viewport width reported by the page (CSS pixels).
    pub viewport_width_css: f64,
    /// T106: view points per CSS pixel vertically (`bounds_h / vh`) — converts
    /// each tile's `view_height_css` to the temporary native view height.
    pub view_scale_y: f64,
    /// T106: `false` = T80 single snapshot; `true` = capture [`Self::tiles`]
    /// and stitch them natively.
    pub tiled: bool,
    /// T106: ordered tile spans in CSS document coordinates. Empty on the
    /// single-snapshot path.
    pub tiles: Vec<TileSpan>,
}

/// T106 — pure tile layout: split `content_height_css` into capture viewports.
///
/// * Tiles start at `0`, `tile_height`, `2·tile_height`, …; every non-final
///   tile captures `tile_height + overlap` CSS px so the stitcher always has
///   spare rows below the seam. The next tile's first row is the seam (the
///   overlap is cropped away).
/// * The final tile covers exactly the remainder (to the bottom of the
///   document) unless that remainder is tiny (`< min_last_tile`), in which
///   case the final tile is shifted up to capture a full `tile_height` and
///   overlaps the previous tile by more than `overlap` (the stitcher crops on
///   the CSS positions, so a larger overlap is harmless).
/// * The document height is rounded up to a whole CSS pixel so every scroll
///   offset handed to `window.scrollTo` is an integer.
pub fn plan_full_page_tiles(
    content_height_css: f64,
    tile_height_css: f64,
    overlap_css: f64,
    min_last_tile_css: f64,
) -> Vec<TileSpan> {
    if !content_height_css.is_finite() || content_height_css <= 0.0 {
        return Vec::new();
    }
    let tile = if tile_height_css.is_finite() && tile_height_css > 0.0 {
        tile_height_css
    } else {
        content_height_css
    };
    let overlap = if overlap_css.is_finite() {
        overlap_css.clamp(0.0, tile)
    } else {
        0.0
    };
    let min_last = if min_last_tile_css.is_finite() {
        min_last_tile_css.clamp(0.0, tile)
    } else {
        0.0
    };
    let total = content_height_css.ceil();
    let mut spans: Vec<TileSpan> = Vec::new();
    let mut top = 0.0;
    while top < total {
        let remaining = total - top;
        let view_height_css = remaining.min(tile + overlap);
        spans.push(TileSpan {
            top_css: top,
            view_height_css,
        });
        if remaining <= tile + overlap {
            break;
        }
        top += tile;
    }
    // Avoid a tiny final snapshot: shift the last tile back so it captures a
    // full tile_height window. The previous tile already captured `overlap`
    // past its own bottom, and here the overlap grows to `last_view` CSS px,
    // so the previous tile still covers the shifted seam.
    if spans.len() >= 2 {
        let last_index = spans.len() - 1;
        let last_view = spans[last_index].view_height_css;
        if last_view < min_last && total > tile {
            let shifted_top = total - tile;
            let previous_top = spans[last_index - 1].top_css;
            if shifted_top > previous_top + overlap {
                spans[last_index] = TileSpan {
                    top_css: shifted_top,
                    view_height_css: tile,
                };
            }
        }
    }
    spans
}

/// T106 — one tile's source rows and where they land in the stitched canvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TileCopy {
    /// Index into the tile list / pixel-size list.
    pub tile: usize,
    /// First source pixel row copied from that tile (0 today; explicit so the
    /// copy loop cannot silently drift from the seam maths).
    pub source_row: u32,
    /// First output pixel row.
    pub output_row: u32,
    /// Number of rows copied.
    pub rows: u32,
}

/// T106 — stitched canvas size + per-tile copy instructions produced by
/// [`plan_stitch`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StitchPlan {
    pub width_px: u32,
    pub height_px: u32,
    pub copies: Vec<TileCopy>,
}

fn stitch_error() -> String {
    TILE_STITCH_ERROR.to_owned()
}

/// T106 — pure stitch geometry. Given the CSS spans from the planner and the
/// **actual** pixel dimensions WebKit returned for each tile, compute the
/// stitched canvas size and which source rows of each tile land where.
///
/// The scale is derived from the first (full) tile: `h0 / view_height_css` px
/// per CSS px. The native caller feeds the **measured** CSS view height of
/// each tile (sub-pixel `visualViewport.height`, or `innerHeight`) rather than
/// the planned height, because browser zoom can round the rendered viewport
/// (planned 3002 CSS px may render as 3004). Full tiles must all have the same
/// CSS height and actual pixel height (otherwise the page reflowed mid-capture
/// and the image would not line up). Tile `i` starts at output row
/// `round(top_css · scale)`; its rows are copied until the next tile's start
/// (or the image bottom for the final tile). Because every non-final tile
/// captured `overlap` extra CSS rows and the seam is rounded in the same pixel
/// space, the result has no gaps and no duplicated rows.
pub fn plan_stitch(tiles: &[TileSpan], pixels: &[(u32, u32)]) -> Result<StitchPlan, String> {
    if tiles.is_empty() || tiles.len() != pixels.len() {
        return Err(stitch_error());
    }
    let width = pixels[0].0;
    if width == 0 || pixels[0].1 == 0 {
        return Err(stitch_error());
    }
    for (tile_width, tile_height) in pixels {
        if *tile_width != width || *tile_height == 0 {
            return Err(stitch_error());
        }
    }
    let first = tiles[0];
    if first.top_css != 0.0 || !first.view_height_css.is_finite() || first.view_height_css <= 0.0 {
        return Err(stitch_error());
    }
    let scale = f64::from(pixels[0].1) / first.view_height_css;
    if !scale.is_finite() || scale <= 0.0 {
        return Err(stitch_error());
    }
    // Every non-final tile is a full capture: same CSS view height and same
    // actual pixel height as the first tile, so one pixel scale applies to
    // the whole canvas.
    for index in 1..tiles.len().saturating_sub(1) {
        let span = tiles[index];
        if (span.view_height_css - first.view_height_css).abs() > 1e-6
            || pixels[index].1 != pixels[0].1
        {
            return Err(stitch_error());
        }
    }
    // Spans must be ordered and each tile must cover up to the next seam.
    for index in 1..tiles.len() {
        let previous = tiles[index - 1];
        let current = tiles[index];
        if current.top_css <= previous.top_css
            || current.view_height_css <= 0.0
            || previous.top_css + previous.view_height_css + 1e-6 < current.top_css
        {
            return Err(stitch_error());
        }
    }
    let mut starts: Vec<u32> = Vec::with_capacity(tiles.len());
    for span in tiles {
        let start = if starts.is_empty() {
            0
        } else {
            let raw = span.top_css * scale;
            if !raw.is_finite() || raw < 0.0 || raw > f64::from(u32::MAX) {
                return Err(stitch_error());
            }
            raw.round() as u32
        };
        if let Some(previous) = starts.last() {
            if start <= *previous {
                return Err(stitch_error());
            }
        }
        starts.push(start);
    }
    let last = tiles.len() - 1;
    let height = starts[last]
        .checked_add(pixels[last].1)
        .ok_or_else(stitch_error)?;
    let mut copies: Vec<TileCopy> = Vec::with_capacity(tiles.len());
    for (index, start) in starts.iter().enumerate() {
        let rows = if index == last {
            pixels[last].1
        } else {
            let next = starts[index + 1];
            let rows = next.checked_sub(*start).ok_or_else(stitch_error)?;
            if rows == 0 || rows > pixels[index].1 {
                // The tile is shorter than the seam needs: its captured rows
                // cannot fill the canvas up to the next tile without a gap.
                return Err(stitch_error());
            }
            rows
        };
        copies.push(TileCopy {
            tile: index,
            source_row: 0,
            output_row: *start,
            rows,
        });
    }
    Ok(StitchPlan {
        width_px: width,
        height_px: height,
        copies,
    })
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

/// T80/T106 — the mode-specific explanation appended to the
/// `browser_screenshot` tool output for `full_page: true`.
///
/// Pages captured as one snapshot keep T80's exact wording; tiled captures
/// name the tile count, tile height and overlap so the model (and a human
/// reading the transcript) knows the image was stitched and that fixed/sticky
/// elements may repeat at tile tops.
pub fn full_page_detail(plan: &FullPagePlan, metrics: &ViewMetrics) -> String {
    if plan.tiled {
        format!(
            "Full-page capture of the {}×{} CSS px page (viewport {}×{} CSS px) in {} stitched tiles of up to {} CSS px with a {} CSS px overlap cropped at the tile seams; each tile was scrolled into view and settled before its native snapshot. The capture includes offscreen content; fixed/sticky elements may repeat at each tile top and viewport-height units use the tile height. Original view bounds and scroll position restored (native WKWebView snapshot, PNG).",
            format_css(plan.viewport_width_css),
            format_css(plan.content_height_css),
            format_css(metrics.vw),
            format_css(metrics.vh),
            plan.tiles.len(),
            format_css(FULL_PAGE_TILE_HEIGHT_CSS),
            format_css(FULL_PAGE_TILE_OVERLAP_CSS),
        )
    } else {
        format!(
            "Full-page capture of the {}×{} CSS px page (viewport {}×{} CSS px) via a temporarily resized native view; the capture includes offscreen content, fixed/sticky elements render once at the top and viewport-height units use the capture height. Original view bounds and scroll position restored (native WKWebView snapshot, PNG).",
            format_css(plan.viewport_width_css),
            format_css(plan.content_height_css),
            format_css(metrics.vw),
            format_css(metrics.vh)
        )
    }
}

/// Plan a full-page capture: keep the viewport width, temporarily resize the
/// webview and take native snapshots.
///
/// * `content_height ≤ FULL_PAGE_SINGLE_SHOT_MAX_HEIGHT_CSS` (6000 px): the
///   unchanged T80 single-snapshot plan (`tiled: false`, `tiles` empty).
/// * taller: a T106 tiled plan (`tiled: true`, `tiles` non-empty) where each
///   tile is a temporary webview of `tile_height + overlap` CSS px scrolled to
///   its document offset and the native stitcher crops/joins them.
///
/// Both paths are bounded by the 20,000 CSS px height cap and the 40 MP
/// full-page raster cap; element/region clips keep the 12 MP
/// [`MAX_SCREENSHOT_PIXELS`] cap.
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
    let snapshot_width_points = clip_snapshot_width(bounds_width);
    // Estimate the whole stitched image (independent of how it is captured).
    let total_height_points = content_height * sy;
    if !total_height_points.is_finite() || total_height_points <= 0.0 {
        return Err(FULL_PAGE_TOO_TALL_ERROR.to_owned());
    }
    let estimated_pixels = estimate_pixels(
        bounds_width,
        total_height_points,
        snapshot_width_points,
        metrics.dpr,
    );
    if raster_area(estimated_pixels) > MAX_FULL_PAGE_PIXELS {
        return Err(FULL_PAGE_TOO_LARGE_ERROR.to_owned());
    }
    let tiled = content_height > FULL_PAGE_SINGLE_SHOT_MAX_HEIGHT_CSS + 0.5;
    let (height_points, tiles) = if tiled {
        let tiles = plan_full_page_tiles(
            content_height,
            FULL_PAGE_TILE_HEIGHT_CSS,
            FULL_PAGE_TILE_OVERLAP_CSS,
            FULL_PAGE_MIN_LAST_TILE_CSS,
        );
        if tiles.is_empty() || tiles.len() > MAX_FULL_PAGE_TILES {
            return Err(FULL_PAGE_TOO_TALL_ERROR.to_owned());
        }
        let tile_height = (FULL_PAGE_TILE_HEIGHT_CSS + FULL_PAGE_TILE_OVERLAP_CSS) * sy;
        if !tile_height.is_finite()
            || tile_height <= 0.0
            || tile_height > MAX_FULL_PAGE_HEIGHT_POINTS
        {
            return Err(FULL_PAGE_TOO_TALL_ERROR.to_owned());
        }
        (tile_height, tiles)
    } else {
        if !total_height_points.is_finite()
            || total_height_points <= 0.0
            || total_height_points > MAX_FULL_PAGE_HEIGHT_POINTS
        {
            return Err(FULL_PAGE_TOO_TALL_ERROR.to_owned());
        }
        (total_height_points, Vec::new())
    };
    Ok(FullPagePlan {
        width_points: bounds_width,
        height_points,
        snapshot_width_points,
        estimated_pixels,
        content_height_css: content_height,
        viewport_width_css: metrics.vw,
        view_scale_y: sy,
        tiled,
        tiles,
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
        assert!(!plan.tiled, "short pages keep the T80 single snapshot");
        assert!(plan.tiles.is_empty());
        assert_eq!(plan.view_scale_y, 1.0);
        assert!(raster_area(plan.estimated_pixels) <= MAX_FULL_PAGE_PIXELS);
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
        assert!(!plan.tiled);
        assert!(plan.tiles.is_empty());
    }

    #[test]
    fn full_page_height_cap_is_20000_and_uses_the_exact_clean_error() {
        let m = metrics(519.0, 588.0, 519.0, 20_001.0);
        let error = plan_full_page(&m, 519.0, 588.0).expect_err("too tall");
        assert_eq!(error, FULL_PAGE_TOO_TALL_ERROR);
        assert_eq!(
            error,
            "Page is too tall for a full-page screenshot (max 20000 px); capture a region or element instead."
        );
        // 519 CSS px wide at DPR 2: 20,000 CSS px = 1038×40,000 ≈ 41.52 MP >
        // 40 MP, so the raster cap (not the height cap) rejects exactly 20,000.
        let m = metrics(519.0, 588.0, 519.0, 20_000.0);
        let error = plan_full_page(&m, 519.0, 588.0).expect_err("area cap");
        assert_eq!(error, FULL_PAGE_TOO_LARGE_ERROR);
        assert_eq!(
            error,
            "Page is too large for a full-page screenshot (over 40 megapixels at this width); capture a region or element instead."
        );
        // A 500-CSS-px-wide viewport at 20,000 px is exactly 40 MP and fits:
        // 1000×40,000 px, stitched from 7 tiles.
        let narrow = metrics(500.0, 588.0, 500.0, 20_000.0);
        let plan = plan_full_page(&narrow, 500.0, 588.0).expect("20000 fits narrow");
        assert_eq!(plan.estimated_pixels, (1000, 40_000));
        assert!(plan.tiled);
        assert_eq!(plan.tiles.len(), 7);
        assert_eq!(
            plan.tiles[0],
            TileSpan {
                top_css: 0.0,
                view_height_css: 3002.0
            }
        );
        assert_eq!(
            plan.tiles[6],
            TileSpan {
                top_css: 18_000.0,
                view_height_css: 2000.0
            }
        );
        assert_eq!(
            plan.height_points, 3002.0,
            "full tile view height in points"
        );
        assert_eq!(raster_area(plan.estimated_pixels), MAX_FULL_PAGE_PIXELS);
        // 20,001 px is rejected by height before any tile planning.
        let m = metrics(500.0, 588.0, 500.0, 20_001.0);
        assert_eq!(
            plan_full_page(&m, 500.0, 588.0).expect_err("too tall"),
            FULL_PAGE_TOO_TALL_ERROR
        );
    }

    #[test]
    fn full_page_tiling_starts_above_6000_css_and_keeps_short_pages_single_shot() {
        // Exactly 6000 CSS px at 519 wide is ~12.46 MP: T80 rejected it at the
        // 12 MP cap, T106's 40 MP full-page cap allows it as one snapshot.
        let m = metrics(519.0, 588.0, 519.0, 6000.0);
        let plan = plan_full_page(&m, 519.0, 588.0).expect("6000 single shot");
        assert!(!plan.tiled);
        assert_eq!(plan.height_points, 6000.0);
        assert_eq!(plan.estimated_pixels, (1038, 12_000));
        assert!(plan.tiles.is_empty());
        // 6001 CSS px crosses into tiled capture: 0..3002, 3000..6001.
        let m = metrics(519.0, 588.0, 519.0, 6001.0);
        let plan = plan_full_page(&m, 519.0, 588.0).expect("6001 tiled");
        assert!(plan.tiled);
        assert_eq!(
            plan.tiles,
            vec![
                TileSpan {
                    top_css: 0.0,
                    view_height_css: 3002.0
                },
                TileSpan {
                    top_css: 3000.0,
                    view_height_css: 3001.0
                },
            ]
        );
        assert_eq!(plan.height_points, 3002.0);
        assert_eq!(plan.estimated_pixels, (1038, 12_002));
        assert_eq!(plan.view_scale_y, 1.0);
        assert_eq!(plan.content_height_css, 6001.0);
        assert_eq!(plan.viewport_width_css, 519.0);
    }

    #[test]
    fn full_page_tiled_plan_respects_zoom_and_the_1024pt_snapshot_cap() {
        // 125% browser zoom: 500×600 logical points show 400×480 CSS px.
        let m = metrics(400.0, 480.0, 400.0, 12_000.0);
        let plan = plan_full_page(&m, 500.0, 600.0).expect("zoomed tiled plan");
        assert!(plan.tiled);
        assert_eq!(plan.view_scale_y, 1.25);
        assert_eq!(plan.width_points, 500.0);
        assert_eq!(plan.height_points, 3002.0 * 1.25);
        assert_eq!(plan.estimated_pixels, (1000, 30_000));
        // 1280 logical points at 125% zoom (1024 CSS px): the 1024 pt snapshot
        // width cap scales the output; 9000 CSS px is 2048×18,000 ≈ 36.9 MP.
        let m = metrics(1024.0, 600.0, 1024.0, 9000.0);
        let plan = plan_full_page(&m, 1280.0, 750.0).expect("wide tiled plan");
        assert!(plan.tiled);
        assert_eq!(plan.snapshot_width_points, Some(1024.0));
        assert_eq!(plan.view_scale_y, 1.25);
        assert_eq!(plan.height_points, 3002.0 * 1.25);
        assert_eq!(plan.estimated_pixels, (2048, 18_000));
        assert_eq!(plan.tiles.len(), 3);
        assert_eq!(
            plan.tiles[2],
            TileSpan {
                top_css: 6000.0,
                view_height_css: 3000.0
            }
        );
        // At 12,000 CSS px the same wide viewport would be 2048×24,000 =
        // 49.15 MP > 40 MP → clean raster error.
        let m = metrics(1024.0, 600.0, 1024.0, 12_000.0);
        assert_eq!(
            plan_full_page(&m, 1280.0, 750.0).expect_err("too many megapixels"),
            FULL_PAGE_TOO_LARGE_ERROR
        );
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
    fn full_page_detail_keeps_short_copy_and_names_tiles_for_long_pages() {
        let m = metrics(519.0, 588.0, 519.0, 2600.0);
        let plan = plan_full_page(&m, 519.0, 588.0).expect("short plan");
        let short = full_page_detail(&plan, &m);
        assert!(
            short.starts_with(
                "Full-page capture of the 519×2600 CSS px page (viewport 519×588 CSS px) via a temporarily resized native view;"
            ),
            "{short}"
        );
        assert!(short.contains("fixed/sticky elements render once at the top"));
        assert!(!short.contains("stitched tiles"));
        let m = metrics(519.0, 588.0, 519.0, 12_000.0);
        let plan = plan_full_page(&m, 519.0, 588.0).expect("long plan");
        let long = full_page_detail(&plan, &m);
        assert!(
            long.contains("519×12000 CSS px page (viewport 519×588 CSS px)"),
            "{long}"
        );
        assert!(
            long.contains("in 4 stitched tiles of up to 3000 CSS px with a 2 CSS px overlap cropped at the tile seams"),
            "{long}"
        );
        assert!(long.contains("fixed/sticky elements may repeat at each tile top"));
        assert!(long.contains("viewport-height units use the tile height"));
        assert!(long.contains("Original view bounds and scroll position restored"));
    }

    #[test]
    fn tile_spans_cover_the_page_with_overlap_and_crop_at_the_next_tile_start() {
        let spans = plan_full_page_tiles(
            12_000.0,
            FULL_PAGE_TILE_HEIGHT_CSS,
            FULL_PAGE_TILE_OVERLAP_CSS,
            FULL_PAGE_MIN_LAST_TILE_CSS,
        );
        assert_eq!(
            spans,
            vec![
                TileSpan {
                    top_css: 0.0,
                    view_height_css: 3002.0
                },
                TileSpan {
                    top_css: 3000.0,
                    view_height_css: 3002.0
                },
                TileSpan {
                    top_css: 6000.0,
                    view_height_css: 3002.0
                },
                TileSpan {
                    top_css: 9000.0,
                    view_height_css: 3000.0
                },
            ]
        );
        // Every non-final tile captures 2 CSS px past the next tile's top (the
        // crop margin); the final tile ends exactly at the document bottom.
        for pair in spans.windows(2) {
            assert_eq!(pair[1].top_css, pair[0].top_css + 3000.0);
            assert!(pair[0].top_css + pair[0].view_height_css >= pair[1].top_css + 2.0);
        }
        let last = spans.last().expect("last span");
        assert_eq!(last.top_css + last.view_height_css, 12_000.0);
    }

    #[test]
    fn tile_spans_handle_exact_multiples_and_tiny_last_tiles() {
        let plan = |h: f64| {
            plan_full_page_tiles(
                h,
                FULL_PAGE_TILE_HEIGHT_CSS,
                FULL_PAGE_TILE_OVERLAP_CSS,
                FULL_PAGE_MIN_LAST_TILE_CSS,
            )
        };
        // 9,000 (exact multiple): the last tile is a full 3,000 px window.
        assert_eq!(
            plan(9000.0),
            vec![
                TileSpan {
                    top_css: 0.0,
                    view_height_css: 3002.0
                },
                TileSpan {
                    top_css: 3000.0,
                    view_height_css: 3002.0
                },
                TileSpan {
                    top_css: 6000.0,
                    view_height_css: 3000.0
                },
            ]
        );
        // 6,003: a 3 px final viewport would be useless, so the last tile is
        // shifted up to 3003 and captures a full 3,000 px window. The previous
        // tile (3,000..6,002) still covers the 3,003 seam.
        let shifted = plan(6003.0);
        assert_eq!(
            shifted,
            vec![
                TileSpan {
                    top_css: 0.0,
                    view_height_css: 3002.0
                },
                TileSpan {
                    top_css: 3000.0,
                    view_height_css: 3002.0
                },
                TileSpan {
                    top_css: 3003.0,
                    view_height_css: 3000.0
                },
            ]
        );
        assert_eq!(shifted[1].top_css + shifted[1].view_height_css, 6002.0);
        assert!(shifted[1].top_css + shifted[1].view_height_css > shifted[2].top_css);
        // 9,001: the last tile is 3,001 px (not tiny) and covers the bottom.
        let tail = plan(9001.0);
        assert_eq!(tail.len(), 3);
        assert_eq!(
            tail[2],
            TileSpan {
                top_css: 6000.0,
                view_height_css: 3001.0
            }
        );
        // 6,001: two tiles, last 3,001 px.
        assert_eq!(
            plan(6001.0),
            vec![
                TileSpan {
                    top_css: 0.0,
                    view_height_css: 3002.0
                },
                TileSpan {
                    top_css: 3000.0,
                    view_height_css: 3001.0
                },
            ]
        );
        // 20,000 (the height cap): 7 tiles, last 2,000 px.
        let max = plan(20_000.0);
        assert_eq!(max.len(), 7);
        assert_eq!(
            max[6],
            TileSpan {
                top_css: 18_000.0,
                view_height_css: 2000.0
            }
        );
        assert!(max.len() <= MAX_FULL_PAGE_TILES);
        // Degenerate inputs never panic.
        assert!(plan(0.0).is_empty());
        assert!(plan(f64::NAN).is_empty());
        assert_eq!(
            plan(500.0),
            vec![TileSpan {
                top_css: 0.0,
                view_height_css: 500.0
            }]
        );
    }

    fn full_tile_pixels(spans: &[TileSpan], px_per_css: f64) -> Vec<(u32, u32)> {
        spans
            .iter()
            .map(|span| {
                (
                    (600.0 * px_per_css).round() as u32,
                    (span.view_height_css * px_per_css).round() as u32,
                )
            })
            .collect()
    }

    #[test]
    fn stitch_plan_joins_dpr2_tiles_at_exact_pixel_seams() {
        // The live fixture: 12,000 CSS px at 519 CSS wide / DPR 2. Tiles are
        // 1038×6004 (3002 CSS px) and the final tile is 1038×6000.
        let spans = plan_full_page_tiles(
            12_000.0,
            FULL_PAGE_TILE_HEIGHT_CSS,
            FULL_PAGE_TILE_OVERLAP_CSS,
            FULL_PAGE_MIN_LAST_TILE_CSS,
        );
        let pixels = vec![(1038, 6004), (1038, 6004), (1038, 6004), (1038, 6000)];
        let plan = plan_stitch(&spans, &pixels).expect("stitch plan");
        assert_eq!(plan.width_px, 1038);
        assert_eq!(plan.height_px, 24_000);
        assert_eq!(
            plan.copies,
            vec![
                TileCopy {
                    tile: 0,
                    source_row: 0,
                    output_row: 0,
                    rows: 6000
                },
                TileCopy {
                    tile: 1,
                    source_row: 0,
                    output_row: 6000,
                    rows: 6000
                },
                TileCopy {
                    tile: 2,
                    source_row: 0,
                    output_row: 12_000,
                    rows: 6000
                },
                TileCopy {
                    tile: 3,
                    source_row: 0,
                    output_row: 18_000,
                    rows: 6000
                },
            ]
        );
        // Rows are contiguous (no gap, no duplicated output row): each copy
        // starts where the previous one ended, and the sum fills the canvas.
        let mut next_row = 0u32;
        let mut total_rows = 0u32;
        for copy in &plan.copies {
            assert_eq!(copy.output_row, next_row);
            assert!(copy.rows > 0);
            assert!(copy.source_row + copy.rows <= pixels[copy.tile].1);
            assert!(copy.source_row == 0, "crops from the top of each tile");
            next_row += copy.rows;
            total_rows += copy.rows;
        }
        assert_eq!(next_row, plan.height_px);
        assert_eq!(total_rows, plan.height_px);
        // The 2 CSS px overlap in every tile is cropped away: only 6,000 of
        // the 6,004 captured rows are used per full tile.
        assert_eq!(plan.copies[0].rows, 6000);
    }

    #[test]
    fn stitch_plan_crops_a_shifted_last_tile_cleanly() {
        // 6,003 CSS px: spans (0,3002), (3000,3002), (3003,3000). At DPR 2 the
        // shifts are 6,000 / 6,006; the middle tile contributes only 6 rows.
        let spans = plan_full_page_tiles(
            6003.0,
            FULL_PAGE_TILE_HEIGHT_CSS,
            FULL_PAGE_TILE_OVERLAP_CSS,
            FULL_PAGE_MIN_LAST_TILE_CSS,
        );
        let pixels = vec![(1038, 6004), (1038, 6004), (1038, 6000)];
        let plan = plan_stitch(&spans, &pixels).expect("stitch plan");
        assert_eq!(plan.height_px, 12_006);
        assert_eq!(
            plan.copies,
            vec![
                TileCopy {
                    tile: 0,
                    source_row: 0,
                    output_row: 0,
                    rows: 6000
                },
                TileCopy {
                    tile: 1,
                    source_row: 0,
                    output_row: 6000,
                    rows: 6
                },
                TileCopy {
                    tile: 2,
                    source_row: 0,
                    output_row: 6006,
                    rows: 6000
                },
            ]
        );
    }

    #[test]
    fn stitch_plan_handles_fractional_zoom_scales_and_odd_dpr() {
        let spans = plan_full_page_tiles(
            12_000.0,
            FULL_PAGE_TILE_HEIGHT_CSS,
            FULL_PAGE_TILE_OVERLAP_CSS,
            FULL_PAGE_MIN_LAST_TILE_CSS,
        );
        // 125% zoom at DPR 2 → 2.5 output px per CSS px. Every seam is exact.
        let plan = plan_stitch(&spans, &full_tile_pixels(&spans, 2.5)).expect("2.5x plan");
        assert_eq!(plan.height_px, 30_000);
        assert_eq!(
            plan.copies.iter().map(|c| c.output_row).collect::<Vec<_>>(),
            vec![0, 7500, 15_000, 22_500]
        );
        assert!(plan.copies.iter().all(|c| c.rows == 7500));
        // 1.35 pixel ratio (odd DPR/zoom): heights round per tile; the plan
        // stays contiguous and within one pixel per tile of the ideal height.
        let pixels = full_tile_pixels(&spans, 1.35);
        let plan = plan_stitch(&spans, &pixels).expect("1.35x plan");
        let ideal = (12_000.0f64 * 1.35).round() as u32;
        assert!(
            plan.height_px.abs_diff(ideal) <= spans.len() as u32,
            "{} vs {ideal}",
            plan.height_px
        );
        let mut next = 0u32;
        for copy in &plan.copies {
            assert_eq!(copy.output_row, next);
            assert!(copy.rows <= pixels[copy.tile].1);
            next += copy.rows;
        }
        assert_eq!(next, plan.height_px);
        // DPR 1 (non-retina): 9,001 CSS px = 9,001 px tall, 3 tiles.
        let spans = plan_full_page_tiles(
            9001.0,
            FULL_PAGE_TILE_HEIGHT_CSS,
            FULL_PAGE_TILE_OVERLAP_CSS,
            FULL_PAGE_MIN_LAST_TILE_CSS,
        );
        let pixels = vec![(519, 3002), (519, 3002), (519, 3001)];
        let plan = plan_stitch(&spans, &pixels).expect("dpr1 plan");
        assert_eq!(plan.height_px, 9001);
        assert_eq!(
            plan.copies.iter().map(|c| c.rows).collect::<Vec<_>>(),
            vec![3000, 3000, 3001]
        );
    }

    #[test]
    fn stitch_plan_rejects_misaligned_or_hostile_tile_geometry() {
        let spans = plan_full_page_tiles(
            12_000.0,
            FULL_PAGE_TILE_HEIGHT_CSS,
            FULL_PAGE_TILE_OVERLAP_CSS,
            FULL_PAGE_MIN_LAST_TILE_CSS,
        );
        let good = [(1038, 6004), (1038, 6004), (1038, 6004), (1038, 6000)];
        // A tile shorter than the seam step (page shrank mid-capture) → error.
        let short = vec![(1038, 6004), (1038, 5900), (1038, 6004), (1038, 6000)];
        assert_eq!(
            plan_stitch(&spans, &short).expect_err("short"),
            TILE_STITCH_ERROR
        );
        // A non-final tile whose actual height differs from the first tile's
        // (page reflowed) breaks the single pixel scale → error.
        let inconsistent = vec![(1038, 6004), (1038, 6008), (1038, 6004), (1038, 6000)];
        assert_eq!(
            plan_stitch(&spans, &inconsistent).expect_err("inconsistent"),
            TILE_STITCH_ERROR
        );
        // Different widths cannot be joined row-for-row.
        let widths = vec![(1038, 6004), (1000, 6004), (1038, 6004), (1038, 6000)];
        assert_eq!(
            plan_stitch(&spans, &widths).expect_err("width"),
            TILE_STITCH_ERROR
        );
        // Missing / empty / zero-size tiles.
        assert_eq!(
            plan_stitch(&spans, &good[..3]).expect_err("count"),
            TILE_STITCH_ERROR
        );
        assert_eq!(plan_stitch(&[], &[]).expect_err("empty"), TILE_STITCH_ERROR);
        assert_eq!(
            plan_stitch(
                &spans,
                &[(0, 6004), (1038, 6004), (1038, 6004), (1038, 6000)]
            )
            .expect_err("zero width"),
            TILE_STITCH_ERROR
        );
        assert_eq!(
            plan_stitch(
                &spans,
                &[(1038, 0), (1038, 6004), (1038, 6004), (1038, 6000)]
            )
            .expect_err("zero height"),
            TILE_STITCH_ERROR
        );
        // Spans with a gap between tile coverage cannot be stitched without a
        // missing band of rows.
        let gap_spans = vec![
            TileSpan {
                top_css: 0.0,
                view_height_css: 1000.0,
            },
            TileSpan {
                top_css: 2000.0,
                view_height_css: 1000.0,
            },
        ];
        assert_eq!(
            plan_stitch(&gap_spans, &[(100, 1000), (100, 1000)]).expect_err("gap"),
            TILE_STITCH_ERROR
        );
        // Spans must start at 0 and move forward.
        let not_from_zero = vec![
            TileSpan {
                top_css: 10.0,
                view_height_css: 1000.0,
            },
            TileSpan {
                top_css: 900.0,
                view_height_css: 1000.0,
            },
        ];
        assert_eq!(
            plan_stitch(&not_from_zero, &[(100, 1000), (100, 1000)]).expect_err("origin"),
            TILE_STITCH_ERROR
        );
    }

    #[test]
    fn stitch_plan_uses_measured_css_heights_for_zoomed_seams() {
        // 125% zoom: the 3000+2 CSS plan renders as a 3004.8 CSS viewport
        // (innerHeight rounds to 3004) and a 7512 px snapshot at 2.5 px/CSS.
        // Using the measured CSS height gives the exact 2.5 scale, so the
        // seams land at 7500 and 15000 px instead of drifting.
        let planned = plan_full_page_tiles(
            7000.0,
            FULL_PAGE_TILE_HEIGHT_CSS,
            FULL_PAGE_TILE_OVERLAP_CSS,
            FULL_PAGE_MIN_LAST_TILE_CSS,
        );
        assert_eq!(planned.len(), 3);
        let measured = [
            TileSpan {
                top_css: 0.0,
                view_height_css: 3004.8,
            },
            TileSpan {
                top_css: 3000.0,
                view_height_css: 3004.8,
            },
            TileSpan {
                top_css: 6000.0,
                view_height_css: 1000.8,
            },
        ];
        let pixels = [(1038, 7512), (1038, 7512), (1038, 2502)];
        let plan = plan_stitch(&measured, &pixels).expect("measured zoom plan");
        assert_eq!(plan.height_px, 17_502);
        assert_eq!(
            plan.copies,
            vec![
                TileCopy {
                    tile: 0,
                    source_row: 0,
                    output_row: 0,
                    rows: 7500
                },
                TileCopy {
                    tile: 1,
                    source_row: 0,
                    output_row: 7500,
                    rows: 7500
                },
                TileCopy {
                    tile: 2,
                    source_row: 0,
                    output_row: 15_000,
                    rows: 2502
                },
            ]
        );
    }

    #[test]
    fn stitch_plan_is_contiguous_for_every_height_and_common_scale() {
        // Property sweep over the whole tiled range and representative DPR /
        // zoom pixel scales: no gaps, no duplicated output rows, the output
        // height is within one pixel per tile of round(content · scale), and
        // every copied row fits inside its tile's captured pixel rows.
        for scale in [1.0f64, 1.35, 2.0, 2.5, 2.7, 3.0, 4.0] {
            for height in [
                6001u32, 6002, 6003, 6004, 6005, 8999, 9000, 9001, 9003, 9004, 11_999, 12_000,
                12_003, 15_001, 19_999, 20_000,
            ] {
                let spans = plan_full_page_tiles(
                    f64::from(height),
                    FULL_PAGE_TILE_HEIGHT_CSS,
                    FULL_PAGE_TILE_OVERLAP_CSS,
                    FULL_PAGE_MIN_LAST_TILE_CSS,
                );
                assert!(!spans.is_empty(), "height {height}");
                assert!(spans.len() <= MAX_FULL_PAGE_TILES, "height {height}");
                let pixels = full_tile_pixels(&spans, scale);
                let plan = plan_stitch(&spans, &pixels)
                    .unwrap_or_else(|error| panic!("height {height} scale {scale}: {error}"));
                let ideal = (f64::from(height) * scale).round() as u32;
                assert!(
                    plan.height_px.abs_diff(ideal) <= spans.len() as u32,
                    "height {height} scale {scale}: {} vs {ideal}",
                    plan.height_px
                );
                let mut next = 0u32;
                let mut total = 0u32;
                for copy in &plan.copies {
                    assert_eq!(copy.output_row, next, "height {height} scale {scale}");
                    assert!(copy.rows > 0, "height {height} scale {scale}");
                    assert!(
                        copy.source_row + copy.rows <= pixels[copy.tile].1,
                        "height {height} scale {scale}"
                    );
                    next += copy.rows;
                    total += copy.rows;
                }
                assert_eq!(next, plan.height_px);
                assert_eq!(total, plan.height_px);
                // The last output row corresponds to the bottom of the page.
                let last = spans.last().expect("last");
                assert!(
                    (last.top_css + last.view_height_css - f64::from(height)).abs() <= 1.0,
                    "height {height} scale {scale}"
                );
            }
        }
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
