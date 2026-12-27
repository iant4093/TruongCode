// @vitest-environment jsdom
// T95 DOM tests for the Browser dock Downloads sheet.
//
// Suite A drives the presentational <BrowserDownloads> directly: newest-first
// rows/status pills/meta/sizes/failure reasons, bounded + literal untrusted
// text, Open/Reveal enablement + per-row busy state, Clear history enablement
// and busy state, empty/loading/error/notice states, and explicit callbacks.
//
// Suite B drives the real <BrowserPanel> with a mocked Tauri contract: the
// Downloads toggle + live badges, manager-level list read, sheet-as-sibling
// layout (so the native page is re-framed), mutual exclusion with Diagnostics,
// Escape order (sheet → panel), live `browser-download` event updates (badge,
// in-place finish, inline notices while closed), Clear history busy/error/
// retry, read-error retry, Open/Reveal id-only commands with error notices,
// and 1.5 s polling only while the sheet is open.
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { BrowserDownloads, type BrowserDownloadsProps } from '../components/BrowserDownloads';
import { BrowserPanel } from '../components/BrowserHost';
import { ContextMenuHost, getContextMenuRequest, hideContextMenu } from '../components/ContextMenu';
import * as clipboard from '../lib/clipboard';
import {
  clearBrowserDownloads,
  closeBrowserTab,
  focusBrowser,
  focusBrowserTab,
  navigateBrowser,
  getBrowserState,
  clearBrowserSelection,
  listenBrowserDownload,
  listenBrowserShowPanel,
  listenBrowserState,
  openBrowserDownload,
  openBrowserExternal,
  openBrowserTab,
  readBrowserDownloads,
  readBrowserConsole,
  readBrowserNetwork,
  readBrowserSelection,
  readBrowserPageReference,
  revealBrowserDownload,
  setBrowserBounds,
  setBrowserViewport,
  type BrowserDownload,
  type BrowserDownloadStatus,
  type BrowserPageReference,
  type BrowserDownloadsSnapshot,
  type BrowserState,
} from '../contract';

vi.mock('../lib/tauri', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../lib/tauri')>();
  return { ...actual, isTauri: () => true };
});

vi.mock('../contract', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../contract')>();
  return {
    ...actual,
    getBrowserState: vi.fn(),
    listenBrowserState: vi.fn(),
    listenBrowserShowPanel: vi.fn(),
    listenBrowserDownload: vi.fn(),
    setBrowserBounds: vi.fn(),
    setBrowserViewport: vi.fn(),
    focusBrowser: vi.fn(),
    openBrowserTab: vi.fn(),
    navigateBrowser: vi.fn(),
    browserBack: vi.fn(),
    browserForward: vi.fn(),
    browserReload: vi.fn(),
    browserStop: vi.fn(),
    browserZoom: vi.fn(),
    browserFind: vi.fn(),
    clearBrowserFind: vi.fn(),
    closeBrowserTab: vi.fn(),
    focusBrowserTab: vi.fn(),
    openBrowserExternal: vi.fn(),
    readBrowserSelection: vi.fn(),
    readBrowserPageReference: vi.fn(),
    clearBrowserSelection: vi.fn(),
    readBrowserConsole: vi.fn(),
    readBrowserNetwork: vi.fn(),
    buildBrowserHar: vi.fn(),
    exportBrowserHar: vi.fn(),
    pickBrowserHarPath: vi.fn(),
    readBrowserDownloads: vi.fn(),
    clearBrowserDownloads: vi.fn(),
    openBrowserDownload: vi.fn(),
    revealBrowserDownload: vi.fn(),
  };
});

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const NOW = Date.now();

function makeEntry(overrides: Partial<BrowserDownload> = {}): BrowserDownload {
  return {
    id: 'dl_default',
    open_allowed: (overrides.status ?? 'completed') === 'completed',
    tab_id: 'tab_one',
    tab_label: 'Tab 1',
    url: 'http://127.0.0.1:4188/files/report.pdf?token=REDACTED',
    filename: 'report.pdf',
    path: '/Users/alice/Downloads/TruongCode/report.pdf',
    status: 'completed',
    requested_at: NOW - 65_000,
    finished_at: NOW - 60_000,
    size_bytes: 1536,
    error: null,
    ...overrides,
  };
}

function makeDownloading(overrides: Partial<BrowserDownload> = {}): BrowserDownload {
  return makeEntry({
    id: 'dl_downloading',
    filename: 'archive.zip',
    url: 'http://127.0.0.1:4188/files/archive.zip',
    tab_label: 'Tab 2',
    status: 'downloading',
    requested_at: NOW - 3_000,
    finished_at: null,
    size_bytes: null,
    ...overrides,
  });
}

function makeFailed(overrides: Partial<BrowserDownload> = {}): BrowserDownload {
  return makeEntry({
    id: 'dl_failed',
    filename: 'broken.bin',
    url: 'http://127.0.0.1:4188/files/broken.bin',
    tab_label: 'Tab 1',
    status: 'failed',
    requested_at: NOW - 130_000,
    finished_at: NOW - 125_000,
    size_bytes: null,
    error: 'The download failed.',
    ...overrides,
  });
}

function snapshot(
  entries: BrowserDownload[],
  max_entries = 100,
): BrowserDownloadsSnapshot {
  return { entries, max_entries };
}

let container: HTMLDivElement;
let root: Root;

function click(node: Element): void {
  act(() => {
    (node as HTMLElement).click();
  });
}

function press(node: Element, key: string, init: KeyboardEventInit = {}): void {
  act(() => {
    node.dispatchEvent(
      new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init }),
    );
  });
}

async function settle(rounds = 8): Promise<void> {
  if (container.querySelector('[data-browser-pending]')) {
    await act(async () => { await vi.dynamicImportSettled(); });
  }
  for (let i = 0; i < rounds; i += 1) {
    await act(async () => {
      await Promise.resolve();
    });
  }
}

function q(selector: string): HTMLElement | null {
  return container.querySelector<HTMLElement>(selector);
}

function qa(selector: string): HTMLElement[] {
  return Array.from(container.querySelectorAll<HTMLElement>(selector));
}

beforeEach(() => {
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.clearAllMocks();
  vi.useRealTimers();
  delete (window as unknown as { __t95pwn?: unknown }).__t95pwn;
});

// ---------------------------------------------------------------------------
// Suite A — presentational <BrowserDownloads>
// ---------------------------------------------------------------------------

function renderSheet(
  entries: BrowserDownload[],
  props: Partial<BrowserDownloadsProps> = {},
) {
  const callbacks = {
    onRefresh: vi.fn(),
    onClear: vi.fn(),
    onOpen: vi.fn(),
    onReveal: vi.fn(),
    onClose: vi.fn(),
  };
  act(() => {
    root.render(
      createElement(BrowserDownloads, {
        entries,
        loading: false,
        clearing: false,
        error: '',
        notice: '',
        actionBusy: null,
        ...callbacks,
        ...props,
      }),
    );
  });
  return callbacks;
}

const DOWNLOADING = makeDownloading();
const COMPLETED = makeEntry();
const FAILED = makeFailed();
const XSS_FILENAME = '<img src=x onerror="window.__t95pwn=1">.bin';

describe('T95 BrowserDownloads — sheet rendering', () => {
  it('renders newest-first rows with status pills, meta, sizes, reasons and literal untrusted text', () => {
    const xss = makeFailed({
      id: 'dl_xss',
      filename: XSS_FILENAME,
      url: 'http://127.0.0.1:4188/x?token=REDACTED',
      tab_label: 'Tab 9',
      error: 'The download failed.',
    });
    renderSheet([DOWNLOADING, COMPLETED, FAILED, xss]);

    expect(q('[data-browser-downloads]')).not.toBeNull();
    expect(q('[data-browser-dl-summary]')?.textContent).toBe(
      '1 downloading · 1 completed · 2 failed',
    );
    const rows = qa('[data-browser-dl-row]');
    expect(rows.map((row) => row.getAttribute('data-browser-dl-row'))).toEqual([
      'dl_downloading',
      'dl_default',
      'dl_failed',
      'dl_xss',
    ]);
    expect(rows.map((row) => row.getAttribute('data-browser-dl-status'))).toEqual([
      'downloading',
      'completed',
      'failed',
      'failed',
    ]);

    // Status pills carry the human labels.
    expect(qa('[data-browser-dl-status-pill]').map((pill) => pill.textContent?.trim())).toEqual([
      'Downloading',
      'Completed',
      'Failed',
      'Failed',
    ]);
    // Rows expose filenames; untrusted markup is rendered as text, never HTML.
    expect(qa('[data-browser-dl-filename]').map((node) => node.textContent)).toEqual([
      'archive.zip',
      'report.pdf',
      'broken.bin',
      XSS_FILENAME,
    ]);
    expect(container.querySelector('img')).toBeNull();
    expect((window as unknown as { __t95pwn?: unknown }).__t95pwn).toBeUndefined();

    // Completed row shows host, tab, relative time, size and the bounded URL.
    const completedRow = q('[data-browser-dl-row="dl_default"]');
    expect(completedRow?.querySelector('[data-browser-dl-host]')?.textContent).toBe(
      '127.0.0.1:4188',
    );
    expect(completedRow?.querySelector('[data-browser-dl-tab]')?.textContent).toBe('Tab 1');
    expect(completedRow?.querySelector('[data-browser-dl-size]')?.textContent).toBe('1.5 KB');
    expect(completedRow?.querySelector('[data-browser-dl-url]')?.textContent).toBe(
      'http://127.0.0.1:4188/files/report.pdf?token=REDACTED',
    );
    expect(completedRow?.querySelector('[data-browser-dl-time]')?.textContent).toBe('1 min ago');
    // Failed row shows the generic reason and no size; downloading has neither.
    const failedRow = q('[data-browser-dl-row="dl_failed"]');
    expect(failedRow?.querySelector('[data-browser-dl-reason]')?.textContent).toBe(
      'The download failed.',
    );
    expect(failedRow?.querySelector('[data-browser-dl-size]')).toBeNull();
    const downloadingRow = q('[data-browser-dl-row="dl_downloading"]');
    expect(downloadingRow?.querySelector('[data-browser-dl-size]')).toBeNull();
    expect(downloadingRow?.querySelector('[data-browser-dl-reason]')).toBeNull();
    // Host + footnote copy.
    expect(q('[data-browser-dl-foot]')?.textContent).toContain('~/Downloads/TruongCode');
    expect(q('[data-browser-dl-foot]')?.textContent).toContain('untrusted');
    expect(q('[data-browser-dl-foot]')?.textContent).toContain('Nothing is opened automatically');
    // Literal URL rendering: no injected anchors/scripts.
    expect(container.querySelectorAll('a, script')).toHaveLength(0);
  });

  it('enables Open/Reveal only for completed rows and forwards the entry id', () => {
    const callbacks = renderSheet([DOWNLOADING, COMPLETED, FAILED]);
    const openCompleted = q('[data-browser-dl-open="dl_default"]') as HTMLButtonElement;
    const revealCompleted = q('[data-browser-dl-reveal="dl_default"]') as HTMLButtonElement;
    expect(openCompleted.disabled).toBe(false);
    expect(revealCompleted.disabled).toBe(false);
    expect(openCompleted.getAttribute('aria-label')).toBe('Open report.pdf');
    expect(revealCompleted.getAttribute('aria-label')).toBe(
      'Reveal report.pdf in the file manager',
    );
    expect(openCompleted.textContent).toContain('Open');
    expect(revealCompleted.textContent).toContain('Reveal');

    for (const id of ['dl_downloading', 'dl_failed']) {
      const openButton = q(`[data-browser-dl-open="${id}"]`) as HTMLButtonElement;
      const revealButton = q(`[data-browser-dl-reveal="${id}"]`) as HTMLButtonElement;
      expect(openButton.disabled).toBe(true);
      expect(revealButton.disabled).toBe(true);
      expect(openButton.getAttribute('title')).toContain(
        id === 'dl_downloading' ? 'Wait for the download' : 'failed',
      );
      click(openButton);
      click(revealButton);
    }
    expect(callbacks.onOpen).not.toHaveBeenCalled();
    expect(callbacks.onReveal).not.toHaveBeenCalled();

    click(openCompleted);
    click(revealCompleted);
    expect(callbacks.onOpen).toHaveBeenCalledTimes(1);
    expect(callbacks.onOpen).toHaveBeenCalledWith('dl_default');
    expect(callbacks.onReveal).toHaveBeenCalledTimes(1);
    expect(callbacks.onReveal).toHaveBeenCalledWith('dl_default');
  });

  it('shows per-row busy state and disables both actions while an Open/Reveal is in flight', () => {
    const callbacks = renderSheet([COMPLETED, makeEntry({ id: 'dl_second', filename: 'second.pdf' })], {
      actionBusy: { id: 'dl_default', action: 'open' },
    });
    const opening = q('[data-browser-dl-open="dl_default"]') as HTMLButtonElement;
    expect(opening.disabled).toBe(true);
    expect(opening.textContent).toContain('Opening…');
    expect(opening.getAttribute('aria-busy')).toBeNull();
    expect(q('[data-browser-dl-row="dl_default"]')?.getAttribute('aria-busy')).toBe('true');
    // Any row-level action disables the other row's actions too (no overlap).
    const other = q('[data-browser-dl-open="dl_second"]') as HTMLButtonElement;
    expect(other.disabled).toBe(true);
    click(opening);
    click(other);
    expect(callbacks.onOpen).not.toHaveBeenCalled();

    // Reveal busy state mirrors it.
    act(() => {
      root.render(
        createElement(BrowserDownloads, {
          entries: [COMPLETED],
          loading: false,
          clearing: false,
          error: '',
          notice: '',
          actionBusy: { id: 'dl_default', action: 'reveal' },
          ...callbacks,
        }),
      );
    });
    const revealing = q('[data-browser-dl-reveal="dl_default"]') as HTMLButtonElement;
    expect(revealing.disabled).toBe(true);
    expect(revealing.textContent).toContain('Revealing…');
  });

  it('disables Clear history unless something is finished and shows clearing busy state', () => {
    const callbacks = renderSheet([DOWNLOADING]);
    const onlyActive = q('[data-browser-dl-clear]') as HTMLButtonElement;
    expect(onlyActive.disabled).toBe(true);
    expect(onlyActive.getAttribute('title')).toContain('in-flight');
    expect(onlyActive.getAttribute('aria-label')).toBe('Clear history');
    click(onlyActive);
    expect(callbacks.onClear).not.toHaveBeenCalled();

    act(() => {
      root.render(
        createElement(BrowserDownloads, {
          entries: [DOWNLOADING, COMPLETED, FAILED],
          loading: false,
          clearing: false,
          error: '',
          notice: '',
          actionBusy: null,
          ...callbacks,
        }),
      );
    });
    const enabled = q('[data-browser-dl-clear]') as HTMLButtonElement;
    expect(enabled.disabled).toBe(false);
    expect(enabled.textContent).toContain('Clear history');
    expect(enabled.getAttribute('title')).toContain('Files stay in Downloads/TruongCode');
    click(enabled);
    expect(callbacks.onClear).toHaveBeenCalledTimes(1);

    act(() => {
      root.render(
        createElement(BrowserDownloads, {
          entries: [DOWNLOADING, COMPLETED, FAILED],
          loading: false,
          clearing: true,
          error: '',
          notice: '',
          actionBusy: null,
          ...callbacks,
        }),
      );
    });
    const clearing = q('[data-browser-dl-clear]') as HTMLButtonElement;
    expect(clearing.disabled).toBe(true);
    expect(clearing.textContent).toContain('Clearing…');
    expect(clearing.getAttribute('aria-busy')).toBe('true');
    expect(q('[data-browser-downloads]')?.getAttribute('aria-busy')).toBe('true');
    click(clearing);
    expect(callbacks.onClear).toHaveBeenCalledTimes(1);
  });

  it('renders empty and loading states, and an error alert with Retry', () => {
    const callbacks = renderSheet([]);
    expect(q('[data-browser-dl-empty]')?.textContent).toContain('No downloads yet.');
    expect(q('[data-browser-dl-empty]')?.textContent).toContain('Downloads/TruongCode');
    expect(q('[data-browser-dl-list]')).toBeNull();
    expect(q('[data-browser-dl-clear]')?.hasAttribute('disabled')).toBe(true);
    expect(q('[data-browser-dl-summary]')?.textContent).toBe('0 downloads');
    // Close button calls onClose.
    click(q('[data-browser-dl-close]') as HTMLElement);
    expect(callbacks.onClose).toHaveBeenCalledTimes(1);

    act(() => {
      root.render(
        createElement(BrowserDownloads, {
          entries: [],
          loading: true,
          clearing: false,
          error: '',
          notice: '',
          actionBusy: null,
          ...callbacks,
        }),
      );
    });
    expect(q('[data-browser-dl-loading]')?.textContent).toContain('Loading downloads…');
    expect(q('[data-browser-dl-empty]')).toBeNull();

    act(() => {
      root.render(
        createElement(BrowserDownloads, {
          entries: [COMPLETED],
          loading: false,
          clearing: false,
          error: 'Could not read downloads: host unavailable',
          notice: '',
          actionBusy: null,
          ...callbacks,
        }),
      );
    });
    const alert = q('[data-browser-dl-error]');
    expect(alert?.getAttribute('role')).toBe('alert');
    expect(alert?.textContent).toContain('Could not read downloads: host unavailable');
    // Rows stay visible while the error banner is shown (partial-failure UX).
    expect(qa('[data-browser-dl-row]')).toHaveLength(1);
    click(q('[data-browser-dl-retry]') as HTMLElement);
    expect(callbacks.onRefresh).toHaveBeenCalledTimes(1);
    click(q('[data-browser-dl-refresh]') as HTMLElement);
    expect(callbacks.onRefresh).toHaveBeenCalledTimes(2);
  });

  it('renders info/error notices with the right role and never closes on them', () => {
    const callbacks = renderSheet([COMPLETED], {
      notice: 'Download history cleared. Files stay in Downloads/TruongCode.',
    });
    const info = q('[data-browser-dl-notice]');
    expect(info?.getAttribute('role')).toBe('status');
    expect(info?.textContent).toContain('Files stay in Downloads/TruongCode');
    expect(info?.classList.contains('is-error')).toBe(false);

    act(() => {
      root.render(
        createElement(BrowserDownloads, {
          entries: [COMPLETED],
          loading: false,
          clearing: false,
          error: '',
          notice: 'Could not open the download: The downloaded file is no longer there.',
          noticeError: true,
          actionBusy: null,
          ...callbacks,
        }),
      );
    });
    const error = q('[data-browser-dl-notice]');
    expect(error?.getAttribute('role')).toBe('alert');
    expect(error?.classList.contains('is-error')).toBe(true);
    expect(error?.textContent).toContain('Could not open the download');
    expect(q('[data-browser-dl-error]')).toBeNull();
  });
});

