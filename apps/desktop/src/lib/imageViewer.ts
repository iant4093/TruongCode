// T113 — pure zoom / pan / fullscreen math for the FileViewer image preview.
//
// The viewer renders the image with a CSS transform inside a fixed-size stage:
//   layout:  absolutely centred in the stage (`left/top: 50%`, `-50%` shift)
//   transform: `translate(-50%, -50%) translate(pan) scale(scale)`
// so the image centre sits at `stageCentre + pan` and every pixel offset from
// the image centre is multiplied by `scale`. Pan is therefore stored in stage
// pixels and clamped against half of the overflow on each axis
// (`(scaled - stage) / 2`), which keeps the image from being dragged off the
// stage. Everything in this module is DOM-free and unit-tested.
//
// Policy (mirrored in the component + README):
//  * Fit  = contain the image inside the stage (24 px breathing room), scaled
//           DOWN only — a small image stays at 100% (`min(1, avail/natural)`).
//           Fit is recalculated whenever the stage resizes (window resize,
//           entering/leaving fullscreen). A very large image may fit below the
//           25% manual floor; manual steps clamp to 25–400%.
//  * 1:1  = 100% natural pixels with pan reset to (0, 0).
//  * Steps = 25, 50, 75, 100, 125, 150, 200, 300, 400. Button / keyboard
//           +/− jump to the next curated step in that direction (kept centred
//           on the current view); Ctrl/⌘ + wheel jumps one step around the
//           pointer (accumulated so a trackpad pinch does not run away).
//  * Plain wheel pans only while the image overflows the stage; otherwise the
//           event is left alone (never hijacks the panel). Ctrl/⌘ + wheel is
//           always consumed so the WebView page-zoom never fires.
//  * Arrows move the viewport like scrolling (ArrowRight reveals the right
//           side: pan.x decreases), 48 px per press, clamped.
//  * Fit / 1:1 / file change / media refresh / error reset the pan to (0, 0)
//           and the mode to Fit. Preview ↔ Source keeps the zoom state because
//           the state lives in FileViewer (which stays mounted).
//  * Shortcuts: `+`/`=`, `-`/`_`, `0` (Fit), `1` (1:1), arrows. Only handled
//           while focus is inside the image viewer scope (or the fullscreen
//           overlay); Ctrl/⌘/Alt chords and unrelated keys pass through.

export const IMAGE_ZOOM_MIN = 25;
export const IMAGE_ZOOM_MAX = 400;
/** Curated manual zoom steps (percent of natural pixel size). */
export const IMAGE_ZOOM_STEPS: readonly number[] = [
  25, 50, 75, 100, 125, 150, 200, 300, 400,
];
/** Total breathing room (both sides) reserved inside the stage when fitting. */
export const IMAGE_STAGE_INSET = 24;
/** Pixels moved per arrow-key press. */
export const IMAGE_PAN_STEP = 48;
/** Accumulated wheel delta needed for one Ctrl/⌘ + wheel zoom step. */
export const IMAGE_WHEEL_ZOOM_THRESHOLD = 40;

export interface ImageSize {
  width: number;
  height: number;
}

export interface ImagePan {
  x: number;
  y: number;
}

export type ImageZoomMode = 'fit' | 'custom';

export interface ImageZoomState {
  mode: ImageZoomMode;
  /** Manual percent (`custom` mode); ignored while `mode === 'fit'`. */
  percent: number;
  pan: ImagePan;
}

export type ImageZoomDirection = 1 | -1;
export type ImagePanDirection = 'left' | 'right' | 'up' | 'down';
export type ImageViewerKeyAction =
  | 'zoom-in'
  | 'zoom-out'
  | 'fit'
  | 'actual'
  | 'pan-left'
  | 'pan-right'
  | 'pan-up'
  | 'pan-down';

export interface ImageWheelInput {
  deltaX?: number;
  deltaY?: number;
  ctrlKey?: boolean;
  metaKey?: boolean;
  altKey?: boolean;
  shiftKey?: boolean;
}

export type ImageWheelIntent =
  | { kind: 'zoom'; direction: ImageZoomDirection }
  | { kind: 'pan'; dx: number; dy: number }
  | { kind: 'none' };

export interface ImageWheelZoomAccumulator {
  value: number;
}

export interface ImageKeyInput {
  key: string;
  ctrlKey?: boolean;
  metaKey?: boolean;
  altKey?: boolean;
}

