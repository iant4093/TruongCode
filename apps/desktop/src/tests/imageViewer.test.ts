// T113 pure helpers: image zoom steps/clamps/format, fit math, pan bounds,
// zoom-around-point, wheel intent + accumulation, arrow pan and the keyboard
// map. The DOM behavior (toolbar, wheel, drag, fullscreen, reset) lives in
// `imageZoomDom.test.ts`; Playwright QA covers the real built app.
import { describe, expect, it } from 'vitest';
import {
  actualImageZoom,
  accumulateImageWheelZoom,
  canZoomIn,
  canZoomOut,
  clampImagePan,
  clampZoomPercent,
  fitPercent,
  fitScale,
  formatImageZoomPercent,
  imagePanBounds,
  imageViewerKeyAction,
  imageWheelIntent,
  imageZoomPercent,
  imageZoomScale,
  initialImageZoom,
  panImageBy,
  panImageByArrow,
  scaledImageSize,
  stepZoomPercent,
  zoomImageToPercent,
  zoomPanAtPoint,
  IMAGE_PAN_STEP,
  IMAGE_STAGE_INSET,
  IMAGE_WHEEL_ZOOM_THRESHOLD,
  IMAGE_ZOOM_MAX,
  IMAGE_ZOOM_MIN,
  IMAGE_ZOOM_STEPS,
} from '../lib/imageViewer';

const STAGE = { width: 1000, height: 600 };
const NATURAL = { width: 1200, height: 800 };

describe('T113 image zoom constants + clamping', () => {
  it('exposes the curated 25–400% steps and defaults', () => {
    expect(IMAGE_ZOOM_MIN).toBe(25);
    expect(IMAGE_ZOOM_MAX).toBe(400);
    expect(IMAGE_ZOOM_STEPS).toEqual([25, 50, 75, 100, 125, 150, 200, 300, 400]);
    expect([...IMAGE_ZOOM_STEPS].sort((a, b) => a - b)).toEqual([...IMAGE_ZOOM_STEPS]);
    expect(IMAGE_STAGE_INSET).toBe(24);
    expect(IMAGE_PAN_STEP).toBe(48);
    expect(IMAGE_WHEEL_ZOOM_THRESHOLD).toBe(40);
  });

  it('starts at Fit with no pan and 1:1 at 100% with no pan', () => {
    expect(initialImageZoom()).toEqual({ mode: 'fit', percent: 100, pan: { x: 0, y: 0 } });
    expect(actualImageZoom()).toEqual({ mode: 'custom', percent: 100, pan: { x: 0, y: 0 } });
    // Fresh objects each call so state updates never share a pan object.
    expect(initialImageZoom()).not.toBe(initialImageZoom());
    expect(initialImageZoom().pan).not.toBe(initialImageZoom().pan);
  });

  it('clamps manual zoom into 25–400 and tolerates junk', () => {
    expect(clampZoomPercent(0)).toBe(25);
    expect(clampZoomPercent(10)).toBe(25);
    expect(clampZoomPercent(25)).toBe(25);
    expect(clampZoomPercent(100.4)).toBe(100);
    expect(clampZoomPercent(399.6)).toBe(400);
    expect(clampZoomPercent(500)).toBe(400);
    expect(clampZoomPercent(-20)).toBe(25);
    expect(clampZoomPercent(Number.NaN)).toBe(100);
    expect(clampZoomPercent(Number.POSITIVE_INFINITY)).toBe(100);
  });

  it('formats percentages without clamping Fit values below 25%', () => {
    expect(formatImageZoomPercent(72)).toBe('72%');
    expect(formatImageZoomPercent(100)).toBe('100%');
    expect(formatImageZoomPercent(6)).toBe('6%');
    expect(formatImageZoomPercent(59.5)).toBe('60%');
    expect(formatImageZoomPercent(Number.NaN)).toBe('100%');
  });
});

