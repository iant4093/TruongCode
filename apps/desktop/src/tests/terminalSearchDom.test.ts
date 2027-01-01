// @vitest-environment jsdom
// T103 — TerminalPanel in-panel search with a mocked xterm + mocked
// SearchAddon. Verifies real integration points: the addon is created per
// terminal and receives query/options/decorations, live query changes call
// findNext (and Enter/Shift+Enter/↑/↓ step next/prev), onDidChangeResults
// drives the count, toggles pass caseSensitive/regex/wholeWord, invalid regex
// is reported without calling the addon, ⌘F/Ctrl+F is intercepted before the
// PTY while normal keys still reach it, Esc/X restore terminal focus, tab
// switches re-target the search, clear/restart reset matches, hiding the panel
// closes the search, and addons/listeners are disposed with their terminal.

import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { TerminalShellInfo } from '../contract';
import { TerminalPanel, type TerminalPanelProps } from '../components/TerminalPanel';
import { ContextMenuHost, getContextMenuRequest, hideContextMenu } from '../components/ContextMenu';
import { liveTerminalPanes } from '../lib/updateReview';
import { terminalSearchDecorations } from '../lib/terminalSearch';
import { effectiveKeymap } from '../lib/keymap';
import { TERMINAL_LEADER_TIMEOUT_MS } from '../lib/terminalLeader';

interface SearchCall {
  term: string;
  options?: {
    caseSensitive?: boolean;
    regex?: boolean;
    wholeWord?: boolean;
    decorations?: Record<string, string>;
  };
}

interface SearchResultEvent {
  resultIndex: number;
  resultCount: number;
}

const xterm = vi.hoisted(() => {
  const instances: MockTerminal[] = [];
  const searchAddons: MockSearchAddon[] = [];
  const fitCalls: number[] = [];
  const scrollCalls: number[] = [];
  const autoResults = new Map<string, SearchResultEvent>();

  class MockTerminal {
    textarea?: HTMLTextAreaElement;
    modes = { bracketedPasteMode: false, mouseTrackingMode: 'none' };
    options: Record<string, unknown>;
    cols = 80;
    rows = 24;
    bufferChanged = new Set<() => void>();
    buffer = {
      active: { viewportY: 0, baseY: 0, type: 'normal' },
      onBufferChange: (callback: () => void) => {
        this.bufferChanged.add(callback);
        return { dispose: () => this.bufferChanged.delete(callback) };
      },
    };
    switchBuffer(type: 'normal' | 'alternate') {
      this.buffer.active.type = type;
      for (const sync of this.bufferChanged) sync();
    }
    selectionChanged?: () => void;
    onSelectionChange(callback: () => void) {
      this.selectionChanged = callback;
      return { dispose: () => { this.selectionChanged = undefined; } };
    }
    bells = new Set<() => void>();
    onBell(callback: () => void) {
      this.bells.add(callback);
      return { dispose: () => this.bells.delete(callback) };
    }
    ring() {
      for (const ring of this.bells) ring();
    }
    resizeCb: ((size: { cols: number; rows: number }) => void) | null = null;
    dataCb: ((data: string) => void) | null = null;
    keyHandler: ((event: KeyboardEvent) => boolean) | null = null;
    disposed = false;
    focusCalls = 0;
    clearSelectionCalls = 0;
    clearCalls = 0;
    resetCalls = 0;
    selectAllCalls = 0;
    addons: unknown[] = [];
    selection: string | null = null;
    private parsers = new Set<() => void>();
    parsed() {
      for (const changed of this.parsers) changed();
    }
    onWriteParsed(changed: () => void) {
      this.parsers.add(changed);
      return { dispose: () => this.parsers.delete(changed) };
    }
    constructor(options: Record<string, unknown>) {
      this.options = { ...options };
      instances.push(this);
    }
    loadAddon(addon: unknown): void {
      this.addons.push(addon);
      const candidate = addon as { attach?: (terminal: MockTerminal) => void };
      candidate.attach?.(this);
    }
    open(): void {}
    onData(callback: (data: string) => void): void {
      this.dataCb = callback;
    }
    onResize(callback: (size: { cols: number; rows: number }) => void): void {
      this.resizeCb = callback;
    }
    attachCustomKeyEventHandler(handler: (event: KeyboardEvent) => boolean): void {
      this.keyHandler = handler;
    }
    output: number[] = [];
    write(bytes: Uint8Array | '', done?: () => void): void {
      if (bytes !== '') this.output.push(...bytes);
      done?.();
    }
    dispose(): void {
      this.disposed = true;
    }
    focus(): void {
      this.focusCalls += 1;
    }
    reset(): void {
      this.resetCalls += 1;
    }
    hasSelection(): boolean {
      return this.selection !== null && this.selection.length > 0;
    }
    getSelection(): string {
      return this.selection ?? '';
    }
    clearSelection(): void {
      this.clearSelectionCalls += 1;
      this.selection = null;
    }
    selectAll(): void {
      this.selectAllCalls += 1;
      this.selection = 'all';
    }
    clear(): void {
      this.clearCalls += 1;
    }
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
    resultCb: ((event: SearchResultEvent) => void) | null = null;
    /** Overrides the auto result for this instance (per-tab counts). */
    autoResult: SearchResultEvent | null = null;
    attachedTo: MockTerminal | null = null;
    constructor(_options?: unknown) {
      searchAddons.push(this);
    }
    attach(terminal: MockTerminal): void {
      this.attachedTo = terminal;
    }
    onDidChangeResults(callback: (event: SearchResultEvent) => void): { dispose(): void } {
      this.resultCb = callback;
      return {
        dispose: () => {
          if (this.resultCb === callback) this.resultCb = null;
        },
      };
    }
    emit(resultIndex: number, resultCount: number): void {
      this.resultCb?.({ resultIndex, resultCount });
    }
    private resultFor(term: string): SearchResultEvent {
      if (term.length === 0) return { resultIndex: -1, resultCount: 0 };
      if (this.autoResult !== null) return this.autoResult;
      return autoResults.get(term) ?? { resultIndex: 0, resultCount: 1 };
    }
    findNext(term: string, options?: SearchCall['options']): boolean {
      this.findNextCalls.push({ term, options });
      const result = this.resultFor(term);
      this.emit(result.resultIndex, result.resultCount);
      return result.resultCount > 0;
    }
    findPrevious(term: string, options?: SearchCall['options']): boolean {
      this.findPreviousCalls.push({ term, options });
      const result = this.resultFor(term);
      this.emit(result.resultIndex, result.resultCount);
      return result.resultCount > 0;
    }
    clearActiveDecoration = vi.fn();
    clearDecorations(): void {
      this.clearCalls += 1;
    }
    dispose(): void {
      this.disposed = true;
    }
  }

  class MockFitAddon {
    fit(): void {
      fitCalls.push(1);
    }
  }
  class MockWebLinksAddon {
    constructor(_handler: unknown) {}
  }

  return {
    instances,
    searchAddons,
    autoResults,
    fitCalls,
    scrollCalls,
    MockTerminal,
    MockSearchAddon,
    MockFitAddon,
    MockWebLinksAddon,
  };
});

const contractMock = vi.hoisted(() => ({
  openTerminal: vi.fn(),
  attachTerminal: vi.fn(),
  resumeTerminals: vi.fn(),
  resizeTerminal: vi.fn(),
  writeTerminal: vi.fn(),
  closeTerminal: vi.fn(),
  closeAllTerminals: vi.fn(),
  listenTerminalOutput: vi.fn(),
  listenTerminalExit: vi.fn(),
  listTerminalShells: vi.fn(),
}));

const listeners = vi.hoisted(() => ({
  exit: null as ((event: { id: string; code: number | null; signal: string | null }) => void) | null,
  output: null as ((event: { id: string; data_base64: string }) => void) | null,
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
  xterm.searchAddons.length = 0;
  xterm.fitCalls.length = 0;
  xterm.scrollCalls.length = 0;
  xterm.autoResults.clear();
  listeners.exit = null;
  listeners.output = null;
  for (const mock of Object.values(contractMock)) mock.mockReset();
  contractMock.openTerminal.mockImplementation(defaultOpen);
  contractMock.attachTerminal.mockResolvedValue(undefined);
  contractMock.resumeTerminals.mockImplementation(async (ids: string[]) => ids);
  contractMock.resizeTerminal.mockResolvedValue(undefined);
  contractMock.writeTerminal.mockResolvedValue(undefined);
  contractMock.closeTerminal.mockResolvedValue(true);
  contractMock.closeAllTerminals.mockResolvedValue(0);
  contractMock.listenTerminalOutput.mockImplementation(async (callback) => {
    listeners.output = callback;
    return () => {
      listeners.output = null;
    };
  });
  contractMock.listenTerminalExit.mockImplementation(async (callback) => {
    listeners.exit = callback;
    return () => {
      listeners.exit = null;
    };
  });
  contractMock.listTerminalShells.mockResolvedValue(SHELLS);

  // Deterministic platform: these tests run the Windows/Linux Ctrl+F path
  // unless a test overrides navigator.platform to MacIntel.
  Object.defineProperty(window.navigator, 'platform', {
    value: 'Linux x86_64',
    configurable: true,
  });

  vi.stubGlobal('requestAnimationFrame', (callback: FrameRequestCallback) => {
    callback(0);
    return 1;
  });
  vi.stubGlobal('cancelAnimationFrame', () => undefined);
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
  delete (window.navigator as { platform?: unknown }).platform;
  delete document.documentElement.dataset.resolvedScheme;
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

async function flush(times = 10): Promise<void> {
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

function byTestId<T extends HTMLElement = HTMLElement>(id: string): T | null {
  return container.querySelector<T>(`[data-testid="${id}"]`);
}

function searchInput(): HTMLInputElement | null {
  return byTestId<HTMLInputElement>('terminal-search-input');
}

function statusText(): string {
  return byTestId('terminal-search-status')?.textContent ?? '';
}

function statusTone(): string | null {
  return byTestId('terminal-search-status')?.getAttribute('data-tone') ?? null;
}

function clickTestId(id: string): void {
  const element = byTestId(id);
  if (element === null) throw new Error(`Missing [data-testid="${id}"]`);
  act(() => {
    element.click();
  });
}

function dispatchKey(target: EventTarget, init: KeyboardEventInit): KeyboardEvent {
  const event = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, ...init });
  act(() => {
    target.dispatchEvent(event);
  });
  return event;
}

function pressInput(init: KeyboardEventInit): KeyboardEvent {
  const input = searchInput();
  if (input === null) throw new Error('Search input is not open');
  return dispatchKey(input, init);
}

function typeQuery(value: string): void {
  const input = searchInput();
  if (input === null) throw new Error('Search input is not open');
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set;
  act(() => {
    setter?.call(input, value);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
}

function tabButtons(): HTMLButtonElement[] {
  return Array.from(
    container.querySelectorAll<HTMLButtonElement>('[data-testid="terminal-tab"] .terminal-tab-main'),
  );
}

function searchAddon(index = 0) {
  const addon = xterm.searchAddons[index];
  if (addon === undefined) throw new Error(`Missing search addon ${index}`);
  return addon;
}

function terminal(index = 0) {
  const instance = xterm.instances[index];
  if (instance === undefined) throw new Error(`Missing terminal instance ${index}`);
  return instance;
}

async function openSearchViaButton(): Promise<void> {
  clickTestId('terminal-search-button');
  await flush();
}

function visibleSelection(text: string, index = 0) {
  const instance = terminal(index);
  instance.selection = text;
  Object.assign(instance, {
    getSelectionPosition: () => instance.hasSelection()
      ? { start: { x: 0, y: 0 }, end: { x: text.length, y: 0 } } : undefined,
  });
  Object.assign(instance.buffer.active, {
    length: instance.rows,
    getLine: () => ({ length: instance.cols, isWrapped: false, getCell: () => ({ isInvisible: () => 0 }) }),
  });
}

function attachFindInput(index = 0) {
  const host = container.querySelectorAll('[data-testid="terminal-xterm"]')[index];
  const field = host.appendChild(document.createElement('textarea'));
  const shell = terminal(index);
  shell.textarea = field;
  const sent = vi.fn();
  field.addEventListener('keydown', (event) => {
    if (shell.keyHandler?.(event) !== false) sent(event.key);
  });
  const press = (key: KeyboardEventInit) => {
    act(() => { field.focus(); });
    return dispatchKey(field, key);
  };
  return { field, sent, press };
}

function adjustableSelection(index = 0) {
  const shell = terminal(index);
  const text = 'one two';
  shell.selection = text.slice(0, 3);
  const select = vi.fn((x: number, _y: number, size: number) => {
    shell.selection = text.slice(x, x + size);
  });
  Object.assign(shell, {
    select,
    getSelectionPosition: () => shell.selection
      ? { start: { x: 0, y: 0 }, end: { x: shell.selection.length, y: 0 } } : undefined,
  });
  Object.assign(shell.buffer.active, {
    length: shell.rows,
    getLine: () => ({ length: shell.cols, getCell: () => ({ getWidth: () => 1, isInvisible: () => 0 }) }),
  });
  return select;
}

describe('prompt navigation at shell boundaries', () => {
  const previous = { key: 'ArrowUp', code: 'ArrowUp', ctrlKey: true };
  const next = { key: 'ArrowDown', code: 'ArrowDown', ctrlKey: true };

  async function tracker() {
    const prompts = {
      start: vi.fn(), stop: vi.fn(), dispose: vi.fn(), canJump: () => false,
      jump: vi.fn(() => false), hasPrompt: vi.fn(() => true),
    };
    vi.spyOn(await import('../lib/terminalPrompts'), 'terminalPrompts').mockReturnValue(prompts);
    return prompts;
  }

  it('consumes a jump and both marked boundaries, leaving unmarked keys with the shell', async () => {
    const prompts = await tracker();
    render();
    await flush();
    const field = attachFindInput();
    prompts.jump.mockReturnValueOnce(true);
    expect(field.press(previous).defaultPrevented).toBe(true);
    expect(field.press({ ...previous, repeat: true }).defaultPrevented).toBe(true);
    expect(field.press(next).defaultPrevented).toBe(true);
    expect(prompts.jump.mock.calls).toEqual([[-1], [-1], [1]]);
    expect(field.sent).not.toHaveBeenCalled();
    prompts.hasPrompt.mockReturnValue(false);
    expect(field.press({ ...next, repeat: true, ctrlKey: false }).defaultPrevented).toBe(true);
    expect(field.press(next).defaultPrevented).toBe(false);
    expect(field.sent).toHaveBeenCalledExactlyOnceWith('ArrowDown');
  });

  it('keeps a held jump out of a replacement pane even if the modifier was released', async () => {
    const prompts = await tracker();
    render();
    await flush();
    const left = attachFindInput();
    expect(left.press(previous).defaultPrevented).toBe(true);
    clickTestId('terminal-split-button');
    clickTestId('terminal-split-new');
    await flush();
    const right = attachFindInput(1);
    expect(right.press({ ...previous, repeat: true }).defaultPrevented).toBe(true);
    expect(right.press({ ...previous, repeat: true, ctrlKey: false }).defaultPrevented).toBe(true);
    expect(prompts.jump).toHaveBeenCalledOnce();
    expect(right.sent).not.toHaveBeenCalled();
    expect(right.press({ ...previous, ctrlKey: false }).defaultPrevented).toBe(false);
    expect(right.sent).toHaveBeenCalledExactlyOnceWith('ArrowUp');
  });

  it('respects IME, a direct Find binding and a Windows leader', async () => {
    const prompts = await tracker();
    render();
    await flush();
    const field = attachFindInput();
    expect(field.press({ ...previous, isComposing: true }).defaultPrevented).toBe(false);
    render({ keymap: effectiveKeymap({ terminalLeader: ['F2'] }, false) });
    await flush();
    expect(field.press(previous).defaultPrevented).toBe(false);
    render({ keymap: effectiveKeymap({ findInSession: ['Mod+ArrowUp'] }, false) });
    await flush();
    expect(field.press(previous).defaultPrevented).toBe(true);
    expect(document.activeElement).toBe(searchInput());
    expect(prompts.jump).not.toHaveBeenCalled();
  });
});

describe('unselected terminal scrollback', () => {
  const key = (name: string) => ({ key: name, code: name, shiftKey: true });
  function scroller(index = 0) {
    const field = attachFindInput(index);
    const moves = { scrollToTop: vi.fn(), scrollToBottom: vi.fn(), scrollLines: vi.fn() };
    Object.assign(terminal(index), moves);
    return { ...field, ...moves };
  }

  it.each([1, 24])('moves to boundaries and keeps two context rows where possible at %i rows', async rows => {
    render();
    await flush();
    terminal().rows = rows;
    const field = scroller();
    for (const name of ['Home', 'PageDown', 'PageUp', 'End']) {
      expect(field.press(key(name)).defaultPrevented).toBe(true);
    }
    const step = Math.max(1, rows - 2);
    expect(field.scrollToTop).toHaveBeenCalledOnce();
    expect(field.scrollLines.mock.calls).toEqual([[step], [-step]]);
    expect(field.scrollToBottom).toHaveBeenCalledOnce();
    expect(field.sent).not.toHaveBeenCalled();
  });

  it('preserves ordinary keys, IME, custom Find and alternate buffer input', async () => {
    render({ keymap: effectiveKeymap({ findInSession: ['Mod+Shift+Home'] }, false) });
    await flush();
    const field = scroller();
    expect(field.press({ ...key('Home'), shiftKey: false }).defaultPrevented).toBe(false);
    expect(field.press({ ...key('Home'), isComposing: true }).defaultPrevented).toBe(false);
    expect(field.press({ ...key('End'), keyCode: 229 }).defaultPrevented).toBe(false);
    expect(field.press({ ...key('PageUp'), altKey: true }).defaultPrevented).toBe(false);
    act(() => terminal().switchBuffer('alternate'));
    for (const name of ['Home', 'End', 'PageUp', 'PageDown']) {
      expect(field.press(key(name)).defaultPrevented).toBe(false);
    }
    expect(field.sent).toHaveBeenCalledTimes(8);
    expect(field.press({ ...key('Home'), ctrlKey: true }).defaultPrevented).toBe(true);
    expect(document.activeElement).toBe(searchInput());
    expect(field.scrollToTop).not.toHaveBeenCalled();
    expect(field.scrollLines).not.toHaveBeenCalled();
    expect(field.scrollToBottom).not.toHaveBeenCalled();
  });

  it('keeps held scrolling on its original surface and releases a fresh keystroke', async () => {
    render();
    await flush();
    const left = scroller();
    const page = key('PageUp');
    left.press(page);
    left.press({ ...page, repeat: true });
    expect(left.scrollLines.mock.calls).toEqual([[-22], [-22]]);
    clickTestId('terminal-split-button');
    clickTestId('terminal-split-new');
    await flush();
    const right = scroller(1);
    expect(right.press({ ...page, repeat: true }).defaultPrevented).toBe(true);
    expect(right.press({ ...page, shiftKey: false, repeat: true }).defaultPrevented).toBe(true);
    expect(right.sent).not.toHaveBeenCalled();
    expect(right.scrollLines).not.toHaveBeenCalled();
    expect(right.press({ ...page, shiftKey: false }).defaultPrevented).toBe(false);
    expect(right.sent).toHaveBeenCalledExactlyOnceWith('PageUp');
  });
});

describe('keyboard selection inside xterm', () => {
  const right = { key: 'ArrowRight', code: 'ArrowRight', shiftKey: true };
  it.each(['normal', 'alternate'] as const)('keeps Shift+Arrow out of a selected %s shell', async (type) => {
    render();
    await flush();
    const field = attachFindInput();
    act(() => terminal().switchBuffer(type));
    expect(field.press(right).defaultPrevented).toBe(false);
    const select = adjustableSelection();
    expect(field.press(right).defaultPrevented).toBe(true);
    expect(select).toHaveBeenCalledExactlyOnceWith(0, 0, 4);
    expect(field.press({ ...right, repeat: true }).defaultPrevented).toBe(true);
    expect(select).toHaveBeenLastCalledWith(0, 0, 5);
    terminal().clearSelection();
    expect(field.press({ ...right, repeat: true }).defaultPrevented).toBe(true);
    expect(field.sent).toHaveBeenCalledOnce();
    terminal().keyHandler?.(new KeyboardEvent('keyup', right));
    expect(field.press(right).defaultPrevented).toBe(false);
    expect(field.sent).toHaveBeenCalledTimes(2);
  });

  it('leaves composing input and search-field selection local and refuses detached gestures', async () => {
    render();
    await flush();
    const field = attachFindInput();
    const select = adjustableSelection();
    for (const extra of [{ isComposing: true }, { keyCode: 229 }, { altKey: true }, { ctrlKey: true }]) {
      expect(field.press({ ...right, ...extra }).defaultPrevented).toBe(false);
    }
    expect(field.sent).toHaveBeenCalledTimes(4);
    await openSearchViaButton();
    typeQuery('abc');
    expect(pressInput(right).defaultPrevented).toBe(false);
    // Opening Find releases the previous range. Mirror an addon's new
    // selected match while the query (not the PTY) still owns focus.
    terminal().selection = 'abc';
    expect(terminal().hasSelection()).toBe(true);
    expect(dispatchKey(field.field, right).defaultPrevented).toBe(true);
    expect(document.activeElement).toBe(searchInput());
    expect(select).not.toHaveBeenCalled();
    expect(field.sent).toHaveBeenCalledTimes(4);
  });
});

describe('Find placement in the terminal strip', () => {
  function widthFixture(initial: number) {
    let width = initial;
    vi.stubGlobal('ResizeObserver', undefined);
    Object.defineProperty(HTMLElement.prototype, 'clientWidth', { configurable: true, get: () => width });
    return (value: number) => {
      width = value;
      act(() => window.dispatchEvent(new Event('resize')));
    };
  }

  it('keeps the field, buttons and focus through compact, split and wide layouts', async () => {
    const resize = widthFixture(900);
    render();
    await flush();
    clickTestId('terminal-split-button');
    clickTestId('terminal-split-new');
    await flush();
    await openSearchViaButton();
    typeQuery('hit');
    const bar = byTestId('terminal-search')!;
    const field = searchInput();
    const next = byTestId('terminal-search-next');
    const group = bar.querySelector<HTMLElement>('.terminal-search-query')!;
    expect(bar.closest('.terminal-tabstrip')).not.toBeNull();
    expect(bar.hasAttribute('data-compact')).toBe(false);
    expect(bar.getAttribute('data-active-side')).toBe('right');
    resize(540);
    expect(bar.hasAttribute('data-compact')).toBe(true);
    expect(group.hasAttribute('data-narrow')).toBe(true);
    expect(group.style.maxWidth).toBe('242px');
    resize(460);
    expect(bar.hasAttribute('data-active-side')).toBe(false);
    expect(group.style.maxWidth).toBe('');
    resize(900);
    expect(bar.hasAttribute('data-compact')).toBe(false);
    expect(searchInput()).toBe(field);
    expect(document.activeElement).toBe(field);
    expect(byTestId('terminal-search-next')).toBe(next);
    expect(field?.value).toBe('hit');
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
  });

  it('avoids an obscured match without repositioning on a passive result or moving the viewport', async () => {
    widthFixture(520);
    render();
    await flush();
    await openSearchViaButton();
    const group = byTestId('terminal-search')!.querySelector<HTMLElement>('.terminal-search-query')!;
    const shell = terminal();
    const pane = container.querySelector<HTMLElement>('.terminal-panes')!;
    const screen = document.createElement('div');
    screen.className = 'xterm-screen';
    pane.appendChild(screen);
    const rect = (x: number, y: number, w: number, h: number) => new DOMRect(x, y, w, h);
    vi.spyOn(pane, 'getBoundingClientRect').mockImplementation(() => rect(0, 32, 520, 496));
    vi.spyOn(screen, 'getBoundingClientRect').mockImplementation(() => rect(0, 40, 520, 480));
    vi.spyOn(group, 'getBoundingClientRect').mockImplementation(() => rect(
      group.hasAttribute('data-left') ? 12 : 156, group.hasAttribute('data-bottom') ? 486 : 40, 352, 34,
    ));
    let x = 72;
    let y = 18;
    shell.buffer.active.viewportY = y;
    Object.assign(shell, {
      element: pane,
      getSelectionPosition: () => ({ start: { x, y }, end: { x: x + 3, y } }),
    });
    typeQuery('hit');
    expect(group.hasAttribute('data-left')).toBe(true);
    expect(group.hasAttribute('data-bottom')).toBe(false);
    y++;
    clickTestId('terminal-search-next');
    expect(group.hasAttribute('data-left')).toBe(true);
    x = 35;
    pressInput({ key: 'Enter' });
    expect(group.hasAttribute('data-bottom')).toBe(true);
    y = 41;
    act(() => searchAddon().emit(0, 3));
    expect(group.hasAttribute('data-bottom')).toBe(true);
    pressInput({ key: 'ArrowUp' });
    expect(group.hasAttribute('data-bottom')).toBe(false);
    expect(shell.buffer.active.viewportY).toBe(18);
    expect(xterm.scrollCalls).toHaveLength(0);
    expect(document.activeElement).toBe(searchInput());
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
  });
});

describe('Find while a terminal streams output', () => {
  beforeEach(() => vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'performance'] }));
  afterEach(() => vi.useRealTimers());
  function stream(index = 0, steps = 10) {
    act(() => {
      for (let i = 0; i < steps; i++) {
        terminal(index).parsed();
        vi.advanceTimersByTime(75);
      }
    });
  }

  it('coalesces sustained output in the active pane and leaves short bursts to the search addon', async () => {
    render();
    await flush();
    clickTestId('terminal-split-button');
    clickTestId('terminal-split-new');
    await flush();
    await openSearchViaButton();
    const active = searchAddon(1);
    active.autoResult = { resultIndex: -1, resultCount: 0 };
    typeQuery('ready');
    expect(statusText()).toBe('No matches');
    expect(byTestId<HTMLButtonElement>('terminal-search-next')?.disabled).toBe(true);
    stream(0);
    terminal(1).parsed();
    act(() => vi.advanceTimersByTime(800));
    expect(active.findPreviousCalls).toHaveLength(0);
    active.autoResult = { resultIndex: 1, resultCount: 2 };
    const find = active.findPrevious.bind(active);
    vi.spyOn(active, 'findPrevious').mockImplementation((term, opts) => {
      terminal(1).buffer.active.viewportY = 77;
      return find(term, opts);
    });
    terminal(1).buffer.active.viewportY = 18;
    stream(1, 9);
    expect(statusText()).toBe('No matches');
    stream(1, 1);
    expect(statusText()).toBe('2 / 2');
    expect(byTestId<HTMLButtonElement>('terminal-search-next')?.disabled).toBe(false);
    expect(active.findPreviousCalls).toHaveLength(1);
    expect(terminal(1).buffer.active.viewportY).toBe(18);
    expect(document.activeElement).toBe(searchInput());
    stream(1, 20);
    expect(active.findPreviousCalls).toHaveLength(3);
    expect(searchAddon(0).findPreviousCalls).toHaveLength(0);
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
  });

  // The addon defers a findPrevious after output or resize. Its result event
  // would be too late to prevent replacing or clearing a manual selection.
  function idleRefresh(index: number, query: string) {
    const addon = searchAddon(index);
    setTimeout(() => addon.findPrevious(query), 200);
  }

  it.each([0, 3])('preserves a manual range during an idle refresh with %i hits and permits explicit steps', async count => {
    render();
    await flush();
    await openSearchViaButton();
    const addon = searchAddon();
    addon.autoResult = { resultIndex: count ? 0 : -1, resultCount: count };
    typeQuery('hit');
    if (count) {
      visibleSelection('hit');
      act(() => addon.emit(0, count));
    }
    idleRefresh(0, 'hit');
    act(() => vi.advanceTimersByTime(200));
    expect(addon.findPreviousCalls).toHaveLength(1);

    expect(statusText()).toBe(count ? '1 / 3' : 'No matches');
    idleRefresh(0, 'hit');
    visibleSelection('reader choice');
    const focus = document.activeElement;
    const clear = terminal().clearSelectionCalls;
    act(() => vi.advanceTimersByTime(200));
    expect(addon.findPreviousCalls).toHaveLength(1);
    expect(terminal().selection).toBe('reader choice');
    expect(terminal().clearSelectionCalls).toBe(clear);
    expect(document.activeElement).toBe(focus);
    expect(statusText()).toBe('Find paused');
    expect(statusTone()).toBe('idle');
    expect(searchInput()?.getAttribute('aria-description')).toContain('Press Enter in the Find field');
    expect(byTestId<HTMLButtonElement>('terminal-search-previous')?.disabled).toBe(false);
    expect(byTestId<HTMLButtonElement>('terminal-search-next')?.disabled).toBe(false);

    if (count) {
      pressInput({ key: 'Enter', shiftKey: true });
      expect(addon.findPreviousCalls).toHaveLength(2);
      visibleSelection('another range');
      pressInput({ key: 'Enter' });
      expect(addon.findNextCalls).toHaveLength(2);
    }
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
  });

  it.each(['close', 'switch', 'query', 'restart'])(
    'drops the deferred search after %s without disturbing a new selection', async change => {
      render();
      await flush();
      clickTestId('terminal-split-button');
      clickTestId('terminal-split-new');
      await flush();
      await openSearchViaButton();
      typeQuery('hit');
      const outgoing = searchAddon(1);
      idleRefresh(1, 'hit');
      switch (change) {
        case 'close':
          visibleSelection('keep this when closing', 1);
          pressInput({ key: 'Escape' });
          expect(terminal(1).selection).toBe('keep this when closing');
          idleRefresh(1, '');
          break;
        case 'switch':
          visibleSelection('keep this on the right', 1);
          act(() => tabButtons()[0].click());
          expect(terminal(1).selection).toBe('keep this on the right');
          break;
        case 'query': typeQuery('updated'); break;
        case 'restart':
          act(() => listeners.exit?.({ id: 'term-2', code: 0, signal: null }));
          clickTestId('terminal-restart-button');
          await flush();
          expect(outgoing.disposed).toBe(true);
          break;
      }
      const index = change === 'switch' ? 0 : 1;
      visibleSelection('new selection', index);
      const focus = document.activeElement;
      const calls = terminal(index).clearSelectionCalls;
      act(() => vi.advanceTimersByTime(200));
      expect(outgoing.findPreviousCalls).toHaveLength(0);
      expect(searchAddon(0).findPreviousCalls).toHaveLength(0);
      expect(terminal(index).selection).toBe('new selection');
      expect(terminal(index).clearSelectionCalls).toBe(calls);
      expect(document.activeElement).toBe(focus);
      expect(contractMock.writeTerminal).not.toHaveBeenCalled();
    },
  );

  it.each([false, true])('cleans a trimmed row-zero hit only if it was never reselected (%s)', async reselected => {
    render();
    await flush();
    await openSearchViaButton();
    const shell = terminal();
    const addon = searchAddon();
    const marker = { line: 8, isDisposed: false, dispose: vi.fn() };
    let row = 8;
    Object.assign(shell, {
      getSelectionPosition: () => shell.hasSelection()
        ? { start: { x: 0, y: row }, end: { x: 3, y: row } } : undefined,
      registerMarker: () => marker,
    });
    shell.selection = 'hit';
    addon.autoResult = { resultIndex: 1, resultCount: 2 };
    typeQuery('hit');
    // Programmatic selection changes are followed by a Find result event.
    shell.selectionChanged?.();
    act(() => addon.emit(1, 2));
    marker.isDisposed = true;
    marker.line = -1;
    row = 0;
    shell.selection = 'own';
    if (reselected) shell.selectionChanged?.();
    idleRefresh(0, 'hit');
    act(() => vi.advanceTimersByTime(200));
    expect(addon.findPreviousCalls).toHaveLength(reselected ? 0 : 1);
    expect(shell.selection).toBe(reselected ? 'own' : null);
    expect(addon.clearActiveDecoration).toHaveBeenCalledTimes(reselected ? 0 : 1);
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
  });

  it.each(['enter', 'previous', 'next', 'query', 'close', 'switch'])(
    'reports a deferred refresh once and resumes on %s', async action => {
      render();
      await flush();
      clickTestId('terminal-split-button');
      clickTestId('terminal-split-new');
      await flush();
      await openSearchViaButton();
      const addon = searchAddon(1);
      addon.autoResult = { resultIndex: -1, resultCount: 0 };
      typeQuery('arriving');
      expect(statusText()).toBe('No matches');
      visibleSelection('selected output', 1);
      const field = attachFindInput(1);
      act(() => field.field.focus());
      const status = byTestId('terminal-search-status')!;
      const observer = new MutationObserver(() => {});
      observer.observe(status, { childList: true, characterData: true, subtree: true });
      try {
        stream(1, 10);
        expect(statusText()).toBe('Find paused');
        expect(status.getAttribute('aria-live')).toBe('polite');
        expect(status.title).toContain('keep your terminal selection');
        expect(document.activeElement).toBe(field.field);
        expect(terminal(1).selection).toBe('selected output');
        expect(observer.takeRecords().length).toBeGreaterThan(0);
        addon.autoResult = { resultIndex: 0, resultCount: 2 };
        stream(1, 20);
        idleRefresh(1, 'arriving');
        act(() => vi.advanceTimersByTime(250));
        expect(observer.takeRecords()).toHaveLength(0);
        expect(addon.findPreviousCalls).toHaveLength(0);
        expect(terminal(1).selection).toBe('selected output');
        expect(statusText()).toBe('Find paused');
        expect(field.sent).not.toHaveBeenCalled();
      } finally {
        observer.disconnect();
      }
      if (action === 'close') {
        clickTestId('terminal-search-close');
        expect(searchInput()).toBeNull();
        expect(terminal(1).selection).toBe('selected output');
      } else if (action === 'switch') {
        searchAddon(0).autoResult = { resultIndex: 0, resultCount: 4 };
        act(() => tabButtons()[0].click());
        expect(statusText()).toBe('1 / 4');
        expect(terminal(1).selection).toBe('selected output');
      } else {
        act(() => searchInput()?.focus());
        if (action === 'enter') pressInput({ key: 'Enter' });
        else if (action === 'query') typeQuery('new');
        else clickTestId('terminal-search-' + action);
        expect(statusText()).toBe('1 / 2');
        expect(searchInput()?.getAttribute('aria-description')).toBeNull();
        expect(status.getAttribute('title')).toBeNull();
      }
      expect(contractMock.writeTerminal).not.toHaveBeenCalled();
    },
  );

  it.each([
    { name: 'last row', count: 3, retry: true },
    { name: 'wrapped final line', count: 1000, retry: true },
    { name: 'earlier line', count: 3, retry: false },
    { name: 'no matches', count: 0, retry: false },
    { name: 'no selection', count: 3, retry: false },
    { name: 'replacement selection', count: 3, retry: false },
    { name: 'passive refresh', count: 3, retry: false },
    { name: 'successful first step', count: 3, retry: false },
  ])('wraps a failed explicit Previous only from the final logical line ($name)', async ({ name, count, retry }) => {
    render();
    await flush();
    await openSearchViaButton();
    const addon = searchAddon();
    const shell = terminal();
    const last = shell.buffer.active.baseY + shell.rows - 1;
    const row = name === 'wrapped final line' || name === 'earlier line' ? last - 2 : last;
    Object.assign(shell.buffer.active, {
      getLine: (index: number) => ({ isWrapped: index > row && name === 'wrapped final line' }),
    });
    Object.assign(shell, {
      getSelectionPosition: () => shell.hasSelection()
        ? { start: { x: 0, y: row }, end: { x: 3, y: row } } : undefined,
    });
    if (name !== 'no selection') shell.selection = 'hit';
    addon.autoResult = { resultIndex: 0, resultCount: 3 };
    typeQuery('hit');
    addon.autoResult = { resultIndex: count - 1, resultCount: count };
    const previous = vi.spyOn(xterm.MockSearchAddon.prototype, 'findPrevious');
    try {
      if (name !== 'successful first step') previous.mockImplementationOnce(() => {
        shell.selection = name === 'replacement selection' ? 'own' : null;
        addon.emit(-1, count);
        return false;
      });
      if (name === 'passive refresh') {
        idleRefresh(0, 'hit');
        act(() => vi.advanceTimersByTime(200));
      } else if (name === 'wrapped final line') clickTestId('terminal-search-previous');
      else pressInput({ key: 'Enter', shiftKey: true });
      expect(previous).toHaveBeenCalledTimes(retry ? 2 : 1);
      if (retry) expect(previous.mock.calls[1]).toEqual(previous.mock.calls[0]);
      if (name === 'replacement selection') expect(shell.selection).toBe('own');
      if (name === 'no matches') expect(statusText()).toBe('No matches');
      if (name === 'last row' || name === 'successful first step') expect(statusText()).toBe('3 / 3');
      if (name === 'wrapped final line') expect(statusText()).toBe('1000 / 1000+');
      expect(document.activeElement).toBe(searchInput());
      expect(contractMock.writeTerminal).not.toHaveBeenCalled();
    } finally {
      previous.mockRestore();
    }
  });

  it('protects the beginning of a drag before xterm has a selection to report', async () => {
    render();
    await flush();
    await openSearchViaButton();
    typeQuery('hit');
    const host = byTestId('terminal-xterm')!;
    const matches = host.matches.bind(host);
    const press = vi.spyOn(host, 'matches').mockImplementation(selector => selector === ':active' || matches(selector));
    expect(terminal().hasSelection()).toBe(false);
    idleRefresh(0, 'hit');
    act(() => vi.advanceTimersByTime(200));
    expect(searchAddon().findPreviousCalls).toHaveLength(0);
    press.mockRestore();
    pressInput({ key: 'Enter', shiftKey: true });
    expect(searchAddon().findPreviousCalls).toHaveLength(1);
  });

  it('tracks a surviving match through trim and leaves an evicted match unselected until user navigation', async () => {
    render();
    await flush();
    await openSearchViaButton();
    const shell = terminal();
    const addon = searchAddon();
    const marker = { line: 4, isDisposed: false, dispose: vi.fn() };
    let row = 4;
    Object.assign(shell, {
      getSelectionPosition: () => shell.hasSelection()
        ? { start: { x: 1, y: row }, end: { x: 4, y: row } } : undefined,
      registerMarker: () => marker,
    });
    shell.selection = 'hit';
    addon.autoResult = { resultIndex: 1, resultCount: 4 };
    typeQuery('hit');
    row = marker.line = 3;
    addon.autoResult = { resultIndex: 0, resultCount: 5 };
    stream();
    expect(statusText()).toBe('1 / 5');
    expect(shell.selection).toBe('hit');
    expect(marker.dispose).not.toHaveBeenCalled();
    row = 2;
    shell.selection = 'own';
    stream();
    expect(addon.findPreviousCalls).toHaveLength(1);
    expect(shell.selection).toBe('own');
    marker.isDisposed = true;
    marker.line = -1;
    row = 6;
    shell.selection = 'hit';
    act(() => addon.emit(5, 6));
    expect(statusText()).toBe('6 matches');
    expect(shell.hasSelection()).toBe(false);
    expect(marker.dispose).toHaveBeenCalledOnce();
    expect(addon.clearActiveDecoration).toHaveBeenCalledOnce();
    act(() => addon.emit(6, 7));
    expect(statusText()).toBe('7 matches');
    addon.autoResult = { resultIndex: 0, resultCount: 7 };
    pressInput({ key: 'Enter' });
    expect(statusText()).toBe('1 / 7');
    expect(document.activeElement).toBe(searchInput());
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
  });

  it.each(['blur', 'escape', 'switch', 'query', 'hidden', 'exit', 'chat', 'modal', 'composition'])(
    'cancels a pending live search on %s without redirecting the scan to another shell', async change => {
      render();
      await flush();
      clickTestId('terminal-new-tab');
      await flush();
      await openSearchViaButton();
      typeQuery('hit');
      stream(1, 9);
      switch (change) {
        case 'blur': act(() => tabButtons()[0].focus()); break;
        case 'escape': pressInput({ key: 'Escape' }); break;
        case 'switch': act(() => tabButtons()[0].click()); break;
        case 'query': typeQuery('new'); break;
        case 'hidden': render({ visible: false }); break;
        case 'exit': act(() => listeners.exit?.({ id: 'term-2', code: 0, signal: null })); break;
        case 'chat': render({ chat: { sessionId: 'next', createdAt: 8, parentId: null } }); break;
        case 'modal': render({ pasteBlocked: true }); break;
        case 'composition': searchInput()?.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); break;
      }
      const focus = document.activeElement;
      act(() => vi.advanceTimersByTime(800));
      expect(document.activeElement).toBe(focus);
      expect(searchAddon(0).findPreviousCalls).toHaveLength(0);
      expect(searchAddon(1).findPreviousCalls).toHaveLength(0);
      expect(contractMock.writeTerminal).not.toHaveBeenCalled();
    },
  );
});

