// T103 — pure helpers for in-panel terminal search (xterm `SearchAddon`).
//
// No React, DOM or Tauri imports here: the fixed Mod+F chord, the regex
// validation, the result-count status copy, the addon options (including the
// Dark/Light highlight decorations) and the input key mapping are unit-testable
// in isolation and shared by `TerminalPanel.tsx`.
//
// The real searching/highlighting/scrolling is done by `@xterm/addon-search`
// against the terminal buffer — nothing here fakes or filters output.

import type { ISearchOptions } from '@xterm/addon-search';
import type { Terminal } from '@xterm/xterm';
import type { ResolvedScheme } from './themes';
import type { TerminalShortcutEvent } from './terminal';
import {
  resolveTerminalPaletteId,
  type TerminalPalettePreference,
} from './terminalPalette';

/** `SearchAddon` default: at most this many matches are highlighted/counted. */
export const TERMINAL_SEARCH_HIGHLIGHT_LIMIT = 1000;

const MAX_SELECTION_BYTES = 200;

/** xterm's getSelection includes scrollback and even cells concealed by
 * SGR 8. Check the visible range and cell attributes before extracting any
 * text. Wrapped screen rows may belong to the same logical line. */
export function terminalSelectionQuery(
  term: Pick<Terminal, 'cols' | 'rows' | 'buffer' | 'getSelectionPosition' | 'getSelection'>,
): string | null {
  try {
    const range = term.getSelectionPosition();
    if (!range) return null;
    const { start, end } = range;
    const { cols, rows, buffer: { active } } = term;
    if (![start.x, start.y, end.x, end.y, cols, rows, active.viewportY].every(Number.isSafeInteger) ||
        cols <= 0 || rows <= 0 || active.viewportY < 0 || start.y < active.viewportY ||
        end.y < start.y || end.y >= active.viewportY + rows ||
        start.x < 0 || start.x >= cols || end.x < 0 || end.x > cols) return null;
    const span = (end.y - start.y) * cols + end.x - start.x;
    if (span < 1 || span > MAX_SELECTION_BYTES * 2) return null;
    for (let y = start.y; y <= end.y; y++) {
      const line = active.getLine(y);
      if (!line || (y > start.y && !line.isWrapped)) return null;
      const right = y === end.y ? end.x : cols;
      for (let x = y === start.y ? start.x : 0; x < right; x++) {
        if (line.getCell(x)?.isInvisible() !== 0) return null;
      }
    }
    const text = term.getSelection();
    if (text.length > MAX_SELECTION_BYTES || !/[^\s\p{Default_Ignorable_Code_Point}\p{Mark}\u2800]/u.test(text) ||
        /[\p{Cc}\p{Cs}\p{Zl}\p{Zp}\p{Bidi_Control}\u200b\u2060\ufeff]/u.test(text) ||
        new TextEncoder().encode(text).length > MAX_SELECTION_BYTES) return null;
    return text;
  } catch {
    // A closing, resized or older terminal may not expose the selection.
    return null;
  }
}

/** Toggles that map 1:1 onto the addon's search options. */
export interface TerminalSearchFlags {
  caseSensitive: boolean;
  regex: boolean;
  wholeWord: boolean;
}

/** Default toggles when the panel first mounts / changes workspace. */
export const TERMINAL_SEARCH_DEFAULT_FLAGS: TerminalSearchFlags = {
  caseSensitive: false,
  regex: false,
  wholeWord: false,
};

/** One `onDidChangeResults` payload (`resultIndex` is 0-based, -1 when none). */
export interface TerminalSearchResult {
  resultIndex: number;
  resultCount: number;
}

export const EMPTY_TERMINAL_SEARCH_RESULT: TerminalSearchResult = {
  resultIndex: -1,
  resultCount: 0,
};

export interface TerminalSearchStatus {
  text: string;
  tone: 'idle' | 'match' | 'no-match' | 'error';
}

/** Highlight decoration colors passed to `SearchAddon` on every search. */
export interface TerminalSearchDecorations {
  matchBackground: string;
  matchBorder: string;
  matchOverviewRuler: string;
  activeMatchBackground: string;
  activeMatchBorder: string;
  activeMatchColorOverviewRuler: string;
}

/** Compact fixed shortcut label for tooltips (`⌘F` on macOS, `Ctrl+F` elsewhere). */
export function terminalSearchShortcutLabel(isMac: boolean): string {
  return isMac ? '⌘F' : 'Ctrl+F';
}

/**
 * T103: fixed Mod+F while the terminal owns focus. On macOS only ⌘F opens the
 * panel search (Ctrl+F stays the shell's emacs-style forward-char, like Ctrl+C
 * stays SIGINT); on Windows/Linux Ctrl+F is the chord. Alt/Shift variants and
 * Ctrl+F on macOS keep reaching the shell. Mirrors the copy/paste chord style in
 * `lib/terminal.ts` — not an editable app keymap action.
 */
export function isTerminalSearchShortcut(
  event: TerminalShortcutEvent,
  isMac: boolean,
): boolean {
  if (event.altKey || event.shiftKey) return false;
  const isF = event.key.toLowerCase() === 'f' || event.code === 'KeyF';
  if (!isF) return false;
  if (isMac) return event.metaKey && !event.ctrlKey;
  return event.ctrlKey && !event.metaKey;
}

/**
 * Validate a regex-mode query before it reaches the addon (an invalid pattern
 * makes `RegExp` throw inside `findNext`). Empty/plain queries are always fine;
 * invalid regex returns the compact status message to display.
 */
export function validateTerminalSearchQuery(query: string, regex: boolean): string | null {
  if (!regex || query.length === 0) return null;
  try {
    new RegExp(query);
    return null;
  } catch {
    return 'Invalid regex';
  }
}