describe('T113 fit math', () => {
  it('contains the image inside the stage minus the inset without upscaling', () => {
    // 1200×800 in 1024×724: width-limited (1000×700 available) → 83.3%.
    expect(fitScale(NATURAL, { width: 1024, height: 724 })).toBeCloseTo(1000 / 1200, 6);
    expect(fitPercent(NATURAL, { width: 1024, height: 724 })).toBe(83);
    // Height-limited: 876×476 available → 59.5%.
    expect(fitScale(NATURAL, { width: 900, height: 500 })).toBeCloseTo(476 / 800, 6);
    expect(fitPercent(NATURAL, { width: 900, height: 500 })).toBe(60);
    // 1440×920-ish panel stage: exactly 72%.
    expect(fitScale(NATURAL, STAGE)).toBeCloseTo(0.72, 6);
    expect(fitPercent(NATURAL, STAGE)).toBe(72);
  });

  it('never upscales a small image past 100% and clamps the display to 1–100%', () => {
    expect(fitScale({ width: 200, height: 100 }, STAGE)).toBe(1);
    expect(fitPercent({ width: 200, height: 100 }, STAGE)).toBe(100);
    expect(fitScale({ width: 4000, height: 3000 }, { width: 800, height: 500 })).toBeCloseTo(
      476 / 3000,
      6,
    );
    expect(fitPercent({ width: 4000, height: 3000 }, { width: 800, height: 500 })).toBe(16);
    // A huge image may fit below the manual 25% floor; the display never hits 0%.
    expect(fitPercent({ width: 100, height: 100 }, { width: 30, height: 30 })).toBe(6);
  });

  it('falls back to 100% when the natural or stage size is not known yet', () => {
    expect(fitScale(null, STAGE)).toBe(1);
    expect(fitPercent(null, STAGE)).toBe(100);
    expect(fitScale(NATURAL, { width: 0, height: 0 })).toBe(1);
    expect(fitPercent(NATURAL, { width: 0, height: 600 })).toBe(100);
    expect(fitScale({ width: 0, height: 800 }, STAGE)).toBe(1);
    expect(fitPercent({ width: 1200, height: 0 }, STAGE)).toBe(100);
    expect(fitScale(NATURAL, { width: 20, height: 20 })).toBe(1); // inset larger than stage
    expect(fitPercent(NATURAL, { width: 20, height: 20 })).toBe(100);
  });

  it('resolves effective scale and percent for Fit vs custom states', () => {
    expect(imageZoomScale(initialImageZoom(), NATURAL, STAGE)).toBeCloseTo(0.72, 6);
    expect(imageZoomPercent(initialImageZoom(), NATURAL, STAGE)).toBe(72);
    const custom = { mode: 'custom' as const, percent: 200, pan: { x: 0, y: 0 } };
    expect(imageZoomScale(custom, NATURAL, STAGE)).toBe(2);
    expect(imageZoomPercent(custom, NATURAL, STAGE)).toBe(200);
    // Out-of-range stored percents are clamped on the way out.
    expect(imageZoomPercent({ ...custom, percent: 9999 }, NATURAL, STAGE)).toBe(400);
    expect(imageZoomScale({ ...custom, percent: 5 }, NATURAL, STAGE)).toBe(0.25);
    // Fit ignores the stored manual percent.
    expect(imageZoomPercent({ mode: 'fit', percent: 300, pan: { x: 9, y: 9 } }, NATURAL, STAGE)).toBe(
      72,
    );
  });

  it('computes rendered pixel dimensions and guards invalid input', () => {
    expect(scaledImageSize(NATURAL, 0.5)).toEqual({ width: 600, height: 400 });
    expect(scaledImageSize(NATURAL, 2)).toEqual({ width: 2400, height: 1600 });
    expect(scaledImageSize(null, 2)).toEqual({ width: 0, height: 0 });
    expect(scaledImageSize(NATURAL, Number.NaN)).toEqual({ width: 0, height: 0 });
    expect(scaledImageSize(NATURAL, 0)).toEqual({ width: 0, height: 0 });
  });
});