describe('terminal control key repeats', () => {
  it.each(['Enter', ' ', 'Escape'])('keeps held %j out of a different field and accepts the next press after blur', async key => {
    render();
    await flush();
    const shell = attachFindInput();
    await openSearchViaButton();
    const field = searchInput()!;
    const held = { key, repeat: true };
    expect(dispatchKey(field, { ...held, isComposing: true }).defaultPrevented).toBe(false);
    expect(dispatchKey(field, { ...held, keyCode: 229 }).defaultPrevented).toBe(false);
    expect(document.activeElement).toBe(field);
    dispatchKey(field, { key });
    if (key !== 'Escape') {
      const event = dispatchKey(field, held);
      if (key === ' ') expect(event.defaultPrevented).toBe(false);
      expect(document.activeElement).toBe(field);
      pressInput({ key: 'Escape' });
    }
    expect(searchInput()).toBeNull();
    expect(shell.press(held).defaultPrevented).toBe(true);
    expect(shell.sent).not.toHaveBeenCalled();
    // No keyup arrived. The very next press and its repeats are normal.
    shell.press({ key });
    shell.press(held);
    expect(shell.sent.mock.calls).toEqual([[key], [key]]);
    act(() => shell.field.blur());
    expect(shell.press(held).defaultPrevented).toBe(true);
    shell.press({ key });
    shell.field.dispatchEvent(new KeyboardEvent('keyup', { key, bubbles: true }));
    expect(shell.press(held).defaultPrevented).toBe(true);
    expect(shell.sent.mock.calls).toEqual([[key], [key], [key]]);
  });

  it('keeps the rename confirmation from activating a tab or writing into its terminal', async () => {
    render();
    await flush();
    const shell = attachFindInput();
    const tab = tabButtons()[0];
    act(() => tab.focus());
    dispatchKey(tab, { key: 'F2' });
    const editor = container.querySelector<HTMLInputElement>('.terminal-name input')!;
    dispatchKey(editor, { key: 'Enter', code: 'NumpadEnter' });
    const held = { key: 'Enter', code: 'NumpadEnter', repeat: true };
    expect(document.activeElement).toBe(tabButtons()[0]);
    expect(dispatchKey(document.activeElement!, held).defaultPrevented).toBe(true);
    expect(shell.press(held).defaultPrevented).toBe(true);
    expect(shell.sent).not.toHaveBeenCalled();
    shell.press({ key: 'Enter' });
    expect(shell.sent.mock.calls).toEqual([['Enter']]);
  });
});

describe.each([false, true])('terminal pane navigation from a live input (Mac %s)', mac => {
  const keymap = effectiveKeymap({}, mac);
  const right = { key: '}', code: 'BracketRight', ctrlKey: !mac, metaKey: mac, shiftKey: true };
  const left = { ...right, key: '{', code: 'BracketLeft' };
  const selected = () => tabButtons().findIndex(node => node.getAttribute('aria-selected') === 'true');

  it('wraps in strip order and never carries held brackets into another PTY', async () => {
    render({ keymap });
    await flush();
    const a = attachFindInput();
    expect(a.press(right).defaultPrevented).toBe(false);
    expect(a.sent).toHaveBeenCalledWith('}');
    a.sent.mockClear();
    clickTestId('terminal-new-tab');
    await flush();
    const b = attachFindInput(1);
    const before = terminal(0).focusCalls;
    expect(b.press(right).defaultPrevented).toBe(true);
    expect(selected()).toBe(0);
    expect(terminal(0).focusCalls).toBeGreaterThan(before);
    expect(b.sent).not.toHaveBeenCalled();
    expect(a.press({ ...right, repeat: true }).defaultPrevented).toBe(true);
    expect(a.press({ key: ']', code: 'BracketRight', repeat: true }).defaultPrevented).toBe(true);
    expect(selected()).toBe(0);
    expect(a.sent).not.toHaveBeenCalled();
    a.press({ key: ']', code: 'BracketRight' });
    expect(a.sent.mock.calls).toEqual([[']']]);
    expect(a.press(left).defaultPrevented).toBe(true);
    expect(selected()).toBe(1);
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(2);
    expect(contractMock.closeTerminal).not.toHaveBeenCalled();
  });

  it('preserves application input and only navigates from the current, uncovered normal shell', async () => {
    render({ keymap });
    await flush();
    clickTestId('terminal-new-tab');
    await flush();
    const b = attachFindInput(1);
    terminal(1).switchBuffer('alternate');
    expect(b.press(right).defaultPrevented).toBe(false);
    terminal(1).switchBuffer('normal');
    terminal(1).modes.mouseTrackingMode = 'vt200';
    expect(b.press(right).defaultPrevented).toBe(false);
    terminal(1).modes.mouseTrackingMode = 'none';
    expect(b.sent.mock.calls).toEqual([['}'], ['}']]);
    act(() => b.field.blur());
    expect(dispatchKey(b.field, right).defaultPrevented).toBe(false);
    expect(selected()).toBe(1);
    const overlay = document.body.appendChild(document.createElement('div'));
    try {
      overlay.setAttribute('aria-modal', 'true');
      expect(b.press(right).defaultPrevented).toBe(true);
      expect(selected()).toBe(1);
    } finally { overlay.remove(); }
    render({ keymap, pasteBlocked: true });
    b.press(right);
    expect(selected()).toBe(1);
    render({ keymap, projectChanging: true });
    b.press(right);
    expect(selected()).toBe(1);
    render({ keymap });
    expect(b.press(right).defaultPrevented).toBe(true);
    expect(selected()).toBe(0);
  });

  it('selects an exited tab on its visible button without restarting or closing it', async () => {
    render({ keymap });
    await flush();
    clickTestId('terminal-new-tab');
    await flush();
    const b = attachFindInput(1);
    act(() => listeners.exit?.({ id: 'term-1', code: 0, signal: null }));
    expect(b.press(right).defaultPrevented).toBe(true);
    expect(selected()).toBe(0);
    expect(document.activeElement).toBe(tabButtons()[0]);
    expect(b.sent).not.toHaveBeenCalled();
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(2);
    expect(contractMock.closeTerminal).not.toHaveBeenCalled();
  });
});

describe('xterm key encoding and workbench focus', () => {
  const enter = { key: 'Enter', code: 'Enter', keyCode: 13 };
  const shifted = { ...enter, shiftKey: true };
  let flushPreedit: (() => void) | undefined;
  beforeEach(() => {
    flushPreedit = undefined;
    // Match the public xterm sequence. The custom handler gets first refusal,
    // then xterm cancels Enter, emits onKey, and delivers the bytes to onData.
    vi.spyOn(xterm.MockTerminal.prototype, 'open').mockImplementation(function (
      this: ReturnType<typeof terminal>, host?: HTMLElement,
    ) {
      if (!host) throw new Error('Missing terminal host');
      const area = this.textarea = host.appendChild(document.createElement('textarea'));
      type OnKey = (event: { key: string; domEvent: KeyboardEvent }) => void;
      let notify: OnKey | undefined;
      Object.assign(this, {
        onKey(callback: OnKey) {
          notify = callback;
          return { dispose() { notify = undefined; } };
        },
      });
      area.addEventListener('keydown', event => {
        if (this.keyHandler?.(event) === false || !['Enter', 'F6', 'Backspace'].includes(event.key) ||
            event.isComposing || event.keyCode === 229) return;
        flushPreedit?.();
        event.preventDefault();
        const key = event.key === 'Backspace'
          ? event.altKey ? '\x1b\x7f' : event.ctrlKey ? '\b' : '\x7f'
          : event.key === 'F6'
          ? event.ctrlKey ? '\x1b[17;5~' : event.shiftKey ? '\x1b[17;2~' : '\x1b[17~'
          : event.altKey ? '\x1b\r' : '\r';
        notify?.({ key, domEvent: event });
        this.dataCb?.(key);
      });
      area.addEventListener('keyup', event => this.keyHandler?.(event));
    });
  });

  function input(index = 0) {
    const field = terminal(index).textarea;
    if (!field) throw new Error('Missing terminal input');
    act(() => field.focus());
    return field;
  }

  it.each(['new', 'activate', 'close'])('blocks held Enter after %s without suppressing deliberate PTY input', async action => {
    render();
    await flush();
    if (action !== 'new') {
      clickTestId('terminal-new-tab');
      await flush();
    }
    const button = action === 'activate' ? tabButtons()[0] : action === 'close'
      ? container.querySelector<HTMLButtonElement>('.terminal-tab.is-active .terminal-tab-close')!
      : byTestId<HTMLButtonElement>('terminal-new-tab')!;
    act(() => button.focus());
    expect(dispatchKey(button, enter).defaultPrevented).toBe(false);
    expect(dispatchKey(button, { ...enter, repeat: true }).defaultPrevented).toBe(true);
    act(() => button.click());
    await flush();
    const next = input(action === 'new' ? 1 : 0);
    dispatchKey(next, { ...enter, repeat: true });
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(2);
    expect(contractMock.closeTerminal).toHaveBeenCalledTimes(action === 'close' ? 1 : 0);
    dispatchKey(next, enter);
    dispatchKey(next, { ...enter, repeat: true });
    const id = action === 'new' ? 'term-2' : 'term-1';
    expect(contractMock.writeTerminal.mock.calls).toEqual([[id, '\r'], [id, '\r']]);
  });

  const f6 = { key: 'F6', code: 'F6', keyCode: 117 };
  function regions() {
    return {
      inputRef: { current: null as null | ((workspace: string) => HTMLTextAreaElement | null) },
      onMoveRegion: vi.fn(() => true),
      keymap: effectiveKeymap({}, false),
    };
  }

  it('offers only the active input and never sends a consumed F6 gesture to either shell', async () => {
    const props = regions();
    const workspace = '/work/project';
    render(props);
    await flush();
    const field = input();
    const source = props.inputRef.current!;
    expect(source(workspace)).toBe(field);
    expect(source('/work/other')).toBeNull();
    expect(byTestId('terminal-pane')?.getAttribute('aria-keyshortcuts')).toBe('F6 Shift+F6 Control+F6');
    expect(byTestId('terminal-hide-button')?.title).toContain('Ctrl+F6');
    dispatchKey(field, f6);
    dispatchKey(field, { ...f6, repeat: true });
    dispatchKey(field, { ...f6, shiftKey: true });
    dispatchKey(field, { ...f6, isComposing: true });
    dispatchKey(field, { ...f6, keyCode: 229 });
    expect(props.onMoveRegion).toHaveBeenCalledTimes(2);
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
    dispatchKey(field, { ...f6, ctrlKey: true });
    dispatchKey(field, { ...f6, repeat: true });
    expect(contractMock.writeTerminal).toHaveBeenCalledExactlyOnceWith('term-1', '\x1b[17~');
    clickTestId('terminal-new-tab');
    await flush();
    const second = input(1);
    expect(source(workspace)).toBeNull();
    expect(props.inputRef.current?.(workspace)).toBe(second);
    dispatchKey(field, f6);
    dispatchKey(second, { ...f6, repeat: true });
    expect(props.onMoveRegion).toHaveBeenCalledTimes(2);
    expect(contractMock.writeTerminal).toHaveBeenCalledOnce();
    await openSearchViaButton();
    expect(props.inputRef.current?.(workspace)).toBeNull();
    expect(document.activeElement).toBe(searchInput());
    dispatchKey(second, f6);
    expect(document.activeElement).toBe(searchInput());
    expect(props.onMoveRegion).toHaveBeenCalledTimes(2);
    expect(contractMock.writeTerminal).toHaveBeenCalledOnce();
  });

  it('leaves direct F6 in leader mode with the program and offers both prefixed directions', async () => {
    const props = regions();
    const leader = { keymap: effectiveKeymap({ terminalLeader: ['F2'] }, false), available: () => true, run: vi.fn() };
    render({ ...props, keymap: leader.keymap, leader });
    await flush();
    const field = input();
    expect(byTestId('terminal-pane')?.getAttribute('aria-keyshortcuts')).toBe('F2');
    expect(byTestId('terminal-pane')?.getAttribute('aria-description')).toContain('F2 then F6');
    dispatchKey(field, f6);
    dispatchKey(field, { ...f6, ctrlKey: true });
    for (const shiftKey of [false, true]) {
      dispatchKey(field, { key: 'F2', code: 'F2' });
      expect(container.querySelector('.terminal-leader')?.textContent).toContain('Previous region');
      dispatchKey(field, { ...f6, shiftKey });
      expect(container.querySelector('.terminal-leader')).toBeNull();
    }
    expect(props.onMoveRegion).toHaveBeenCalledTimes(2);
    expect(leader.run).not.toHaveBeenCalled();
    expect(contractMock.writeTerminal.mock.calls).toEqual([['term-1', '\x1b[17~'], ['term-1', '\x1b[17;5~']]);
  });

  it('keeps a user-assigned Find on F6 and refuses focus and shell F6 while blocked', async () => {
    const props = regions();
    render({ ...props, pasteBlocked: true });
    await flush();
    const field = input();
    expect(props.inputRef.current?.('/work/project')).toBeNull();
    dispatchKey(field, f6);
    dispatchKey(field, { ...f6, ctrlKey: true });
    render({ ...props, keymap: effectiveKeymap({ findInSession: ['F6'] }, false) });
    dispatchKey(field, f6);
    await flush();
    expect(document.activeElement).toBe(searchInput());
    expect(props.onMoveRegion).not.toHaveBeenCalled();
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
  });

  it('keeps shell F6 discoverable without offering to enter a covered workbench', async () => {
    const props = regions();
    render({ ...props, inputRef: undefined });
    await flush();
    const field = input();
    expect(byTestId('terminal-pane')?.getAttribute('aria-keyshortcuts')).toBe('Control+F6');
    expect(byTestId('terminal-hide-button')?.title).not.toContain('region');
    expect(byTestId('terminal-hide-button')?.title).toContain('Ctrl+F6');
    dispatchKey(field, { ...f6, ctrlKey: true });
    expect(contractMock.writeTerminal).toHaveBeenCalledExactlyOnceWith('term-1', '\x1b[17~');
    expect(props.onMoveRegion).not.toHaveBeenCalled();
  });

  it.each(['normal', 'alternate'] as const)('keeps other Return chords intact in %s', async mode => {
    render();
    await flush();
    const field = input();
    act(() => terminal().switchBuffer(mode));
    for (const key of [enter, shifted, { ...shifted, code: 'NumpadEnter' },
      { ...enter, altKey: true }, { ...shifted, ctrlKey: true }, { ...shifted, metaKey: true },
      { ...shifted, isComposing: true }, { ...shifted, keyCode: 229 }]) dispatchKey(field, key);
    expect(contractMock.writeTerminal.mock.calls).toEqual([
      ['term-1', '\r'], ['term-1', '\x1b\r'], ['term-1', '\x1b\r'],
      ['term-1', '\x1b\r'], ['term-1', '\r'], ['term-1', '\r'],
    ]);
  });

  it.each(['MacIntel', 'Win32'])('translates only a focused macOS Command+Delete in a running shell on %s', async platform => {
    Object.defineProperty(window.navigator, 'platform', { value: platform, configurable: true });
    render();
    await flush();
    const field = input();
    const del = { key: 'Backspace', keyCode: 8, code: 'Backspace' };
    const cmd = { ...del, metaKey: true };
    dispatchKey(field, cmd);
    if (platform === 'MacIntel') {
      dispatchKey(field, { ...cmd, repeat: true });
      dispatchKey(field, { ...del, repeat: true });
      field.dispatchEvent(new KeyboardEvent('keyup', del));
    }
    dispatchKey(field, del);
    dispatchKey(field, { ...del, altKey: true });
    dispatchKey(field, { ...del, ctrlKey: true });
    dispatchKey(field, { ...cmd, shiftKey: true });
    dispatchKey(field, { ...cmd, isComposing: true });
    expect(contractMock.writeTerminal.mock.calls.map(([, data]) => data)).toEqual([
      platform === 'MacIntel' ? '\x15' : '\x7f', '\x7f', '\x1b\x7f', '\b', '\x7f',
    ]);
  });

  it('refuses Command+Delete in covered or unfocused terminals and honors a reassigned chord', async () => {
    Object.defineProperty(window.navigator, 'platform', { value: 'MacIntel', configurable: true });
    render({ toggleChords: ['Mod+Backspace'] });
    await flush();
    const field = input();
    const cmd = { key: 'Backspace', keyCode: 8, code: 'Backspace', metaKey: true };
    expect(dispatchKey(field, cmd).defaultPrevented).toBe(false);
    render();
    field.blur();
    expect(dispatchKey(field, cmd).defaultPrevented).toBe(true);
    await openSearchViaButton();
    expect(dispatchKey(field, cmd).defaultPrevented).toBe(true);
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
  });

  it('preserves launch order and consumes held repeats after Shift is released', async () => {
    let release!: () => void;
    contractMock.attachTerminal.mockImplementationOnce(() => new Promise<void>(resolve => { release = resolve; }));
    render();
    await flush();
    const field = input();
    terminal().dataCb?.('notes');
    dispatchKey(field, shifted);
    dispatchKey(field, { ...shifted, repeat: true });
    dispatchKey(field, { ...enter, repeat: true });
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
    release();
    await flush();
    expect(contractMock.writeTerminal.mock.calls).toEqual([['term-1', 'notes\x1b\r']]);
    field.dispatchEvent(new KeyboardEvent('keyup', enter));
    dispatchKey(field, enter);
    expect(contractMock.writeTerminal.mock.calls).toEqual([['term-1', 'notes\x1b\r'], ['term-1', '\r']]);
  });

  it.each(['current', 'blur', 'later input'])('rechecks a clean preedit after %s', async cause => {
    render();
    await flush();
    const field = input();
    field.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
    field.value = '候補';
    flushPreedit = () => {
      terminal().dataCb?.(field.value);
      if (cause === 'blur') { field.blur(); field.focus(); }
      if (cause === 'later input') terminal().dataCb?.('x');
    };
    dispatchKey(field, shifted);
    const expected = ['候補'];
    if (cause === 'current') expected.push('\x1b\r');
    if (cause === 'later input') expected.push('x');
    expect(contractMock.writeTerminal.mock.calls).toEqual(expected.map(data => ['term-1', data]));
  });

  it('leaves shortcuts and Find in charge, refusing unfocused keys', async () => {
    render({ toggleChords: ['Shift+Enter'] });
    await flush();
    const field = input();
    expect(dispatchKey(field, shifted).defaultPrevented).toBe(false);
    render();
    await openSearchViaButton();
    typeQuery('selected');
    const previous = searchAddon().findPreviousCalls.length;
    expect(pressInput(shifted).defaultPrevented).toBe(true);
    expect(searchAddon().findPreviousCalls).toHaveLength(previous + 1);
    expect(dispatchKey(field, shifted).defaultPrevented).toBe(true);
    expect(document.activeElement).toBe(searchInput());
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
  });
});

