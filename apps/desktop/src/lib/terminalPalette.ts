// T114 — curated terminal color palettes: Follow app (default), Dark, Light and
// High contrast. Pure validation/theme helpers shared by Settings → Preferences,
// the preference parser, TerminalPanel and the T103 search decorations.
//
// Palettes are a *curated* allowlist: no arbitrary color is persisted or
// injected. `auto` (Follow app) preserves the pre-T114 behaviour exactly — the
// terminal follows the app's resolved Dark/Light scheme *and* dark theme preset
// through `terminalThemeFor`. Explicit palettes pin the xterm canvas to a fixed
// TruongCode palette independent of the app scheme, theme preset and code font.
//
// Dark keeps the T40 default dark ANSI colors/charcoal canvas; Light keeps the
// Daylight canvas; High contrast is the accessibility palette: pure black
// canvas, white text, saturated ANSI colors (every ANSI slot clears 4.5:1 on
// black) and a strong blue selection. `xterm`'s `minimumContrastRatio` stays 1:
// colors are contrast-checked here rather than auto-adjusted at render time.

import type { ITheme } from '@xterm/xterm';
import { LIGHT_TERMINAL_THEME, terminalThemeFor, type ResolvedScheme } from './themes';

/** Persisted terminal palette preference (`auto` follows the app scheme). */
export type TerminalPalettePreference = 'auto' | 'dark' | 'light' | 'high-contrast';

/** Concrete palette a preference resolves to for a given app scheme. */
export type ResolvedTerminalPaletteId = 'dark' | 'light' | 'high-contrast';

/** Selectable palettes in display order; `Follow app` is the default. */
export const TERMINAL_PALETTE_OPTIONS: ReadonlyArray<
  readonly [TerminalPalettePreference, string]
> = [
  ['auto', 'Follow app'],
  ['dark', 'Dark'],
  ['light', 'Light'],
  ['high-contrast', 'High contrast'],
];

/** Every curated palette preference id, in canonical display order. */
export const TERMINAL_PALETTE_IDS: readonly TerminalPalettePreference[] =
  TERMINAL_PALETTE_OPTIONS.map(([id]) => id);

/** Default palette: follow the app's resolved scheme (pre-T114 behaviour). */
export const DEFAULT_TERMINAL_PALETTE: TerminalPalettePreference = 'auto';

/** Helper under the palette select. */
export const TERMINAL_PALETTE_NOTE =
  'Follow app matches the active app scheme and theme preset. Dark, Light and High contrast pin the terminal to a fixed, contrast-checked palette.';

/** Human names for the concrete palettes (also used by preview summaries). */
export const TERMINAL_PALETTE_NAMES: Record<ResolvedTerminalPaletteId, string> = {
  dark: 'TruongCode Dark',
  light: 'TruongCode Light',
  'high-contrast': 'High contrast',
};

/**
 * High contrast xterm canvas: black background, white foreground, saturated
 * ANSI colors and a strong blue selection. ANSI black is raised to a light gray
 * (`#b3b3b3`) so it stays readable on the black canvas; every ANSI slot clears
 * WCAG 4.5:1 against `#000000` (the lowest is red at ~7.6:1).
 */
export const HIGH_CONTRAST_TERMINAL_THEME: ITheme = {
  background: '#000000',
  foreground: '#ffffff',
  cursor: '#ffffff',
  cursorAccent: '#000000',
  // Strong blue selection: composited over black it is #0049b8, which keeps
  // white text at ~7.9:1.
  selectionBackground: 'rgba(0, 102, 255, 0.72)',
  selectionInactiveBackground: 'rgba(0, 102, 255, 0.45)',
  scrollbarSliderBackground: 'rgba(255, 255, 255, 0.42)',
  scrollbarSliderHoverBackground: 'rgba(255, 255, 255, 0.62)',
  scrollbarSliderActiveBackground: 'rgba(255, 255, 255, 0.82)',
  black: '#b3b3b3',
  red: '#ff6b6b',
  green: '#4dff7c',
  yellow: '#ffe600',
  blue: '#4da6ff',
  magenta: '#ff6bff',
  cyan: '#40e8ff',
  white: '#ffffff',
  brightBlack: '#d9d9d9',
  brightRed: '#ff9e9e',
  brightGreen: '#8cffab',
  brightYellow: '#fff36b',
  brightBlue: '#8cc8ff',
  brightMagenta: '#ff9cff',
  brightCyan: '#8cf5ff',
  brightWhite: '#ffffff',
};

/** ANSI slots shown as dots in the Settings palette preview, in order. */
export const TERMINAL_PALETTE_SWATCH_KEYS = [
  'red',
  'green',
  'yellow',
  'blue',
  'magenta',
  'cyan',
  'white',
  'brightBlack',
] as const satisfies readonly (keyof ITheme)[];

