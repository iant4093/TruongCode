// T109 — everyday terminal appearance preferences: font family, line height,
// cursor style and cursor blink. Pure validation/stack helpers shared by
// Settings → Preferences, the preference parser and TerminalPanel.
//
// Font families are a *curated* allowlist of ids mapped to safe CSS font stacks
// with generic mono fallbacks; no arbitrary font name or CSS is ever persisted
// or injected. `system` keeps the current default rendering: it resolves to the
// app's live `--font-mono` stack (Settings → code font), with the previous
// hard-coded default fallback when CSS is unavailable. None of these fonts are
// bundled — the stack uses installed fonts and falls back to system mono.
//
// Line height (1.0–1.6, default 1.2) and cursor style/blink (default bar +
// blink) preserve the exact values the terminal panel used before T109, so an
// older preference blob loads with the same appearance as before.

import { TERMINAL_FONT_SIZE_DEFAULT, clampTerminalFontSize } from './terminalSettings';
import {
  DEFAULT_TERMINAL_PALETTE,
  normalizeTerminalPalette,
  type TerminalPalettePreference,
} from './terminalPalette';

/** Curated terminal font family ids persisted in preferences. */
export type TerminalFontFamilyId =
  | 'system'
  | 'sf-mono'
  | 'menlo'
  | 'monaco'
  | 'jetbrains-mono'
  | 'fira-code';

/** Curated xterm cursor style values. */
export type TerminalCursorStyle = 'block' | 'bar' | 'underline';

/**
 * Selectable font families in display order. `system` is the default and
 * resolves to the current app mono stack (unchanged rendering).
 */
export const TERMINAL_FONT_FAMILY_OPTIONS: ReadonlyArray<
  readonly [TerminalFontFamilyId, string]
> = [
  ['system', 'System mono'],
  ['sf-mono', 'SF Mono'],
  ['menlo', 'Menlo'],
  ['monaco', 'Monaco'],
  ['jetbrains-mono', 'JetBrains Mono'],
  ['fira-code', 'Fira Code'],
];

/** Every curated font family id, in canonical display order. */
export const TERMINAL_FONT_FAMILY_IDS: readonly TerminalFontFamilyId[] =
  TERMINAL_FONT_FAMILY_OPTIONS.map(([id]) => id);

/** Default font family: the existing system mono stack. */
export const DEFAULT_TERMINAL_FONT_FAMILY: TerminalFontFamilyId = 'system';

/**
 * Static CSS stacks for every curated family. Each stack ends in a generic
 * `monospace` fallback; the named fonts are never bundled or downloaded.
 */
export const TERMINAL_FONT_STACKS: Record<TerminalFontFamilyId, string> = {
  system: 'ui-monospace, SFMono-Regular, Consolas, monospace',
  'sf-mono': "'SF Mono', Menlo, Monaco, Consolas, monospace",
  menlo: "Menlo, 'SF Mono', Monaco, Consolas, monospace",
  monaco: "Monaco, Menlo, 'SF Mono', Consolas, monospace",
  'jetbrains-mono': "'JetBrains Mono', 'SF Mono', Menlo, Consolas, monospace",
  'fira-code': "'Fira Code', 'SF Mono', Menlo, Consolas, monospace",
};

/** Helper under the font-family select (honest: installed fonts only). */
export const TERMINAL_FONT_FAMILY_NOTE =
  'Uses installed fonts; falls back to system mono.';

/** Line-height bounds, step, default (matches the previous xterm option) and options. */
export const TERMINAL_LINE_HEIGHT_MIN = 1.0;
export const TERMINAL_LINE_HEIGHT_MAX = 1.6;
export const TERMINAL_LINE_HEIGHT_STEP = 0.1;
export const TERMINAL_LINE_HEIGHT_DEFAULT = 1.2;
export const TERMINAL_LINE_HEIGHT_OPTIONS: readonly number[] = [
  1.0, 1.1, 1.2, 1.3, 1.4, 1.5, 1.6,
];

/** Helper under the line-height control. */
export const TERMINAL_LINE_HEIGHT_NOTE =
  'Spacing between terminal rows. Applies live to open terminals and new tabs.';

