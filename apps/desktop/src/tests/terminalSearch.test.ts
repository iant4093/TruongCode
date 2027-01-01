// T103 — pure helpers for the terminal search bar: fixed Mod+F chord, regex
// validation, Enter/arrow direction mapping, match-count status copy, addon
// options and Dark/Light highlight decorations (with a contrast check).

import { describe, expect, it, vi } from 'vitest';

import type { TerminalShortcutEvent } from '../lib/terminal';
import { effectiveKeymap } from '../lib/keymap';
import {
  EMPTY_TERMINAL_SEARCH_RESULT,
  TERMINAL_SEARCH_DEFAULT_FLAGS,
  TERMINAL_SEARCH_HIGHLIGHT_LIMIT,
  isTerminalSearchShortcut,
  matchesTerminalFind,
  terminalFindBindings,
  terminalSearchDecorations,
  terminalSearchDecorationsForPalette,
  terminalSearchDirectionForKey,
  terminalSearchOptions,
  terminalSearchShortcutLabel,
  terminalSearchStatus,
  terminalSelectionQuery,
  validateTerminalSearchQuery,
  type TerminalSearchKeyEvent,
} from '../lib/terminalSearch';
import { terminalPaletteTheme } from '../lib/terminalPalette';

function key(overrides: Partial<TerminalShortcutEvent> = {}): TerminalShortcutEvent {
  return {
    key: '',
    code: '',
    metaKey: false,
    ctrlKey: false,
    altKey: false,
    shiftKey: false,
    ...overrides,
  };
}

function keyEvent(overrides: Partial<TerminalSearchKeyEvent> = {}): TerminalSearchKeyEvent {
  return {
    key: '',
    shiftKey: false,
    metaKey: false,
    ctrlKey: false,
    altKey: false,
    ...overrides,
  };
}