describe('Find in fullscreen terminal applications', () => {
  const find = { key: 'f', code: 'KeyF', ctrlKey: true };
  const shifted = { ...find, shiftKey: true };
  const custom = { key: 'F8', code: 'F8' };
  const hint = () => byTestId('terminal-search-button')?.title;
  const mode = (type: 'normal' | 'alternate') => act(() => {
    terminal().switchBuffer(type);
    terminal().parsed?.();
  });

  it('lets fullscreen programs handle Ctrl+F without the bubbling toolbar pressing Find again', async () => {
    render();
    await flush();
    const { press, sent } = attachFindInput();
    mode('alternate');
    expect(hint()).toContain('Ctrl+Shift+F');
    expect(press(find).defaultPrevented).toBe(false);
    expect(sent).toHaveBeenCalledExactlyOnceWith('f');
    expect(searchInput()).toBeNull();
    expect(press(shifted).defaultPrevented).toBe(true);
    await flush();
    expect(document.activeElement).toBe(searchInput());
    expect(sent).toHaveBeenCalledOnce();
    pressInput({ key: 'Escape' });
    expect(dispatchKey(tabButtons()[0], find).defaultPrevented).toBe(true);
    await flush();
    expect(document.activeElement).toBe(searchInput());
    pressInput({ key: 'Escape' });
    mode('normal');
    expect(hint()).toContain('Ctrl+F');
    expect(press(find).defaultPrevented).toBe(true);
    expect(sent).toHaveBeenCalledOnce();
    expect(searchInput()).not.toBeNull();
  });

  it('cannot transfer a held chord from a shell to Find or from Find back to the shell', async () => {
    render();
    await flush();
    const { press, sent } = attachFindInput();
    mode('alternate');
    press(find);
    press({ ...find, repeat: true });
    expect(sent).toHaveBeenCalledTimes(2);
    mode('normal');
    expect(press({ ...find, repeat: true }).defaultPrevented).toBe(true);
    expect(searchInput()).toBeNull();
    press(find);
    expect(searchInput()).not.toBeNull();
    pressInput({ key: 'Escape' });
    mode('alternate');
    expect(press({ ...find, repeat: true }).defaultPrevented).toBe(true);
    expect(searchInput()).toBeNull();
    expect(sent).toHaveBeenCalledTimes(2);
    press(find);
    expect(sent).toHaveBeenCalledTimes(3);
  });

  it('updates existing shell, toolbar and query bindings, including disabling Find shortcuts', async () => {
    render({ keymap: effectiveKeymap({ findInSession: ['F8'] }, false) });
    await flush();
    mode('alternate');
    const { press, sent } = attachFindInput();
    expect(hint()).toContain('F8');
    expect(press(shifted).defaultPrevented).toBe(false);
    expect(press(find).defaultPrevented).toBe(false);
    expect(press(custom).defaultPrevented).toBe(true);
    await flush();
    expect(sent).toHaveBeenCalledTimes(2);
    typeQuery('abc');
    expect(pressInput(custom).defaultPrevented).toBe(true);
    expect(searchInput()?.selectionStart).toBe(0);
    expect(searchInput()?.selectionEnd).toBe(3);
    pressInput({ key: 'Escape' });
    render({ keymap: effectiveKeymap({ findInSession: [] }, false) });
    expect(hint()).toBe('Find in terminal');
    expect(byTestId('terminal-search-button')?.getAttribute('aria-keyshortcuts')).toBeNull();
    expect(press(custom).defaultPrevented).toBe(false);
    expect(press(shifted).defaultPrevented).toBe(false);
    mode('normal');
    expect(press(find).defaultPrevented).toBe(false);
    expect(dispatchKey(tabButtons()[0], find).defaultPrevented).toBe(false);
    expect(searchInput()).toBeNull();
    await openSearchViaButton();
    expect(document.activeElement).toBe(searchInput());
    expect(xterm.instances).toHaveLength(1);
  });

  it('does not seize composing, layout or unfocused events', async () => {
    render();
    await flush();
    const { press, field } = attachFindInput();
    for (const input of [{ isComposing: true }, { key: 'Process' }, { key: 'Dead' }, { altKey: true }]) {
      expect(press({ ...find, ...input }).defaultPrevented).toBe(false);
    }
    expect(searchInput()).toBeNull();
    act(() => tabButtons()[0].focus());
    dispatchKey(field, find);
    expect(searchInput()).toBeNull();
    expect(document.activeElement).toBe(tabButtons()[0]);
    expect(press({ ...find, key: 'а' }).defaultPrevented).toBe(true);
    expect(searchInput()).not.toBeNull();
    expect(pressInput({ ...find, repeat: true, isComposing: true }).defaultPrevented).toBe(false);
  });

  it('respects the terminal leader while keeping Shift+Find directly available', async () => {
    const keymap = effectiveKeymap({ terminalLeader: ['F2'] }, false);
    const leader = { keymap, run: vi.fn(), available: () => true };
    render({ keymap, leader });
    await flush();
    const { press, sent } = attachFindInput();
    expect(press(find).defaultPrevented).toBe(false);
    expect(sent).toHaveBeenCalledExactlyOnceWith('f');
    expect(press(shifted).defaultPrevented).toBe(true);
    expect(searchInput()).not.toBeNull();
    pressInput({ key: 'Escape' });
    mode('alternate');
    press({ key: 'F2', code: 'F2' });
    press({ key: 'f', code: 'KeyF' });
    await flush();
    expect(document.activeElement).toBe(searchInput());
    expect(leader.run).not.toHaveBeenCalled();
    expect(sent).toHaveBeenCalledOnce();
  });
});

describe('temporary terminal selection search', () => {
  async function remember() {
    render();
    await flush();
    await openSearchViaButton();
    typeQuery('prior');
    clickTestId('terminal-search-regex');
    clickTestId('terminal-search-whole-word');
    pressInput({ key: 'Escape' });
    await flush();
  }

  it.each(['keyboard', 'menu', 'toolbar'])('uses only a temporary literal from %s', async (source) => {
    const clipboard = vi.spyOn(await import('../lib/clipboard'), 'readClipboardText');
    await remember();
    const value = ' private 🪴[ ';
    visibleSelection(value);
    const clears = terminal().clearSelectionCalls;
    switch (source) {
      case 'keyboard':
        act(() => { terminal().keyHandler?.(new KeyboardEvent('keydown', { key: 'f', ctrlKey: true })); });
        break;
      case 'toolbar': await openSearchViaButton(); break;
      case 'menu':
        act(() => {
          byTestId('terminal-pane')!.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
        });
        clickTestId('terminal-menu-find');
        break;
    }
    await flush();
    const input = searchInput()!;
    expect(input.value).toBe(value);
    expect(document.activeElement).toBe(input);
    expect([input.selectionStart, input.selectionEnd]).toEqual([0, value.length]);
    expect(input.getAttribute('aria-description')).toContain('Temporary selection search');
    expect(terminal().clearSelectionCalls).toBe(clears);
    expect(searchAddon().findNextCalls.at(-1)).toMatchObject({ term: value, options: { regex: false, wholeWord: false } });
    expect(byTestId<HTMLButtonElement>('terminal-search-regex')?.disabled).toBe(true);
    typeQuery('edited private[');
    clickTestId('terminal-search-case');
    await flush();
    expect(searchAddon().findNextCalls.at(-1)).toMatchObject({
      term: 'edited private[', options: { caseSensitive: true, regex: false },
    });
    pressInput({ key: 'Escape' });
    await openSearchViaButton();
    expect(input.isConnected).toBe(false);
    expect(searchInput()?.value).toBe('prior');
    expect(searchAddon().findNextCalls.at(-1)).toMatchObject({
      term: 'prior', options: { regex: true, caseSensitive: false, wholeWord: true },
    });
    expect(JSON.stringify(localStorage)).not.toContain('private');
    expect(clipboard).not.toHaveBeenCalled();
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
  });

  it.each(['live', 'text', 'moved', 'trimmed', 'concealed', 'reselected'])(
    'starts only the first literal lookup at the original visible selection when %s', async (change) => {
      await remember();
      visibleSelection('repeat');
      const shell = terminal();
      const addon = searchAddon();
      const next = addon.findNext.bind(addon);
      const starts: Array<string | null> = [];
      vi.spyOn(addon, 'findNext').mockImplementation((...args) => {
        starts.push(shell.selection);
        return next(...args);
      });
      // Output or a selection change can arrive between opening the field
      // and the first lookup. Even identical text can now be a different hit.
      document.addEventListener('focusin', () => {
        switch (change) {
          case 'text': shell.selection = 'edited'; break;
          case 'moved': Object.assign(shell, {
            getSelectionPosition: () => shell.hasSelection()
              ? { start: { x: 0, y: 1 }, end: { x: 6, y: 1 } } : undefined,
          }); break;
          case 'trimmed': shell.parsed(); break;
          case 'concealed': Object.assign(shell.buffer.active, {
            getLine: () => ({ getCell: () => ({ isInvisible: () => 1 }) }),
          }); break;
          case 'reselected': shell.selectionChanged?.(); break;
        }
      }, { once: true });
      await openSearchViaButton();
      expect(searchInput()?.value).toBe('repeat');
      expect(starts).toEqual([change === 'live' ? 'repeat' : null]);
      expect(addon.findNextCalls.at(-1)?.term).toBe('repeat');
      visibleSelection('repeat');
      clickTestId('terminal-search-case');
      expect(starts).toHaveLength(2);
      expect(starts[1]).toBeNull();
      pressInput({ key: 'Escape' });
      await openSearchViaButton();
      expect(searchInput()?.value).toBe('prior');
      expect(starts).toHaveLength(3);
      expect(starts[2]).toBeNull();
      expect(contractMock.writeTerminal).not.toHaveBeenCalled();
    },
  );

  it.each(['tab', 'chat', 'alternate', 'hidden', 'restart', 'workspace'])(
    'restores the previous query on %s without passing the selection to another owner', async (change) => {
      await remember();
      visibleSelection('selected');
      await openSearchViaButton();
      const input = searchInput()!;
      expect(input.value).toBe('selected');
      const cleared = searchAddon().clearCalls;
      switch (change) {
        case 'tab': clickTestId('terminal-new-tab'); break;
        case 'chat': render({ chat: { sessionId: 'other', createdAt: 57, parentId: null } }); break;
        case 'alternate': act(() => terminal().switchBuffer('alternate')); break;
        case 'hidden': render({ visible: false }); render(); break;
        case 'restart':
          act(() => listeners.exit?.({ id: 'term-1', code: 0, signal: null }));
          clickTestId('terminal-restart-button');
          break;
        case 'workspace': render({ workspacePath: '/new' }); break;
      }
      await flush();
      expect(input.isConnected).toBe(false);
      if (!searchInput()) await openSearchViaButton();
      expect(searchInput()?.value).toBe(change === 'workspace' ? '' : 'prior');
      expect(byTestId<HTMLButtonElement>('terminal-search-regex')?.disabled).toBe(false);
      if (change !== 'workspace') expect(searchAddon().clearCalls).toBeGreaterThan(cleared);
      expect(xterm.searchAddons.flatMap((addon) => addon.findNextCalls)
        .filter((call) => call.term === 'selected')).toHaveLength(1);
      expect(contractMock.writeTerminal).not.toHaveBeenCalled();
    },
  );

  it('can clear the selection and type a new query with ordinary search controls', async () => {
    await remember();
    visibleSelection('selected');
    await openSearchViaButton();
    typeQuery('');
    expect(document.activeElement).toBe(searchInput());
    expect(byTestId<HTMLButtonElement>('terminal-search-regex')?.disabled).toBe(false);
    typeQuery('user typed');
    pressInput({ key: 'Escape' });
    await openSearchViaButton();
    expect(searchInput()?.value).toBe('user typed');
  });

  it('skips a selection in hidden or scrolled-away cells before reading it', async () => {
    await remember();
    visibleSelection('offscreen');
    const read = vi.spyOn(terminal(), 'getSelection');
    terminal().buffer.active.viewportY = 3;
    await openSearchViaButton();
    expect(read).not.toHaveBeenCalled();
    expect(searchInput()?.value).toBe('prior');
    pressInput({ key: 'Escape' });
    visibleSelection('hidden');
    terminal().buffer.active.viewportY = 0;
    byTestId('terminal-xterm')!.setAttribute('inert', '');
    await openSearchViaButton();
    expect(read).not.toHaveBeenCalled();
    expect(searchInput()?.value).toBe('prior');
  });
});

describe('Focused terminal leader', () => {
  const key = { key: 'F2', code: 'F2' };
  const next = { key: 'k', code: 'KeyK' };
  const hint = () => container.querySelector('.terminal-leader');
  const leader = () => ({
    keymap: effectiveKeymap({ terminalLeader: ['F2'] }, false),
    run: vi.fn(),
    available: vi.fn(() => true),
  });

  /** Install the exact terminal input exposed by xterm's public textarea
   * property. A DOM listener here represents the ordinary PTY input path. */
  function focusInput(index = 0) {
    const host = container.querySelectorAll('[data-testid="terminal-xterm"]')[index];
    const field = document.createElement('textarea');
    host.appendChild(field);
    terminal(index).textarea = field;
    const received = vi.fn();
    field.addEventListener('keydown', received);
    act(() => { field.focus(); });
    return { field, received };
  }

  it('keeps default input and double-tap passthrough, then runs one action without writing to the PTY', async () => {
    render();
    await flush();
    const { field, received } = focusInput();
    expect(byTestId('terminal-pane')?.hasAttribute('aria-keyshortcuts')).toBe(false);
    expect(dispatchKey(field, key).defaultPrevented).toBe(false);
    expect(received).toHaveBeenCalledOnce();
    const config = leader();
    render({ leader: config });
    expect(byTestId('terminal-pane')?.getAttribute('aria-keyshortcuts')).toBe('F2');
    expect(dispatchKey(field, key).defaultPrevented).toBe(true);
    expect(hint()?.getAttribute('role')).toBe('status');
    expect(hint()?.textContent).toContain('Send key');
    expect(hint()?.textContent).toContain('Palette');
    expect(received).toHaveBeenCalledOnce();
    expect(dispatchKey(field, { ...key, repeat: true }).defaultPrevented).toBe(true);
    expect(dispatchKey(field, key).defaultPrevented).toBe(false);
    expect(received).toHaveBeenCalledTimes(2);
    expect(hint()).toBeNull();
    dispatchKey(field, key);
    expect(dispatchKey(field, next).defaultPrevented).toBe(true);
    expect(config.run).toHaveBeenCalledExactlyOnceWith('commandPalette');
    expect(hint()).toBeNull();
    expect(dispatchKey(field, { ...next, repeat: true }).defaultPrevented).toBe(true);
    expect(dispatchKey(field, next).defaultPrevented).toBe(false);
    expect(received).toHaveBeenCalledTimes(3);
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
    expect(contractMock.openTerminal).toHaveBeenCalledOnce();
  });

  it('cancels on Escape, focus loss, composition, a new owner, reset and hidden panels', async () => {
    const config = leader();
    render({ leader: config });
    await flush();
    const { field } = focusInput();
    dispatchKey(field, key);
    expect(dispatchKey(field, { key: 'Escape' }).defaultPrevented).toBe(true);
    expect(hint()).toBeNull();
    dispatchKey(field, key);
    act(() => { window.dispatchEvent(new Event('blur')); });
    expect(hint()).toBeNull();
    dispatchKey(field, key);
    act(() => { field.blur(); });
    expect(hint()).toBeNull();
    act(() => { field.focus(); });
    dispatchKey(field, key);
    expect(dispatchKey(field, { ...next, isComposing: true }).defaultPrevented).toBe(false);
    expect(hint()).toBeNull();
    dispatchKey(field, key);
    render({ leader: { ...config } });
    expect(hint()).toBeNull();
    dispatchKey(field, key);
    render();
    expect(hint()).toBeNull();
    render({ leader: config });
    dispatchKey(field, key);
    render({ visible: false, leader: config });
    expect(hint()).toBeNull();
    render({ leader: config });
    expect(dispatchKey(field, next).defaultPrevented).toBe(false);
    expect(config.run).not.toHaveBeenCalled();
  });

  it('leaves other text controls untouched and invalidates a prefix when navigation becomes blocked', async () => {
    const config = leader();
    render({ leader: config });
    await flush();
    const { field } = focusInput();
    const other = document.createElement('input');
    other.type = 'password';
    field.parentElement!.appendChild(other);
    act(() => { other.focus(); });
    expect(dispatchKey(other, key).defaultPrevented).toBe(false);
    expect(dispatchKey(field, key).defaultPrevented).toBe(false);
    expect(hint()).toBeNull();
    act(() => { field.focus(); });
    dispatchKey(field, key);
    expect(hint()).not.toBeNull();
    config.available.mockReturnValue(false);
    expect(dispatchKey(field, next).defaultPrevented).toBe(false);
    expect(hint()).toBeNull();
    expect(dispatchKey(field, key).defaultPrevented).toBe(false);
    expect(config.run).not.toHaveBeenCalled();
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
  });

  it('uses terminal tab navigation and Find without commandeering the search field or invoking close', async () => {
    const config = leader();
    render({ leader: config });
    await flush();
    const a = focusInput();
    dispatchKey(a.field, key);
    clickTestId('terminal-new-tab');
    await flush();
    expect(hint()).toBeNull();
    const b = focusInput(1);
    expect(a.field.closest('[role=tabpanel]')?.hasAttribute('aria-keyshortcuts')).toBe(false);
    expect(b.field.closest('[role=tabpanel]')?.getAttribute('aria-keyshortcuts')).toBe('F2');
    dispatchKey(b.field, key);
    dispatchKey(b.field, { key: 'Tab', ctrlKey: true });
    await flush();
    expect(tabButtons()[0]?.getAttribute('aria-selected')).toBe('true');
    act(() => { a.field.focus(); });
    dispatchKey(a.field, key);
    dispatchKey(a.field, { key: 'w', code: 'KeyW' });
    expect(contractMock.closeTerminal).not.toHaveBeenCalled();
    dispatchKey(a.field, key);
    dispatchKey(a.field, { key: 'f', code: 'KeyF' });
    await flush();
    expect(searchInput()).not.toBeNull();
    expect(document.activeElement).toBe(searchInput());
    expect(pressInput(key).defaultPrevented).toBe(false);
    expect(hint()).toBeNull();
    expect(config.run).not.toHaveBeenCalled();
  });

  it('expires exactly once and clears the pending timeout when the panel unmounts', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'Date'] });
    try {
      const config = leader();
      render({ leader: config });
      await flush();
      const { field } = focusInput();
      dispatchKey(field, key);
      act(() => { vi.advanceTimersByTime(TERMINAL_LEADER_TIMEOUT_MS - 1); });
      expect(hint()).not.toBeNull();
      act(() => { vi.advanceTimersByTime(1); });
      expect(hint()).toBeNull();
      expect(dispatchKey(field, next).defaultPrevented).toBe(false);
      dispatchKey(field, key);
      const armedTimers = vi.getTimerCount();
      expect(armedTimers).toBeGreaterThan(0);
      act(() => root.render(null));
      expect(vi.getTimerCount()).toBeLessThan(armedTimers);
      act(() => { vi.advanceTimersByTime(TERMINAL_LEADER_TIMEOUT_MS); });
      expect(config.run).not.toHaveBeenCalled();
    } finally {
      vi.useRealTimers();
    }
  });
});

