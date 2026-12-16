// T109 — pure helpers for terminal appearance preferences: curated font
// family stacks (installed fonts + fallbacks, never arbitrary CSS), line-height
// options/clamp, cursor style/blink validation, appearance normalization,
// xterm options merge, reset patch and helper copy. No DOM required.
import { describe, expect, it } from 'vitest';
import {
  DEFAULT_TERMINAL_APPEARANCE,
  DEFAULT_TERMINAL_CURSOR_BLINK,
  DEFAULT_TERMINAL_CURSOR_STYLE,
  DEFAULT_TERMINAL_FONT_FAMILY,
  TERMINAL_APPEARANCE_RESET,
  TERMINAL_APPEARANCE_RESET_NOTE,
  TERMINAL_CURSOR_BLINK_NOTE,
  TERMINAL_CURSOR_STYLE_IDS,
  TERMINAL_CURSOR_STYLE_OPTIONS,
  TERMINAL_FONT_FAMILY_IDS,
  TERMINAL_FONT_FAMILY_NOTE,
  TERMINAL_FONT_FAMILY_OPTIONS,
  TERMINAL_FONT_STACKS,
  TERMINAL_LINE_HEIGHT_DEFAULT,
  TERMINAL_LINE_HEIGHT_MAX,
  TERMINAL_LINE_HEIGHT_MIN,
  TERMINAL_LINE_HEIGHT_OPTIONS,
  TERMINAL_LINE_HEIGHT_STEP,
  clampTerminalLineHeight,
  isTerminalCursorStyle,
  isTerminalFontFamilyId,
  mergeTerminalOptions,
  normalizeTerminalAppearance,
  normalizeTerminalCursorBlink,
  normalizeTerminalCursorStyle,
  normalizeTerminalFontFamily,
  normalizeTerminalLineHeight,
  readTerminalSystemMono,
  resolveTerminalAppearance,
  terminalAppearanceIsDefault,
  terminalCursorStyleLabel,
  terminalFontFamilyLabel,
  terminalFontStack,
  terminalLineHeightLabel,
} from '../lib/terminalAppearance';