// ---------------------------------------------------------------------------
// Suite B — real <BrowserPanel> with mocked Tauri contract
// ---------------------------------------------------------------------------

const TAB_ONE = 'tab_one';
const TAB_TWO = 'tab_two';

function stateFor(tabId: string, url: string, title: string): BrowserState {
  return {
    page_open: true,
    url,
    title,
    loading: false,
    can_go_back: false,
    can_go_forward: false,
    error: null,
    zoom: 1,
    tabs: [
      {
        id: tabId,
        title,
        url,
        loading: false,
        page_open: true,
        active: true,
        zoom: 1,
      },
    ],
    active_tab_id: tabId,
  };
}

const STATE_ONE = stateFor(TAB_ONE, 'http://127.0.0.1:4188/downloads.html', 'Downloads fixture');

let lastStateHandler: ((state: BrowserState) => void) | null = null;
let downloadEventHandler: ((entry: BrowserDownload) => void) | null = null;

async function renderPanel(
  state: BrowserState = STATE_ONE,
  options: { configure?: () => void; open?: boolean; active?: boolean; quoteScope?: string;
    onQuote?: (draft: import('../lib/messageQuotes').QuoteDraft) => boolean } = {},
): Promise<{ closed: () => number }> {
  vi.mocked(getBrowserState).mockResolvedValue(state);
  vi.mocked(listenBrowserState).mockImplementation(async (handler) => {
    lastStateHandler = handler;
    return () => undefined;
  });
  vi.mocked(listenBrowserShowPanel).mockResolvedValue(() => undefined);
  vi.mocked(listenBrowserDownload).mockImplementation(async (handler) => {
    downloadEventHandler = handler;
    return () => undefined;
  });
  vi.mocked(setBrowserBounds).mockResolvedValue(state);
  vi.mocked(openBrowserTab).mockResolvedValue(stateFor('tab_auto', 'about:blank', 'New tab'));
  vi.mocked(readBrowserDownloads).mockResolvedValue(snapshot([DOWNLOADING, COMPLETED, FAILED]));
  vi.mocked(clearBrowserDownloads).mockResolvedValue(snapshot([DOWNLOADING]));
  vi.mocked(openBrowserDownload).mockResolvedValue(undefined);
  vi.mocked(revealBrowserDownload).mockResolvedValue(undefined);
  vi.mocked(readBrowserSelection).mockResolvedValue({ text: '', url: '', title: '' });
  vi.mocked(clearBrowserSelection).mockResolvedValue(undefined);
  vi.mocked(readBrowserConsole).mockResolvedValue({
    kind: 'console',
    tabId: TAB_ONE,
    url: STATE_ONE.url,
    title: STATE_ONE.title,
    instrumented: true,
    total: 0,
    matched: 0,
    returned: 0,
    errors: 0,
    dropped: 0,
    truncated: false,
    entries: [],
  });
  vi.mocked(readBrowserNetwork).mockResolvedValue({
    kind: 'network',
    tabId: TAB_ONE,
    url: STATE_ONE.url,
    title: STATE_ONE.title,
    instrumented: true,
    total: 0,
    matched: 0,
    returned: 0,
    errors: 0,
    dropped: 0,
    truncated: false,
    entries: [],
  });
  options.configure?.();
  let closed = 0;
  act(() => {
    root.render(
      createElement(BrowserPanel, {
        open: options.open ?? true,
        active: options.active ?? true,
        quoteScope: options.quoteScope,
        onQuote: options.onQuote,
        onClose: () => {
          closed += 1;
        },
      }),
    );
  });
  await settle(10);
  return { closed: () => closed };
}

function toggle(): HTMLButtonElement {
  const node = container.querySelector<HTMLButtonElement>('[data-browser-downloads-toggle]');
  if (node === null) throw new Error('Missing downloads toggle');
  return node;
}

function sheet(): HTMLElement | null {
  return q('[data-browser-downloads]');
}

async function emitDownload(entry: BrowserDownload): Promise<void> {
  if (downloadEventHandler === null) throw new Error('No browser-download handler registered');
  await act(async () => {
    downloadEventHandler?.(entry);
  });
  await settle(4);
}

describe('Browser downloads by active tab', () => {
  const second = stateFor(TAB_TWO, STATE_ONE.url, STATE_ONE.title);
  const all = () => q('[data-browser-dl-all]') as HTMLButtonElement;
  const current = () => q('[data-browser-dl-tab-only]') as HTMLButtonElement;
  const clear = () => q('[data-browser-dl-clear]') as HTMLButtonElement | null;
  const shown = () => qa('[data-browser-dl-row]').map((el) => el.dataset.browserDlRow);
  const history = snapshot([
    makeEntry({ id: 'dl_first' }),
    makeEntry({ id: 'dl_second', tab_id: TAB_TWO }),
    makeEntry({ id: 'dl_retired', tab_id: 'closed' }),
    makeEntry({ id: 'dl_unknown', tab_id: null }),
  ]);
  async function start() {
    await renderPanel(STATE_ONE, {
      configure: () => vi.mocked(readBrowserDownloads).mockResolvedValue(history),
    });
    click(toggle());
    await settle();
  }
  const switchTab = (state: BrowserState) => act(() => { lastStateHandler?.(state); });

  it('filters by ID with identical captions, follows the active tab and keeps the global badge', async () => {
    await start();
    expect(all().getAttribute('aria-pressed')).toBe('true');
    expect(shown()).toEqual(['dl_first', 'dl_second', 'dl_retired', 'dl_unknown']);
    expect(clear()?.textContent).toContain('Clear all history');
    expect(clear()?.title).toContain('all tabs');
    click(current());
    expect(shown()).toEqual(['dl_first']);
    expect(clear()).toBeNull();
    expect(current().textContent).toContain('1');
    await emitDownload(makeFailed({ id: 'dl_late', tab_id: TAB_TWO }));
    expect(shown()).toEqual(['dl_first']);
    expect(all().textContent).toContain('5');
    expect(q('[data-browser-dl-summary]')?.textContent).toBe('1 completed');
    expect(toggle().getAttribute('aria-label')).toContain('1 failed');
    switchTab(second);
    expect(shown()).toEqual(['dl_late', 'dl_second']);
    expect(q('[data-browser-dl-summary]')?.textContent).toBe('1 completed · 1 failed');
    switchTab(stateFor('replacement', STATE_ONE.url, STATE_ONE.title));
    expect(shown()).toEqual([]);
    expect(q('[data-browser-dl-empty]')?.textContent).toContain('No downloads from this tab.');
    click(all());
    expect(shown()).toHaveLength(5);
    expect(clearBrowserDownloads).not.toHaveBeenCalled();
    expect(openBrowserDownload).not.toHaveBeenCalled();
    expect(revealBrowserDownload).not.toHaveBeenCalled();
  });

  it('never broadens a missing or ambiguous owner, and defers blank-tab creation until dismissal', async () => {
    await start();
    click(current());
    for (const state of [
      { ...STATE_ONE, active_tab_id: TAB_TWO },
      { ...STATE_ONE, tabs: [...STATE_ONE.tabs, ...second.tabs] },
      { ...STATE_ONE, tabs: [...STATE_ONE.tabs, { ...STATE_ONE.tabs[0], active: false }] },
      { ...STATE_ONE, tabs: [], active_tab_id: null, page_open: false, url: '' },
    ]) {
      switchTab(state);
      expect(current().disabled).toBe(true);
      expect(current().getAttribute('aria-pressed')).toBe('true');
      expect(shown()).toEqual([]);
      expect(q('[data-browser-dl-empty]')?.textContent).toContain('No active browser tab.');
      expect(clear()).toBeNull();
    }
    expect(openBrowserTab).not.toHaveBeenCalled();
    click(q('[data-browser-dl-close]')!);
    await settle();
    expect(openBrowserTab).toHaveBeenCalledTimes(1);
    expect(document.activeElement).toBe(toggle());
    click(toggle());
    await settle();
    expect(all().getAttribute('aria-pressed')).toBe('true');
    expect(shown()).toHaveLength(4);
  });

  it('keeps global clear mutually exclusive with the filter and rejects stale row activation', async () => {
    await start();
    const stale = clear()!;
    act(() => { current().click(); stale.click(); });
    expect(clearBrowserDownloads).not.toHaveBeenCalled();
    const reveal = q('[data-browser-dl-reveal]')!;
    act(() => { lastStateHandler?.(second); reveal.click(); });
    expect(revealBrowserDownload).not.toHaveBeenCalled();
    expect(shown()).toEqual(['dl_second']);
    let reject!: (error: Error) => void;
    vi.mocked(revealBrowserDownload).mockReturnValueOnce(new Promise((_resolve, fail) => { reject = fail; }));
    click(q('[data-browser-dl-reveal]')!);
    expect(revealBrowserDownload).toHaveBeenCalledExactlyOnceWith('dl_second');
    expect(all().disabled).toBe(true);
    switchTab(STATE_ONE);
    expect((q('[data-browser-dl-open]') as HTMLButtonElement).disabled).toBe(true);
    await act(async () => reject(new Error('old tab')));
    expect(q('[data-browser-dl-notice]')).toBeNull();
    click(all());
    let finish!: (value: BrowserDownloadsSnapshot) => void;
    vi.mocked(clearBrowserDownloads).mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
    click(clear()!);
    expect(current().disabled).toBe(true);
    click(current());
    await act(async () => finish(snapshot([])));
    expect(clearBrowserDownloads).toHaveBeenCalledTimes(1);
    expect(all().getAttribute('aria-pressed')).toBe('true');
    expect(shown()).toEqual([]);
  });
});

describe('Browser download platform affordances and event races', () => {
  it.each(['Win32', 'MacIntel'])('mirrors native file actions on %s and ignores repeat activations', (platform) => {
    const spy = vi.spyOn(navigator, 'platform', 'get').mockReturnValue(platform);
    const windows = platform === 'Win32';
    try {
      const archive = makeEntry({ filename: 'archive.zip', open_allowed: !windows, requested_sequence: 1, sequence: 2 });
      const legacy = makeEntry({ id: 'dl_legacy', open_allowed: undefined });
      const invalid = makeEntry({ id: 'dl_bad', open_allowed: 'true' as unknown as boolean });
      const callbacks = renderSheet([archive, legacy, invalid]);
      const open = q('[data-browser-dl-open="dl_default"]') as HTMLButtonElement;
      const reveal = q('[data-browser-dl-reveal="dl_default"]') as HTMLButtonElement;
      expect(reveal.disabled).toBe(false);
      expect(reveal.getAttribute('aria-label')).toContain(windows ? 'File Explorer' : 'Finder');
      expect(open.disabled).toBe(windows);
      const foot = q('[data-browser-dl-foot]')?.textContent ?? '';
      expect(foot).toContain('untrusted');
      expect(foot).not.toContain('owner-only');
      if (windows) {
        expect(foot).not.toMatch(/Finder|~\//);
        expect(q('[data-browser-dl-clear]')?.title).not.toContain('Downloads/');
        const reason = q('[data-browser-dl-row="dl_default"] [data-browser-dl-policy]')!;
        expect(reason.textContent).toContain('File Explorer');
        expect(open.getAttribute('aria-describedby')).toBe(reason.id);
      }
      for (const id of ['dl_legacy', 'dl_bad']) {
        const button = q(`[data-browser-dl-open="${id}"]`) as HTMLButtonElement;
        expect(button.disabled).toBe(true);
        expect(button.title).toContain('Reveal');
        click(button);
        expect((q(`[data-browser-dl-reveal="${id}"]`) as HTMLButtonElement).disabled).toBe(false);
      }
      click(open);
      click(reveal);
      act(() => {
        for (const button of [open, reveal]) {
          button.dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 2 }));
        }
      });
      const repeat = new KeyboardEvent('keydown', { key: 'Enter', repeat: true, bubbles: true, cancelable: true });
      act(() => { reveal.dispatchEvent(repeat); });
      expect(repeat.defaultPrevented).toBe(true);
      expect(callbacks.onOpen).toHaveBeenCalledTimes(windows ? 0 : 1);
      expect(callbacks.onReveal).toHaveBeenCalledExactlyOnceWith('dl_default');
    } finally {
      spy.mockRestore();
    }
  });

  it('keeps the clear barrier while another request arrives and ignores stale badges and notices', async () => {
    const old = makeEntry({ requested_sequence: 1, sequence: 2 });
    const host = { ...snapshot([old]), sequence: 2 };
    await renderPanel(STATE_ONE, { configure: () => vi.mocked(readBrowserDownloads).mockResolvedValue(host) });
    click(toggle());
    await settle();
    let release!: (value: BrowserDownloadsSnapshot) => void;
    vi.mocked(clearBrowserDownloads).mockReturnValueOnce(new Promise((resolve) => { release = resolve; }));
    click(q('[data-browser-dl-clear]')!);
    click(q('[data-browser-dl-open]')!);
    click(q('[data-browser-dl-reveal]')!);
    expect(openBrowserDownload).not.toHaveBeenCalled();
    expect(revealBrowserDownload).not.toHaveBeenCalled();
    await emitDownload(makeDownloading({ sequence: 4, requested_sequence: 4 }));
    await act(async () => release({ ...snapshot([]), sequence: 3 }));
    expect(qa('[data-browser-dl-row]').map((row) => row.dataset.browserDlRow)).toEqual(['dl_downloading']);
    click(toggle());
    await emitDownload(old);
    await emitDownload(makeDownloading({ id: old.id, requested_sequence: 1, sequence: 1 }));
    expect(toggle().getAttribute('aria-label')).toBe('Downloads, 1 in progress');
    expect(q('[data-browser-downloads-notice]')).toBeNull();
    click(toggle());
    await settle();
    expect(qa('[data-browser-dl-row]').map((row) => row.dataset.browserDlRow)).toEqual(['dl_downloading']);
  });

  it('does not regress a completion on delayed request or surface a late launch error on reopen', async () => {
    await renderPanel(STATE_ONE, { configure: () =>
      vi.mocked(readBrowserDownloads).mockResolvedValue({ ...snapshot([]), sequence: 0 }) });
    const completed = makeEntry({ sequence: 2, requested_sequence: 1 });
    await emitDownload(completed);
    await emitDownload(makeDownloading({ id: completed.id, requested_sequence: 1, sequence: 1 }));
    expect(toggle().getAttribute('aria-label')).toBe('Downloads, 1 completed');
    click(toggle());
    await settle();
    let reject!: (reason: Error) => void;
    vi.mocked(openBrowserDownload).mockReturnValueOnce(new Promise((_resolve, fail) => { reject = fail; }));
    const open = q('[data-browser-dl-open]')!;
    act(() => { open.click(); open.click(); });
    expect(openBrowserDownload).toHaveBeenCalledExactlyOnceWith(completed.id);
    expect(q('[data-browser-dl-clear]')?.hasAttribute('disabled')).toBe(true);
    click(toggle());
    click(toggle());
    await act(async () => reject(new Error('Previous attempt')));
    expect(q('[data-browser-dl-notice]')).toBeNull();
    expect(q('[data-browser-dl-open]')?.hasAttribute('disabled')).toBe(false);
  });
});