/** Default view: Fit with no pan. A fresh object every call (safe for state). */
export function initialImageZoom(): ImageZoomState {
  return { mode: 'fit', percent: 100, pan: { x: 0, y: 0 } };
}

/** 1:1 — 100% natural pixels, centred (pan reset). */
export function actualImageZoom(): ImageZoomState {
  return { mode: 'custom', percent: 100, pan: { x: 0, y: 0 } };
}

function finiteOr(value: number | undefined, fallback: number): number {
  return typeof value === 'number' && Number.isFinite(value) ? value : fallback;
}

/** Keep pan values at 2-decimal precision and normalize `-0` to `0`. */
function panValue(value: number): number {
  const rounded = Math.round(value * 100) / 100;
  // Sub-0.05px float noise from a round-trip zoom is visually zero; snap it so
  // "zoom out around the pointer, then back in" lands exactly at the centre.
  return Math.abs(rounded) < 0.05 ? 0 : rounded;
}

/** Clamp a manual zoom percent into the supported 25–400 range (integer). */
export function clampZoomPercent(percent: number): number {
  const value = finiteOr(percent, 100);
  return Math.min(IMAGE_ZOOM_MAX, Math.max(IMAGE_ZOOM_MIN, Math.round(value)));
}

/** Display label for a zoom percent (`72%`); rounds, never clamps (Fit may be < 25%). */
export function formatImageZoomPercent(percent: number): string {
  return `${Math.round(finiteOr(percent, 100))}%`;
}

function validNatural(natural: ImageSize | null): natural is ImageSize {
  return (
    natural !== null &&
    Number.isFinite(natural.width) &&
    Number.isFinite(natural.height) &&
    natural.width > 0 &&
    natural.height > 0
  );
}

function validStage(stage: ImageSize): boolean {
  return (
    Number.isFinite(stage.width) &&
    Number.isFinite(stage.height) &&
    stage.width > 0 &&
    stage.height > 0
  );
}

/**
 * Fit scale: contain the natural image inside the stage minus the inset,
 * scaling down only (never upscales past 100%). Falls back to 1 when the
 * natural dimensions or the stage size are not known yet.
 */
export function fitScale(natural: ImageSize | null, stage: ImageSize): number {
  if (!validNatural(natural) || !validStage(stage)) return 1;
  const availableWidth = stage.width - IMAGE_STAGE_INSET;
  const availableHeight = stage.height - IMAGE_STAGE_INSET;
  if (availableWidth <= 0 || availableHeight <= 0) return 1;
  return Math.min(1, availableWidth / natural.width, availableHeight / natural.height);
}

/** Fit percentage shown in the toolbar: `round(scale * 100)`, 1–100. */
export function fitPercent(natural: ImageSize | null, stage: ImageSize): number {
  const scale = fitScale(natural, stage);
  if (!validNatural(natural) || !validStage(stage)) return 100;
  return Math.max(1, Math.min(100, Math.round(scale * 100)));
}

/** Effective scale for a zoom state in the current stage. */
export function imageZoomScale(
  zoom: ImageZoomState,
  natural: ImageSize | null,
  stage: ImageSize,
): number {
  if (zoom.mode === 'fit') return fitScale(natural, stage);
  return clampZoomPercent(zoom.percent) / 100;
}

/** Effective percentage for a zoom state in the current stage. */
export function imageZoomPercent(
  zoom: ImageZoomState,
  natural: ImageSize | null,
  stage: ImageSize,
): number {
  if (zoom.mode === 'fit') return fitPercent(natural, stage);
  return clampZoomPercent(zoom.percent);
}

/** Rendered image dimensions in stage pixels for a scale. */
export function scaledImageSize(natural: ImageSize | null, scale: number): ImageSize {
  if (!validNatural(natural) || !Number.isFinite(scale) || scale <= 0) {
    return { width: 0, height: 0 };
  }
  return { width: natural.width * scale, height: natural.height * scale };
}

/**
 * Maximum pan on each axis: half the overflow beyond the stage. A zero bound
 * means the image fits on that axis and cannot be panned there.
 */