/** Cursor style options in display order; `bar` is the current default. */
export const TERMINAL_CURSOR_STYLE_OPTIONS: ReadonlyArray<
  readonly [TerminalCursorStyle, string]
> = [
  ['block', 'Block'],
  ['bar', 'Bar'],
  ['underline', 'Underline'],
];

/** Every curated cursor style, in canonical display order. */
export const TERMINAL_CURSOR_STYLE_IDS: readonly TerminalCursorStyle[] =
  TERMINAL_CURSOR_STYLE_OPTIONS.map(([id]) => id);

/** Default cursor style: `bar` (the value the terminal panel already used). */
export const DEFAULT_TERMINAL_CURSOR_STYLE: TerminalCursorStyle = 'bar';

/** Default cursor blink: on (the value the terminal panel already used). */
export const DEFAULT_TERMINAL_CURSOR_BLINK = true;

/** Helper under the cursor blink switch. */
export const TERMINAL_CURSOR_BLINK_NOTE =
  'Blink the cursor while the terminal is focused. Applies live to open terminals and new tabs.';

/** Helper under the cursor style control. */
export const TERMINAL_CURSOR_STYLE_NOTE =
  'Cursor shape in open terminals and new tabs.';

/** A complete, normalized terminal appearance (ids / clamped values). */
export interface TerminalAppearance {
  fontFamily: TerminalFontFamilyId;
  fontSize: number;
  lineHeight: number;
  cursorStyle: TerminalCursorStyle;
  cursorBlink: boolean;
}

/** Resolved xterm-facing appearance (font family resolved to a CSS stack). */
export interface ResolvedTerminalAppearance {
  fontFamily: string;
  fontSize: number;
  lineHeight: number;
  cursorStyle: TerminalCursorStyle;
  cursorBlink: boolean;
}

/** Loose preference-shaped input accepted by the normalizers/merge helper. */
export interface TerminalAppearancePreferences {
  terminalFontFamily?: unknown;
  terminalFontSize?: unknown;
  terminalLineHeight?: unknown;
  terminalCursorStyle?: unknown;
  terminalCursorBlink?: unknown;
  /** T114: curated terminal palette (`auto` follows the app scheme/preset). */
  terminalPalette?: unknown;
}

/** Defaults for every appearance field (current T96/T103 rendering). */
export const DEFAULT_TERMINAL_APPEARANCE: TerminalAppearance = {
  fontFamily: DEFAULT_TERMINAL_FONT_FAMILY,
  fontSize: TERMINAL_FONT_SIZE_DEFAULT,
  lineHeight: TERMINAL_LINE_HEIGHT_DEFAULT,
  cursorStyle: DEFAULT_TERMINAL_CURSOR_STYLE,
  cursorBlink: DEFAULT_TERMINAL_CURSOR_BLINK,
};

/**
 * Reset patch for the "Reset appearance" button: resets font family, line
 * height and cursor (T109) plus the T114 terminal palette. Shell (T96) and
 * font size are untouched.
 */
export interface TerminalAppearanceResetPatch {
  terminalFontFamily: TerminalFontFamilyId;
  terminalLineHeight: number;
  terminalCursorStyle: TerminalCursorStyle;
  terminalCursorBlink: boolean;
  terminalPalette: TerminalPalettePreference;
}

export const TERMINAL_APPEARANCE_RESET: TerminalAppearanceResetPatch = {
  terminalFontFamily: DEFAULT_TERMINAL_FONT_FAMILY,
  terminalLineHeight: TERMINAL_LINE_HEIGHT_DEFAULT,
  terminalCursorStyle: DEFAULT_TERMINAL_CURSOR_STYLE,
  terminalCursorBlink: DEFAULT_TERMINAL_CURSOR_BLINK,
  terminalPalette: DEFAULT_TERMINAL_PALETTE,
};

/** Copy shown next to the Reset appearance button. */
export const TERMINAL_APPEARANCE_RESET_NOTE =
  'Resets font family, line height, cursor and color palette; shell and font size stay as set.';