describe('T109 terminal font families (curated stacks)', () => {
  it('offers only the curated ids with System mono as the default', () => {
    expect(TERMINAL_FONT_FAMILY_IDS).toEqual([
      'system',
      'sf-mono',
      'menlo',
      'monaco',
      'jetbrains-mono',
      'fira-code',
    ]);
    expect(TERMINAL_FONT_FAMILY_OPTIONS.map(([id]) => id)).toEqual(TERMINAL_FONT_FAMILY_IDS);
    expect(TERMINAL_FONT_FAMILY_OPTIONS.map(([id, label]) => [id, label])).toEqual([
      ['system', 'System mono'],
      ['sf-mono', 'SF Mono'],
      ['menlo', 'Menlo'],
      ['monaco', 'Monaco'],
      ['jetbrains-mono', 'JetBrains Mono'],
      ['fira-code', 'Fira Code'],
    ]);
    expect(DEFAULT_TERMINAL_FONT_FAMILY).toBe('system');
    expect(DEFAULT_TERMINAL_APPEARANCE.fontFamily).toBe('system');
    expect(terminalFontFamilyLabel('menlo')).toBe('Menlo');
    expect(terminalFontFamilyLabel('jetbrains-mono')).toBe('JetBrains Mono');
    expect(TERMINAL_FONT_FAMILY_NOTE).toBe('Uses installed fonts; falls back to system mono.');
  });

  it('maps every id to a safe fixed CSS stack ending in generic monospace', () => {
    for (const id of TERMINAL_FONT_FAMILY_IDS) {
      const stack = TERMINAL_FONT_STACKS[id];
      expect(typeof stack).toBe('string');
      expect(stack.length).toBeGreaterThan(0);
      expect(stack).toMatch(/monospace$/);
      // No CSS injection vectors or arbitrary declarations in curated stacks.
      expect(stack).not.toMatch(/[;{}<>\\]/);
    }
    // The system default keeps the previous default mono rendering stack.
    expect(TERMINAL_FONT_STACKS.system).toBe('ui-monospace, SFMono-Regular, Consolas, monospace');
    expect(terminalFontStack('system')).toBe(TERMINAL_FONT_STACKS.system);
    // Curated families lead with their installed font name + safe fallbacks.
    expect(terminalFontStack('jetbrains-mono')).toBe(
      "'JetBrains Mono', 'SF Mono', Menlo, Consolas, monospace",
    );
    expect(terminalFontStack('fira-code')).toContain("'Fira Code'");
    expect(terminalFontStack('menlo')).toContain('Menlo,');
    expect(terminalFontStack('monaco')).toContain('Monaco,');
    expect(terminalFontStack('sf-mono')).toContain("'SF Mono'");
    // Curated ids ignore the live system mono stack; only `system` uses it.
    expect(terminalFontStack('system', 'SomeOtherMono, monospace')).toBe(
      'SomeOtherMono, monospace',
    );
    for (const id of TERMINAL_FONT_FAMILY_IDS) {
      if (id === 'system') continue;
      expect(terminalFontStack(id, 'SomeOtherMono, monospace')).toBe(TERMINAL_FONT_STACKS[id]);
    }
  });

  it('system resolves the live app mono stack when safe, and falls back on unsafe input', () => {
    expect(terminalFontStack('system', 'Menlo, Consolas, monospace')).toBe(
      'Menlo, Consolas, monospace',
    );
    expect(terminalFontStack('system', '  Menlo, monospace  ')).toBe('Menlo, monospace');
    expect(terminalFontStack('system', '')).toBe(TERMINAL_FONT_STACKS.system);
    expect(terminalFontStack('system', null)).toBe(TERMINAL_FONT_STACKS.system);
    // Defensive: a tampered/unsafe CSS variable can never be returned.
    for (const unsafe of [
      'Menlo; background: red',
      'Menlo} body { color: red',
      'Menlo</style><script>',
      'Menlo\\monospace',
      'Menlo\nmonospace',
      'x'.repeat(401),
    ]) {
      expect(terminalFontStack('system', unsafe)).toBe(TERMINAL_FONT_STACKS.system);
    }
    // Non-browser (node) environment falls back cleanly.
    expect(readTerminalSystemMono()).toBe(TERMINAL_FONT_STACKS.system);
  });

  it('validates only curated font family ids and rejects arbitrary names/CSS', () => {
    for (const id of TERMINAL_FONT_FAMILY_IDS) {
      expect(isTerminalFontFamilyId(id)).toBe(true);
      expect(normalizeTerminalFontFamily(id)).toBe(id);
    }
    for (const bad of [
      'Comic Sans',
      'Menlo; background:red',
      "Menlo'}",
      'url(https://evil.test/x.woff)',
      'MENLO',
      ' menlo ',
      'system-ui',
      '',
      42,
      null,
      undefined,
      {},
      ['menlo'],
    ]) {
      expect(isTerminalFontFamilyId(bad)).toBe(false);
      expect(normalizeTerminalFontFamily(bad)).toBe('system');
    }
  });
});