describe('TerminalPanel — T103 terminal search', () => {
  it('opens from the toolbar button with accessible controls and starts idle', async () => {
    render();
    await flush();
    expect(xterm.instances.length).toBe(1);
    expect(xterm.searchAddons.length).toBe(1);
    expect(searchAddon().attachedTo).toBe(terminal());
    // SearchAddon 0.16 needs xterm's proposed API (decorations/selection
    // position); the terminal must keep it enabled for search to work.
    expect(terminal().options.allowProposedApi).toBe(true);
    // The addon is loaded on the xterm instance (fit + web links + search).
    expect(terminal().addons).toContain(searchAddon());

    const button = byTestId<HTMLButtonElement>('terminal-search-button');
    expect(button).not.toBeNull();
    expect(button?.getAttribute('aria-label')).toBe('Find in terminal');
    expect(button?.getAttribute('aria-pressed')).toBe('false');
    expect(byTestId('terminal-search')).toBeNull();

    await openSearchViaButton();

    const bar = byTestId('terminal-search');
    expect(bar?.getAttribute('role')).toBe('search');
    expect(bar?.getAttribute('aria-label')).toBe('Find in terminal');
    expect(button?.getAttribute('aria-pressed')).toBe('true');
    const input = searchInput();
    expect(input?.getAttribute('placeholder')).toBe('Find in terminal');
    expect(input?.getAttribute('aria-label')).toBe('Find in terminal');
    expect(input?.value).toBe('');
    expect(document.activeElement).toBe(input);
    expect(statusText()).toBe('Type to search');
    expect(statusTone()).toBe('idle');
    expect(byTestId('terminal-search-status')?.getAttribute('role')).toBe('status');
    expect(byTestId('terminal-search-status')?.getAttribute('aria-live')).toBe('polite');

    // Toggle labels + pressed states, prev/next disabled without a query.
    expect(byTestId('terminal-search-case')?.getAttribute('aria-label')).toBe('Case sensitive');
    expect(byTestId('terminal-search-regex')?.getAttribute('aria-label')).toBe('Regular expression');
    expect(byTestId('terminal-search-whole-word')?.getAttribute('aria-label')).toBe('Whole word');
    for (const id of [
      'terminal-search-case',
      'terminal-search-regex',
      'terminal-search-whole-word',
    ]) {
      expect(byTestId(id)?.getAttribute('aria-pressed')).toBe('false');
    }
    expect(byTestId<HTMLButtonElement>('terminal-search-previous')?.disabled).toBe(true);
    expect(byTestId<HTMLButtonElement>('terminal-search-next')?.disabled).toBe(true);
    // Opening the bar alone does not call the addon.
    expect(searchAddon().findNextCalls).toHaveLength(0);
    expect(searchAddon().findPreviousCalls).toHaveLength(0);
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
  });

  it('runs a live search, shows the addon count, and steps next/previous with Enter/Shift+Enter/↑/↓ and buttons', async () => {
    xterm.autoResults.set('error', { resultIndex: 1, resultCount: 3 });
    render();
    await flush();
    await openSearchViaButton();
    typeQuery('error');
    await flush();

    const addon = searchAddon();
    expect(addon.findNextCalls).toHaveLength(1);
    expect(addon.findNextCalls[0]?.term).toBe('error');
    expect(addon.findNextCalls[0]?.options).toEqual({
      caseSensitive: false,
      regex: false,
      wholeWord: false,
      decorations: terminalSearchDecorations('dark'),
    });
    expect(statusText()).toBe('2 / 3');
    expect(statusTone()).toBe('match');
    expect(byTestId<HTMLButtonElement>('terminal-search-previous')?.disabled).toBe(false);
    expect(byTestId<HTMLButtonElement>('terminal-search-next')?.disabled).toBe(false);
    // Typing into the search field never reaches the PTY.
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();

    // Enter → findNext (synchronous onDidChangeResults updates the count).
    xterm.autoResults.set('error', { resultIndex: 2, resultCount: 3 });
    const enter = pressInput({ key: 'Enter' });
    await flush();
    expect(enter.defaultPrevented).toBe(true);
    expect(addon.findNextCalls).toHaveLength(2);
    expect(addon.findNextCalls[1]?.term).toBe('error');
    expect(statusText()).toBe('3 / 3');

    // Shift+Enter → findPrevious.
    xterm.autoResults.set('error', { resultIndex: 1, resultCount: 3 });
    const shiftEnter = pressInput({ key: 'Enter', shiftKey: true });
    await flush();
    expect(shiftEnter.defaultPrevented).toBe(true);
    expect(addon.findPreviousCalls).toHaveLength(1);
    expect(addon.findPreviousCalls[0]?.term).toBe('error');
    expect(statusText()).toBe('2 / 3');

    // ArrowDown → next; ArrowUp → previous.
    pressInput({ key: 'ArrowDown' });
    await flush();
    expect(addon.findNextCalls).toHaveLength(3);
    pressInput({ key: 'ArrowUp' });
    await flush();
    expect(addon.findPreviousCalls).toHaveLength(2);

    // Buttons call the same addon direction.
    clickTestId('terminal-search-next');
    await flush();
    expect(addon.findNextCalls).toHaveLength(4);
    clickTestId('terminal-search-previous');
    await flush();
    expect(addon.findPreviousCalls).toHaveLength(3);

    // Options are re-sent on every step (so decorations/toggles always apply).
    expect(addon.findPreviousCalls[2]?.options?.caseSensitive).toBe(false);
    expect(addon.findPreviousCalls[2]?.options?.decorations).toEqual(
      terminalSearchDecorations('dark'),
    );
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
    expect(terminal().disposed).toBe(false);
  });

  it('keeps the current match while typing and updates the count from streaming onDidChangeResults events', async () => {
    xterm.autoResults.set('err', { resultIndex: 0, resultCount: 1 });
    xterm.autoResults.set('error', { resultIndex: 0, resultCount: 2 });
    render();
    await flush();
    await openSearchViaButton();
    const addon = searchAddon();
    // Opening the bar with an empty query clears any previous decorations once.
    const clearsAfterOpen = addon.clearCalls;
    const selectionClearsAfterOpen = terminal().clearSelectionCalls;

    typeQuery('err');
    await flush();
    expect(addon.findNextCalls).toHaveLength(1);
    expect(statusText()).toBe('1 / 1');
    // Extending the query does not clear decorations first (the addon keeps
    // the current match when it still matches the extended term).
    expect(addon.clearCalls).toBe(clearsAfterOpen);
    expect(terminal().clearSelectionCalls).toBe(selectionClearsAfterOpen);

    typeQuery('error');
    await flush();
    expect(addon.findNextCalls).toHaveLength(2);
    expect(addon.findNextCalls[1]?.term).toBe('error');
    expect(addon.clearCalls).toBe(clearsAfterOpen);
    expect(statusText()).toBe('1 / 2');

    // Output streams in: the addon re-runs its search and fires new results.
    act(() => addon.emit(1, 2));
    expect(statusText()).toBe('2 / 2');
    act(() => addon.emit(2, 5));
    expect(statusText()).toBe('3 / 5');
    act(() => addon.emit(-1, 3));
    expect(statusText()).toBe('3 matches');
    expect(statusTone()).toBe('match');
    act(() => addon.emit(-1, 0));
    expect(statusText()).toBe('No matches');
    expect(statusTone()).toBe('no-match');
    // Previous/next are disabled again while there are no matches.
    expect(byTestId<HTMLButtonElement>('terminal-search-next')?.disabled).toBe(true);
    expect(byTestId<HTMLButtonElement>('terminal-search-previous')?.disabled).toBe(true);

    act(() => addon.emit(0, 4));
    expect(statusText()).toBe('1 / 4');
    expect(byTestId<HTMLButtonElement>('terminal-search-next')?.disabled).toBe(false);
  });

  it.each([false, true])('steps only the focused terminal Find bar with fixed match keys (Mac %s)', async mac => {
    Object.defineProperty(window.navigator, 'platform', { value: mac ? 'MacIntel' : 'Win32', configurable: true });
    const keymap = effectiveKeymap({ findNext: ['Shift+F3'], findPrevious: ['F3'] }, mac);
    render({ keymap });
    await flush();
    const shell = attachFindInput();
    const ctrl = { key: 'g', code: 'KeyG', ctrlKey: true };
    const next = { key: 'g', code: 'KeyG', ctrlKey: !mac, metaKey: mac };
    const previous = { ...next, key: 'G', shiftKey: true };
    expect(shell.press(ctrl).defaultPrevented).toBe(false);
    expect(shell.sent.mock.calls).toEqual([['g']]);
    await openSearchViaButton();
    typeQuery('needle');
    const addon = searchAddon();
    expect(byTestId('terminal-search-next')?.getAttribute('aria-keyshortcuts'))
      .toBe(mac ? 'Meta+G Control+G' : 'Control+G');
    expect(byTestId('terminal-search-previous')?.title).toContain(mac ? '⇧⌘G' : 'Ctrl+Shift+G');
    expect(pressInput({ key: 'F3', code: 'F3', shiftKey: true }).defaultPrevented).toBe(false);
    expect(pressInput({ key: 'F3', code: 'F3' }).defaultPrevented).toBe(false);
    expect(pressInput({ ...next, isComposing: true }).defaultPrevented).toBe(false);
    expect(pressInput({ ...next, keyCode: 229 }).defaultPrevented).toBe(false);
    expect(pressInput({ ...next, altKey: true }).defaultPrevented).toBe(false);
    expect(pressInput(next).defaultPrevented).toBe(true);
    expect(pressInput({ ...next, repeat: true }).defaultPrevented).toBe(true);
    expect(pressInput(previous).defaultPrevented).toBe(true);
    expect(document.activeElement).toBe(searchInput());
    const toggle = byTestId('terminal-search-case')!;
    act(() => toggle.focus());
    expect(pressInput(next).defaultPrevented).toBe(true);
    expect(dispatchKey(toggle, ctrl).defaultPrevented).toBe(true);
    expect(document.activeElement).toBe(toggle);
    expect(addon.findNextCalls.map(call => call.term)).toEqual(['needle', 'needle', 'needle']);
    expect(addon.findPreviousCalls.map(call => call.term)).toEqual(['needle']);
    render({ keymap, pasteBlocked: true });
    dispatchKey(toggle, ctrl);
    expect(addon.findNextCalls).toHaveLength(3);
    expect(shell.sent).toHaveBeenCalledOnce();
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
  });

  it('passes Case sensitive / Regex / Whole word toggles as addon options and restarts the search from the top', async () => {
    xterm.autoResults.set('Error', { resultIndex: 0, resultCount: 2 });
    render();
    await flush();
    await openSearchViaButton();
    typeQuery('Error');
    await flush();
    const addon = searchAddon();
    expect(addon.findNextCalls).toHaveLength(1);

    clickTestId('terminal-search-case');
    await flush();
    expect(byTestId('terminal-search-case')?.getAttribute('aria-pressed')).toBe('true');
    expect(addon.findNextCalls).toHaveLength(2);
    expect(addon.findNextCalls[1]?.options?.caseSensitive).toBe(true);
    expect(addon.findNextCalls[1]?.options?.regex).toBe(false);
    expect(addon.findNextCalls[1]?.options?.wholeWord).toBe(false);
    // A toggle change clears decorations + selection so the search restarts at
    // the top instead of skipping the current match.
    expect(addon.clearCalls).toBeGreaterThanOrEqual(1);
    expect(terminal().clearSelectionCalls).toBeGreaterThanOrEqual(1);
    expect(statusText()).toBe('1 / 2');

    clickTestId('terminal-search-regex');
    await flush();
    expect(byTestId('terminal-search-regex')?.getAttribute('aria-pressed')).toBe('true');
    expect(addon.findNextCalls[2]?.options).toMatchObject({
      caseSensitive: true,
      regex: true,
      wholeWord: false,
    });

    clickTestId('terminal-search-whole-word');
    await flush();
    expect(byTestId('terminal-search-whole-word')?.getAttribute('aria-pressed')).toBe('true');
    expect(addon.findNextCalls[3]?.options).toMatchObject({
      caseSensitive: true,
      regex: true,
      wholeWord: true,
    });

    // Toggling one flag off keeps the other flags intact.
    clickTestId('terminal-search-case');
    await flush();
    expect(addon.findNextCalls[4]?.options).toMatchObject({
      caseSensitive: false,
      regex: true,
      wholeWord: true,
    });
    expect(byTestId('terminal-search-case')?.getAttribute('aria-pressed')).toBe('false');
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();

    // Light scheme → Light highlight decorations (resolved on each search).
    document.documentElement.dataset.resolvedScheme = 'light';
    clickTestId('terminal-search-regex');
    clickTestId('terminal-search-whole-word');
    await flush();
    expect(addon.findNextCalls[5]?.options?.decorations).toEqual(
      terminalSearchDecorations('light'),
    );
    expect(addon.findNextCalls[5]?.options?.decorations).not.toEqual(
      terminalSearchDecorations('dark'),
    );
  });

  it('reports an invalid regex without calling the addon and recovers when the pattern is valid', async () => {
    xterm.autoResults.set('error', { resultIndex: 0, resultCount: 3 });
    render();
    await flush();
    await openSearchViaButton();
    typeQuery('error');
    await flush();
    const addon = searchAddon();
    expect(addon.findNextCalls).toHaveLength(1);
    expect(statusText()).toBe('1 / 3');

    clickTestId('terminal-search-regex');
    await flush();
    expect(addon.findNextCalls).toHaveLength(2);
    expect(addon.findNextCalls[1]?.options?.regex).toBe(true);

    const callsBefore = addon.findNextCalls.length;
    const clearsBefore = addon.clearCalls;
    typeQuery('[');
    await flush();
    expect(addon.findNextCalls).toHaveLength(callsBefore);
    expect(addon.clearCalls).toBeGreaterThan(clearsBefore);
    expect(statusText()).toBe('Invalid regex');
    expect(statusTone()).toBe('error');
    expect(byTestId('terminal-search-status')?.classList.contains('is-error')).toBe(true);
    expect(byTestId('terminal-search-status')?.getAttribute('title')).toBe(
      'Invalid regular expression',
    );
    expect(byTestId<HTMLButtonElement>('terminal-search-next')?.disabled).toBe(true);
    expect(byTestId<HTMLButtonElement>('terminal-search-previous')?.disabled).toBe(true);

    // Fixing the pattern resumes the live search and clears the error.
    xterm.autoResults.set('foo|bar', { resultIndex: 1, resultCount: 2 });
    typeQuery('foo|bar');
    await flush();
    expect(addon.findNextCalls).toHaveLength(callsBefore + 1);
    expect(addon.findNextCalls[callsBefore]?.term).toBe('foo|bar');
    expect(addon.findNextCalls[callsBefore]?.options?.regex).toBe(true);
    expect(statusText()).toBe('2 / 2');
    expect(statusTone()).toBe('match');
    expect(byTestId('terminal-search-status')?.getAttribute('title')).toBeNull();

    // Turning regex off makes the same bracketed text a plain literal query.
    typeQuery('[');
    await flush();
    expect(statusText()).toBe('Invalid regex');
    clickTestId('terminal-search-regex');
    await flush();
    expect(statusTone()).not.toBe('error');
    expect(addon.findNextCalls.at(-1)?.term).toBe('[');
    expect(addon.findNextCalls.at(-1)?.options?.regex).toBe(false);
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
  });

  it('Esc closes the bar, clears decorations + selection, restores terminal focus and remembers the query; reopening restarts from the top', async () => {
    xterm.autoResults.set('error', { resultIndex: 0, resultCount: 3 });
    render();
    await flush();
    await openSearchViaButton();
    typeQuery('error');
    await flush();
    const addon = searchAddon();
    const terminalInstance = terminal();
    const clearsBefore = addon.clearCalls;
    const selectionClearsBefore = terminalInstance.clearSelectionCalls;
    const focusBefore = terminalInstance.focusCalls;

    const escape = pressInput({ key: 'Escape' });
    await flush();
    expect(escape.defaultPrevented).toBe(true);
    expect(byTestId('terminal-search')).toBeNull();
    expect(searchInput()).toBeNull();
    expect(addon.clearCalls).toBeGreaterThan(clearsBefore);
    expect(terminalInstance.clearSelectionCalls).toBeGreaterThan(selectionClearsBefore);
    expect(terminalInstance.focusCalls).toBeGreaterThan(focusBefore);
    expect(byTestId('terminal-search-button')?.getAttribute('aria-pressed')).toBe('false');
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();

    // Reopen: the query + toggles are remembered and the search is re-run from
    // the top (decorations/selection cleared first), with the query selected.
    xterm.autoResults.set('error', { resultIndex: 0, resultCount: 3 });
    const nextCallsBefore = addon.findNextCalls.length;
    const clearsBeforeReopen = addon.clearCalls;
    const selectionClearsBeforeReopen = terminalInstance.clearSelectionCalls;
    await openSearchViaButton();
    const reopened = searchInput();
    expect(reopened?.value).toBe('error');
    expect(document.activeElement).toBe(reopened);
    expect(reopened?.selectionStart).toBe(0);
    expect(reopened?.selectionEnd).toBe('error'.length);
    expect(addon.findNextCalls).toHaveLength(nextCallsBefore + 1);
    expect(addon.findNextCalls.at(-1)?.term).toBe('error');
    expect(addon.clearCalls).toBeGreaterThan(clearsBeforeReopen);
    expect(terminalInstance.clearSelectionCalls).toBeGreaterThan(selectionClearsBeforeReopen);
    expect(statusText()).toBe('1 / 3');

    // The X button closes and restores terminal focus too.
    const focusBeforeX = terminalInstance.focusCalls;
    clickTestId('terminal-search-close');
    await flush();
    expect(byTestId('terminal-search')).toBeNull();
    expect(terminalInstance.focusCalls).toBeGreaterThan(focusBeforeX);

    // Esc from a (non-input) toggle button also closes + focuses the terminal.
    await openSearchViaButton();
    clickTestId('terminal-search-regex');
    await flush();
    const regexButton = byTestId<HTMLButtonElement>('terminal-search-regex');
    regexButton?.focus();
    const focusBeforeButtonEsc = terminalInstance.focusCalls;
    dispatchKey(regexButton as HTMLElement, { key: 'Escape' });
    await flush();
    expect(byTestId('terminal-search')).toBeNull();
    expect(terminalInstance.focusCalls).toBeGreaterThan(focusBeforeButtonEsc);
    // Toggle state survived (regex is still on) even though the bar closed.
    await openSearchViaButton();
    expect(byTestId('terminal-search-regex')?.getAttribute('aria-pressed')).toBe('true');
  });

  it('Ctrl+F in xterm opens the search without sending ^F to the shell; normal keys and existing chords are unchanged', async () => {
    render();
    await flush();
    const terminalInstance = terminal();
    const addon = searchAddon();
    const callsBefore = addon.findNextCalls.length;

    // Ctrl+F while the terminal has focus → handled here, never onData/PTY.
    const findEvent = new KeyboardEvent('keydown', {
      key: 'f',
      code: 'KeyF',
      ctrlKey: true,
      bubbles: true,
      cancelable: true,
    });
    let handled = true;
    act(() => {
      handled = terminalInstance.keyHandler?.(findEvent) ?? true;
    });
    await flush();
    expect(handled).toBe(false);
    expect(findEvent.defaultPrevented).toBe(true);
    expect(byTestId('terminal-search')).not.toBeNull();
    expect(document.activeElement).toBe(searchInput());
    expect(terminalInstance.dataCb).toBeTypeOf('function');
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();

    // Typing in the query still never reaches onData/terminal_write.
    typeQuery('needle');
    await flush();
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
    expect(addon.findNextCalls).toHaveLength(callsBefore + 1);

    // Esc closes and normal typing goes back to the shell (onData → terminal_write).
    pressInput({ key: 'Escape' });
    await flush();
    const plain = new KeyboardEvent('keydown', {
      key: 'a',
      code: 'KeyA',
      bubbles: true,
      cancelable: true,
    });
    let plainHandled = false;
    act(() => {
      plainHandled = terminalInstance.keyHandler?.(plain) ?? false;
    });
    expect(plainHandled).toBe(true);
    expect(plain.defaultPrevented).toBe(false);
    act(() => terminalInstance.dataCb?.('a'));
    expect(contractMock.writeTerminal).toHaveBeenCalledWith('term-1', 'a');

    // Existing toggle chord (Ctrl+J) is still passed up to App and does not
    // open the terminal search.
    const toggle = new KeyboardEvent('keydown', {
      key: 'j',
      code: 'KeyJ',
      ctrlKey: true,
      bubbles: true,
      cancelable: true,
    });
    let toggleHandled = true;
    act(() => {
      toggleHandled = terminalInstance.keyHandler?.(toggle) ?? true;
    });
    await flush();
    expect(toggleHandled).toBe(false);
    expect(byTestId('terminal-search')).toBeNull();

    // Ctrl+F on a panel control (tab button) opens it via the panel handler;
    // the same chord outside the panel (e.g. composer focus) does nothing here.
    const tab = tabButtons()[0];
    const controlEvent = dispatchKey(tab as HTMLElement, {
      key: 'f',
      code: 'KeyF',
      ctrlKey: true,
    });
    await flush();
    expect(controlEvent.defaultPrevented).toBe(true);
    expect(byTestId('terminal-search')).not.toBeNull();
    expect(document.activeElement).toBe(searchInput());
    pressInput({ key: 'Escape' });
    await flush();

    const outside = dispatchKey(document.body, { key: 'f', code: 'KeyF', ctrlKey: true });
    await flush();
    expect(outside.defaultPrevented).toBe(false);
    expect(byTestId('terminal-search')).toBeNull();
  });

  it('uses ⌘F on macOS and leaves Ctrl+F for the shell', async () => {
    Object.defineProperty(window.navigator, 'platform', {
      value: 'MacIntel',
      configurable: true,
    });
    render();
    await flush();
    const terminalInstance = terminal();

    const ctrlF = new KeyboardEvent('keydown', {
      key: 'f',
      code: 'KeyF',
      ctrlKey: true,
      bubbles: true,
      cancelable: true,
    });
    let ctrlHandled = false;
    act(() => {
      ctrlHandled = terminalInstance.keyHandler?.(ctrlF) ?? false;
    });
    await flush();
    expect(ctrlHandled).toBe(true);
    expect(ctrlF.defaultPrevented).toBe(false);
    expect(byTestId('terminal-search')).toBeNull();

    const metaF = new KeyboardEvent('keydown', {
      key: 'f',
      code: 'KeyF',
      metaKey: true,
      bubbles: true,
      cancelable: true,
    });
    let metaHandled = true;
    act(() => {
      metaHandled = terminalInstance.keyHandler?.(metaF) ?? true;
    });
    await flush();
    expect(metaHandled).toBe(false);
    expect(metaF.defaultPrevented).toBe(true);
    expect(byTestId('terminal-search')).not.toBeNull();
    expect(document.activeElement).toBe(searchInput());
    // Toolbar tooltip + menu kbd use the macOS label.
    expect(byTestId('terminal-search-button')?.getAttribute('title')).toContain('⌘F');
    // ⌘F inside the query selects the existing query (browser-find style).
    typeQuery('needle');
    await flush();
    const input = searchInput() as HTMLInputElement;
    input.setSelectionRange(1, 3);
    const again = dispatchKey(input, { key: 'f', code: 'KeyF', metaKey: true });
    expect(again.defaultPrevented).toBe(true);
    expect(input.selectionStart).toBe(0);
    expect(input.selectionEnd).toBe('needle'.length);
    expect(byTestId('terminal-search')).not.toBeNull();
  });

  it('opens from the right-click menu (Find in terminal · shortcut hint) and closes on Esc from a toggle', async () => {
    render();
    await flush();
    const pane = byTestId('terminal-pane');
    if (pane === null) throw new Error('Missing terminal pane');
    act(() => {
      pane.dispatchEvent(
        new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: 120, clientY: 120 }),
      );
    });
    await flush();
    expect(byTestId('terminal-context-menu')).not.toBeNull();
    const findItem = byTestId<HTMLButtonElement>('terminal-menu-find');
    expect(findItem?.textContent).toContain('Find in terminal');
    expect(findItem?.querySelector('kbd')?.textContent).toBe('Ctrl+F');

    clickTestId('terminal-menu-find');
    await flush();
    expect(byTestId('terminal-context-menu')).toBeNull();
    expect(byTestId('terminal-search')).not.toBeNull();
    expect(document.activeElement).toBe(searchInput());
    expect(searchAddon().findNextCalls).toHaveLength(0);

    // Toggle button mousedown keeps focus in the input.
    typeQuery('error');
    await flush();
    const caseButton = byTestId<HTMLButtonElement>('terminal-search-case');
    const mouseDown = new MouseEvent('mousedown', { bubbles: true, cancelable: true });
    act(() => {
      caseButton?.dispatchEvent(mouseDown);
    });
    expect(mouseDown.defaultPrevented).toBe(true);
    // The toolbar button is now pressed; clicking it toggles the bar closed and
    // restores terminal focus.
    expect(byTestId('terminal-search-button')?.getAttribute('aria-pressed')).toBe('true');
    const focusBefore = terminal().focusCalls;
    clickTestId('terminal-search-button');
    await flush();
    expect(byTestId('terminal-search')).toBeNull();
    expect(terminal().focusCalls).toBeGreaterThan(focusBefore);
  });

  it('hands focus to the new terminal only after attach, retaining typed Find and its flags', async () => {
    render();
    await flush();
    await openSearchViaButton();
    typeQuery('private text');
    clickTestId('terminal-search-case');
    let release!: () => void;
    contractMock.attachTerminal.mockImplementationOnce(() => new Promise<void>(resolve => { release = resolve; }));
    clickTestId('terminal-new-tab');
    await flush();
    expect(searchInput()?.value).toBe('private text');
    expect(document.activeElement).toBe(searchInput());
    expect(terminal(1).focusCalls).toBe(0);
    release();
    await flush();
    expect(searchInput()).toBeNull();
    expect(terminal(1).focusCalls).toBe(1);
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
    expect(JSON.stringify(localStorage)).not.toContain('private text');
    await openSearchViaButton();
    expect(searchInput()?.value).toBe('private text');
    expect(byTestId('terminal-search-case')?.getAttribute('aria-pressed')).toBe('true');
    expect(document.activeElement).toBe(searchInput());
  });

  it.each(['edit', 'caret', 'pointer', 'blur', 'tab', 'chat', 'exit', 'blocked', 'composition'])(
    'leaves Find and current focus alone after %s during New Terminal', async change => {
      render();
      await flush();
      await openSearchViaButton();
      typeQuery('original');
      let release!: () => void;
      contractMock.attachTerminal.mockImplementationOnce(() => new Promise<void>(resolve => { release = resolve; }));
      clickTestId('terminal-new-tab');
      await flush();
      const field = searchInput()!;
      expect(document.activeElement).toBe(field);
      switch (change) {
        case 'edit': typeQuery('later'); break;
        case 'caret': pressInput({ key: 'ArrowLeft' }); break;
        case 'pointer': field.dispatchEvent(new Event('pointerdown', { bubbles: true })); break;
        case 'blur': tabButtons()[0].focus(); break;
        case 'tab': act(() => tabButtons()[0].click()); act(() => tabButtons()[1].click()); break;
        case 'chat': render({ chat: { sessionId: 'other', createdAt: 57, parentId: null } }); break;
        case 'exit': act(() => listeners.exit?.({ id: 'term-2', code: 0, signal: null })); break;
        case 'blocked': render({ pasteBlocked: true }); render(); break;
        case 'composition': field.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); break;
      }
      const focus = document.activeElement;
      release();
      await flush();
      expect(searchInput()).toBe(field);
      expect(searchInput()?.value).toBe(change === 'edit' ? 'later' : 'original');
      expect(document.activeElement).toBe(focus);
      expect(terminal(1).focusCalls).toBe(0);
      expect(contractMock.writeTerminal).not.toHaveBeenCalled();
      expect(contractMock.closeTerminal.mock.calls).toEqual(change === 'chat' ? [['term-2']] : []);
    },
  );

  it('keeps Find open through a refused attach and retry', async () => {
    render();
    await flush();
    await openSearchViaButton();
    typeQuery('original');
    contractMock.attachTerminal.mockRejectedValueOnce(new Error('start refused'));
    clickTestId('terminal-new-tab');
    await flush();
    expect(searchInput()?.value).toBe('original');
    expect(document.activeElement).toBe(searchInput());
    expect(byTestId('terminal-error-overlay')?.textContent).toContain('start refused');
    clickTestId('terminal-retry-button');
    await flush();
    expect(contractMock.attachTerminal).toHaveBeenCalledTimes(3);
    expect(searchInput()?.value).toBe('original');
    expect(document.activeElement).toBe(searchInput());
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
    expect(contractMock.closeTerminal.mock.calls).toEqual([['term-2']]);
  });

  it('re-targets the active tab on tab switch, ignores inactive addon events, and closes when the last tab closes', async () => {
    const onClosePanel = vi.fn();
    render({ onClosePanel });
    await flush();
    // Create a second terminal (becomes active).
    clickTestId('terminal-new-tab');
    await flush();
    expect(xterm.instances).toHaveLength(2);
    expect(xterm.searchAddons).toHaveLength(2);
    const [addonA, addonB] = [searchAddon(0), searchAddon(1)];
    addonA.autoResult = { resultIndex: 1, resultCount: 4 };
    addonB.autoResult = { resultIndex: 0, resultCount: 2 };

    // Switch to tab 1, open the search there and type 'alpha' → 2 / 4 in A.
    act(() => tabButtons()[0]?.click());
    await flush();
    await openSearchViaButton();
    typeQuery('alpha');
    await flush();
    expect(addonA.findNextCalls).toHaveLength(1);
    expect(statusText()).toBe('2 / 4');

    // An event from the inactive tab's addon must not change the count.
    act(() => addonB.emit(0, 99));
    expect(statusText()).toBe('2 / 4');

    // Switch to tab 2: the search is retargeted to B's terminal, A's
    // decorations/selection cleared, B searched from its top and the input
    // keeps focus.
    const clearsA = addonA.clearCalls;
    const clearsB = addonB.clearCalls;
    const selectionsA = terminal(0).clearSelectionCalls;
    act(() => tabButtons()[1]?.click());
    await flush();
    expect(addonA.clearCalls).toBeGreaterThan(clearsA);
    expect(terminal(0).clearSelectionCalls).toBeGreaterThan(selectionsA);
    expect(addonB.clearCalls).toBeGreaterThan(clearsB);
    expect(addonB.findNextCalls).toHaveLength(1);
    expect(addonB.findNextCalls[0]?.term).toBe('alpha');
    expect(statusText()).toBe('1 / 2');
    expect(document.activeElement).toBe(searchInput());
    // A late event from the now-inactive A addon is ignored as well.
    act(() => addonA.emit(0, 50));
    expect(statusText()).toBe('1 / 2');

    // Switch back to tab 1 → A re-searched, count comes from A again.
    act(() => tabButtons()[0]?.click());
    await flush();
    expect(addonA.findNextCalls).toHaveLength(2);
    expect(statusText()).toBe('2 / 4');

    // Close the active tab: B becomes active, is searched, and A's addon +
    // result listener are disposed with its terminal.
    const closeButtons = () =>
      Array.from(
        container.querySelectorAll<HTMLButtonElement>('[data-testid="terminal-tab-close"]'),
      );
    act(() => closeButtons()[0]?.click());
    await flush();
    expect(addonA.disposed).toBe(true);
    expect(addonA.resultCb).toBeNull();
    expect(terminal(0).disposed).toBe(true);
    expect(addonB.findNextCalls).toHaveLength(2);
    expect(statusText()).toBe('1 / 2');
    expect(byTestId('terminal-search')).not.toBeNull();
    expect(document.activeElement).toBe(searchInput());

    // Closing the last tab closes the panel + search bar and disposes its addon.
    act(() => closeButtons()[0]?.click());
    await flush();
    expect(onClosePanel).toHaveBeenCalledTimes(1);
    expect(addonB.disposed).toBe(true);
    expect(addonB.resultCb).toBeNull();
    expect(byTestId('terminal-search')).toBeNull();

    // Reopening the panel (App flips open false → true) mounts a fresh
    // terminal with the search still closed.
    render({ onClosePanel, open: false });
    await flush();
    render({ onClosePanel });
    await flush();
    expect(xterm.instances).toHaveLength(3);
    expect(xterm.searchAddons).toHaveLength(3);
    expect(byTestId('terminal-search')).toBeNull();
    expect(searchAddon(2).findNextCalls).toHaveLength(0);
    expect(searchAddon(2).clearCalls).toBe(0);
  });

  it('replaces the SearchAddon after Clear and Restart so stale cached matches/highlights reset', async () => {
    xterm.autoResults.set('alpha', { resultIndex: 0, resultCount: 2 });
    render();
    await flush();
    await openSearchViaButton();
    typeQuery('alpha');
    await flush();
    const firstAddon = searchAddon();
    expect(statusText()).toBe('1 / 2');
    expect(firstAddon.findNextCalls).toHaveLength(1);
    expect(xterm.searchAddons).toHaveLength(1);

    // Clear via the right-click menu → term.clear(), then a fresh SearchAddon
    // (the old one's line cache would still hold the pre-clear rows) and a
    // fresh search on the cleared buffer (mock reports no matches afterwards).
    const pane = byTestId('terminal-pane');
    if (pane === null) throw new Error('Missing terminal pane');
    act(() => {
      pane.dispatchEvent(
        new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: 100, clientY: 100 }),
      );
    });
    await flush();
    xterm.autoResults.set('alpha', { resultIndex: -1, resultCount: 0 });
    const selectionClearsBefore = terminal().clearSelectionCalls;
    clickTestId('terminal-menu-clear');
    await flush();
    expect(terminal().clearCalls).toBe(1);
    expect(xterm.searchAddons).toHaveLength(2);
    const clearedAddon = searchAddon(1);
    expect(clearedAddon).not.toBe(firstAddon);
    expect(firstAddon.disposed).toBe(true);
    expect(firstAddon.resultCb).toBeNull();
    // The old addon is not reused for the cleared buffer.
    expect(firstAddon.findNextCalls).toHaveLength(1);
    expect(clearedAddon.findNextCalls).toHaveLength(1);
    expect(clearedAddon.findNextCalls[0]?.term).toBe('alpha');
    expect(clearedAddon.clearCalls).toBeGreaterThanOrEqual(1);
    expect(terminal().clearSelectionCalls).toBeGreaterThan(selectionClearsBefore);
    expect(statusText()).toBe('No matches');
    expect(statusTone()).toBe('no-match');
    expect(byTestId('terminal-search')).not.toBeNull();

    // Exit the shell and Restart: reset() wipes the buffer; the same terminal
    // stays mounted with another fresh addon and the query is re-run.
    act(() => listeners.exit?.({ id: 'term-1', code: 0, signal: null }));
    await flush();
    expect(byTestId('terminal-exit-overlay')).not.toBeNull();
    xterm.autoResults.set('alpha', { resultIndex: 0, resultCount: 1 });
    clickTestId('terminal-restart-button');
    await flush();
    expect(terminal().resetCalls).toBe(1);
    expect(xterm.searchAddons).toHaveLength(3);
    const restartedAddon = searchAddon(2);
    expect(clearedAddon.disposed).toBe(true);
    expect(clearedAddon.resultCb).toBeNull();
    expect(restartedAddon.findNextCalls).toHaveLength(1);
    expect(restartedAddon.findNextCalls[0]?.term).toBe('alpha');
    expect(statusText()).toBe('1 / 1');
    expect(byTestId('terminal-search')).not.toBeNull();
    expect(firstAddon.disposed).toBe(true);
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(2);
    // The restarted shell must not steal focus from the open search field.
    expect(document.activeElement).toBe(searchInput());
  });

  it('closes the search when the panel is hidden or the workspace changes, and never searches while closed', async () => {
    render({ open: false, visible: false });
    await flush();
    // No terminal/xterm is mounted while the panel is closed.
    expect(xterm.instances).toHaveLength(0);
    expect(xterm.searchAddons).toHaveLength(0);
    expect(byTestId('terminal-search')).toBeNull();

    render();
    await flush();
    expect(xterm.instances).toHaveLength(1);
    await openSearchViaButton();
    xterm.autoResults.set('alpha', { resultIndex: 0, resultCount: 1 });
    typeQuery('alpha');
    await flush();
    const addon = searchAddon();
    const callsBefore = addon.findNextCalls.length;

    // Hide/close the panel (⌘J / X): bar closes, decorations cleared, shells stay.
    const clearsBeforeHide = addon.clearCalls;
    render({ open: false });
    await flush();
    expect(byTestId('terminal-search')).toBeNull();
    expect(addon.clearCalls).toBeGreaterThan(clearsBeforeHide);
    expect(addon.findNextCalls).toHaveLength(callsBefore);
    expect(xterm.instances).toHaveLength(1);
    expect(terminal().disposed).toBe(false);

    // Reopen: same shell/runtime (no respawn), search stays closed, no new search.
    render();
    await flush();
    expect(xterm.instances).toHaveLength(1);
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(1);
    expect(byTestId('terminal-search')).toBeNull();
    expect(addon.findNextCalls).toHaveLength(callsBefore);

    // Visible=false (Home/Search/Settings) behaves the same and marks the bar
    // hidden immediately; returning to the workbench keeps the search closed.
    await openSearchViaButton();
    await flush();
    const clearsBeforeVisible = addon.clearCalls;
    render({ visible: false });
    await flush();
    expect(byTestId('terminal-search')).toBeNull();
    expect(addon.clearCalls).toBeGreaterThan(clearsBeforeVisible);
    render();
    await flush();
    expect(byTestId('terminal-search')).toBeNull();
    expect(xterm.instances).toHaveLength(1);

    // Workspace switch: search state (query + toggles) resets with the shells.
    await openSearchViaButton();
    clickTestId('terminal-search-regex');
    await flush();
    typeQuery('alpha');
    await flush();
    expect(searchInput()?.value).toBe('alpha');
    const oldAddon = searchAddon();
    render({ workspacePath: '/work/other' });
    await flush();
    expect(oldAddon.disposed).toBe(true);
    expect(xterm.instances).toHaveLength(2);
    expect(byTestId('terminal-search')).toBeNull();
    await openSearchViaButton();
    expect(searchInput()?.value).toBe('');
    expect(byTestId('terminal-search-regex')?.getAttribute('aria-pressed')).toBe('false');
    expect(statusText()).toBe('Type to search');
  });

  it('scales the xterm font at mount and on live UI zoom without changing the saved size or shell', async () => {
    const style = document.documentElement.style;
    const previous = style.getPropertyValue('--ui-zoom');
    try {
      style.setProperty('--ui-zoom', '1.2');
      render({ terminalFontSize: 20 });
      await flush();
      const shell = terminal();
      expect(shell.options.fontSize).toBe(24);
      style.setProperty('--ui-zoom', '0.8');
      await flush();
      expect(shell.options.fontSize).toBe(16);
      render({ terminalFontSize: 11 });
      await flush();
      expect(shell.options.fontSize).toBe(8.8);
      style.setProperty('--ui-zoom', '1.5');
      await flush();
      expect(shell.options.fontSize).toBe(16.5);
      style.setProperty('--ui-zoom', '1');
      await flush();
      expect(shell.options.fontSize).toBe(11);
      expect(terminal()).toBe(shell);
      expect(contractMock.openTerminal).toHaveBeenCalledTimes(1);
    } finally {
      if (previous) style.setProperty('--ui-zoom', previous);
      else style.removeProperty('--ui-zoom');
    }
  });

  it('keeps the search open across font-size changes and disposes the addon + listener on unmount', async () => {
    xterm.autoResults.set('alpha', { resultIndex: 0, resultCount: 2 });
    render();
    await flush();
    await openSearchViaButton();
    typeQuery('alpha');
    await flush();
    const addon = searchAddon();
    expect(statusText()).toBe('1 / 2');
    const callsBefore = addon.findNextCalls.length;

    // T96 live font-size change: the search UI/state + addon are untouched.
    render({ terminalFontSize: 18 });
    await flush();
    expect(terminal().options.fontSize).toBe(18);
    expect(byTestId('terminal-search')).not.toBeNull();
    expect(searchInput()?.value).toBe('alpha');
    expect(statusText()).toBe('1 / 2');
    expect(xterm.searchAddons).toHaveLength(1);
    expect(addon.disposed).toBe(false);
    expect(addon.findNextCalls).toHaveLength(callsBefore);
    expect(searchAddon()).toBe(addon);

    // Unmount while the search is open: addon + results listener are disposed
    // together with the terminal, and all PTYs are closed.
    act(() => root.unmount());
    expect(addon.disposed).toBe(true);
    expect(addon.resultCb).toBeNull();
    expect(terminal().disposed).toBe(true);
    expect(contractMock.closeAllTerminals).toHaveBeenCalled();
    // Recreate a root so the shared afterEach unmount is a clean no-op.
    root = createRoot(container);
  });
});

