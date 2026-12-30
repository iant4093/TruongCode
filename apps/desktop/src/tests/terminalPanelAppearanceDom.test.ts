// @vitest-environment jsdom
// T109 TerminalPanel DOM (mocked xterm): live font-family / line-height /
// cursor-style / cursor-blink changes reach every mounted xterm instance,
// refit + onResize → terminal_resize, preserve the scrolled-up anchor, never
// restart the shell/PTY, mount new tabs with the current appearance, update
// hidden panes without fitting until shown, keep `system` following the live
// `--font-mono` stack while curated families are not overridden by theme/code
// font changes, and leave T103 search state/addon untouched. T96 font-size and
// shell behaviour is exercised alongside.
// T114 (same mock harness): curated palette themes reach every mounted xterm
// and the visible `.terminal-panes` surface live with no reopen/fit/resize,
// Follow app follows scheme + preset while explicit palettes stay pinned, new
// tabs/hidden panes inherit, and the T103 search decorations follow the actual
// palette (palette change + auto scheme switch restart; pinned palettes don't).
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { TerminalShellInfo } from '../contract';
import { TerminalPanel, type TerminalPanelProps } from '../components/TerminalPanel';
import { TERMINAL_FONT_STACKS } from '../lib/terminalAppearance';
import {
  HIGH_CONTRAST_TERMINAL_THEME,
  TERMINAL_PALETTE_DEFINITIONS,
} from '../lib/terminalPalette';
import {
  terminalSearchDecorations,
  terminalSearchDecorationsForPalette,
} from '../lib/terminalSearch';
import { LIGHT_TERMINAL_THEME, terminalThemeFor } from '../lib/themes';

interface SearchCall {
  term: string;
  options?: Record<string, unknown>;
}

const xterm = vi.hoisted(() => {
  const instances: MockTerminal[] = [];
  const fitAddons: MockFitAddon[] = [];
  const searchAddons: MockSearchAddon[] = [];
  const fitCalls: number[] = [];
  const scrollCalls: number[] = [];

  class MockTerminal {
    options: Record<string, unknown>;
    cols = 80;
    rows = 24;
    buffer = { active: { viewportY: 0, baseY: 0 } };
    resizeCb: ((size: { cols: number; rows: number }) => void) | null = null;
    dataCb: ((data: string) => void) | null = null;
    disposed = false;
    addons: unknown[] = [];
    constructor(options: Record<string, unknown>) {
      this.options = { ...options };
      instances.push(this);
    }
    loadAddon(addon: unknown): void {
      this.addons.push(addon);
    }
    open(): void {}
    onData(callback: (data: string) => void): void {
      this.dataCb = callback;
    }
    onResize(callback: (size: { cols: number; rows: number }) => void): void {
      this.resizeCb = callback;
    }
    attachCustomKeyEventHandler(): void {}
    write(): void {}
    dispose(): void {
      this.disposed = true;
    }
    focus(): void {}
    reset(): void {}
    hasSelection(): boolean {
      return false;
    }
    getSelection(): string {
      return '';
    }
    clearSelection(): void {}
    selectAll(): void {}
    clear(): void {}
    paste(): void {}
    scrollToLine(line: number): void {
      scrollCalls.push(line);
      this.buffer.active.viewportY = line;
    }
  }

  class MockSearchAddon {
    findNextCalls: SearchCall[] = [];
    findPreviousCalls: SearchCall[] = [];
    clearCalls = 0;
    disposed = false;
    resultCb: ((event: { resultIndex: number; resultCount: number }) => void) | null = null;
    constructor(_options?: unknown) {
      searchAddons.push(this);
    }
    onDidChangeResults(
      callback: (event: { resultIndex: number; resultCount: number }) => void,
    ): { dispose(): void } {
      this.resultCb = callback;
      return {
        dispose: () => {
          if (this.resultCb === callback) this.resultCb = null;
        },
      };
    }
    findNext(term: string, options?: Record<string, unknown>): boolean {
      this.findNextCalls.push({ term, options });
      this.resultCb?.({ resultIndex: 0, resultCount: 2 });
      return true;
    }
    findPrevious(term: string, options?: Record<string, unknown>): boolean {
      this.findPreviousCalls.push({ term, options });
      this.resultCb?.({ resultIndex: 0, resultCount: 2 });
      return true;
    }
    clearDecorations(): void {
      this.clearCalls += 1;
    }
    dispose(): void {
      this.disposed = true;
    }
  }

  class MockFitAddon {
    calls = 0;
    constructor() {
      fitAddons.push(this);
    }
    fit(): void {
      this.calls += 1;
      fitCalls.push(1);
    }
  }
  class MockWebLinksAddon {
    constructor(_handler: unknown) {}
  }

  return {
    instances,
    fitAddons,
    searchAddons,
    fitCalls,
    scrollCalls,
    MockTerminal,
    MockFitAddon,
    MockWebLinksAddon,
    MockSearchAddon,
  };
});

const contractMock = vi.hoisted(() => ({
  openTerminal: vi.fn(),
  attachTerminal: vi.fn(),
  resizeTerminal: vi.fn(),
  writeTerminal: vi.fn(),
  closeTerminal: vi.fn(),
  closeAllTerminals: vi.fn(),
  listenTerminalOutput: vi.fn(),
  listenTerminalExit: vi.fn(),
  listTerminalShells: vi.fn(),
}));