/** A concrete palette definition (theme + preview swatches). */
export interface TerminalPaletteDefinition {
  id: ResolvedTerminalPaletteId;
  name: string;
  description: string;
  theme: ITheme;
  /** Eight ANSI swatches for the Settings mini-terminal preview. */
  swatches: readonly string[];
}

function swatchesOf(theme: ITheme): readonly string[] {
  return TERMINAL_PALETTE_SWATCH_KEYS.map((key) => theme[key] ?? '#000000');
}

/**
 * The curated concrete palettes. Dark/Light reuse the Existing T40 xterm themes
 * (default preset / Daylight) byte-for-byte; High contrast is T114.
 */
export const TERMINAL_PALETTE_DEFINITIONS: Record<
  ResolvedTerminalPaletteId,
  TerminalPaletteDefinition
> = {
  dark: {
    id: 'dark',
    name: TERMINAL_PALETTE_NAMES.dark,
    description: 'Neutral charcoal canvas with the dark ANSI colors.',
    theme: terminalThemeFor('dark', 'default'),
    swatches: swatchesOf(terminalThemeFor('dark', 'default')),
  },
  light: {
    id: 'light',
    name: TERMINAL_PALETTE_NAMES.light,
    description: 'Warm Daylight canvas with dark-tuned ANSI colors.',
    theme: LIGHT_TERMINAL_THEME,
    swatches: swatchesOf(LIGHT_TERMINAL_THEME),
  },
  'high-contrast': {
    id: 'high-contrast',
    name: TERMINAL_PALETTE_NAMES['high-contrast'],
    description: 'Black canvas, white text and saturated ANSI colors.',
    theme: HIGH_CONTRAST_TERMINAL_THEME,
    swatches: swatchesOf(HIGH_CONTRAST_TERMINAL_THEME),
  },
};

/** True for a curated palette preference id (anything else is rejected). */
export function isTerminalPalettePreference(
  value: unknown,
): value is TerminalPalettePreference {
  return (
    typeof value === 'string' &&
    (TERMINAL_PALETTE_IDS as readonly string[]).includes(value)
  );
}

/** Validate a persisted palette; unknown/missing/corrupt → `auto`. */
export function normalizeTerminalPalette(value: unknown): TerminalPalettePreference {
  return isTerminalPalettePreference(value) ? value : DEFAULT_TERMINAL_PALETTE;
}

/**
 * Resolve a palette preference to the concrete palette actually rendered:
 * `auto` follows the app's resolved scheme (dark → TruongCode Dark, light →
 * TruongCode Light); explicit palettes ignore the scheme.
 */
export function resolveTerminalPaletteId(
  preference: unknown,
  scheme: ResolvedScheme,
): ResolvedTerminalPaletteId {
  const normalized = normalizeTerminalPalette(preference);
  if (normalized === 'auto') return scheme === 'light' ? 'light' : 'dark';
  return normalized;
}

/**
 * The xterm theme for the current preference + app scheme (+ dark theme preset
 * for `auto`). `auto` delegates to `terminalThemeFor` so Default/Midnight/
 * Graphite/Warm and Light behave exactly as before T114; explicit Dark, Light
 * and High contrast return their fixed curated themes.
 */
export function terminalPaletteTheme(
  preference: unknown,
  scheme: ResolvedScheme,
  preset?: unknown,
): ITheme {
  const normalized = normalizeTerminalPalette(preference);
  if (normalized === 'auto') return terminalThemeFor(scheme, preset);
  return TERMINAL_PALETTE_DEFINITIONS[normalized].theme;
}

/** Display label for a palette preference (`Follow app`, `High contrast`, …). */
export function terminalPaletteLabel(preference: unknown): string {
  const normalized = normalizeTerminalPalette(preference);
  return (
    TERMINAL_PALETTE_OPTIONS.find(([id]) => id === normalized)?.[1] ??
    TERMINAL_PALETTE_OPTIONS[0][1]
  );
}

/** ANSI swatches for the preview, resolved for the current app scheme. */
export function terminalPaletteSwatches(
  preference: unknown,
  scheme: ResolvedScheme,
): readonly string[] {
  return TERMINAL_PALETTE_DEFINITIONS[resolveTerminalPaletteId(preference, scheme)]
    .swatches;
}

/** Summary copy next to the preview (`Follow app · currently TruongCode Dark`). */
export function terminalPaletteSummary(
  preference: unknown,
  scheme: ResolvedScheme,
): string {
  const normalized = normalizeTerminalPalette(preference);
  const resolved = resolveTerminalPaletteId(normalized, scheme);
  const name = TERMINAL_PALETTE_DEFINITIONS[resolved].name;
  return normalized === 'auto' ? `Follow app · currently ${name}` : `${name} · pinned`;
}