describe('terminal ownership and delayed launch', () => {
  it('installs the host id before releasing the first bytes and keeps a fast exit through a late ack', async () => {
    let release!: () => void;
    contractMock.attachTerminal.mockImplementationOnce((id: string) => new Promise<void>((resolve) => {
      listeners.output?.({ id, data_base64: btoa('first ') });
      listeners.output?.({ id, data_base64: btoa('bytes') });
      listeners.output?.({ id: 'foreign', data_base64: btoa('other') });
      release = resolve;
    }));
    render();
    await flush();
    expect(terminal().output).toEqual(Array.from(new TextEncoder().encode('first bytes')));
    terminal().dataCb?.('unsent');
    act(() => listeners.exit?.({ id: 'term-1', code: 7, signal: null }));
    await flush();
    expect(byTestId('terminal-exit-overlay')?.textContent).toContain('7');
    release();
    await flush();
    expect(byTestId('terminal-exit-overlay')?.textContent).toContain('7');
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
    expect(contractMock.closeTerminal).not.toHaveBeenCalled();
  });

  it('queues input once and in order until the exact deferred shell is attached', async () => {
    let release!: () => void;
    contractMock.attachTerminal.mockImplementationOnce(() => new Promise<void>((resolve) => { release = resolve; }));
    render();
    await flush();
    terminal().dataCb?.('echo ');
    terminal().dataCb?.('🌊\r');
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
    release();
    await flush();
    expect(contractMock.writeTerminal.mock.calls).toEqual([['term-1', 'echo 🌊\r']]);
    terminal().dataCb?.('next');
    expect(contractMock.writeTerminal.mock.calls[1]).toEqual(['term-1', 'next']);
  });

  it('does not send an executable prefix of an over-limit multibyte startup paste', async () => {
    let release!: () => void;
    contractMock.attachTerminal.mockImplementationOnce(() => new Promise<void>((resolve) => { release = resolve; }));
    render();
    await flush();
    terminal().dataCb?.('first\r');
    terminal().dataCb?.('🌊'.repeat(300_000));
    release();
    await flush();
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
    expect(byTestId('terminal-notice')?.textContent).toContain('No input was sent');
  });

  it('closes a rejected attach without sending a stale draft or routing further output to it', async () => {
    contractMock.attachTerminal.mockRejectedValueOnce(new Error('start refused'));
    render();
    await flush();
    expect(contractMock.closeTerminal.mock.calls).toEqual([['term-1']]);
    expect(byTestId('terminal-error-overlay')?.textContent).toContain('start refused');
    act(() => listeners.output?.({ id: 'term-1', data_base64: btoa('stale') }));
    expect(terminal().output).toEqual([]);
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
  });

  it('never applies a late attach after a project switch or sends old input into the new project', async () => {
    let release!: () => void;
    contractMock.attachTerminal.mockImplementationOnce(() => new Promise<void>((resolve) => { release = resolve; }));
    render();
    await flush();
    terminal().dataCb?.('old');
    render({ workspacePath: '/new' });
    await flush();
    expect(contractMock.closeAllTerminals).toHaveBeenCalledWith(['term-1']);
    expect(contractMock.attachTerminal.mock.calls).toEqual([['term-1', '/work/project'], ['term-2', '/new']]);
    release();
    await flush();
    act(() => {
      listeners.output?.({ id: 'term-1', data_base64: btoa('stale') });
      listeners.exit?.({ id: 'term-1', code: 1, signal: null });
    });
    expect(terminal(1).output).toEqual([]);
    expect(byTestId('terminal-exit-overlay')).toBeNull();
    terminal(1).dataCb?.('new');
    expect(contractMock.writeTerminal.mock.calls).toEqual([['term-2', 'new']]);
  });

  it('opens one tab per warm request with matching workspace, active shell, hints and tab limit', async () => {
    const newTabRef = { current: null as ((workspace: string) => void) | null };
    const opts = { newTabRef, newTabShortcut: 'Ctrl+Alt+T', newTabAria: 'Control+Alt+T',
      toggleChords: ['Mod+J', 'Mod+Alt+T'], terminalShell: 'sh' as const };
    render(opts);
    act(() => newTabRef.current?.('/work/project'));
    await flush();
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(1);
    expect(contractMock.openTerminal.mock.calls[0].slice(2)).toEqual([null, 'sh', '/work/project', true]);
    expect(contractMock.attachTerminal).toHaveBeenCalledWith('term-1', '/work/project');
    expect(byTestId('terminal-new-tab')?.getAttribute('aria-keyshortcuts')).toBe('Control+Alt+T');
    const key = { key: 't', code: 'KeyT', ctrlKey: true, altKey: true };
    expect(terminal().keyHandler?.(new KeyboardEvent('keydown', key))).toBe(false);
    const altGr = new KeyboardEvent('keydown', key);
    Object.defineProperty(altGr, 'getModifierState', { value: (name: string) => name === 'AltGraph' });
    expect(terminal().keyHandler?.(altGr)).toBe(true);
    expect(terminal().keyHandler?.(new KeyboardEvent('keydown', { ...key, isComposing: true }))).toBe(true);
    act(() => newTabRef.current?.('/another'));
    await flush();
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(1);
    render({ ...opts, open: false });
    act(() => newTabRef.current?.('/work/project'));
    render(opts);
    await flush();
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(2);
    act(() => {
      for (let i = 0; i < 20; i++) newTabRef.current?.('/work/project');
    });
    await flush();
    expect(tabButtons()).toHaveLength(8);
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(8);
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
    expect(contractMock.closeTerminal).not.toHaveBeenCalled();
  });

  it.each(['resolve', 'reject'])('reuses a tab number safely after closing a loading tab (%s)', async (outcome) => {
    render();
    await flush();
    let finish!: () => void;
    contractMock.openTerminal.mockImplementationOnce(() => new Promise((resolve, reject) => {
      finish = () => outcome === 'resolve'
        ? resolve({ id: 'old', cwd: '/work/project', shell: 'sh', title: 'OLD TAB' })
        : reject(new Error('old tab error'));
    }));
    clickTestId('terminal-new-tab');
    await flush();
    const old = terminal(1);
    old.dataCb?.('old input');
    const close = container.querySelectorAll<HTMLButtonElement>('[data-testid="terminal-tab-close"]')[1];
    act(() => close.click());
    await flush();
    clickTestId('terminal-new-tab');
    await flush();
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(3);
    expect(old.disposed).toBe(true);
    contractMock.resizeTerminal.mockClear();
    old.dataCb?.('late input');
    old.resizeCb?.({ rows: 40, cols: 81 });
    finish();
    await flush();
    expect(container.textContent).not.toContain('OLD TAB');
    expect(container.textContent).not.toContain('old tab error');
    if (outcome === 'resolve') expect(contractMock.closeTerminal).toHaveBeenCalledWith('old');
    expect(contractMock.resizeTerminal).not.toHaveBeenCalledWith('term-3', 81, 40);
    terminal(2).dataCb?.('fresh');
    await flush();
    expect(contractMock.writeTerminal.mock.calls).toEqual([['term-3', 'fresh']]);
  });

  it('closes only the abandoned launch when the workspace changes mid-start', async () => {
    let finish!: () => void;
    contractMock.openTerminal.mockImplementationOnce(() => new Promise((resolve) => {
      finish = () => resolve({ id: 'previous-project', cwd: '/work/project', shell: 'sh', title: 'OLD' });
    }));
    render();
    await flush();
    terminal().dataCb?.('old draft');
    render({ workspacePath: '/other' });
    await flush();
    expect(contractMock.openTerminal.mock.calls.map((args) => args[4])).toEqual(['/work/project', '/other']);
    expect(contractMock.closeAllTerminals).toHaveBeenCalledWith([]);
    finish();
    await flush();
    expect(contractMock.closeTerminal.mock.calls).toEqual([['previous-project']]);
    terminal(1).dataCb?.('current');
    expect(contractMock.writeTerminal.mock.calls).toEqual([['term-2', 'current']]);
  });
});

it('drops async clipboard content when a tab number is recycled', async () => {
  const clipboard = await import('../lib/clipboard');
  let finish!: () => void;
  vi.spyOn(clipboard, 'readClipboardText').mockImplementation(() => new Promise((resolve) => {
    finish = () => resolve('stale clipboard data');
  }));
  render();
  await flush();
  clickTestId('terminal-new-tab');
  await flush();
  const original = terminal(1);
  const paste = vi.spyOn(original, 'paste');
  const event = new KeyboardEvent('keydown', { key: 'v', code: 'KeyV', ctrlKey: true, shiftKey: true });
  act(() => { expect(original.keyHandler?.(event)).toBe(false); });
  expect(clipboard.readClipboardText).toHaveBeenCalledOnce();
  act(() => container.querySelectorAll<HTMLButtonElement>('[data-testid="terminal-tab-close"]')[1].click());
  await flush();
  clickTestId('terminal-new-tab');
  await flush();
  const current = vi.spyOn(terminal(2), 'paste');
  finish();
  await flush();
  expect(paste).not.toHaveBeenCalled();
  expect(current).not.toHaveBeenCalled();
  expect(contractMock.writeTerminal).not.toHaveBeenCalled();
});

describe('focused terminal clipboard events', () => {
  const ctrl = { key: 'v', code: 'KeyV', ctrlKey: true, shiftKey: true };
  const cmd = { key: 'v', code: 'KeyV', metaKey: true };
  const insert = { key: 'Insert', code: 'Insert', shiftKey: true };

  function attachInput(index = 0, pane = index) {
    const shell = terminal(index);
    const host = container.querySelectorAll('[data-testid="terminal-xterm"]')[pane];
    const field = host.appendChild(document.createElement('textarea'));
    shell.textarea = field;
    const input = vi.fn();
    field.addEventListener('keydown', (event) => {
      if (shell.keyHandler?.(event) !== false) input();
    });
    const unreviewed = vi.fn();
    field.addEventListener('paste', unreviewed);
    const paste = vi.spyOn(shell, 'paste');
    act(() => field.focus());
    return { field, paste, input, unreviewed };
  }

  function deliver(target: HTMLElement, text: string) {
    const event = new Event('paste', { bubbles: true, cancelable: true });
    const read = vi.fn(() => text);
    Object.defineProperty(event, 'clipboardData', { value: { getData: read } });
    act(() => { target.dispatchEvent(event); });
    expect(event.defaultPrevented).toBe(true);
    return read;
  }

  const copy = { key: 'c', code: 'KeyC', ctrlKey: true };
  function nativeCopy(target: HTMLElement, type = 'copy') {
    const event = new Event(type, { bubbles: true, cancelable: true });
    const setData = vi.fn();
    Object.defineProperty(event, 'clipboardData', { value: { setData } });
    act(() => { target.dispatchEvent(event); });
    return { prevented: event.defaultPrevented, setData };
  }

  it.each([copy, { key: 'Insert', code: 'Insert', ctrlKey: true }])(
    'copies and clears visible Windows output only after success for %j', async (shortcut) => {
      Object.defineProperty(navigator, 'platform', { value: 'Win32', configurable: true });
      const write = vi.spyOn(await import('../lib/clipboard'), 'copyToClipboard').mockResolvedValue(true);
      render();
      await flush();
      const { field, input } = attachInput();
      visibleSelection('copy me');
      expect(dispatchKey(field, shortcut).defaultPrevented).toBe(true);
      expect(terminal().selection).toBe('copy me');
      await flush();
      expect(write).toHaveBeenCalledExactlyOnceWith('copy me', expect.any(Function), field);
      expect(terminal().selection).toBeNull();
      expect(dispatchKey(field, { ...shortcut, repeat: true }).defaultPrevented).toBe(true);
      expect(input).not.toHaveBeenCalled();
      expect(write).toHaveBeenCalledOnce();
      expect(dispatchKey(field, copy).defaultPrevented).toBe(false);
      expect(input).toHaveBeenCalledOnce();
    });

  it.each(['MacIntel', 'Linux x86_64'])('keeps ordinary Ctrl+C for the shell on %s', async (platform) => {
    Object.defineProperty(navigator, 'platform', { value: platform, configurable: true });
    const write = vi.spyOn(await import('../lib/clipboard'), 'copyToClipboard').mockResolvedValue(true);
    render();
    await flush();
    const { field, input } = attachInput();
    visibleSelection('ordinary');
    expect(dispatchKey(field, copy).defaultPrevented).toBe(false);
    expect(input).toHaveBeenCalledOnce();
    expect(write).not.toHaveBeenCalled();
  });

  it('copies visible macOS terminal text once with Ctrl+Shift+C and keeps Ctrl+C for the shell', async () => {
    Object.defineProperty(navigator, 'platform', { value: 'MacIntel', configurable: true });
    const write = vi.spyOn(await import('../lib/clipboard'), 'copyToClipboard').mockResolvedValue(true);
    render();
    await flush();
    const { field, input } = attachInput();
    const shortcut = { ...copy, shiftKey: true };
    dispatchKey(field, shortcut);
    expect(write).not.toHaveBeenCalled();
    expect(input).not.toHaveBeenCalled();
    visibleSelection('focused');
    expect(dispatchKey(field, shortcut).defaultPrevented).toBe(true);
    await flush();
    expect(terminal().selection).toBe('focused');
    expect(dispatchKey(field, { ...shortcut, repeat: true }).defaultPrevented).toBe(true);
    expect(write).toHaveBeenCalledExactlyOnceWith('focused', expect.any(Function), field);
    expect(input).not.toHaveBeenCalled();
    dispatchKey(field, copy);
    expect(input).toHaveBeenCalledOnce();
    expect(write).toHaveBeenCalledOnce();
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
  });

  it('keeps macOS Ctrl+Shift+C out of a hidden selection and respects a panel binding', async () => {
    Object.defineProperty(navigator, 'platform', { value: 'MacIntel', configurable: true });
    const write = vi.spyOn(await import('../lib/clipboard'), 'copyToClipboard').mockResolvedValue(true);
    render();
    await flush();
    const { field, input } = attachInput();
    const shortcut = { ...copy, shiftKey: true };
    terminal().selection = 'not proven visible';
    const raw = vi.spyOn(terminal(), 'getSelection');
    expect(dispatchKey(field, shortcut).defaultPrevented).toBe(true);
    expect(raw).not.toHaveBeenCalled();
    expect(write).not.toHaveBeenCalled();
    visibleSelection('accessible');
    render({ toggleChords: ['Ctrl+Shift+C'] });
    expect(dispatchKey(field, shortcut).defaultPrevented).toBe(false);
    expect(input).not.toHaveBeenCalled();
    expect(write).not.toHaveBeenCalled();
  });

  it('keeps the selection and the shell untouched on copy failure or held repeat', async () => {
    Object.defineProperty(navigator, 'platform', { value: 'Win32', configurable: true });
    const write = vi.spyOn(await import('../lib/clipboard'), 'copyToClipboard').mockResolvedValue(false);
    render();
    await flush();
    const { field, input } = attachInput();
    visibleSelection('retry me');
    dispatchKey(field, copy);
    await flush();
    expect(byTestId('terminal-notice')?.textContent).toContain('Could not copy');
    dispatchKey(field, { ...copy, repeat: true });
    expect(write).toHaveBeenCalledOnce();
    expect(input).not.toHaveBeenCalled();
    expect(terminal().selection).toBe('retry me');
  });

  it.each(['missing', 'concealed'])('rejects %s range proof before a raw read, native copy, chat or interrupt', async (reason) => {
    Object.defineProperty(navigator, 'platform', { value: 'Win32', configurable: true });
    const write = vi.spyOn(await import('../lib/clipboard'), 'copyToClipboard').mockResolvedValue(true);
    const onQuote = vi.fn();
    render({ onQuote });
    await flush();
    const { field, input } = attachInput();
    const instance = terminal();
    const raw = vi.spyOn(instance, 'getSelection');
    instance.selection = 'private';
    if (reason === 'concealed') {
      visibleSelection('private');
      Object.assign(instance.buffer.active, {
        getLine: () => ({ length: instance.cols, getCell: (x: number) => ({ isInvisible: () => Number(x === 2) }) }),
      });
    }
    for (const shortcut of [copy, { ...copy, shiftKey: true }, { ...copy, repeat: true }]) {
      expect(dispatchKey(field, shortcut).defaultPrevented).toBe(true);
    }
    for (const event of ['copy', 'cut']) {
      const { prevented, setData } = nativeCopy(field, event);
      expect(prevented).toBe(true);
      expect(setData).not.toHaveBeenCalled();
    }
    mouse(field, 'contextmenu');
    for (const action of ['copy', 'quote']) {
      const button = byTestId<HTMLButtonElement>('terminal-menu-' + action)!;
      expect(button.disabled).toBe(true);
      button.click();
    }
    expect(instance.selection).toBe('private');
    for (const fn of [raw, input, write, onQuote]) expect(fn).not.toHaveBeenCalled();
  });

  it('copies only verified text through native Edit and suppresses DOM ranges crossing the renderer', async () => {
    render();
    await flush();
    const { field } = attachInput();
    visibleSelection('shown');
    const native = nativeCopy(field);
    expect(native.prevented).toBe(true);
    expect(native.setData).toHaveBeenCalledExactlyOnceWith('text/plain', 'shown');
    expect(terminal().selection).toBe('shown');
    const cell = field.parentElement!.appendChild(document.createElement('span'));
    cell.textContent = 'rendered output';
    const range = document.createRange();
    range.selectNodeContents(cell);
    const browser = window.getSelection()!;
    browser.removeAllRanges();
    browser.addRange(range);
    const outside = nativeCopy(document.body);
    expect(outside.prevented).toBe(true);
    expect(outside.setData).not.toHaveBeenCalled();
    browser.removeAllRanges();
    expect(nativeCopy(document.body).prevented).toBe(false);
  });

  it.each(['output', 'blur', 'owner', 'selection', 'hidden'])(
    'does not fall back, clear a selection or emit a stale error after a change of %s', async (change) => {
      Object.defineProperty(navigator, 'platform', { value: 'Win32', configurable: true });
      let settle!: (copied: boolean) => void;
      const write = vi.spyOn(await import('../lib/clipboard'), 'copyToClipboard')
        .mockImplementationOnce(() => new Promise((resolve) => { settle = resolve; }));
      render();
      await flush();
      const { field } = attachInput();
      visibleSelection('earlier');
      dispatchKey(field, copy);
      const current = write.mock.calls[0][1]!;
      expect(current()).toBe(true);
      if (change === 'output') terminal().parsed?.();
      if (change === 'blur') act(() => { field.blur(); field.focus(); });
      if (change === 'owner') render({ chat: { sessionId: 'other', parentId: null, createdAt: 52 } });
      if (change === 'selection') visibleSelection('another choice');
      if (change === 'hidden') render({ visible: false });
      expect(current()).toBe(false);
      settle(change !== 'owner');
      await flush();
      expect(terminal().selection).toBe(change === 'selection' ? 'another choice' : 'earlier');
      expect(byTestId('terminal-notice')).toBeNull();
    });

  it.each(['copy', 'quote'])('does not transfer changed cells through a stale %s menu action', async (action) => {
    const write = vi.spyOn(await import('../lib/clipboard'), 'copyToClipboard').mockResolvedValue(true);
    const onQuote = vi.fn();
    render({ onQuote });
    await flush();
    const { field } = attachInput();
    visibleSelection('older');
    mouse(field, 'contextmenu');
    visibleSelection('newer');
    terminal().parsed?.();
    clickTestId('terminal-menu-' + action);
    expect(write).not.toHaveBeenCalled();
    expect(onQuote).not.toHaveBeenCalled();
    expect(terminal().selection).toBe('newer');
  });

  it.each([[ctrl, false], [cmd, true], [insert, false]] as const)(
    'uses one native gesture for %j with blocked async clipboard access', async (shortcut, mac) => {
      Object.defineProperty(window.navigator, 'platform', { value: mac ? 'MacIntel' : 'Win32', configurable: true });
      const clipboard = vi.spyOn(await import('../lib/clipboard'), 'readClipboardText').mockResolvedValue(null);
      render();
      await flush();
      const { field, paste, input, unreviewed } = attachInput();
      expect(dispatchKey(field, shortcut).defaultPrevented).toBe(false);
      expect(input).not.toHaveBeenCalled();
      expect(deliver(field, 'one gesture')).toHaveBeenCalledExactlyOnceWith('text/plain');
      await flush();
      expect(clipboard).not.toHaveBeenCalled();
      expect(unreviewed).not.toHaveBeenCalled();
      expect(paste).toHaveBeenCalledExactlyOnceWith('one gesture');
      expect(byTestId('terminal-notice')).toBeNull();
      expect(document.activeElement).toBe(field);
    },
  );

  it.each(['Win32', 'MacIntel', 'Linux x86_64'])('opts into one native Ctrl+V paste on Windows only (%s)', async platform => {
    Object.defineProperty(navigator, 'platform', { value: platform, configurable: true });
    const clipboard = vi.spyOn(await import('../lib/clipboard'), 'readClipboardText').mockResolvedValue(null);
    render({ terminalCtrlVPaste: true });
    await flush();
    const { field, paste, input, unreviewed } = attachInput();
    const key = { ...ctrl, shiftKey: false };
    expect(dispatchKey(field, key).defaultPrevented).toBe(false);
    expect(clipboard).not.toHaveBeenCalled();
    expect(paste).not.toHaveBeenCalled();
    if (platform !== 'Win32') {
      expect(input).toHaveBeenCalledOnce();
      return;
    }
    expect(input).not.toHaveBeenCalled();
    expect(deliver(field, 'one gesture')).toHaveBeenCalledExactlyOnceWith('text/plain');
    await flush();
    expect(paste).toHaveBeenCalledExactlyOnceWith('one gesture');
    expect(clipboard).not.toHaveBeenCalled();
    expect(dispatchKey(field, { ...key, repeat: true }).defaultPrevented).toBe(true);
    expect(input).not.toHaveBeenCalled();
    expect(unreviewed).not.toHaveBeenCalled();
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
  });

  it('retires an unconfirmed Windows Ctrl+V review when the option is disabled again', async () => {
    Object.defineProperty(navigator, 'platform', { value: 'Win32', configurable: true });
    render({ terminalCtrlVPaste: true });
    await flush();
    const { field, input, paste } = attachInput();
    const key = { ...ctrl, shiftKey: false };
    dispatchKey(field, key);
    expect(deliver(field, 'one\ntwo')).toHaveBeenCalledOnce();
    await flush();
    const confirm = document.querySelector<HTMLButtonElement>('.terminal-paste-dialog .button-danger')!;
    expect(confirm).not.toBeNull();
    render({ terminalCtrlVPaste: false });
    expect(document.querySelector('.terminal-paste-dialog')).toBeNull();
    act(() => confirm.click());
    expect(paste).not.toHaveBeenCalled();
    act(() => field.focus());
    dispatchKey(field, key);
    expect(input).toHaveBeenCalledOnce();
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
  });

  it.each(['settings', 'focus', 'blocked', 'owner'])('revokes a queued Windows Ctrl+V after a %s round trip', async change => {
    Object.defineProperty(navigator, 'platform', { value: 'Win32', configurable: true });
    const clipboard = vi.spyOn(await import('../lib/clipboard'), 'readClipboardText').mockResolvedValue(null);
    const props = { terminalCtrlVPaste: true };
    render(props);
    await flush();
    const { field, input, paste, unreviewed } = attachInput();
    const key = { ...ctrl, shiftKey: false };
    dispatchKey(field, key);
    if (change === 'settings') render({ ...props, terminalCtrlVPaste: false });
    if (change === 'focus') act(() => { field.blur(); field.focus(); });
    if (change === 'blocked') render({ ...props, pasteBlocked: true });
    if (change === 'owner') render({ ...props, chat: { sessionId: 'other', createdAt: 9, parentId: null } });
    render(props);
    await flush();
    expect(deliver(field, 'old')).not.toHaveBeenCalled();
    expect(input).not.toHaveBeenCalled();
    expect(paste).not.toHaveBeenCalled();
    expect(unreviewed).not.toHaveBeenCalled();
    act(() => field.focus());
    dispatchKey(field, key);
    expect(deliver(field, 'first\r\nsecond\n')).toHaveBeenCalledOnce();
    await flush();
    expect(document.activeElement?.textContent).toBe('Cancel');
    expect(paste).not.toHaveBeenCalled();
    const confirm = document.querySelector<HTMLButtonElement>('.terminal-paste-dialog .button-danger')!;
    act(() => confirm.click());
    expect(paste).toHaveBeenCalledExactlyOnceWith('first\rsecond');
    expect(clipboard).not.toHaveBeenCalled();
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
  });

  it('keeps quoted insert with the shell and reviews native Edit menu paste once', async () => {
    const clipboard = vi.spyOn(await import('../lib/clipboard'), 'readClipboardText').mockResolvedValue(null);
    render();
    await flush();
    const { field, input, paste, unreviewed } = attachInput();
    expect(dispatchKey(field, { ...ctrl, shiftKey: false }).defaultPrevented).toBe(false);
    expect(input).toHaveBeenCalledOnce();
    expect(dispatchKey(field, { ...ctrl, repeat: true }).defaultPrevented).toBe(true);
    expect(input).toHaveBeenCalledOnce();
    expect(deliver(field, 'first\r\nsecond\n')).toHaveBeenCalledOnce();
    expect(paste).not.toHaveBeenCalled();
    expect(unreviewed).not.toHaveBeenCalled();
    expect(document.activeElement?.textContent).toBe('Cancel');
    const confirm = document.querySelector<HTMLButtonElement>('.terminal-paste-dialog .button-danger')!;
    act(() => confirm.click());
    expect(paste).toHaveBeenCalledExactlyOnceWith('first\rsecond');
    expect(clipboard).not.toHaveBeenCalled();
  });

  it.each(['blur', 'detached', 'replaced', 'chat', 'hidden', 'blocked', 'typing', 'restart', 'peer', 'project'])(
    'rejects an old native event after %s and accepts a fresh chord on the live terminal', async (change) => {
      const clipboard = vi.spyOn(await import('../lib/clipboard'), 'readClipboardText').mockResolvedValue(null);
      render();
      await flush();
      const first = attachInput();
      let current = first;
      expect(dispatchKey(first.field, ctrl).defaultPrevented).toBe(false);
      switch (change) {
        case 'blur': act(() => { first.field.blur(); first.field.focus(); }); break;
        case 'detached': {
          const parent = first.field.parentElement!;
          act(() => { first.field.remove(); parent.append(first.field); first.field.focus(); });
          break;
        }
        case 'replaced': current = attachInput(); break;
        case 'chat': render({ chat: { sessionId: 'other', createdAt: 321, parentId: null } }); render(); break;
        case 'hidden': render({ visible: false }); render(); break;
        case 'blocked': render({ pasteBlocked: true }); render(); break;
        case 'typing': act(() => terminal().dataCb?.('a')); break;
        case 'restart':
          act(() => listeners.exit?.({ id: 'term-1', code: 0, signal: null }));
          clickTestId('terminal-restart-button');
          break;
        case 'peer':
          clickTestId('terminal-new-tab');
          await flush();
          current = attachInput(1);
          break;
        case 'project':
          render({ workspacePath: '/another' });
          await flush();
          current = attachInput(1, 0);
          break;
      }
      await flush();
      act(() => current.field.focus());
      expect(deliver(current.field, 'discarded')).not.toHaveBeenCalled();
      expect(first.paste).not.toHaveBeenCalled();
      expect(current.paste).not.toHaveBeenCalled();
      expect(dispatchKey(current.field, ctrl).defaultPrevented).toBe(false);
      expect(deliver(current.field, 'new gesture')).toHaveBeenCalledOnce();
      expect(current.paste).toHaveBeenCalledExactlyOnceWith('new gesture');
      expect(clipboard).not.toHaveBeenCalled();
    },
  );

  it('protects an unrelated textarea and declines a disconnected key before any clipboard read', async () => {
    const clipboard = vi.spyOn(await import('../lib/clipboard'), 'readClipboardText').mockResolvedValue('unrelated');
    render();
    await flush();
    const { field, paste } = attachInput();
    const sibling = field.parentElement!.appendChild(document.createElement('textarea'));
    act(() => sibling.focus());
    expect(deliver(sibling, 'not xterm')).not.toHaveBeenCalled();
    expect(dispatchKey(field, ctrl).defaultPrevented).toBe(true);
    field.remove();
    expect(dispatchKey(field, ctrl).defaultPrevented).toBe(true);
    expect(clipboard).not.toHaveBeenCalled();
    expect(paste).not.toHaveBeenCalled();
  });

  it('revokes a menu clipboard fallback before reading for a different shell owner', async () => {
    let current: (() => boolean) | undefined;
    let finish!: (text: string) => void;
    const read = vi.spyOn(await import('../lib/clipboard'), 'readClipboardText')
      .mockImplementationOnce((allowed) => new Promise((resolve) => {
        current = allowed;
        finish = resolve;
      }));
    render();
    await flush();
    const { field, paste } = attachInput();
    act(() => { field.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true })); });
    clickTestId('terminal-menu-paste');
    await flush();
    expect(read).toHaveBeenCalledOnce();
    expect(current?.()).toBe(true);
    render({ chat: { sessionId: 'another', createdAt: 10, parentId: null } });
    await flush();
    expect(current?.()).toBe(false);
    finish('discarded');
    await flush();
    expect(paste).not.toHaveBeenCalled();
    expect(container.textContent).not.toContain('discarded');
  });
});