describe('T95 BrowserPanel — downloads toggle, badges and live list', () => {
  it('loads manager-level history on mount and shows live active/failed badges before opening', async () => {
    await renderPanel();
    expect(readBrowserDownloads).toHaveBeenCalled();
    expect(toggle().disabled).toBe(false);
    expect(toggle().getAttribute('aria-expanded')).toBe('false');
    expect(toggle().getAttribute('aria-controls')).toBe('browser-downloads');
    expect(toggle().getAttribute('aria-label')).toBe(
      'Downloads, 1 in progress, 1 completed, 1 failed',
    );
    expect(q('[data-browser-downloads-badge]')?.textContent).toBe('1');
    expect(q('[data-browser-downloads-failed-badge]')?.textContent).toBe('1');
    expect(sheet()).toBeNull();
    expect(q('[data-browser-downloads-notice]')).toBeNull();
  });

  it('keeps the toggle usable with no page loaded and reads manager history on open', async () => {
    await renderPanel(
      {
        page_open: false,
        url: '',
        title: '',
        loading: false,
        can_go_back: false,
        can_go_forward: false,
        error: null,
        zoom: 1,
        tabs: [],
        active_tab_id: null,
      },
      { configure: () => vi.mocked(readBrowserDownloads).mockResolvedValue(snapshot([])) },
    );
    expect(toggle().disabled).toBe(false);
    expect(toggle().getAttribute('aria-label')).toBe('Downloads');
    vi.mocked(readBrowserDownloads).mockClear();
    click(toggle());
    await settle(10);
    expect(readBrowserDownloads).toHaveBeenCalled();
    expect(sheet()).not.toBeNull();
    expect(q('[data-browser-dl-empty]')?.textContent).toContain('No downloads yet.');
  });

  it('opens a sheet docked after the page content and renders newest-first rows', async () => {
    await renderPanel();
    vi.mocked(readBrowserDownloads).mockClear();
    click(toggle());
    await settle(10);
    expect(toggle().getAttribute('aria-expanded')).toBe('true');
    expect(toggle().getAttribute('aria-pressed')).toBe('true');
    expect(toggle().classList.contains('is-active')).toBe(true);
    expect(readBrowserDownloads).toHaveBeenCalled();
    const downloadsSheet = sheet();
    const content = q('[data-browser-content]');
    expect(downloadsSheet).not.toBeNull();
    expect(content).not.toBeNull();
    // Structural non-overlap: the sheet follows the content element whose rect
    // drives the native page frame, so the webview shrinks above it.
    expect(content?.nextElementSibling).toBe(downloadsSheet);
    expect(downloadsSheet?.parentElement).toBe(content?.parentElement);
    expect(qa('[data-browser-dl-row]').map((row) => row.getAttribute('data-browser-dl-row'))).toEqual(
      ['dl_downloading', 'dl_default', 'dl_failed'],
    );
    expect(q('[data-browser-dl-summary]')?.textContent).toBe(
      '1 downloading · 1 completed · 1 failed',
    );
  });

  it('keeps Diagnostics and Downloads mutually exclusive and closes the sheet before the panel on Escape', async () => {
    const { closed } = await renderPanel();
    const panel = q('[data-browser-panel]') as HTMLElement;

    click(toggle());
    await settle(10);
    expect(sheet()).not.toBeNull();

    // Opening Diagnostics closes Downloads (one docked sheet at a time).
    click(q('[data-browser-diagnostics-toggle]') as HTMLElement);
    await settle(10);
    expect(sheet()).toBeNull();
    expect(q('[data-browser-diagnostics]')).not.toBeNull();
    expect(toggle().getAttribute('aria-expanded')).toBe('false');

    // Opening Downloads closes Diagnostics again.
    click(toggle());
    await settle(10);
    expect(q('[data-browser-diagnostics]')).toBeNull();
    expect(sheet()).not.toBeNull();

    // First Escape closes the sheet only; focus returns to the toggle.
    press(panel, 'Escape');
    await settle(6);
    expect(sheet()).toBeNull();
    expect(q('[data-browser-diagnostics]')).toBeNull();
    expect(closed()).toBe(0);
    expect(document.activeElement).toBe(toggle());

    // Second Escape closes the Browser panel.
    press(panel, 'Escape');
    await settle(4);
    expect(closed()).toBe(1);
  });

  it('updates the badge and rows live from browser-download events and shows inline notices while closed', async () => {
    // A tiny in-memory "host" so a read on open returns the same state the
    // events produced (a real backend would).
    let host: BrowserDownload[] = [];
    const emit = async (entry: BrowserDownload) => {
      host = [entry, ...host.filter((item) => item.id !== entry.id)];
      await emitDownload(entry);
    };
    await renderPanel(
      STATE_ONE,
      {
        configure: () =>
          vi.mocked(readBrowserDownloads).mockImplementation(async () => snapshot(host)),
      },
    );
    expect(q('[data-browser-downloads-badge]')).toBeNull();

    // While the sheet is closed, a completed event surfaces as an inline notice
    // and updates the badge/aria label.
    await emit(COMPLETED);
    expect(q('[data-browser-downloads-notice]')?.textContent).toContain('Downloaded report.pdf');
    expect(q('[data-browser-downloads-notice]')?.getAttribute('role')).toBe('status');
    expect(toggle().getAttribute('aria-label')).toBe('Downloads, 1 completed');
    expect(q('[data-browser-downloads-badge]')).toBeNull();

    // A failed event shows an alert notice and the failed badge (count).
    await emit(FAILED);
    expect(q('[data-browser-downloads-notice]')?.textContent).toContain(
      'Download failed: broken.bin',
    );
    expect(q('[data-browser-downloads-notice]')?.getAttribute('role')).toBe('alert');
    expect(q('[data-browser-downloads-failed-badge]')?.textContent).toBe('1');
    expect(toggle().getAttribute('aria-label')).toBe('Downloads, 1 completed, 1 failed');

    // Open the sheet; live events now update the list in place (no notice spam).
    click(toggle());
    await settle(10);
    expect(qa('[data-browser-dl-row]').map((row) => row.getAttribute('data-browser-dl-row'))).toEqual(
      ['dl_failed', 'dl_default'],
    );
    await emit(DOWNLOADING);
    expect(q('[data-browser-downloads-badge]')?.textContent).toBe('1');
    expect(q('[data-browser-dl-row="dl_downloading"]')?.getAttribute('data-browser-dl-status')).toBe(
      'downloading',
    );
    expect(q('[data-browser-dl-row="dl_downloading"] [data-browser-dl-open]')?.hasAttribute('disabled')).toBe(
      true,
    );
    expect(sheet()?.querySelector('[data-browser-dl-notice]')).toBeNull();

    // Finishing the same entry updates that row in place (no duplicate).
    const finished = makeDownloading({ status: 'completed' as BrowserDownloadStatus, size_bytes: 4096, finished_at: NOW });
    await emit(finished);
    expect(qa('[data-browser-dl-row]')).toHaveLength(3);
    const row = q('[data-browser-dl-row="dl_downloading"]');
    expect(row?.getAttribute('data-browser-dl-status')).toBe('completed');
    expect(row?.querySelector('[data-browser-dl-status-pill]')?.textContent).toContain('Completed');
    expect(row?.querySelector('[data-browser-dl-size]')?.textContent).toBe('4.0 KB');
    expect(row?.querySelector('[data-browser-dl-open]')?.hasAttribute('disabled')).toBe(false);
    expect(q('[data-browser-downloads-badge]')).toBeNull();
    // Opening the sheet cleared the earlier inline notice.
    expect(q('[data-browser-downloads-notice]')).toBeNull();
  });

  it('keeps manager-level downloads across browser tab switches', async () => {
    await renderPanel();
    click(toggle());
    await settle(10);
    expect(qa('[data-browser-dl-row]')).toHaveLength(3);
    // A browser-state event with another active tab (URL/title/tab change).
    const nextState = stateFor(TAB_TWO, 'http://127.0.0.1:4188/other.html', 'Other page');
    await act(async () => {
      lastStateHandler?.(nextState);
    });
    await settle(8);
    // The downloads list is manager-level: the same three rows remain.
    expect(qa('[data-browser-dl-row]')).toHaveLength(3);
    expect(q('[data-browser-dl-row="dl_default"]')).not.toBeNull();
    // The requesting tab label stays stored on the entry.
    expect(q('[data-browser-dl-row="dl_default"] [data-browser-dl-tab]')?.textContent).toBe('Tab 1');
  });
});

describe('T95 BrowserPanel — Open, Reveal and Clear history wiring', () => {
  it('calls the id-only Open/Reveal commands with per-row busy state and clean error notices', async () => {
    await renderPanel();
    click(toggle());
    await settle(10);

    // Disabled actions never invoke a command.
    click(q('[data-browser-dl-open="dl_downloading"]') as HTMLElement);
    click(q('[data-browser-dl-reveal="dl_failed"]') as HTMLElement);
    expect(openBrowserDownload).not.toHaveBeenCalled();
    expect(revealBrowserDownload).not.toHaveBeenCalled();

    // Open: pending promise keeps the row busy until it resolves.
    let resolveOpen: () => void = () => undefined;
    vi.mocked(openBrowserDownload).mockImplementationOnce(
      () =>
        new Promise<void>((resolve) => {
          resolveOpen = resolve;
        }),
    );
    click(q('[data-browser-dl-open="dl_default"]') as HTMLElement);
    await settle(4);
    expect(openBrowserDownload).toHaveBeenCalledTimes(1);
    expect(openBrowserDownload).toHaveBeenCalledWith('dl_default');
    const opening = q('[data-browser-dl-open="dl_default"]') as HTMLButtonElement;
    expect(opening.disabled).toBe(true);
    expect(opening.textContent).toContain('Opening…');
    // The other row's actions are disabled while a row action is in flight.
    expect(
      (q('[data-browser-dl-open="dl_downloading"]') as HTMLButtonElement).disabled,
    ).toBe(true);
    await act(async () => {
      resolveOpen();
    });
    await settle(6);
    expect(opening.disabled).toBe(false);
    expect(opening.textContent).toContain('Open');

    // Reveal works the same way.
    click(q('[data-browser-dl-reveal="dl_default"]') as HTMLElement);
    await settle(6);
    expect(revealBrowserDownload).toHaveBeenCalledTimes(1);
    expect(revealBrowserDownload).toHaveBeenCalledWith('dl_default');

    // A stale/removed file error is shown as an alert inside the open sheet.
    vi.mocked(openBrowserDownload).mockRejectedValueOnce(
      new Error('The downloaded file is no longer there.'),
    );
    click(q('[data-browser-dl-open="dl_default"]') as HTMLElement);
    await settle(8);
    const notice = q('[data-browser-dl-notice]');
    expect(notice?.getAttribute('role')).toBe('alert');
    expect(notice?.classList.contains('is-error')).toBe(true);
    expect(notice?.textContent).toBe(
      'Could not open the download: The downloaded file is no longer there.',
    );
    // The row is usable again after the failure.
    expect(
      (q('[data-browser-dl-open="dl_default"]') as HTMLButtonElement).disabled,
    ).toBe(false);
    expect(sheet()).not.toBeNull();
  });

  it('reports a selection the file manager could not confirm without opening the download or retrying', async () => {
    await renderPanel();
    click(toggle());
    await settle(10);
    vi.mocked(revealBrowserDownload).mockResolvedValueOnce('selection_unconfirmed');
    click(q('[data-browser-dl-reveal="dl_default"]') as HTMLElement);
    await settle(8);
    const notice = q('[data-browser-dl-notice]');
    expect(notice?.textContent).toContain('without highlighting');
    expect(notice?.getAttribute('role')).toBe('status');
    expect(notice?.classList.contains('is-error')).toBe(false);
    expect(openBrowserDownload).not.toHaveBeenCalled();
    expect(revealBrowserDownload).toHaveBeenCalledExactlyOnceWith('dl_default');
    expect((q('[data-browser-dl-reveal="dl_default"]') as HTMLButtonElement).disabled).toBe(false);
  });

  it('clears finished history with busy state, keeps files announced, and surfaces errors with Retry', async () => {
    await renderPanel();
    click(toggle());
    await settle(10);
    expect(qa('[data-browser-dl-row]')).toHaveLength(3);

    let resolveClear: (value: BrowserDownloadsSnapshot) => void = () => undefined;
    vi.mocked(clearBrowserDownloads).mockImplementationOnce(
      () =>
        new Promise<BrowserDownloadsSnapshot>((resolve) => {
          resolveClear = resolve;
        }),
    );
    click(q('[data-browser-dl-clear]') as HTMLElement);
    await settle(4);
    expect(clearBrowserDownloads).toHaveBeenCalledTimes(1);
    const clearing = q('[data-browser-dl-clear]') as HTMLButtonElement;
    expect(clearing.disabled).toBe(true);
    expect(clearing.textContent).toContain('Clearing…');
    await act(async () => {
      resolveClear(snapshot([DOWNLOADING]));
    });
    await settle(8);
    expect(qa('[data-browser-dl-row]').map((row) => row.getAttribute('data-browser-dl-row'))).toEqual([
      'dl_downloading',
    ]);
    const notice = q('[data-browser-dl-notice]');
    expect(notice?.getAttribute('role')).toBe('status');
    expect(notice?.textContent).toContain('Download history cleared.');
    expect(notice?.textContent).toContain('Files stay in Downloads/TruongCode.');
    // Only an in-flight entry remains: there is nothing finished to clear.
    expect((q('[data-browser-dl-clear]') as HTMLButtonElement).disabled).toBe(true);

    // Error path: close and re-open with finished rows, then fail the clear.
    vi.mocked(readBrowserDownloads).mockResolvedValue(snapshot([COMPLETED, FAILED]));
    click(q('[data-browser-dl-close]') as HTMLElement);
    await settle(4);
    click(toggle());
    await settle(10);
    expect(qa('[data-browser-dl-row]')).toHaveLength(2);
    vi.mocked(clearBrowserDownloads).mockRejectedValueOnce(new Error('host is busy'));
    click(q('[data-browser-dl-clear]') as HTMLElement);
    await settle(8);
    const errorBanner = q('[data-browser-dl-error]');
    expect(errorBanner?.getAttribute('role')).toBe('alert');
    expect(errorBanner?.textContent).toContain(
      'Could not clear download history: host is busy',
    );
    // Rows are kept; Retry re-reads and clears the error.
    expect(qa('[data-browser-dl-row]')).toHaveLength(2);
    vi.mocked(readBrowserDownloads).mockClear();
    vi.mocked(readBrowserDownloads).mockResolvedValue(snapshot([DOWNLOADING]));
    click(q('[data-browser-dl-retry]') as HTMLElement);
    await settle(10);
    expect(readBrowserDownloads).toHaveBeenCalled();
    expect(q('[data-browser-dl-error]')).toBeNull();
    expect(qa('[data-browser-dl-row]')).toHaveLength(1);
  });

  it('shows a read error alert with Retry and recovers', async () => {
    await renderPanel(
      STATE_ONE,
      {
        configure: () =>
          vi.mocked(readBrowserDownloads).mockRejectedValue(
            new Error('Could not reach the browser host.'),
          ),
      },
    );
    click(toggle());
    await settle(10);
    const alert = q('[data-browser-dl-error]');
    expect(alert?.getAttribute('role')).toBe('alert');
    expect(alert?.textContent).toContain('Could not reach the browser host.');
    // Empty + error: the error banner and the empty state are both visible.
    expect(q('[data-browser-dl-empty]')?.textContent).toContain('No downloads yet.');
    expect(q('[data-browser-dl-retry]')).not.toBeNull();

    vi.mocked(readBrowserDownloads).mockResolvedValue(snapshot([COMPLETED]));
    click(q('[data-browser-dl-retry]') as HTMLElement);
    await settle(10);
    expect(q('[data-browser-dl-error]')).toBeNull();
    expect(qa('[data-browser-dl-row]').map((row) => row.getAttribute('data-browser-dl-row'))).toEqual([
      'dl_default',
    ]);
  });

  it('polls quietly only while the sheet is open and visible', async () => {
    await renderPanel();
    vi.mocked(readBrowserDownloads).mockClear();
    click(toggle());
    await settle(10);
    const atOpen = vi.mocked(readBrowserDownloads).mock.calls.length;
    expect(atOpen).toBeGreaterThanOrEqual(1);

    // One poll tick (1.5 s) while open.
    await act(async () => {
      await new Promise<void>((resolve) => {
        window.setTimeout(resolve, 1650);
      });
    });
    await settle(6);
    const afterPoll = vi.mocked(readBrowserDownloads).mock.calls.length;
    expect(afterPoll).toBeGreaterThan(atOpen);

    // Close the sheet: polling stops, live events still update the badge.
    click(q('[data-browser-dl-close]') as HTMLElement);
    await settle(6);
    const atClose = vi.mocked(readBrowserDownloads).mock.calls.length;
    await act(async () => {
      await new Promise<void>((resolve) => {
        window.setTimeout(resolve, 1650);
      });
    });
    await settle(4);
    expect(vi.mocked(readBrowserDownloads).mock.calls.length).toBe(atClose);
    await emitDownload(makeEntry({ id: 'dl_after_close', filename: 'later.txt' }));
    expect(toggle().getAttribute('aria-label')).toContain('2 completed');
  });

  it('does not show the sheet or poll while the panel is hidden', async () => {
    await renderPanel();
    click(toggle());
    await settle(10);
    expect(sheet()).not.toBeNull();
    vi.mocked(readBrowserDownloads).mockClear();
    // Panel hidden (another workbench view): the sheet content may stay in the
    // DOM but polling stops because `open` is false.
    await act(async () => {
      root.render(
        createElement(BrowserPanel, { open: false, active: false, onClose: () => undefined }),
      );
    });
    await settle(6);
    await act(async () => {
      await new Promise<void>((resolve) => {
        window.setTimeout(resolve, 1650);
      });
    });
    await settle(4);
    expect(vi.mocked(readBrowserDownloads)).not.toHaveBeenCalled();
  });
});

