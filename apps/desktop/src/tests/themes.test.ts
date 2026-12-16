// T40: curated theme presets — registry, real palettes (mirrored by
// workbench.css), WCAG-ish contrast, Shiki theme chooser by scheme/preset and
// xterm terminal themes. Pure: no DOM required.
import { describe, expect, it } from 'vitest';
import {
  DEFAULT_THEME_PRESET,
  LIGHT_CODE_THEME,
  LIGHT_TERMINAL_THEME,
  THEME_PRESETS,
  THEME_PRESET_IDS,
  THEME_TEXT_SURFACES,
  contrastRatio,
  currentResolvedScheme,
  currentShikiTheme,
  currentThemePreset,
  isThemePresetId,
  normalizeThemePreset,
  relativeLuminance,
  resolveScheme,
  shikiThemeFor,
  terminalThemeFor,
  themePreset,
  type ThemePresetId,
  type ThemeTokens,
} from '../lib/themes';

// `@types/node` is not part of the desktop tsconfig; load `node:fs` dynamically
// (test-only) so the mirror checks can read the real stylesheet/source.
const { readFileSync } = (await import('node:fs' as string)) as {
  readFileSync: (path: URL, encoding: 'utf8') => string;
};
const WORKBENCH_CSS = readFileSync(new URL('../styles/workbench.css', import.meta.url), 'utf8');
const HIGHLIGHT_SOURCE = readFileSync(new URL('../lib/highlight.ts', import.meta.url), 'utf8');

// Token → the CSS custom property / hex that must exist in each preset block.
const CSS_TOKEN_VARS: ReadonlyArray<readonly [keyof ThemeTokens, string]> = [
  ['shell', '--preset-shell'],
  ['panel', '--preset-panel'],
  ['panelBorder', '--preset-panel-border'],
  ['card', '--preset-card'],
  ['input', '--preset-input'],
  ['elevated', '--preset-elevated'],
  ['hover', '--preset-hover'],
  ['active', '--preset-active'],
  ['code', '--preset-code'],
  ['codeHead', '--preset-code-head'],
  ['inlineCode', '--preset-inline-code'],
  ['terminalBg', '--preset-terminal-bg'],
  ['terminalChrome', '--preset-terminal-chrome'],
  ['terminalTab', '--preset-terminal-tab'],
  ['terminalBorder', '--preset-terminal-border'],
  ['textPrimary', '--preset-text'],
  ['textSecondary', '--preset-text-secondary'],
  ['textMuted', '--preset-text-muted'],
  ['accent', '--preset-accent'],
  ['accentContrast', '--preset-accent-contrast'],
  ['border', '--preset-border'],
  ['borderSubtle', '--preset-border-subtle'],
  ['borderStrong', '--preset-border-strong'],
  ['badgeBg', '--preset-badge-bg'],
  ['badgeText', '--preset-badge-text'],
];

function presetCssBlock(id: ThemePresetId): string {
  const marker = `html[data-resolved-scheme='dark'][data-theme-preset='${id}'] {`;
  const start = WORKBENCH_CSS.indexOf(marker);
  expect(start, `missing CSS block for ${id}`).toBeGreaterThan(-1);
  const end = WORKBENCH_CSS.indexOf('}', start);
  return WORKBENCH_CSS.slice(start, end);
}