describe('protected terminal paste', () => {
  const dialog = () => document.querySelector<HTMLDialogElement>('.terminal-paste-dialog');
  const confirm = () => dialog()!.querySelector<HTMLButtonElement>('.button-danger')!;
  const chord = () => new KeyboardEvent('keydown', { key: 'v', ctrlKey: true, shiftKey: true });
  function native(text: string) {
    const host = byTestId('terminal-xterm')!;
    const input = host.appendChild(document.createElement('textarea'));
    const bypass = vi.fn();
    input.addEventListener('paste', bypass);
    const event = new Event('paste', { bubbles: true, cancelable: true });
    Object.defineProperty(event, 'clipboardData', { value: { getData: () => text } });
    act(() => { input.dispatchEvent(event); });
    expect(event.defaultPrevented).toBe(true);
    expect(bypass).not.toHaveBeenCalled();
    input.remove();
  }

  it('shows the entire payload, focuses Cancel and sends exactly once after a deliberate decision', async () => {
    const clipboard = await import('../lib/clipboard');
    vi.spyOn(clipboard, 'readClipboardText').mockResolvedValue('first command\r\nsecond command\n');
    render();
    await flush();
    const paste = vi.spyOn(terminal(), 'paste');
    act(() => { expect(terminal().keyHandler?.(chord())).toBe(false); });
    await flush();
    expect(dialog()?.querySelector('pre')?.textContent).toBe('first command↵\nsecond command');
    expect(dialog()?.textContent).toContain('The final line break was removed');
    expect(document.activeElement?.textContent).toBe('Cancel');
    expect(paste).not.toHaveBeenCalled();
    dispatchKey(document.activeElement!, { key: 'Tab' });
    const send = confirm();
    expect(document.activeElement).toBe(send);
    act(() => { send.click(); send.click(); });
    expect(paste.mock.calls).toEqual([['first command\rsecond command']]);
    expect(dialog()).toBeNull();
    expect(document.body.textContent).not.toContain('first command');
    expect(JSON.stringify(localStorage)).not.toContain('first command');
  });

  it('captures native paste before xterm and refuses hidden escapes or bracket terminators', async () => {
    render();
    await flush();
    const paste = vi.spyOn(terminal(), 'paste');
    native('ordinary\n');
    expect(paste.mock.calls).toEqual([['ordinary']]);
    terminal().modes.bracketedPasteMode = true;
    native('one\ntwo\n');
    expect(paste.mock.calls[1]).toEqual(['one\rtwo\r']);
    native('private\u001b[201~\n');
    native('\u009b201~');
    expect(byTestId('terminal-notice')?.textContent).toContain('Paste blocked');
    expect(document.body.textContent).not.toContain('private');
    native('left\u200bright');
    expect(dialog()?.querySelector('pre')?.textContent).toBe('left⟦U+200B⟧right');
    expect(dispatchKey(document.activeElement!, { key: 'Escape' }).defaultPrevented).toBe(true);
    expect(dialog()).toBeNull();
    expect(paste).toHaveBeenCalledTimes(2);
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
  });

  it('runs the same safety check on the fallback clipboard event and rejects a changed mode', async () => {
    const clipboard = await import('../lib/clipboard');
    vi.spyOn(clipboard, 'readClipboardText').mockResolvedValue(null);
    render();
    await flush();
    const paste = vi.spyOn(terminal(), 'paste');
    act(() => { expect(terminal().keyHandler?.(chord())).toBe(false); });
    await flush();
    act(() => { expect(terminal().keyHandler?.(chord())).toBe(true); });
    native('x\ny');
    expect(dialog()).not.toBeNull();
    terminal().modes.bracketedPasteMode = true;
    act(() => confirm().click());
    expect(dialog()).toBeNull();
    expect(paste).not.toHaveBeenCalled();
    expect(byTestId('terminal-notice')?.textContent).toContain('mode changed');
  });

  it.each(['chat', 'project', 'hidden', 'blocked', 'exit', 'blur', 'new tab'])(
    'discards the review after %s changes the target', async (change) => {
      render();
      await flush();
      const paste = vi.spyOn(terminal(), 'paste');
      native('first\nsecond');
      const stale = confirm();
      switch (change) {
        case 'chat': render({ chat: { sessionId: 'other', createdAt: 42, parentId: null } }); break;
        case 'project': render({ workspacePath: '/another' }); break;
        case 'hidden': render({ open: false }); break;
        case 'blocked': render({ pasteBlocked: true }); break;
        case 'exit': act(() => listeners.exit?.({ id: 'term-1', code: 0, signal: null })); break;
        case 'blur': act(() => { window.dispatchEvent(new Event('blur')); }); break;
        case 'new tab': clickTestId('terminal-new-tab'); break;
      }
      await flush();
      expect(dialog()).toBeNull();
      act(() => stale.click());
      expect(paste).not.toHaveBeenCalled();
      expect(contractMock.writeTerminal).not.toHaveBeenCalled();
    },
  );

  it('does not stage clipboard contents for a shell still waiting for attach', async () => {
    let release!: () => void;
    contractMock.attachTerminal.mockImplementationOnce(() => new Promise<void>((resolve) => { release = resolve; }));
    render();
    await flush();
    const paste = vi.spyOn(terminal(), 'paste');
    native('private\ntext');
    expect(byTestId('terminal-notice')?.textContent).toContain('Wait for a running terminal');
    release();
    await flush();
    expect(paste).not.toHaveBeenCalled();
    expect(dialog()).toBeNull();
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
  });

  it('invalidates a late clipboard read if typing or a chat switch intervenes', async () => {
    const clipboard = await import('../lib/clipboard');
    let finish!: (text: string) => void;
    vi.spyOn(clipboard, 'readClipboardText').mockImplementation(() => new Promise((resolve) => { finish = resolve; }));
    render();
    await flush();
    const paste = vi.spyOn(terminal(), 'paste');
    act(() => { terminal().keyHandler?.(chord()); terminal().dataCb?.('k'); });
    finish('do not paste');
    await flush();
    act(() => { terminal().keyHandler?.(chord()); });
    render({ chat: { sessionId: 'other', createdAt: 42, parentId: null } });
    render();
    finish('one\ntwo');
    await flush();
    expect(dialog()).toBeNull();
    expect(paste).not.toHaveBeenCalled();
    expect(contractMock.writeTerminal.mock.calls).toEqual([['term-1', 'k']]);
  });
});

function mouse(target: HTMLElement, type: string, init: MouseEventInit = {}) {
  const event = new MouseEvent(type, { button: 2, bubbles: true, cancelable: true, ...init });
  act(() => { target.dispatchEvent(event); });
  return event;
}

describe('terminal context menu ownership', () => {
  async function setup(props: Partial<TerminalPanelProps> = {}) {
    render(props);
    await flush();
    const host = byTestId('terminal-xterm')!;
    const field = host.appendChild(document.createElement('textarea'));
    terminal().textarea = field;
    act(() => field.focus());
    const report = vi.fn();
    field.addEventListener('mousedown', report);
    field.addEventListener('keydown', report);
    return { field, report };
  }

  it.each(['x10', 'vt200', 'drag', 'any'])('reports one %s press and lets Shift override before xterm', async (mode) => {
    const { field, report } = await setup();
    terminal().modes.mouseTrackingMode = mode;
    const release = vi.fn();
    field.addEventListener('mouseup', release);
    expect(mouse(field, 'mousedown').defaultPrevented).toBe(false);
    expect(mouse(field, 'contextmenu').defaultPrevented).toBe(true);
    mouse(field, 'mouseup');
    expect(report).toHaveBeenCalledOnce();
    expect(release).toHaveBeenCalledOnce();
    expect(byTestId('terminal-context-menu')).toBeNull();
    visibleSelection('keep this');
    expect(mouse(field, 'mousedown', { shiftKey: true }).defaultPrevented).toBe(true);
    mouse(field, 'mouseup');
    mouse(field, 'contextmenu'); // Shift released before the platform event.
    expect(report).toHaveBeenCalledOnce();
    expect(document.activeElement).toBe(byTestId('terminal-menu-copy'));
    expect(byTestId('terminal-menu-copy')?.title).toContain('Shift and the arrow keys');
    expect(terminal().selection).toBe('keep this');
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
  });

  it.each([['vt200', 'none'], ['none', 'drag']])('checks tracking at press and menu (%s to %s)', async (before, after) => {
    const { field } = await setup();
    terminal().modes.mouseTrackingMode = before;
    mouse(field, 'mousedown');
    terminal().modes.mouseTrackingMode = after;
    mouse(field, 'contextmenu', { shiftKey: true }); // Cannot steal an earlier plain press.
    expect(byTestId('terminal-context-menu')).toBeNull();
    terminal().modes.mouseTrackingMode = 'none';
    mouse(field, 'mousedown');
    mouse(field, 'contextmenu');
    expect(byTestId('terminal-context-menu')).not.toBeNull();
  });

  it('treats macOS Control+primary as a secondary press under reporting', async () => {
    Object.defineProperty(window.navigator, 'platform', { value: 'MacIntel', configurable: true });
    const { field, report } = await setup();
    terminal().modes.mouseTrackingMode = 'vt200';
    const ctrl = { button: 0, ctrlKey: true };
    mouse(field, 'mousedown', ctrl);
    mouse(field, 'contextmenu', ctrl);
    expect(byTestId('terminal-context-menu')).toBeNull();
    mouse(field, 'mousedown', ctrl);
    terminal().modes.mouseTrackingMode = 'none';
    mouse(field, 'contextmenu', { button: 0 }); // Control released before the menu.
    expect(byTestId('terminal-context-menu')).toBeNull();
    terminal().modes.mouseTrackingMode = 'vt200';
    mouse(field, 'mousedown', { ...ctrl, shiftKey: true });
    mouse(field, 'contextmenu', ctrl);
    expect(byTestId('terminal-context-menu')).not.toBeNull();
    expect(report).toHaveBeenCalledTimes(2);
  });

  it.each([{ key: 'F10', shiftKey: true }, { key: 'ContextMenu' }])('opens via focused $key without typing or pasting', async (keys) => {
    const { field, report } = await setup();
    terminal().modes.mouseTrackingMode = 'any';
    expect(dispatchKey(field, { ...keys, isComposing: true }).defaultPrevented).toBe(false);
    expect(byTestId('terminal-context-menu')).toBeNull();
    report.mockClear();
    expect(dispatchKey(field, { ...keys, repeat: true }).defaultPrevented).toBe(true);
    expect(byTestId('terminal-context-menu')).toBeNull();
    expect(dispatchKey(field, keys).defaultPrevented).toBe(true);
    expect(document.activeElement).toBe(byTestId('terminal-menu-paste'));
    expect(report).not.toHaveBeenCalled();
    dispatchKey(document.activeElement!, { key: 'Escape' });
    expect(byTestId('terminal-context-menu')).toBeNull();
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
  });

  it('leaves an explicitly bound Shift+F10 to the panel shortcut', async () => {
    const { field, report } = await setup({ toggleChords: ['Shift+F10'] });
    const event = dispatchKey(field, { key: 'F10', code: 'F10', shiftKey: true });
    expect(event.defaultPrevented).toBe(false);
    expect(report).toHaveBeenCalledOnce();
    expect(terminal().keyHandler?.(event)).toBe(false);
    expect(byTestId('terminal-context-menu')).toBeNull();
  });

  it('refuses an old press after a changed owner or restarted shell', async () => {
    const { field } = await setup();
    mouse(field, 'mousedown', { shiftKey: true });
    render({ chat: { sessionId: 'other', createdAt: 42, parentId: null } });
    mouse(field, 'contextmenu');
    expect(byTestId('terminal-context-menu')).toBeNull();
    mouse(field, 'mousedown', { shiftKey: true });
    act(() => listeners.exit?.({ id: 'term-1', code: 0, signal: null }));
    clickTestId('terminal-restart-button');
    await flush();
    mouse(byTestId('terminal-xterm')!, 'contextmenu');
    expect(byTestId('terminal-context-menu')).toBeNull();
  });
});

describe('side-by-side terminal ownership', () => {
  function pane(key: number) {
    const element = container.querySelector<HTMLElement>('#terminal-pane-' + key);
    if (!element) throw new Error('Missing terminal ' + key);
    return element;
  }

  function splitAction(label: string) {
    clickTestId('terminal-split-button');
    const button = Array.from(container.querySelectorAll<HTMLButtonElement>('.terminal-split-menu button'))
      .find((item) => item.textContent?.includes(label));
    if (!button) throw new Error('Missing split action ' + label);
    act(() => button.click());
  }

  function context(key: number) {
    act(() => {
      pane(key).dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
    });
  }

  function close(index: number) {
    act(() => container.querySelectorAll<HTMLButtonElement>('.terminal-tab-close')[index].click());
  }

  async function splitNew(props: Partial<TerminalPanelProps> = {}) {
    render(props);
    await flush();
    splitAction('New terminal on the right');
    await flush();
  }

  it('updates Option as Meta on both halves of a split and keeps Command+F local', async () => {
    Object.defineProperty(window.navigator, 'platform', { value: 'MacIntel', configurable: true });
    await splitNew({ terminalOptionMeta: false });
    const input = attachFindInput(1);
    act(() => input.field.focus());
    const fits = xterm.fitCalls.length;
    expect(xterm.instances.map(term => term.options.macOptionIsMeta)).toEqual([false, false]);
    render({ terminalOptionMeta: true });
    await flush();
    expect(xterm.instances.map(term => term.options.macOptionIsMeta)).toEqual([true, true]);
    expect(document.activeElement).toBe(input.field);
    expect(xterm.fitCalls).toHaveLength(fits);
    expect(input.press({ key: 'f', code: 'KeyF', metaKey: true }).defaultPrevented).toBe(true);
    expect(document.activeElement).toBe(byTestId('terminal-search-input'));
    expect(input.sent).not.toHaveBeenCalled();
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(2);
  });

  it('gives the menu immediate keyboard ownership and leaves later focus alone', async () => {
    await splitNew();
    const inputs = [attachFindInput(0), attachFindInput(1)];
    inputs.forEach(({ field }, i) => vi.spyOn(terminal(i), 'focus').mockImplementation(() => field.focus()));
    act(() => inputs[1].field.focus());
    const frames: FrameRequestCallback[] = [];
    vi.stubGlobal('requestAnimationFrame', (callback: FrameRequestCallback) => frames.push(callback));
    context(1);
    expect(document.activeElement).toBe(byTestId('terminal-menu-paste'));
    dispatchKey(document.activeElement!, { key: 'ArrowDown' });
    expect(document.activeElement).toBe(byTestId('terminal-menu-select-all'));
    dispatchKey(document.activeElement!, { key: 'Escape', isComposing: true });
    expect(byTestId('terminal-context-menu')).not.toBeNull();
    dispatchKey(document.activeElement!, { key: 'Escape' });
    expect(document.activeElement).toBe(inputs[0].field);
    const composer = container.appendChild(document.createElement('textarea'));
    act(() => composer.focus());
    act(() => frames.splice(0).forEach(run => run(0)));
    expect(document.activeElement).toBe(composer);
    context(2);
    dispatchKey(document.activeElement!, { key: 'Tab' });
    expect(document.activeElement).toBe(inputs[1].field);
    context(2);
    act(() => composer.focus());
    expect(byTestId('terminal-context-menu')).toBeNull();
    expect(document.activeElement).toBe(composer);
    inputs.forEach(({ sent }) => expect(sent).not.toHaveBeenCalled());
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
  });

  function splitTouch() {
    const left = attachFindInput(0);
    const right = attachFindInput(1);
    vi.spyOn(terminal(0), 'focus').mockImplementation(() => left.field.focus());
    act(() => right.field.focus());
    const screen = left.field.parentElement!.appendChild(document.createElement('div'));
    screen.className = 'xterm-screen';
    vi.spyOn(screen, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 0, 400, 20 * terminal(0).rows));
    const scrollLines = vi.fn();
    Object.assign(terminal(0), { scrollLines });
    visibleSelection('keep this');
    const send = (type: string, y = 40, pointerId = 1) => {
      const event = new PointerEvent(type, { bubbles: true, cancelable: true, pointerType: 'touch',
        isPrimary: pointerId === 1, pointerId, button: 0, clientX: 52, clientY: y });
      act(() => { screen.dispatchEvent(event); });
      return event;
    };
    return { left, right, scrollLines, send };
  }

  it('scrolls only the touched local buffer and holds for review before Copy without sending', async () => {
    await splitNew();
    const clipboard = await import('../lib/clipboard');
    const copied = vi.spyOn(clipboard, 'copyToClipboard').mockResolvedValue(true);
    const read = vi.spyOn(clipboard, 'readClipboardText').mockResolvedValue('do not paste');
    const { left, right, scrollLines, send } = splitTouch();
    vi.useFakeTimers();
    try {
      expect(send('pointerdown').defaultPrevented).toBe(true);
      send('pointermove', 90);
      send('pointerup', 90);
      expect(scrollLines.mock.calls).toEqual([[-2]]);
      expect(document.activeElement).toBe(right.field);
      expect(terminal(0).selection).toBe('keep this');
      send('pointerdown');
      expect(send('contextmenu').defaultPrevented).toBe(true);
      expect(byTestId('terminal-context-menu')).toBeNull();
      act(() => { vi.advanceTimersByTime(750); });
      send('pointerup');
      expect(document.activeElement).toBe(byTestId('terminal-menu-copy'));
      expect(terminal(0).selection).toBe('keep this');
      expect(copied).not.toHaveBeenCalled();
      expect(read).not.toHaveBeenCalled();
      clickTestId('terminal-menu-copy');
      expect(copied).toHaveBeenCalledWith('keep this', expect.any(Function), left.field);
      expect(document.activeElement).toBe(left.field);
      expect(terminal(0).selection).toBe('keep this');
      send('pointerdown');
      expect(terminal(0).selection).toBe('keep this');
      send('pointerup');
      expect(terminal(0).selection).toBeNull();
      expect(contractMock.writeTerminal).not.toHaveBeenCalled();
    } finally {
      vi.useRealTimers();
    }
  });

  it.each(['tracking', 'focus reporting', 'alternate', 'multitouch', 'IME', 'owner', 'overlay', 'hide', 'restart', 'selection'])(
    'retires a touch hold on %s without clearing the selection or reclaiming focus', async reason => {
      await splitNew();
      const { right, send, scrollLines } = splitTouch();
      vi.useFakeTimers();
      try {
        if (reason === 'IME') act(() => {
          right.field.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
        });
        send('pointerdown');
        switch (reason) {
          case 'tracking': terminal(0).modes.mouseTrackingMode = 'vt200'; break;
          case 'focus reporting': Object.assign(terminal(1).modes, { sendFocusMode: true }); break;
          case 'alternate': terminal(0).switchBuffer('alternate'); break;
          case 'multitouch': send('pointerdown', 80, 2); send('pointerup', 80, 2); break;
          case 'owner': render({ chat: { sessionId: 'changed', createdAt: 345, parentId: null } }); render(); break;
          case 'overlay': render({ pasteBlocked: true }); render(); break;
          case 'hide': render({ visible: false }); render(); break;
          case 'selection': terminal(0).clearSelection(); break;
          case 'restart':
            act(() => listeners.exit?.({ id: 'term-1', code: 0, signal: null }));
            clickTestId('terminal-restart-button');
            await flush();
            break;
        }
        const before = document.activeElement;
        const text = terminal(0).selection;
        act(() => { vi.advanceTimersByTime(700); });
        send('pointermove', 90);
        send('pointerup', 90);
        expect(document.activeElement).toBe(before);
        expect(terminal(0).selection).toBe(text);
        expect(scrollLines).not.toHaveBeenCalled();
        expect(byTestId('terminal-context-menu')).toBeNull();
        expect(contractMock.writeTerminal).not.toHaveBeenCalled();
      } finally {
        vi.useRealTimers();
      }
    },
  );

  it('keeps the clicked shell focused after the browser handles a plain press on pane padding', async () => {
    await splitNew();
    const inputs = [attachFindInput(0), attachFindInput(1)];
    inputs.forEach(({ field }, i) => {
      vi.spyOn(terminal(i), 'focus').mockImplementation(() => field.focus());
    });
    await openSearchViaButton();
    expect(document.activeElement).toBe(searchInput());
    for (const i of [0, 1, 1, 0]) {
      const target = pane(i + 1);
      mouse(target, 'pointerdown', { button: 0 });
      const press = mouse(target, 'mousedown', { button: 0 });
      // Unlike the browser, jsdom won't blur the focused input when
      // mousedown defaults to a non-focusable div.
      if (!press.defaultPrevented) act(() => (document.activeElement as HTMLElement).blur());
      await flush();
      expect(searchInput()).toBeNull();
      expect(target.classList.contains('is-active')).toBe(true);
      expect(document.activeElement).toBe(inputs[i].field);
      const key = i === 0 ? 'l' : 'r';
      dispatchKey(inputs[i].field, { key });
      expect(inputs[i].sent).toHaveBeenLastCalledWith(key);
    }
    expect(inputs.map(({ sent }) => sent.mock.calls)).toEqual([[['l'], ['l']], [['r'], ['r']]]);
  });

  it('leaves xterm, scrollbars, context gestures and unsuccessful focus alone', async () => {
    await splitNew();
    const target = pane(2);
    const { field } = attachFindInput(1);
    expect(mouse(target, 'mousedown', { button: 0 }).defaultPrevented).toBe(false);
    vi.spyOn(terminal(1), 'focus').mockImplementation(() => field.focus());
    const area = target.querySelector<HTMLElement>('.terminal-xterm')!;
    const viewport = area.appendChild(document.createElement('div'));
    viewport.className = 'xterm-viewport';
    for (const child of [area, viewport, field]) {
      expect(mouse(child, 'mousedown', { button: 0 }).defaultPrevented).toBe(false);
    }
    for (const init of [{ button: 1 }, { button: 2 }, { ctrlKey: true }, { altKey: true },
      { shiftKey: true }, { metaKey: true }]) {
      expect(mouse(target, 'mousedown', { button: 0, ...init }).defaultPrevented).toBe(false);
    }
  });

  it('does not redirect a delayed secondary press across split panes', async () => {
    await splitNew();
    const left = pane(1).querySelector<HTMLElement>('.terminal-xterm')!;
    const right = pane(2).querySelector<HTMLElement>('.terminal-xterm')!;
    terminal(1).modes.mouseTrackingMode = 'drag';
    mouse(right, 'mousedown', { shiftKey: true });
    splitAction('Focus other terminal');
    mouse(right, 'contextmenu', { shiftKey: true });
    expect(byTestId('terminal-context-menu')).toBeNull();
    expect(pane(1).classList.contains('is-active')).toBe(true);
    mouse(right, 'mousedown');
    mouse(left, 'contextmenu');
    expect(byTestId('terminal-context-menu')).toBeNull();
    mouse(left, 'mousedown');
    mouse(left, 'contextmenu');
    expect(byTestId('terminal-context-menu')).not.toBeNull();
  });

  it('does not resume a held selection gesture in another split pane', async () => {
    await splitNew();
    const left = attachFindInput(0);
    const right = attachFindInput(1);
    const selectLeft = adjustableSelection(0);
    const selectRight = adjustableSelection(1);
    const step = { key: 'ArrowRight', code: 'ArrowRight', shiftKey: true };
    expect(right.press(step).defaultPrevented).toBe(true);
    expect(selectRight).toHaveBeenCalledExactlyOnceWith(0, 0, 4);
    expect(left.press({ ...step, repeat: true }).defaultPrevented).toBe(true);
    expect(selectLeft).not.toHaveBeenCalled();
    expect(left.press(step).defaultPrevented).toBe(true);
    expect(selectLeft).toHaveBeenCalledExactlyOnceWith(0, 0, 4);
    expect(left.sent).not.toHaveBeenCalled();
    expect(right.sent).not.toHaveBeenCalled();
  });

  it('uses only the active split pane buffer when routing Find', async () => {
    await splitNew();
    const left = attachFindInput(0);
    const right = attachFindInput(1);
    act(() => terminal(1).switchBuffer('alternate'));
    const find = { key: 'f', code: 'KeyF', ctrlKey: true };
    expect(right.press(find).defaultPrevented).toBe(false);
    expect(right.sent).toHaveBeenCalledExactlyOnceWith('f');
    expect(searchInput()).toBeNull();
    expect(left.press(find).defaultPrevented).toBe(true);
    expect(searchInput()).not.toBeNull();
    expect(left.sent).not.toHaveBeenCalled();
    pressInput({ key: 'Escape' });
    expect(right.press({ ...find, shiftKey: true }).defaultPrevented).toBe(true);
    expect(pane(2).classList.contains('is-active')).toBe(true);
    await flush();
    expect(document.activeElement).toBe(searchInput());
  });

  it('seeds the clicked side only and releases its literal when the peer gains focus', async () => {
    await splitNew();
    visibleSelection('left needle', 0);
    visibleSelection('right needle', 1);
    context(1);
    clickTestId('terminal-menu-find');
    await flush();
    expect(searchInput()?.value).toBe('left needle');
    expect(searchAddon(0).findNextCalls.at(-1)?.term).toBe('left needle');
    expect(searchAddon(1).findNextCalls).toEqual([]);
    expect(terminal(1).selection).toBe('right needle');
    context(2);
    clickTestId('terminal-menu-find');
    await flush();
    expect(searchInput()?.value).toBe('right needle');
    expect(searchAddon(1).findNextCalls.map((call) => call.term)).toEqual(['right needle']);
    pressInput({ key: 'Escape' });
    await openSearchViaButton();
    expect(searchInput()?.value).toBe('');
  });

  it('keeps a bounded visual bell on its tab through split swaps, reorder and exit', async () => {
    await splitNew();
    const left = terminal();
    const right = terminal(1);
    const bells = () => tabButtons().filter((tab) => tab.querySelector('.terminal-bell')).map((tab) => tab.id);
    await openSearchViaButton();
    const focus = document.activeElement;
    const staleRing = Array.from(left.bells)[0];
    expect(staleRing).toBeTypeOf('function');
    act(() => {
      for (let i = 0; i < 2000; i++) left.ring();
    });
    expect(bells()).toEqual(['terminal-tab-1']);
    expect(document.activeElement).toBe(focus);
    expect(byTestId('terminal-notice')).toBeNull();
    expect(pane(2).classList.contains('is-active')).toBe(true);
    splitAction('Swap sides');
    dispatchKey(tabButtons()[1], { altKey: true, key: 'ArrowLeft' });
    expect(tabButtons()[1].id).toBe('terminal-tab-1');
    expect(bells()).toEqual(['terminal-tab-1']);
    act(() => right.ring());
    expect(bells()).toEqual(['terminal-tab-2', 'terminal-tab-1']);
    act(() => listeners.exit?.({ id: 'term-1', code: 0, signal: null }));
    expect(left.bells.size).toBe(0);
    act(() => staleRing());
    expect(bells()).toEqual(['terminal-tab-2']);
    close(0);
    expect(bells()).toEqual([]);
    expect(right.bells.size).toBe(0);
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
  });

  it('drops hidden bells and detached shell events across restart and workspace switches', async () => {
    render();
    await flush();
    const old = terminal();
    const stale = Array.from(old.bells)[0];
    render({ visible: false });
    act(() => old.ring());
    render();
    expect(container.querySelector('.terminal-bell')).toBeNull();
    act(() => listeners.exit?.({ id: 'term-1', code: 0, signal: null }));
    clickTestId('terminal-restart-button');
    await flush();
    act(() => stale());
    expect(container.querySelector('.terminal-bell')).toBeNull();
    act(() => old.ring());
    expect(container.querySelector('.terminal-bell')).not.toBeNull();
    render({ workspacePath: '/new/project' });
    await flush();
    expect(old.bells.size).toBe(0);
    expect(container.querySelector('.terminal-bell')).toBeNull();
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
  });

  it('disables Clear only for the alternate screen and follows keyboard menu changes', async () => {
    await splitNew();
    const left = terminal();
    const right = terminal(1);
    const clear = () => byTestId<HTMLButtonElement>('terminal-menu-clear');
    act(() => left.switchBuffer('alternate'));
    context(1);
    expect(clear()?.disabled).toBe(true);
    clickTestId('terminal-menu-clear');
    expect(left.clearCalls).toBe(0);
    expect(left.bufferChanged.size).toBe(1);
    context(2);
    expect(left.bufferChanged.size).toBe(0);
    expect(clear()?.disabled).toBe(false);
    clear()?.focus();
    act(() => right.switchBuffer('alternate'));
    expect(clear()?.disabled).toBe(true);
    expect(document.activeElement).toBe(byTestId('terminal-context-menu'));
    dispatchKey(document.activeElement as HTMLElement, { key: 'Home' });
    expect(byTestId('terminal-context-menu')?.contains(document.activeElement)).toBe(true);
    act(() => right.switchBuffer('normal'));
    expect(clear()?.disabled).toBe(false);
    clickTestId('terminal-menu-clear');
    expect([left.clearCalls, right.clearCalls]).toEqual([0, 1]);
    expect(right.bufferChanged.size).toBe(0);
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
  });

  it('rechecks the live buffer before clearing even when a menu refresh is still pending', async () => {
    render();
    await flush();
    const first = terminal();
    const addon = searchAddon();
    context(1);
    expect(byTestId<HTMLButtonElement>('terminal-menu-clear')?.disabled).toBe(false);
    first.buffer.active.type = 'alternate';
    clickTestId('terminal-menu-clear');
    expect(first.clearCalls).toBe(0);
    expect(searchAddon()).toBe(addon);
    expect(addon.disposed).toBe(false);
    expect(first.bufferChanged.size).toBe(0);
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
  });

  it('requires a deliberate shell choice, supports keyboard cancellation and reuses both xterms', async () => {
    render();
    await flush();
    expect(pane(1).dataset.side).toBeUndefined();
    clickTestId('terminal-split-button');
    const first = byTestId('terminal-split-new');
    if (!first) throw new Error('Missing New terminal action');
    expect(document.activeElement).toBe(first);
    expect(dispatchKey(first, { key: 'Escape' }).defaultPrevented).toBe(true);
    expect(document.activeElement).toBe(byTestId('terminal-split-button'));
    expect(contractMock.openTerminal).toHaveBeenCalledOnce();
    contractMock.openTerminal.mockResolvedValueOnce({
      id: 'term-2', title: 'Test shell', cwd: 'D:\\project\\client', shell: 'pwsh',
    });
    clickTestId('terminal-new-tab');
    await flush();
    act(() => tabButtons()[0].click());
    const [left, right] = [pane(1), pane(2)];
    clickTestId('terminal-split-button');
    const choice = container.querySelector<HTMLButtonElement>('.terminal-split-choice');
    if (!choice) throw new Error('Missing existing terminal choice');
    expect(choice.textContent).toContain('D:\\project\\client');
    expect(choice.title).toContain('pwsh');
    dispatchKey(choice, { key: 'End' });
    expect(document.activeElement).toBe(byTestId('terminal-split-new'));
    dispatchKey(document.activeElement as HTMLElement, { key: 'ArrowDown' });
    expect(document.activeElement).toBe(choice);
    act(() => choice.click());
    expect([left.dataset.side, right.dataset.side]).toEqual(['left', 'right']);
    expect([left, right].map((item) => item.getAttribute('aria-hidden'))).toEqual(['false', 'false']);
    splitAction('Swap sides');
    expect([left.dataset.side, right.dataset.side]).toEqual(['right', 'left']);
    splitAction('Focus other terminal');
    expect(left.classList.contains('is-active')).toBe(true);
    splitAction('Single pane');
    expect(left).toBe(pane(1));
    expect(right).toBe(pane(2));
    expect(right.getAttribute('aria-hidden')).toBe('true');
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(2);
    expect(contractMock.closeTerminal).not.toHaveBeenCalled();
    expect(xterm.instances).toHaveLength(2);
    expect(xterm.instances.every((item) => !item.disposed)).toBe(true);
  });

  it('routes shell data, output, resize and exit to their exact owners across tab replacement and close', async () => {
    await splitNew();
    clickTestId('terminal-new-tab');
    await flush();
    expect([pane(1), pane(2), pane(3)].map((element) => element.dataset.side))
      .toEqual(['left', undefined, 'right']);
    act(() => {
      terminal(0).dataCb?.('first');
      terminal(2).dataCb?.('third');
      terminal(0).resizeCb?.({ cols: 42, rows: 20 });
      terminal(2).resizeCb?.({ cols: 96, rows: 15 });
      for (const key of [2, 3, 1]) {
        listeners.output?.({ id: 'term-' + key, data_base64: btoa(String(key)) });
      }
    });
    expect(contractMock.writeTerminal.mock.calls).toEqual([['term-1', 'first'], ['term-3', 'third']]);
    expect(contractMock.resizeTerminal.mock.calls).toEqual([['term-1', 42, 20], ['term-3', 96, 15]]);
    expect(xterm.instances.map((item) => item.output)).toEqual([[49], [50], [51]]);
    const initialFocus = terminal(2).focusCalls;
    close(1);
    expect(terminal(2).focusCalls).toBe(initialFocus);
    expect([pane(1).dataset.side, pane(3).dataset.side]).toEqual(['left', 'right']);
    act(() => {
      listeners.exit?.({ id: 'term-1', code: 4, signal: null });
      listeners.output?.({ id: 'term-1', data_base64: btoa('late') });
      listeners.output?.({ id: 'term-2', data_base64: btoa('closed') });
      terminal(1).dataCb?.('stale input');
      terminal(0).resizeCb?.({ cols: 12, rows: 4 });
    });
    expect(terminal(0).output).toEqual([49]);
    expect(contractMock.writeTerminal).toHaveBeenCalledTimes(2);
    expect(contractMock.resizeTerminal).toHaveBeenCalledTimes(2);
    expect(pane(1).dataset.status).toBe('exited');
    expect(pane(3).dataset.status).toBe('running');
    expect(terminal(2).focusCalls).toBe(initialFocus);
    close(1);
    expect(pane(1).classList.contains('is-active')).toBe(true);
    expect(pane(1).dataset.side).toBeUndefined();
    expect(contractMock.closeTerminal.mock.calls).toEqual([['term-2'], ['term-3']]);
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(3);
  });

  it('reorders just the tab strip by keyboard while both pane identities and focus stay put', async () => {
    await splitNew();
    const [first, second] = tabButtons();
    const [left, right] = [pane(1), pane(2)];
    const mounted = Array.from(container.querySelectorAll('.terminal-xterm'));
    const calls = xterm.instances.map((item) => item.focusCalls);
    act(() => second.focus());
    expect(dispatchKey(second, { key: 'ArrowLeft', altKey: true }).defaultPrevented).toBe(true);
    expect(tabButtons()).toEqual([second, first]);
    expect(document.activeElement).toBe(second);
    expect([left.dataset.side, right.dataset.side]).toEqual(['left', 'right']);
    expect(right.classList.contains('is-active')).toBe(true);
    expect(Array.from(container.querySelectorAll('.terminal-xterm'))).toEqual(mounted);
    expect(xterm.instances.map((item) => item.focusCalls)).toEqual(calls);
    dispatchKey(second, { key: 'ArrowLeft', altKey: true });
    expect(tabButtons()).toEqual([second, first]);
    dispatchKey(second, { key: 'ArrowRight' });
    expect(left.classList.contains('is-active')).toBe(true);
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(2);
  });

  it('offers existing tabs at capacity and cannot start an extra shell', async () => {
    render();
    await flush();
    for (let i = 1; i < 8; i++) {
      clickTestId('terminal-new-tab');
      await flush();
    }
    clickTestId('terminal-split-button');
    expect(byTestId<HTMLButtonElement>('terminal-split-new')?.disabled).toBe(true);
    clickTestId('terminal-split-new');
    const choices = container.querySelectorAll<HTMLButtonElement>('.terminal-split-choice');
    expect(choices).toHaveLength(7);
    act(() => choices[0].click());
    expect(pane(1).dataset.side).toBe('right');
    expect(pane(8).dataset.side).toBe('left');
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(8);
  });

  it('keeps the focused terminal selection for Copy after a rejected quote and clears it only after success', async () => {
    const clipboard = await import('../lib/clipboard');
    const copied = vi.spyOn(clipboard, 'copyToClipboard').mockResolvedValue(true);
    const onQuote = vi.fn().mockReturnValueOnce(false).mockReturnValue(true);
    await splitNew({ onQuote });
    const input = attachFindInput(0);
    vi.spyOn(terminal(0), 'focus').mockImplementation(() => input.field.focus());
    visibleSelection('left text', 0);
    visibleSelection('right text', 1);
    context(1);
    clickTestId('terminal-menu-quote');
    expect(onQuote).toHaveBeenCalledWith(expect.objectContaining({ role: 'terminal', text: 'left text' }));
    expect(terminal(0).selection).toBe('left text');
    expect(terminal(1).selection).toBe('right text');
    expect(document.activeElement).toBe(input.field);
    expect(copied).not.toHaveBeenCalled();
    context(1);
    clickTestId('terminal-menu-copy');
    await flush();
    expect(copied).toHaveBeenCalledWith('left text', expect.any(Function), input.field);
    context(1);
    clickTestId('terminal-menu-quote');
    expect(onQuote).toHaveBeenCalledTimes(2);
    expect(terminal(0).selection).toBeNull();
    expect(terminal(1).selection).toBe('right text');
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
  });

  it('does not reuse a terminal quote menu after a composer handoff, even to another tab for the same chat', async () => {
    const old = vi.fn();
    const next = vi.fn();
    await splitNew({ onQuote: old });
    visibleSelection('Do not redirect', 0);
    context(1);
    const add = () => byTestId<HTMLButtonElement>('terminal-menu-quote')!;
    expect(add().disabled).toBe(false);
    render({ onQuote: next });
    expect(add().disabled).toBe(true);
    clickTestId('terminal-menu-quote');
    expect(old).not.toHaveBeenCalled();
    expect(next).not.toHaveBeenCalled();
    expect(terminal(0).selection).toBe('Do not redirect');
    expect(byTestId<HTMLButtonElement>('terminal-menu-copy')?.disabled).toBe(false);
    render({ onQuote: undefined });
    render({ onQuote: old });
    expect(add().disabled).toBe(true);
    dispatchKey(add(), { key: 'Escape' });
    context(1);
    expect(add().disabled).toBe(false);
    clickTestId('terminal-menu-quote');
    expect(old).toHaveBeenCalledOnce();
    expect(terminal(0).selection).toBeNull();
  });

  it('keeps inactive selections intact and uses the clicked pane for Find, Copy, Paste, Quote and Clear', async () => {
    const clipboard = await import('../lib/clipboard');
    const copied = vi.spyOn(clipboard, 'copyToClipboard').mockResolvedValue(true);
    const read = vi.spyOn(clipboard, 'readClipboardText').mockResolvedValue('pasted');
    const onQuote = vi.fn();
    await splitNew({ onQuote });
    const [left, right] = xterm.instances;
    const pasteLeft = vi.spyOn(left, 'paste');
    const pasteRight = vi.spyOn(right, 'paste');
    visibleSelection('left only', 0);
    await openSearchViaButton();
    typeQuery('right query');
    await flush();
    expect(searchAddon(1).findNextCalls).toHaveLength(1);
    expect(searchAddon(0).findNextCalls).toHaveLength(0);
    context(1);
    expect(searchInput()).toBeNull();
    expect(left.selection).toBe('left only');
    expect(pane(1).classList.contains('is-active')).toBe(true);
    clickTestId('terminal-menu-copy');
    expect(copied).toHaveBeenCalledWith('left only', expect.any(Function), undefined);
    const guard = copied.mock.calls[0][1]!;
    expect(guard()).toBe(true);
    context(2);
    expect(guard()).toBe(false);
    clickTestId('terminal-menu-paste');
    await flush();
    expect(read).toHaveBeenCalledOnce();
    expect(pasteRight).toHaveBeenCalledWith('pasted');
    expect(pasteLeft).not.toHaveBeenCalled();
    context(1);
    clickTestId('terminal-menu-quote');
    expect(onQuote).toHaveBeenCalledOnce();
    expect(left.selection).toBeNull();
    context(2);
    clickTestId('terminal-menu-clear');
    expect([left.clearCalls, right.clearCalls]).toEqual([0, 1]);
    context(1);
    clickTestId('terminal-menu-find');
    await flush();
    expect(searchAddon(0).findNextCalls[0]?.term).toBe('right query');
    expect(document.activeElement).toBe(searchInput());
  });

  it('keeps context-menu paste review bound to the clicked side and rejects a peer handoff', async () => {
    const clipboard = await import('../lib/clipboard');
    vi.spyOn(clipboard, 'readClipboardText').mockResolvedValue('one\ntwo');
    await splitNew();
    const first = vi.spyOn(terminal(), 'paste');
    const second = vi.spyOn(terminal(1), 'paste');
    context(1);
    clickTestId('terminal-menu-paste');
    await flush();
    const review = document.querySelector('.terminal-paste-dialog')!;
    expect(review.textContent).toContain('Terminal 1');
    splitAction('Focus other terminal');
    expect(document.querySelector('.terminal-paste-dialog')).toBeNull();
    expect(first).not.toHaveBeenCalled();
    expect(second).not.toHaveBeenCalled();
  });

  it('discards clipboard responses after a focus round trip and keeps permission fallback local', async () => {
    const clipboard = await import('../lib/clipboard');
    let release!: () => void;
    const read = vi.spyOn(clipboard, 'readClipboardText')
      .mockImplementationOnce(() => new Promise((resolve) => { release = () => resolve('not current'); }))
      .mockResolvedValueOnce(null)
      .mockResolvedValue('allowed');
    await splitNew();
    const [left, right] = xterm.instances;
    const pasteLeft = vi.spyOn(left, 'paste');
    const pasteRight = vi.spyOn(right, 'paste');
    const chord = () => new KeyboardEvent('keydown', { ctrlKey: true, shiftKey: true, key: 'v' });
    act(() => { expect(right.keyHandler?.(chord())).toBe(false); });
    splitAction('Focus other terminal');
    splitAction('Focus other terminal');
    release();
    await flush();
    expect(pasteLeft).not.toHaveBeenCalled();
    expect(pasteRight).not.toHaveBeenCalled();
    act(() => { expect(right.keyHandler?.(chord())).toBe(false); });
    await flush();
    expect(byTestId('terminal-notice')?.textContent).toContain('Clipboard access is blocked');
    splitAction('Focus other terminal');
    act(() => { expect(left.keyHandler?.(chord())).toBe(false); });
    await flush();
    expect(pasteLeft).toHaveBeenCalledWith('allowed');
    splitAction('Focus other terminal');
    act(() => { expect(right.keyHandler?.(chord())).toBe(true); });
    expect(read).toHaveBeenCalledTimes(3);
    expect(pasteRight).not.toHaveBeenCalled();
  });

  it('reconciles a split resize during deferred attach and leaves later focus alone', async () => {
    let release!: () => void;
    contractMock.attachTerminal.mockImplementationOnce(() =>
      new Promise<void>((resolve) => { release = resolve; }));
    await splitNew();
    terminal(0).cols = 37;
    terminal(0).rows = 16;
    terminal(0).resizeCb?.({ cols: 37, rows: 16 });
    expect(contractMock.resizeTerminal).not.toHaveBeenCalled();
    const focus = xterm.instances.map((item) => item.focusCalls);
    release();
    await flush();
    expect(contractMock.resizeTerminal.mock.calls).toEqual([['term-1', 37, 16]]);
    expect(xterm.instances.map((item) => item.focusCalls)).toEqual(focus);
    expect(pane(2).classList.contains('is-active')).toBe(true);
  });

  it('clamps the keyboard divider and preserves the last ratio through compact and hidden panels', async () => {
    let width = 800;
    vi.stubGlobal('ResizeObserver', undefined);
    Object.defineProperty(HTMLElement.prototype, 'clientWidth', { configurable: true, get: () => width });
    await splitNew();
    const divider = () => container.querySelector<HTMLElement>('.terminal-divider');
    const handle = divider();
    if (!handle) throw new Error('Missing split divider');
    expect(handle.getAttribute('aria-orientation')).toBe('vertical');
    expect(handle.getAttribute('aria-valuenow')).toBe('396');
    expect(dispatchKey(handle, { key: 'Home' }).defaultPrevented).toBe(true);
    expect(handle.getAttribute('aria-valuenow')).toBe('256');
    dispatchKey(handle, { key: 'End' });
    expect(handle.getAttribute('aria-valuenow')).toBe('536');
    dispatchKey(handle, { key: 'Enter' });
    dispatchKey(handle, { key: 'ArrowRight' });
    expect(handle.getAttribute('aria-valuenow')).toBe('420');
    width = 300;
    act(() => { window.dispatchEvent(new Event('resize')); });
    expect(divider()).toBeNull();
    expect(pane(1).getAttribute('aria-hidden')).toBe('true');
    splitAction('Focus other terminal');
    expect(pane(2).getAttribute('aria-hidden')).toBe('true');
    render({ visible: false });
    await flush();
    expect(divider()).toBeNull();
    width = 800;
    render();
    await flush();
    expect(divider()?.getAttribute('aria-valuenow')).toBe('420');
    expect(pane(1).classList.contains('is-active')).toBe(true);
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(2);
    expect(contractMock.closeTerminal).not.toHaveBeenCalled();
  });

  it('drops both pane owners on workspace switch and closes an unresolved foreign launch exactly once', async () => {
    render();
    await flush();
    let resolveOld!: () => void;
    contractMock.openTerminal.mockImplementationOnce(() => new Promise((resolve) => {
      resolveOld = () => resolve({ id: 'old', title: 'Old', shell: 'zsh', cwd: '/work/project' });
    }));
    splitAction('New terminal on the right');
    await flush();
    const old = terminal(1);
    old.dataCb?.('old input');
    clickTestId('terminal-split-button');
    render({ workspacePath: 'C:/work/other' });
    await flush();
    resolveOld();
    await flush();
    old.dataCb?.('late input');
    expect(contractMock.closeAllTerminals).toHaveBeenCalledWith(['term-1']);
    expect(contractMock.closeTerminal.mock.calls).toEqual([['old']]);
    expect(contractMock.attachTerminal.mock.calls).toEqual([
      ['term-1', '/work/project'], ['term-3', 'C:/work/other'],
    ]);
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
    expect(container.querySelector('.terminal-split-menu')).toBeNull();
    expect(container.querySelector('.terminal-divider')).toBeNull();
    expect(pane(1).dataset.side).toBeUndefined();
    expect(old.disposed).toBe(true);
    expect(terminal(2).disposed).toBe(false);
  });
});

