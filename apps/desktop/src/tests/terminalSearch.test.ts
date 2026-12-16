// T103 — pure helpers for the terminal search bar: fixed Mod+F chord, regex
// validation, Enter/arrow direction mapping, match-count status copy, addon
// options and Dark/Light highlight decorations (with a contrast check).

import { describe, expect, it } from 'vitest';

import type { TerminalShortcutEvent } from '../lib/terminal';
import {
  EMPTY_TERMINAL_SEARCH_RESULT,
  TERMINAL_SEARCH_DEFAULT_FLAGS,
  TERMINAL_SEARCH_HIGHLIGHT_LIMIT,
  isTerminalSearchShortcut,
  terminalSearchDecorations,
  terminalSearchDirectionForKey,
  terminalSearchOptions,
  terminalSearchShortcutLabel,
  terminalSearchStatus,
  validateTerminalSearchQuery,
  type TerminalSearchKeyEvent,
} from '../lib/terminalSearch';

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
    // The active match lies past the highlight limit → index -1 but count > 0.
    expect(terminalSearchStatus('needle', { resultIndex: -1, resultCount: 1000 }, null)).toEqual({
      text: '1000 matches',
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
});