/** True for a curated font family id (anything else is rejected). */
export function isTerminalFontFamilyId(value: unknown): value is TerminalFontFamilyId {
  return (
    typeof value === 'string' &&
    (TERMINAL_FONT_FAMILY_IDS as readonly string[]).includes(value)
  );
}

/** Validate a persisted font family; unknown/missing/corrupt → `system`. */
export function normalizeTerminalFontFamily(value: unknown): TerminalFontFamilyId {
  return isTerminalFontFamilyId(value) ? value : DEFAULT_TERMINAL_FONT_FAMILY;
}

/** True for a curated cursor style value. */
export function isTerminalCursorStyle(value: unknown): value is TerminalCursorStyle {
  return (
    typeof value === 'string' &&
    (TERMINAL_CURSOR_STYLE_IDS as readonly string[]).includes(value)
  );
}

/** Validate a persisted cursor style; unknown/missing/corrupt → `bar`. */
export function normalizeTerminalCursorStyle(value: unknown): TerminalCursorStyle {
  return isTerminalCursorStyle(value) ? value : DEFAULT_TERMINAL_CURSOR_STYLE;
}

/** Validate a persisted blink toggle: only real booleans are accepted. */
export function normalizeTerminalCursorBlink(value: unknown): boolean {
  return typeof value === 'boolean' ? value : DEFAULT_TERMINAL_CURSOR_BLINK;
}

/**
 * Clamp a numeric line height to 1.0–1.6 and quantize to the 0.1 step. A
 * non-finite value falls back to the default (`1.2`). Every normalized value
 * is one of `TERMINAL_LINE_HEIGHT_OPTIONS`, so a select always has a match.
 */
export function clampTerminalLineHeight(value: number): number {
  if (!Number.isFinite(value)) return TERMINAL_LINE_HEIGHT_DEFAULT;
  const clamped = Math.min(
    TERMINAL_LINE_HEIGHT_MAX,
    Math.max(TERMINAL_LINE_HEIGHT_MIN, value),
  );
  return Math.round(clamped * 10) / 10;
}

/** Validate a persisted line height: numbers clamp/quantize, else → default. */
export function normalizeTerminalLineHeight(value: unknown): number {
  return typeof value === 'number'
    ? clampTerminalLineHeight(value)
    : TERMINAL_LINE_HEIGHT_DEFAULT;
}

/** Human label for a line-height value (`1.2`). */
export function terminalLineHeightLabel(value: number): string {
  return clampTerminalLineHeight(value).toFixed(1);
}

/** Human label for a cursor style (`Bar`). */
export function terminalCursorStyleLabel(style: TerminalCursorStyle): string {
  return (
    TERMINAL_CURSOR_STYLE_OPTIONS.find(([id]) => id === style)?.[1] ??
    TERMINAL_CURSOR_STYLE_OPTIONS[1][1]
  );
}

/** Human label for a curated font family id (`System mono`, `Menlo`, …). */
export function terminalFontFamilyLabel(id: TerminalFontFamilyId): string {
  return (
    TERMINAL_FONT_FAMILY_OPTIONS.find(([value]) => value === id)?.[1] ??
    TERMINAL_FONT_FAMILY_OPTIONS[0][1]
  );
}

/** Reject a CSS font-family value that could break out of a declaration. */
function isSafeSystemMono(value: string): boolean {
  return (
    value.length > 0 &&
    value.length <= 400 &&
    !/[;{}<>\\\u0000-\u001f\u007f]/.test(value)
  );
}

/**
 * Resolve a curated font family id to its CSS stack. `system` uses the live
 * app mono stack when given (safe, non-empty), else the previous default stack
 * from `TERMINAL_FONT_STACKS.system`; curated families always use their own
 * fixed stack. The returned string is never user-controlled CSS.
 */
export function terminalFontStack(
  id: TerminalFontFamilyId,
  systemMono?: string | null,
): string {
  const normalized = normalizeTerminalFontFamily(id);
  if (normalized === 'system') {
    const custom = typeof systemMono === 'string' ? systemMono.trim() : '';
    return isSafeSystemMono(custom) ? custom : TERMINAL_FONT_STACKS.system;
  }
  return TERMINAL_FONT_STACKS[normalized];
}