describe('T113 pan bounds + clamping', () => {
  it('allows panning by half the overflow on each axis', () => {
    expect(imagePanBounds({ width: 2400, height: 1600 }, STAGE)).toEqual({ maxX: 700, maxY: 500 });
    expect(imagePanBounds({ width: 1200, height: 800 }, STAGE)).toEqual({ maxX: 100, maxY: 100 });
    expect(imagePanBounds({ width: 800, height: 400 }, STAGE)).toEqual({ maxX: 0, maxY: 0 });
    expect(imagePanBounds({ width: 600, height: 1200 }, STAGE)).toEqual({ maxX: 0, maxY: 300 });
    expect(imagePanBounds({ width: 0, height: 0 }, { width: 0, height: 0 })).toEqual({
      maxX: 0,
      maxY: 0,
    });
    expect(imagePanBounds({ width: Number.NaN, height: 900 }, STAGE)).toEqual({
      maxX: 0,
      maxY: 150,
    });
  });

  it('clamps a pan offset to the bounds and normalizes junk', () => {
    expect(clampImagePan({ x: 900, y: -500 }, { width: 2400, height: 1600 }, STAGE)).toEqual({
      x: 700,
      y: -500,
    });
    expect(clampImagePan({ x: -5000, y: 5000 }, { width: 2400, height: 1600 }, STAGE)).toEqual({
      x: -700,
      y: 500,
    });
    // Image fits: any pan snaps back to the centre.
    expect(clampImagePan({ x: 40, y: -40 }, { width: 800, height: 400 }, STAGE)).toEqual({
      x: 0,
      y: 0,
    });
    expect(clampImagePan({ x: Number.NaN, y: 12 }, { width: 2400, height: 1600 }, STAGE)).toEqual({
      x: 0,
      y: 12,
    });
  });

  it('pans by a delta and clamps at the edge', () => {
    const scaled = { width: 2400, height: 1600 };
    expect(panImageBy({ x: 0, y: 0 }, 100, 50, scaled, STAGE)).toEqual({ x: 100, y: 50 });
    expect(panImageBy({ x: 690, y: 490 }, 100, 100, scaled, STAGE)).toEqual({ x: 700, y: 500 });
    expect(panImageBy({ x: -690, y: -490 }, -100, -100, scaled, STAGE)).toEqual({
      x: -700,
      y: -500,
    });
    // No overflow → delta is dropped.
    expect(panImageBy({ x: 0, y: 0 }, 40, 40, { width: 800, height: 400 }, STAGE)).toEqual({
      x: 0,
      y: 0,
    });
  });

  it('maps arrow keys to scroll-like panning (right reveals the right side)', () => {
    const scaled = { width: 2400, height: 1600 };
    expect(panImageByArrow({ x: 0, y: 0 }, 'left', scaled, STAGE)).toEqual({
      x: IMAGE_PAN_STEP,
      y: 0,
    });
    expect(panImageByArrow({ x: 0, y: 0 }, 'right', scaled, STAGE)).toEqual({
      x: -IMAGE_PAN_STEP,
      y: 0,
    });
    expect(panImageByArrow({ x: 0, y: 0 }, 'up', scaled, STAGE)).toEqual({
      x: 0,
      y: IMAGE_PAN_STEP,
    });
    expect(panImageByArrow({ x: 0, y: 0 }, 'down', scaled, STAGE)).toEqual({
      x: 0,
      y: -IMAGE_PAN_STEP,
    });
    // Clamped at the edges, never past the bounds.
    expect(panImageByArrow({ x: -690, y: 0 }, 'right', scaled, STAGE)).toEqual({ x: -700, y: 0 });
    expect(panImageByArrow({ x: 690, y: 0 }, 'left', scaled, STAGE)).toEqual({ x: 700, y: 0 });
    expect(panImageByArrow({ x: 0, y: -490 }, 'down', scaled, STAGE)).toEqual({ x: 0, y: -500 });
    // Custom step size.
    expect(panImageByArrow({ x: 0, y: 0 }, 'right', scaled, STAGE, 12)).toEqual({ x: -12, y: 0 });
    // Fits the stage: arrows do nothing.
    expect(panImageByArrow({ x: 0, y: 0 }, 'left', { width: 800, height: 400 }, STAGE)).toEqual({
      x: 0,
      y: 0,
    });
  });
});

