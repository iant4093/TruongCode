// @vitest-environment jsdom
// T28 — pure helpers for the integrated terminal panel: height clamp +
// persistence, base64 output decoding, keyboard ownership while the terminal
// is focused, and the terminal-tab state model.

import { describe, expect, it } from 'vitest';

import {
  TERMINAL_DEFAULT_HEIGHT,
  TERMINAL_HEIGHT_STORAGE_KEY,
  TERMINAL_MAX_TABS,
  TERMINAL_MIN_HEIGHT,
  applyTerminalExit,
  applyTerminalFailure,
  applyTerminalInfo,
  clampTerminalHeight,
  createTerminalTab,
  decodeTerminalBase64,
  isTerminalCopyShortcut,
  isTerminalFocusTarget,
  isTerminalInputLive,
  isTerminalPasteShortcut,
  isTerminalToggleShortcut,
  loadTerminalHeight,
  nextActiveKeyAfterClose,
  nextTerminalTabKey,
  saveTerminalHeight,
  shouldSuspendGlobalShortcut,
  terminalErrorMessage,
  terminalExitMessage,
  terminalTabTitle,
  terminalTabTooltip,
  type TerminalShortcutEvent,
  type TerminalTab,
} from '../lib/terminal';
import type { TerminalInfo } from '../contract';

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

function info(overrides: Partial<TerminalInfo> = {}): TerminalInfo {
  return {
    id: 'term-1',
    title: 'Terminal 1',
    cwd: '/work/project',
    shell: 'zsh',
    ...overrides,
  };
}

describe('clampTerminalHeight', () => {
  it('keeps the panel between 140px and 60% of the viewport', () => {
    expect(clampTerminalHeight(260, 920)).toBe(260);
    expect(clampTerminalHeight(100, 920)).toBe(TERMINAL_MIN_HEIGHT);
    expect(clampTerminalHeight(0, 920)).toBe(TERMINAL_MIN_HEIGHT);
    expect(clampTerminalHeight(-50, 920)).toBe(TERMINAL_MIN_HEIGHT);
    // 60% of 920 = 552
    expect(clampTerminalHeight(700, 920)).toBe(552);
    // 60% of 640 = 384
    expect(clampTerminalHeight(500, 640)).toBe(384);
    expect(clampTerminalHeight(300, 640)).toBe(300);
    // Default fits both target viewports.
    expect(clampTerminalHeight(TERMINAL_DEFAULT_HEIGHT, 640)).toBe(TERMINAL_DEFAULT_HEIGHT);
  });

  it('never drops below the minimum in a tiny viewport and survives bad input', () => {
    expect(clampTerminalHeight(300, 200)).toBe(TERMINAL_MIN_HEIGHT);
    expect(clampTerminalHeight(Number.NaN, 920)).toBe(TERMINAL_DEFAULT_HEIGHT);
    expect(clampTerminalHeight(260, Number.NaN)).toBe(260);
    expect(clampTerminalHeight(260.6, 920)).toBe(261);
    expect(clampTerminalHeight(140.2, 920)).toBe(140);
  });
});

describe('terminal height persistence', () => {
  function fakeStorage(initial: Record<string, string> = {}) {
    const values = new Map(Object.entries(initial));
    return {
      values,
      getItem: (storageKey: string) => values.get(storageKey) ?? null,
      setItem: (storageKey: string, value: string) => {
        values.set(storageKey, value);
      },
    };
  }

  it('defaults when nothing is stored and round-trips a saved height', () => {
    const storage = fakeStorage();
    expect(loadTerminalHeight(storage)).toBe(TERMINAL_DEFAULT_HEIGHT);
    saveTerminalHeight(311, storage);
    expect(storage.values.get(TERMINAL_HEIGHT_STORAGE_KEY)).toBe('311');
    expect(loadTerminalHeight(storage)).toBe(311);
  });

  it('ignores corrupt values and clamps out-of-range stored values', () => {
    expect(loadTerminalHeight(fakeStorage({ [TERMINAL_HEIGHT_STORAGE_KEY]: 'abc' }))).toBe(
      TERMINAL_DEFAULT_HEIGHT,
    );
    expect(loadTerminalHeight(fakeStorage({ [TERMINAL_HEIGHT_STORAGE_KEY]: '-40' }))).toBe(
      TERMINAL_DEFAULT_HEIGHT,
    );
    // jsdom's window.innerHeight is 768 → 60% = 460; stored 2000 clamps to 460.
    const clamped = loadTerminalHeight(fakeStorage({ [TERMINAL_HEIGHT_STORAGE_KEY]: '2000' }));
    expect(clamped).toBe(clampTerminalHeight(2000, window.innerHeight));
    expect(clamped).toBeLessThanOrEqual(Math.max(140, Math.floor(window.innerHeight * 0.6)));
    expect(clamped).toBeGreaterThanOrEqual(TERMINAL_MIN_HEIGHT);
  });

  it('never throws when storage is unavailable or rejects writes', () => {
    expect(loadTerminalHeight(null)).toBe(TERMINAL_DEFAULT_HEIGHT);
    saveTerminalHeight(260, null);
    const throwing = {
      getItem: () => {
        throw new Error('blocked');
      },
      setItem: () => {
        throw new Error('quota');
      },
    };
    expect(loadTerminalHeight(throwing)).toBe(TERMINAL_DEFAULT_HEIGHT);
    expect(() => saveTerminalHeight(260, throwing)).not.toThrow();
    expect(() => saveTerminalHeight(Number.NaN, fakeStorage())).not.toThrow();
  });
});

