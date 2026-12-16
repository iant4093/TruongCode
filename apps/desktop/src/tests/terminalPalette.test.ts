// T114 — pure terminal palette helpers: curated ids/labels, corrupt fallback,
// auto→resolved-scheme resolution, fixed explicit palettes, complete xterm
// IThemes, T40 Dark/Light preservation, WCAG contrast checks (foreground/
// background, selection, ANSI, High contrast) and the Settings preview data.

import { describe, expect, it } from 'vitest';

import {
  LIGHT_TERMINAL_THEME,
  contrastRatio,
  terminalThemeFor,
} from '../lib/themes';
import {
  DEFAULT_TERMINAL_PALETTE,
  HIGH_CONTRAST_TERMINAL_THEME,
  TERMINAL_PALETTE_DEFINITIONS,
  TERMINAL_PALETTE_IDS,
  TERMINAL_PALETTE_NAMES,
  TERMINAL_PALETTE_NOTE,
  TERMINAL_PALETTE_OPTIONS,
  TERMINAL_PALETTE_SWATCH_KEYS,
  isTerminalPalettePreference,
  normalizeTerminalPalette,
  resolveTerminalPaletteId,
  terminalPaletteLabel,
  terminalPaletteSummary,
  terminalPaletteSwatches,
  terminalPaletteTheme,
} from '../lib/terminalPalette';

const ANSI_KEYS = [
  'black',
  'red',
  'green',
  'yellow',
  'blue',
  'magenta',
  'cyan',
  'white',
  'brightBlack',
  'brightRed',
  'brightGreen',
  'brightYellow',
  'brightBlue',
  'brightMagenta',
  'brightCyan',
  'brightWhite',
] as const;

const HEX = /^#[0-9a-f]{6}$/i;
const RGBA = /^rgba\(\s*(\d+)\s*,\s*(\d+)\s*,\s*(\d+)\s*,\s*([\d.]+)\s*\)$/i;

function parseHex(hex: string): [number, number, number] {
  return [
    Number.parseInt(hex.slice(1, 3), 16),
    Number.parseInt(hex.slice(3, 5), 16),
    Number.parseInt(hex.slice(5, 7), 16),
  ];
}

/** Composite an `rgba()` color over an opaque `#rrggbb` background. */
function compositeOver(rgba: string, background: string): { hex: string; alpha: number } {
  const match = RGBA.exec(rgba);
  if (match === null) throw new Error(`not an rgba color: ${rgba}`);
  const [r, g, b] = [Number(match[1]), Number(match[2]), Number(match[3])];
  const alpha = Number(match[4]);
  const bg = parseHex(background);
  const channel = (index: number, foreground: number): number =>
    Math.round(foreground * alpha + bg[index] * (1 - alpha));
  const hex = `#${[channel(0, r), channel(1, g), channel(2, b)]
    .map((value) => value.toString(16).padStart(2, '0'))
    .join('')}`;
  return { hex, alpha };
}

const CONCRETE = ['dark', 'light', 'high-contrast'] as const;