/** WCAG relative luminance for a `#rrggbb` color. */
function luminance(hex: string): number {
  const value = hex.replace('#', '');
  const channels = [0, 2, 4].map((offset) => {
    const channel = parseInt(value.slice(offset, offset + 2), 16) / 255;
    return channel <= 0.03928 ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * (channels[0] ?? 0) + 0.7152 * (channels[1] ?? 0) + 0.0722 * (channels[2] ?? 0);
}

function contrast(foreground: string, background: string): number {
  const a = luminance(foreground);
  const b = luminance(background);
  const lighter = Math.max(a, b);
  const darker = Math.min(a, b);
  return (lighter + 0.05) / (darker + 0.05);
}

describe('visible terminal selection', () => {
  function example(text: string) {
    const range = { start: { x: 1, y: 15 }, end: { x: 4, y: 15 } };
    const settings = { wrapped: true, concealed: false };
    const getSelection = vi.fn(() => text);
    const getCell = vi.fn(() => ({ isInvisible: () => settings.concealed ? 1 : 0 }));
    const active = { viewportY: 15, getLine: () => ({ isWrapped: settings.wrapped, getCell }) };
    const term = {
      rows: 5, cols: 120, buffer: { active }, getSelection, getSelectionPosition: () => range,
    };
    const read = () => terminalSelectionQuery(term as unknown as Parameters<typeof terminalSelectionQuery>[0]);
    return { range, settings, read, getSelection, getCell };
  }

  it('keeps spaces, punctuation and up to 200 bytes of Unicode across soft wraps', () => {
    const sample = '🪴'.repeat(50);
    expect(example(sample).read()).toBe(sample);
    expect(example(sample + 'a').read()).toBeNull();
    const wrapped = example(' literal [a-z]* 👩‍💻 ');
    wrapped.range.start.x = 117;
    wrapped.range.end.y++;
    expect(wrapped.read()).toBe(' literal [a-z]* 👩‍💻 ');
    expect(wrapped.getCell).toHaveBeenCalledTimes(7);
  });

  it.each(['', '   ', 'a\nb', 'x\ry', 'a\tb', '\u2028', 'one\u2029two', 'x\u202ey', 'x\u200by', '\udfff',
    '\u200d', '\u2800', '\u00ad'])(
    'rejects empty, multiline and hidden selections (%#)', text => {
      expect(example(text).read()).toBeNull();
    },
  );

  it.each(['offscreen', 'partial', 'concealed', 'multiple', 'reversed', 'invalid', 'unbounded'])(
    'does not extract terminal text when a selected range is %s', kind => {
      const { range, settings, read, getSelection, getCell } = example('must stay in pane');
      switch (kind) {
        case 'offscreen': range.start.y--; break;
        case 'partial': range.end.y = 20; break;
        case 'concealed': settings.concealed = true; break;
        case 'multiple': range.end.y++; settings.wrapped = false; break;
        case 'reversed': range.end.x = 0; break;
        case 'invalid': range.start.x = Number.NaN; break;
        case 'unbounded': range.end.y = 19; break;
      }
      expect(read()).toBeNull();
      expect(getSelection).not.toHaveBeenCalled();
      if (kind === 'unbounded') expect(getCell).not.toHaveBeenCalled();
    },
  );
});

describe('terminal Find bindings', () => {
  const ctrl = { key: 'f', code: 'KeyF', ctrlKey: true, altKey: false, shiftKey: false, metaKey: false };
  const cmd = { ...ctrl, ctrlKey: false, metaKey: true };
  it.each([false, true])('keeps terminal and toolbar shortcuts distinct (Mac %s)', (mac) => {
    const map = terminalFindBindings(mac, effectiveKeymap({}, mac));
    const primary = mac ? cmd : ctrl;
    expect(matchesTerminalFind(primary, map, 'normal')).toBe(true);
    expect(matchesTerminalFind(primary, map, 'controls')).toBe(true);
    expect(matchesTerminalFind(ctrl, map, 'alternate')).toBe(false);
    expect(matchesTerminalFind({ ...primary, key: 'а' }, map, 'normal')).toBe(true);
    for (const surface of ['alternate', 'normal', 'controls'] as const) {
      expect(matchesTerminalFind({ ...primary, shiftKey: true }, map, surface)).toBe(true);
      for (const input of [{ isComposing: true }, { key: 'Dead' }, { keyCode: 229 },
        { key: 'Process' }, { getModifierState: () => true }, { altKey: true }]) {
        expect(matchesTerminalFind({ ...primary, shiftKey: true, ...input }, map, surface)).toBe(false);
      }
    }
    expect(terminalSearchShortcutLabel(mac, map.alternate)).toBe(mac ? '⇧⌘F' : 'Ctrl+Shift+F');
  });

  it('honors explicit, disabled and multi-stroke bindings without leaking to the default action', () => {
    const custom = terminalFindBindings(false, effectiveKeymap({ findInSession: ['F8'] }, false));
    const disabled = terminalFindBindings(false, effectiveKeymap({ findInSession: [] }, false));
    const sequence = terminalFindBindings(false, effectiveKeymap({ findInSession: ['F8 F9'] }, false));
    const stroke = { ...ctrl, ctrlKey: false, key: 'F8', code: 'F8' };
    for (const surface of ['normal', 'alternate', 'controls'] as const) {
      expect(matchesTerminalFind(stroke, custom, surface)).toBe(true);
      expect(terminalSearchShortcutLabel(false, custom[surface])).toBe('F8');
      for (const map of [custom, disabled, sequence]) {
        expect(matchesTerminalFind(ctrl, map, surface)).toBe(false);
        expect(matchesTerminalFind({ ...ctrl, shiftKey: true }, map, surface)).toBe(false);
      }
      expect(terminalSearchShortcutLabel(false, disabled[surface])).toBe('');
      expect(matchesTerminalFind(stroke, sequence, surface)).toBe(false);
    }
  });

  it('respects explicit reassignment and the terminal leader without using shell editing chords', () => {
    const reassigned = terminalFindBindings(false, effectiveKeymap({
      searchSessions: [], newTerminal: ['Mod+Shift+F'],
    }, false));
    expect(matchesTerminalFind({ ...ctrl, shiftKey: true }, reassigned, 'alternate')).toBe(false);
    const leader = terminalFindBindings(false, effectiveKeymap({ terminalLeader: ['F2'] }, false));
    expect(matchesTerminalFind(ctrl, leader, 'normal')).toBe(false);
    expect(matchesTerminalFind({ ...ctrl, shiftKey: true }, leader, 'normal')).toBe(true);
    expect(matchesTerminalFind(ctrl, leader, 'controls')).toBe(true);
    const control = terminalFindBindings(true, effectiveKeymap({ findInSession: ['Ctrl+F'] }, true));
    expect(matchesTerminalFind(ctrl, control, 'normal')).toBe(false);
  });

  it.each([false, true])('does not advertise character-entry bindings as terminal commands (Mac %s)', (mac) => {
    const input = mac ? 'Alt+F' : 'Mod+Alt+F';
    const map = effectiveKeymap({ findInSession: [input, 'F8'] }, mac);
    expect(map.bindings.findInSession).toContain(input);
    const keys = terminalFindBindings(mac, map);
    expect(keys.alternate).toEqual(['F8']);
    expect(keys.normal).toEqual(['F8']);
    expect(matchesTerminalFind({ ...ctrl, ctrlKey: !mac, altKey: true }, keys, 'normal')).toBe(false);
  });
});

describe('terminalSearch — T103 pure helpers', () => {
  it('labels the fixed terminal search chord per platform', () => {
    expect(terminalSearchShortcutLabel(true)).toBe('⌘F');
    expect(terminalSearchShortcutLabel(false)).toBe('Ctrl+F');
  });

  it('matches only ⌘F on macOS and only Ctrl+F elsewhere (no Alt/Shift/Ctrl variants)', () => {
    // macOS: ⌘F opens; Ctrl+F stays the shell's forward-char; other chords pass.
    expect(isTerminalSearchShortcut(key({ key: 'f', code: 'KeyF', metaKey: true }), true)).toBe(true);
    expect(isTerminalSearchShortcut(key({ key: 'f', ctrlKey: true }), true)).toBe(false);
    expect(isTerminalSearchShortcut(key({ key: 'f', metaKey: true, ctrlKey: true }), true)).toBe(false);
    expect(isTerminalSearchShortcut(key({ key: 'F', metaKey: true, shiftKey: true }), true)).toBe(false);
    expect(isTerminalSearchShortcut(key({ key: 'ƒ', metaKey: true, altKey: true }), true)).toBe(false);
    expect(isTerminalSearchShortcut(key({ key: 'f' }), true)).toBe(false);
    expect(isTerminalSearchShortcut(key({ key: 'j', metaKey: true }), true)).toBe(false);

    // Windows/Linux: Ctrl+F opens; ⌘F is not a thing there.
    expect(isTerminalSearchShortcut(key({ key: 'f', code: 'KeyF', ctrlKey: true }), false)).toBe(true);
    expect(isTerminalSearchShortcut(key({ key: 'f', metaKey: true }), false)).toBe(false);
    expect(isTerminalSearchShortcut(key({ key: 'f', ctrlKey: true, shiftKey: true }), false)).toBe(false);
    expect(isTerminalSearchShortcut(key({ key: 'f', ctrlKey: true, altKey: true }), false)).toBe(false);
    expect(isTerminalSearchShortcut(key({ key: 'f', ctrlKey: true, metaKey: true }), false)).toBe(false);
    expect(isTerminalSearchShortcut(key({ key: 'a', ctrlKey: true }), false)).toBe(false);
  });

  it('falls back to the physical KeyF code (Caps Lock / keyboard layout)', () => {
    expect(isTerminalSearchShortcut(key({ key: '', code: 'KeyF', ctrlKey: true }), false)).toBe(true);
    expect(isTerminalSearchShortcut(key({ key: '', code: 'KeyF', metaKey: true }), true)).toBe(true);
    expect(isTerminalSearchShortcut(key({ key: '', code: 'KeyF' }), false)).toBe(false);
  });

  it('validates regex queries before they reach the addon and never rejects plain text', () => {
    expect(validateTerminalSearchQuery('[', false)).toBeNull();
    expect(validateTerminalSearchQuery('foo(bar', false)).toBeNull();
    expect(validateTerminalSearchQuery('', true)).toBeNull();
    expect(validateTerminalSearchQuery('[', true)).toBe('Invalid regex');
    expect(validateTerminalSearchQuery('foo(', true)).toBe('Invalid regex');
    expect(validateTerminalSearchQuery('*', true)).toBe('Invalid regex');
    expect(validateTerminalSearchQuery('fo+\\d{2}', true)).toBeNull();
    expect(validateTerminalSearchQuery('error|warn', true)).toBeNull();
  });

  it('maps Enter/ArrowDown to next and Shift+Enter/ArrowUp to previous', () => {
    expect(terminalSearchDirectionForKey(keyEvent({ key: 'Enter' }))).toBe('next');
    expect(terminalSearchDirectionForKey(keyEvent({ key: 'Enter', shiftKey: true }))).toBe('previous');
    expect(terminalSearchDirectionForKey(keyEvent({ key: 'ArrowDown' }))).toBe('next');
    expect(terminalSearchDirectionForKey(keyEvent({ key: 'ArrowUp' }))).toBe('previous');
    expect(terminalSearchDirectionForKey(keyEvent({ key: 'ArrowUp', shiftKey: true }))).toBe('previous');
    // Modified chords and unrelated keys are left to the input/browser.
    expect(terminalSearchDirectionForKey(keyEvent({ key: 'Enter', metaKey: true }))).toBeNull();
    expect(terminalSearchDirectionForKey(keyEvent({ key: 'Enter', ctrlKey: true }))).toBeNull();
    expect(terminalSearchDirectionForKey(keyEvent({ key: 'Enter', altKey: true }))).toBeNull();
    expect(terminalSearchDirectionForKey(keyEvent({ key: 'ArrowDown', ctrlKey: true }))).toBeNull();
    expect(terminalSearchDirectionForKey(keyEvent({ key: 'Escape' }))).toBeNull();
    expect(terminalSearchDirectionForKey(keyEvent({ key: 'a' }))).toBeNull();
  });

  it('formats the match count: empty, no matches, one-based index, capped index and errors', () => {
    expect(terminalSearchStatus('', EMPTY_TERMINAL_SEARCH_RESULT, null)).toEqual({
      text: 'Type to search',
      tone: 'idle',
    });
    expect(terminalSearchStatus('needle', EMPTY_TERMINAL_SEARCH_RESULT, null)).toEqual({
      text: 'No matches',
      tone: 'no-match',
    });
    expect(terminalSearchStatus('needle', { resultIndex: 0, resultCount: 3 }, null)).toEqual({
      text: '1 / 3',
      tone: 'match',
    });
    expect(terminalSearchStatus('needle', { resultIndex: 2, resultCount: 3 }, null)).toEqual({
      text: '3 / 3',
      tone: 'match',
    });
    // Defensive clamp for an out-of-range index from a custom addon.
    expect(terminalSearchStatus('needle', { resultIndex: 9, resultCount: 3 }, null).text).toBe('3 / 3');
    // Negative/zero counts are always "No matches".
    expect(terminalSearchStatus('needle', { resultIndex: 0, resultCount: 0 }, null).text).toBe('No matches');
    expect(terminalSearchStatus('needle', { resultIndex: -1, resultCount: -2 }, null).text).toBe('No matches');
    // An invalid regex wins over any stale count.
    expect(terminalSearchStatus('needle', { resultIndex: 0, resultCount: 3 }, 'Invalid regex')).toEqual({
      text: 'Invalid regex',
      tone: 'error',
    });
    // Whitespace is a real query (not trimmed to empty).
    expect(terminalSearchStatus('   ', EMPTY_TERMINAL_SEARCH_RESULT, null).text).toBe('No matches');
  });

  it('distinguishes a lower bound at the highlight limit from an exact total below it', () => {
    const status = (resultIndex: number, resultCount: number) =>
      terminalSearchStatus('needle', { resultIndex, resultCount }, null);
    expect(status(998, 999)).toEqual({ text: '999 / 999', tone: 'match' });
    expect(status(-1, 999)).toEqual({ text: '999 matches', tone: 'match' });
    expect(status(0, 1000)).toEqual({ text: '1 / 1000+', tone: 'match' });
    expect(status(999, 1000)).toEqual({ text: '1000 / 1000+', tone: 'match' });
    // The addon can step beyond the highlighted hits but cannot report an index there.
    expect(status(-1, 1000)).toEqual({ text: '1000+ matches', tone: 'match' });
    expect(status(49999, 1000)).toEqual({ text: '1000+ matches', tone: 'match' });
    expect(status(-1, 50000)).toEqual({ text: '50000+ matches', tone: 'match' });
    for (const invalid of [-7, NaN, Infinity, -Infinity, 0.5, Number.MAX_SAFE_INTEGER + 1]) {
      expect(status(invalid, 1).text).toBe('1 match');
      expect(status(invalid, 8).text).toBe('8 matches');
      expect(status(invalid, 1000).text).toBe('1000+ matches');
      expect(status(0, invalid).text).toBe('No matches');
    }
  });

  it('builds SearchAddon options with the addon toggles and decorations always enabled', () => {
    const options = terminalSearchOptions(
      { caseSensitive: true, regex: true, wholeWord: true },
      'dark',
    );
    expect(options.caseSensitive).toBe(true);
    expect(options.regex).toBe(true);
    expect(options.wholeWord).toBe(true);
    expect(options.decorations).toEqual(terminalSearchDecorations('dark'));
    // Decorations are required for the addon to highlight and emit counts.
    expect(options.decorations).toBeDefined();
    expect('incremental' in options).toBe(false);

    const defaults = terminalSearchOptions(TERMINAL_SEARCH_DEFAULT_FLAGS, 'light');
    expect(defaults.caseSensitive).toBe(false);
    expect(defaults.regex).toBe(false);
    expect(defaults.wholeWord).toBe(false);
    expect(defaults.decorations).toEqual(terminalSearchDecorations('light'));
    expect(TERMINAL_SEARCH_DEFAULT_FLAGS).toEqual({
      caseSensitive: false,
      regex: false,
      wholeWord: false,
    });
    // Addon default highlight cap stays the documented 1000.
    expect(TERMINAL_SEARCH_HIGHLIGHT_LIMIT).toBe(1000);
  });

  it('provides distinct #RRGGBB Dark/Light decorations with readable active matches', () => {
    const dark = terminalSearchDecorations('dark');
    const light = terminalSearchDecorations('light');
    expect(dark).not.toEqual(light);
    for (const decorations of [dark, light]) {
      for (const value of Object.values(decorations)) {
        expect(value).toMatch(/^#[0-9a-f]{6}$/i);
      }
      // Match and active match are visually distinct (background + border).
      expect(decorations.activeMatchBackground).not.toBe(decorations.matchBackground);
      expect(decorations.activeMatchBorder).not.toBe(decorations.matchBorder);
    }
    // The terminal foreground stays readable on both highlight backgrounds.
    expect(contrast('#e8e8e8', dark.matchBackground)).toBeGreaterThanOrEqual(4.5);
    expect(contrast('#e8e8e8', dark.activeMatchBackground)).toBeGreaterThanOrEqual(4.5);
    expect(contrast('#22211d', light.matchBackground)).toBeGreaterThanOrEqual(4.5);
    expect(contrast('#22211d', light.activeMatchBackground)).toBeGreaterThanOrEqual(4.5);
  });

  it('T114: resolves search decorations for the actual palette (auto by scheme, explicit pinned, High contrast distinct)', () => {
    const dark = terminalSearchDecorations('dark');
    const light = terminalSearchDecorations('light');
    // auto follows the resolved app scheme.
    expect(terminalSearchDecorationsForPalette('auto', 'dark')).toEqual(dark);
    expect(terminalSearchDecorationsForPalette('auto', 'light')).toEqual(light);
    // Explicit palettes stay pinned when the app scheme is the opposite one.
    expect(terminalSearchDecorationsForPalette('dark', 'light')).toEqual(dark);
    expect(terminalSearchDecorationsForPalette('light', 'dark')).toEqual(light);
    // High contrast has its own bright decorations regardless of scheme.
    const highContrast = terminalSearchDecorationsForPalette('high-contrast', 'dark');
    expect(highContrast).toEqual(terminalSearchDecorationsForPalette('high-contrast', 'light'));
    expect(highContrast).not.toEqual(dark);
    expect(highContrast).not.toEqual(light);
    // Corrupt/missing palettes fall back to auto (scheme-based).
    expect(terminalSearchDecorationsForPalette('neon', 'light')).toEqual(light);
    expect(terminalSearchDecorationsForPalette(undefined, 'dark')).toEqual(dark);

    // The addon options carry the palette-aware decorations (third argument);
    // the T103 two-argument form still follows the scheme.
    const flags = { caseSensitive: true, regex: false, wholeWord: true };
    expect(terminalSearchOptions(flags, 'dark').decorations).toEqual(dark);
    expect(terminalSearchOptions(flags, 'light').decorations).toEqual(light);
    expect(terminalSearchOptions(flags, 'dark', 'high-contrast').decorations).toEqual(highContrast);
    expect(terminalSearchOptions(flags, 'dark', 'light').decorations).toEqual(light);
    expect(terminalSearchOptions(flags, 'light', 'dark').decorations).toEqual(dark);
    expect(terminalSearchOptions(flags, 'dark', 'auto').decorations).toEqual(dark);
  });

  it('T114: keeps search highlights readable and visible on Dark, Light and High contrast', () => {
    const paletteForegrounds: Record<string, string> = {
      dark: terminalPaletteTheme('dark', 'dark').foreground as string,
      light: terminalPaletteTheme('light', 'light').foreground as string,
      'high-contrast': terminalPaletteTheme('high-contrast', 'light').foreground as string,
    };
    const paletteBackgrounds: Record<string, string> = {
      dark: terminalPaletteTheme('dark', 'dark').background as string,
      light: terminalPaletteTheme('light', 'light').background as string,
      'high-contrast': terminalPaletteTheme('high-contrast', 'light').background as string,
    };
    for (const id of ['dark', 'light', 'high-contrast'] as const) {
      const decorations = terminalSearchDecorationsForPalette(id, 'dark');
      for (const value of Object.values(decorations)) {
        expect(value, `${id} decoration`).toMatch(/^#[0-9a-f]{6}$/i);
      }
      // Match and active match stay visually distinct (fills + borders).
      expect(decorations.activeMatchBackground).not.toBe(decorations.matchBackground);
      expect(decorations.activeMatchBorder).not.toBe(decorations.matchBorder);
      // The terminal foreground stays readable on both highlight fills.
      expect(
        contrast(paletteForegrounds[id]!, decorations.matchBackground),
        `${id} fg on match`,
      ).toBeGreaterThanOrEqual(4.5);
      expect(
        contrast(paletteForegrounds[id]!, decorations.activeMatchBackground),
        `${id} fg on active match`,
      ).toBeGreaterThanOrEqual(4.5);
      // Borders remain visible against their fill.
      expect(contrast(decorations.matchBorder, decorations.matchBackground)).toBeGreaterThanOrEqual(2.5);
      expect(contrast(decorations.activeMatchBorder, decorations.activeMatchBackground)).toBeGreaterThanOrEqual(2.5);
      // The active match is a stronger highlight than a passive match.
      expect(contrast(decorations.activeMatchBackground, decorations.matchBackground)).toBeGreaterThanOrEqual(1.2);
      const matchOnCanvas = contrast(decorations.matchBackground, paletteBackgrounds[id]!);
      const activeOnCanvas = contrast(decorations.activeMatchBackground, paletteBackgrounds[id]!);
      expect(activeOnCanvas).toBeGreaterThan(matchOnCanvas);
      if (id === 'high-contrast') {
        // On the black canvas both fills clear 3:1 as non-text indicators.
        expect(matchOnCanvas).toBeGreaterThanOrEqual(3);
        expect(activeOnCanvas).toBeGreaterThanOrEqual(3);
      } else {
        expect(matchOnCanvas).toBeGreaterThan(1.1);
      }
    }
    // High contrast decorations are brighter than the dark-palette amber.
    const highContrast = terminalSearchDecorationsForPalette('high-contrast', 'dark');
    const dark = terminalSearchDecorations('dark');
    expect(contrast(highContrast.matchBorder, '#000000')).toBeGreaterThan(
      contrast(dark.matchBorder, '#0d0d0d'),
    );
  });

});