describe('T109 terminal line height helpers', () => {
  it('offers 1.0–1.6 in 0.1 steps with 1.2 (the previous value) as default', () => {
    expect(TERMINAL_LINE_HEIGHT_MIN).toBe(1.0);
    expect(TERMINAL_LINE_HEIGHT_MAX).toBe(1.6);
    expect(TERMINAL_LINE_HEIGHT_STEP).toBe(0.1);
    expect(TERMINAL_LINE_HEIGHT_DEFAULT).toBe(1.2);
    expect(TERMINAL_LINE_HEIGHT_OPTIONS).toEqual([1.0, 1.1, 1.2, 1.3, 1.4, 1.5, 1.6]);
    expect(DEFAULT_TERMINAL_APPEARANCE.lineHeight).toBe(1.2);
    expect(terminalLineHeightLabel(1.2)).toBe('1.2');
    expect(terminalLineHeightLabel(1)).toBe('1.0');
    expect(terminalLineHeightLabel(99)).toBe('1.6');
    expect(terminalLineHeightLabel(Number.NaN)).toBe('1.2');
  });

  it('clamps and quantizes every finite number to a selectable option', () => {
    for (const option of TERMINAL_LINE_HEIGHT_OPTIONS) {
      expect(clampTerminalLineHeight(option)).toBe(option);
      expect(TERMINAL_LINE_HEIGHT_OPTIONS).toContain(clampTerminalLineHeight(option));
    }
    expect(clampTerminalLineHeight(0.2)).toBe(1.0);
    expect(clampTerminalLineHeight(-3)).toBe(1.0);
    expect(clampTerminalLineHeight(1.04)).toBe(1.0);
    expect(clampTerminalLineHeight(1.05)).toBe(1.1);
    expect(clampTerminalLineHeight(1.26)).toBe(1.3);
    expect(clampTerminalLineHeight(1.55)).toBe(1.6);
    expect(clampTerminalLineHeight(9)).toBe(1.6);
    expect(clampTerminalLineHeight(Number.POSITIVE_INFINITY)).toBe(1.2);
    expect(clampTerminalLineHeight(Number.NEGATIVE_INFINITY)).toBe(1.2);
    expect(clampTerminalLineHeight(Number.NaN)).toBe(1.2);
  });

  it('normalizes persisted values: numbers clamp, everything else → 1.2', () => {
    expect(normalizeTerminalLineHeight(1.4)).toBe(1.4);
    expect(normalizeTerminalLineHeight(0)).toBe(1.0);
    expect(normalizeTerminalLineHeight(99)).toBe(1.6);
    expect(normalizeTerminalLineHeight(1.26)).toBe(1.3);
    for (const bad of ['1.4', null, undefined, true, false, {}, [], Number.NaN, Number.POSITIVE_INFINITY]) {
      expect(normalizeTerminalLineHeight(bad)).toBe(1.2);
    }
  });
});

describe('T109 cursor style + blink helpers', () => {
  it('offers block / bar / underline with the previous bar + blink as defaults', () => {
    expect(TERMINAL_CURSOR_STYLE_IDS).toEqual(['block', 'bar', 'underline']);
    expect(TERMINAL_CURSOR_STYLE_OPTIONS.map(([id]) => id)).toEqual(['block', 'bar', 'underline']);
    expect(DEFAULT_TERMINAL_CURSOR_STYLE).toBe('bar');
    expect(DEFAULT_TERMINAL_CURSOR_BLINK).toBe(true);
    expect(DEFAULT_TERMINAL_APPEARANCE.cursorStyle).toBe('bar');
    expect(DEFAULT_TERMINAL_APPEARANCE.cursorBlink).toBe(true);
    expect(terminalCursorStyleLabel('block')).toBe('Block');
    expect(terminalCursorStyleLabel('bar')).toBe('Bar');
    expect(terminalCursorStyleLabel('underline')).toBe('Underline');
    expect(TERMINAL_CURSOR_BLINK_NOTE).toContain('Blink the cursor');
  });

  it('validates cursor style + blink strictly and falls back to bar + true', () => {
    for (const style of ['block', 'bar', 'underline'] as const) {
      expect(isTerminalCursorStyle(style)).toBe(true);
      expect(normalizeTerminalCursorStyle(style)).toBe(style);
    }
    for (const bad of ['beam', 'BLOCK', ' bar', '', 'block;', 1, null, undefined, {}, []]) {
      expect(isTerminalCursorStyle(bad)).toBe(false);
      expect(normalizeTerminalCursorStyle(bad)).toBe('bar');
    }
    expect(normalizeTerminalCursorBlink(false)).toBe(false);
    expect(normalizeTerminalCursorBlink(true)).toBe(true);
    for (const bad of ['false', 'true', 0, 1, null, undefined, {}, []]) {
      expect(normalizeTerminalCursorBlink(bad)).toBe(true);
    }
  });
});