export interface TerminalSearchKeyEvent {
  key: string;
  shiftKey: boolean;
  metaKey?: boolean;
  ctrlKey?: boolean;
  altKey?: boolean;
}

/**
 * Map a key in the search input to the addon direction: Enter / ArrowDown find
 * the next match, Shift+Enter / ArrowUp the previous one. Modified chords
 * (⌘/Ctrl/Alt) are left to the input/browser and return null.
 */
export function terminalSearchDirectionForKey(
  event: TerminalSearchKeyEvent,
): 'next' | 'previous' | null {
  if (event.metaKey || event.ctrlKey || event.altKey) return null;
  if (event.key === 'Enter') return event.shiftKey ? 'previous' : 'next';
  if (event.key === 'ArrowDown') return 'next';
  if (event.key === 'ArrowUp') return 'previous';
  return null;
}

/**
 * Status text shown next to the query:
 * - empty query → `Type to search`
 * - invalid regex → the validation message
 * - zero results → `No matches`
 * - one-based `current / total` when the active match is tracked
 * - `N matches` when the addon reports results but no active index (the match
 *   lies beyond the highlight limit, so the index is -1 while the count is > 0)
 */
export function terminalSearchStatus(
  query: string,
  result: TerminalSearchResult,
  error: string | null,
): TerminalSearchStatus {
  if (error !== null) return { text: error, tone: 'error' };
  if (query.length === 0) return { text: 'Type to search', tone: 'idle' };
  if (result.resultCount <= 0) return { text: 'No matches', tone: 'no-match' };
  if (result.resultIndex >= 0) {
    const current = Math.min(result.resultIndex + 1, result.resultCount);
    return { text: `${current} / ${result.resultCount}`, tone: 'match' };
  }
  return { text: `${result.resultCount} matches`, tone: 'match' };
}

// Dark Terminal highlights: dark amber match background + gold border so the
// terminal's own foreground (and ANSI colors) stay readable; the active match
// is a stronger amber with a bright border. Both backgrounds are #RRGGBB as the
// addon requires; `#e8e8e8` foreground clears 4.5:1 on the active background.
const DARK_SEARCH_DECORATIONS: TerminalSearchDecorations = {
  matchBackground: '#5a4513',
  matchBorder: '#d0b881',
  matchOverviewRuler: '#d0b881',
  activeMatchBackground: '#8a5a0c',
  activeMatchBorder: '#ffd27a',
  activeMatchColorOverviewRuler: '#ffd27a',
};

// Light (Daylight) terminal: pale yellow/gold match backgrounds with dark warm
// borders on the #fbfaf7 terminal; dark text clears 9:1 on the active match.
const LIGHT_SEARCH_DECORATIONS: TerminalSearchDecorations = {
  matchBackground: '#ffe58a',
  matchBorder: '#b8860b',
  matchOverviewRuler: '#c79a2b',
  activeMatchBackground: '#ffc24d',
  activeMatchBorder: '#a35f00',
  activeMatchColorOverviewRuler: '#b26a00',
};

// High contrast (T114) terminal: the canvas is pure black with white text, so
// the amber match fills are pushed brighter (still ≥4.5:1 for white text) and
// the borders go bright yellow/white. Both fills stay clearly distinct from
// the black background (≥3:1) and from each other.
const HIGH_CONTRAST_SEARCH_DECORATIONS: TerminalSearchDecorations = {
  matchBackground: '#6e5800',
  matchBorder: '#ffe066',
  matchOverviewRuler: '#ffe066',
  activeMatchBackground: '#8f7200',
  activeMatchBorder: '#ffffff',
  activeMatchColorOverviewRuler: '#ffffff',
};

/** Resolve highlight colors for the current resolved scheme (Dark or Light). */
export function terminalSearchDecorations(scheme: ResolvedScheme): TerminalSearchDecorations {
  return scheme === 'light' ? LIGHT_SEARCH_DECORATIONS : DARK_SEARCH_DECORATIONS;
}

/**
 * T114: resolve highlight colors for the terminal palette that is actually
 * rendered. `auto` follows the app's resolved scheme (Dark/Light); explicit
 * `dark`, `light` and `high-contrast` palettes get their own fixed decorations
 * so search highlights stay visible even when the terminal is pinned to a
 * palette that differs from the app scheme. Corrupt values fall back to auto.
 */
export function terminalSearchDecorationsForPalette(
  palette: unknown,
  scheme: ResolvedScheme,
): TerminalSearchDecorations {
  const resolved = resolveTerminalPaletteId(palette, scheme);
  if (resolved === 'light') return LIGHT_SEARCH_DECORATIONS;
  if (resolved === 'high-contrast') return HIGH_CONTRAST_SEARCH_DECORATIONS;
  return DARK_SEARCH_DECORATIONS;
}

/**
 * Options passed to `SearchAddon.findNext` / `findPrevious`.
 *
 * `decorations` is always present: the addon only highlights matches and emits
 * `onDidChangeResults` (the match count) when decorations are enabled.
 * The optional T114 palette defaults to `auto` (scheme-based), preserving the
 * T103 call sites; TerminalPanel passes the effective terminal palette.
 */
export function terminalSearchOptions(
  flags: TerminalSearchFlags,
  scheme: ResolvedScheme,
  palette: TerminalPalettePreference = 'auto',
): ISearchOptions {
  return {
    caseSensitive: flags.caseSensitive,
    regex: flags.regex,
    wholeWord: flags.wholeWord,
    decorations: terminalSearchDecorationsForPalette(palette, scheme),
  };
}