describe('T113 zoom steps + zoom-around-point', () => {
  it('steps through curated percentages and stays put at the ends', () => {
    expect(stepZoomPercent(100, 1)).toBe(125);
    expect(stepZoomPercent(100, -1)).toBe(75);
    expect(stepZoomPercent(125, 1)).toBe(150);
    expect(stepZoomPercent(150, 1)).toBe(200);
    expect(stepZoomPercent(200, 1)).toBe(300);
    expect(stepZoomPercent(300, 1)).toBe(400);
    expect(stepZoomPercent(300, -1)).toBe(200);
    expect(stepZoomPercent(50, -1)).toBe(25);
    expect(stepZoomPercent(25, -1)).toBe(25);
    expect(stepZoomPercent(400, 1)).toBe(400);
    // From an off-step Fit percentage: jump to the neighbouring step.
    expect(stepZoomPercent(72, 1)).toBe(75);
    expect(stepZoomPercent(72, -1)).toBe(50);
    expect(stepZoomPercent(37, 1)).toBe(50);
    expect(stepZoomPercent(37, -1)).toBe(25);
    expect(stepZoomPercent(99, 1)).toBe(100);
    expect(stepZoomPercent(101, -1)).toBe(100);
    // Fit below the manual floor: zoom-in goes to 25%, zoom-out stays put
    // (never zooms IN when the user asked to zoom out).
    expect(stepZoomPercent(6, 1)).toBe(25);
    expect(stepZoomPercent(6, -1)).toBe(6);
    expect(stepZoomPercent(24, 1)).toBe(25);
    expect(stepZoomPercent(24, -1)).toBe(24);
  });

  it('reports whether a step would change the percentage', () => {
    expect(canZoomIn(100)).toBe(true);
    expect(canZoomIn(300)).toBe(true);
    expect(canZoomIn(400)).toBe(false);
    expect(canZoomOut(100)).toBe(true);
    expect(canZoomOut(50)).toBe(true);
    expect(canZoomOut(25)).toBe(false);
    expect(canZoomIn(6)).toBe(true);
    expect(canZoomOut(6)).toBe(false);
    expect(canZoomIn(Number.NaN)).toBe(false);
    expect(canZoomOut(Number.NaN)).toBe(false);
  });

  it('keeps the image point under the cursor fixed while zooming', () => {
    // Old scale 1, pan 0; cursor 100px right of centre; zoom to 2×.
    // The point 100px from the image centre must stay at +100 → pan -100.
    expect(zoomPanAtPoint({ x: 0, y: 0 }, { x: 100, y: 0 }, 1, 2)).toEqual({ x: -100, y: 0 });
    // General formula check: with pan (20,-10), cursor (-50,30), 0.5 → 1.
    // Image point under the cursor: ((-50-20)/0.5, (30+10)/0.5) = (-140, 80).
    // New pan = cursor - point * newScale = (-50+140, 30-80) = (90, -50).
    expect(zoomPanAtPoint({ x: 20, y: -10 }, { x: -50, y: 30 }, 0.5, 1)).toEqual({ x: 90, y: -50 });
    // Zoom out around the centre leaves a centred image centred.
    expect(zoomPanAtPoint({ x: 0, y: 0 }, { x: 0, y: 0 }, 2, 1)).toEqual({ x: 0, y: 0 });
    // Junk scales fall back to ratio 1 (pan unchanged).
    expect(zoomPanAtPoint({ x: 10, y: 20 }, { x: 5, y: 5 }, 0, 2)).toEqual({ x: 10, y: 20 });
  });

  it('zooms to a step from Fit with the pan centred reset', () => {
    const next = zoomImageToPercent(initialImageZoom(), 100, NATURAL, STAGE, null);
    expect(next).toEqual({ mode: 'custom', percent: 100, pan: { x: 0, y: 0 } });
    const to200 = zoomImageToPercent(initialImageZoom(), 200, NATURAL, STAGE, null);
    expect(to200.mode).toBe('custom');
    expect(to200.percent).toBe(200);
    expect(to200.pan).toEqual({ x: 0, y: 0 });
  });

  it('zooms around a cursor anchor and clamps the resulting pan', () => {
    const current = { mode: 'custom' as const, percent: 100, pan: { x: 0, y: 0 } };
    const next = zoomImageToPercent(current, 200, NATURAL, STAGE, { x: 100, y: 50 });
    // At 100% the 1200×800 image overflows by (100, 100); at 200% by (700, 500).
    expect(next).toEqual({ mode: 'custom', percent: 200, pan: { x: -100, y: -50 } });
    // Cursor far outside the stage: the raw pan is clamped to the bounds.
    const clamped = zoomImageToPercent(current, 200, NATURAL, STAGE, { x: 5000, y: 5000 });
    expect(clamped.pan).toEqual({ x: -700, y: -500 });
    // Target percent is clamped to 25–400.
    expect(zoomImageToPercent(current, 9000, NATURAL, STAGE, null).percent).toBe(400);
    expect(zoomImageToPercent(current, 1, NATURAL, STAGE, null).percent).toBe(25);
  });

  it('keeps the centre anchored when zooming with buttons (pan scales, then clamps)', () => {
    const current = { mode: 'custom' as const, percent: 200, pan: { x: 100, y: 40 } };
    // 200% → 100%: pan halves (50,20); bounds at 100% are (100,100) → kept.
    const out = zoomImageToPercent(current, 100, NATURAL, STAGE, null);
    expect(out).toEqual({ mode: 'custom', percent: 100, pan: { x: 50, y: 20 } });
    // 200% → 25%: pan shrinks to (12.5, 5) then clamps to 0 because the image fits.
    const far = zoomImageToPercent(current, 25, NATURAL, STAGE, null);
    expect(far.mode).toBe('custom');
    expect(far.percent).toBe(25);
    expect(far.pan).toEqual({ x: 0, y: 0 });
    // A panned state whose raw pan is out of bounds is normalized first.
    const wide = { mode: 'custom' as const, percent: 400, pan: { x: 9999, y: -9999 } };
    const inBounds = zoomImageToPercent(wide, 400, NATURAL, STAGE, null);
    // At 400% the 4800×3200 image overflows by (3800, 2600), so ±(1900, 1300).
    expect(inBounds.pan).toEqual({ x: 1900, y: -1300 });
    // No natural dimensions: falls back to scale 1, pan clamped to 0.
    const unknown = zoomImageToPercent(initialImageZoom(), 200, null, STAGE, { x: 40, y: 40 });
    expect(unknown).toEqual({ mode: 'custom', percent: 200, pan: { x: 0, y: 0 } });
  });
});