describe('BrowserPanel visibility and in-flight reconciliation', () => {
  let hidden = false;
  beforeEach(() => {
    hidden = false;
    vi.spyOn(document, 'hidden', 'get').mockImplementation(() => hidden);
    vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] });
  });

  async function visibility(hide: boolean) {
    hidden = hide;
    await act(async () => { document.dispatchEvent(new Event('visibilitychange')); });
  }
  const advance = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
  const active = (enabled: boolean) => act(async () => {
    root.render(createElement(BrowserPanel, { open: true, active: enabled, onClose: () => {} }));
  });

  it('defers initial reads while hidden, keeps live events and refreshes a visible badge once per return', async () => {
    hidden = true;
    await renderPanel();
    await emitDownload(DOWNLOADING);
    expect(q('[data-browser-downloads-badge]')?.textContent).toBe('1');
    await advance(9000);
    expect(readBrowserDownloads).not.toHaveBeenCalled();
    await visibility(false);
    await visibility(false);
    await advance(9000);
    expect(readBrowserDownloads).toHaveBeenCalledTimes(1);
    await active(false);
    await visibility(true);
    await visibility(false);
    expect(readBrowserDownloads).toHaveBeenCalledTimes(1);
    await active(true);
    expect(readBrowserDownloads).toHaveBeenCalledTimes(2);
    expect(vi.getTimerCount()).toBe(0);
  });

  it('queues a single read after a slow list, preserves a newer event and stops on unmount', async () => {
    await renderPanel();
    click(toggle());
    await settle();
    let release!: (snapshot: BrowserDownloadsSnapshot) => void;
    let reconcile!: (snapshot: BrowserDownloadsSnapshot) => void;
    vi.mocked(readBrowserDownloads).mockClear()
      .mockReturnValueOnce(new Promise((resolve) => { release = resolve; }))
      .mockReturnValueOnce(new Promise((resolve) => { reconcile = resolve; }));
    await advance(1500);
    expect(readBrowserDownloads).toHaveBeenCalledTimes(1);
    await visibility(true);
    expect(vi.getTimerCount()).toBe(0);
    await advance(9000);
    await visibility(false);
    await advance(4500);
    expect(readBrowserDownloads).toHaveBeenCalledTimes(1);
    await act(async () => release(snapshot([])));
    expect(readBrowserDownloads).toHaveBeenCalledTimes(2);
    expect(qa('[data-browser-dl-row]')).toHaveLength(3);
    await emitDownload(makeEntry({ id: 'newer' }));
    await act(async () => reconcile(snapshot([])));
    expect(q('[data-browser-dl-row="newer"]')).not.toBeNull();
    await act(async () => root.render(null));
    await visibility(true);
    await visibility(false);
    await advance(3000);
    expect(vi.getTimerCount()).toBe(0);
    expect(readBrowserDownloads).toHaveBeenCalledTimes(2);
  });

  it('keeps downloads clear in control of the list until it settles, then reconciles new events once', async () => {
    await renderPanel();
    click(toggle());
    await settle();
    let release!: (snapshot: BrowserDownloadsSnapshot) => void;
    vi.mocked(clearBrowserDownloads).mockReturnValueOnce(new Promise((resolve) => { release = resolve; }));
    vi.mocked(readBrowserDownloads).mockClear().mockResolvedValue(snapshot([DOWNLOADING]));
    click(q('[data-browser-dl-clear]')!);
    await visibility(true);
    await emitDownload(DOWNLOADING);
    await visibility(false);
    await advance(6000);
    expect(readBrowserDownloads).not.toHaveBeenCalled();
    await act(async () => release(snapshot([])));
    expect(readBrowserDownloads).toHaveBeenCalledTimes(1);
    expect(q('[data-browser-dl-row="dl_downloading"]')).not.toBeNull();
  });

  it('waits for both diagnostics streams after an error, rejects a stale page and retries once when visible', async () => {
    await renderPanel({ ...STATE_ONE, sequence: 1, navigation: 1 });
    let release!: () => void;
    vi.mocked(readBrowserConsole).mockRejectedValueOnce(new Error('Old page error'));
    vi.mocked(readBrowserNetwork).mockImplementationOnce(() => new Promise((_, reject) => {
      release = () => reject(new Error('Old network error'));
    }));
    click(q('[data-browser-diagnostics-toggle]')!);
    await settle();
    await advance(3000);
    expect(readBrowserConsole).toHaveBeenCalledTimes(1);
    await visibility(true);
    expect(vi.getTimerCount()).toBe(0);
    const tab = { ...stateFor(TAB_ONE, 'http://127.0.0.1:4188/second', 'Second'), sequence: 3, navigation: 2 };
    act(() => lastStateHandler?.({ ...tab, sequence: 2, loading: true }));
    await visibility(false);
    await advance(4000);
    expect(readBrowserNetwork).toHaveBeenCalledTimes(1);
    act(() => lastStateHandler?.(tab));
    await advance(2000);
    expect(readBrowserNetwork).toHaveBeenCalledTimes(1);
    await act(async () => release());
    expect(readBrowserConsole).toHaveBeenCalledTimes(2);
    expect(readBrowserNetwork).toHaveBeenCalledTimes(2);
    expect(q('[data-browser-diag-error]')).toBeNull();
    await visibility(true);
    await advance(6000);
    expect(readBrowserConsole).toHaveBeenCalledTimes(2);
    vi.mocked(readBrowserConsole).mockRejectedValueOnce(new Error('Current page error'));
    await visibility(false);
    expect(readBrowserConsole).toHaveBeenCalledTimes(3);
    expect(q('[data-browser-diag-error]')?.textContent).toContain('Current page error');
    await advance(1000);
    expect(readBrowserConsole).toHaveBeenCalledTimes(4);
    expect(q('[data-browser-diag-error]')).toBeNull();
    await active(false);
    await advance(5000);
    expect(readBrowserConsole).toHaveBeenCalledTimes(4);
    await active(true);
    expect(readBrowserConsole).toHaveBeenCalledTimes(5);
  });
});

it('keeps the live browser owner if the startup snapshot completes after a tab event', async () => {
  let release!: (snapshot: BrowserState) => void;
  await renderPanel(STATE_ONE, {
    configure: () => vi.mocked(getBrowserState).mockReturnValueOnce(new Promise((resolve) => { release = resolve; })),
  });
  const next = { ...stateFor('tab_live', 'http://127.0.0.1:4188/live', 'Live page'), sequence: 4, navigation: 3 };
  const owner = { tab_id: 'tab_live', sequence: 4, navigation: 3, url: next.url, loading: false, page_open: true };
  act(() => lastStateHandler?.(next));
  await act(async () => release(STATE_ONE));
  click(q('[data-browser-diagnostics-toggle]')!);
  await settle();
  expect(readBrowserConsole).toHaveBeenCalledExactlyOnceWith({ owner, tabId: 'tab_live', limit: 400 });
  expect(readBrowserNetwork).toHaveBeenCalledExactlyOnceWith({ owner, tabId: 'tab_live', limit: 250, includeBodies: true });
});

describe('per-tab responsive viewport', () => {
  const initial = { ...STATE_ONE, navigation: 7, sequence: 10, zoom: 1.25 };
  const phone = { width: 390, height: 844, rendered_width: 310, rendered_height: 560 };
  const sized = { ...initial, sequence: 11, viewport: phone };
  const button = () => q('[data-browser-viewport-toggle]') as HTMLButtonElement;
  const field = (name: 'width' | 'height') => q('[data-browser-viewport-' + name + ']') as HTMLInputElement;
  function type(input: HTMLInputElement, text: string) {
    act(() => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set?.call(input, text);
      input.dispatchEvent(new Event('input', { bubbles: true }));
    });
  }

  it('opts in for exactly the selected page and reports the native size without changing zoom', async () => {
    await renderPanel(initial);
    expect(setBrowserViewport).not.toHaveBeenCalled();
    expect(q('[data-browser-viewport]')).toBeNull();
    expect(button().getAttribute('aria-pressed')).toBe('false');
    vi.mocked(setBrowserViewport).mockResolvedValueOnce(sized);
    click(button());
    await settle();
    expect(setBrowserViewport).toHaveBeenCalledExactlyOnceWith({
      tab_id: TAB_ONE, navigation: 7, sequence: 10, page_open: true, loading: false, url: initial.url,
    }, { width: 390, height: 844 });
    expect(button().getAttribute('aria-expanded')).toBe('true');
    expect(q('[data-browser-viewport-size]')?.textContent).toBe('Shown 310 × 560');
    expect(q('[data-browser-viewport-preset="Phone"]')?.getAttribute('aria-pressed')).toBe('true');
    expect(q('[data-browser-zoom]')?.textContent).toContain('125%');
    vi.mocked(setBrowserViewport).mockResolvedValueOnce({ ...initial, sequence: 12 });
    act(() => field('width').focus());
    press(field('width'), 'Escape');
    await settle();
    expect(setBrowserViewport).toHaveBeenLastCalledWith(expect.objectContaining({ tab_id: TAB_ONE, sequence: 11 }), null);
    expect(document.activeElement).toBe(button());
    expect(q('[data-browser-viewport]')).toBeNull();
    expect(navigateBrowser).not.toHaveBeenCalled();
    expect(focusBrowser).not.toHaveBeenCalled();
  });

  it('keeps edits during geometry changes, validates dimensions and rotates the explicit draft', async () => {
    await renderPanel(sized);
    const width = field('width');
    act(() => width.focus());
    type(width, '4097');
    click(q('[data-browser-viewport-apply]')!);
    expect(width.getAttribute('aria-invalid')).toBe('true');
    expect(document.activeElement).toBe(width);
    expect(setBrowserViewport).not.toHaveBeenCalled();
    press(width, 'Escape', { isComposing: true });
    expect(width.value).toBe('4097');
    press(width, 'Escape');
    expect(width.value).toBe('390');
    type(width, '380');
    type(field('height'), '640');
    act(() => lastStateHandler?.({ ...sized, sequence: 12, viewport: { ...phone, rendered_height: 540 } }));
    expect(width.value).toBe('380');
    expect(field('height').value).toBe('640');
    const rotated = { width: 640, height: 380 };
    vi.mocked(setBrowserViewport).mockResolvedValueOnce({ ...sized, sequence: 13,
      viewport: { ...rotated, rendered_width: 600, rendered_height: 380 } });
    click(q('[data-browser-viewport-rotate]')!);
    await settle();
    expect(setBrowserViewport).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ sequence: 12 }), rotated);
    expect(field('width').value).toBe('640');
    expect(field('height').value).toBe('380');
    expect(q('[data-browser-viewport-size]')?.textContent).toBe('Shown 600 × 380');
  });

  it('discards earlier replies and uncommitted edits after a tab switch', async () => {
    await renderPanel(sized);
    type(field('width'), '888');
    let finish!: (next: BrowserState) => void;
    vi.mocked(setBrowserViewport).mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
    click(q('[data-browser-viewport-preset="Tablet"]')!);
    click(q('[data-browser-viewport-preset="Laptop"]')!);
    expect(setBrowserViewport).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ tab_id: TAB_ONE }),
      { width: 820, height: 1180 });
    act(() => lastStateHandler?.({ ...stateFor(TAB_TWO, initial.url, 'Other'), sequence: 14, navigation: 1 }));
    await act(async () => finish({ ...sized, sequence: 13 }));
    expect(q('[data-browser-viewport]')).toBeNull();
    expect(button().getAttribute('aria-busy')).toBe('false');
    act(() => lastStateHandler?.({ ...sized, sequence: 15 }));
    expect(field('width').value).toBe('390');
    expect(focusBrowser).not.toHaveBeenCalled();
  });

  it.each(['navigation', 'url', 'batched switch'])('retires same-size viewport edits on %s', async reason => {
    await renderPanel(sized);
    const width = field('width');
    const rotate = q('[data-browser-viewport-rotate]')!;
    type(width, '722');
    type(field('height'), '680');
    const next = { ...sized, sequence: 14 };
    if (reason === 'navigation') next.navigation += 1;
    if (reason === 'url') next.url += '/next';
    act(() => {
      if (reason === 'batched switch') {
        lastStateHandler?.({ ...sized, sequence: 13, active_tab_id: TAB_TWO });
      }
      lastStateHandler?.(next);
    });
    expect(field('width').value).toBe('390');
    expect(field('height').value).toBe('844');
    expect(width.isConnected).toBe(false);
    click(rotate);
    click(q('[data-browser-viewport-apply]')!);
    expect(setBrowserViewport).not.toHaveBeenCalled();
    expect(focusBrowser).not.toHaveBeenCalled();
  });

  it('ignores a delayed viewport reply after switching away and back to the same URL', async () => {
    await renderPanel(sized);
    let release!: (next: BrowserState) => void;
    vi.mocked(setBrowserViewport).mockReturnValueOnce(new Promise(resolve => { release = resolve; }));
    const stale = button();
    click(q('[data-browser-viewport-preset="Tablet"]')!);
    act(() => {
      lastStateHandler?.({ ...sized, sequence: 12, active_tab_id: TAB_TWO });
      lastStateHandler?.({ ...sized, sequence: 13 });
    });
    expect(button().getAttribute('aria-busy')).toBe('false');
    expect(stale.isConnected).toBe(false);
    click(stale);
    const width = field('width');
    act(() => width.focus());
    type(width, '722');
    await act(async () => release({ ...sized, sequence: 14, viewport: { ...phone, width: 820, height: 1180 } }));
    expect(field('width').value).toBe('722');
    expect(field('height').value).toBe('844');
    expect(document.activeElement).toBe(width);
    expect(setBrowserViewport).toHaveBeenCalledTimes(1);
    expect(navigateBrowser).not.toHaveBeenCalled();
  });

  it('releases the IME on a retired viewport field without blocking the next address edit', async () => {
    await renderPanel(sized);
    const width = field('width');
    const next = { ...sized, sequence: 12, navigation: 8 };
    act(() => {
      width.focus();
      width.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
      lastStateHandler?.(next);
    });
    expect(width.isConnected).toBe(false);
    expect(setBrowserViewport).not.toHaveBeenCalled();
    const address = q('[data-browser-url]') as HTMLInputElement;
    const draft = 'https://example.invalid/next';
    act(() => address.focus());
    type(address, draft);
    vi.mocked(navigateBrowser).mockResolvedValueOnce({ ...next, url: draft, navigation: 9, sequence: 13 });
    click(q('[data-browser-go]')!);
    await settle();
    expect(navigateBrowser).toHaveBeenCalledExactlyOnceWith(draft,
      expect.objectContaining({ tab_id: TAB_ONE, navigation: 8, sequence: 12 }));
  });
});