describe('T114 — terminal palettes (pure)', () => {
  it('offers the curated palettes in order with Follow app as the default', () => {
    expect(TERMINAL_PALETTE_OPTIONS).toEqual([
      ['auto', 'Follow app'],
      ['dark', 'Dark'],
      ['light', 'Light'],
      ['high-contrast', 'High contrast'],
    ]);
    expect(TERMINAL_PALETTE_IDS).toEqual(['auto', 'dark', 'light', 'high-contrast']);
    expect(DEFAULT_TERMINAL_PALETTE).toBe('auto');
    expect(TERMINAL_PALETTE_NAMES).toEqual({
      dark: 'TruongCode Dark',
      light: 'TruongCode Light',
      'high-contrast': 'High contrast',
    });
    expect(terminalPaletteLabel('auto')).toBe('Follow app');
    expect(terminalPaletteLabel('dark')).toBe('Dark');
    expect(terminalPaletteLabel('light')).toBe('Light');
    expect(terminalPaletteLabel('high-contrast')).toBe('High contrast');
    expect(terminalPaletteLabel('neon')).toBe('Follow app');
    expect(TERMINAL_PALETTE_NOTE).toContain('Follow app');
    expect(TERMINAL_PALETTE_NOTE).toContain('contrast-checked');
  });

  it('validates only curated ids and falls back to auto for corrupt/missing values', () => {
    for (const id of ['auto', 'dark', 'light', 'high-contrast'] as const) {
      expect(isTerminalPalettePreference(id)).toBe(true);
      expect(normalizeTerminalPalette(id)).toBe(id);
    }
    for (const bad of [
      'neon',
      'AUTO',
      'Dark',
      'High Contrast',
      '',
      'auto; background:red',
      'high-contrast ',
      42,
      null,
      undefined,
      true,
      {},
      [],
    ]) {
      expect(isTerminalPalettePreference(bad)).toBe(false);
      expect(normalizeTerminalPalette(bad)).toBe('auto');
    }
  });

  it('resolves auto from the app scheme and keeps explicit palettes pinned across schemes', () => {
    expect(resolveTerminalPaletteId('auto', 'dark')).toBe('dark');
    expect(resolveTerminalPaletteId('auto', 'light')).toBe('light');
    expect(resolveTerminalPaletteId('dark', 'dark')).toBe('dark');
    expect(resolveTerminalPaletteId('dark', 'light')).toBe('dark');
    expect(resolveTerminalPaletteId('light', 'dark')).toBe('light');
    expect(resolveTerminalPaletteId('light', 'light')).toBe('light');
    expect(resolveTerminalPaletteId('high-contrast', 'dark')).toBe('high-contrast');
    expect(resolveTerminalPaletteId('high-contrast', 'light')).toBe('high-contrast');
    // Corrupt values behave like auto (follow the scheme).
    expect(resolveTerminalPaletteId('neon', 'dark')).toBe('dark');
    expect(resolveTerminalPaletteId('neon', 'light')).toBe('light');
  });

  it('keeps auto on the T40 scheme + preset path and pins explicit palettes to fixed themes', () => {
    // auto (default) is byte-for-byte the pre-T114 terminal theme for the
    // resolved scheme + dark theme preset (Default, Midnight, …).
    expect(terminalPaletteTheme('auto', 'dark', 'default')).toEqual(
      terminalThemeFor('dark', 'default'),
    );
    expect(terminalPaletteTheme('auto', 'dark', 'midnight')).toEqual(
      terminalThemeFor('dark', 'midnight'),
    );
    expect(terminalPaletteTheme('auto', 'dark', 'midnight')).not.toEqual(
      terminalThemeFor('dark', 'default'),
    );
    expect(terminalPaletteTheme('auto', 'light', 'midnight')).toEqual(LIGHT_TERMINAL_THEME);

    // Explicit Dark is the fixed TruongCode Dark palette: the app scheme and
    // theme preset no longer change it.
    expect(terminalPaletteTheme('dark', 'dark', 'default')).toEqual(
      terminalThemeFor('dark', 'default'),
    );
    expect(terminalPaletteTheme('dark', 'light', 'midnight')).toEqual(
      terminalThemeFor('dark', 'default'),
    );
    expect(terminalPaletteTheme('dark', 'light', 'midnight').background).toBe('#0d0d0d');
    // Explicit Light stays Daylight on a dark app scheme / preset.
    expect(terminalPaletteTheme('light', 'dark', 'midnight')).toEqual(LIGHT_TERMINAL_THEME);
    expect(terminalPaletteTheme('light', 'light', 'warm')).toEqual(LIGHT_TERMINAL_THEME);
    // High contrast is fixed regardless of scheme or preset.
    expect(terminalPaletteTheme('high-contrast', 'dark', 'default')).toBe(
      HIGH_CONTRAST_TERMINAL_THEME,
    );
    expect(terminalPaletteTheme('high-contrast', 'light', 'warm')).toBe(
      HIGH_CONTRAST_TERMINAL_THEME,
    );
    // Corrupt palette → auto.
    expect(terminalPaletteTheme('neon', 'light', 'midnight')).toEqual(LIGHT_TERMINAL_THEME);
  });

  it('defines a complete xterm ITheme for every concrete palette', () => {
    const required = [
      'background',
      'foreground',
      'cursor',
      'cursorAccent',
      'selectionBackground',
      'selectionInactiveBackground',
      'scrollbarSliderBackground',
      'scrollbarSliderHoverBackground',
      'scrollbarSliderActiveBackground',
      ...ANSI_KEYS,
    ];
    for (const id of CONCRETE) {
      const definition = TERMINAL_PALETTE_DEFINITIONS[id];
      const theme = definition.theme;
      expect(definition.id).toBe(id);
      expect(definition.name).toBe(TERMINAL_PALETTE_NAMES[id]);
      expect(definition.description.length).toBeGreaterThan(0);
      for (const key of required) {
        const value = theme[key as keyof typeof theme];
        expect(typeof value, `${id}.${key}`).toBe('string');
        expect((value as string).length, `${id}.${key}`).toBeGreaterThan(0);
      }
      for (const key of ['background', 'foreground', 'cursor', 'cursorAccent', ...ANSI_KEYS] as const) {
        expect(theme[key], `${id}.${key}`).toMatch(HEX);
      }
      for (const key of [
        'selectionBackground',
        'selectionInactiveBackground',
        'scrollbarSliderBackground',
        'scrollbarSliderHoverBackground',
        'scrollbarSliderActiveBackground',
      ] as const) {
        expect(theme[key], `${id}.${key}`).toMatch(RGBA);
      }
      // Eight preview swatches, all real ANSI colors from this theme.
      expect(definition.swatches).toHaveLength(TERMINAL_PALETTE_SWATCH_KEYS.length);
      expect(definition.swatches).toHaveLength(8);
      for (const swatch of definition.swatches) {
        expect(swatch).toMatch(HEX);
        expect(
          TERMINAL_PALETTE_SWATCH_KEYS.map((key) => theme[key]),
        ).toContain(swatch);
      }
    }
    // The three concrete palettes are genuinely different canvases.
    expect(new Set(CONCRETE.map((id) => TERMINAL_PALETTE_DEFINITIONS[id].theme.background)).size).toBe(3);
    expect(new Set(CONCRETE.map((id) => TERMINAL_PALETTE_DEFINITIONS[id].theme.foreground)).size).toBe(3);
    expect(HIGH_CONTRAST_TERMINAL_THEME.background).toBe('#000000');
    expect(HIGH_CONTRAST_TERMINAL_THEME.foreground).toBe('#ffffff');
  });

  it('keeps foreground, background and selection legible on every palette', () => {
    for (const id of CONCRETE) {
      const theme = TERMINAL_PALETTE_DEFINITIONS[id].theme;
      const background = theme.background as string;
      const foreground = theme.foreground as string;
      // Strong default foreground/background contrast (all ≥ 15:1).
      expect(contrastRatio(foreground, background), `${id} fg/bg`).toBeGreaterThanOrEqual(15);
      for (const key of ['selectionBackground', 'selectionInactiveBackground'] as const) {
        const selection = compositeOver(theme[key] as string, background);
        // The active selection is clearly visible; the inactive one is a
        // subtler (but still non-zero) hint.
        expect(selection.alpha, `${id}.${key} alpha`).toBeGreaterThan(
          key === 'selectionInactiveBackground' ? 0.1 : 0.15,
        );
        expect(selection.hex, `${id}.${key} visibility`).not.toBe(background);
        // The terminal foreground stays readable on selected text.
        expect(
          contrastRatio(foreground, selection.hex),
          `${id}.${key} fg contrast`,
        ).toBeGreaterThanOrEqual(4.5);
      }
      // High contrast gets a strong, clearly visible selection.
      if (id === 'high-contrast') {
        const selection = compositeOver(theme.selectionBackground as string, background);
        expect(selection.alpha).toBeGreaterThanOrEqual(0.6);
        expect(contrastRatio(selection.hex, background)).toBeGreaterThanOrEqual(2.5);
      }
    }
  });

  it('preserves the T40 dark/light ANSI mapping (core chromatic colors clear 4.5:1)', () => {
    const core = ['red', 'green', 'yellow', 'blue', 'magenta', 'cyan'] as const;
    for (const id of ['dark', 'light'] as const) {
      const theme = TERMINAL_PALETTE_DEFINITIONS[id].theme;
      for (const key of core) {
        expect(
          contrastRatio(theme[key] as string, theme.background as string),
          `${id}.${key}`,
        ).toBeGreaterThanOrEqual(4.5);
      }
    }
    // Default dark keeps its exact T40 values (including the dim brightBlack).
    expect(TERMINAL_PALETTE_DEFINITIONS.dark.theme).toEqual(terminalThemeFor('dark', 'default'));
    expect(TERMINAL_PALETTE_DEFINITIONS.dark.theme.brightBlack).toBe('#6e6e6e');
    // Light keeps the Daylight canvas + its T40 ANSI values unchanged.
    expect(TERMINAL_PALETTE_DEFINITIONS.light.theme).toBe(LIGHT_TERMINAL_THEME);
    expect(TERMINAL_PALETTE_DEFINITIONS.light.theme.background).toBe('#fbfaf7');
  });

  it('makes High contrast clear 4.5:1 (actually ≥ 7:1) for every ANSI slot on black', () => {
    const theme = HIGH_CONTRAST_TERMINAL_THEME;
    expect(theme.background).toBe('#000000');
    expect(theme.foreground).toBe('#ffffff');
    let minimum = Number.POSITIVE_INFINITY;
    for (const key of ANSI_KEYS) {
      const ratio = contrastRatio(theme[key] as string, '#000000');
      minimum = Math.min(minimum, ratio);
      expect(ratio, `high-contrast.${key}`).toBeGreaterThanOrEqual(7);
    }
    // ANSI black is raised to a visible gray (never black-on-black).
    expect(theme.black).toBe('#b3b3b3');
    expect(contrastRatio(theme.black as string, '#000000')).toBeGreaterThanOrEqual(4.5);
    expect(minimum).toBeGreaterThanOrEqual(7);
    // Bright slots are at least as bright as their normal counterparts.
    for (const [normal, bright] of [
      ['red', 'brightRed'],
      ['green', 'brightGreen'],
      ['yellow', 'brightYellow'],
      ['blue', 'brightBlue'],
      ['magenta', 'brightMagenta'],
      ['cyan', 'brightCyan'],
    ] as const) {
      expect(contrastRatio(theme[bright] as string, '#000000')).toBeGreaterThanOrEqual(
        contrastRatio(theme[normal] as string, '#000000'),
      );
    }
  });

  it('previews the resolved palette with ANSI swatches and an honest summary', () => {
    expect(terminalPaletteSwatches('auto', 'dark')).toEqual(
      TERMINAL_PALETTE_DEFINITIONS.dark.swatches,
    );
    expect(terminalPaletteSwatches('auto', 'light')).toEqual(
      TERMINAL_PALETTE_DEFINITIONS.light.swatches,
    );
    expect(terminalPaletteSwatches('auto', 'dark')).not.toEqual(
      terminalPaletteSwatches('auto', 'light'),
    );
    expect(terminalPaletteSwatches('dark', 'light')).toEqual(
      TERMINAL_PALETTE_DEFINITIONS.dark.swatches,
    );
    expect(terminalPaletteSwatches('light', 'dark')).toEqual(
      TERMINAL_PALETTE_DEFINITIONS.light.swatches,
    );
    expect(terminalPaletteSwatches('high-contrast', 'light')).toEqual(
      TERMINAL_PALETTE_DEFINITIONS['high-contrast'].swatches,
    );
    expect(terminalPaletteSwatches('neon', 'light')).toEqual(
      TERMINAL_PALETTE_DEFINITIONS.light.swatches,
    );

    expect(terminalPaletteSummary('auto', 'dark')).toBe(
      'Follow app · currently TruongCode Dark',
    );
    expect(terminalPaletteSummary('auto', 'light')).toBe(
      'Follow app · currently TruongCode Light',
    );
    expect(terminalPaletteSummary('dark', 'light')).toBe('TruongCode Dark · pinned');
    expect(terminalPaletteSummary('light', 'dark')).toBe('TruongCode Light · pinned');
    expect(terminalPaletteSummary('high-contrast', 'dark')).toBe('High contrast · pinned');
    expect(terminalPaletteSummary('neon', 'light')).toBe(
      'Follow app · currently TruongCode Light',
    );
  });
});