describe('terminal tab menu actions', () => {
  let menuRoot: Root;
  beforeEach(async () => {
    menuRoot = createRoot(document.createElement('div'));
    act(() => menuRoot.render(createElement(ContextMenuHost, {})));
    render();
    await flush();
    clickTestId('terminal-new-tab');
    await flush();
  });
  afterEach(() => act(() => {
    hideContextMenu();
    menuRoot.unmount();
  }));

  function open(index: number) {
    const target = tabButtons()[index];
    act(() => target.focus());
    expect(dispatchKey(target, { key: 'F10', shiftKey: true }).defaultPrevented).toBe(true);
    const request = getContextMenuRequest()!;
    expect(request.anchor).toBe(target);
    expect(request.sections[0].items.map(item => item.id)).toEqual(['terminal-rename', 'terminal-close']);
    return request.sections[0].items;
  }

  it.each(['exit', 'reorder', 'chat', 'hidden', 'blocked', 'switch', 'exit before render'])(
    'rejects stale Rename and Close after %s', async change => {
      const actions = open(0);
      switch (change) {
        case 'exit': act(() => listeners.exit?.({ id: 'term-1', code: 0, signal: null })); break;
        case 'reorder':
          dispatchKey(tabButtons()[0], { key: 'ArrowRight', altKey: true });
          expect(tabButtons()[1].textContent).toBe('Terminal 1');
          break;
        case 'chat': render({ chat: { sessionId: 'other', createdAt: 34, parentId: null } }); break;
        case 'hidden': render({ visible: false }); render(); break;
        case 'blocked': render({ pasteBlocked: true }); render(); break;
        case 'switch': act(() => tabButtons()[0].click()); break;
        case 'exit before render':
          act(() => {
            listeners.exit?.({ id: 'term-1', code: 0, signal: null });
            hideContextMenu();
            actions[1].onSelect();
          });
          break;
      }
      await flush();
      expect(getContextMenuRequest()).toBeNull();
      act(() => { actions[0].onSelect(); actions[1].onSelect(); });
      expect(container.querySelector('.terminal-name')).toBeNull();
      expect(tabButtons()).toHaveLength(2);
      expect(contractMock.closeTerminal).not.toHaveBeenCalled();
      expect(contractMock.writeTerminal).not.toHaveBeenCalled();
      expect(contractMock.openTerminal).toHaveBeenCalledTimes(2);
    },
  );

  it('closes only the selected shell and blocks held Enter across the focus transfer', async () => {
    const next = attachFindInput();
    const actions = open(1);
    dispatchKey(document.activeElement!, { key: 'ArrowDown' });
    const close = document.activeElement as HTMLButtonElement;
    expect(close.dataset.menuItem).toBe('terminal-close');
    act(() => close.click());
    await flush();
    act(() => { actions[1].onSelect(); });
    expect(contractMock.closeTerminal.mock.calls).toEqual([['term-2']]);
    expect(tabButtons()).toHaveLength(1);
    expect(tabButtons()[0].textContent).toBe('Terminal 1');
    expect(tabButtons()[0].getAttribute('aria-selected')).toBe('true');
    expect(next.press({ key: 'Enter', repeat: true }).defaultPrevented).toBe(true);
    expect(next.sent).not.toHaveBeenCalled();
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
    next.press({ key: 'Enter' });
    expect(next.sent.mock.calls).toEqual([['Enter']]);
  });
});

describe('per-chat terminal starts and local tab names', () => {
  const chat = { sessionId: 'one', createdAt: 101, parentId: null };
  const other = { ...chat, sessionId: 'two' };
  function beginName(index = 0) {
    expect(dispatchKey(tabButtons()[index], { key: 'F2' }).defaultPrevented).toBe(true);
    const field = container.querySelector<HTMLInputElement>('.terminal-name input');
    if (!field) throw new Error('Missing terminal name field');
    expect(document.activeElement).toBe(field);
    return field;
  }

  it('follows the displayed owner only on explicit starts, including new split and blank draft', async () => {
    const newTabRef = { current: null as ((workspace: string) => void) | null };
    render({ chat, newTabRef });
    await flush();
    expect(contractMock.openTerminal.mock.calls[0].slice(2)).toEqual([chat, 'default', '/work/project', true]);
    expect(contractMock.attachTerminal).toHaveBeenCalledWith('term-1', '/work/project', chat);
    const previous = newTabRef.current;
    const existing = terminal();
    render({ chat: other, newTabRef });
    act(() => previous?.('/work/project'));
    await flush();
    expect(contractMock.openTerminal).toHaveBeenCalledOnce();
    clickTestId('terminal-split-button');
    clickTestId('terminal-split-new');
    await flush();
    expect(contractMock.openTerminal.mock.calls[1][2]).toEqual(other);
    expect(contractMock.attachTerminal).toHaveBeenLastCalledWith('term-2', '/work/project', other);
    render({ chat: null, newTabRef });
    await flush();
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(2);
    act(() => newTabRef.current?.('/work/project'));
    await flush();
    expect(contractMock.openTerminal.mock.calls[2][2]).toBeNull();
    expect(contractMock.attachTerminal).toHaveBeenLastCalledWith('term-3', '/work/project');
    expect(terminal()).toBe(existing);
    expect(existing.disposed).toBe(false);
    expect(contractMock.closeTerminal).not.toHaveBeenCalled();
    existing.dataCb?.('first');
    expect(contractMock.writeTerminal.mock.calls).toEqual([['term-1', 'first']]);
  });

  it.each(['open', 'attach'])('drops startup input after a chat changes and returns during %s', async (stage) => {
    let release!: () => void;
    if (stage === 'open') {
      contractMock.openTerminal.mockImplementationOnce(() => new Promise((resolve) => {
        release = () => resolve({ id: 'term-1', cwd: '/work/project/old', title: 'Old', shell: 'sh' });
      }));
    } else {
      contractMock.attachTerminal.mockImplementationOnce(() => new Promise<void>((resolve) => { release = resolve; }));
    }
    render({ chat });
    await flush();
    terminal().dataCb?.('unsent input');
    render({ chat: { ...chat, createdAt: 102 } });
    render({ chat });
    release();
    await flush();
    expect(contractMock.closeTerminal.mock.calls).toEqual([['term-1']]);
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
    expect(contractMock.attachTerminal).toHaveBeenCalledTimes(stage === 'open' ? 0 : 1);
    expect(byTestId('terminal-error-overlay')?.textContent).toContain('Chat changed');
    expect(contractMock.openTerminal).toHaveBeenCalledOnce();
    render({ chat: other });
    clickTestId('terminal-retry-button');
    await flush();
    expect(contractMock.openTerminal.mock.calls[1][2]).toEqual(other);
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
  });

  it('supports local rename, cancel, reset and composition without shell input or new PTYs', async () => {
    render({ chat });
    await flush();
    let field = beginName();
    field.value = ' Local label 🧭 ';
    expect(dispatchKey(field, { key: 'Enter', isComposing: true }).defaultPrevented).toBe(false);
    expect(document.activeElement).toBe(field);
    dispatchKey(field, { key: 'Enter' });
    expect(tabButtons()[0].textContent).toBe('Local label 🧭');
    expect(document.activeElement).toBe(tabButtons()[0]);
    field = beginName();
    field.value = 'using\u202econtrols';
    dispatchKey(field, { key: 'Enter' });
    expect(field.getAttribute('aria-invalid')).toBe('true');
    expect(byTestId('terminal-notice')?.textContent).toContain('control characters');
    dispatchKey(field, { key: 'Escape' });
    expect(tabButtons()[0].textContent).toBe('Local label 🧭');
    field = beginName();
    field.value = 'on blur';
    act(() => field.blur());
    expect(tabButtons()[0].textContent).toBe('on blur');
    field = beginName();
    field.value = '';
    dispatchKey(field, { key: 'Enter' });
    expect(tabButtons()[0].textContent).toBe('Terminal 1');
    expect(contractMock.openTerminal).toHaveBeenCalledOnce();
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
    expect(contractMock.closeTerminal).not.toHaveBeenCalled();
  });

  it('keeps a label on its own tab across launch, reorder and restart and drops it on close', async () => {
    render({ chat });
    await flush();
    let release!: () => void;
    contractMock.openTerminal.mockImplementationOnce(() => new Promise((resolve) => {
      release = () => resolve({ id: 'second', cwd: '/work/project', title: 'Host shell', shell: 'sh' });
    }));
    clickTestId('terminal-new-tab');
    await flush();
    const field = beginName(1);
    field.value = 'local only';
    dispatchKey(field, { key: 'Enter' });
    release();
    await flush();
    expect(tabButtons()[1].textContent).toBe('local only');
    dispatchKey(tabButtons()[1], { key: 'ArrowLeft', altKey: true });
    expect(tabButtons()[0].textContent).toBe('local only');
    act(() => listeners.exit?.({ id: 'second', code: 2, signal: null }));
    clickTestId('terminal-restart-button');
    await flush();
    expect(tabButtons()[0].textContent).toBe('local only');
    expect(JSON.stringify(contractMock.openTerminal.mock.calls)).not.toContain('local only');
    act(() => container.querySelectorAll<HTMLButtonElement>('.terminal-tab-close')[0].click());
    clickTestId('terminal-new-tab');
    await flush();
    expect(tabButtons().some((button) => button.textContent?.includes('local only'))).toBe(false);
  });
});