describe('site information in the address bar', () => {
  const initial = { ...stateFor(TAB_ONE, 'https://example.test/path?token=redacted#private', 'Sensitive title'),
    sequence: 12, navigation: 6 };
  const button = () => q('[data-browser-site-toggle]') as HTMLButtonElement;
  const details = () => q('[data-browser-site-details]');

  it('explains browser access on demand without echoing the title or address suffix', async () => {
    const { closed } = await renderPanel(initial);
    expect(button().getAttribute('aria-expanded')).toBe('false');
    click(button());
    expect(document.activeElement).toBe(details());
    expect(button().getAttribute('aria-controls')).toBe(details()!.id);
    expect(details()!.textContent).toContain('https://example.test');
    expect(details()!.textContent).toContain('With browser permission');
    expect(details()!.textContent).toContain('JavaScript');
    expect(details()!.outerHTML + button().outerHTML).not.toMatch(/redacted|path\?|token=|private|sensitive title/i);
    expect(details()!.querySelector('[aria-live], [role="status"]')).toBeNull();
    press(details()!, 'Escape', { isComposing: true });
    expect(document.activeElement).toBe(details());
    press(details()!, 'Escape');
    expect(details()).toBeNull();
    expect(document.activeElement).toBe(button());
    expect(closed()).toBe(0);
    click(button());
    click(button());
    expect(details()).toBeNull();
    expect(focusBrowser).not.toHaveBeenCalled();
    expect(navigateBrowser).not.toHaveBeenCalled();
    expect(openBrowserExternal).not.toHaveBeenCalled();
  });

  it('survives its own viewport resize and leaves later keyboard focus alone', async () => {
    const viewport = { width: 390, height: 844, rendered_width: 380, rendered_height: 600 };
    await renderPanel({ ...initial, viewport });
    click(button());
    act(() => lastStateHandler?.({ ...initial, sequence: 13, viewport: { ...viewport, rendered_height: 460 } }));
    expect(document.activeElement).toBe(details());
    expect(details()).not.toBeNull();
    const go = q('[data-browser-go]')!;
    act(() => go.focus());
    act(() => lastStateHandler?.({ ...initial, sequence: 14, viewport: { ...viewport, rendered_height: 420 } }));
    expect(details()).not.toBeNull();
    expect(document.activeElement).toBe(go);
  });

  it('drops a disclosure immediately on stale, failed or superseded document ownership', async () => {
    await renderPanel(initial);
    click(button());
    const clicked = button();
    act(() => {
      lastStateHandler?.({ ...stateFor(TAB_TWO, initial.url, ''), sequence: 13, navigation: 6 });
      lastStateHandler?.({ ...initial, sequence: 14 });
    });
    expect(details()).toBeNull();
    expect(clicked.isConnected).toBe(false);
    click(button());
    act(() => lastStateHandler?.({ ...initial, navigation: 7, sequence: 15 }));
    expect(details()).toBeNull();
    click(button());
    act(() => lastStateHandler?.({ ...initial, loading: true, sequence: 16 }));
    expect(button()).toBeNull();
    expect(details()).toBeNull();
    act(() => lastStateHandler?.({ ...initial, error: 'Blocked', sequence: 17 }));
    expect(button()).toBeNull();
    act(() => lastStateHandler?.({ ...STATE_ONE, navigation: 7, sequence: 18 }));
    click(button());
    expect(details()!.textContent).toContain('Loopback HTTP address');
    expect(details()!.textContent).toContain('unencrypted');
    expect(details()!.textContent).not.toContain('example.test');
  });

  it('retires on a draft, scope switch or covered panel without stealing focus back', async () => {
    await renderPanel(initial, { quoteScope: 'first' });
    const update = (scope: string, active: boolean) => act(() => {
      root.render(createElement(BrowserPanel, { open: true, active, quoteScope: scope, onClose: () => {} }));
    });
    click(button());
    update('second', true);
    update('first', true);
    expect(details()).toBeNull();
    click(button());
    update('first', false);
    expect(button()).toBeNull();
    update('first', true);
    expect(details()).toBeNull();
    click(button());
    const field = q('[data-browser-url]') as HTMLInputElement;
    act(() => field.focus());
    expect(details()).toBeNull();
    press(field, 'Tab', { shiftKey: true, isComposing: true });
    expect(document.activeElement).toBe(field);
    press(field, 'Tab', { shiftKey: true });
    expect(document.activeElement).toBe(button());
    act(() => {
      field.focus();
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(field, 'https://new.test/');
      field.dispatchEvent(new Event('input', { bubbles: true }));
    });
    expect(button()).toBeNull();
    expect(details()).toBeNull();
    expect(document.activeElement).toBe(field);
    press(field, 'Escape');
    expect(button().getAttribute('aria-expanded')).toBe('false');
  });
});

describe('browser actions held over a change of page or chat', () => {
  const initial = { ...STATE_ONE, sequence: 10, navigation: 8 };
  const next = { ...stateFor(TAB_ONE, 'https://example.test/next', 'A different page'), sequence: 11, navigation: 9 };
  const button = (action: string) => q('[data-browser-' + action + ']') as HTMLButtonElement;
  const requests = () => [
    vi.mocked(openBrowserExternal).mock.calls.length,
    vi.mocked(readBrowserPageReference).mock.calls.length,
    vi.mocked(readBrowserSelection).mock.calls.length,
  ];
  // jsdom doesn't synthesize clicks for a pointer release or Space. Deliver
  // the follow-up event to the pressed control, just as the WebView would.
  function hold(node: HTMLButtonElement, kind: 'mouse' | 'touch' | 'space') {
    expect(node.disabled).toBe(false);
    if (kind === 'space') {
      act(() => node.focus());
      const down = new KeyboardEvent('keydown', { key: ' ', bubbles: true, cancelable: true });
      act(() => { node.dispatchEvent(down); });
      return () => {
        const up = new KeyboardEvent('keyup', { key: ' ', bubbles: true, cancelable: true });
        act(() => { node.dispatchEvent(up); });
        if (!down.defaultPrevented && !up.defaultPrevented && document.activeElement === node) click(node);
      };
    }
    const pointer = (type: string, x: number, detail = 0) => {
      act(() => {
        node.dispatchEvent(new PointerEvent(type, {
          bubbles: true, cancelable: true, pointerType: kind, isPrimary: true, pointerId: 3, clientX: x, detail,
        }));
      });
    };
    pointer('pointerdown', 60);
    pointer('pointermove', 62);
    return () => {
      pointer('pointerup', 62);
      pointer('click', 62, 1);
    };
  }

  it.each(['external', 'add-page', 'quote'])('does not retarget a held %s control on navigation', async action => {
    const onQuote = vi.fn(() => true);
    await renderPanel(initial, { onQuote, quoteScope: 'A' });
    const release = hold(button(action), 'mouse');
    act(() => lastStateHandler?.(next));
    expect(q('[data-browser-title]')?.textContent).toContain(next.title);
    release();
    await settle();
    expect(requests()).toEqual([0, 0, 0]);
    expect(onQuote).not.toHaveBeenCalled();
    expect(clearBrowserSelection).not.toHaveBeenCalled();
  });

  it.each(['add-page', 'quote'])('does not transfer a held Space on %s to a new chat', async action => {
    const first = vi.fn(() => true);
    const second = vi.fn(() => true);
    await renderPanel(initial, { onQuote: first, quoteScope: 'A' });
    const release = hold(button(action), 'space');
    act(() => root.render(createElement(BrowserPanel, {
      open: true, active: true, onQuote: second, quoteScope: 'B', onClose: () => {},
    })));
    release();
    await settle();
    expect(requests()).toEqual([0, 0, 0]);
    expect(first).not.toHaveBeenCalled();
    expect(second).not.toHaveBeenCalled();
  });

  it('keeps new page actions independent of slow old requests, including a batched round trip', async () => {
    const onQuote = vi.fn(() => true);
    await renderPanel(initial, { onQuote, quoteScope: 'A' });
    let release!: (page: BrowserPageReference) => void;
    vi.mocked(readBrowserPageReference).mockReturnValueOnce(new Promise(resolve => { release = resolve; }));
    click(button('add-page'));
    expect(button('add-page').getAttribute('aria-busy')).toBe('true');
    act(() => {
      lastStateHandler?.({ ...next, active_tab_id: TAB_TWO });
      lastStateHandler?.({ ...initial, sequence: 12 });
    });
    expect(button('add-page').hasAttribute('aria-busy')).toBe(false);
    let fresh!: (page: BrowserPageReference) => void;
    vi.mocked(readBrowserPageReference).mockReturnValueOnce(new Promise(resolve => { fresh = resolve; }));
    click(button('add-page'));
    const page = { tab_id: TAB_ONE, origin: new URL(initial.url).origin, navigation: initial.navigation };
    await act(async () => release(page));
    expect(onQuote).not.toHaveBeenCalled();
    expect(button('add-page').getAttribute('aria-busy')).toBe('true');
    await act(async () => fresh(page));
    expect(onQuote).toHaveBeenCalledOnce();
    expect(button('add-page').hasAttribute('aria-busy')).toBe(false);
  });

  it.each(['mouse', 'touch', 'space'] as const)('keeps %s and focus live across title and layout events', async kind => {
    const onQuote = vi.fn(() => true);
    await renderPanel(initial, { onQuote, quoteScope: 'A' });
    let sequence = initial.sequence;
    vi.mocked(openBrowserExternal).mockResolvedValueOnce(undefined);
    vi.mocked(readBrowserPageReference).mockResolvedValueOnce({
      tab_id: TAB_ONE, navigation: initial.navigation, origin: new URL(initial.url).origin,
    });
    vi.mocked(readBrowserSelection).mockResolvedValueOnce({ text: 'selection', url: initial.url, title: 'Only here' });
    for (const name of ['external', 'add-page', 'quote']) {
      const node = button(name);
      act(() => node.focus());
      const release = hold(node, kind);
      act(() => lastStateHandler?.({
        ...initial, sequence: ++sequence, title: 'Updated title',
        viewport: { width: 390, height: 844, rendered_width: 310, rendered_height: 605 - sequence },
      }));
      expect(button(name)).toBe(node);
      expect(document.activeElement).toBe(node);
      release();
      await settle();
    }
    expect(requests()).toEqual([1, 1, 1]);
    expect(openBrowserExternal).toHaveBeenCalledWith(expect.objectContaining({ sequence: 11 }));
    expect(readBrowserPageReference).toHaveBeenCalledWith(expect.objectContaining({ sequence: 12 }));
    expect(onQuote).toHaveBeenCalledTimes(2);
    expect(clearBrowserSelection).toHaveBeenCalledOnce();
  });

  it('retires held touch and its repeat after a round trip, but accepts a fresh accessible click', async () => {
    const onQuote = vi.fn(() => true);
    await renderPanel(initial, { onQuote, quoteScope: 'A' });
    const release = hold(button('quote'), 'touch');
    act(() => {
      lastStateHandler?.(next);
      lastStateHandler?.({ ...initial, sequence: 12 });
    });
    release();
    const replacement = button('quote');
    act(() => replacement.focus());
    for (const key of ['Enter', ' ']) {
      for (const modifiers of [{ repeat: true }, { isComposing: true }, { keyCode: 229 }]) {
        const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...modifiers });
        act(() => { replacement.dispatchEvent(event); });
        expect(event.defaultPrevented).toBe(true);
      }
    }
    act(() => { replacement.dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 2 })); });
    expect(requests()).toEqual([0, 0, 0]);
    click(replacement);
    await settle();
    expect(requests()).toEqual([0, 0, 1]);
    expect(document.activeElement).toBe(replacement);
    expect(onQuote).not.toHaveBeenCalled();
  });

  it('drops interrupted pointer presses after the Browser panel becomes inactive and returns', async () => {
    const onQuote = vi.fn(() => true);
    await renderPanel(initial, { onQuote, quoteScope: 'A' });
    for (const name of ['external', 'add-page', 'quote']) {
      const release = hold(button(name), 'touch');
      for (const active of [false, true]) act(() => root.render(createElement(BrowserPanel, {
        open: true, active, onQuote, quoteScope: 'A', onClose: () => {},
      })));
      release();
    }
    await settle();
    expect(requests()).toEqual([0, 0, 0]);
    expect(clearBrowserSelection).not.toHaveBeenCalled();
  });

  it.each([true, false])('retires pending selections on error and allows a fresh attempt (batched: %s)', async batched => {
    const onQuote = vi.fn(() => true);
    await renderPanel(initial, { onQuote, quoteScope: 'A' });
    const selection = { text: 'no longer reviewed', url: initial.url, title: 'before' };
    let release!: (value: typeof selection) => void;
    vi.mocked(readBrowserSelection).mockReturnValueOnce(new Promise(resolve => { release = resolve; }));
    click(button('quote'));
    const recover = () => {
      lastStateHandler?.({ ...initial, sequence: 11, error: 'Unavailable' });
      lastStateHandler?.({ ...initial, sequence: 12 });
    };
    if (!batched) act(recover);
    await act(async () => {
      if (batched) recover();
      release(selection);
      await Promise.resolve();
    });
    expect(readBrowserSelection).toHaveBeenCalledOnce();
    expect(onQuote).not.toHaveBeenCalled();
    expect(clearBrowserSelection).not.toHaveBeenCalled();
    vi.mocked(readBrowserSelection).mockResolvedValueOnce({ ...selection, text: 'fresh', capture: 'second' });
    click(button('quote'));
    await settle();
    expect(readBrowserSelection).toHaveBeenCalledTimes(2);
    expect(onQuote).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ text: 'fresh' }));
    expect(clearBrowserSelection).toHaveBeenCalledExactlyOnceWith({
      tab_id: TAB_ONE, navigation: initial.navigation, url: initial.url, capture: 'second',
    });
  });
});

describe('open in system browser', () => {
  const initial = { ...STATE_ONE, url: 'https://example.test/--flag?query=DEMO#hidden',
    sequence: 10, navigation: 8 };
  const button = () => q('[data-browser-external]') as HTMLButtonElement;
  const unavailable = () => q('[data-browser-notice]')?.textContent;
  const pending = () => {
    let fail!: (reason: Error) => void;
    vi.mocked(openBrowserExternal).mockReturnValueOnce(new Promise((_, reject) => { fail = reject; }));
    click(button());
    return () => act(async () => fail(new Error(initial.url)));
  };

  it('sends only the active page owner, coalesces activation and hides raw launcher errors', async () => {
    await renderPanel(initial);
    expect(button().disabled).toBe(false);
    expect(button().title).not.toMatch(/flag|DEMO|hidden/);
    const fail = pending();
    expect(button().getAttribute('aria-busy')).toBe('true');
    click(button());
    expect(openBrowserExternal).toHaveBeenCalledExactlyOnceWith({
      tab_id: TAB_ONE, url: initial.url, navigation: 8, sequence: 10, page_open: true, loading: false,
    });
    await fail();
    expect(unavailable()).toContain('system browser');
    expect(unavailable()).not.toMatch(/flag|DEMO|hidden/);
    expect(button().hasAttribute('aria-busy')).toBe(false);
    const repeat = new KeyboardEvent('keydown', { key: 'Enter', repeat: true, bubbles: true, cancelable: true });
    act(() => {
      button().dispatchEvent(repeat);
      button().dispatchEvent(new MouseEvent('click', { detail: 2, bubbles: true }));
    });
    expect(repeat.defaultPrevented).toBe(true);
    expect(openBrowserExternal).toHaveBeenCalledTimes(1);
    vi.mocked(openBrowserExternal).mockResolvedValueOnce(undefined);
    click(button());
    await settle();
    expect(openBrowserExternal).toHaveBeenCalledTimes(2);
    expect(unavailable()).toBeUndefined();
    expect(focusBrowser).not.toHaveBeenCalled();
    expect(navigateBrowser).not.toHaveBeenCalled();
  });

  it('retires stale replies across a reload, another request and a hidden panel', async () => {
    await renderPanel(initial);
    const stale = pending();
    act(() => lastStateHandler?.({ ...initial, sequence: 11, navigation: 9 }));
    expect(button().hasAttribute('aria-busy')).toBe(false);
    const current = pending();
    await stale();
    expect(unavailable()).toBeUndefined();
    expect(button().getAttribute('aria-busy')).toBe('true');
    await current();
    expect(unavailable()).toContain('system browser');
    act(() => lastStateHandler?.({ ...initial, sequence: 12, navigation: 10 }));
    expect(unavailable()).toBeUndefined();
    const hidden = pending();
    const render = (active: boolean) => act(() =>
      root.render(createElement(BrowserPanel, { open: true, active, onClose: () => {} })));
    render(false);
    expect(button().disabled).toBe(true);
    render(true);
    await hidden();
    expect(unavailable()).toBeUndefined();
  });

  it('never opens a pending, failed or unsupported page or the address being edited', async () => {
    await renderPanel(initial);
    for (const state of [
      { ...initial, sequence: 11, url: 'about:blank' },
      { ...initial, sequence: 12, loading: true },
      { ...initial, sequence: 13, error: 'failed' },
      { ...initial, sequence: 14, url: 'http://example.test/' },
      { ...initial, sequence: 15, url: 'https://user:password@example.test/' },
    ]) {
      act(() => lastStateHandler?.(state));
      expect(button().disabled).toBe(true);
      click(button());
    }
    act(() => lastStateHandler?.({ ...initial, sequence: 16 }));
    expect(button().disabled).toBe(false);
    const field = q('[data-browser-url]') as HTMLInputElement;
    act(() => { field.focus(); });
    act(() => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set?.call(field, 'https://other.test/');
      field.dispatchEvent(new Event('input', { bubbles: true }));
    });
    expect(button().disabled).toBe(true);
    click(button());
    expect(openBrowserExternal).not.toHaveBeenCalled();
    expect(field.value).toBe('https://other.test/');
  });
});