/**
 * Read the live `--font-mono` stack from the document so the `system`
 * terminal family keeps following Settings → code font (the pre-T109
 * behaviour). Falls back to the previous static stack outside a browser or on
 * any failure.
 */
export function readTerminalSystemMono(): string {
  if (
    typeof document === 'undefined' ||
    typeof window === 'undefined' ||
    typeof window.getComputedStyle !== 'function'
  ) {
    return TERMINAL_FONT_STACKS.system;
  }
  try {
    const value = window
      .getComputedStyle(document.documentElement)
      .getPropertyValue('--font-mono')
      .trim();
    return isSafeSystemMono(value) ? value : TERMINAL_FONT_STACKS.system;
  } catch {
    return TERMINAL_FONT_STACKS.system;
  }
}

/** Normalize loose preference-shaped input into the full appearance model. */
export function normalizeTerminalAppearance(
  prefs: TerminalAppearancePreferences = {},
): TerminalAppearance {
  return {
    fontFamily: normalizeTerminalFontFamily(prefs.terminalFontFamily),
    fontSize: clampTerminalFontSize(
      typeof prefs.terminalFontSize === 'number'
        ? prefs.terminalFontSize
        : TERMINAL_FONT_SIZE_DEFAULT,
    ),
    lineHeight: normalizeTerminalLineHeight(prefs.terminalLineHeight),
    cursorStyle: normalizeTerminalCursorStyle(prefs.terminalCursorStyle),
    cursorBlink: normalizeTerminalCursorBlink(prefs.terminalCursorBlink),
  };
}

/**
 * Resolve appearance preferences into the exact values xterm needs: the font
 * family is resolved to a CSS stack, the font size clamped to 11–20 px, line
 * height clamped/quantized to 1.0–1.6, cursor style validated and blink
 * coerced to the default for non-booleans.
 */
export function resolveTerminalAppearance(
  prefs: TerminalAppearancePreferences = {},
  systemMono?: string | null,
): ResolvedTerminalAppearance {
  const appearance = normalizeTerminalAppearance(prefs);
  return {
    fontFamily: terminalFontStack(appearance.fontFamily, systemMono),
    fontSize: appearance.fontSize,
    lineHeight: appearance.lineHeight,
    cursorStyle: appearance.cursorStyle,
    cursorBlink: appearance.cursorBlink,
  };
}

/**
 * Merge resolved terminal appearance options over a base xterm options object
 * (keeping every non-appearance option — allowProposedApi, theme, scrollback,
 * macOptionIsMeta, …). Pure: the caller supplies the base and system mono.
 */
export function mergeTerminalOptions<T extends Record<string, unknown>>(
  baseOptions: T,
  prefs: TerminalAppearancePreferences = {},
  systemMono?: string | null,
): T & ResolvedTerminalAppearance {
  const appearance = resolveTerminalAppearance(prefs, systemMono);
  return {
    ...baseOptions,
    fontFamily: appearance.fontFamily,
    fontSize: appearance.fontSize,
    lineHeight: appearance.lineHeight,
    cursorStyle: appearance.cursorStyle,
    cursorBlink: appearance.cursorBlink,
  };
}

/**
 * True when every appearance field (T109 font/line-height/cursor + T114
 * palette) already holds its default (used to disable the Reset appearance
 * button). Corrupt values normalize to defaults, matching what the controls
 * display.
 */
export function terminalAppearanceIsDefault(
  prefs: TerminalAppearancePreferences = {},
): boolean {
  const appearance = normalizeTerminalAppearance(prefs);
  return (
    appearance.fontFamily === DEFAULT_TERMINAL_FONT_FAMILY &&
    appearance.lineHeight === TERMINAL_LINE_HEIGHT_DEFAULT &&
    appearance.cursorStyle === DEFAULT_TERMINAL_CURSOR_STYLE &&
    appearance.cursorBlink === DEFAULT_TERMINAL_CURSOR_BLINK &&
    normalizeTerminalPalette(prefs.terminalPalette) === DEFAULT_TERMINAL_PALETTE
  );
}