describe('T109 appearance normalization + xterm options merge', () => {
  it('normalizes a partial/corrupt appearance into safe defaults or clamped values', () => {
    expect(normalizeTerminalAppearance({})).toEqual({
      fontFamily: 'system',
      fontSize: 13,
      lineHeight: 1.2,
      cursorStyle: 'bar',
      cursorBlink: true,
    });
    expect(
      normalizeTerminalAppearance({
        terminalFontFamily: 'monaco',
        terminalFontSize: 17,
        terminalLineHeight: 1.35,
        terminalCursorStyle: 'underline',
        terminalCursorBlink: false,
      }),
    ).toEqual({
      fontFamily: 'monaco',
      fontSize: 17,
      lineHeight: 1.4,
      cursorStyle: 'underline',
      cursorBlink: false,
    });
    expect(
      normalizeTerminalAppearance({
        terminalFontFamily: 'evil;color:red',
        terminalFontSize: 99,
        terminalLineHeight: 9,
        terminalCursorStyle: 'beam',
        terminalCursorBlink: 'no',
      }),
    ).toEqual({
      fontFamily: 'system',
      fontSize: 20,
      lineHeight: 1.6,
      cursorStyle: 'bar',
      cursorBlink: true,
    });
  });

  it('resolves the font family to a stack and keeps the clamped appearance', () => {
    expect(
      resolveTerminalAppearance(
        {
          terminalFontFamily: 'fira-code',
          terminalFontSize: 15,
          terminalLineHeight: 1.5,
          terminalCursorStyle: 'block',
          terminalCursorBlink: false,
        },
        'Menlo, monospace',
      ),
    ).toEqual({
      fontFamily: "'Fira Code', 'SF Mono', Menlo, Consolas, monospace",
      fontSize: 15,
      lineHeight: 1.5,
      cursorStyle: 'block',
      cursorBlink: false,
    });
    expect(resolveTerminalAppearance({ terminalFontFamily: 'system' }, 'Menlo, monospace').fontFamily).toBe(
      'Menlo, monospace',
    );
    expect(resolveTerminalAppearance({}, 'Menlo, monospace').fontFamily).toBe('Menlo, monospace');
  });

  it('merges appearance over base xterm options without dropping other options', () => {
    const base = {
      allowProposedApi: true,
      macOptionIsMeta: true,
      scrollback: 5000,
      theme: { background: '#111111' },
      cursorBlink: false, // stale base value must be overridden by appearance
      fontSize: 9,
    };
    const merged = mergeTerminalOptions(
      base,
      {
        terminalFontFamily: 'jetbrains-mono',
        terminalFontSize: 16,
        terminalLineHeight: 1.3,
        terminalCursorStyle: 'underline',
        terminalCursorBlink: false,
      },
      'Menlo, monospace',
    );
    expect(merged).toEqual({
      allowProposedApi: true,
      macOptionIsMeta: true,
      scrollback: 5000,
      theme: { background: '#111111' },
      fontFamily: "'JetBrains Mono', 'SF Mono', Menlo, Consolas, monospace",
      fontSize: 16,
      lineHeight: 1.3,
      cursorStyle: 'underline',
      cursorBlink: false,
    });
    // The base object is never mutated.
    expect(base.cursorBlink).toBe(false);
    expect(base.fontSize).toBe(9);
    // Missing appearance keeps the current defaults; corrupt values normalize.
    const defaults = mergeTerminalOptions({ allowProposedApi: true }, {});
    expect(defaults).toMatchObject({
      allowProposedApi: true,
      fontFamily: TERMINAL_FONT_STACKS.system,
      fontSize: 13,
      lineHeight: 1.2,
      cursorStyle: 'bar',
      cursorBlink: true,
    });
    expect(
      mergeTerminalOptions(
        {},
        {
          terminalFontFamily: 'nope',
          terminalLineHeight: 77,
          terminalCursorStyle: 'nope',
          terminalCursorBlink: null,
          terminalFontSize: 1,
        },
        'system-ui',
      ),
    ).toMatchObject({
      fontFamily: 'system-ui',
      fontSize: 11,
      lineHeight: 1.6,
      cursorStyle: 'bar',
      cursorBlink: true,
    });
  });

  it('detects defaults for the Reset appearance button and ignores shell/font size', () => {
    expect(terminalAppearanceIsDefault({})).toBe(true);
    expect(
      terminalAppearanceIsDefault({
        terminalFontFamily: 'system',
        terminalLineHeight: 1.2,
        terminalCursorStyle: 'bar',
        terminalCursorBlink: true,
      }),
    ).toBe(true);
    expect(terminalAppearanceIsDefault({ terminalFontFamily: 'menlo' })).toBe(false);
    expect(terminalAppearanceIsDefault({ terminalLineHeight: 1.5 })).toBe(false);
    expect(terminalAppearanceIsDefault({ terminalCursorStyle: 'block' })).toBe(false);
    expect(terminalAppearanceIsDefault({ terminalCursorBlink: false })).toBe(false);
    // T114: the palette is part of the appearance reset/default check too.
    expect(terminalAppearanceIsDefault({ terminalPalette: 'auto' })).toBe(true);
    expect(terminalAppearanceIsDefault({ terminalPalette: 'high-contrast' })).toBe(false);
    expect(terminalAppearanceIsDefault({ terminalPalette: 'neon' })).toBe(true);
    // T96 fields are not part of the appearance reset/default check.
    expect(terminalAppearanceIsDefault({ terminalFontFamily: 'system', terminalFontSize: 19 })).toBe(
      true,
    );
    // Corrupt appearance values normalize to defaults → treated as default.
    expect(
      terminalAppearanceIsDefault({
        terminalFontFamily: 'bad',
        terminalLineHeight: 'bad',
        terminalCursorStyle: 'bad',
        terminalCursorBlink: 'bad',
      }),
    ).toBe(true);
  });

  it('resets font family, line height, cursor and palette (never shell or font size)', () => {
    expect(TERMINAL_APPEARANCE_RESET).toEqual({
      terminalFontFamily: 'system',
      terminalLineHeight: 1.2,
      terminalCursorStyle: 'bar',
      terminalCursorBlink: true,
      terminalPalette: 'auto',
    });
    expect(Object.keys(TERMINAL_APPEARANCE_RESET).sort()).toEqual([
      'terminalCursorBlink',
      'terminalCursorStyle',
      'terminalFontFamily',
      'terminalLineHeight',
      'terminalPalette',
    ]);
    expect(TERMINAL_APPEARANCE_RESET_NOTE).toContain('shell and font size stay as set');
    expect(TERMINAL_APPEARANCE_RESET_NOTE).toContain('color palette');
    // Applying the reset patch over non-default T96 fields leaves them alone.
    const previous = {
      terminalShell: 'zsh',
      terminalFontSize: 18,
      terminalFontFamily: 'menlo',
      terminalLineHeight: 1.5,
      terminalCursorStyle: 'block',
      terminalCursorBlink: false,
      terminalPalette: 'high-contrast',
    };
    expect({ ...previous, ...TERMINAL_APPEARANCE_RESET }).toEqual({
      terminalShell: 'zsh',
      terminalFontSize: 18,
      terminalFontFamily: 'system',
      terminalLineHeight: 1.2,
      terminalCursorStyle: 'bar',
      terminalCursorBlink: true,
      terminalPalette: 'auto',
    });
  });
});