describe('decodeTerminalBase64', () => {
  it('decodes raw PTY bytes losslessly (ANSI + UTF-8 + binary)', () => {
    // "\x1b[31mhi\x1b[0m"
    const ansi = 'G1szMW1oaQ0KG1swbQ==';
    const bytes = decodeTerminalBase64(ansi);
    expect(Array.from(bytes)).toEqual([
      0x1b, 0x5b, 0x33, 0x31, 0x6d, 0x68, 0x69, 0x0d, 0x0a, 0x1b, 0x5b, 0x30, 0x6d,
    ]);
    expect(new TextDecoder().decode(bytes)).toBe('\x1b[31mhi\r\n\x1b[0m');

    // UTF-8 "✓" = e2 9c 93 → "4pyT"
    expect(Array.from(decodeTerminalBase64('4pyT'))).toEqual([0xe2, 0x9c, 0x93]);
    expect(new TextDecoder().decode(decodeTerminalBase64('4pyT'))).toBe('✓');

    // Every byte value round-trips through btoa.
    const all = new Uint8Array(256);
    for (let index = 0; index < 256; index += 1) all[index] = index;
    let binary = '';
    for (const byte of all) binary += String.fromCharCode(byte);
    expect(Array.from(decodeTerminalBase64(btoa(binary)))).toEqual(Array.from(all));
  });

  it('returns an empty array for empty or malformed payloads', () => {
    expect(decodeTerminalBase64('').length).toBe(0);
    expect(decodeTerminalBase64('!!!not-base64!!!').length).toBe(0);
  });
});

