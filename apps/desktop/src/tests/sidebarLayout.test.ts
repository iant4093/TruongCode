// T71 pure sidebar width rules: clamp to min/max AND viewport, persisted
// versioned storage (with legacy numeric strings), reset fallback and the
// keyboard separator step table.
import { describe, expect, it } from 'vitest';
import {
  SIDEBAR_DEFAULT_WIDTH,
  SIDEBAR_MAX_WIDTH,
  SIDEBAR_MIN_WIDTH,
  SIDEBAR_MIN_WORKBENCH_WIDTH,
  SIDEBAR_RESIZE_LARGE_STEP,
  SIDEBAR_RESIZE_STEP,
  SIDEBAR_WIDTH_STORAGE_KEY,
  clampSidebarWidth,
  loadSidebarWidth,
  maxSidebarWidthForViewport,
  parseSidebarWidth,
  saveSidebarWidth,
  sidebarWidthForKey,
  type SidebarWidthStorage,
} from '../lib/sidebarLayout';

function storage(initial: Record<string, string> = {}): SidebarWidthStorage & {
  data: Record<string, string>;
} {
  const data = { ...initial };
  return {
    data,
    getItem: (key) => (key in data ? (data[key] ?? null) : null),
    setItem: (key, value) => {
      data[key] = value;
    },
  };
}

describe('sidebar width bounds', () => {
  it('defaults to the 208px template width; min 180 and max 420', () => {
    expect(SIDEBAR_DEFAULT_WIDTH).toBe(208);
    expect(SIDEBAR_MIN_WIDTH).toBe(180);
    expect(SIDEBAR_MAX_WIDTH).toBe(420);
  });

  it('clamps arbitrary values to [180, 420] and falls back on garbage', () => {
    expect(clampSidebarWidth(300)).toBe(300);
    expect(clampSidebarWidth(100)).toBe(180);
    expect(clampSidebarWidth(999)).toBe(420);
    expect(clampSidebarWidth(300.6)).toBe(301);
    expect(clampSidebarWidth(Number.NaN)).toBe(208);
    expect(clampSidebarWidth(undefined)).toBe(208);
    expect(clampSidebarWidth('nope')).toBe(208);
    expect(clampSidebarWidth('260')).toBe(260);
  });

  it('clamps to the window so a workbench column always remains at 940×640', () => {
    expect(maxSidebarWidthForViewport(940)).toBe(420);
    expect(maxSidebarWidthForViewport(1440)).toBe(420);
    // 600px window: 600 - 320 = 280 is the largest usable sidebar.
    expect(maxSidebarWidthForViewport(600)).toBe(280);
    expect(clampSidebarWidth(400, 600)).toBe(280);
    // Extreme tiny widths never go below the 180px minimum.
    expect(maxSidebarWidthForViewport(320)).toBe(SIDEBAR_MIN_WIDTH);
    expect(clampSidebarWidth(208, 320)).toBe(180);
    expect(clampSidebarWidth(400, 320)).toBe(180);
    // Unknown viewport → the absolute design cap.
    expect(maxSidebarWidthForViewport(0)).toBe(SIDEBAR_MAX_WIDTH);
    expect(SIDEBAR_MIN_WORKBENCH_WIDTH).toBe(320);
  });
});

