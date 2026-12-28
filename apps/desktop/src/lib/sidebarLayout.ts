import { historyKey } from './historyNamespace';

// T71: resizable sidebar geometry + persisted width.
//
// The sidebar used to be a fixed 208px template column. This module keeps the
// pure geometry/storage rules (clamp to min/max AND to the current window so a
// narrow 940×640 window never squeezes the workbench out of existence),
// keyboard resizing, and a small defensive localStorage codec:
//
//   * stored shape: `{ "version": 1, "width": 300 }` under
//     `truongcode.ui.sidebarWidth.v1`;
//   * a bare number / numeric string (early builds) still parses;
//   * non-finite / garbage values fall back to the 208px default, out-of-range
//     values clamp to [180, 420], and a missing/corrupt/blocked storage never
//     breaks the shell.
//
// No React/DOM/Tauri here so the rules are unit-testable in isolation; the
// Sidebar component owns pointer capture, rAF/CSS-variable application and the
// separator ARIA state.

/** localStorage key for the persisted sidebar width. */
export const SIDEBAR_WIDTH_STORAGE_KEY = historyKey('truongcode.ui.sidebarWidth.v1');
/** Template default width (TruongTemplate Codex Dark 208px sidebar). */
export const SIDEBAR_DEFAULT_WIDTH = 208;
/** Narrowest usable rail (labels truncate, rows/actions still fit). */
export const SIDEBAR_MIN_WIDTH = 180;
/** Widest sidebar before the workbench feels secondary. */
export const SIDEBAR_MAX_WIDTH = 420;
/** Workbench width the window clamp always tries to preserve. */
export const SIDEBAR_MIN_WORKBENCH_WIDTH = 320;
/** ArrowLeft/ArrowRight resize step. */
export const SIDEBAR_RESIZE_STEP = 16;
/** Shift+Arrow resize step. */
export const SIDEBAR_RESIZE_LARGE_STEP = 48;

const SCHEMA_VERSION = 1;

export interface SidebarWidthStorage {
  getItem: (key: string) => string | null;
  setItem: (key: string, value: string) => void;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function defaultStorage(): SidebarWidthStorage | null {
  try {
    if (typeof window === 'undefined' || window.localStorage === undefined) return null;
    return window.localStorage;
  } catch {
    return null;
  }
}

/**
 * Largest width the sidebar may take in a window of `viewportWidth` pixels:
 * the 420px design cap, further clamped so at least
 * [`SIDEBAR_MIN_WORKBENCH_WIDTH`] pixels remain for the workbench. Never
 * returns less than [`SIDEBAR_MIN_WIDTH`] (extreme tiny windows keep the rail
 * usable; the shell may then scroll horizontally, which is preferable to a
 * zero-width sidebar).
 */
export function maxSidebarWidthForViewport(viewportWidth: number): number {
  const viewport =
    typeof viewportWidth === 'number' && Number.isFinite(viewportWidth) && viewportWidth > 0
      ? Math.floor(viewportWidth)
      : 0;
  if (viewport <= 0) return SIDEBAR_MAX_WIDTH;
  const fits = viewport - SIDEBAR_MIN_WORKBENCH_WIDTH;
  return Math.max(SIDEBAR_MIN_WIDTH, Math.min(SIDEBAR_MAX_WIDTH, fits));
}

/**
 * Clamp an arbitrary width to the persisted range and (optionally) the current
 * window. Invalid input falls back to the default (itself clamped). Returns an
 * integer pixel value.
 */
export function clampSidebarWidth(width: unknown, viewportWidth?: number): number {
  const max =
    viewportWidth === undefined ? SIDEBAR_MAX_WIDTH : maxSidebarWidthForViewport(viewportWidth);
  const numeric =
    typeof width === 'number'
      ? width
      : typeof width === 'string' && width.trim().length > 0
        ? Number(width)
        : Number.NaN;
  if (!Number.isFinite(numeric)) {
    return Math.min(Math.max(SIDEBAR_DEFAULT_WIDTH, SIDEBAR_MIN_WIDTH), max);
  }
  const rounded = Math.round(numeric);
  return Math.min(Math.max(rounded, SIDEBAR_MIN_WIDTH), max);
}

/**
 * Validate arbitrary parsed JSON / legacy raw values into a stored width in
 * the absolute [min, max] range (viewport clamping happens at apply time so a
 * temporarily narrow window never overwrites the user's preferred width).
 * Accepts the versioned object, a bare finite number and a numeric string.
 * Returns `null` when the value is absent/invalid.
 */
export function parseSidebarWidth(raw: unknown): number | null {
  let value: unknown = raw;
  if (isRecord(raw)) {
    if (raw.version !== SCHEMA_VERSION) return null;
    value = raw.width;
  } else if (typeof raw === 'string') {
    if (raw.trim().length === 0) return null;
    value = Number(raw);
  }
  if (typeof value !== 'number' || !Number.isFinite(value)) return null;
  return Math.min(Math.max(Math.round(value), SIDEBAR_MIN_WIDTH), SIDEBAR_MAX_WIDTH);
}

/**
 * Load the persisted width, validated and clamped for `viewportWidth` when
 * given. Missing/corrupt/blocked storage yields the default width.
 */
export function loadSidebarWidth(
  storage: SidebarWidthStorage | null = defaultStorage(),
  viewportWidth?: number,
): number {
  const fallback = clampSidebarWidth(SIDEBAR_DEFAULT_WIDTH, viewportWidth);
  if (storage === null) return fallback;
  try {
    const raw = storage.getItem(SIDEBAR_WIDTH_STORAGE_KEY);
    if (raw === null || raw.trim().length === 0) return fallback;
    const parsed = parseSidebarWidth(JSON.parse(raw) as unknown);
    return clampSidebarWidth(parsed ?? SIDEBAR_DEFAULT_WIDTH, viewportWidth);
  } catch {
    return fallback;
  }
}

/** Persist the user's preferred width (absolute clamp; viewport-independent). */
export function saveSidebarWidth(
  width: number,
  storage: SidebarWidthStorage | null = defaultStorage(),
): boolean {
  if (storage === null) return false;
  try {
    storage.setItem(
      SIDEBAR_WIDTH_STORAGE_KEY,
      JSON.stringify({ version: SCHEMA_VERSION, width: clampSidebarWidth(width) }),
    );
    return true;
  } catch {
    return false;
  }
}

/**
 * Next width for a separator keydown. `ArrowLeft`/`ArrowRight` step by 16px
 * (48px with Shift), `Home` jumps to the minimum, `End` to the viewport-clamped
 * maximum. Any other key returns `null` so the caller leaves the event alone.
 */
export function sidebarWidthForKey(
  current: number,
  key: string,
  options: { shiftKey?: boolean; viewportWidth?: number } = {},
): number | null {
  const viewportWidth = options.viewportWidth;
  const step = options.shiftKey === true ? SIDEBAR_RESIZE_LARGE_STEP : SIDEBAR_RESIZE_STEP;
  const base = clampSidebarWidth(current, viewportWidth);
  switch (key) {
    case 'ArrowLeft':
      return clampSidebarWidth(base - step, viewportWidth);
    case 'ArrowRight':
      return clampSidebarWidth(base + step, viewportWidth);
    case 'Home':
      return clampSidebarWidth(SIDEBAR_MIN_WIDTH, viewportWidth);
    case 'End':
      return clampSidebarWidth(SIDEBAR_MAX_WIDTH, viewportWidth);
    default:
      return null;
  }
}