describe('terminal keyboard ownership', () => {
  it('recognises the ⌘J / Ctrl+J panel toggle', () => {
    expect(isTerminalToggleShortcut(key({ key: 'j', metaKey: true }))).toBe(true);
    expect(isTerminalToggleShortcut(key({ key: 'J', metaKey: true }))).toBe(true);
    expect(isTerminalToggleShortcut(key({ key: 'j', ctrlKey: true }))).toBe(true);
    // Ctrl+J can report key "\n" in some browsers; the physical code still matches.
    expect(isTerminalToggleShortcut(key({ key: '\n', code: 'KeyJ', ctrlKey: true }))).toBe(true);
    expect(isTerminalToggleShortcut(key({ key: 'j' }))).toBe(false);
    expect(isTerminalToggleShortcut(key({ key: 'j', metaKey: true, shiftKey: true }))).toBe(false);
    expect(isTerminalToggleShortcut(key({ key: 'j', metaKey: true, altKey: true }))).toBe(false);
    expect(isTerminalToggleShortcut(key({ key: 'k', metaKey: true }))).toBe(false);
  });

  it('maps copy/paste chords without stealing Ctrl+C (SIGINT) or Ctrl+V', () => {
    // macOS: ⌘C / ⌘V; Ctrl+C still interrupts the shell.
    expect(isTerminalCopyShortcut(key({ key: 'c', metaKey: true }), true)).toBe(true);
    expect(isTerminalCopyShortcut(key({ key: 'c', ctrlKey: true }), true)).toBe(false);
    expect(isTerminalCopyShortcut(key({ key: 'C', shiftKey: true, ctrlKey: true }), true)).toBe(true);
    expect(isTerminalCopyShortcut(key({ key: 'C', shiftKey: true, ctrlKey: true, metaKey: true }), true)).toBe(false);
    expect(isTerminalCopyShortcut(key({ key: 'C', shiftKey: true, ctrlKey: true, altKey: true }), true)).toBe(false);
    expect(isTerminalCopyShortcut(key({ key: 'c', metaKey: true, shiftKey: true }), true)).toBe(false);
    expect(isTerminalPasteShortcut(key({ key: 'v', metaKey: true }), true)).toBe(true);
    expect(isTerminalPasteShortcut(key({ key: 'v', ctrlKey: true }), true)).toBe(false);
    expect(isTerminalPasteShortcut(key({ key: 'v', metaKey: true, altKey: true }), true)).toBe(false);

    // Windows/Linux: Ctrl+Shift+C/V copy/paste; plain Ctrl+C/V go to the shell.
    expect(isTerminalCopyShortcut(key({ key: 'c', ctrlKey: true, shiftKey: true }), false)).toBe(true);
    expect(isTerminalCopyShortcut(key({ key: 'c', ctrlKey: true }), false)).toBe(false);
    expect(isTerminalCopyShortcut(key({ key: 'c', metaKey: true }), false)).toBe(false);
    expect(isTerminalPasteShortcut(key({ key: 'v', ctrlKey: true, shiftKey: true }), false)).toBe(true);
    expect(isTerminalPasteShortcut(key({ key: 'v', ctrlKey: true }), false)).toBe(false);
  });

  it('detects focus inside the terminal panel (pane, textarea, tab, context menu)', () => {
    document.body.innerHTML = [
      '<div class="terminal-panel">',
      '  <button class="terminal-tab-main">Terminal 1</button>',
      '  <div class="terminal-pane"><textarea class="xterm-helper-textarea"></textarea></div>',
      '  <div class="terminal-context-menu"><button class="terminal-menu-item">Copy</button></div>',
      '</div>',
      '<textarea class="composer-input"></textarea>',
      '<button class="sidebar-row">Session</button>',
    ].join('');
    const terminalTextarea = document.querySelector('.xterm-helper-textarea');
    const menuItem = document.querySelector('.terminal-menu-item');
    const tab = document.querySelector('.terminal-tab-main');
    const composer = document.querySelector('.composer-input');
    expect(isTerminalFocusTarget(terminalTextarea)).toBe(true);
    expect(isTerminalFocusTarget(menuItem)).toBe(true);
    expect(isTerminalFocusTarget(tab)).toBe(true);
    expect(isTerminalFocusTarget(composer)).toBe(false);
    expect(isTerminalFocusTarget(document.body)).toBe(false);
    expect(isTerminalFocusTarget(null)).toBe(false);
  });

  it('suspends every app shortcut while focused in the terminal except ⌘J', () => {
    document.body.innerHTML =
      '<div class="terminal-panel"><textarea class="xterm-helper-textarea"></textarea></div><textarea class="composer-input"></textarea>';
    const terminal = document.querySelector('.xterm-helper-textarea');
    const composer = document.querySelector('.composer-input');

    // Typing plain letters and Ctrl chords in the terminal is never an app shortcut.
    for (const event of [
      key({ key: 'k', metaKey: true }),
      key({ key: 'f', metaKey: true }),
      key({ key: 'p', metaKey: true }),
      key({ key: 'g', ctrlKey: true }),
      key({ key: 'w', metaKey: true }),
      key({ key: 'p', ctrlKey: true }),
    ]) {
      expect(shouldSuspendGlobalShortcut(event, terminal), JSON.stringify(event)).toBe(true);
    }
    // ⌘J / Ctrl+J always stays available.
    expect(shouldSuspendGlobalShortcut(key({ key: 'j', metaKey: true }), terminal)).toBe(false);
    expect(shouldSuspendGlobalShortcut(key({ key: 'j', ctrlKey: true }), terminal)).toBe(false);
    // Unfocused terminal: app shortcuts behave normally.
    expect(shouldSuspendGlobalShortcut(key({ key: 'k', metaKey: true }), composer)).toBe(false);
    expect(shouldSuspendGlobalShortcut(key({ key: 'j', metaKey: true }), composer)).toBe(false);
    expect(shouldSuspendGlobalShortcut(key({ key: 'k', metaKey: true }), null)).toBe(false);
  });
});

