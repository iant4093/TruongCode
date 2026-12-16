// Curated appearance themes (T40).
//
// The base colour scheme stays Dark / Light / System (T10). Theme presets are
// a separate, persistent choice: when the resolved scheme is dark, the chosen
// preset recolours the whole workbench through the `--preset-*` variables and
// `data-theme-preset` attribute consumed by `styles/workbench.css`; the Light
// scheme keeps its single warm Daylight palette so light mode is always light.
// `default` is the untouched Codex Dark look — selecting it never changes a
// pixel relative to pre-T40 builds.
//
// This module is pure and DOM-safe: the CSS is the source of truth for the
// rendered colours, and the token table below mirrors it so tests can assert
// real palettes (not just an accent) and WCAG-ish contrast before shipping.
// Shiki (fenced Markdown code) uses a matching theme per resolved scheme /
// preset, and xterm terminal chrome + canvas use the preset tokens too.

import type { ITheme } from '@xterm/xterm';

export type ThemePresetId = 'default' | 'midnight' | 'graphite' | 'warm';
export type ResolvedScheme = 'dark' | 'light';
export type DarkCodeThemeId = 'houston' | 'tokyo-night' | 'github-dark' | 'gruvbox-dark-medium';
export type CodeThemeId = DarkCodeThemeId | 'github-light-high-contrast';

export const DEFAULT_THEME_PRESET: ThemePresetId = 'default';
/** Shiki theme used for fenced code whenever the resolved scheme is light. */
export const LIGHT_CODE_THEME: CodeThemeId = 'github-light-high-contrast';

export interface ThemeTokens {
  /** App frame + sidebar chrome. */
  shell: string;
  /** Rounded main panel background. */
  panel: string;
  panelBorder: string;
  /** Cards, settings cards, provider rows, menus surfaces. */
  card: string;
  /** Inputs, selects, search fields, block editors. */
  input: string;
  /** Menus, palette, modals, popovers, toasts. */
  elevated: string;
  hover: string;
  active: string;
  /** Fenced code block + table header + diff / review code surfaces. */
  code: string;
  codeHead: string;
  inlineCode: string;
  /** Terminal chrome + xterm canvas. */
  terminalBg: string;
  terminalChrome: string;
  terminalTab: string;
  terminalBorder: string;
  terminalBlack: string;
  textPrimary: string;
  textSecondary: string;
  textMuted: string;
  /** Accent used for primary actions, focus rings and on-toggles. */
  accent: string;
  accentContrast: string;
  border: string;
  borderSubtle: string;
  borderStrong: string;
  badgeBg: string;
  badgeText: string;
  /** Shiki theme used when the resolved scheme is dark. */
  codeTheme: DarkCodeThemeId;
}

export interface ThemePreset {
  id: ThemePresetId;
  label: string;
  description: string;
  /** All presets recolour the dark scheme; Light always uses Daylight. */
  scheme: 'dark';
  /** Four representative swatches (shell, panel, card, accent) for Settings. */
  swatches: readonly [string, string, string, string];
  tokens: ThemeTokens;
}