describe('sidebar width persistence (truongcode.ui.sidebarWidth.v1)', () => {
  it('parses the versioned object, bare numbers and numeric strings', () => {
    expect(parseSidebarWidth({ version: 1, width: 300 })).toBe(300);
    expect(parseSidebarWidth({ version: 1, width: 50 })).toBe(180);
    expect(parseSidebarWidth({ version: 1, width: 999 })).toBe(420);
    expect(parseSidebarWidth(260)).toBe(260);
    expect(parseSidebarWidth('260')).toBe(260);
    expect(parseSidebarWidth({ version: 2, width: 300 })).toBeNull();
    expect(parseSidebarWidth({ version: 1, width: 'wide' })).toBeNull();
    expect(parseSidebarWidth(null)).toBeNull();
    expect(parseSidebarWidth('')).toBeNull();
    expect(parseSidebarWidth('abc')).toBeNull();
    expect(parseSidebarWidth(Number.POSITIVE_INFINITY)).toBeNull();
  });

  it('loads defaults on missing/corrupt storage and restores a stored width', () => {
    expect(loadSidebarWidth(null)).toBe(208);
    expect(loadSidebarWidth(storage())).toBe(208);
    expect(loadSidebarWidth(storage({ [SIDEBAR_WIDTH_STORAGE_KEY]: '{not json' }))).toBe(208);
    expect(loadSidebarWidth(storage({ [SIDEBAR_WIDTH_STORAGE_KEY]: '"garbage"' }))).toBe(208);
    expect(
      loadSidebarWidth(storage({ [SIDEBAR_WIDTH_STORAGE_KEY]: JSON.stringify({ version: 1, width: 296 }) })),
    ).toBe(296);
    // Legacy bare numeric string still restores.
    expect(loadSidebarWidth(storage({ [SIDEBAR_WIDTH_STORAGE_KEY]: '310' }))).toBe(310);
    // Viewport clamp is applied on load.
    expect(
      loadSidebarWidth(storage({ [SIDEBAR_WIDTH_STORAGE_KEY]: '400' }), 600),
    ).toBe(280);
  });

  it('saves a versioned, clamped object and never throws on blocked storage', () => {
    const store = storage();
    expect(saveSidebarWidth(333, store)).toBe(true);
    expect(JSON.parse(store.data[SIDEBAR_WIDTH_STORAGE_KEY] ?? '{}')).toEqual({
      version: 1,
      width: 333,
    });
    expect(saveSidebarWidth(9999, store)).toBe(true);
    expect(JSON.parse(store.data[SIDEBAR_WIDTH_STORAGE_KEY] ?? '{}')).toEqual({
      version: 1,
      width: 420,
    });
    const throwing: SidebarWidthStorage = {
      getItem: () => {
        throw new Error('blocked');
      },
      setItem: () => {
        throw new Error('blocked');
      },
    };
    expect(loadSidebarWidth(throwing)).toBe(208);
    expect(saveSidebarWidth(300, throwing)).toBe(false);
  });

  it('round-trips a stored width through load', () => {
    const store = storage();
    saveSidebarWidth(274, store);
    expect(loadSidebarWidth(store)).toBe(274);
  });
});

describe('sidebarWidthForKey (separator keyboard resize)', () => {
  it('steps 16px with arrows and 48px with Shift, clamping at both ends', () => {
    expect(sidebarWidthForKey(208, 'ArrowRight')).toBe(208 + SIDEBAR_RESIZE_STEP);
    expect(sidebarWidthForKey(208, 'ArrowLeft')).toBe(208 - SIDEBAR_RESIZE_STEP);
    expect(sidebarWidthForKey(208, 'ArrowRight', { shiftKey: true })).toBe(
      208 + SIDEBAR_RESIZE_LARGE_STEP,
    );
    expect(sidebarWidthForKey(190, 'ArrowLeft')).toBe(180);
    expect(sidebarWidthForKey(410, 'ArrowRight')).toBe(420);
    // Viewport clamp (700px window → 380px max) caps the arrow step.
    expect(sidebarWidthForKey(300, 'ArrowRight', { viewportWidth: 700 })).toBe(316);
    expect(sidebarWidthForKey(380, 'ArrowRight', { viewportWidth: 700 })).toBe(380);
    expect(sidebarWidthForKey(300, 'ArrowRight', { viewportWidth: 600 })).toBe(280);
  });

  it('Home/End jump to the min/max; unrelated keys are ignored', () => {
    expect(sidebarWidthForKey(300, 'Home')).toBe(180);
    expect(sidebarWidthForKey(300, 'End')).toBe(420);
    expect(sidebarWidthForKey(300, 'End', { viewportWidth: 600 })).toBe(280);
    expect(sidebarWidthForKey(300, 'Enter')).toBeNull();
    expect(sidebarWidthForKey(300, 'Tab')).toBeNull();
    expect(sidebarWidthForKey(300, 'ArrowUp')).toBeNull();
  });
});