describe('theme preset registry', () => {
  it('ships Default plus three distinct curated dark palettes (not 15+ theme bloat)', () => {
    expect(THEME_PRESETS.map((preset) => preset.id)).toEqual(['default', 'midnight', 'graphite', 'warm']);
    expect(THEME_PRESET_IDS).toEqual(['default', 'midnight', 'graphite', 'warm']);
    expect(DEFAULT_THEME_PRESET).toBe('default');
    for (const preset of THEME_PRESETS) {
      expect(preset.label.trim().length).toBeGreaterThan(0);
      expect(preset.description.trim().length).toBeGreaterThan(0);
      expect(preset.scheme).toBe('dark');
      expect(preset.swatches).toHaveLength(4);
      for (const swatch of preset.swatches) {
        expect(swatch).toMatch(/^#[0-9a-f]{6}$/);
      }
      expect(Object.keys(preset.tokens).length).toBeGreaterThanOrEqual(25);
    }
    // Distinct palettes — every dark preset changes all primary surfaces, not
    // just an accent.
    const surfaceKeys = ['shell', 'panel', 'card', 'input', 'elevated', 'code', 'codeHead', 'inlineCode'] as const;
    for (const key of surfaceKeys) {
      const values = THEME_PRESETS.map((preset) => preset.tokens[key]);
      expect(new Set(values).size, `${key} should differ across presets`).toBe(THEME_PRESETS.length);
    }
    // All four presets have distinct accents (Default is monochrome).
    expect(new Set(THEME_PRESETS.map((preset) => preset.tokens.accent)).size).toBe(4);
  });

  it('validates unknown preset ids back to Default', () => {
    expect(normalizeThemePreset('midnight')).toBe('midnight');
    expect(normalizeThemePreset('graphite')).toBe('graphite');
    expect(normalizeThemePreset('warm')).toBe('warm');
    expect(normalizeThemePreset('default')).toBe('default');
    expect(normalizeThemePreset('neon')).toBe('default');
    expect(normalizeThemePreset('')).toBe('default');
    expect(normalizeThemePreset(null)).toBe('default');
    expect(normalizeThemePreset(42)).toBe('default');
    expect(isThemePresetId('midnight')).toBe(true);
    expect(isThemePresetId('neon')).toBe(false);
    expect(themePreset('neon').id).toBe('default');
    expect(themePreset('warm').label).toBe('Warm');
  });
});

describe('real palettes mirrored by workbench.css', () => {
  it('defines every token in the CSS preset block and never overrides Default', () => {
    // Default is the untouched Codex Dark baseline: no preset token block.
    expect(WORKBENCH_CSS).not.toContain("html[data-resolved-scheme='dark'][data-theme-preset='default'] {");
    for (const preset of THEME_PRESETS.filter((entry) => entry.id !== 'default')) {
      const block = presetCssBlock(preset.id);
      for (const [token, cssVar] of CSS_TOKEN_VARS) {
        const value = preset.tokens[token] as string;
        expect(block, `${preset.id} ${cssVar}`).toContain(`${cssVar}: ${value};`);
      }
    }
  });

  it('remaps the shared surface/text/border variables for every non-default dark preset only', () => {
    expect(WORKBENCH_CSS).toContain(
      "html[data-resolved-scheme='dark'][data-theme-preset]:not([data-theme-preset='default'])",
    );
    // Light-scoped rules outrank nothing here: presets are gated on dark.
    expect(WORKBENCH_CSS).toContain("--surface-sidebar: var(--preset-shell);");
    expect(WORKBENCH_CSS).toContain("--surface-card: var(--preset-card);");
    expect(WORKBENCH_CSS).toContain("--text-primary: var(--preset-text);");
    expect(WORKBENCH_CSS).toContain("--border: var(--preset-border);");
    // Coverage for the components that hardcode dark hexes in the base CSS.
    for (const selector of [
      '.workspace.panel-shell',
      '.md-code',
      '.md-code-head',
      '.md-body code',
      '.diff-file-head',
      '.diff-hunk-head',
      '.review-diff-head',
      '.review-row.is-active',
      '.terminal-panel',
      '.terminal-tabstrip',
      '.terminal-panes',
      '.project-menu',
      '.palette-panel',
      '.model-picker-panel',
      '.toast',
      '.settings-tab.is-active',
      '.composer-send',
      '.inspector-panel',
    ]) {
      const rule = `[data-theme-preset]:not([data-theme-preset='default']) ${selector}`;
      expect(WORKBENCH_CSS, `missing preset override for ${selector}`).toContain(rule);
    }
  });

  it('keeps Light-mode code blocks on a light surface with a light Shiki theme (T40)', () => {
    // The high-contrast light theme is loaded and selected for light; the old
    // light CSS that kept fenced code dark is overridden later by light-surface
    // rules. High-contrast keeps every syntax token >= 4.5:1 on the white code
    // surface (github-light's orange only reaches ~3.5:1).
    expect(LIGHT_CODE_THEME).toBe('github-light-high-contrast');
    expect(HIGHLIGHT_SOURCE).toContain("import('@shikijs/themes/github-light-high-contrast')");
    for (const theme of ['houston', 'tokyo-night', 'github-dark', 'gruvbox-dark-medium', 'github-light-high-contrast']) {
      expect(HIGHLIGHT_SOURCE).toContain(`import('@shikijs/themes/${theme}')`);
    }
    const lightCode = WORKBENCH_CSS.lastIndexOf("html[data-resolved-scheme='light'] .md-code {");
    const darkLegacy = WORKBENCH_CSS.indexOf("html[data-resolved-scheme='light'] .md-code { background: #1b1a18;");
    expect(lightCode).toBeGreaterThan(darkLegacy);
    expect(WORKBENCH_CSS.slice(lightCode, lightCode + 120)).toContain('background: #ffffff;');
  });
});

describe('WCAG-ish contrast', () => {
  it('computes relative luminance and contrast ratios correctly', () => {
    expect(relativeLuminance('#000000')).toBe(0);
    expect(relativeLuminance('#ffffff')).toBeCloseTo(1, 5);
    expect(contrastRatio('#000000', '#ffffff')).toBeCloseTo(21, 3);
    expect(contrastRatio('#777777', '#777777')).toBeCloseTo(1, 5);
    // Unknown colours parse as black (luminance 0); never throw.
    expect(contrastRatio('not-a-colour', '#ffffff')).toBeCloseTo(21, 3);
  });

  it('keeps primary, secondary and muted text readable (>= 4.5:1) on every preset surface', () => {
    for (const preset of THEME_PRESETS) {
      const tokens = preset.tokens;
      for (const surface of THEME_TEXT_SURFACES) {
        const background = tokens[surface] as string;
        for (const text of ['textPrimary', 'textSecondary', 'textMuted'] as const) {
          const ratio = contrastRatio(tokens[text], background);
          expect(
            ratio,
            `${preset.id}: ${text} on ${surface} (${tokens[text]} on ${background})`,
          ).toBeGreaterThanOrEqual(4.5);
        }
      }
    }
  });

  it('keeps accents/buttons/badges/borders usable (accent text >= 4.5, accent vs panel >= 3, strong borders >= 2)', () => {
    for (const preset of THEME_PRESETS) {
      const tokens = preset.tokens;
      expect(
        contrastRatio(tokens.accentContrast, tokens.accent),
        `${preset.id}: accent button text`,
      ).toBeGreaterThanOrEqual(4.5);
      expect(
        contrastRatio(tokens.accent, tokens.panel),
        `${preset.id}: accent vs panel`,
      ).toBeGreaterThanOrEqual(3);
      expect(
        contrastRatio(tokens.borderStrong, tokens.panel),
        `${preset.id}: strong border vs panel`,
      ).toBeGreaterThanOrEqual(2);
      expect(
        contrastRatio(tokens.badgeText, tokens.badgeBg),
        `${preset.id}: badge text`,
      ).toBeGreaterThanOrEqual(4.5);
      // Dividers stay perceptible against the panel (subtle by design).
      expect(
        contrastRatio(tokens.border, tokens.panel),
        `${preset.id}: border vs panel`,
      ).toBeGreaterThanOrEqual(1.3);
      // Terminal chrome/canvas text is readable too.
      expect(
        contrastRatio(tokens.textPrimary, tokens.terminalBg),
        `${preset.id}: terminal foreground`,
      ).toBeGreaterThanOrEqual(4.5);
    }
    // The light Daylight terminal palette is light + readable.
    expect(LIGHT_TERMINAL_THEME.background).toBe('#fbfaf7');
    expect(contrastRatio(LIGHT_TERMINAL_THEME.foreground ?? '', LIGHT_TERMINAL_THEME.background ?? '')).toBeGreaterThanOrEqual(4.5);
  });
});

describe('Shiki theme chooser (scheme + preset)', () => {
  it('always chooses a light syntax theme for Light and a palette-matched dark theme otherwise', () => {
    for (const preset of THEME_PRESET_IDS) {
      expect(shikiThemeFor('light', preset)).toBe('github-light-high-contrast');
    }
    expect(shikiThemeFor('dark', 'default')).toBe('houston');
    expect(shikiThemeFor('dark', 'midnight')).toBe('tokyo-night');
    expect(shikiThemeFor('dark', 'graphite')).toBe('github-dark');
    expect(shikiThemeFor('dark', 'warm')).toBe('gruvbox-dark-medium');
    // Unknown/corrupt preset → Default's theme.
    expect(shikiThemeFor('dark', 'neon')).toBe('houston');
    expect(shikiThemeFor('dark', undefined)).toBe('houston');
  });

  it('reads current scheme/preset from the root dataset and resolves System', () => {
    expect(currentResolvedScheme({ dataset: { resolvedScheme: 'light' } } as unknown as HTMLElement)).toBe('light');
    expect(currentResolvedScheme({ dataset: {} } as unknown as HTMLElement)).toBe('dark');
    expect(currentThemePreset({ dataset: { themePreset: 'warm' } } as unknown as HTMLElement)).toBe('warm');
    expect(currentThemePreset({ dataset: { themePreset: 'bogus' } } as unknown as HTMLElement)).toBe('default');
    expect(
      currentShikiTheme({ dataset: { resolvedScheme: 'light', themePreset: 'warm' } } as unknown as HTMLElement),
    ).toBe('github-light-high-contrast');
    expect(
      currentShikiTheme({ dataset: { resolvedScheme: 'dark', themePreset: 'midnight' } } as unknown as HTMLElement),
    ).toBe('tokyo-night');
    expect(currentShikiTheme({ dataset: {} } as unknown as HTMLElement)).toBe('houston');
    expect(resolveScheme('system', true)).toBe('light');
    expect(resolveScheme('system', false)).toBe('dark');
    expect(resolveScheme('light', false)).toBe('light');
    expect(resolveScheme('dark', true)).toBe('dark');
  });
});

describe('xterm terminal themes', () => {
  it('keeps the exact pre-T40 Default/Dark theme and Light theme', () => {
    const darkDefault = terminalThemeFor('dark', 'default');
    expect(darkDefault).toMatchObject({
      background: '#0d0d0d',
      foreground: '#e8e8e8',
      cursor: '#e8e8e8',
      cursorAccent: '#0d0d0d',
      selectionBackground: 'rgba(255, 255, 255, 0.24)',
      black: '#1f1f1f',
      red: '#e06c75',
      blue: '#61afef',
    });
    expect(terminalThemeFor('light', 'midnight')).toEqual(LIGHT_TERMINAL_THEME);
    // Invalid preset falls back to the Default terminal theme.
    expect(terminalThemeFor('dark', 'neon')).toEqual(darkDefault);
  });

  it('uses each dark preset palette for the terminal canvas, cursor, selection and black', () => {
    for (const preset of THEME_PRESETS.filter((entry) => entry.id !== 'default')) {
      const theme = terminalThemeFor('dark', preset.id);
      expect(theme.background).toBe(preset.tokens.terminalBg);
      expect(theme.foreground).toBe(preset.tokens.textPrimary);
      expect(theme.cursor).toBe(preset.tokens.textPrimary);
      expect(theme.cursorAccent).toBe(preset.tokens.terminalBg);
      expect(theme.black).toBe(preset.tokens.terminalBlack);
      expect(theme.selectionBackground).toBeTruthy();
      // ANSI colours remain present for preset terminals.
      expect(theme.red).toBe('#e06c75');
      expect(theme.brightWhite).toBe('#ffffff');
      // Distinct canvases per preset.
      expect(theme.background).not.toBe('#0d0d0d');
    }
  });
});