export const THEME_PRESETS: readonly ThemePreset[] = [
  {
    id: 'default',
    label: 'Default',
    description: 'Codex Dark — the original neutral workspace.',
    scheme: 'dark',
    swatches: ['#000000', '#171717', '#242424', '#e5e5e5'],
    tokens: {
      shell: '#000000',
      panel: '#171717',
      panelBorder: '#272727',
      card: '#242424',
      input: '#1c1c1c',
      elevated: '#1f1f20',
      hover: '#252525',
      active: '#2c2c2c',
      code: '#171717',
      codeHead: '#1f1f1f',
      inlineCode: '#2a2a2a',
      terminalBg: '#0d0d0d',
      terminalChrome: '#141414',
      terminalTab: '#0d0d0d',
      terminalBorder: '#272727',
      terminalBlack: '#1f1f1f',
      textPrimary: '#ededed',
      textSecondary: '#acacac',
      textMuted: '#9a9a9a',
      accent: '#e5e5e5',
      accentContrast: '#202020',
      border: '#343434',
      borderSubtle: '#2c2c2c',
      borderStrong: '#4a4a4a',
      badgeBg: '#323232',
      badgeText: '#bdbdbd',
      codeTheme: 'houston',
    },
  },
  {
    id: 'midnight',
    label: 'Midnight',
    description: 'Deep navy surfaces with a cool blue accent.',
    scheme: 'dark',
    swatches: ['#070b14', '#0e1422', '#151d2f', '#7aa7ff'],
    tokens: {
      shell: '#070b14',
      panel: '#0e1422',
      panelBorder: '#22304a',
      card: '#151d2f',
      input: '#0a101c',
      elevated: '#182238',
      hover: '#1e2a45',
      active: '#273858',
      code: '#0a1120',
      codeHead: '#101a2d',
      inlineCode: '#1a2740',
      terminalBg: '#080d17',
      terminalChrome: '#0c1321',
      terminalTab: '#080d17',
      terminalBorder: '#1f2c44',
      terminalBlack: '#0b1220',
      textPrimary: '#e6edf8',
      textSecondary: '#b8c6de',
      textMuted: '#96a7c4',
      accent: '#7aa7ff',
      accentContrast: '#081120',
      border: '#2a3a57',
      borderSubtle: '#1c2940',
      borderStrong: '#40567e',
      badgeBg: '#223252',
      badgeText: '#cfdcf2',
      codeTheme: 'tokyo-night',
    },
  },
  {
    id: 'graphite',
    label: 'Graphite',
    description: 'Slate-gray surfaces with a steel accent.',
    scheme: 'dark',
    swatches: ['#0e1013', '#1b1e23', '#23272e', '#a3c6ea'],
    tokens: {
      shell: '#0e1013',
      panel: '#1b1e23',
      panelBorder: '#2c323b',
      card: '#23272e',
      input: '#15181c',
      elevated: '#282d35',
      hover: '#30363f',
      active: '#3a424d',
      code: '#12151a',
      codeHead: '#181c22',
      inlineCode: '#2a3038',
      terminalBg: '#101215',
      terminalChrome: '#16191d',
      terminalTab: '#101215',
      terminalBorder: '#2c323b',
      terminalBlack: '#171a1f',
      textPrimary: '#eef1f5',
      textSecondary: '#b9c1cd',
      textMuted: '#9aa4b2',
      accent: '#a3c6ea',
      accentContrast: '#0d141c',
      border: '#343b45',
      borderSubtle: '#252b33',
      borderStrong: '#55606e',
      badgeBg: '#2c333d',
      badgeText: '#c4ccd7',
      codeTheme: 'github-dark',
    },
  },
  {
    id: 'warm',
    label: 'Warm',
    description: 'Espresso surfaces with an amber accent.',
    scheme: 'dark',
    swatches: ['#120e0a', '#1b1611', '#241d16', '#e2a85c'],
    tokens: {
      shell: '#120e0a',
      panel: '#1b1611',
      panelBorder: '#33291f',
      card: '#241d16',
      input: '#140f0b',
      elevated: '#2b2219',
      hover: '#352a1f',
      active: '#403324',
      code: '#15100b',
      codeHead: '#1e1711',
      inlineCode: '#33281d',
      terminalBg: '#110d09',
      terminalChrome: '#17120d',
      terminalTab: '#110d09',
      terminalBorder: '#33291f',
      terminalBlack: '#1a140e',
      textPrimary: '#f3ead9',
      textSecondary: '#cdbda4',
      textMuted: '#ad9c83',
      accent: '#e2a85c',
      accentContrast: '#1d1408',
      border: '#443528',
      borderSubtle: '#2e251c',
      borderStrong: '#5b4834',
      badgeBg: '#352a1f',
      badgeText: '#d8c6ab',
      codeTheme: 'gruvbox-dark-medium',
    },
  },
] as const;

export const THEME_PRESET_IDS: readonly ThemePresetId[] = THEME_PRESETS.map((preset) => preset.id);

/** Validate an unknown stored value; anything not in the registry → `default`. */
export function normalizeThemePreset(value: unknown): ThemePresetId {
  return typeof value === 'string' && (THEME_PRESET_IDS as readonly string[]).includes(value)
    ? (value as ThemePresetId)
    : DEFAULT_THEME_PRESET;
}

