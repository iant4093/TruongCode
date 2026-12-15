// Typed, validated UI preferences persisted in localStorage (T9).
//
// These are presentation-only settings that must apply immediately and survive
// restarts: Show agent (compact composer agent dropdown), spellcheck,
// auto-accept permissions, colour scheme (Dark/System — both resolve to Dark in
// this build), UI zoom (90–120%), reduce motion (System/On/Off) and the set of
// models hidden from the model picker. The backend config/permissions remain the
// source of truth for everything security- or model-related; nothing here is
// read by the Rust host.
//
// Storage is defensive: a missing/corrupt/partial value falls back to defaults
// field by field, and a failing storage backend (private mode, quota) never
// breaks the app.

import type { ModelDto } from '../contract';

export type ColorSchemePref = 'dark' | 'system';
export type ReduceMotionPref = 'system' | 'on' | 'off';
export type ZoomPercent = 90 | 100 | 110 | 120;

export interface UiPreferences {
  /** Show the compact Build/Plan agent dropdown in the composer (OpenCode default OFF). */
  showAgent: boolean;
  /** Enable browser spellcheck on the composer textarea (default ON). */
  spellcheck: boolean;
  /** Auto-answer incoming permission prompts with allow-once (default OFF). Global Deny rules stay absolute. */
  autoAcceptPermissions: boolean;
  /** Dark (default) or System (currently resolves to Dark; no light theme in this build). */
  colorScheme: ColorSchemePref;
  /** Whole-UI zoom percentage. */
  zoom: ZoomPercent;
  /** System follows prefers-reduced-motion; On disables animations app-wide; Off allows them. */
  reduceMotion: ReduceMotionPref;
  /** Model ids hidden from the composer model picker. */
  hiddenModels: string[];
}

export const PREFS_STORAGE_KEY = 'truongcode.ui.preferences.v1';

export const DEFAULT_PREFERENCES: UiPreferences = {
  showAgent: false,
  spellcheck: true,
  autoAcceptPermissions: false,
  colorScheme: 'dark',
  zoom: 100,
  reduceMotion: 'system',
  hiddenModels: [],
};

export const ZOOM_OPTIONS: ReadonlyArray<readonly [ZoomPercent, string]> = [
  [90, '90%'],
  [100, '100%'],
  [110, '110%'],
  [120, '120%'],
];

export const REDUCE_MOTION_OPTIONS: ReadonlyArray<readonly [ReduceMotionPref, string]> = [
  ['system', 'System'],
  ['on', 'On'],
  ['off', 'Off'],
];

export const COLOR_SCHEME_OPTIONS: ReadonlyArray<readonly [ColorSchemePref, string]> = [
  ['dark', 'Dark'],
  ['system', 'System'],
];

export const COLOR_SCHEME_NOTE =
  'System currently resolves to Dark — a light scheme is not available in this build.';

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function normalizeHiddenModels(value: unknown): string[] {
  if (!Array.isArray(value)) return [];
  const seen = new Set<string>();
  const result: string[] = [];
  for (const entry of value) {
    if (typeof entry !== 'string') continue;
    const id = entry.trim();
    if (id.length === 0 || seen.has(id)) continue;
    seen.add(id);
    result.push(id);
  }
  return result;
}

/**
 * Validate arbitrary parsed JSON into preferences, falling back per field.
 * Unknown keys are ignored; an unknown zoom becomes 100, unknown enum values
 * fall back to the defaults, and hiddenModels keeps only unique non-empty ids.
 */
export function parsePreferences(raw: unknown): UiPreferences {
  if (!isRecord(raw)) return { ...DEFAULT_PREFERENCES, hiddenModels: [] };
  const zoomOk = ZOOM_OPTIONS.some(([value]) => value === raw.zoom);
  return {
    showAgent: typeof raw.showAgent === 'boolean' ? raw.showAgent : DEFAULT_PREFERENCES.showAgent,
    spellcheck:
      typeof raw.spellcheck === 'boolean' ? raw.spellcheck : DEFAULT_PREFERENCES.spellcheck,
    autoAcceptPermissions:
      typeof raw.autoAcceptPermissions === 'boolean'
        ? raw.autoAcceptPermissions
        : DEFAULT_PREFERENCES.autoAcceptPermissions,
    colorScheme: raw.colorScheme === 'system' ? 'system' : 'dark',
    zoom: zoomOk ? (raw.zoom as ZoomPercent) : DEFAULT_PREFERENCES.zoom,
    reduceMotion:
      raw.reduceMotion === 'on' || raw.reduceMotion === 'off' || raw.reduceMotion === 'system'
        ? raw.reduceMotion
        : DEFAULT_PREFERENCES.reduceMotion,
    hiddenModels: normalizeHiddenModels(raw.hiddenModels),
  };
}