export function imagePanBounds(
  scaled: ImageSize,
  stage: ImageSize,
): { maxX: number; maxY: number } {
  if (!validStage(stage)) return { maxX: 0, maxY: 0 };
  const width = Number.isFinite(scaled.width) ? Math.max(0, scaled.width) : 0;
  const height = Number.isFinite(scaled.height) ? Math.max(0, scaled.height) : 0;
  return {
    maxX: Math.max(0, (width - stage.width) / 2),
    maxY: Math.max(0, (height - stage.height) / 2),
  };
}

/** Clamp a pan offset so the image stays within its stage bounds. */
export function clampImagePan(
  pan: ImagePan,
  scaled: ImageSize,
  stage: ImageSize,
): ImagePan {
  const { maxX, maxY } = imagePanBounds(scaled, stage);
  const x = finiteOr(pan.x, 0);
  const y = finiteOr(pan.y, 0);
  const clampedX = Math.min(maxX, Math.max(-maxX, x));
  const clampedY = Math.min(maxY, Math.max(-maxY, y));
  return {
    x: panValue(clampedX),
    y: panValue(clampedY),
  };
}

/**
 * Next curated zoom percent in a direction. Moving up from a Fit percentage
 * lands on the first step above it; moving down from below 25% stays put
 * (rather than zooming IN to the 25% floor). Returns `current` at the ends.
 */
export function stepZoomPercent(current: number, direction: ImageZoomDirection): number {
  const value = finiteOr(current, 100);
  if (direction > 0) {
    for (const step of IMAGE_ZOOM_STEPS) {
      if (step > value) return step;
    }
    return value >= IMAGE_ZOOM_MAX ? value : IMAGE_ZOOM_MAX;
  }
  for (let index = IMAGE_ZOOM_STEPS.length - 1; index >= 0; index -= 1) {
    const step = IMAGE_ZOOM_STEPS[index]!;
    if (step < value) return step;
  }
  return value <= IMAGE_ZOOM_MIN ? value : IMAGE_ZOOM_MIN;
}

/** True when a zoom-in step would change the displayed percentage. */
export function canZoomIn(percent: number): boolean {
  if (!Number.isFinite(percent)) return false;
  return stepZoomPercent(percent, 1) > percent;
}

/** True when a zoom-out step would change the displayed percentage. */
export function canZoomOut(percent: number): boolean {
  if (!Number.isFinite(percent)) return false;
  return stepZoomPercent(percent, -1) < percent;
}

/**
 * Reposition the pan so the image point currently under `cursor` stays under
 * it after scaling from `oldScale` to `newScale`. `cursor` is relative to the
 * stage centre (the transform origin); a zero cursor anchors the centre.
 */
export function zoomPanAtPoint(
  pan: ImagePan,
  cursor: ImagePan,
  oldScale: number,
  newScale: number,
): ImagePan {
  const oldValue = finiteOr(oldScale, 1);
  const newValue = finiteOr(newScale, 1);
  const ratio = oldValue > 0 ? newValue / oldValue : 1;
  const x = cursor.x - (cursor.x - pan.x) * ratio;
  const y = cursor.y - (cursor.y - pan.y) * ratio;
  return {
    x: panValue(x),
    y: panValue(y),
  };
}

/**
 * Zoom to `targetPercent` (a curated step or an explicit value) around an
 * anchor. `anchor === null` keeps the current view centred (pan scales with
 * the zoom, clamped); a cursor anchor keeps that image point under the
 * pointer. The pan is always clamped to the new bounds.
 */
export function zoomImageToPercent(
  current: ImageZoomState,
  targetPercent: number,
  natural: ImageSize | null,
  stage: ImageSize,
  anchor: ImagePan | null,
): ImageZoomState {
  const target = clampZoomPercent(targetPercent);
  const oldScale = imageZoomScale(current, natural, stage);
  if (oldScale <= 0) {
    return { mode: 'custom', percent: target, pan: { x: 0, y: 0 } };
  }
  const newScale = target / 100;
  const oldPan = clampImagePan(
    current.pan,
    scaledImageSize(natural, oldScale),
    stage,
  );
  const cursor = anchor ?? { x: 0, y: 0 };
  const rawPan = zoomPanAtPoint(oldPan, cursor, oldScale, newScale);
  const pan = clampImagePan(rawPan, scaledImageSize(natural, newScale), stage);
  return { mode: 'custom', percent: target, pan };
}