describe('explicit browser page notes', () => {
  const initial = { ...STATE_ONE, url: 'https://example.test/private?query=DEMO#hidden', title: 'DEMO',
    sequence: 10, navigation: 8 };
  const reference = { tab_id: TAB_ONE, origin: 'https://example.test', navigation: 8 };
  const button = () => q('[data-browser-add-page]') as HTMLButtonElement;

  function pending() {
    let release!: (ref: BrowserPageReference) => void;
    vi.mocked(readBrowserPageReference).mockReturnValueOnce(new Promise((resolve) => { release = resolve; }));
    click(button());
    return (value = reference) => act(async () => release(value));
  }

  it('adds only the current origin and tab without navigation, selection, or duplicate activation', async () => {
    const onQuote = vi.fn(() => true);
    await renderPanel(initial, { onQuote, quoteScope: 'chat A' });
    expect(readBrowserPageReference).not.toHaveBeenCalled();
    expect(button().disabled).toBe(false);
    expect(button().title).not.toMatch(/private\?|DEMO|hidden/);
    const release = pending();
    expect(button().getAttribute('aria-busy')).toBe('true');
    click(button());
    expect(readBrowserPageReference).toHaveBeenCalledExactlyOnceWith({
      tab_id: TAB_ONE, url: initial.url, navigation: 8, sequence: 10, page_open: true, loading: false,
    });
    await release();
    expect(onQuote).toHaveBeenCalledExactlyOnceWith({
      role: 'browser', detail: 'example.test', turnId: '', messageId: null,
      text: 'Page on https://example.test\nBrowser tab tab_one, navigation 8',
    });
    expect(q('[data-browser-notice]')?.textContent).toBe('Page reference added to the draft.');
    expect(readBrowserSelection).not.toHaveBeenCalled();
    expect(clearBrowserSelection).not.toHaveBeenCalled();
    expect(navigateBrowser).not.toHaveBeenCalled();
    expect(focusBrowser).not.toHaveBeenCalled();
    act(() => { button().dispatchEvent(new MouseEvent('click', { detail: 2, bubbles: true })); });
    expect(readBrowserPageReference).toHaveBeenCalledTimes(1);
  });

  it('rejects mismatched, delayed, hidden, changed chat, moved focus and reloaded page results', async () => {
    const onQuote = vi.fn(() => true);
    await renderPanel(initial, { onQuote, quoteScope: 'chat A' });
    const update = (scope: string, active = true) => act(() =>
      root.render(createElement(BrowserPanel, { open: true, active, quoteScope: scope, onQuote, onClose: () => {} })));
    await pending()({ ...reference, tab_id: TAB_TWO });
    await pending()({ ...reference, origin: 'https://example.test/private' });
    const chat = pending();
    update('chat B');
    update('chat A');
    await chat();
    const modal = pending();
    update('chat A', false);
    update('chat A');
    await modal();
    const focus = pending();
    act(() => { q('[data-browser-url]')?.focus(); });
    await focus();
    const stale = pending();
    act(() => lastStateHandler?.({ ...initial, sequence: 11, navigation: 9 }));
    await stale();
    expect(readBrowserPageReference).toHaveBeenCalledTimes(6);
    expect(onQuote).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(q('[data-browser-url]'));
  });

  it('does not attach an address draft or claim success when the composer rejects an addition', async () => {
    const onQuote = vi.fn(() => false);
    await renderPanel(initial, { onQuote });
    await pending()();
    expect(onQuote).toHaveBeenCalledOnce();
    expect(q('[data-browser-notice]')).toBeNull();
    const field = q('[data-browser-url]') as HTMLInputElement;
    act(() => { field.focus(); });
    act(() => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set?.call(field, 'https://other.test/');
      field.dispatchEvent(new Event('input', { bubbles: true }));
    });
    expect(button().disabled).toBe(true);
    click(button());
    expect(readBrowserPageReference).toHaveBeenCalledTimes(1);
    expect(field.value).toBe('https://other.test/');
  });

  it('disables page notes on blank, loading and failed tabs', async () => {
    const onQuote = vi.fn(() => true);
    await renderPanel(initial, { onQuote });
    for (const state of [
      { ...initial, sequence: 11, url: 'about:blank' },
      { ...initial, sequence: 12, loading: true },
      { ...initial, sequence: 13, error: 'load failed' },
      { ...initial, sequence: 14, page_open: false },
    ]) {
      act(() => lastStateHandler?.(state));
      expect(button().disabled).toBe(true);
      click(button());
    }
    expect(readBrowserPageReference).not.toHaveBeenCalled();
    expect(onQuote).not.toHaveBeenCalled();
  });
});

describe('ordered native browser state and selection ownership', () => {
  const initial = { ...STATE_ONE, sequence: 10, navigation: 7 };
  const second = { ...stateFor(TAB_TWO, 'https://page.example/second', 'Second'), sequence: 13, navigation: 8 };
  const page = { tab_id: TAB_ONE, url: STATE_ONE.url, navigation: 7 };
  const quote = { text: 'only this page', url: STATE_ONE.url, title: STATE_ONE.title };
  const url = () => (q('[data-browser-url]') as HTMLInputElement).value;

  function waitForQuote() {
    let release!: (selection: typeof quote) => void;
    vi.mocked(readBrowserSelection).mockReturnValueOnce(new Promise((resolve) => { release = resolve; }));
    click(q('[data-browser-quote]')!);
    return (selection = quote) => act(async () => release(selection));
  }

  it('takes the initial snapshot after the listener is installed and still reads after listener failure', async () => {
    let registered!: () => void;
    await renderPanel(initial, {
      configure: () => vi.mocked(listenBrowserState).mockReturnValueOnce(new Promise((_, reject) => {
        registered = () => reject(new Error('unavailable'));
      })),
    });
    expect(getBrowserState).not.toHaveBeenCalled();
    await act(async () => registered());
    expect(getBrowserState).toHaveBeenCalledTimes(1);
    expect(url()).toBe(initial.url);
  });

  it('drops a delayed tab command and older events without moving the address or focus backwards', async () => {
    await renderPanel(initial);
    let release!: (state: BrowserState) => void;
    vi.mocked(openBrowserTab).mockReturnValueOnce(new Promise((resolve) => { release = resolve; }));
    click(q('[data-browser-new-tab]')!);
    act(() => lastStateHandler?.(second));
    await act(async () => release({ ...initial, sequence: 12 }));
    act(() => lastStateHandler?.({ ...initial, sequence: 11 }));
    act(() => lastStateHandler?.(STATE_ONE));
    expect(url()).toBe(second.url);
    expect(q('[data-browser-tab="' + TAB_TWO + '"]')).not.toBeNull();
    expect(q('[data-browser-tab="' + TAB_ONE + '"]')).toBeNull();
    expect(document.activeElement).not.toBe(q('[data-browser-url]'));
  });

  it('lets a newer initial response repair a delayed state event', async () => {
    let release!: (snapshot: BrowserState) => void;
    await renderPanel(initial, { configure: () => vi.mocked(getBrowserState).mockReturnValueOnce(
      new Promise((resolve) => { release = resolve; }),
    ) });
    act(() => lastStateHandler?.(initial));
    await act(async () => release(second));
    expect(url()).toBe(second.url);
  });

  it('binds a quote and its clear to the same native tab and navigation', async () => {
    const add = vi.fn(() => true);
    await renderPanel(initial, { onQuote: add, quoteScope: 'chat A' });
    const release = waitForQuote();
    expect(readBrowserSelection).toHaveBeenCalledExactlyOnceWith(page);
    act(() => lastStateHandler?.({ ...initial, sequence: 11, title: 'new title' }));
    await release();
    expect(add).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ role: 'browser', text: quote.text }));
    expect(clearBrowserSelection).toHaveBeenCalledExactlyOnceWith(page);
  });

  it('acknowledges only the latest accepted capture and never copies its receipt to the quote', async () => {
    const add = vi.fn(() => true);
    await renderPanel(initial, { onQuote: add });
    const first = waitForQuote();
    const last = waitForQuote();
    const old = { ...quote, capture: 'old-receipt' };
    const current = { ...quote, capture: 'current-receipt' };
    await last(current);
    await first(old);
    expect(add).toHaveBeenCalledExactlyOnceWith({
      role: 'browser', text: quote.text, turnId: '', messageId: null, detail: '127.0.0.1',
    });
    expect(clearBrowserSelection).toHaveBeenCalledExactlyOnceWith({ ...page, capture: current.capture });
    const interrupted = waitForQuote();
    act(() => { q('[data-browser-url]')?.focus(); });
    await interrupted(current);
    expect(add).toHaveBeenCalledTimes(1);
    expect(clearBrowserSelection).toHaveBeenCalledTimes(1);
    expect(document.activeElement).toBe(q('[data-browser-url]'));
  });

  it('does not clear a rejected quote or quote a changed page, same URL reload or replaced tab', async () => {
    const add = vi.fn(() => false);
    await renderPanel(initial, { onQuote: add });
    await waitForQuote()({ ...quote, url: second.url });
    const reload = waitForQuote();
    act(() => lastStateHandler?.({ ...initial, sequence: 11, navigation: 8 }));
    await reload();
    const changed = waitForQuote();
    act(() => lastStateHandler?.(second));
    act(() => lastStateHandler?.({ ...initial, sequence: 14 }));
    await changed();
    expect(add).not.toHaveBeenCalled();
    await waitForQuote()();
    expect(add).toHaveBeenCalledTimes(1);
    expect(clearBrowserSelection).not.toHaveBeenCalled();
  });

  it('retires in-flight selections when the visible chat changes or a modal covers the page', async () => {
    const add = vi.fn(() => true);
    await renderPanel(initial, { onQuote: add, quoteScope: 'A' });
    const update = (scope: string, enabled: boolean) => act(() => {
      root.render(createElement(BrowserPanel, { open: true, active: enabled, quoteScope: scope,
        onQuote: add, onClose: () => undefined }));
    });
    const old = waitForQuote();
    update('B', true);
    update('A', true);
    await old();
    const covered = waitForQuote();
    update('A', false);
    update('A', true);
    await covered();
    const closed = waitForQuote();
    act(() => root.render(null));
    await closed();
    expect(readBrowserSelection).toHaveBeenCalledTimes(3);
    expect(add).not.toHaveBeenCalled();
    expect(clearBrowserSelection).not.toHaveBeenCalled();
  });
});

describe('initial blank tab', () => {
  const empty: BrowserState = {
    ...STATE_ONE, tabs: [], page_open: false, active_tab_id: null, url: '', title: '', sequence: 1, navigation: null,
  };
  const blank = {
    ...empty, sequence: 3, navigation: 0, active_tab_id: TAB_ONE,
    tabs: [{ ...STATE_ONE.tabs[0]!, url: '', title: '', page_open: false }],
  };
  const page = { ...stateFor(TAB_TWO, 'https://docs.example.org/', 'Docs'), sequence: 4, navigation: 1 };
  const address = () => q('[data-browser-url]') as HTMLInputElement;
  type Reply = Awaited<ReturnType<typeof openBrowserTab>>;

  it.each([true, false, undefined])('only focuses a blank created for this panel (creation %s)', async (created) => {
    await renderPanel(empty, { configure: () => {
      vi.mocked(openBrowserTab).mockResolvedValueOnce({ ...blank, initial_tab: created });
    } });
    expect(openBrowserTab).toHaveBeenCalledExactlyOnceWith(null, undefined, { onlyIfEmpty: true });
    expect(q('[data-browser-tab="' + TAB_ONE + '"]')).not.toBeNull();
    expect(document.activeElement === address()).toBe(created === true);
  });

  it('recovers a link whose tab event follows the automatic open response', async () => {
    await renderPanel(empty, { configure: () => {
      vi.mocked(openBrowserTab).mockResolvedValueOnce({ ...page, initial_tab: false });
    } });
    expect(address().value).toBe(page.url);
    act(() => lastStateHandler?.(blank));
    expect(address().value).toBe(page.url);
    expect(q('[data-browser-tab="' + TAB_ONE + '"]')).toBeNull();
    expect(document.activeElement).not.toBe(address());
    expect(openBrowserTab).toHaveBeenCalledExactlyOnceWith(null, undefined, { onlyIfEmpty: true });
  });

  it.each(['delayed', 'error'])('keeps a newer manual tab after a %s startup response', async (kind) => {
    let release!: () => void;
    await renderPanel(empty, { configure: () => {
      vi.mocked(openBrowserTab).mockReturnValueOnce(new Promise((resolve, reject) => {
        release = () => kind === 'delayed' ? resolve({ ...blank, initial_tab: true }) : reject(new Error('Old startup'));
      }));
    } });
    act(() => lastStateHandler?.(page));
    await act(async () => release());
    expect(address().value).toBe(page.url);
    expect(openBrowserTab).toHaveBeenCalledOnce();
    expect(container.textContent).not.toContain('Old startup');
    expect(document.activeElement).not.toBe(address());
  });

  it.each(['reopened', 'owner changed'])('retires an old startup without stealing focus when %s', async (kind) => {
    const pending: ((reply: Reply) => void)[] = [];
    await renderPanel(empty, { quoteScope: 'A', configure: () => {
      vi.mocked(openBrowserTab).mockImplementation(() => new Promise((resolve) => pending.push(resolve)));
    } });
    expect(pending).toHaveLength(1);
    const move = (open: boolean, quoteScope: string) => act(() => {
      root.render(createElement(BrowserPanel, { open, active: open, quoteScope, onClose: vi.fn() }));
    });
    if (kind === 'reopened') move(false, 'A');
    move(true, kind === 'reopened' ? 'A' : 'B');
    expect(pending).toHaveLength(2);
    await act(async () => pending[0]!({ ...blank, initial_tab: true }));
    expect(q('[data-browser-tab="' + TAB_ONE + '"]')).toBeNull();
    expect(document.activeElement).not.toBe(address());
    await act(async () => pending[1]!({ ...page, initial_tab: false }));
    expect(address().value).toBe(page.url);
    expect(document.activeElement).not.toBe(address());
  });
});