/** Minimal storage surface so tests and non-browser callers can inject one. */
export interface PreferenceStorage {
  getItem: (key: string) => string | null;
  setItem: (key: string, value: string) => void;
}

function defaultStorage(): PreferenceStorage | null {
  try {
    if (typeof window === 'undefined' || window.localStorage === undefined) return null;
    return window.localStorage;
  } catch {
    return null;
  }
}

/** Load validated preferences from localStorage (defaults on missing/corrupt/errors). */
export function loadPreferences(storage: PreferenceStorage | null = defaultStorage()): UiPreferences {
  if (storage === null) return { ...DEFAULT_PREFERENCES, hiddenModels: [] };
  try {
    const raw = storage.getItem(PREFS_STORAGE_KEY);
    if (raw === null || raw.trim().length === 0) return { ...DEFAULT_PREFERENCES, hiddenModels: [] };
    return parsePreferences(JSON.parse(raw) as unknown);
  } catch {
    return { ...DEFAULT_PREFERENCES, hiddenModels: [] };
  }
}

/** Persist preferences; returns false when storage is unavailable or throws. */
export function savePreferences(
  prefs: UiPreferences,
  storage: PreferenceStorage | null = defaultStorage(),
): boolean {
  if (storage === null) return false;
  try {
    storage.setItem(PREFS_STORAGE_KEY, JSON.stringify(prefs));
    return true;
  } catch {
    return false;
  }
}

/**
 * Apply the document-level preferences: `--ui-zoom` (consumed by #root CSS),
 * `data-reduce-motion` (System/On/Off), `data-color-scheme` (Dark/System) and
 * the matching `data-zoom`. Safe to call repeatedly and in non-browser tests.
 */
export function applyPreferencesToDocument(
  prefs: Pick<UiPreferences, 'zoom' | 'reduceMotion' | 'colorScheme'>,
  root: HTMLElement | null = typeof document === 'undefined' ? null : document.documentElement,
): void {
  if (root === null) return;
  const scale = prefs.zoom / 100;
  root.style.setProperty('--ui-zoom', String(scale));
  root.dataset.zoom = String(prefs.zoom);
  root.dataset.reduceMotion = prefs.reduceMotion;
  root.dataset.colorScheme = prefs.colorScheme;
}

/** True when `modelId` is hidden from the picker. */
export function isModelHidden(modelId: string, hidden: readonly string[]): boolean {
  return hidden.includes(modelId);
}

/** Models that should be offered in the composer model picker. */
export function filterVisibleModels<T extends Pick<ModelDto, 'id'>>(
  models: readonly T[],
  hidden: readonly string[],
): T[] {
  if (hidden.length === 0) return models.slice();
  return models.filter((model) => !hidden.includes(model.id));
}

/** Visible/total counts for the Models settings header. */
export function modelVisibilityCounts(
  models: readonly Pick<ModelDto, 'id'>[],
  hidden: readonly string[],
): { visible: number; hidden: number; total: number } {
  const hiddenKnown = models.reduce(
    (count, model) => count + (hidden.includes(model.id) ? 1 : 0),
    0,
  );
  return { visible: models.length - hiddenKnown, hidden: hiddenKnown, total: models.length };
}

/** Toggle one model's visibility; returns a new array, keeping unknown ids intact. */
export function toggleHiddenModel(hidden: readonly string[], modelId: string): string[] {
  return hidden.includes(modelId)
    ? hidden.filter((id) => id !== modelId)
    : [...hidden, modelId];
}

/** Description shown for the reduce-motion preference in Appearance. */
export function reduceMotionDescription(pref: ReduceMotionPref): string {
  switch (pref) {
    case 'on':
      return 'Animations and transitions are disabled across the whole app.';
    case 'off':
      return 'Animations and transitions are enabled, even if your system prefers reduced motion.';
    default:
      return 'Follows your system reduced-motion setting.';
  }
}