/** Look up a preset (invalid → Default). */
export function themePreset(id: unknown): ThemePreset {
  const normalized = normalizeThemePreset(id);
  return THEME_PRESETS.find((preset) => preset.id === normalized) ?? THEME_PRESETS[0];
}

/** True when the value is a known preset id. */
export function isThemePresetId(value: unknown): value is ThemePresetId {
  return typeof value === 'string' && (THEME_PRESET_IDS as readonly string[]).includes(value);
}

/**
 * Which Shiki theme fenced code blocks use. Light always gets a light syntax
 * theme; dark presets get a palette-matched dark theme (`default` → `houston`,
 * unchanged from pre-T40).
 */
export function shikiThemeFor(scheme: ResolvedScheme, preset: unknown): CodeThemeId {
  if (scheme === 'light') return LIGHT_CODE_THEME;
  return themePreset(preset).tokens.codeTheme;
}

/** Resolve the scheme from the stored pref + OS preference (matches App). */
export function resolveScheme(
  preference: 'dark' | 'light' | 'system',
  prefersLight: boolean,
): ResolvedScheme {
  if (preference === 'system') return prefersLight ? 'light' : 'dark';
  return preference === 'light' ? 'light' : 'dark';
}

/** Current root datasets → the Shiki theme for the next highlight call. */
export function currentShikiTheme(
  root: { dataset?: DOMStringMap } | null = typeof document === 'undefined' ? null : document.documentElement,
): CodeThemeId {
  const data = root?.dataset;
  const scheme: ResolvedScheme = data?.resolvedScheme === 'light' ? 'light' : 'dark';
  return shikiThemeFor(scheme, data?.themePreset);
}

/** Current root datasets → resolved scheme (light default only when set). */
export function currentResolvedScheme(
  root: { dataset?: DOMStringMap } | null = typeof document === 'undefined' ? null : document.documentElement,
): ResolvedScheme {
  return root?.dataset?.resolvedScheme === 'light' ? 'light' : 'dark';
}

/** Current root datasets → validated preset id. */
export function currentThemePreset(
  root: { dataset?: DOMStringMap } | null = typeof document === 'undefined' ? null : document.documentElement,
): ThemePresetId {
  return normalizeThemePreset(root?.dataset?.themePreset);
}

// ---------------------------------------------------------------------------
// Contrast helpers (WCAG 2.x relative luminance)
// ---------------------------------------------------------------------------

function parseHex(hex: string): [number, number, number] | null {
  const match = /^#([0-9a-fA-F]{3}|[0-9a-fA-F]{6})$/.exec(hex.trim());
  if (match === null) return null;
  let raw = match[1]!;
  if (raw.length === 3) {
    raw = raw
      .split('')
      .map((char) => char + char)
      .join('');
  }
  return [
    Number.parseInt(raw.slice(0, 2), 16),
    Number.parseInt(raw.slice(2, 4), 16),
    Number.parseInt(raw.slice(4, 6), 16),
  ];
}