describe('live terminals across workbench projects', () => {
  const home = '/work/project';
  const other = '/work/other';
  async function visit(workspacePath = home, open = true, extra: Partial<TerminalPanelProps> = {}) {
    render({ workspacePath, open, retainProjects: true, ...extra });
    await flush();
  }
  function action(text: string) {
    const choice = Array.from(container.querySelectorAll<HTMLButtonElement>('.terminal-projects button'))
      .find(button => button.textContent === text);
    if (!choice) throw new Error('Missing action ' + text);
    return choice;
  }
  function exit(id: string) {
    act(() => listeners.exit?.({ id, code: 0, signal: null }));
  }
  async function split() {
    await visit();
    clickTestId('terminal-split-button');
    clickTestId('terminal-split-new');
    await flush();
  }
  function deferResume() {
    let finish!: (reply: string[]) => void;
    contractMock.resumeTerminals.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
    return (ids: string[]) => finish(ids);
  }

  it('detaches a split until explicit verified return, including hidden output and updater counts', async () => {
    await split();
    const [left, right] = xterm.instances;
    const hosts = [...container.querySelectorAll('.terminal-session')];
    expect(hosts).toHaveLength(2);
    await visit(home, false);
    await visit(other, false);
    expect(liveTerminalPanes()).toHaveLength(2);
    expect(hosts.every(element => !element.isConnected)).toBe(true);
    expect(container.textContent).not.toContain('Terminal 1');
    await visit(other);
    expect(liveTerminalPanes()).toHaveLength(3);
    contractMock.resizeTerminal.mockClear();
    const before = left.focusCalls;
    act(() => {
      listeners.output?.({ id: 'term-1', data_base64: btoa('hidden') });
      left.dataCb?.('stale');
      left.resizeCb?.({ cols: 90, rows: 41 });
      left.ring();
    });
    expect(new TextDecoder().decode(Uint8Array.from(left.output))).toBe('hidden');
    expect(terminal(2).output).toEqual([]);
    expect(contractMock.resizeTerminal).not.toHaveBeenCalled();
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
    expect(left.focusCalls).toBe(before);
    await visit(home, false);
    expect(contractMock.resumeTerminals).not.toHaveBeenCalled();
    const finish = deferResume();
    await visit();
    expect(contractMock.resumeTerminals.mock.calls).toEqual([[['term-1', 'term-2'], home]]);
    expect(container.querySelector('.terminal-session')).toBeNull();
    expect(container.textContent).toContain('Verifying');
    expect(document.activeElement).toBe(byTestId('terminal-panel'));
    clickTestId('terminal-new-tab');
    left.dataCb?.('during check');
    finish(['term-2', 'term-1']);
    await flush();
    expect(hosts.every(element => element.isConnected)).toBe(true);
    // WebKit otherwise focuses the panel on pointer-down in a split menu,
    // which dismisses the action before the click reaches its target.
    expect(byTestId('terminal-panel')?.hasAttribute('tabindex')).toBe(false);
    expect(container.querySelector('.terminal-panes')?.getAttribute('data-split')).toBeTruthy();
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(3);
    expect(contractMock.attachTerminal).toHaveBeenCalledTimes(3);
    expect(contractMock.closeAllTerminals).not.toHaveBeenCalled();
    expect(contractMock.closeTerminal).not.toHaveBeenCalled();
    expect(liveTerminalPanes()).toHaveLength(3);
    right.dataCb?.('verified');
    expect(contractMock.writeTerminal.mock.calls).toEqual([['term-2', 'verified']]);
    act(() => root.render(null));
    expect(xterm.instances.every(item => item.disposed)).toBe(true);
    expect(contractMock.closeAllTerminals.mock.calls).toEqual([[['term-1', 'term-2', 'term-3']]]);
  });

  it.each(['empty', 'foreign', 'duplicate', 'exception', 'malformed'])(
    'keeps the emulator unreachable on %s verification and restores after a deliberate retry', async kind => {
      await visit();
      await visit(other, false);
      if (kind === 'exception') contractMock.resumeTerminals.mockRejectedValueOnce(new Error('private title'));
      else contractMock.resumeTerminals.mockResolvedValueOnce(
        { empty: [], foreign: ['foreign'], duplicate: ['term-1', 'term-1'], malformed: null }[kind]);
      await visit();
      expect(terminal().disposed).toBe(false);
      expect(container.querySelector('.terminal-session')).toBeNull();
      expect(container.textContent).not.toMatch(/Terminal 1|private title/);
      expect(contractMock.openTerminal).toHaveBeenCalledTimes(1);
      expect(contractMock.closeTerminal).not.toHaveBeenCalled();
      act(() => action('Retry').click());
      await flush();
      expect(contractMock.resumeTerminals).toHaveBeenCalledTimes(2);
      expect(container.querySelector('.terminal-session')).toBeTruthy();
      expect(container.querySelector('.terminal-projects')).toBeNull();
      expect(xterm.instances).toHaveLength(1);
    });

  it.each(['hidden', 'refused', 'pending'])(
    'preserves split placement and width through a %s visit without exposing the terminals', async phase => {
      await split();
      const divider = () => container.querySelector<HTMLElement>('.terminal-divider');
      dispatchKey(divider()!, { key: 'ArrowRight' });
      expect(divider()?.getAttribute('aria-valuenow')).toBe('340');
      await visit(other, false);
      const stale = phase === 'pending' ? deferResume() : undefined;
      if (phase === 'refused') contractMock.resumeTerminals.mockResolvedValueOnce([]);
      await visit(home, phase !== 'hidden');
      expect(container.querySelector('.terminal-session')).toBeNull();
      expect(liveTerminalPanes()).toHaveLength(2);
      await visit(other, false);
      await visit(home, false);
      stale?.(['term-1', 'term-2']);
      await flush();
      expect(contractMock.resumeTerminals).toHaveBeenCalledTimes(phase === 'hidden' ? 0 : 1);
      expect(container.querySelector('.terminal-session')).toBeNull();
      expect(divider()).toBeNull();
      terminal(1).dataCb?.('still hidden');
      expect(contractMock.writeTerminal).not.toHaveBeenCalled();

      const finish = deferResume();
      await visit();
      expect(container.querySelector('.terminal-session')).toBeNull();
      finish(['term-2', 'term-1']);
      await flush();
      expect(divider()?.getAttribute('aria-valuenow')).toBe('340');
      expect(container.querySelector('#terminal-pane-1')?.getAttribute('data-side')).toBe('left');
      expect(container.querySelector('#terminal-pane-2.is-active')?.getAttribute('data-side')).toBe('right');
      expect(xterm.instances).toHaveLength(2);
      expect(contractMock.openTerminal).toHaveBeenCalledTimes(2);
      expect(contractMock.attachTerminal).toHaveBeenCalledTimes(2);
      expect(contractMock.closeTerminal).not.toHaveBeenCalled();
      expect(contractMock.closeAllTerminals).not.toHaveBeenCalled();
    });

  it('drops an exited split side during a passive visit and verifies only the surviving tab', async () => {
    await split();
    await visit(other, false);
    await visit(home, false);
    exit('term-2');
    await visit(other, false);
    await visit(home, false);
    expect(contractMock.resumeTerminals).not.toHaveBeenCalled();
    await visit();
    expect(contractMock.resumeTerminals.mock.calls).toEqual([[['term-1'], home]]);
    expect(container.querySelector('.terminal-divider')).toBeNull();
    expect(container.querySelector('#terminal-pane-1.is-active')).toBeTruthy();
    expect(terminal(1).disposed).toBe(true);
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(2);
  });

  it('shows just a verified split half and confirms before closing the other half', async () => {
    await split();
    await visit(other, false);
    contractMock.resumeTerminals.mockResolvedValueOnce(['term-1']);
    await visit();
    expect(container.querySelectorAll('.terminal-session')).toHaveLength(1);
    expect(container.querySelector('.terminal-panes')?.hasAttribute('data-split')).toBe(false);
    expect(container.textContent).not.toContain('Terminal 2');
    act(() => action('Close unavailable…').click());
    expect(document.activeElement).toBe(action('Cancel'));
    expect(container.querySelector('.terminal-projects')?.textContent).not.toMatch(/Terminal 2|project|zsh/);
    dispatchKey(action('Cancel'), { key: 'Escape' });
    expect(document.activeElement).toBe(action('Close unavailable…'));
    expect(contractMock.closeTerminal).not.toHaveBeenCalled();
    act(() => action('Close unavailable…').click());
    act(() => action('Close 1 terminal').click());
    await flush();
    expect(contractMock.closeTerminal.mock.calls).toEqual([['term-2']]);
    expect(terminal(1).disposed).toBe(true);
    expect(terminal().disposed).toBe(false);
    expect(liveTerminalPanes()).toHaveLength(1);
    expect(container.querySelector('.terminal-projects')).toBeNull();
  });

  it('drops a stale verification and does not steal editor focus on the next return', async () => {
    await visit();
    await visit(other, false);
    const stale = deferResume();
    await visit();
    await visit(other, false);
    await visit(other);
    stale(['term-1']);
    await flush();
    expect(container.textContent).not.toContain('Terminal 1');
    expect(contractMock.closeTerminal).not.toHaveBeenCalled();
    expect(terminal().disposed).toBe(false);
    await visit(home, false);
    const finish = deferResume();
    await visit();
    const before = terminal().focusCalls;
    const editor = document.createElement('textarea');
    document.body.append(editor);
    try {
      editor.focus();
      finish(['term-1']);
      await flush();
      expect(terminal().focusCalls).toBe(before);
      expect(container.querySelector('.terminal-session')).toBeTruthy();
      expect(document.activeElement).toBe(editor);
    } finally { editor.remove(); }
  });

  it('retires exited shells during verification without reviving or replacing them', async () => {
    await visit();
    await visit(other, false);
    const finish = deferResume();
    await visit();
    exit('term-1');
    finish(['term-1']);
    await flush();
    expect(liveTerminalPanes()).toHaveLength(0);
    expect(container.querySelector('.terminal-session')).toBeNull();
    expect(container.textContent).toContain('have closed');
    expect(terminal().disposed).toBe(true);
    expect(contractMock.closeTerminal).not.toHaveBeenCalled();
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(1);
    clickTestId('terminal-new-tab');
    await flush();
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(2);
    expect(liveTerminalPanes()).toHaveLength(1);
  });

  it('cancels authorization across a modal or owner change and requires another deliberate request', async () => {
    await visit();
    await visit(other, false);
    const finish = deferResume();
    await visit();
    await visit(home, true, { pasteBlocked: true });
    finish(['term-1']);
    await visit();
    expect(contractMock.resumeTerminals).toHaveBeenCalledTimes(1);
    expect(container.querySelector('.terminal-session')).toBeNull();
    expect(action('Retry')).toBeTruthy();
    const again = deferResume();
    act(() => action('Retry').click());
    await visit(home, true, { chat: { sessionId: 'changed', createdAt: 5, parentId: null } });
    again(['term-1']);
    await flush();
    expect(contractMock.resumeTerminals).toHaveBeenCalledTimes(2);
    expect(container.querySelector('.terminal-session')).toBeNull();
    expect(action('Retry')).toBeTruthy();
  });

  it('discards confirmation after an exit changes the exact set of unavailable shells', async () => {
    await split();
    await visit(other, false);
    contractMock.resumeTerminals.mockResolvedValueOnce([]);
    await visit();
    act(() => action('Close unavailable…').click());
    const old = action('Close 2 terminals');
    expect(dispatchKey(old, { key: 'Enter', repeat: true }).defaultPrevented).toBe(true);
    expect(dispatchKey(old, { key: 'Enter', isComposing: true }).defaultPrevented).toBe(true);
    exit('term-1');
    expect(old.isConnected).toBe(false);
    act(() => old.click());
    expect(contractMock.closeTerminal).not.toHaveBeenCalled();
    expect(action('Close unavailable…')).toBeTruthy();
    expect(liveTerminalPanes()).toHaveLength(1);
  });

  function pendingClose() {
    let finish!: (result: 'closed' | 'gone' | 'rejected' | 'malformed') => void;
    contractMock.closeTerminal.mockImplementationOnce(() => new Promise((resolve, reject) => {
      finish = result => result === 'rejected' ? reject(new Error('private failure'))
        : resolve(result === 'malformed' ? null : result === 'closed');
    }));
    clickTestId('terminal-tab-close');
    return finish;
  }

  it.each(['rejected', 'malformed'] as const)(
    'keeps an attached shell detached and counted after a %s Close until verified Retry', async result => {
      await visit();
      const host = container.querySelector('.terminal-session')!;
      const shell = terminal();
      const finish = pendingClose();
      await flush();
      expect(host.isConnected).toBe(false);
      expect(liveTerminalPanes()).toHaveLength(1);
      expect(container.textContent).toContain('Closing terminals');
      expect(shell.disposed).toBe(false);
      await visit(home, false);
      await visit();
      expect(container.querySelector('.terminal-projects button')).toBeNull();
      expect(contractMock.resumeTerminals).not.toHaveBeenCalled();
      act(() => {
        shell.dataCb?.('stale');
        listeners.output?.({ id: 'term-1', data_base64: btoa('detached output 992') });
      });
      finish(result);
      await flush();
      await visit(home, false);
      await visit();
      expect(container.querySelector('.terminal-projects [role="status"]')?.textContent).toContain('Close unconfirmed');
      expect(container.textContent).not.toContain('private failure');
      expect(container.textContent).not.toContain('Terminal 1');
      expect(container.textContent).not.toContain('detached output 992');
      expect(liveTerminalPanes()).toHaveLength(1);
      expect(contractMock.openTerminal).toHaveBeenCalledTimes(1);
      expect(contractMock.closeTerminal.mock.calls).toEqual([['term-1']]);
      expect(contractMock.resumeTerminals).not.toHaveBeenCalled();
      const verify = deferResume();
      act(() => action('Retry').click());
      shell.dataCb?.('before verification');
      expect(contractMock.resumeTerminals.mock.calls).toEqual([[['term-1'], home]]);
      expect(contractMock.writeTerminal).not.toHaveBeenCalled();
      expect(host.isConnected).toBe(false);
      verify(['term-1']);
      await flush();
      expect(host.isConnected).toBe(true);
      expect(new TextDecoder().decode(Uint8Array.from(shell.output))).toBe('detached output 992');
      shell.dataCb?.('after verification');
      expect(contractMock.writeTerminal.mock.calls).toEqual([['term-1', 'after verification']]);
      expect(liveTerminalPanes()).toHaveLength(1);
      expect(container.textContent).not.toContain('Close unconfirmed');
    },
  );

  it.each(['closed', 'gone', 'rejected'] as const)(
    'ignores a late %s receipt after an exit and numeric tab key reuse', async result => {
      await visit();
      const finish = pendingClose();
      exit('term-1');
      expect(terminal().disposed).toBe(true);
      expect(liveTerminalPanes()).toHaveLength(0);
      clickTestId('terminal-new-tab');
      await flush();
      const survivor = tabButtons()[0];
      expect(survivor.id).toBe('terminal-tab-1');
      expect(survivor.textContent).toBe('Terminal 2');
      finish(result);
      await flush();
      expect(tabButtons()[0]).toBe(survivor);
      expect(container.textContent).not.toContain('Close unconfirmed');
      expect(liveTerminalPanes()).toHaveLength(1);
      expect(terminal(1).disposed).toBe(false);
      terminal(1).dataCb?.('successor');
      expect(contractMock.writeTerminal.mock.calls).toEqual([['term-2', 'successor']]);
      expect(contractMock.closeTerminal.mock.calls).toEqual([['term-1']]);
    },
  );

  it('separates concurrent closes across a project switch, then asks before retrying the unseen Close', async () => {
    await split();
    const first = pendingClose();
    const second = pendingClose();
    await visit(other, false);
    await visit(other);
    expect(byTestId<HTMLButtonElement>('terminal-other-projects')?.disabled).toBe(true);
    expect(liveTerminalPanes()).toHaveLength(3);
    second('gone');
    await flush();
    expect(terminal(1).disposed).toBe(true);
    expect(terminal(0).disposed).toBe(false);
    await visit(home, false);
    await visit();
    expect(container.textContent).toContain('Closing terminals');
    expect(contractMock.resumeTerminals).not.toHaveBeenCalled();
    first('rejected');
    await flush();
    expect(container.textContent).toContain('Close unconfirmed');
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(3);
    expect(liveTerminalPanes()).toHaveLength(2);
    contractMock.resumeTerminals.mockResolvedValueOnce([]);
    act(() => action('Retry').click());
    await flush();
    expect(contractMock.resumeTerminals.mock.calls).toEqual([[['term-1'], home]]);
    expect(container.querySelector('.terminal-session')).toBeNull();
    act(() => action('Close unavailable…').click());
    act(() => action('Cancel').click());
    expect(contractMock.closeTerminal.mock.calls).toEqual([['term-1'], ['term-2']]);
    contractMock.closeTerminal.mockResolvedValueOnce(false);
    act(() => action('Close unavailable…').click());
    act(() => action('Close 1 terminal').click());
    await flush();
    expect(contractMock.closeTerminal.mock.calls).toEqual([['term-1'], ['term-2'], ['term-1']]);
    expect(terminal(0).disposed).toBe(true);
    expect(terminal(2).disposed).toBe(false);
    expect(liveTerminalPanes()).toHaveLength(1);
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(3);
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
  });

  it('retires a detached closing emulator on panel teardown without restoring it on a late failure', async () => {
    await visit();
    const finish = pendingClose();
    act(() => root.render(null));
    expect(terminal().disposed).toBe(true);
    expect(contractMock.closeAllTerminals.mock.calls).toEqual([[['term-1']]]);
    finish('rejected');
    await flush();
    expect(contractMock.closeTerminal.mock.calls).toEqual([['term-1']]);
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(1);
    expect(contractMock.resumeTerminals).not.toHaveBeenCalled();
    expect(liveTerminalPanes()).toHaveLength(0);
  });

  it.each(['resolve', 'reject'])('never resumes a shell during a reviewed asynchronous close (%s)', async result => {
    await visit();
    await visit(other, false);
    contractMock.resumeTerminals.mockResolvedValueOnce([]);
    await visit();
    let finish!: () => void;
    contractMock.closeTerminal.mockImplementationOnce(() => new Promise((resolve, reject) => {
      finish = () => result === 'resolve' ? resolve(true) : reject(new Error('private failure'));
    }));
    act(() => action('Close unavailable…').click());
    act(() => action('Close 1 terminal').click());
    await visit(other, false);
    await visit(home);
    expect(contractMock.resumeTerminals).toHaveBeenCalledTimes(1);
    expect(container.textContent).toContain('Closing terminals');
    expect(container.querySelector('.terminal-session')).toBeNull();
    finish();
    await flush();
    expect(container.textContent).not.toContain('private failure');
    expect(terminal().disposed).toBe(result === 'resolve');
    if (result === 'reject') expect(action('Retry')).toBeTruthy();
    else expect(container.textContent).toContain('have closed');
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(1);
  });

  it.each(['open', 'attach'])('drops buffered input and closes an interrupted %s exactly once before late completion', async stage => {
    let finish!: () => void;
    if (stage === 'open') contractMock.openTerminal.mockImplementationOnce(() => new Promise(resolve => {
      finish = () => resolve({ id: 'term-1', title: 'old', cwd: home, shell: 'zsh' });
    }));
    else contractMock.attachTerminal.mockImplementationOnce(() => new Promise(resolve => {
      finish = () => resolve(undefined);
    }));
    await visit();
    terminal().dataCb?.('pending\r');
    await visit(home, true, { projectChanging: true });
    terminal().dataCb?.('during switch\r');
    finish();
    await flush();
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
    expect(contractMock.closeTerminal.mock.calls).toEqual([['term-1']]);
    expect(contractMock.attachTerminal).toHaveBeenCalledTimes(stage === 'open' ? 0 : 1);
    await visit(other, false);
    expect(terminal().disposed).toBe(true);
    expect(liveTerminalPanes()).toHaveLength(0);
    await visit();
    expect(contractMock.resumeTerminals).not.toHaveBeenCalled();
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(2);
    expect(contractMock.closeAllTerminals).not.toHaveBeenCalled();
  });

  it('holds writes and resize while changing projects, keeps the shell when a switch fails', async () => {
    await visit();
    await visit(home, true, { projectChanging: true });
    terminal().dataCb?.('before ack\r');
    terminal().resizeCb?.({ cols: 66, rows: 12 });
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
    expect(contractMock.resizeTerminal).not.toHaveBeenCalled();
    await visit();
    terminal().dataCb?.('continue');
    expect(contractMock.writeTerminal.mock.calls).toEqual([['term-1', 'continue']]);
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(1);
    expect(contractMock.closeTerminal).not.toHaveBeenCalled();
  });

  it('enforces the eight-shell cap across projects and never launches on a background exit', async () => {
    const newTabRef = { current: null as ((workspace: string) => void) | null };
    await visit();
    for (let i = 1; i < 8; i++) {
      clickTestId('terminal-new-tab');
      await flush();
    }
    await visit(other, false, { newTabRef });
    await visit(other, true, { newTabRef });
    expect(container.textContent).toContain('Terminal limit reached');
    expect(document.activeElement).toBe(byTestId('terminal-panel'));
    expect(liveTerminalPanes()).toHaveLength(8);
    expect(contractMock.closeTerminal).not.toHaveBeenCalled();
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(8);
    exit('term-4');
    await flush();
    expect(liveTerminalPanes()).toHaveLength(7);
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(8);
    act(() => newTabRef.current?.(other));
    await flush();
    expect(liveTerminalPanes()).toHaveLength(8);
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(9);
    expect(contractMock.openTerminal.mock.calls[8][4]).toBe(other);
    clickTestId('terminal-new-tab');
    await flush();
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(9);
    await visit(home, false);
    await visit();
    expect(contractMock.resumeTerminals.mock.calls).toEqual([
      [['term-1', 'term-2', 'term-3', 'term-5', 'term-6', 'term-7', 'term-8'], home],
    ]);
    expect(container.querySelectorAll('.terminal-session')).toHaveLength(7);
    expect(liveTerminalPanes()).toHaveLength(8);
  });

  it('parks the original emulator while setup has no workspace and keeps it hidden until verified', async () => {
    const clipboard = await import('../lib/clipboard');
    const read = vi.spyOn(clipboard, 'readClipboardText').mockResolvedValue('ignored');
    await visit();
    const shell = terminal();
    const before = shell.focusCalls;
    const surface = container.querySelector('.terminal-session')!;
    await visit('', false, { projectChanging: true, pasteBlocked: true, visible: false, chat: null });
    expect(surface.isConnected).toBe(false);
    expect(liveTerminalPanes()).toHaveLength(1);
    expect(shell.disposed).toBe(false);
    shell.dataCb?.('stale');
    shell.resizeCb?.({ cols: 126, rows: 44 });
    shell.keyHandler?.(new KeyboardEvent('keydown', { key: 'v', code: 'KeyV', ctrlKey: true, shiftKey: true }));
    act(() => listeners.output?.({ id: 'term-1', data_base64: btoa('still running') }));
    await visit(home, false);
    expect(read).not.toHaveBeenCalled();
    expect(contractMock.closeTerminal).not.toHaveBeenCalled();
    expect(contractMock.closeAllTerminals).not.toHaveBeenCalled();
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
    expect(contractMock.resizeTerminal).not.toHaveBeenCalled();
    expect(contractMock.resumeTerminals).not.toHaveBeenCalled();
    expect(shell.focusCalls).toBe(before);
    const finish = deferResume();
    await visit();
    expect(contractMock.resumeTerminals.mock.calls).toEqual([[['term-1'], home]]);
    expect(surface.isConnected).toBe(false);
    finish(['term-1']);
    await flush();
    expect(surface.isConnected).toBe(true);
    expect(new TextDecoder().decode(Uint8Array.from(shell.output))).toBe('still running');
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(1);
  });

  it('never reveals a replaced launch folder across an explicit same-path visit', async () => {
    const newTabRef = { current: null as ((workspace: string) => void) | null };
    await visit(home, true, { newTabRef });
    const staleStart = newTabRef.current;
    const old = terminal();
    const surface = container.querySelector('.terminal-session')!;
    await visit(home, false, { projectVisit: 1, newTabRef });
    expect(contractMock.resumeTerminals).not.toHaveBeenCalled();
    expect(surface.isConnected).toBe(false);
    expect(liveTerminalPanes()).toHaveLength(1);
    const finish = deferResume();
    await visit(home, true, { projectVisit: 1, newTabRef });
    expect(contractMock.resumeTerminals.mock.calls).toEqual([[['term-1'], home]]);
    finish([]);
    await flush();
    act(() => staleStart?.(home));
    old.dataCb?.('removed directory');
    old.resizeCb?.({ cols: 123, rows: 42 });
    expect(surface.isConnected).toBe(false);
    expect(container.textContent).not.toContain('Terminal 1');
    expect(action('Retry')).toBeTruthy();
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
    expect(contractMock.resizeTerminal).not.toHaveBeenCalled();
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(1);
    expect(contractMock.closeTerminal).not.toHaveBeenCalled();
    act(() => action('Retry').click());
    await flush();
    expect(surface.isConnected).toBe(true);
    expect(contractMock.resumeTerminals).toHaveBeenCalledTimes(2);
    act(() => staleStart?.(home));
    await flush();
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(1);
  });

  it('ignores a late approval from an earlier visit to the identical path', async () => {
    await visit();
    const surface = container.querySelector('.terminal-session')!;
    await visit(home, false, { projectVisit: 1 });
    const first = deferResume();
    await visit(home, true, { projectVisit: 1 });
    await visit(home, false, { projectVisit: 2 });
    const second = deferResume();
    await visit(home, true, { projectVisit: 2 });
    first(['term-1']);
    await flush();
    expect(surface.isConnected).toBe(false);
    expect(container.textContent).toContain('Verifying');
    expect(terminal().disposed).toBe(false);
    second(['term-1']);
    await flush();
    expect(surface.isConnected).toBe(true);
    expect(contractMock.resumeTerminals).toHaveBeenCalledTimes(2);
    expect(contractMock.closeAllTerminals).not.toHaveBeenCalled();
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(1);
  });

  it('keeps the verified shell attached when changing chats without reopening a project', async () => {
    await visit(home, true, { projectVisit: 1 });
    const surface = container.querySelector('.terminal-session')!;
    await visit(home, true, { projectVisit: 1, projectChanging: true });
    await visit(home, true, {
      projectVisit: 1, chat: { sessionId: 'second', createdAt: 33, parentId: null },
    });
    expect(surface.isConnected).toBe(true);
    expect(contractMock.resumeTerminals).not.toHaveBeenCalled();
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(1);
    terminal().dataCb?.('same project');
    expect(contractMock.writeTerminal.mock.calls).toEqual([['term-1', 'same project']]);
  });

  describe('managing other projects', () => {
    const manager = () => document.querySelector<HTMLDialogElement>('.terminal-project-dialog');
    function button(label: string) {
      const candidate = Array.from(manager()!.querySelectorAll('button')).find(item => item.textContent === label);
      if (!candidate) throw new Error('Missing terminal manager action ' + label);
      return candidate;
    }
    function choice(index: number) {
      return manager()!.querySelectorAll('input')[index];
    }
    const click = (element: HTMLElement) => act(() => element.click());
    async function prepare(count = 2) {
      await visit();
      for (let i = 1; i < count; i++) {
        clickTestId('terminal-new-tab');
        await flush();
      }
      await visit(other, false);
      await visit(other);
    }
    function review(...slots: number[]) {
      clickTestId('terminal-other-projects');
      for (const slot of slots) click(choice(slot));
      click(button('Review (' + slots.length + ')'));
    }

    it('keeps a parked split when an unrelated tab closes between passive visits', async () => {
      await split();
      clickTestId('terminal-new-tab');
      await flush();
      expect(container.querySelector('#terminal-pane-3.is-active')?.getAttribute('data-side')).toBe('right');
      await visit(other, false);
      await visit(home, false);
      await visit(other, false);
      await visit(other);
      review(1);
      click(button('Close 1 terminal'));
      await flush();
      expect(contractMock.closeTerminal.mock.calls).toEqual([['term-2']]);
      expect(liveTerminalPanes()).toHaveLength(3);
      await visit(home, false);
      expect(contractMock.resumeTerminals).not.toHaveBeenCalled();
      await visit();
      expect(contractMock.resumeTerminals.mock.calls).toEqual([[['term-1', 'term-3'], home]]);
      expect(container.querySelector('#terminal-pane-1')?.getAttribute('data-side')).toBe('left');
      expect(container.querySelector('#terminal-pane-3.is-active')?.getAttribute('data-side')).toBe('right');
      expect(contractMock.openTerminal).toHaveBeenCalledTimes(4);
    });

    it('isolates input, keeps the active selection, and closes only the displayed tab number', async () => {
      await prepare();
      const active = container.querySelector('.terminal-tab-main[aria-selected="true"]')!;
      const current = terminal(2);
      const oldFocus = current.focusCalls;
      const input = vi.spyOn(await import('../lib/clipboard'), 'readClipboardText').mockResolvedValue('private');
      clickTestId('terminal-other-projects');
      expect(document.activeElement).toBe(choice(0));
      expect(button('Review').disabled).toBe(true);
      expect(manager()!.textContent).toContain('project');
      expect(manager()!.outerHTML).not.toMatch(/Terminal 1|term-1|work\/project|zsh/);
      dispatchKey(choice(0), { key: 'Tab', shiftKey: true });
      expect(document.activeElement).toBe(button('Cancel'));
      click(choice(1));
      click(button('Review (1)'));
      expect(document.activeElement).toBe(button('Back'));
      dispatchKey(button('Back'), { key: 'Tab', shiftKey: true });
      expect(document.activeElement).toBe(manager()!.querySelector('[aria-label="Selected terminals"]'));
      dispatchKey(document.activeElement!, { key: 'Tab' });
      expect(document.activeElement).toBe(button('Back'));
      expect(manager()!.textContent).toContain('Tab 2');
      expect(manager()!.textContent).not.toContain('Tab 1');
      expect(dispatchKey(button('Close 1 terminal'), { key: 'Enter', repeat: true }).defaultPrevented).toBe(true);
      expect(dispatchKey(button('Close 1 terminal'), { key: 'Enter', isComposing: true }).defaultPrevented).toBe(true);
      current.dataCb?.('late input');
      current.keyHandler?.(new KeyboardEvent('keydown', { key: 'v', code: 'KeyV', ctrlKey: true, shiftKey: true }));
      act(() => listeners.output?.({ id: 'term-2', data_base64: btoa('private') }));
      expect(manager()!.outerHTML).not.toContain('private');
      expect(contractMock.closeTerminal).not.toHaveBeenCalled();
      click(button('Close 1 terminal'));
      await flush();
      expect(input).not.toHaveBeenCalled();
      expect(contractMock.writeTerminal).not.toHaveBeenCalled();
      expect(contractMock.resumeTerminals).not.toHaveBeenCalled();
      expect(contractMock.closeTerminal.mock.calls).toEqual([['term-2']]);
      expect(liveTerminalPanes()).toHaveLength(2);
      expect(manager()).toBeNull();
      expect(terminal(1).disposed).toBe(true);
      expect(terminal().disposed).toBe(false);
      expect(current.focusCalls).toBe(oldFocus);
      expect(active.getAttribute('aria-selected')).toBe('true');
      expect(document.activeElement).toBe(active);
      current.dataCb?.('here');
      expect(contractMock.writeTerminal.mock.calls).toEqual([['term-3', 'here']]);
    });

    it('backs out safely, keeps the choice and returns keyboard focus to the invoking control', async () => {
      await prepare();
      review(0);
      dispatchKey(button('Back'), { key: 'Escape' });
      expect(document.activeElement).toBe(button('Review (1)'));
      expect(choice(0).checked).toBe(true);
      dispatchKey(button('Review (1)'), { key: 'Escape' });
      expect(document.activeElement).toBe(byTestId('terminal-other-projects'));
      expect(manager()).toBeNull();
      expect(contractMock.closeTerminal).not.toHaveBeenCalled();
      expect(liveTerminalPanes()).toHaveLength(3);
    });

    it.each(['exit', 'active exit', 'blur', 'blocked', 'owner', 'switch', 'rename', 'hidden'])(
      'revokes a reviewed choice after %s without closing a replacement', async change => {
        await prepare();
        review(1);
        const submit = button('Close 1 terminal');
        switch (change) {
          case 'exit': exit('term-1'); break;
          case 'active exit': exit('term-3'); break;
          case 'blur': act(() => { window.dispatchEvent(new Event('blur')); }); break;
          case 'blocked': await visit(other, true, { pasteBlocked: true }); break;
          case 'owner': await visit(other, true, { chat: { sessionId: 'new', createdAt: 444, parentId: null } }); break;
          case 'switch': await visit(home, false); break;
          case 'rename': await visit(other, true, { projectNames: new Map([[home, 'Renamed']]) }); break;
          case 'hidden': await visit(other, false); break;
        }
        expect(manager()).toBeNull();
        expect(submit.isConnected).toBe(false);
        click(submit);
        await flush();
        expect(contractMock.closeTerminal).not.toHaveBeenCalled();
        expect(terminal(1).disposed).toBe(false);
      });

    it('rechecks the exact entries even if an exit arrives in the same event as confirmation', async () => {
      await prepare();
      review(1);
      const submit = button('Close 1 terminal');
      act(() => {
        listeners.exit?.({ id: 'term-1', code: 0, signal: null });
        submit.click();
      });
      expect(contractMock.closeTerminal).not.toHaveBeenCalled();
      expect(liveTerminalPanes()).toHaveLength(2);
      expect(terminal(1).disposed).toBe(false);
      expect(manager()).toBeNull();
    });

    it('requires another launch action after freeing exact slots at the global cap', async () => {
      await prepare(8);
      expect(container.textContent).toContain('Terminal limit reached');
      expect(container.textContent).not.toContain('Starting terminal');
      click(action('Manage terminals'));
      click(choice(0));
      click(choice(7));
      click(button('Review (2)'));
      expect(manager()!.textContent).toContain('Tabs 1, 8');
      click(button('Close 2 terminals'));
      await flush();
      expect(contractMock.closeTerminal.mock.calls).toEqual([['term-1'], ['term-8']]);
      expect(liveTerminalPanes()).toHaveLength(6);
      expect(contractMock.openTerminal).toHaveBeenCalledTimes(8);
      expect(container.textContent).not.toContain('Starting terminal');
      expect(document.activeElement).toBe(byTestId('terminal-panel'));
      clickTestId('terminal-new-tab');
      await flush();
      expect(liveTerminalPanes()).toHaveLength(7);
      expect(contractMock.openTerminal.mock.calls[8][4]).toBe(other);
    });

    it('closes selected shells across projects and leaves failed closes available for a new review', async () => {
      await prepare();
      await visit('/third', false);
      await visit('/third');
      contractMock.closeTerminal.mockRejectedValueOnce(new Error('private failure'));
      review(0, 2);
      expect(manager()!.querySelectorAll('legend')).toHaveLength(2);
      click(button('Close 2 terminals'));
      await flush();
      expect(contractMock.closeTerminal.mock.calls).toEqual([['term-1'], ['term-3']]);
      expect(terminal().disposed).toBe(false);
      expect(terminal(2).disposed).toBe(true);
      expect(liveTerminalPanes()).toHaveLength(3);
      expect(container.textContent).toContain('could not be closed');
      expect(container.textContent).not.toContain('private failure');
      clickTestId('terminal-other-projects');
      expect(manager()!.querySelectorAll('input')).toHaveLength(2);
      expect(manager()!.querySelectorAll(':checked')).toHaveLength(0);
    });

    it('waits for a pending close on return to the target without resuming the reviewed shell', async () => {
      await prepare();
      let finish!: () => void;
      contractMock.closeTerminal.mockImplementationOnce(() => new Promise(resolve => { finish = () => resolve(true); }));
      review(0);
      click(button('Close 1 terminal'));
      await visit(home, false);
      await visit();
      expect(contractMock.resumeTerminals).not.toHaveBeenCalled();
      expect(container.textContent).toContain('Closing terminals');
      finish();
      await flush();
      expect(contractMock.resumeTerminals).not.toHaveBeenCalled();
      expect(container.textContent).not.toContain('Closed 1 terminal');
      click(action('Retry'));
      await flush();
      expect(contractMock.resumeTerminals.mock.calls).toEqual([[['term-2'], home]]);
      expect(terminal().disposed).toBe(true);
      expect(terminal(1).disposed).toBe(false);
      expect(liveTerminalPanes()).toHaveLength(2);
    });
  });
});