describe('terminal tab model', () => {
  it('creates tabs with a stable key and placeholder title', () => {
    const tab = createTerminalTab(1, '/work/project');
    expect(tab).toEqual({
      key: 1,
      id: null,
      title: 'Terminal',
      cwd: '/work/project',
      shell: '',
      status: 'starting',
      exitCode: null,
      exitSignal: null,
      error: null,
    });
    expect(TERMINAL_MAX_TABS).toBe(8);
    expect(isTerminalInputLive(tab)).toBe(true);
    expect(nextTerminalTabKey([])).toBe(1);
    expect(nextTerminalTabKey([tab, createTerminalTab(7, '/w')])).toBe(8);
  });

  it('applies terminal info, exit and failure transitions', () => {
    let tabs: TerminalTab[] = [createTerminalTab(1, '/work/project')];
    tabs = tabs.map((tab) => (tab.key === 1 ? applyTerminalInfo(tab, info()) : tab));
    expect(tabs[0]).toMatchObject({
      id: 'term-1',
      title: 'Terminal 1',
      shell: 'zsh',
      cwd: '/work/project',
      status: 'running',
    });

    const exited = applyTerminalExit(tabs, { id: 'term-1', code: 7, signal: null });
    expect(exited[0]).toMatchObject({ status: 'exited', exitCode: 7, exitSignal: null });
    expect(isTerminalInputLive(exited[0])).toBe(false);
    // Unknown ids are ignored, other tabs stay untouched.
    expect(applyTerminalExit(tabs, { id: 'unknown', code: 1, signal: null })).toEqual(tabs);

    const signalled = applyTerminalExit(tabs, { id: 'term-1', code: null, signal: 'Hangup' });
    expect(signalled[0]).toMatchObject({ status: 'exited', exitCode: null, exitSignal: 'Hangup' });

    const failed = applyTerminalFailure(tabs, 1, 'spawn failed');
    expect(failed[0]).toMatchObject({
      status: 'error',
      id: null,
      error: 'spawn failed',
    });
    expect(isTerminalInputLive(failed[0])).toBe(false);
    // A restart reuses the same local key with a fresh placeholder state.
    const restarted = failed.map((tab) =>
      tab.key === 1 ? createTerminalTab(1, '/work/project') : tab,
    );
    expect(restarted[0]).toMatchObject({ key: 1, status: 'starting', id: null, error: null });
  });

  it('labels tabs, tooltips and exit messages', () => {
    expect(terminalTabTitle({ title: 'Terminal 3', shell: 'zsh' })).toBe('Terminal 3');
    expect(terminalTabTitle({ title: 'Terminal', shell: 'zsh' })).toBe('zsh');
    expect(terminalTabTitle({ title: '', shell: '' })).toBe('Terminal');
    expect(terminalTabTitle({ title: 'Terminal', shell: '' })).toBe('Terminal');
    expect(terminalTabTooltip({ title: 'Terminal 1', shell: 'zsh', cwd: '/work/app' })).toBe(
      'zsh — /work/app',
    );
    expect(terminalTabTooltip({ title: 'Terminal 1', shell: '', cwd: '' })).toBe('Terminal 1');

    expect(terminalExitMessage({ exitCode: 0, exitSignal: null })).toBe(
      '[process exited with code 0]',
    );
    expect(terminalExitMessage({ exitCode: 7, exitSignal: null })).toBe(
      '[process exited with code 7]',
    );
    expect(terminalExitMessage({ exitCode: null, exitSignal: 'Hangup' })).toBe(
      '[process exited: Hangup]',
    );
    expect(terminalExitMessage({ exitCode: null, exitSignal: null })).toBe('[process exited]');
  });

  it('selects the neighbour tab after closing (next right, else previous, null for last)', () => {
    const tabs = [createTerminalTab(1), createTerminalTab(2), createTerminalTab(3)];
    expect(nextActiveKeyAfterClose(tabs, 1)).toBe(2);
    expect(nextActiveKeyAfterClose(tabs, 2)).toBe(3);
    expect(nextActiveKeyAfterClose(tabs, 3)).toBe(2);
    expect(nextActiveKeyAfterClose([createTerminalTab(1)], 1)).toBeNull();
    expect(nextActiveKeyAfterClose(tabs, 99)).toBeNull();
    expect(nextActiveKeyAfterClose([], 1)).toBeNull();
  });

  it('normalises error reasons into a compact inline message', () => {
    expect(terminalErrorMessage('failed to start zsh')).toBe('failed to start zsh');
    expect(terminalErrorMessage('   ')).toBe('Could not start the terminal.');
    expect(terminalErrorMessage(new Error('pty limit reached'))).toBe('pty limit reached');
    expect(terminalErrorMessage({ nope: true })).toBe('Could not start the terminal.');
  });
});