it('a delayed address command never steals input focus or overwrites a new draft', async () => {
  await renderPanel({ ...STATE_ONE, navigation: 1, sequence: 2 });
  let release!: (snapshot: BrowserState) => void;
  vi.mocked(openBrowserTab).mockReturnValueOnce(new Promise((resolve) => { release = resolve; }));
  click(q('[data-browser-new-tab]')!);
  const input = q('[data-browser-url]') as HTMLInputElement;
  act(() => {
    input.focus();
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!;
    setter.call(input, 'example.org/a-new-draft');
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
  await act(async () => release({ ...stateFor(TAB_TWO, 'https://loaded.example/', 'Other'), navigation: 2, sequence: 5 }));
  expect(document.activeElement).toBe(input);
  expect(input.value).toBe('example.org/a-new-draft');
  expect(q('[data-browser-tab="' + TAB_TWO + '"]')).not.toBeNull();
});

it('does not show an unrelated page error when an old tab operation fails', async () => {
  await renderPanel({ ...STATE_ONE, navigation: 1, sequence: 2 });
  let reject!: (reason: Error) => void;
  vi.mocked(openBrowserTab).mockReturnValueOnce(new Promise((_, fail) => { reject = fail; }));
  click(q('[data-browser-new-tab]')!);
  act(() => lastStateHandler?.({ ...stateFor(TAB_TWO, 'https://new.example/', 'New'), navigation: 1, sequence: 3 }));
  await act(async () => reject(new Error('Old tab failure')));
  expect(container.textContent).not.toContain('Old tab failure');
});

describe('browser address and focus', () => {
  const initial = { ...STATE_ONE, sequence: 10, navigation: 7 };
  const second = { ...stateFor(TAB_TWO, 'https://example.org/second', 'Second'), sequence: 11, navigation: 8 };
  const two = { ...initial, tabs: [...initial.tabs, { ...second.tabs[0], active: false }] };
  const field = () => q('[data-browser-url]') as HTMLInputElement;
  const go = () => q('[data-browser-go]') as HTMLButtonElement;
  const menu = () => document.querySelector<HTMLElement>('[data-context-menu]');
  const draft = 'https://example.org/another-draft';
  let host: Root;
  let mount: HTMLDivElement;

  beforeEach(() => {
    vi.mocked(focusBrowser).mockResolvedValue(undefined);
    vi.spyOn(clipboard, 'copyToClipboard').mockResolvedValue(true);
    mount = document.createElement('div');
    document.body.append(mount);
    host = createRoot(mount);
    act(() => host.render(createElement(ContextMenuHost)));
  });

  afterEach(() => {
    act(() => { hideContextMenu(); host.unmount(); });
    mount.remove();
    vi.restoreAllMocks();
  });

  function edit() {
    act(() => {
      const input = field();
      input.focus();
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, draft);
      input.dispatchEvent(new Event('input', { bubbles: true }));
      input.setSelectionRange(8, 15);
    });
  }

  function context() {
    act(() => {
      field().dispatchEvent(new MouseEvent('contextmenu', {
        bubbles: true, cancelable: true, button: 2, clientX: 25, clientY: 100,
      }));
    });
  }

  function typeAddress(text: string) {
    act(() => {
      const input = field();
      input.focus();
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, text);
      input.dispatchEvent(new Event('input', { bubbles: true }));
    });
  }

  it('shows an open tab after typing with no private URL details and requires an explicit choice', async () => {
    const target = { ...two.tabs[1], url: 'https://example.org/files/token?x=private#one', title: 'Sensitive title' };
    await renderPanel({ ...two, tabs: [two.tabs[0], target] });
    act(() => field().focus());
    expect(q('[data-browser-suggestions]')).toBeNull();
    typeAddress('exam');
    const list = q('[data-browser-suggestions]')!;
    expect(field().getAttribute('aria-expanded')).toBe('true');
    expect(field().getAttribute('aria-controls')).toBe(list.id);
    expect(list.textContent).toContain('https://example.org');
    expect(list.outerHTML).not.toMatch(/private|files|token|Sensitive|#one/);
    expect(field().getAttribute('aria-activedescendant')).toBeNull();
    expect(field().value).toBe('exam');
    press(field(), 'ArrowDown');
    expect(q('[data-browser-suggestion]')?.getAttribute('aria-selected')).toBe('true');
    press(field(), 'Escape');
    expect(q('[data-browser-suggestion]')?.getAttribute('aria-selected')).toBe('false');
    press(field(), 'Escape');
    expect(q('[data-browser-suggestions]')).toBeNull();
    expect(field().value).toBe('exam');
    press(field(), 'Escape');
    expect(field().value).toBe(initial.url);
    expect(focusBrowserTab).not.toHaveBeenCalled();
    expect(navigateBrowser).not.toHaveBeenCalled();
  });

  it('holds the chosen sequence across other browser events without completing the address or navigating', async () => {
    await renderPanel(two);
    typeAddress('example');
    press(field(), 'ArrowUp');
    const selected = q('[data-browser-suggestion]')!;
    expect(field().getAttribute('aria-activedescendant')).toBe(selected.id);
    act(() => lastStateHandler?.({ ...two, sequence: 11, zoom: 1.2 }));
    expect(field().value).toBe('example');
    vi.mocked(focusBrowserTab).mockResolvedValueOnce({ ...second, sequence: 12 });
    press(field(), 'Enter');
    await settle();
    expect(focusBrowserTab).toHaveBeenCalledExactlyOnceWith(TAB_TWO, expect.objectContaining({ sequence: 11, tab_id: TAB_ONE }), 10);
    expect(focusBrowser).toHaveBeenCalledExactlyOnceWith({ tab_id: TAB_TWO, navigation: 8, url: second.url });
    expect(navigateBrowser).not.toHaveBeenCalled();
    expect(q('[data-browser-suggestions]')).toBeNull();
    expect(field().value).toBe(second.url);
  });

  async function clippedSuggestions() {
    const tabs = Array.from({ length: 5 }, (_, index) => ({
      ...two.tabs[1], id: 'site_' + index, url: 'https://example' + index + '.org/private',
    }));
    const page = { ...initial, tabs: [...initial.tabs, ...tabs] };
    await renderPanel(page);
    typeAddress('exam');
    const list = q('[data-browser-suggestions]')!;
    const rows = qa('[data-browser-suggestion]');
    expect(rows).toHaveLength(5);
    const view = { offset: 0, height: 58 };
    vi.spyOn(list, 'getBoundingClientRect').mockImplementation(() => new DOMRect(5, 80, 180, view.height));
    for (const [i, row] of rows.entries()) {
      vi.spyOn(row, 'getBoundingClientRect').mockImplementation(() => new DOMRect(6, 80 + i * 29 - view.offset, 178, 28));
    }
    return { page, tabs, list, rows, view };
  }

  it.each(['wheel', 'resize', 'same task'])('requires a fresh visible choice after %s clips the held browser tab', async how => {
    const { page, tabs, list, rows, view } = await clippedSuggestions();
    const resize = how === 'resize';
    if (resize) view.height = 152;
    press(field(), resize ? 'ArrowUp' : 'ArrowDown');
    expect(field().getAttribute('aria-activedescendant')).toBe(rows[resize ? 4 : 0].id);
    view.height = 58;
    if (!resize) view.offset = 87;
    if (resize) act(() => { window.dispatchEvent(new Event('resize')); });
    if (how === 'wheel') act(() => { list.dispatchEvent(new Event('scroll')); });
    if (how !== 'same task') expect(field().hasAttribute('aria-activedescendant')).toBe(false);
    for (const repeat of [false, true, false]) {
      const key = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: 'Enter', repeat });
      act(() => { field().dispatchEvent(key); });
      expect(key.defaultPrevented).toBe(true);
    }
    expect(field().getAttribute('aria-activedescendant')).toBeNull();
    expect(q('[data-browser-suggestion][aria-selected="true"]')).toBeNull();
    expect(q('[data-browser-suggestions]')).toBe(list);
    expect(document.activeElement).toBe(field());
    expect(field().value).toBe('exam');
    expect(focusBrowserTab).not.toHaveBeenCalled();
    expect(navigateBrowser).not.toHaveBeenCalled();
    act(() => lastStateHandler?.({ ...page, sequence: 11 }));
    press(field(), 'Enter');
    expect(focusBrowserTab).not.toHaveBeenCalled();
    const next = resize ? 1 : 3;
    press(field(), resize ? 'ArrowUp' : 'ArrowDown');
    expect(field().getAttribute('aria-activedescendant')).toBe(rows[next].id);
    const tab = tabs[next];
    vi.mocked(focusBrowserTab).mockResolvedValueOnce({ ...stateFor(tab.id, tab.url, tab.title), sequence: 12, navigation: 8 });
    press(field(), 'Enter');
    await settle();
    expect(focusBrowserTab).toHaveBeenCalledExactlyOnceWith(tab.id, expect.objectContaining({ sequence: 11 }), 11);
    expect(navigateBrowser).not.toHaveBeenCalled();
  });

  it('rejects a browser suggestion that moved under a held pointer and preserves explicit Go', async () => {
    const { view, rows } = await clippedSuggestions();
    const mouse = (type: string) => act(() => {
      rows[0].dispatchEvent(new MouseEvent(type, { bubbles: true, cancelable: true, detail: 1, button: 0, clientX: 12, clientY: 88 }));
    });
    mouse('mousedown');
    view.offset = 87;
    mouse('click');
    click(rows[0]);
    expect(focusBrowserTab).not.toHaveBeenCalled();
    expect(field().value).toBe('exam');
    expect(navigateBrowser).not.toHaveBeenCalled();
    typeAddress('example.org');
    vi.mocked(navigateBrowser).mockResolvedValueOnce({ ...two, navigation: 8, sequence: 11, url: 'https://example.org/' });
    click(go());
    await settle();
    expect(navigateBrowser).toHaveBeenCalledExactlyOnceWith('https://example.org/', expect.objectContaining({ tab_id: TAB_ONE }));
  });

  it('does not re-arm the same suggestion by scrolling it back but unlocks the address after editing', async () => {
    const { view, list } = await clippedSuggestions();
    press(field(), 'ArrowDown');
    for (const offset of [50, 0]) {
      view.offset = offset;
      act(() => { list.dispatchEvent(new Event('scroll')); });
    }
    for (const modifiers of [{}, { shiftKey: true }, { altKey: true }, { ctrlKey: true }, { metaKey: true }]) {
      const key = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: 'Enter', ...modifiers });
      act(() => { field().dispatchEvent(key); });
      expect(key.defaultPrevented).toBe(true);
    }
    expect(field().getAttribute('aria-activedescendant')).toBeNull();
    expect(focusBrowserTab).not.toHaveBeenCalled();
    typeAddress('example0.org');
    const enter = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: 'Enter' });
    act(() => { field().dispatchEvent(enter); });
    expect(enter.defaultPrevented).toBe(false);
    expect(focusBrowserTab).not.toHaveBeenCalled();
  });

  it('does not fall back to Go on a vanished selection and preserves the draft on native rejection', async () => {
    await renderPanel(two);
    typeAddress('example');
    press(field(), 'ArrowDown');
    act(() => lastStateHandler?.({ ...initial, sequence: 11 }));
    const enter = new KeyboardEvent('keydown', { key: 'Enter', cancelable: true, bubbles: true });
    act(() => { field().dispatchEvent(enter); });
    expect(enter.defaultPrevented).toBe(true);
    expect(focusBrowserTab).not.toHaveBeenCalled();
    expect(navigateBrowser).not.toHaveBeenCalled();
    expect(field().value).toBe('example');
    act(() => lastStateHandler?.({ ...two, sequence: 12 }));
    typeAddress('example.org');
    vi.mocked(focusBrowserTab).mockRejectedValueOnce(new Error('private/secret'));
    click(q('[data-browser-suggestion]')!);
    await settle();
    expect(focusBrowserTab).toHaveBeenCalledExactlyOnceWith(TAB_TWO, expect.objectContaining({ sequence: 12 }), 12);
    expect(q('[data-browser-notice]')?.textContent).toContain('That tab changed');
    expect(container.textContent).not.toContain('private/secret');
    expect(document.activeElement).toBe(field());
    expect(field().value).toBe('example.org');
    expect(focusBrowser).not.toHaveBeenCalled();
    typeAddress('example');
    expect(q('[data-browser-notice]')).toBeNull();
    expect(q('[data-browser-suggestion]')).not.toBeNull();
  });

  it('keeps IME, Go, and user-directed focus separate from selecting a tab', async () => {
    await renderPanel(two);
    typeAddress('ex');
    act(() => { field().dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
    typeAddress('exa');
    press(field(), 'ArrowDown', { isComposing: true });
    press(field(), 'Enter', { isComposing: true });
    expect(q('[data-browser-suggestions]')).toBeNull();
    act(() => { field().dispatchEvent(new CompositionEvent('compositionend', { bubbles: true })); });
    expect(q('[data-browser-suggestions]')).not.toBeNull();
    act(() => { window.dispatchEvent(new Event('blur')); });
    expect(q('[data-browser-suggestions]')).toBeNull();
    typeAddress('example.org');
    expect(focusBrowserTab).not.toHaveBeenCalled();
    let done!: (state: BrowserState) => void;
    vi.mocked(focusBrowserTab).mockReturnValueOnce(new Promise((resolve) => { done = resolve; }));
    const row = q('[data-browser-suggestion]')!;
    const down = new MouseEvent('mousedown', { button: 0, cancelable: true, bubbles: true });
    act(() => { row.dispatchEvent(down); });
    expect(down.defaultPrevented).toBe(true);
    act(() => { row.dispatchEvent(new MouseEvent('click', { button: 0, detail: 1, bubbles: true })); });
    click(go());
    expect(navigateBrowser).not.toHaveBeenCalled();
    act(() => { toggle().focus(); });
    await act(async () => done(second));
    expect(focusBrowserTab).toHaveBeenCalledTimes(1);
    expect(document.activeElement).toBe(toggle());
    expect(focusBrowser).not.toHaveBeenCalled();
  });

  it('Go navigates to the typed site even while the list offers a different page from it', async () => {
    await renderPanel(two);
    typeAddress('example.org');
    expect(q('[data-browser-suggestions]')).not.toBeNull();
    vi.mocked(navigateBrowser).mockResolvedValueOnce({ ...two, sequence: 11, navigation: 8, url: 'https://example.org/' });
    click(go());
    await settle();
    expect(navigateBrowser).toHaveBeenCalledExactlyOnceWith('https://example.org/', expect.objectContaining({ tab_id: TAB_ONE }));
    expect(focusBrowserTab).not.toHaveBeenCalled();
  });

  it('submits the edited URL through Go on pointer and keyboard and binds page focus to the reply', async () => {
    await renderPanel(initial);
    edit();
    const down = new MouseEvent('mousedown', { button: 0, cancelable: true, bubbles: true });
    act(() => { go().dispatchEvent(down); });
    expect(down.defaultPrevented).toBe(true);
    act(() => go().focus());
    expect(field().value).toBe(draft);
    vi.mocked(navigateBrowser).mockResolvedValueOnce({ ...initial, url: draft, loading: true, sequence: 11, navigation: 8 });
    click(go());
    await settle();
    expect(navigateBrowser).toHaveBeenCalledExactlyOnceWith(draft, {
      tab_id: TAB_ONE, navigation: 7, sequence: 10, url: initial.url, page_open: true, loading: false,
    });
    expect(focusBrowser).toHaveBeenCalledExactlyOnceWith({ tab_id: TAB_ONE, navigation: 8, url: draft });
  });

  it('retains the draft across a tab switch but requires a separate review and submission', async () => {
    await renderPanel(initial);
    edit();
    act(() => lastStateHandler?.(second));
    expect(field().value).toBe(draft);
    expect([field().selectionStart, field().selectionEnd]).toEqual([8, 15]);
    expect(go().getAttribute('aria-disabled')).toBe('true');
    expect(q('[data-browser-address-review]')?.textContent).toContain('page changed');
    click(go());
    expect(navigateBrowser).not.toHaveBeenCalled();
    const keep = q('[data-browser-keep-address]') as HTMLButtonElement;
    press(field(), 'Tab');
    expect(document.activeElement).toBe(keep);
    expect(field().value).toBe(draft);
    click(keep);
    expect(navigateBrowser).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(field());
    expect([field().selectionStart, field().selectionEnd]).toEqual([0, draft.length]);
    expect(q('[data-browser-address-review]')).toBeNull();
    vi.mocked(navigateBrowser).mockResolvedValueOnce({ ...second, url: draft, sequence: 12, navigation: 9 });
    click(go());
    await settle();
    expect(navigateBrowser).toHaveBeenCalledExactlyOnceWith(draft, {
      tab_id: TAB_TWO, navigation: 8, sequence: 11, url: second.url, page_open: true, loading: false,
    });
  });

  it('cannot submit after same-URL reload, a batched round trip or a continued IME composition', async () => {
    await renderPanel(two);
    edit();
    act(() => {
      lastStateHandler?.({ ...two, active_tab_id: TAB_TWO, sequence: 11 });
      lastStateHandler?.({ ...two, sequence: 12 });
    });
    click(go());
    expect(navigateBrowser).not.toHaveBeenCalled();
    expect(q('[data-browser-address-review]')).not.toBeNull();
    click(q('[data-browser-keep-address]')!);
    act(() => {
      field().dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
      lastStateHandler?.({ ...two, sequence: 13, navigation: 8 });
    });
    click(q('[data-browser-keep-address]')!);
    click(go());
    act(() => {
      field().dispatchEvent(new CompositionEvent('compositionend', { bubbles: true }));
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(field(), draft + '/more');
      field().dispatchEvent(new Event('input', { bubbles: true }));
    });
    click(go());
    expect(navigateBrowser).not.toHaveBeenCalled();
    expect(field().value).toBe(draft + '/more');
    press(field(), 'Escape');
    expect(field().value).toBe(two.url);
    expect(q('[data-browser-address-review]')).toBeNull();
  });

  it('follows a changed page in a focused pristine field and protects an IME draft before the first input', async () => {
    await renderPanel(initial);
    act(() => field().focus());
    act(() => lastStateHandler?.(second));
    expect(field().value).toBe(second.url);
    expect(q('[data-browser-address-review]')).toBeNull();
    act(() => {
      field().dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
      lastStateHandler?.({ ...initial, sequence: 12 });
    });
    expect(field().value).toBe(second.url);
    expect(q('[data-browser-address-review]')).not.toBeNull();
    act(() => { field().dispatchEvent(new CompositionEvent('compositionend', { bubbles: true })); });
    click(go());
    expect(navigateBrowser).not.toHaveBeenCalled();
  });

  it('accepts local :port input with the original sequence across loading and title changes', async () => {
    await renderPanel({ ...initial, loading: true });
    function type(value: string) {
      act(() => {
        field().focus();
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(field(), value);
        field().dispatchEvent(new Event('input', { bubbles: true }));
      });
    }
    type(':8080@example.com');
    click(go());
    await settle();
    expect(navigateBrowser).not.toHaveBeenCalled();
    type(':5173/app#top');
    act(() => lastStateHandler?.({ ...initial, title: 'Ready', sequence: 11 }));
    expect(q('[data-browser-address-review]')).toBeNull();
    const url = 'http://localhost:5173/app#top';
    vi.mocked(navigateBrowser).mockResolvedValueOnce({ ...initial, url, sequence: 12, navigation: 8 });
    click(go());
    await settle();
    expect(navigateBrowser).toHaveBeenCalledExactlyOnceWith(url, {
      tab_id: TAB_ONE, navigation: 7, sequence: 10, url: initial.url, page_open: true, loading: false,
    });
    expect(field().value).toBe(url);
  });

  it('protects a rejected address from automatic retry after an intervening native event', async () => {
    await renderPanel(initial);
    edit();
    let fail!: (reason: unknown) => void;
    vi.mocked(navigateBrowser).mockReturnValueOnce(new Promise((_, reject) => { fail = reject; }));
    click(go());
    act(() => lastStateHandler?.(second));
    await act(async () => fail(new Error('Request for a different tab')));
    expect(field().value).toBe(draft);
    expect(container.textContent).not.toContain('Request for a different tab');
    expect(q('[data-browser-address-review]')).not.toBeNull();
    click(go());
    expect(navigateBrowser).toHaveBeenCalledTimes(1);
    expect(focusBrowser).not.toHaveBeenCalled();
    act(() => toggle().focus());
    expect(field().value).toBe(second.url);
  });

  it('requires review on a rejected owner and leaves newer input untouched', async () => {
    await renderPanel(initial);
    edit();
    vi.mocked(navigateBrowser).mockRejectedValueOnce(new Error('Page changed'));
    click(go());
    await settle();
    expect(field().value).toBe(draft);
    expect(q('[data-browser-address-review]')?.textContent).toContain('Review');
    click(go());
    expect(navigateBrowser).toHaveBeenCalledTimes(1);
    click(q('[data-browser-keep-address]')!);
    let fail!: (reason: unknown) => void;
    vi.mocked(navigateBrowser).mockReturnValueOnce(new Promise((_, reject) => { fail = reject; }));
    click(go());
    act(() => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(field(), ':4000');
      field().dispatchEvent(new Event('input', { bubbles: true }));
    });
    await act(async () => fail(new Error('Old operation failed')));
    expect(field().value).toBe(':4000');
    expect(q('[data-browser-address-review]')).toBeNull();
    expect(container.textContent).not.toContain('Old operation failed');
  });

  it('preserves the draft and selection through edit-menu blur and native horizontal scroll', async () => {
    await renderPanel(initial);
    edit();
    context();
    expect(menu()?.dataset.contextMenu).toBe('context-menu-edit');
    expect(field().value).toBe(draft);
    act(() => { field().dispatchEvent(new Event('scroll')); });
    expect(menu()?.contains(document.activeElement)).toBe(true);
    click(menu()!.querySelector('[data-menu-item="copy"]')!);
    await settle();
    expect(clipboard.copyToClipboard).toHaveBeenCalledExactlyOnceWith('example', expect.any(Function));
    expect(field().value).toBe(draft);
    expect(document.activeElement).toBe(field());
    expect([field().selectionStart, field().selectionEnd]).toEqual([8, 15]);
    const current = vi.mocked(clipboard.copyToClipboard).mock.calls[0][1];
    expect(current?.()).toBe(true);
    field().type = 'password';
    expect(current?.()).toBe(false);
    field().type = 'text';
    expect(current?.()).toBe(true);
    press(field(), 'Escape');
    expect(current?.()).toBe(false);
    expect(field().value).toBe(initial.url);
    expect(navigateBrowser).not.toHaveBeenCalled();
  });

  it('cuts the draft even when the clipboard fallback briefly focuses a temporary textarea', async () => {
    await renderPanel(initial);
    edit();
    context();
    vi.mocked(clipboard.copyToClipboard).mockImplementationOnce(async (_value, current) => {
      expect(current?.()).toBe(true);
      const temporary = document.createElement('textarea');
      document.body.append(temporary);
      temporary.focus();
      temporary.remove();
      return true;
    });
    click(menu()!.querySelector('[data-menu-item="cut"]')!);
    await settle();
    expect(clipboard.copyToClipboard).toHaveBeenCalledExactlyOnceWith('example', expect.any(Function));
    expect(field().value).toBe('https://.org/another-draft');
    expect(vi.mocked(clipboard.copyToClipboard).mock.calls[0][1]?.()).toBe(false);
    expect(document.activeElement).toBe(field());
  });

  it.each(['editor', 'navigation', 'tab', 'scope', 'hidden'])(
    'retires a delayed address Paste after a change of %s', async (reason) => {
      await renderPanel(initial, { quoteScope: 'chat-A' });
      edit();
      context();
      let finish!: (text: string) => void;
      const read = vi.spyOn(clipboard, 'readClipboardText').mockImplementationOnce(
        () => new Promise<string>((resolve) => { finish = resolve; }),
      );
      const other = document.createElement('textarea');
      other.value = 'Unrelated';
      document.body.append(other);
      try {
        expect(read).not.toHaveBeenCalled();
        click(menu()!.querySelector('[data-menu-item="paste"]')!);
        expect(read).toHaveBeenCalledExactlyOnceWith(expect.any(Function));
        const current = read.mock.calls[0][0]!;
        expect(current()).toBe(true);
        await act(async () => {
          if (reason === 'editor') other.focus();
          if (reason === 'navigation') lastStateHandler?.({ ...initial, sequence: 11, navigation: 8 });
          if (reason === 'tab') lastStateHandler?.(second);
          if (reason === 'scope' || reason === 'hidden') root.render(createElement(BrowserPanel, {
            active: reason === 'scope', open: reason === 'scope', onClose: vi.fn(),
            quoteScope: reason === 'scope' ? 'chat-B' : 'chat-A',
          }));
        });
        await settle();
        const before = field()?.value;
        const focus = document.activeElement;
        await act(async () => finish('Never insert this'));
        await settle();
        expect(field()?.value).toBe(before);
        expect(current()).toBe(false);
        expect(other.value).toBe('Unrelated');
        expect(document.activeElement).toBe(focus);
        expect(navigateBrowser).not.toHaveBeenCalled();
      } finally {
        other.remove();
      }
    },
  );

  it.each(['navigate', 'switch-back'])('rejects stale fallback in the same native event batch (%s)', async (action) => {
    await renderPanel(initial);
    edit();
    context();
    let finish!: (text: string) => void;
    const read = vi.spyOn(clipboard, 'readClipboardText').mockImplementationOnce(
      () => new Promise<string>((resolve) => { finish = resolve; }),
    );
    click(menu()!.querySelector('[data-menu-item="paste"]')!);
    const current = read.mock.calls[0][0]!;
    expect(current()).toBe(true);
    let validInBatch = true;
    act(() => {
      if (action === 'navigate') lastStateHandler?.({ ...initial, sequence: 11, navigation: 8 });
      else {
        lastStateHandler?.(second);
        lastStateHandler?.({ ...initial, sequence: 12 });
      }
      validInBatch = current();
    });
    await act(async () => finish('unrelated'));
    expect(validInBatch).toBe(false);
    expect(field().value).toBe(draft);
  });

  it('allows a new address Paste after switching back and receiving a title-only update', async () => {
    await renderPanel(initial);
    act(() => {
      lastStateHandler?.(second);
      lastStateHandler?.({ ...initial, sequence: 12 });
    });
    await settle();
    edit();
    context();
    let finish!: (text: string) => void;
    const read = vi.spyOn(clipboard, 'readClipboardText').mockImplementationOnce(
      () => new Promise<string>((resolve) => { finish = resolve; }),
    );
    click(menu()!.querySelector('[data-menu-item="paste"]')!);
    expect(read).toHaveBeenCalledExactlyOnceWith(expect.any(Function));
    act(() => lastStateHandler?.({ ...initial, sequence: 13, title: 'Same page' }));
    await settle();
    expect(read.mock.calls[0][0]!()).toBe(true);
    await act(async () => finish('fresh'));
    expect(field().value).toBe('https://fresh.org/another-draft');
    expect(document.activeElement).toBe(field());
    expect(navigateBrowser).not.toHaveBeenCalled();
  });

  it.each(['copy', 'cut'])('rejects a delayed %s after navigation retains the address selection', async (action) => {
    await renderPanel(initial);
    edit();
    context();
    let finish!: (success: boolean) => void;
    vi.mocked(clipboard.copyToClipboard).mockImplementationOnce(
      () => new Promise<boolean>((resolve) => { finish = resolve; }),
    );
    click(menu()!.querySelector('[data-menu-item="' + action + '"]')!);
    expect(clipboard.copyToClipboard).toHaveBeenCalledExactlyOnceWith('example', expect.any(Function));
    const current = vi.mocked(clipboard.copyToClipboard).mock.calls[0][1]!;
    expect(current()).toBe(true);
    act(() => lastStateHandler?.({ ...initial, sequence: 11, navigation: 8 }));
    await settle();
    expect([field().value, field().selectionStart, field().selectionEnd]).toEqual([draft, 8, 15]);
    expect(current()).toBe(false);
    const focus = document.activeElement;
    await act(async () => finish(action === 'cut'));
    expect(document.activeElement).toBe(focus);
    expect(field().value).toBe(draft);
    expect(navigateBrowser).not.toHaveBeenCalled();
  });

  it('does not retry a denied native clipboard read on a new address owner with the same text', async () => {
    await renderPanel(initial);
    const native = Object.getOwnPropertyDescriptor(window, '__TAURI_INTERNALS__');
    const api = Object.getOwnPropertyDescriptor(navigator, 'clipboard');
    let deny!: () => void;
    const invoke = vi.fn(() => new Promise((_, reject) => { deny = () => reject(new Error('denied')); }));
    const readText = vi.fn().mockResolvedValue('unrelated');
    try {
      Object.defineProperty(window, '__TAURI_INTERNALS__', { value: { invoke }, configurable: true });
      Object.defineProperty(navigator, 'clipboard', { value: { readText }, configurable: true });
      edit();
      context();
      expect(invoke).not.toHaveBeenCalled();
      click(menu()!.querySelector('[data-menu-item="paste"]')!);
      expect(invoke).toHaveBeenCalledExactlyOnceWith('read_clipboard_text', {}, undefined);
      act(() => lastStateHandler?.({ ...initial, sequence: 11, navigation: 8 }));
      await settle();
      expect([field().value, field().selectionStart, field().selectionEnd]).toEqual([draft, 8, 15]);
      await act(async () => deny());
      expect(readText).not.toHaveBeenCalled();
      expect(field().value).toBe(draft);
      expect(navigateBrowser).not.toHaveBeenCalled();
    } finally {
      if (native) Object.defineProperty(window, '__TAURI_INTERNALS__', native);
      else Reflect.deleteProperty(window, '__TAURI_INTERNALS__');
      if (api) Object.defineProperty(navigator, 'clipboard', api);
      else Reflect.deleteProperty(navigator, 'clipboard');
    }
  });

  it.each(['copy', 'cut'])('leaves a newly focused editor alone after delayed address %s', async (action) => {
    await renderPanel(initial);
    edit();
    context();
    let complete!: (ok: boolean) => void;
    vi.mocked(clipboard.copyToClipboard).mockImplementationOnce(
      () => new Promise<boolean>((resolve) => { complete = resolve; }),
    );
    click(menu()!.querySelector('[data-menu-item="' + action + '"]')!);
    expect(clipboard.copyToClipboard).toHaveBeenCalledExactlyOnceWith('example', expect.any(Function));
    const current = vi.mocked(clipboard.copyToClipboard).mock.calls[0][1];
    expect(current?.()).toBe(true);
    const other = document.createElement('textarea');
    document.body.append(other);
    try {
      await act(async () => other.focus());
      expect(current?.()).toBe(false);
      await act(async () => complete(action === 'cut'));
      await settle();
      expect(document.activeElement).toBe(other);
      expect(field().value).toBe(initial.url);
      expect(navigateBrowser).not.toHaveBeenCalled();
    } finally {
      other.remove();
    }
  });

  it('dismisses on ancestor scroll, wheel, or a detached input and reverts on leaving the editor', async () => {
    await renderPanel(initial);
    edit();
    context();
    act(() => { field().parentElement!.dispatchEvent(new Event('scroll')); });
    expect(menu()).toBeNull();
    act(() => toggle().focus());
    await settle();
    expect(field().value).toBe(initial.url);
    edit();
    context();
    act(() => { field().dispatchEvent(new WheelEvent('wheel', { bubbles: true })); });
    expect(menu()).toBeNull();
    context();
    const owner = field();
    expect(menu()).not.toBeNull();
    container.remove();
    act(() => { window.dispatchEvent(new Event('scroll')); });
    expect(owner.isConnected).toBe(false);
    expect(menu()).toBeNull();
    document.body.appendChild(container);
  });

  it('copies only an explicit resting URL and retires menus on navigation, hide and unmount', async () => {
    await renderPanel(initial);
    context();
    expect(menu()?.dataset.contextMenu).toBe('browser-address-menu');
    expect(clipboard.copyToClipboard).not.toHaveBeenCalled();
    click(menu()!.querySelector('[data-menu-item="copy-url"]')!);
    await settle();
    expect(clipboard.copyToClipboard).toHaveBeenCalledExactlyOnceWith(initial.url);
    context();
    const stale = getContextMenuRequest()!.sections[0].items[0];
    act(() => lastStateHandler?.({ ...initial, sequence: 11, navigation: 8 }));
    expect(menu()).toBeNull();
    await stale.onSelect();
    expect(clipboard.copyToClipboard).toHaveBeenCalledTimes(1);
    context();
    act(() => root.render(createElement(BrowserPanel, { active: false, open: false, onClose: vi.fn() })));
    expect(menu()).toBeNull();
    act(() => root.render(createElement(BrowserPanel, { active: true, open: true, onClose: vi.fn() })));
    context();
    expect(menu()).not.toBeNull();
    act(() => root.render(null));
    expect(menu()).toBeNull();
  });

  it('keeps a blank or unavailable address on the field editing menu', async () => {
    await renderPanel({ ...initial, page_open: false, url: '' });
    context();
    expect(menu()?.dataset.contextMenu).toBe('context-menu-edit');
    expect(clipboard.copyToClipboard).not.toHaveBeenCalled();
  });

  it('never hands focus to an inactive close, an unexpected switch or a superseded user gesture', async () => {
    await renderPanel(two);
    edit();
    vi.mocked(closeBrowserTab).mockResolvedValueOnce({ ...initial, sequence: 11 });
    click(q('[data-browser-tab-close="' + TAB_TWO + '"]')!);
    await settle();
    expect(focusBrowser).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(field());
    expect(field().value).toBe(draft);
    press(field(), 'Escape');
    act(() => lastStateHandler?.({ ...two, sequence: 12 }));
    vi.mocked(focusBrowserTab).mockResolvedValueOnce({ ...two, sequence: 13 });
    click(q('[data-browser-tab="' + TAB_TWO + '"]')!);
    await settle();
    expect(focusBrowser).not.toHaveBeenCalled();
    let done!: (state: BrowserState) => void;
    vi.mocked(focusBrowserTab).mockReturnValueOnce(new Promise((resolve) => { done = resolve; }));
    click(q('[data-browser-tab="' + TAB_TWO + '"]')!);
    act(() => toggle().focus());
    await act(async () => done({ ...second, sequence: 14 }));
    expect(document.activeElement).toBe(toggle());
    expect(field().value).toBe(second.url);
    expect(focusBrowser).not.toHaveBeenCalled();
  });

  it('hands focus to the expected visible neighbour after an active close only', async () => {
    await renderPanel(two);
    vi.mocked(closeBrowserTab).mockResolvedValueOnce(second);
    click(q('[data-browser-tab-close="' + TAB_ONE + '"]')!);
    await settle();
    expect(focusBrowser).toHaveBeenCalledExactlyOnceWith({ tab_id: TAB_TWO, navigation: 8, url: second.url });
  });
});