/** Pan by a pixel delta (e.g. wheel), clamped to the current bounds. */
export function panImageBy(
  pan: ImagePan,
  dx: number,
  dy: number,
  scaled: ImageSize,
  stage: ImageSize,
): ImagePan {
  const base = clampImagePan(pan, scaled, stage);
  return clampImagePan(
    { x: base.x + finiteOr(dx, 0), y: base.y + finiteOr(dy, 0) },
    scaled,
    stage,
  );
}

/**
 * Arrow-key pan in scroll-like directions: ArrowRight reveals the right side
 * (pan.x decreases), ArrowDown reveals the bottom (pan.y decreases), etc.
 */
export function panImageByArrow(
  pan: ImagePan,
  direction: ImagePanDirection,
  scaled: ImageSize,
  stage: ImageSize,
  step: number = IMAGE_PAN_STEP,
): ImagePan {
  const distance = finiteOr(step, IMAGE_PAN_STEP);
  switch (direction) {
    case 'left':
      return panImageBy(pan, distance, 0, scaled, stage);
    case 'right':
      return panImageBy(pan, -distance, 0, scaled, stage);
    case 'up':
      return panImageBy(pan, 0, distance, scaled, stage);
    case 'down':
      return panImageBy(pan, 0, -distance, scaled, stage);
    default:
      return clampImagePan(pan, scaled, stage);
  }
}

/**
 * Decide what a wheel event means. Ctrl/⌘ + wheel is always a zoom gesture
 * (it never scrolls the panel and the component consumes it); a plain wheel
 * pans only when the image actually overflows the stage, otherwise the event
 * is left to the browser. Shift + wheel maps the vertical delta to horizontal
 * panning (trackpad / mouse without a horizontal wheel).
 */
export function imageWheelIntent(input: ImageWheelInput, canPan: boolean): ImageWheelIntent {
  const deltaX = finiteOr(input.deltaX, 0);
  const deltaY = finiteOr(input.deltaY, 0);
  if (input.ctrlKey || input.metaKey) {
    if (deltaY === 0) return { kind: 'none' };
    return { kind: 'zoom', direction: deltaY < 0 ? 1 : -1 };
  }
  if (input.altKey) return { kind: 'none' };
  if (!canPan) return { kind: 'none' };
  const dx = input.shiftKey ? deltaY : deltaX;
  const dy = input.shiftKey ? 0 : deltaY;
  if (dx === 0 && dy === 0) return { kind: 'none' };
  return { kind: 'pan', dx, dy };
}

/**
 * Accumulate wheel deltas for Ctrl/⌘ + wheel zooming so a trackpad pinch
 * (many tiny deltas) advances one curated step at a time instead of one step
 * per event. Returns the direction once the threshold is crossed and resets
 * the accumulator; otherwise 0.
 */
export function accumulateImageWheelZoom(
  accumulator: ImageWheelZoomAccumulator,
  deltaY: number,
  threshold: number = IMAGE_WHEEL_ZOOM_THRESHOLD,
): ImageZoomDirection | 0 {
  if (!Number.isFinite(deltaY) || deltaY === 0) return 0;
  const limit = Number.isFinite(threshold) && threshold > 0 ? threshold : IMAGE_WHEEL_ZOOM_THRESHOLD;
  accumulator.value += deltaY;
  if (Math.abs(accumulator.value) < limit) return 0;
  const direction: ImageZoomDirection = accumulator.value < 0 ? 1 : -1;
  accumulator.value = 0;
  return direction;
}

/**
 * Map a keydown to an image-viewer action, or null to leave it alone. Only
 * bare keys are handled: any Ctrl/⌘/Alt chord (interface zoom, tab switching,
 * app shortcuts) is never stolen. Arrow actions are still returned when the
 * image cannot pan; the component gates them on the current pan bounds.
 */
export function imageViewerKeyAction(input: ImageKeyInput): ImageViewerKeyAction | null {
  if (input.ctrlKey || input.metaKey || input.altKey) return null;
  switch (input.key) {
    case '+':
    case '=':
      return 'zoom-in';
    case '-':
    case '_':
      return 'zoom-out';
    case '0':
      return 'fit';
    case '1':
      return 'actual';
    case 'ArrowLeft':
      return 'pan-left';
    case 'ArrowRight':
      return 'pan-right';
    case 'ArrowUp':
      return 'pan-up';
    case 'ArrowDown':
      return 'pan-down';
    default:
      return null;
  }
}
