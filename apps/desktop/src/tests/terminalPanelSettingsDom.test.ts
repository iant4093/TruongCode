// @vitest-environment jsdom
// T96 TerminalPanel DOM: font-size changes are applied live to every mounted
// xterm instance (`options.fontSize` + `fit()`), xterm's resize callback still
// reaches `terminal_resize`, scrolled-up views keep their anchor line, new tabs
// spawn with the latest font size, the chosen shell is sent to `terminal_open`
// for new tabs only (open tabs keep their shell), and a known-unavailable shell
// falls back to Default while unknown availability is passed through.
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { TerminalShellInfo } from '../contract';
import { TerminalPanel, type TerminalPanelProps } from '../components/TerminalPanel';

interface XtermInstance {
  options: Record<string, unknown>;
  cols: number;
  rows: number;
  buffer: { active: { viewportY: number; baseY: number } };
  resizeCb: ((size: { cols: number; rows: number }) => void) | null;
  dataCb: ((data: string) => void) | null;
  disposed: boolean;
  scrollToLine: (line: number) => void;
}

const xterm = vi.hoisted(() => {
  const instances: XtermInstance[] = [];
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
    constructor(options: Record<string, unknown>) {
      this.options = { ...options };
      instances.push(this);
    }
    loadAddon(): void {}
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
  class MockFitAddon {
    fit(): void {
      fitCalls.push(1);
    }
  }
  class MockWebLinksAddon {
    constructor(_handler: unknown) {}
  }
  return { instances, fitCalls, scrollCalls, MockTerminal, MockFitAddon, MockWebLinksAddon };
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
  // jsdom has no layout: give the terminal pane measurable dimensions so the
  // fit path runs (hidden/zero-size panes are intentionally skipped in code).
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

async function remount(overrides: Partial<TerminalPanelProps> = {}): Promise<void> {
  act(() => root.unmount());
  root = createRoot(container);
  render(overrides);
  await flush();
}

function tabButtons(): HTMLButtonElement[] {
  return Array.from(
    container.querySelectorAll<HTMLButtonElement>(
      '[data-testid="terminal-tab"] .terminal-tab-main',
    ),
  );
}

describe('TerminalPanel first connection', () => {
  it('waits for both terminal event subscriptions before opening a shell', async () => {
    const onConnected = vi.fn();
    let ready!: (stop: () => void) => void;
    contractMock.listenTerminalExit.mockImplementationOnce(() => new Promise((resolve) => { ready = resolve; }));
    render({ onConnected });
    await flush();
    expect(document.activeElement).toBe(container.querySelector('.terminal-placeholder'));
    expect(contractMock.openTerminal).not.toHaveBeenCalled();
    expect(onConnected).not.toHaveBeenCalled();
    await act(async () => ready(vi.fn()));
    expect(onConnected).toHaveBeenCalledOnce();
    expect(contractMock.openTerminal).toHaveBeenCalledOnce();
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
  });

  it('releases partial subscriptions and retries only on request after a bridge failure', async () => {
    const stop = vi.fn();
    contractMock.listenTerminalOutput.mockResolvedValueOnce(stop);
    contractMock.listenTerminalExit.mockRejectedValueOnce(new Error('event bridge unavailable'));
    render();
    await flush();
    expect(stop).toHaveBeenCalledOnce();
    expect(container.querySelector('[role="alert"]')?.textContent).toContain('Could not load the terminal');
    expect(contractMock.openTerminal).not.toHaveBeenCalled();
    const retry = container.querySelector<HTMLButtonElement>('.terminal-placeholder button')!;
    expect(retry.textContent).toBe('Retry');
    await act(async () => retry.click());
    expect(contractMock.listenTerminalOutput).toHaveBeenCalledTimes(2);
    expect(contractMock.listenTerminalExit).toHaveBeenCalledTimes(2);
    expect(contractMock.openTerminal).toHaveBeenCalledOnce();
    expect(contractMock.writeTerminal).not.toHaveBeenCalled();
    expect(stop).toHaveBeenCalledOnce();
  });

  it('disposes a late listener after unmount without creating a terminal', async () => {
    const stop = vi.fn();
    let ready!: (stop: () => void) => void;
    contractMock.listenTerminalOutput.mockImplementationOnce(() => new Promise((resolve) => { ready = resolve; }));
    render();
    await flush();
    await act(async () => root.render(null));
    await act(async () => ready(stop));
    expect(stop).toHaveBeenCalledOnce();
    expect(contractMock.openTerminal).not.toHaveBeenCalled();
  });
});

describe('TerminalPanel — T96 shell + font-size settings', () => {
  it('applies font-size changes live to mounted xterm, refits, preserves scroll and resizes the PTY', async () => {
    render();
    await flush();
    expect(xterm.instances.length).toBe(1);
    const term = xterm.instances[0];
    expect(term.options.fontSize).toBe(13);
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(1);
    expect(contractMock.openTerminal.mock.calls[0][3]).toBe('default');
    expect(container.querySelector('[data-testid="terminal-panel"]')?.getAttribute('style')).toContain(
      '--terminal-font-size: 13px',
    );

    // A scrolled-up viewport should keep its anchor line across the reflow.
    term.buffer.active = { viewportY: 5, baseY: 30 };
    const fitsBefore = xterm.fitCalls.length;
    render({ terminalFontSize: 17 });
    await flush();
    expect(term.options.fontSize).toBe(17);
    expect(xterm.fitCalls.length).toBeGreaterThan(fitsBefore);
    expect(xterm.scrollCalls).toContain(5);
    expect(term.buffer.active.viewportY).toBe(5);
    expect(container.querySelector('[data-testid="terminal-panel"]')?.getAttribute('style')).toContain(
      '--terminal-font-size: 17px',
    );

    // xterm's onResize after fit() reports the new cols/rows to the PTY.
    const resizeCallsBefore = contractMock.resizeTerminal.mock.calls.length;
    act(() => {
      term.resizeCb?.({ cols: 102, rows: 31 });
    });
    expect(contractMock.resizeTerminal.mock.calls.length).toBe(resizeCallsBefore + 1);
    expect(contractMock.resizeTerminal).toHaveBeenLastCalledWith('term-1', 102, 31);

    // A new tab mounts with the latest font size.
    render({ terminalFontSize: 20 });
    await flush();
    expect(term.options.fontSize).toBe(20);
    act(() => {
      container.querySelector<HTMLButtonElement>('[data-testid="terminal-new-tab"]')?.click();
    });
    await flush();
    expect(xterm.instances.length).toBe(2);
    expect(xterm.instances[1].options.fontSize).toBe(20);
  });

  it('sends the selected shell for new tabs while open tabs keep their running shell', async () => {
    render({ terminalShell: 'zsh' });
    await flush();
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(1);
    expect(contractMock.openTerminal.mock.calls[0][3]).toBe('zsh');
    expect(tabButtons()[0]?.getAttribute('title')).toContain('zsh');

    // Changing the preference must not restart/reopen existing terminals.
    render({ terminalShell: 'sh', terminalFontSize: 13 });
    await flush();
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(1);
    expect(xterm.instances.length).toBe(1);
    expect(tabButtons()[0]?.getAttribute('title')).toContain('zsh');

    // The next new tab requests the updated preference.
    act(() => {
      container.querySelector<HTMLButtonElement>('[data-testid="terminal-new-tab"]')?.click();
    });
    await flush();
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(2);
    expect(contractMock.openTerminal.mock.calls[1][3]).toBe('sh');
    const titles = tabButtons().map((button) => button.getAttribute('title') ?? '');
    expect(titles[0]).toContain('zsh');
    expect(titles[1]).toContain('sh');
  });

  it('waits for a chosen shell list, falls back to Default when unavailable or on error, and never delays the default shell', async () => {
    // The default shell opens immediately even while the shell list is pending
    // (T28/T31/T72 behaviour is unchanged, no new blocking IPC dependency).
    contractMock.listTerminalShells.mockImplementation(() => new Promise(() => undefined));
    render({ terminalShell: 'default' });
    await flush();
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(1);
    expect(contractMock.openTerminal.mock.calls[0][3]).toBe('default');

    // A non-default shell waits for the list so an unavailable preference can
    // fall back to Default before any process is spawned.
    contractMock.openTerminal.mockClear();
    xterm.instances.length = 0;
    await remount({ terminalShell: 'bash' });
    expect(contractMock.openTerminal).not.toHaveBeenCalled();

    // Known-unavailable shell → new tabs fall back to Default ($SHELL).
    contractMock.listTerminalShells.mockResolvedValue(SHELLS);
    await remount({ terminalShell: 'bash' });
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(1);
    expect(contractMock.openTerminal.mock.calls[0][3]).toBe('default');

    // A failed lookup also falls back to Default instead of risking a stale shell.
    contractMock.openTerminal.mockClear();
    xterm.instances.length = 0;
    contractMock.listTerminalShells.mockRejectedValue(new Error('shell lookup failed'));
    await remount({ terminalShell: 'zsh' });
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(1);
    expect(contractMock.openTerminal.mock.calls[0][3]).toBe('default');
  });

  it('normalizes an invalid shell prop to Default', async () => {
    render({ terminalShell: 'sh -c evil' as unknown as TerminalPanelProps['terminalShell'] });
    await flush();
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(1);
    expect(contractMock.openTerminal.mock.calls[0][3]).toBe('default');
  });

  it('clamps an out-of-range font-size prop to 11–20', async () => {
    render({ terminalFontSize: 99 });
    await flush();
    expect(xterm.instances[0]?.options.fontSize).toBe(20);

    await remount({ terminalFontSize: 1 });
    expect(xterm.instances[1]?.options.fontSize).toBe(11);
  });
});

it.each(['Win32', 'MacIntel', 'Linux x86_64'])('changes marks only for future Windows tabs (%s)', async platform => {
  const spy = vi.spyOn(navigator, 'platform', 'get').mockReturnValue(platform);
  try {
    render();
    await flush();
    expect(contractMock.openTerminal.mock.calls[0][3]).toBe('default');
    const marks = { pwsh: true, powershell: false, cmd: true };
    render({ terminalPromptMarks: marks });
    await flush();
    expect(contractMock.openTerminal).toHaveBeenCalledOnce();
    contractMock.openTerminal.mockResolvedValueOnce({
      id: 'marked', title: 'New tab', cwd: '/work/project', shell: 'pwsh',
    });
    act(() => container.querySelector<HTMLButtonElement>('[data-testid="terminal-new-tab"]')?.click());
    await flush();
    expect(contractMock.openTerminal).toHaveBeenCalledTimes(2);
    expect(contractMock.openTerminal.mock.calls[1][3]).toEqual(
      platform === 'Win32' ? { id: 'default', marks } : 'default',
    );
    expect(xterm.instances).toHaveLength(2);
  } finally {
    spy.mockRestore();
  }
});