vi.mock('@xterm/xterm', () => ({ Terminal: xterm.MockTerminal }));
vi.mock('@xterm/addon-fit', () => ({ FitAddon: xterm.MockFitAddon }));
vi.mock('@xterm/addon-search', () => ({ SearchAddon: xterm.MockSearchAddon }));
vi.mock('@xterm/addon-web-links', () => ({ WebLinksAddon: xterm.MockWebLinksAddon }));
vi.mock('../contract', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../contract')>();
  return { ...actual, ...contractMock };
});

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const SHELLS: TerminalShellInfo[] = [
  { id: 'default', label: 'Default ($SHELL: /bin/zsh)', available: true, path: '/bin/zsh' },
  { id: 'zsh', label: 'zsh', available: true, path: '/bin/zsh' },
  { id: 'bash', label: 'bash', available: false, path: null },
  { id: 'sh', label: 'sh', available: true, path: '/bin/sh' },
];

let container: HTMLDivElement;
let root: Root;

function defaultOpen(
  _cols: number,
  _rows: number,
  _cwd: string | null,
  shell: string | null,
): Promise<{ id: string; title: string; cwd: string; shell: string }> {
  const index = xterm.instances.length;
  return Promise.resolve({
    id: `term-${index}`,
    title: `Terminal ${index}`,
    cwd: '/work/project',
    shell: shell === null || shell === 'default' ? 'zsh' : shell,
  });
}