describe('T113 wheel + keyboard maps', () => {
  it('treats Ctrl/⌘ + wheel as zoom in/out and ignores empty deltas', () => {
    expect(imageWheelIntent({ ctrlKey: true, deltaY: -100 }, false)).toEqual({
      kind: 'zoom',
      direction: 1,
    });
    expect(imageWheelIntent({ metaKey: true, deltaY: 100 }, false)).toEqual({
      kind: 'zoom',
      direction: -1,
    });
    expect(imageWheelIntent({ metaKey: true, deltaY: 1 }, false)).toEqual({
      kind: 'zoom',
      direction: -1,
    });
    expect(imageWheelIntent({ ctrlKey: true, deltaY: 0 }, true)).toEqual({ kind: 'none' });
    // Ctrl/⌘ wins even when the image can pan and a horizontal delta exists.
    expect(imageWheelIntent({ ctrlKey: true, deltaX: 30, deltaY: 0 }, true)).toEqual({
      kind: 'none',
    });
  });

  it('pans on a plain wheel only while the image overflows the stage', () => {
    expect(imageWheelIntent({ deltaX: 12, deltaY: 40 }, true)).toEqual({
      kind: 'pan',
      dx: 12,
      dy: 40,
    });
    expect(imageWheelIntent({ deltaY: 40, shiftKey: true }, true)).toEqual({
      kind: 'pan',
      dx: 40,
      dy: 0,
    });
    expect(imageWheelIntent({ deltaY: 40 }, false)).toEqual({ kind: 'none' });
    expect(imageWheelIntent({ deltaY: 40, altKey: true }, true)).toEqual({ kind: 'none' });
    expect(imageWheelIntent({ deltaY: 0 }, true)).toEqual({ kind: 'none' });
    expect(imageWheelIntent({}, true)).toEqual({ kind: 'none' });
  });

  it('accumulates trackpad pinch deltas into single curated zoom steps', () => {
    const accumulator = { value: 0 };
    expect(accumulateImageWheelZoom(accumulator, -10)).toBe(0);
    expect(accumulator.value).toBe(-10);
    expect(accumulateImageWheelZoom(accumulator, -30)).toBe(1);
    expect(accumulator.value).toBe(0);
    expect(accumulateImageWheelZoom(accumulator, 50)).toBe(-1);
    expect(accumulator.value).toBe(0);
    // Opposite signs cancel before reaching the threshold.
    expect(accumulateImageWheelZoom(accumulator, 30)).toBe(0);
    expect(accumulateImageWheelZoom(accumulator, -20)).toBe(0);
    expect(accumulator.value).toBe(10);
    // A single mouse-wheel notch (-100) fires immediately; junk is ignored.
    expect(accumulateImageWheelZoom({ value: 0 }, -100)).toBe(1);
    expect(accumulateImageWheelZoom({ value: 0 }, 100)).toBe(-1);
    expect(accumulateImageWheelZoom({ value: 0 }, Number.NaN)).toBe(0);
    expect(accumulateImageWheelZoom({ value: 0 }, 0)).toBe(0);
    const custom = { value: 0 };
    expect(accumulateImageWheelZoom(custom, -12, 10)).toBe(1);
    expect(accumulateImageWheelZoom({ value: 0 }, 39)).toBe(0);
    expect(accumulateImageWheelZoom({ value: 0 }, 40)).toBe(-1);
  });

  it('maps bare + − 0 1 and arrows, and never steals modifier chords', () => {
    expect(imageViewerKeyAction({ key: '+' })).toBe('zoom-in');
    expect(imageViewerKeyAction({ key: '=' })).toBe('zoom-in');
    expect(imageViewerKeyAction({ key: '-' })).toBe('zoom-out');
    expect(imageViewerKeyAction({ key: '_' })).toBe('zoom-out');
    expect(imageViewerKeyAction({ key: '0' })).toBe('fit');
    expect(imageViewerKeyAction({ key: '1' })).toBe('actual');
    expect(imageViewerKeyAction({ key: 'ArrowLeft' })).toBe('pan-left');
    expect(imageViewerKeyAction({ key: 'ArrowRight' })).toBe('pan-right');
    expect(imageViewerKeyAction({ key: 'ArrowUp' })).toBe('pan-up');
    expect(imageViewerKeyAction({ key: 'ArrowDown' })).toBe('pan-down');
    // Modifier chords belong to the app/WebView (interface zoom, tabs, …).
    expect(imageViewerKeyAction({ key: '+', metaKey: true })).toBeNull();
    expect(imageViewerKeyAction({ key: '=', ctrlKey: true })).toBeNull();
    expect(imageViewerKeyAction({ key: '-', ctrlKey: true })).toBeNull();
    expect(imageViewerKeyAction({ key: '0', metaKey: true })).toBeNull();
    expect(imageViewerKeyAction({ key: '1', ctrlKey: true })).toBeNull();
    expect(imageViewerKeyAction({ key: 'ArrowRight', altKey: true })).toBeNull();
    expect(imageViewerKeyAction({ key: '+', altKey: true })).toBeNull();
    // Unrelated keys pass through untouched.
    for (const key of ['Escape', 'Tab', 'Enter', ' ', '2', 'a', 'f', 'F11']) {
      expect(imageViewerKeyAction({ key })).toBeNull();
    }
  });
});