/** WCAG relative luminance of an sRGB hex colour (0 = black, 1 = white). */
export function relativeLuminance(hex: string): number {
  const rgb = parseHex(hex);
  if (rgb === null) return 0;
  const channel = (value: number): number => {
    const c = value / 255;
    return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * channel(rgb[0]) + 0.7152 * channel(rgb[1]) + 0.0722 * channel(rgb[2]);
}

/** WCAG contrast ratio between two hex colours (1–21). Unknown colours → 1. */
export function contrastRatio(foreground: string, background: string): number {
  const a = relativeLuminance(foreground);
  const b = relativeLuminance(background);
  const lighter = Math.max(a, b);
  const darker = Math.min(a, b);
  return (lighter + 0.05) / (darker + 0.05);
}

/** Surfaces that carry text in every preset (used by contrast tests). */
export const THEME_TEXT_SURFACES = [
  'shell',
  'panel',
  'card',
  'input',
  'elevated',
  'code',
  'codeHead',
  'inlineCode',
] as const satisfies readonly (keyof ThemeTokens)[];

// ---------------------------------------------------------------------------
// xterm terminal themes (canvas colours are JS, chrome is CSS)
// ---------------------------------------------------------------------------

const DARK_ANSI: Pick<
  ITheme,
  | 'black'
  | 'red'
  | 'green'
  | 'yellow'
  | 'blue'
  | 'magenta'
  | 'cyan'
  | 'white'
  | 'brightBlack'
  | 'brightRed'
  | 'brightGreen'
  | 'brightYellow'
  | 'brightBlue'
  | 'brightMagenta'
  | 'brightCyan'
  | 'brightWhite'
> = {
  red: '#e06c75',
  green: '#98c379',
  yellow: '#e5c07b',
  blue: '#61afef',
  magenta: '#c678dd',
  cyan: '#56b6c2',
  white: '#d6d6d6',
  brightBlack: '#6e6e6e',
  brightRed: '#ff7b86',
  brightGreen: '#b5e890',
  brightYellow: '#ffd68a',
  brightBlue: '#82c4ff',
  brightMagenta: '#e39ff0',
  brightCyan: '#7fd6e0',
  brightWhite: '#ffffff',
};

/** Light xterm theme matching the Daylight workbench surface (`#fbfaf7`). */
export const LIGHT_TERMINAL_THEME: ITheme = {
  background: '#fbfaf7',
  foreground: '#22211d',
  cursor: '#22211d',
  cursorAccent: '#fbfaf7',
  selectionBackground: 'rgba(45, 93, 149, 0.22)',
  selectionInactiveBackground: 'rgba(45, 93, 149, 0.12)',
  scrollbarSliderBackground: 'rgba(31, 30, 27, 0.22)',
  scrollbarSliderHoverBackground: 'rgba(31, 30, 27, 0.34)',
  scrollbarSliderActiveBackground: 'rgba(31, 30, 27, 0.46)',
  black: '#22211d',
  red: '#b3382f',
  green: '#2c7a44',
  yellow: '#8a651a',
  blue: '#2d5d95',
  magenta: '#8a3fa0',
  cyan: '#1f7a7a',
  white: '#7a766d',
  brightBlack: '#6f6a60',
  brightRed: '#c94a3f',
  brightGreen: '#3a9458',
  brightYellow: '#a57d26',
  brightBlue: '#3d74b3',
  brightMagenta: '#a052b8',
  brightCyan: '#2a9292',
  brightWhite: '#4a473f',
};

/** Dark xterm theme for one preset (background, cursor, selection, ANSI). */
export function terminalThemeFor(scheme: ResolvedScheme, preset?: unknown): ITheme {
  if (scheme === 'light') return LIGHT_TERMINAL_THEME;
  const resolvedPreset = themePreset(preset);
  if (resolvedPreset.id === 'default') {
    // Exact pre-T40 Codex Dark xterm theme (kept byte-for-byte so Default is
    // unchanged; `default` tokens are descriptive only and never applied).
    return {
      background: '#0d0d0d',
      foreground: '#e8e8e8',
      cursor: '#e8e8e8',
      cursorAccent: '#0d0d0d',
      selectionBackground: 'rgba(255, 255, 255, 0.24)',
      selectionInactiveBackground: 'rgba(255, 255, 255, 0.13)',
      scrollbarSliderBackground: 'rgba(255, 255, 255, 0.16)',
      scrollbarSliderHoverBackground: 'rgba(255, 255, 255, 0.28)',
      scrollbarSliderActiveBackground: 'rgba(255, 255, 255, 0.38)',
      ...DARK_ANSI,
      black: '#1f1f1f',
    };
  }
  const tokens = resolvedPreset.tokens;
  return {
    background: tokens.terminalBg,
    foreground: tokens.textPrimary,
    cursor: tokens.textPrimary,
    cursorAccent: tokens.terminalBg,
    selectionBackground: 'rgba(255, 255, 255, 0.24)',
    selectionInactiveBackground: 'rgba(255, 255, 255, 0.13)',
    scrollbarSliderBackground: 'rgba(255, 255, 255, 0.16)',
    scrollbarSliderHoverBackground: 'rgba(255, 255, 255, 0.28)',
    scrollbarSliderActiveBackground: 'rgba(255, 255, 255, 0.38)',
    ...DARK_ANSI,
    black: tokens.terminalBlack,
  };
}