beforeEach(() => {
  xterm.instances.length = 0;
  xterm.fitAddons.length = 0;
  xterm.searchAddons.length = 0;
  xterm.fitCalls.length = 0;
  xterm.scrollCalls.length = 0;
  for (const mock of Object.values(contractMock)) mock.mockReset();
  contractMock.openTerminal.mockImplementation(defaultOpen);
  contractMock.attachTerminal.mockResolvedValue(undefined);
  contractMock.resizeTerminal.mockResolvedValue(undefined);
  contractMock.writeTerminal.mockResolvedValue(undefined);
  contractMock.closeTerminal.mockResolvedValue(true);
  contractMock.closeAllTerminals.mockResolvedValue(0);
  contractMock.listenTerminalOutput.mockResolvedValue(() => undefined);
  contractMock.listenTerminalExit.mockResolvedValue(() => undefined);
  contractMock.listTerminalShells.mockResolvedValue(SHELLS);

  vi.stubGlobal('requestAnimationFrame', (callback: FrameRequestCallback) => {
    callback(0);
    return 1;
  });
  vi.stubGlobal('cancelAnimationFrame', () => undefined);
  // jsdom has no layout: give terminal panes measurable dimensions so fit runs
  // (hidden/zero-size panes are intentionally skipped in the component).
  Object.defineProperty(HTMLElement.prototype, 'clientWidth', {
    configurable: true,
    get: () => 640,
  });
  Object.defineProperty(HTMLElement.prototype, 'clientHeight', {
    configurable: true,
    get: () => 320,
  });

  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  delete (HTMLElement.prototype as { clientWidth?: unknown }).clientWidth;
  delete (HTMLElement.prototype as { clientHeight?: unknown }).clientHeight;
  document.documentElement.style.removeProperty('--font-mono');
  delete document.documentElement.dataset.resolvedScheme;
  delete document.documentElement.dataset.themePreset;
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

async function flush(times = 12): Promise<void> {
  await act(async () => {
    for (let index = 0; index < times; index += 1) {
      await Promise.resolve();
    }
  });
}

function render(overrides: Partial<TerminalPanelProps> = {}): void {
  const props: TerminalPanelProps = {
    open: true,
    visible: true,
    workspacePath: '/work/project',
    shortcut: '⌘J',
    onClosePanel: vi.fn(),
    terminalShell: 'default',
    terminalFontSize: 13,
    ...overrides,
  };
  act(() => {
    root.render(createElement(TerminalPanel, props));
  });
}

async function remount(overrides: Partial<TerminalPanelProps> = {}): Promise<void> {
  act(() => root.unmount());
  root = createRoot(container);
  render(overrides);
  await flush();
}

function terminal(index = 0) {
  const instance = xterm.instances[index];
  if (instance === undefined) throw new Error(`Missing terminal instance ${index}`);
  return instance;
}

function fitAddon(index = 0) {
  const addon = xterm.fitAddons[index];
  if (addon === undefined) throw new Error(`Missing fit addon ${index}`);
  return addon;
}

function byTestId<T extends HTMLElement = HTMLElement>(id: string): T | null {
  return container.querySelector<T>(`[data-testid="${id}"]`);
}

function tabButtons(): HTMLButtonElement[] {
  return Array.from(
    container.querySelectorAll<HTMLButtonElement>(
      '[data-testid="terminal-tab"] .terminal-tab-main',
    ),
  );
}

function clickTestId(id: string): void {
  const element = byTestId(id);
  if (element === null) throw new Error(`Missing [data-testid="${id}"]`);
  act(() => {
    element.click();
  });
}

async function newTab(): Promise<void> {
  clickTestId('terminal-new-tab');
  await flush();
}

function panel(): HTMLElement {
  const element = byTestId('terminal-panel');
  if (element === null) throw new Error('Missing terminal panel');
  return element;
}

// T114: xterm's DOM renderer is transparent, so `.terminal-panes` carries the
// palette background (the data attribute mirrors the resolved style value).
function panes(): HTMLElement {
  const element = container.querySelector<HTMLElement>('.terminal-panes');
  if (element === null) throw new Error('Missing terminal panes');
  return element;
}

function paneBackground(): string | null {
  return panes().getAttribute('data-terminal-palette-bg');
}

function typeQuery(value: string): void {
  const input = byTestId<HTMLInputElement>('terminal-search-input');
  if (input === null) throw new Error('Search input is not open');
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set;
  act(() => {
    setter?.call(input, value);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
}

describe('TerminalPanel — T109 terminal appearance', () => {
  it('updates Option as Meta for new and hidden tabs without refitting or touching running shells', async () => {
    vi.spyOn(navigator, 'platform', 'get').mockReturnValue('MacIntel');
    render();
    await flush();
    await newTab();
    const first = terminal(0);
    const second = terminal(1);
    expect([first.options.macOptionIsMeta, second.options.macOptionIsMeta]).toEqual([true, true]);
    const fits = xterm.fitCalls.length;
    const sizes = contractMock.resizeTerminal.mock.calls.length;
    render({ terminalOptionMeta: false });
    await flush();
    expect([first.options.macOptionIsMeta, second.options.macOptionIsMeta]).toEqual([false, false]);
    expect(xterm.fitCalls).toHaveLength(fits);
    expect(contractMock.resizeTerminal).toHaveBeenCalledTimes(sizes);
    await newTab();
    expect(terminal(2).options.macOptionIsMeta).toBe(false);
    render({ open: false, terminalOptionMeta: false });
    await flush();
    render({ open: false, terminalOptionMeta: true });
    await flush();
    expect(xterm.instances.map(term => term.options.macOptionIsMeta)).toEqual([true, true, true]);
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(3);
    expect(contractMock.closeTerminal).not.toHaveBeenCalled();
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
  });

  it.each(['Win32', 'Linux x86_64'])('ignores a Mac Option as Meta override on %s', async platform => {
    vi.spyOn(navigator, 'platform', 'get').mockReturnValue(platform);
    vi.spyOn(navigator, 'userAgent', 'get').mockReturnValue('WebView');
    render({ terminalOptionMeta: false });
    await flush();
    expect(terminal().options.macOptionIsMeta).toBe(true);
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
  });

  it('mounts with the previous appearance by default, including system mono + bar/blink/1.2', async () => {
    render();
    await flush();
    const term = terminal(0);
    expect(xterm.instances.length).toBe(1);
    expect(term.options).toMatchObject({
      fontFamily: TERMINAL_FONT_STACKS.system,
      fontSize: 13,
      lineHeight: 1.2,
      cursorStyle: 'bar',
      cursorBlink: true,
      allowProposedApi: true,
      macOptionIsMeta: true,
      scrollback: 5000,
    });
    expect(panel().getAttribute('data-terminal-font-family')).toBe('system');
    expect(panel().getAttribute('data-terminal-line-height')).toBe('1.2');
    expect(panel().getAttribute('data-terminal-cursor-style')).toBe('bar');
    expect(panel().getAttribute('data-terminal-cursor-blink')).toBe('true');
    expect(panel().getAttribute('style')).toContain('--terminal-font-size: 13px');
    expect(panel().getAttribute('style')).toContain('--terminal-font-family');

    // `system` follows the live --font-mono stack (pre-T109 code-font sync).
    document.documentElement.style.setProperty('--font-mono', 'Menlo, Consolas, monospace');
    await remount();
    expect(terminal(xterm.instances.length - 1).options.fontFamily).toBe(
      'Menlo, Consolas, monospace',
    );

    // A curated family resolves to its fixed stack, not --font-mono.
    await remount({
      terminalFontFamily: 'jetbrains-mono',
      terminalFontSize: 16,
      terminalLineHeight: 1.4,
      terminalCursorStyle: 'underline',
      terminalCursorBlink: false,
    });
    expect(terminal(xterm.instances.length - 1).options).toMatchObject({
      fontFamily: TERMINAL_FONT_STACKS['jetbrains-mono'],
      fontSize: 16,
      lineHeight: 1.4,
      cursorStyle: 'underline',
      cursorBlink: false,
    });
    expect(panel().getAttribute('data-terminal-font-family')).toBe('jetbrains-mono');
  });

  it('applies every appearance change live to all mounted xterms, refits, preserves the scroll anchor and resizes the PTY without restarting shells', async () => {
    render();
    await flush();
    await newTab();
    expect(xterm.instances.length).toBe(2);
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(2);
    const first = terminal(0);
    const second = terminal(1);
    const firstId = 'term-1';
    const secondId = 'term-2';
    // A scrolled-up viewport keeps its anchor line across the reflow.
    first.buffer.active = { viewportY: 5, baseY: 30 };

    const observeAppearance = async (
      change: Partial<TerminalPanelProps>,
      check: (termOne: typeof first, termTwo: typeof second) => void,
    ): Promise<void> => {
      const fitBefore = xterm.fitCalls.length;
      render(change);
      await flush();
      check(first, second);
      expect(xterm.fitCalls.length).toBeGreaterThan(fitBefore);
      expect(xterm.scrollCalls).toContain(5);
      expect(first.buffer.active.viewportY).toBe(5);
      // Same xterm instances, same PTYs: no restart/respawn/reopen.
      expect(xterm.instances.length).toBe(2);
      expect(xterm.instances[0]).toBe(first);
      expect(xterm.instances[1]).toBe(second);
      expect(first.disposed).toBe(false);
      expect(second.disposed).toBe(false);
      expect(contractMock.openTerminal).toHaveBeenCalledTimes(2);
      expect(contractMock.closeTerminal).not.toHaveBeenCalled();
    };

    await observeAppearance({ terminalFontFamily: 'menlo' }, (one, two) => {
      expect(one.options.fontFamily).toBe(TERMINAL_FONT_STACKS.menlo);
      expect(two.options.fontFamily).toBe(TERMINAL_FONT_STACKS.menlo);
    });
    await observeAppearance({ terminalLineHeight: 1.5 }, (one, two) => {
      expect(one.options.lineHeight).toBe(1.5);
      expect(two.options.lineHeight).toBe(1.5);
      expect(panel().getAttribute('data-terminal-line-height')).toBe('1.5');
    });
    await observeAppearance({ terminalCursorStyle: 'underline' }, (one, two) => {
      expect(one.options.cursorStyle).toBe('underline');
      expect(two.options.cursorStyle).toBe('underline');
      expect(panel().getAttribute('data-terminal-cursor-style')).toBe('underline');
    });
    await observeAppearance({ terminalCursorBlink: false }, (one, two) => {
      expect(one.options.cursorBlink).toBe(false);
      expect(two.options.cursorBlink).toBe(false);
      expect(panel().getAttribute('data-terminal-cursor-blink')).toBe('false');
    });
    // Several fields at once (e.g. Reset appearance) all land in one pass,
    // alongside the T96 font-size pipeline.
    await observeAppearance(
      {
        terminalFontFamily: 'fira-code',
        terminalFontSize: 17,
        terminalLineHeight: 1.0,
        terminalCursorStyle: 'block',
        terminalCursorBlink: true,
      },
      (one, two) => {
        for (const term of [one, two]) {
          expect(term.options.fontFamily).toBe(TERMINAL_FONT_STACKS['fira-code']);
          expect(term.options.fontSize).toBe(17);
          expect(term.options.lineHeight).toBe(1.0);
          expect(term.options.cursorStyle).toBe('block');
          expect(term.options.cursorBlink).toBe(true);
        }
        expect(panel().getAttribute('style')).toContain('--terminal-font-size: 17px');
      },
    );

    // xterm's onResize after the fit still reports the new cols/rows to the PTY.
    const resizeBefore = contractMock.resizeTerminal.mock.calls.length;
    act(() => {
      first.resizeCb?.({ cols: 101, rows: 30 });
    });
    expect(contractMock.resizeTerminal.mock.calls.length).toBe(resizeBefore + 1);
    expect(contractMock.resizeTerminal).toHaveBeenLastCalledWith(firstId, 101, 30);
    act(() => {
      second.resizeCb?.({ cols: 97, rows: 28 });
    });
    expect(contractMock.resizeTerminal).toHaveBeenLastCalledWith(secondId, 97, 28);
  });

  it('mounts new tabs with the current appearance and updates existing terminals live', async () => {
    render({
      terminalFontFamily: 'monaco',
      terminalFontSize: 15,
      terminalLineHeight: 1.4,
      terminalCursorStyle: 'underline',
      terminalCursorBlink: false,
    });
    await flush();
    expect(xterm.instances.length).toBe(1);
    expect(terminal(0).options).toMatchObject({
      fontFamily: TERMINAL_FONT_STACKS.monaco,
      fontSize: 15,
      lineHeight: 1.4,
      cursorStyle: 'underline',
      cursorBlink: false,
    });
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(1);
    expect(contractMock.openTerminal.mock.calls[0][3]).toBe('default');

    await newTab();
    expect(xterm.instances.length).toBe(2);
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(2);
    expect(terminal(1).options).toMatchObject({
      fontFamily: TERMINAL_FONT_STACKS.monaco,
      fontSize: 15,
      lineHeight: 1.4,
      cursorStyle: 'underline',
      cursorBlink: false,
    });
    expect(tabButtons().length).toBe(2);

    // Change the preference: all mounted terminals reflow live, and the next
    // new tab mounts with the same values (no restart of the first two).
    render({
      terminalFontFamily: 'jetbrains-mono',
      terminalFontSize: 15,
      terminalLineHeight: 1.5,
      terminalCursorStyle: 'block',
      terminalCursorBlink: true,
    });
    await flush();
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(2);
    // Existing terminals update live (no shell restart) …
    for (const term of [terminal(0), terminal(1)]) {
      expect(term.options.fontFamily).toBe(TERMINAL_FONT_STACKS['jetbrains-mono']);
      expect(term.options.lineHeight).toBe(1.5);
      expect(term.options.cursorStyle).toBe('block');
      expect(term.options.cursorBlink).toBe(true);
    }
    // … and the next new tab mounts with the same current appearance.

    await newTab();
    expect(xterm.instances.length).toBe(3);
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(3);
    expect(contractMock.openTerminal.mock.calls[2][3]).toBe('default');
    expect(terminal(2).options).toMatchObject({
      fontFamily: TERMINAL_FONT_STACKS['jetbrains-mono'],
      fontSize: 15,
      lineHeight: 1.5,
      cursorStyle: 'block',
      cursorBlink: true,
    });
  });

  it('updates hidden panes immediately but fits them only when they are shown again', async () => {
    render();
    await flush();
    await newTab();
    expect(xterm.instances.length).toBe(2);
    const panes = Array.from(
      container.querySelectorAll<HTMLElement>('[data-testid="terminal-xterm"]'),
    );
    expect(panes.length).toBe(2);
    // Tab 2 is active; tab 1's pane is display:none (no measurable box).
    Object.defineProperty(panes[0], 'clientWidth', { configurable: true, get: () => 0 });
    Object.defineProperty(panes[0], 'clientHeight', { configurable: true, get: () => 0 });
    fitAddon(0).calls = 0;
    fitAddon(1).calls = 0;

    render({ terminalFontFamily: 'menlo', terminalLineHeight: 1.4, terminalCursorStyle: 'underline' });
    await flush();
    // Both xterms got the new options even though one pane cannot be measured.
    for (const term of xterm.instances) {
      expect(term.options.fontFamily).toBe(TERMINAL_FONT_STACKS.menlo);
      expect(term.options.lineHeight).toBe(1.4);
      expect(term.options.cursorStyle).toBe('underline');
    }
    expect(fitAddon(0).calls).toBe(0);
    expect(fitAddon(1).calls).toBeGreaterThan(0);

    // Show the hidden pane (restore measurable box) and switch to it: the
    // activation path refits it with the new appearance.
    delete (panes[0] as { clientWidth?: unknown }).clientWidth;
    delete (panes[0] as { clientHeight?: unknown }).clientHeight;
    fitAddon(0).calls = 0;
    act(() => {
      tabButtons()[0]?.click();
    });
    await flush();
    expect(fitAddon(0).calls).toBeGreaterThan(0);
    expect(terminal(0).options.fontFamily).toBe(TERMINAL_FONT_STACKS.menlo);
    expect(terminal(0).options.lineHeight).toBe(1.4);
    expect(container.querySelector('[data-testid="terminal-tab"][data-active="true"]')?.getAttribute('data-terminal-key')).toBe(
      '1',
    );
  });

  it('keeps system mono following live --font-mono while curated families survive theme/code-font changes', async () => {
    render();
    await flush();
    const term = terminal(0);
    expect(term.options.fontFamily).toBe(TERMINAL_FONT_STACKS.system);

    // Code font (--font-mono) change: theme observer re-syncs a `system` terminal.
    document.documentElement.style.setProperty('--font-mono', 'Menlo, Consolas, monospace');
    await flush();
    expect(term.options.fontFamily).toBe('Menlo, Consolas, monospace');

    // Curated family: the observer must not overwrite it with --font-mono.
    render({ terminalFontFamily: 'fira-code' });
    await flush();
    expect(term.options.fontFamily).toBe(TERMINAL_FONT_STACKS['fira-code']);
    document.documentElement.style.setProperty('--font-mono', 'Consolas, monospace');
    await flush();
    expect(term.options.fontFamily).toBe(TERMINAL_FONT_STACKS['fira-code']);

    // Switching back to `system` immediately picks up the current mono stack.
    render({ terminalFontFamily: 'system' });
    await flush();
    expect(term.options.fontFamily).toBe('Consolas, monospace');
    document.documentElement.style.setProperty('--font-mono', 'Menlo, Monaco, monospace');
    await flush();
    expect(term.options.fontFamily).toBe('Menlo, Monaco, monospace');
    // Same runtime: never restarted by theme/font syncs.
    expect(xterm.instances.length).toBe(1);
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(1);
  });

  it('keeps T103 search open with its query, count and addon intact across appearance changes', async () => {
    render();
    await flush();
    clickTestId('terminal-search-button');
    await flush();
    typeQuery('needle');
    await flush();
    const addon = xterm.searchAddons[0];
    if (addon === undefined) throw new Error('Missing search addon');
    expect(byTestId('terminal-search')).not.toBeNull();
    expect(byTestId('terminal-search-status')?.textContent).toBe('1 / 2');
    const atSearchState = {
      findNext: addon.findNextCalls.length,
      clear: addon.clearCalls,
    };

    render({
      terminalFontFamily: 'jetbrains-mono',
      terminalFontSize: 16,
      terminalLineHeight: 1.4,
      terminalCursorStyle: 'block',
      terminalCursorBlink: false,
    });
    await flush();
    expect(terminal(0).options.fontFamily).toBe(TERMINAL_FONT_STACKS['jetbrains-mono']);
    expect(terminal(0).options.lineHeight).toBe(1.4);
    expect(terminal(0).options.cursorStyle).toBe('block');
    expect(terminal(0).options.cursorBlink).toBe(false);
    expect(byTestId('terminal-search')).not.toBeNull();
    expect(byTestId<HTMLInputElement>('terminal-search-input')?.value).toBe('needle');
    expect(byTestId('terminal-search-status')?.textContent).toBe('1 / 2');
    expect(xterm.searchAddons.length).toBe(1);
    expect(xterm.searchAddons[0]).toBe(addon);
    expect(addon.disposed).toBe(false);
    expect(addon.findNextCalls.length).toBe(atSearchState.findNext);
    expect(addon.clearCalls).toBe(atSearchState.clear);
    expect(terminal(0).disposed).toBe(false);
  });

  it('normalizes invalid/corrupt appearance props to the safe defaults and clamps', async () => {
    render({
      terminalFontFamily: 'Comic Sans; background:red' as unknown as TerminalPanelProps['terminalFontFamily'],
      terminalLineHeight: 99,
      terminalCursorStyle: 'beam' as unknown as TerminalPanelProps['terminalCursorStyle'],
      terminalCursorBlink: 'yes' as unknown as boolean,
    });
    await flush();
    expect(terminal(0).options).toMatchObject({
      fontFamily: TERMINAL_FONT_STACKS.system,
      lineHeight: 1.6,
      cursorStyle: 'bar',
      cursorBlink: true,
    });
    expect(panel().getAttribute('data-terminal-font-family')).toBe('system');

    await remount({
      terminalFontFamily: 'not-a-font' as unknown as TerminalPanelProps['terminalFontFamily'],
      terminalLineHeight: 0.1,
      terminalCursorStyle: 'block',
      terminalCursorBlink: false,
    });
    const second = xterm.instances[1];
    expect(second?.options).toMatchObject({
      fontFamily: TERMINAL_FONT_STACKS.system,
      lineHeight: 1.0,
      cursorStyle: 'block',
      cursorBlink: false,
    });
    // T96 shell + font-size props remain independent and intact.
    expect(contractMock.openTerminal.mock.calls[0][3]).toBe('default');
  });

describe('TerminalPanel — T114 terminal palettes', () => {
  it('mounts with the palette theme and applies palette changes live to the mounted xterm without reopening, refitting or resizing the PTY', async () => {
    render();
    await flush();
    const term = terminal(0);
    const openedAtMount = contractMock.openTerminal.mock.calls.length;
    const resizedAtMount = contractMock.resizeTerminal.mock.calls.length;
    const fitAtMount = xterm.fitCalls.length;
    const scrollsAtMount = xterm.scrollCalls.length;
    const fontOptionsAtMount = {
      fontFamily: term.options.fontFamily,
      fontSize: term.options.fontSize,
      lineHeight: term.options.lineHeight,
      cursorStyle: term.options.cursorStyle,
      cursorBlink: term.options.cursorBlink,
    };
    // Follow app (default) = the pre-T114 dark theme on a dark app scheme.
    expect(term.options.theme).toEqual(terminalThemeFor('dark', 'default'));
    expect((term.options.theme as { background: string }).background).toBe('#0d0d0d');
    expect((term.options.theme as { foreground: string }).foreground).toBe('#e8e8e8');
    // The visible xterm background (DOM renderer is transparent) also follows.
    expect(panel().getAttribute('data-terminal-palette')).toBe('auto');
    expect(paneBackground()).toBe('#0d0d0d');

    // Scrolled-up buffer: a palette repaint must never move the viewport.
    term.buffer.active.baseY = 20;
    term.buffer.active.viewportY = 4;

    render({ terminalPalette: 'high-contrast' });
    await flush();
    // Same xterm instance and same shell: palette is an in-place repaint.
    expect(xterm.instances.length).toBe(1);
    expect(terminal(0)).toBe(term);
    expect(term.disposed).toBe(false);
    expect(term.options.theme).toEqual(HIGH_CONTRAST_TERMINAL_THEME);
    expect(term.options.theme).toBe(HIGH_CONTRAST_TERMINAL_THEME);
    expect((term.options.theme as { background: string }).background).toBe('#000000');
    expect((term.options.theme as { foreground: string }).foreground).toBe('#ffffff');
    expect((term.options.theme as { red: string }).red).toBe('#ff6b6b');
    expect(panel().getAttribute('data-terminal-palette')).toBe('high-contrast');
    expect(paneBackground()).toBe('#000000');
    expect(term.buffer.active.viewportY).toBe(4);
    expect(xterm.scrollCalls.length).toBe(scrollsAtMount);
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(openedAtMount);
    expect(contractMock.resizeTerminal).toHaveBeenCalledTimes(resizedAtMount);
    expect(xterm.fitCalls.length).toBe(fitAtMount);
    expect(contractMock.closeTerminal).not.toHaveBeenCalled();
    expect(contractMock.closeAllTerminals).not.toHaveBeenCalled();
    // T109 font/cursor options are untouched by a palette-only change.
    expect({
      fontFamily: term.options.fontFamily,
      fontSize: term.options.fontSize,
      lineHeight: term.options.lineHeight,
      cursorStyle: term.options.cursorStyle,
      cursorBlink: term.options.cursorBlink,
    }).toEqual(fontOptionsAtMount);

    render({ terminalPalette: 'light' });
    await flush();
    expect(xterm.instances.length).toBe(1);
    expect(term.options.theme).toEqual(LIGHT_TERMINAL_THEME);
    expect((term.options.theme as { background: string }).background).toBe('#fbfaf7');
    expect((term.options.theme as { foreground: string }).foreground).toBe('#22211d');
    expect(panel().getAttribute('data-terminal-palette')).toBe('light');
    expect(paneBackground()).toBe('#fbfaf7');
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(openedAtMount);
    expect(contractMock.resizeTerminal).toHaveBeenCalledTimes(resizedAtMount);
    expect(xterm.fitCalls.length).toBe(fitAtMount);

    render({ terminalPalette: 'dark' });
    await flush();
    expect(term.options.theme).toEqual(terminalThemeFor('dark', 'default'));
    expect((term.options.theme as { background: string }).background).toBe('#0d0d0d');
    expect(paneBackground()).toBe('#0d0d0d');
    expect(xterm.fitCalls.length).toBe(fitAtMount);
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(openedAtMount);

    // Corrupt palette values fall back to Follow app (dark on the dark scheme).
    render({ terminalPalette: 'neon; background:red' as unknown as TerminalPanelProps['terminalPalette'] });
    await flush();
    expect((term.options.theme as { background: string }).background).toBe('#0d0d0d');
    expect((term.options.theme as { foreground: string }).foreground).toBe('#e8e8e8');
    expect(panel().getAttribute('data-terminal-palette')).toBe('auto');
    expect(paneBackground()).toBe('#0d0d0d');
    expect(xterm.fitCalls.length).toBe(fitAtMount);
  });

  it('keeps Follow app following scheme + preset changes while explicit palettes stay pinned', async () => {
    render();
    await flush();
    const term = terminal(0);
    expect((term.options.theme as { background: string }).background).toBe('#0d0d0d');

    // auto + app scheme Light → Daylight theme (T40 behavior preserved).
    document.documentElement.dataset.resolvedScheme = 'light';
    await flush();
    expect(term.options.theme).toEqual(LIGHT_TERMINAL_THEME);
    expect((term.options.theme as { background: string }).background).toBe('#fbfaf7');
    expect(paneBackground()).toBe('#fbfaf7');

    // auto + dark scheme + Midnight preset → preset-tinted terminal theme.
    document.documentElement.dataset.resolvedScheme = 'dark';
    await flush();
    document.documentElement.dataset.themePreset = 'midnight';
    await flush();
    expect(term.options.theme).toEqual(terminalThemeFor('dark', 'midnight'));
    expect((term.options.theme as { background: string }).background).toBe('#080d17');
    expect(term.options.theme).not.toEqual(terminalThemeFor('dark', 'default'));
    expect(paneBackground()).toBe('#080d17');

    // Pin Dark: the app scheme and theme preset no longer affect this terminal.
    render({ terminalPalette: 'dark' });
    await flush();
    expect(term.options.theme).toEqual(terminalThemeFor('dark', 'default'));
    document.documentElement.dataset.resolvedScheme = 'light';
    document.documentElement.dataset.themePreset = 'warm';
    await flush();
    expect((term.options.theme as { background: string }).background).toBe('#0d0d0d');
    expect((term.options.theme as { foreground: string }).foreground).toBe('#e8e8e8');
    expect(term.options.theme).toBe(TERMINAL_PALETTE_DEFINITIONS.dark.theme);
    expect(paneBackground()).toBe('#0d0d0d');

    // Pin Light: stays Daylight even when the app returns to dark + Midnight.
    render({ terminalPalette: 'light' });
    await flush();
    document.documentElement.dataset.resolvedScheme = 'dark';
    document.documentElement.dataset.themePreset = 'midnight';
    await flush();
    expect(term.options.theme).toBe(LIGHT_TERMINAL_THEME);
    expect((term.options.theme as { background: string }).background).toBe('#fbfaf7');
    expect(paneBackground()).toBe('#fbfaf7');

    // Pin High contrast: fixed black/white canvas across scheme + preset.
    render({ terminalPalette: 'high-contrast' });
    await flush();
    document.documentElement.dataset.resolvedScheme = 'light';
    await flush();
    expect(term.options.theme).toBe(HIGH_CONTRAST_TERMINAL_THEME);
    expect((term.options.theme as { background: string }).background).toBe('#000000');
    expect((term.options.theme as { foreground: string }).foreground).toBe('#ffffff');
    expect(paneBackground()).toBe('#000000');

    // Back to Follow app on the light scheme → Daylight again, same runtime.
    render({ terminalPalette: 'auto' });
    await flush();
    expect(term.options.theme).toEqual(LIGHT_TERMINAL_THEME);
    expect(paneBackground()).toBe('#fbfaf7');
    expect(xterm.instances.length).toBe(1);
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(1);
    expect(contractMock.closeTerminal).not.toHaveBeenCalled();
    expect(contractMock.resizeTerminal).not.toHaveBeenCalled();
  });

  it('mounts new tabs with the current palette and repaints hidden panes immediately', async () => {
    // Start pinned to High contrast: the very first tab mounts with it.
    render({ terminalPalette: 'high-contrast' });
    await flush();
    expect((terminal(0).options.theme as { background: string }).background).toBe('#000000');
    expect(paneBackground()).toBe('#000000');

    // New tab inherits the current palette (no prop change needed).
    await newTab();
    expect(xterm.instances.length).toBe(2);
    expect(terminal(1).options.theme).toBe(HIGH_CONTRAST_TERMINAL_THEME);
    expect(terminal(1).options.theme).toEqual(terminal(0).options.theme);

    // Switch back to the first tab (the second pane is now hidden), then
    // change the palette: every mounted xterm — visible and hidden — updates.
    const tabs = tabButtons();
    expect(tabs.length).toBe(2);
    act(() => tabs[0]?.click());
    await flush();
    render({ terminalPalette: 'light' });
    await flush();
    expect((terminal(0).options.theme as { background: string }).background).toBe('#fbfaf7');
    expect((terminal(1).options.theme as { background: string }).background).toBe('#fbfaf7');
    expect(paneBackground()).toBe('#fbfaf7');
    expect(xterm.instances.length).toBe(2);
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(2);
    expect(contractMock.resizeTerminal).not.toHaveBeenCalled();

    // Show the hidden pane again: its theme is already the updated palette.
    act(() => tabButtons()[1]?.click());
    await flush();
    expect(terminal(1).options.theme).toEqual(LIGHT_TERMINAL_THEME);
    // New tabs keep inheriting the pinned palette even on a light app scheme.
    render({ terminalPalette: 'dark' });
    await flush();
    document.documentElement.dataset.resolvedScheme = 'light';
    await flush();
    await newTab();
    expect(xterm.instances.length).toBe(3);
    expect((terminal(2).options.theme as { background: string }).background).toBe('#0d0d0d');
    expect(terminal(2).options.theme).toBe(TERMINAL_PALETTE_DEFINITIONS.dark.theme);
    expect(terminal(2).options.theme).not.toEqual(LIGHT_TERMINAL_THEME);
    expect(paneBackground()).toBe('#0d0d0d');
  });

  it('adapts T103 search highlight decorations to the actual palette live (palette switch + auto scheme switch + pinned override)', async () => {
    render();
    await flush();
    clickTestId('terminal-search-button');
    await flush();
    typeQuery('needle');
    await flush();
    const addon = xterm.searchAddons[0];
    if (addon === undefined) throw new Error('Missing search addon');
    const darkDecorations = terminalSearchDecorations('dark');
    const lightDecorations = terminalSearchDecorations('light');
    const highContrastDecorations = terminalSearchDecorationsForPalette(
      'high-contrast',
      'dark',
    );
    expect(addon.findNextCalls.length).toBeGreaterThanOrEqual(1);
    expect(addon.findNextCalls.at(-1)?.options?.decorations).toEqual(darkDecorations);
    const searchesBeforePalette = addon.findNextCalls.length;

    // Palette switch → search restarts on the same addon/query with the new
    // palette's decorations; the bar, query, count and focus state survive.
    render({ terminalPalette: 'high-contrast' });
    await flush();
    expect(terminal(0).options.theme).toBe(HIGH_CONTRAST_TERMINAL_THEME);
    expect(byTestId('terminal-search')).not.toBeNull();
    expect(byTestId<HTMLInputElement>('terminal-search-input')?.value).toBe('needle');
    expect(byTestId('terminal-search-status')?.textContent).toBe('1 / 2');
    expect(xterm.searchAddons.length).toBe(1);
    expect(xterm.searchAddons[0]).toBe(addon);
    expect(addon.disposed).toBe(false);
    expect(addon.findNextCalls.length).toBeGreaterThan(searchesBeforePalette);
    expect(addon.findNextCalls.at(-1)?.term).toBe('needle');
    expect(addon.findNextCalls.at(-1)?.options?.decorations).toEqual(highContrastDecorations);
    expect(addon.findNextCalls.at(-1)?.options?.decorations).not.toEqual(darkDecorations);

    // Explicit Light stays on Light decorations even though the app is dark.
    render({ terminalPalette: 'light' });
    await flush();
    expect(addon.findNextCalls.at(-1)?.options?.decorations).toEqual(lightDecorations);
    expect(terminal(0).options.theme).toEqual(LIGHT_TERMINAL_THEME);

    // Explicit Dark on a light app scheme uses the Dark decorations.
    document.documentElement.dataset.resolvedScheme = 'light';
    await flush();
    render({ terminalPalette: 'dark' });
    await flush();
    expect(addon.findNextCalls.at(-1)?.options?.decorations).toEqual(darkDecorations);

    // Follow app + live scheme switch → the observer restarts the open search
    // with the new scheme's decorations (same addon/query).
    render({ terminalPalette: 'auto' });
    await flush();
    expect(addon.findNextCalls.at(-1)?.options?.decorations).toEqual(lightDecorations);
    const beforeSchemeSwitch = addon.findNextCalls.length;
    document.documentElement.dataset.resolvedScheme = 'dark';
    await flush();
    expect(terminal(0).options.theme).toEqual(terminalThemeFor('dark', 'default'));
    expect(addon.findNextCalls.length).toBeGreaterThan(beforeSchemeSwitch);
    expect(addon.findNextCalls.at(-1)?.term).toBe('needle');
    expect(addon.findNextCalls.at(-1)?.options?.decorations).toEqual(darkDecorations);
    expect(byTestId<HTMLInputElement>('terminal-search-input')?.value).toBe('needle');
    expect(byTestId('terminal-search-status')?.textContent).toBe('1 / 2');

    // A pinned Dark search does NOT restart on an app scheme switch: its
    // decorations and canvas are already independent of the scheme.
    render({ terminalPalette: 'dark' });
    await flush();
    expect(addon.findNextCalls.at(-1)?.options?.decorations).toEqual(darkDecorations);
    const beforePinnedSwitch = addon.findNextCalls.length;
    document.documentElement.dataset.resolvedScheme = 'light';
    await flush();
    expect(addon.findNextCalls.length).toBe(beforePinnedSwitch);
    expect(terminal(0).options.theme).toBe(TERMINAL_PALETTE_DEFINITIONS.dark.theme);
    expect(xterm.searchAddons.length).toBe(1);
    expect(addon.disposed).toBe(false);
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(1);
    expect(contractMock.resizeTerminal).not.toHaveBeenCalled();
  });
});

});
