// @vitest-environment jsdom
// T76 DOM tests for the Browser dock diagnostics sheet.
//
// Suite A drives the presentational <BrowserDiagnostics> directly: counts and
// error badges, newest-first rows, level/status colours via data attributes,
// filters, empty states, keyboard tabs, callbacks and literal-text rendering of
// untrusted page data.
//
// Suite B drives the real <BrowserPanel> with a mocked Tauri contract: the
// Diagnostics toggle opens the sheet, both commands are read with the full
// ring-buffer limits, Clear/Refresh call the right commands, Escape/toggle
// close it (then Escape closes the panel), a browser-state tab switch re-reads
// the new tab, polling runs ~1 s only while open, and the sheet is a sibling
// after `.browser-content` (the element whose rect drives the native frame).
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { BrowserDiagnostics, type BrowserDiagnosticsProps } from '../components/BrowserDiagnostics';
import { BrowserPanel } from '../components/BrowserHost';
import {
  buildBrowserHar,
  exportBrowserHar,
  readBrowserConsole,
  readBrowserNetwork,
  getBrowserState,
  listenBrowserState,
  listenBrowserShowPanel,
  pickBrowserHarPath,
  setBrowserBounds,
  type BrowserConsoleDiagnostics,
  type BrowserNetworkDiagnostics,
  type BrowserState,
} from '../contract';
import { copyToClipboard } from '../lib/clipboard';

vi.mock('../lib/tauri', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../lib/tauri')>();
  return { ...actual, isTauri: () => true };
});

vi.mock('../lib/clipboard', () => ({
  copyToClipboard: vi.fn(),
}));

vi.mock('../contract', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../contract')>();
  return {
    ...actual,
    getBrowserState: vi.fn(),
    listenBrowserState: vi.fn(),
    listenBrowserShowPanel: vi.fn(),
    setBrowserBounds: vi.fn(),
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
    clearBrowserSelection: vi.fn(),
    readBrowserConsole: vi.fn(),
    readBrowserNetwork: vi.fn(),
    buildBrowserHar: vi.fn(),
    exportBrowserHar: vi.fn(),
    pickBrowserHarPath: vi.fn(),
  };
});

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const T0 = new Date(2026, 0, 2, 3, 4, 5).getTime();

const CONSOLE_DIAG: BrowserConsoleDiagnostics = {
  kind: 'console',
  tabId: 'tab_1',
  url: 'http://127.0.0.1:3000/fixture',
  title: 'Fixture',
  instrumented: true,
  total: 5,
  matched: 5,
  returned: 5,
  errors: 2,
  dropped: 1,
  truncated: false,
  entries: [
    {
      id: 'c1',
      seq: 1,
      level: 'log',
      text: 'ready <b>bold</b>',
      timestamp: T0,
      source: 'http://127.0.0.1:3000/app.js',
      line: 10,
    },
    { id: 'c2', seq: 2, level: 'info', text: 'info line', timestamp: T0 + 20 },
    { id: 'c3', seq: 3, level: 'warn', text: 'warn line', timestamp: T0 + 40 },
    {
      id: 'c4',
      seq: 4,
      level: 'error',
      text: 'Error: boom',
      timestamp: T0 + 60,
      stack: 'Error: boom\n    at app.js:10',
    },
    {
      id: 'c5',
      seq: 5,
      level: 'exception',
      text: 'Uncaught Error: crash <img src=x onerror="window.__t76pwn=1">',
      timestamp: T0 + 80,
      source: 'http://127.0.0.1:3000/app.js?token=REDACTED',
      line: 12,
      stack: 'Error: crash\n    at app.js:12',
    },
  ],
};

const NETWORK_DIAG: BrowserNetworkDiagnostics = {
  kind: 'network',
  tabId: 'tab_1',
  url: 'http://127.0.0.1:3000/fixture',
  title: 'Fixture',
  instrumented: true,
  total: 5,
  matched: 5,
  returned: 5,
  errors: 3,
  dropped: 0,
  truncated: false,
  entries: [
    {
      id: 'n1',
      seq: 1,
      kind: 'fetch',
      method: 'GET',
      url: 'http://127.0.0.1:3000/api/ok?token=REDACTED',
      status: 200,
      ok: true,
      durationMs: 12,
      sizeBytes: 34,
      startedAt: T0,
      pending: false,
      sizeCapped: false,
      contentType: 'application/json',
      bodySnippet: '{"ok":true,"token":"REDACTED"}',
      bodyTruncated: false,
      bodyBytes: 29,
    },
    {
      id: 'n2',
      seq: 2,
      kind: 'xhr',
      method: 'POST',
      url: 'http://127.0.0.1:3000/api/missing',
      status: 404,
      ok: false,
      durationMs: 5,
      sizeBytes: 12,
      startedAt: T0 + 20,
      pending: false,
      sizeCapped: false,
      contentType: 'text/plain',
      bodySnippet: 'not found',
      bodyTruncated: false,
      bodyBytes: 9,
    },
    {
      id: 'n3',
      seq: 3,
      kind: 'fetch',
      method: 'GET',
      url: 'http://127.0.0.1:3000/api/reset',
      status: 0,
      ok: false,
      durationMs: 3,
      sizeBytes: 0,
      startedAt: T0 + 40,
      pending: false,
      error: 'TypeError: Failed to fetch',
      sizeCapped: false,
    },
    {
      id: 'n4',
      seq: 4,
      kind: 'resource',
      method: 'GET',
      url: 'http://127.0.0.1:3000/missing.png',
      status: 0,
      ok: false,
      durationMs: 0,
      sizeBytes: 0,
      startedAt: T0 + 60,
      pending: false,
      error: 'Resource failed to load (image)',
      resourceType: 'image',
      sizeCapped: false,
      contentType: 'image/png',
      bodySkipped: 'not-text',
    },
    {
      id: 'n5',
      seq: 5,
      kind: 'fetch',
      method: 'GET',
      url: 'http://127.0.0.1:3000/api/slow',
      status: 0,
      ok: false,
      durationMs: 0,
      sizeBytes: 0,
      startedAt: T0 + 80,
      pending: true,
      sizeCapped: false,
    },
  ],
};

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

function select(node: HTMLSelectElement, value: string): void {
  act(() => {
    node.value = value;
    node.dispatchEvent(new Event('change', { bubbles: true }));
  });
}

async function settle(rounds = 6): Promise<void> {
  if (container.querySelector('[data-browser-pending]')) {
    await act(async () => { await vi.dynamicImportSettled(); });
  }
  for (let i = 0; i < rounds; i += 1) {
    await act(async () => {
      await Promise.resolve();
    });
  }
}

function diag(selector: string): HTMLElement | null {
  return container.querySelector<HTMLElement>(selector);
}

function diagAll(selector: string): HTMLElement[] {
  return Array.from(container.querySelectorAll<HTMLElement>(selector));
}

function renderSheet(props: Partial<BrowserDiagnosticsProps> = {}) {
  const callbacks = {
    onRefresh: vi.fn(),
    onClear: vi.fn(),
    onClose: vi.fn(),
    onExportHar: vi.fn(),
    onCopyHar: vi.fn(),
  };
  act(() => {
    root.render(
      createElement(BrowserDiagnostics, {
        consoleData: CONSOLE_DIAG,
        networkData: NETWORK_DIAG,
        loading: false,
        error: '',
        ...callbacks,
        ...props,
      }),
    );
  });
  return callbacks;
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
  delete (window as unknown as { __t76pwn?: unknown }).__t76pwn;
});

describe('BrowserDiagnostics — console & network sheet', () => {
  it('preserves keyboard focus on Clear during a poll without dispatching stale actions', () => {
    renderSheet();
    const clear = diag('[data-browser-diag-clear]') as HTMLButtonElement;
    act(() => clear.focus());
    const busy = renderSheet({ loading: true });
    expect(document.activeElement).toBe(clear);
    expect(clear.disabled).toBe(false);
    expect(clear.getAttribute('aria-disabled')).toBe('true');
    click(clear);
    expect(busy.onClear).not.toHaveBeenCalled();
    const ready = renderSheet();
    expect(document.activeElement).toBe(clear);
    expect(clear.getAttribute('aria-disabled')).toBeNull();
    click(clear);
    expect(ready.onClear).toHaveBeenCalledExactlyOnceWith('console');
  });

  it('shows counts, error badges, newest-first rows, level tags, source/time and stack', () => {
    renderSheet();
    // Tabs + badges: total and error counts for both streams.
    expect(diag('[data-browser-diag-count="console"]')?.textContent).toBe('5');
    expect(diag('[data-browser-diag-error-count="console"]')?.textContent).toBe('2');
    expect(diag('[data-browser-diag-count="network"]')?.textContent).toBe('5');
    expect(diag('[data-browser-diag-error-count="network"]')?.textContent).toBe('3');
    expect(diag('[data-browser-diag-tab="console"]')?.getAttribute('aria-selected')).toBe('true');
    expect(diag('[data-browser-diag-panel="console"]')).not.toBeNull();
    expect(diag('[data-browser-diag-summary="console"]')?.textContent).toBe(
      '5 messages · 2 errors · 1 dropped',
    );

    const rows = diagAll('[data-browser-diag-row="console"]');
    expect(rows.map((row) => row.getAttribute('data-browser-diag-id'))).toEqual([
      'c5',
      'c4',
      'c3',
      'c2',
      'c1',
    ]);
    expect(rows.map((row) => row.getAttribute('data-browser-diag-level'))).toEqual([
      'exception',
      'error',
      'warn',
      'info',
      'log',
    ]);
    // Level icon/colour classes + tags + messages.
    expect(rows[0].classList.contains('is-exception')).toBe(true);
    expect(rows[0].querySelector('.browser-diag-tag')?.textContent).toBe('EXCEPTION');
    expect(rows[0].querySelector('.browser-diag-message')?.textContent).toContain(
      'Uncaught Error: crash',
    );
    expect(rows[0].querySelector('.browser-diag-source')?.textContent).toBe(
      'http://127.0.0.1:3000/app.js?token=REDACTED:12',
    );
    expect(rows[1].querySelector('.browser-diag-tag')?.textContent).toBe('ERROR');
    expect(rows[2].querySelector('.browser-diag-tag')?.textContent).toBe('WARN');
    expect(rows[3].querySelector('.browser-diag-tag')?.textContent).toBe('INFO');
    expect(rows[4].querySelector('.browser-diag-tag')?.textContent).toBe('LOG');
    expect(rows[4].querySelector('.browser-diag-source')?.textContent).toBe(
      'http://127.0.0.1:3000/app.js:10',
    );
    // Time is a local HH:MM:SS clock; every row has one.
    for (const row of rows) {
      expect(row.querySelector('.browser-diag-time')?.textContent).toMatch(
        /^\d{2}:\d{2}:\d{2}$/,
      );
    }
    // Stack traces live in a keyboard-accessible <details>.
    expect(rows[0].querySelector('details.browser-diag-stack summary')?.textContent).toBe('Stack');
    expect(rows[0].querySelector('details.browser-diag-stack pre')?.textContent).toContain(
      'at app.js:12',
    );
    expect(rows[2].querySelector('details')).toBeNull();
  });

  it('renders untrusted page text literally — never as HTML and never executing it', () => {
    renderSheet();
    const rows = diagAll('[data-browser-diag-row="console"]');
    const first = rows[0];
    // The literal markup is visible text; no element was created from it.
    expect(first.querySelector('.browser-diag-message')?.textContent).toContain(
      '<img src=x onerror="window.__t76pwn=1">',
    );
    expect(first.querySelector('img')).toBeNull();
    expect(first.querySelector('b')).toBeNull();
    expect(diag('[data-browser-diag-list="console"] img')).toBeNull();
    expect((window as unknown as { __t76pwn?: unknown }).__t76pwn).toBeUndefined();
    // The log message's <b> text also stays literal (no bold element).
    expect(diagAll('[data-browser-diag-row="console"] b')).toEqual([]);
    // No anchors are created for untrusted URLs either.
    click(diag('[data-browser-diag-tab="network"]') as HTMLElement);
    expect(diag('[data-browser-diag-list="network"] a')).toBeNull();
    expect(diag('[data-browser-diag-list="network"] img')).toBeNull();
  });

  it('filters console entries by Errors/All and exact level, with filtered empty copy', () => {
    renderSheet();
    const all = diag('[data-browser-diag-filter="all"]') as HTMLElement;
    const errors = diag('[data-browser-diag-filter="errors"]') as HTMLElement;
    expect(all.getAttribute('aria-pressed')).toBe('true');
    expect(errors.getAttribute('aria-pressed')).toBe('false');

    click(errors);
    expect(errors.getAttribute('aria-pressed')).toBe('true');
    expect(all.getAttribute('aria-pressed')).toBe('false');
    expect(
      diagAll('[data-browser-diag-row="console"]').map((row) =>
        row.getAttribute('data-browser-diag-id'),
      ),
    ).toEqual(['c5', 'c4']);
    // Badges keep reflecting the whole buffer, not the filtered view.
    expect(diag('[data-browser-diag-count="console"]')?.textContent).toBe('5');
    expect(diag('[data-browser-diag-error-count="console"]')?.textContent).toBe('2');

    const levelSelect = diag('[data-browser-diag-level-select]') as HTMLSelectElement;
    expect(levelSelect.getAttribute('aria-label')).toBe('Console level');
    select(levelSelect, 'warn');
    expect(
      diagAll('[data-browser-diag-row="console"]').map((row) =>
        row.getAttribute('data-browser-diag-level'),
      ),
    ).toEqual(['warn']);
    expect(errors.getAttribute('aria-pressed')).toBe('false');

    select(levelSelect, 'debug');
    expect(diagAll('[data-browser-diag-row="console"]')).toEqual([]);
    expect(diag('[data-browser-diag-empty="console"]')?.textContent).toContain(
      'No console messages match this filter.',
    );

    click(all);
    expect(diagAll('[data-browser-diag-row="console"]')).toHaveLength(5);
    select(levelSelect, 'info');
    expect(diagAll('[data-browser-diag-row="console"]')).toHaveLength(1);
    expect(diag('[data-browser-diag-row="console"]')?.getAttribute('data-browser-diag-level')).toBe(
      'info',
    );
  });

  it('switches to Network and shows status tones, method/url, timing, size, kinds and error reasons', () => {
    renderSheet();
    const networkTab = diag('[data-browser-diag-tab="network"]') as HTMLElement;
    click(networkTab);
    expect(networkTab.getAttribute('aria-selected')).toBe('true');
    expect(diag('[data-browser-diag-tab="console"]')?.getAttribute('aria-selected')).toBe('false');
    expect(diag('[data-browser-diag-panel="network"]')).not.toBeNull();
    expect(diag('[data-browser-diag-summary="network"]')?.textContent).toBe(
      '5 requests · 3 failed',
    );

    const rows = diagAll('[data-browser-diag-row="network"]');
    expect(rows.map((row) => row.getAttribute('data-browser-diag-id'))).toEqual([
      'n5',
      'n4',
      'n3',
      'n2',
      'n1',
    ]);
    expect(rows.map((row) => row.getAttribute('data-browser-diag-tone'))).toEqual([
      'pending',
      'error',
      'error',
      'warn',
      'ok',
    ]);
    expect(
      rows.map((row) => row.querySelector('[data-browser-diag-status]')?.textContent),
    ).toEqual(['pending', 'failed', 'failed', '404', '200']);
    // Status pill has the semantic tone class used for colour.
    for (const row of rows) {
      const tone = row.getAttribute('data-browser-diag-tone');
      expect(row.querySelector(`.browser-diag-status.is-${tone}`)).not.toBeNull();
    }

    const okRow = rows[4];
    expect(okRow.querySelector('.browser-diag-method')?.textContent).toBe('GET');
    expect(okRow.querySelector('.browser-diag-url')?.textContent).toBe(
      'http://127.0.0.1:3000/api/ok?token=REDACTED',
    );
    const okMeta = okRow.querySelector('.browser-diag-meta')?.textContent ?? '';
    expect(okMeta).toContain('fetch');
    expect(okMeta).toContain('12 ms');
    expect(okMeta).toContain('34 B');
    const notFoundRow = rows[3];
    expect(notFoundRow.querySelector('.browser-diag-method')?.textContent).toBe('POST');
    expect(notFoundRow.querySelector('.browser-diag-meta')?.textContent).toContain('xhr');
    expect(notFoundRow.querySelector('.browser-diag-meta')?.textContent).toContain('5 ms');
    // Failed request: reason + no fabricated size/duration for the pending row.
    expect(rows[2].querySelector('.browser-diag-error-text')?.textContent).toContain(
      'TypeError: Failed to fetch',
    );
    expect(rows[1].querySelector('.browser-diag-error-text')?.textContent).toContain(
      'Resource failed to load (image)',
    );
    expect(rows[1].querySelector('.browser-diag-meta')?.textContent).toContain('resource/image');
    // Pending row: no fabricated duration/size and no error reason.
    expect(rows[0].querySelector('.browser-diag-meta')?.textContent).not.toContain('ms');
    expect(rows[0].querySelector('.browser-diag-error-text')).toBeNull();
  });

  it('filters network All/Failed (pending excluded) and keeps empty-state copy', () => {
    renderSheet();
    click(diag('[data-browser-diag-tab="network"]') as HTMLElement);
    const all = diag('[data-browser-diag-filter="all"]') as HTMLElement;
    const failed = diag('[data-browser-diag-filter="failed"]') as HTMLElement;
    click(failed);
    expect(failed.getAttribute('aria-pressed')).toBe('true');
    expect(
      diagAll('[data-browser-diag-row="network"]').map((row) =>
        row.getAttribute('data-browser-diag-id'),
      ),
    ).toEqual(['n4', 'n3', 'n2']);
    click(all);
    expect(diagAll('[data-browser-diag-row="network"]')).toHaveLength(5);

    // Failed filter with no failed requests → filtered empty copy (not "yet").
    renderSheet({
      networkData: {
        ...NETWORK_DIAG,
        total: 1,
        errors: 0,
        entries: [NETWORK_DIAG.entries[0]],
      },
    });
    // renderSheet re-renders the same root; switch to network again.
    click(diag('[data-browser-diag-tab="network"]') as HTMLElement);
    click(diag('[data-browser-diag-filter="failed"]') as HTMLElement);
    expect(diagAll('[data-browser-diag-row="network"]')).toEqual([]);
    expect(diag('[data-browser-diag-empty="network"]')?.textContent).toContain(
      'No failed network activity.',
    );
  });

  it('shows content-type badges and expands redacted body snippets with truncation notes', () => {
    renderSheet();
    click(diag('[data-browser-diag-tab="network"]') as HTMLElement);
    const rows = diagAll('[data-browser-diag-row="network"]');
    const okRow = rows[4];
    expect(okRow.querySelector('[data-browser-diag-content-type]')?.textContent).toBe(
      'application/json',
    );
    const details = okRow.querySelector<HTMLDetailsElement>('details[data-browser-diag-body="n1"]');
    expect(details).not.toBeNull();
    expect(details?.querySelector('summary')?.textContent).toBe('Show body');
    expect(details?.querySelector('[data-browser-diag-body-text]')?.textContent).toBe(
      '{"ok":true,"token":"REDACTED"}',
    );
    expect(details?.querySelector('[data-browser-diag-body-truncated]')).toBeNull();
    // Redaction happened host-side: the fixture never carries a raw secret.
    expect(okRow.textContent).not.toContain('SEKRET');

    // Binary response: content-type badge, no body expander, quiet skip note.
    const imageRow = rows[1];
    expect(imageRow.querySelector('[data-browser-diag-content-type]')?.textContent).toBe(
      'image/png',
    );
    expect(imageRow.querySelector('details[data-browser-diag-body]')).toBeNull();
    expect(imageRow.querySelector('[data-browser-diag-body-skip]')).toBeNull();
    // No-body entries get no expander.
    expect(rows[0].querySelector('details[data-browser-diag-body]')).toBeNull();

    // Truncation + informative skip reason (too-large) + literal body text.
    const truncated: BrowserNetworkDiagnostics = {
      ...NETWORK_DIAG,
      entries: [
        {
          ...NETWORK_DIAG.entries[0],
          bodySnippet: '<img src=x onerror="window.__t88pwn=1"> {"token":"REDACTED"}',
          bodyTruncated: true,
          bodyBytes: 2048,
        },
        {
          ...NETWORK_DIAG.entries[1],
          contentType: 'application/json',
          bodySnippet: undefined,
          bodySkipped: 'too-large',
          bodyTruncated: undefined,
          bodyBytes: undefined,
        },
      ],
      total: 2,
      matched: 2,
      returned: 2,
      errors: 0,
    };
    renderSheet({ networkData: truncated });
    click(diag('[data-browser-diag-tab="network"]') as HTMLElement);
    const first = diag('[data-browser-diag-body="n1"]') as HTMLDetailsElement;
    expect(first.querySelector('[data-browser-diag-body-truncated]')?.textContent).toBe(
      'Truncated',
    );
    expect(first.querySelector('[data-browser-diag-body-note]')?.textContent).toContain(
      'Cut at the snippet cap',
    );
    expect(first.querySelector('[data-browser-diag-body-note]')?.textContent).toContain(
      '2.0 kB raw bytes read',
    );
    const bodyText = first.querySelector('[data-browser-diag-body-text]')?.textContent ?? '';
    expect(bodyText).toContain('<img src=x onerror="window.__t88pwn=1">');
    expect(first.querySelector('img')).toBeNull();
    expect((window as unknown as { __t88pwn?: unknown }).__t88pwn).toBeUndefined();
    const tooLarge = diag('[data-browser-diag-row="network"][data-browser-diag-id="n2"]');
    expect(tooLarge?.querySelector('[data-browser-diag-body-skip]')?.textContent).toBe(
      'body skipped: over 512 KiB',
    );
    expect(tooLarge?.querySelector('details[data-browser-diag-body]')).toBeNull();
  });

  it('offers Export HAR / Copy HAR on Network only, disabled when empty or busy', () => {
    const callbacks = renderSheet();
    // Console tab: no HAR actions.
    expect(diag('[data-browser-diag-har]')).toBeNull();
    click(diag('[data-browser-diag-tab="network"]') as HTMLElement);
    expect(diag('[data-browser-diag-har]')).not.toBeNull();
    const exportButton = diag('[data-browser-har-export]') as HTMLButtonElement;
    const copyButton = diag('[data-browser-har-copy]') as HTMLButtonElement;
    expect(exportButton.textContent).toContain('Export HAR');
    expect(copyButton.textContent).toContain('Copy HAR');
    expect(exportButton.getAttribute('aria-label')).toBe('Export HAR');
    expect(copyButton.getAttribute('aria-label')).toBe('Copy HAR');
    expect(exportButton.disabled).toBe(false);
    expect(copyButton.disabled).toBe(false);
    click(exportButton);
    click(copyButton);
    expect(callbacks.onExportHar).toHaveBeenCalledTimes(1);
    expect(callbacks.onCopyHar).toHaveBeenCalledTimes(1);

    // Failed filter narrowing the rows to zero must NOT disable HAR export:
    // it always covers the whole captured ring.
    click(diag('[data-browser-diag-filter="failed"]') as HTMLElement);
    expect(diagAll('[data-browser-diag-row="network"]')).toHaveLength(3);
    expect((diag('[data-browser-har-export]') as HTMLButtonElement).disabled).toBe(false);

    // Busy: both disabled, aria-busy, spinner, explanatory title.
    renderSheet({ harBusy: true });
    click(diag('[data-browser-diag-tab="network"]') as HTMLElement);
    const busyExport = diag('[data-browser-har-export]') as HTMLButtonElement;
    const busyCopy = diag('[data-browser-har-copy]') as HTMLButtonElement;
    expect(busyExport.disabled).toBe(true);
    expect(busyCopy.disabled).toBe(true);
    expect(busyExport.getAttribute('aria-busy')).toBe('true');
    expect(diag('[data-browser-diag-har]')?.getAttribute('aria-busy')).toBe('true');
    expect(busyExport.getAttribute('title')).toBe('Building HAR…');
    expect(busyExport.querySelector('svg.spin')).not.toBeNull();
    // Disabled buttons never fire the callbacks.
    click(busyExport);
    click(busyCopy);
    expect(callbacks.onExportHar).toHaveBeenCalledTimes(1);
    expect(callbacks.onCopyHar).toHaveBeenCalledTimes(1);

    // No captured requests: both disabled with the clean empty title/message.
    renderSheet({
      networkData: {
        ...NETWORK_DIAG,
        entries: [],
        total: 0,
        matched: 0,
        returned: 0,
        errors: 0,
      },
    });
    click(diag('[data-browser-diag-tab="network"]') as HTMLElement);
    const emptyExport = diag('[data-browser-har-export]') as HTMLButtonElement;
    const emptyCopy = diag('[data-browser-har-copy]') as HTMLButtonElement;
    expect(emptyExport.disabled).toBe(true);
    expect(emptyCopy.disabled).toBe(true);
    expect(emptyExport.getAttribute('title')).toBe('No network activity to export yet.');
    expect(diag('[data-browser-diag-empty="network"]')?.textContent).toContain(
      'No network activity yet.',
    );
    click(emptyExport);
    click(emptyCopy);
    expect(callbacks.onExportHar).toHaveBeenCalledTimes(1);
    expect(callbacks.onCopyHar).toHaveBeenCalledTimes(1);
  });

  it('supports keyboard tab switching (arrows/Home/End) and exposes labelled controls', () => {
    renderSheet();
    const consoleTab = diag('[data-browser-diag-tab="console"]') as HTMLButtonElement;
    const networkTab = diag('[data-browser-diag-tab="network"]') as HTMLButtonElement;
    expect(consoleTab.getAttribute('role')).toBe('tab');
    expect(consoleTab.getAttribute('aria-controls')).toBe('browser-diag-panel');
    expect(consoleTab.tabIndex).toBe(0);
    expect(networkTab.tabIndex).toBe(-1);
    consoleTab.focus();

    press(consoleTab, 'ArrowRight');
    expect(networkTab.getAttribute('aria-selected')).toBe('true');
    expect(document.activeElement).toBe(networkTab);
    expect(networkTab.tabIndex).toBe(0);
    expect(consoleTab.tabIndex).toBe(-1);
    expect(diag('[data-browser-diag-panel="network"]')).not.toBeNull();

    press(networkTab, 'Home');
    expect(consoleTab.getAttribute('aria-selected')).toBe('true');
    expect(document.activeElement).toBe(consoleTab);

    press(consoleTab, 'End');
    expect(networkTab.getAttribute('aria-selected')).toBe('true');
    expect(document.activeElement).toBe(networkTab);

    press(networkTab, 'ArrowLeft');
    expect(consoleTab.getAttribute('aria-selected')).toBe('true');
    expect(document.activeElement).toBe(consoleTab);

    // Every interactive control has an accessible name.
    expect(diag('[data-browser-diag-refresh]')?.getAttribute('aria-label')).toBe(
      'Refresh diagnostics',
    );
    expect(diag('[data-browser-diag-clear]')?.getAttribute('aria-label')).toBe(
      'Clear console messages',
    );
    expect(diag('[data-browser-diag-close]')?.getAttribute('aria-label')).toBe(
      'Close diagnostics',
    );
    click(networkTab);
    expect(diag('[data-browser-diag-clear]')?.getAttribute('aria-label')).toBe(
      'Clear network requests',
    );
    expect(diag('[data-browser-diag-panel="network"]')?.getAttribute('aria-labelledby')).toBe(
      'browser-diag-tab-network',
    );
  });

  it('invokes refresh, clear (per active tab) and close callbacks', () => {
    const callbacks = renderSheet();
    click(diag('[data-browser-diag-refresh]') as HTMLElement);
    expect(callbacks.onRefresh).toHaveBeenCalledTimes(1);
    click(diag('[data-browser-diag-clear]') as HTMLElement);
    expect(callbacks.onClear).toHaveBeenLastCalledWith('console');
    click(diag('[data-browser-diag-tab="network"]') as HTMLElement);
    click(diag('[data-browser-diag-clear]') as HTMLElement);
    expect(callbacks.onClear).toHaveBeenLastCalledWith('network');
    expect(callbacks.onClear).toHaveBeenCalledTimes(2);
    click(diag('[data-browser-diag-close]') as HTMLElement);
    expect(callbacks.onClose).toHaveBeenCalledTimes(1);
  });

  it('renders empty states, cleared confirmation, unavailable note and errors', () => {
    renderSheet({ consoleData: null, networkData: null });
    expect(diag('[data-browser-diag-empty="console"]')?.textContent).toContain(
      'No console messages yet.',
    );
    expect(diag('[data-browser-diag-row="console"]')).toBeNull();
    click(diag('[data-browser-diag-tab="network"]') as HTMLElement);
    expect(diag('[data-browser-diag-empty="network"]')?.textContent).toContain(
      'No network activity yet.',
    );

    // Clear result: empty buffer + a "Cleared N …" status, and no old rows.
    renderSheet({
      consoleData: {
        ...CONSOLE_DIAG,
        entries: [],
        total: 0,
        matched: 0,
        returned: 0,
        errors: 0,
        cleared: 3,
      },
    });
    // The component keeps its active tab across re-renders: go back to Console.
    click(diag('[data-browser-diag-tab="console"]') as HTMLElement);
    expect(diagAll('[data-browser-diag-row="console"]')).toEqual([]);
    expect(diag('[data-browser-diag-empty="console"]')?.textContent).toContain(
      'No console messages yet.',
    );
    expect(diag('[data-browser-diag-cleared]')?.textContent).toBe(
      'Cleared 3 console messages.',
    );
    expect(diag('[data-browser-diag-count="console"]')?.textContent).toBe('0');
    expect(diag('[data-browser-diag-error-count="console"]')).toBeNull();

    // Page without the bridge installed: notice + empty copy (no fake rows).
    renderSheet({
      consoleData: {
        ...CONSOLE_DIAG,
        entries: [],
        total: 0,
        matched: 0,
        returned: 0,
        errors: 0,
        instrumented: false,
      },
      networkData: {
        ...NETWORK_DIAG,
        entries: [],
        total: 0,
        matched: 0,
        returned: 0,
        errors: 0,
        instrumented: false,
      },
    });
    expect(diag('[data-browser-diag-unavailable]')?.textContent).toContain(
      'Console capture is not installed in this page yet.',
    );
    click(diag('[data-browser-diag-tab="console"]') as HTMLElement);
    expect(diag('[data-browser-diag-unavailable]')?.textContent).toContain(
      'Console capture is not installed in this page yet.',
    );
    expect(diag('[data-browser-diag-empty="console"]')?.textContent).toContain(
      'No console messages yet.',
    );
    click(diag('[data-browser-diag-tab="network"]') as HTMLElement);
    expect(diag('[data-browser-diag-unavailable]')?.textContent).toContain(
      'Network capture is not installed in this page yet.',
    );

    // Error banner is an alert and does not replace the data area.
    renderSheet({ consoleData: CONSOLE_DIAG, error: 'No page is loaded. Open a page in the Browser tab first.' });
    click(diag('[data-browser-diag-tab="console"]') as HTMLElement);
    expect(diag('[data-browser-diag-error]')?.getAttribute('role')).toBe('alert');
    expect(diag('[data-browser-diag-error]')?.textContent).toContain(
      'No page is loaded. Open a page in the Browser tab first.',
    );
    expect(diagAll('[data-browser-diag-row="console"]')).toHaveLength(5);
  });

  it('keeps the security/privacy footnote visible and plain', () => {
    renderSheet();
    const foot = diag('[data-browser-diag-foot]')?.textContent ?? '';
    expect(foot).toContain('Untrusted page data');
    expect(foot).toContain('no request headers, cookies or request bodies captured');
    expect(foot).toContain('token-like URL values redacted');
    expect(foot).toContain('Response bodies are optional text-like snippets only');
    expect(foot).toContain('redaction is best-effort');
    expect(foot).toContain('do not share blindly');
  });
});

// ---------------------------------------------------------------------------
// BrowserPanel wiring (mocked Tauri contract)
// ---------------------------------------------------------------------------

// Successful IPC responses identify the requested tab. Use the existing fixture's ID.
const TAB_ONE = CONSOLE_DIAG.tabId;
const TAB_TWO = 'tab_two';

function stateFor(tabId: string, url: string, title: string): BrowserState {
  return {
    sequence: tabId === TAB_ONE ? 1 : 2,
    navigation: 1,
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

const STATE_ONE = stateFor(TAB_ONE, 'http://127.0.0.1:3000/fixture', 'Fixture');
const OWNER_ONE = { tab_id: TAB_ONE, sequence: 1, navigation: 1, page_open: true, loading: false, url: STATE_ONE.url };
const OWNER_TWO = { ...OWNER_ONE, tab_id: TAB_TWO, sequence: 2, url: 'http://127.0.0.1:3000/second' };

let lastStateHandler: ((state: BrowserState) => void) | null = null;

async function renderPanel(state: BrowserState = STATE_ONE): Promise<{ closed: () => number }> {
  vi.mocked(getBrowserState).mockResolvedValue(state);
  vi.mocked(listenBrowserState).mockImplementation(async (handler) => {
    lastStateHandler = handler;
    return () => undefined;
  });
  vi.mocked(listenBrowserShowPanel).mockResolvedValue(() => undefined);
  vi.mocked(setBrowserBounds).mockResolvedValue(state);
  vi.mocked(readBrowserConsole).mockResolvedValue(CONSOLE_DIAG);
  vi.mocked(readBrowserNetwork).mockResolvedValue(NETWORK_DIAG);
  vi.mocked(buildBrowserHar).mockResolvedValue('{"log":{"version":"1.2"}}');
  vi.mocked(exportBrowserHar).mockResolvedValue('/tmp/fixture.har');
  vi.mocked(pickBrowserHarPath).mockResolvedValue('/tmp/fixture.har');
  vi.mocked(copyToClipboard).mockResolvedValue(true);
  let closed = 0;
  act(() => {
    root.render(
      createElement(BrowserPanel, {
        open: true,
        active: true,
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
  const node = container.querySelector<HTMLButtonElement>('[data-browser-diagnostics-toggle]');
  if (node === null) throw new Error('Missing diagnostics toggle');
  return node;
}

describe('BrowserPanel — T76 diagnostics wiring', () => {
  it('opens the sheet, reads both streams, and renders rows as a sibling after the page content', async () => {
    await renderPanel();
    expect(toggle().disabled).toBe(false);
    expect(toggle().getAttribute('aria-label')).toBe('Diagnostics');
    expect(toggle().getAttribute('aria-expanded')).toBe('false');
    expect(toggle().getAttribute('aria-controls')).toBe('browser-diagnostics');
    expect(diag('[data-browser-diagnostics]')).toBeNull();

    click(toggle());
    await settle(10);
    expect(toggle().getAttribute('aria-expanded')).toBe('true');
    expect(toggle().getAttribute('aria-pressed')).toBe('true');
    expect(toggle().classList.contains('is-active')).toBe(true);
    expect(readBrowserConsole).toHaveBeenCalledWith({ owner: OWNER_ONE, tabId: TAB_ONE, limit: 400 });
    expect(readBrowserNetwork).toHaveBeenCalledWith({ owner: OWNER_ONE, tabId: TAB_ONE, limit: 250, includeBodies: true });

    const sheet = diag('[data-browser-diagnostics]');
    const content = container.querySelector<HTMLElement>('[data-browser-content]');
    expect(sheet).not.toBeNull();
    expect(content).not.toBeNull();
    // Structural non-overlap: the sheet is a following sibling of the content
    // element whose rect BrowserPanel sends as the native frame.
    expect(content?.nextElementSibling).toBe(sheet);
    expect(sheet?.parentElement).toBe(content?.parentElement);
    expect(diagAll('[data-browser-diag-row="console"]')).toHaveLength(5);
    // Toggle error badge = console errors (2) + network failed (3).
    expect(diag('[data-browser-diagnostics-badge]')?.textContent).toBe('5');
  });

  it('drops both streams from a foreign tab and ignores a clear response from a different tab', async () => {
    await renderPanel();
    vi.mocked(readBrowserConsole).mockResolvedValueOnce({ ...CONSOLE_DIAG, tabId: TAB_TWO });
    vi.mocked(readBrowserNetwork).mockResolvedValueOnce({ ...NETWORK_DIAG, tabId: TAB_TWO });
    click(toggle());
    await settle(10);
    expect(diagAll('[data-browser-diag-row="console"]')).toHaveLength(0);
    expect(diag('[data-browser-diagnostics-badge]')).toBeNull();

    click(diag('[data-browser-diag-refresh]') as HTMLElement);
    await settle(10);
    expect(diagAll('[data-browser-diag-row="console"]')).toHaveLength(5);
    vi.mocked(readBrowserConsole).mockResolvedValueOnce({
      ...CONSOLE_DIAG, tabId: TAB_TWO, entries: [], total: 0, returned: 0, matched: 0, errors: 0, cleared: 5,
    });
    click(diag('[data-browser-diag-clear]') as HTMLElement);
    await settle(10);
    expect(diagAll('[data-browser-diag-row="console"]')).toHaveLength(5);
    expect(diag('[data-browser-diag-cleared]')).toBeNull();
  });

  it('clears only the active stream, shows the confirmation and the empty state', async () => {
    await renderPanel();
    click(toggle());
    await settle(10);
    vi.mocked(readBrowserConsole).mockClear();
    vi.mocked(readBrowserNetwork).mockClear();
    vi.mocked(readBrowserConsole).mockResolvedValueOnce({
      ...CONSOLE_DIAG,
      entries: [],
      total: 0,
      matched: 0,
      returned: 0,
      errors: 0,
      cleared: 4,
    });
    click(diag('[data-browser-diag-clear]') as HTMLElement);
    await settle(10);
    expect(readBrowserConsole).toHaveBeenCalledWith({ owner: OWNER_ONE, tabId: TAB_ONE, clear: true, limit: 400 });
    expect(readBrowserNetwork).not.toHaveBeenCalledWith(
      expect.objectContaining({ clear: true }),
    );
    expect(diagAll('[data-browser-diag-row="console"]')).toEqual([]);
    expect(diag('[data-browser-diag-empty="console"]')?.textContent).toContain(
      'No console messages yet.',
    );
    expect(diag('[data-browser-diag-cleared]')?.textContent).toBe(
      'Cleared 4 console messages.',
    );
    expect(diag('[data-browser-diag-count="console"]')?.textContent).toBe('0');
  });

  it('clears the network stream when the Network tab is active', async () => {
    await renderPanel();
    click(toggle());
    await settle(10);
    click(diag('[data-browser-diag-tab="network"]') as HTMLElement);
    vi.mocked(readBrowserNetwork).mockClear();
    vi.mocked(readBrowserNetwork).mockResolvedValueOnce({
      ...NETWORK_DIAG,
      entries: [],
      total: 0,
      matched: 0,
      returned: 0,
      errors: 0,
      cleared: 3,
    });
    click(diag('[data-browser-diag-clear]') as HTMLElement);
    await settle(10);
    expect(readBrowserNetwork).toHaveBeenCalledWith({ owner: OWNER_ONE, tabId: TAB_ONE, clear: true, limit: 250 });
    expect(diag('[data-browser-diag-empty="network"]')?.textContent).toContain(
      'No network activity yet.',
    );
    expect(diag('[data-browser-diag-cleared]')?.textContent).toBe(
      'Cleared 3 network requests.',
    );
  });

  it('refreshes on demand and reports read failures as a clean alert', async () => {
    await renderPanel();
    click(toggle());
    await settle(10);
    vi.mocked(readBrowserConsole).mockClear();
    vi.mocked(readBrowserNetwork).mockClear();
    click(diag('[data-browser-diag-refresh]') as HTMLElement);
    await settle(10);
    expect(readBrowserConsole).toHaveBeenCalledWith({ owner: OWNER_ONE, tabId: TAB_ONE, limit: 400 });
    expect(readBrowserNetwork).toHaveBeenCalledWith({ owner: OWNER_ONE, tabId: TAB_ONE, limit: 250, includeBodies: true });

    vi.mocked(readBrowserConsole).mockRejectedValueOnce(new Error('script timed out'));
    vi.mocked(readBrowserNetwork).mockRejectedValueOnce(new Error('script timed out'));
    click(diag('[data-browser-diag-refresh]') as HTMLElement);
    await settle(10);
    const alert = diag('[data-browser-diag-error]');
    expect(alert?.getAttribute('role')).toBe('alert');
    expect(alert?.textContent).toContain('script timed out');
    // Existing rows remain visible (the last good read is not blanked).
    expect(diagAll('[data-browser-diag-row="console"]')).toHaveLength(5);
  });

  it('Escape closes the diagnostics sheet first (focus back on the toggle), then the panel', async () => {
    const panel = await renderPanel();
    click(toggle());
    await settle(10);
    expect(diag('[data-browser-diagnostics]')).not.toBeNull();
    press(diag('[data-browser-diag-tab="console"]') as HTMLElement, 'Escape');
    expect(diag('[data-browser-diagnostics]')).toBeNull();
    expect(toggle().getAttribute('aria-expanded')).toBe('false');
    expect(document.activeElement).toBe(toggle());
    expect(panel.closed()).toBe(0);

    press(toggle(), 'Escape');
    expect(panel.closed()).toBe(1);
  });

  it('closes via the sheet close button without closing the Browser panel', async () => {
    const panel = await renderPanel();
    click(toggle());
    await settle(10);
    click(diag('[data-browser-diag-close]') as HTMLElement);
    expect(diag('[data-browser-diagnostics]')).toBeNull();
    expect(toggle().getAttribute('aria-expanded')).toBe('false');
    expect(document.activeElement).toBe(toggle());
    expect(panel.closed()).toBe(0);
  });

  it('re-reads when the active tab or URL changes and shows the new tab data', async () => {
    await renderPanel();
    click(toggle());
    await settle(10);
    expect(diagAll('[data-browser-diag-row="console"]')).toHaveLength(5);
    vi.mocked(readBrowserConsole).mockClear();
    vi.mocked(readBrowserNetwork).mockClear();
    vi.mocked(readBrowserConsole).mockResolvedValue({
      ...CONSOLE_DIAG,
      tabId: TAB_TWO,
      url: 'http://127.0.0.1:3000/second',
      entries: [
        {
          id: 'c9',
          seq: 9,
          level: 'error',
          text: 'second tab error',
          timestamp: T0 + 500,
        },
      ],
      total: 1,
      matched: 1,
      returned: 1,
      errors: 1,
      dropped: 0,
    });
    vi.mocked(readBrowserNetwork).mockResolvedValue({
      ...NETWORK_DIAG,
      tabId: TAB_TWO,
      url: 'http://127.0.0.1:3000/second',
      entries: [NETWORK_DIAG.entries[0]],
      total: 1,
      matched: 1,
      returned: 1,
      errors: 0,
    });
    expect(lastStateHandler).not.toBeNull();
    act(() => {
      lastStateHandler?.(stateFor(TAB_TWO, 'http://127.0.0.1:3000/second', 'Second'));
    });
    await settle(12);
    expect(readBrowserConsole).toHaveBeenCalledWith({ owner: OWNER_TWO, tabId: TAB_TWO, limit: 400 });
    expect(readBrowserNetwork).toHaveBeenCalledWith({ owner: OWNER_TWO, tabId: TAB_TWO, limit: 250, includeBodies: true });
    const rows = diagAll('[data-browser-diag-row="console"]');
    expect(rows).toHaveLength(1);
    expect(rows[0].textContent).toContain('second tab error');
    expect(diag('[data-browser-diag-count="console"]')?.textContent).toBe('1');
    expect(diag('[data-browser-diag-error-count="console"]')?.textContent).toBe('1');
    // Network badge now reflects tab two (1 request, 0 failed).
    expect(diag('[data-browser-diag-count="network"]')?.textContent).toBe('1');
    expect(diag('[data-browser-diag-error-count="network"]')).toBeNull();
    // Toggle badge = console errors only (no failed requests on tab two).
    expect(diag('[data-browser-diagnostics-badge]')?.textContent).toBe('1');
  });

  it('auto-refreshes about once a second only while the sheet is open', async () => {
    await renderPanel();
    click(toggle());
    await settle(10);
    const initial = vi.mocked(readBrowserConsole).mock.calls.length;
    expect(initial).toBeGreaterThanOrEqual(1);
    // Let one poll tick pass with real timers.
    await act(async () => {
      await new Promise<void>((resolve) => {
        window.setTimeout(resolve, 1150);
      });
    });
    await settle(8);
    const afterPoll = vi.mocked(readBrowserConsole).mock.calls.length;
    expect(afterPoll).toBeGreaterThan(initial);
    // Closing the sheet stops the interval: no more reads.
    click(toggle());
    await settle(6);
    const atClose = vi.mocked(readBrowserConsole).mock.calls.length;
    await act(async () => {
      await new Promise<void>((resolve) => {
        window.setTimeout(resolve, 1150);
      });
    });
    await settle(6);
    expect(vi.mocked(readBrowserConsole).mock.calls.length).toBe(atClose);
  });

  it('disables the toggle for a blank tab and never reads diagnostics without a page', async () => {
    await renderPanel({
      page_open: false,
      url: '',
      title: '',
      loading: false,
      can_go_back: false,
      can_go_forward: false,
      error: null,
      zoom: 1,
      tabs: [
        {
          id: 'tab_blank',
          title: '',
          url: '',
          loading: false,
          page_open: false,
          active: true,
          zoom: 1,
        },
      ],
      active_tab_id: 'tab_blank',
    });
    expect(toggle().disabled).toBe(true);
    expect(toggle().getAttribute('aria-expanded')).toBe('false');
    click(toggle());
    await settle(8);
    expect(diag('[data-browser-diagnostics]')).toBeNull();
    expect(readBrowserConsole).not.toHaveBeenCalled();
    expect(readBrowserNetwork).not.toHaveBeenCalled();
  });

  it('does not render the sheet while the panel is closed', async () => {
    await renderPanel();
    click(toggle());
    await settle(10);
    expect(diag('[data-browser-diagnostics]')).not.toBeNull();
    vi.mocked(readBrowserConsole).mockClear();
    await act(async () => {
      root.render(
        createElement(BrowserPanel, { open: false, active: false, onClose: () => undefined }),
      );
    });
    await settle(10);
    const atClose = vi.mocked(readBrowserConsole).mock.calls.length;
    await act(async () => {
      await new Promise<void>((resolve) => {
        window.setTimeout(resolve, 1150);
      });
    });
    await settle(6);
    expect(vi.mocked(readBrowserConsole).mock.calls.length).toBe(atClose);
  });

  it('exports HAR through the save dialog + host command, with busy state and inline notice', async () => {
    await renderPanel();
    click(toggle());
    await settle(10);
    click(diag('[data-browser-diag-tab="network"]') as HTMLElement);

    let resolvePick: (value: string | null) => void = () => undefined;
    vi.mocked(pickBrowserHarPath).mockImplementationOnce(
      () =>
        new Promise<string | null>((resolve) => {
          resolvePick = resolve;
        }),
    );
    click(diag('[data-browser-har-export]') as HTMLElement);
    await settle(4);
    expect(pickBrowserHarPath).toHaveBeenCalledWith('browser-network.har');
    // While the dialog/host write is pending both actions are disabled/busy.
    expect((diag('[data-browser-har-export]') as HTMLButtonElement).disabled).toBe(true);
    expect((diag('[data-browser-har-copy]') as HTMLButtonElement).disabled).toBe(true);
    expect(diag('[data-browser-diag-har]')?.getAttribute('aria-busy')).toBe('true');
    expect(exportBrowserHar).not.toHaveBeenCalled();
    await act(async () => {
      resolvePick('/tmp/picked');
      await Promise.resolve();
    });
    await settle(10);
    expect(exportBrowserHar).toHaveBeenCalledWith('/tmp/picked', OWNER_ONE);
    expect(diag('[data-browser-notice]')?.textContent).toContain('HAR exported: fixture.har');
    expect((diag('[data-browser-har-export]') as HTMLButtonElement).disabled).toBe(false);

    // Cancelling the save dialog is a silent no-op (no export call, no error).
    vi.mocked(pickBrowserHarPath).mockResolvedValueOnce(null);
    vi.mocked(exportBrowserHar).mockClear();
    click(diag('[data-browser-har-export]') as HTMLElement);
    await settle(10);
    expect(exportBrowserHar).not.toHaveBeenCalled();
  });

  it('copies host-built HAR JSON and reports copy/export errors inline', async () => {
    await renderPanel();
    click(toggle());
    await settle(10);
    click(diag('[data-browser-diag-tab="network"]') as HTMLElement);

    const har = '{"log":{"version":"1.2","entries":[]}}';
    vi.mocked(buildBrowserHar).mockResolvedValueOnce(har);
    click(diag('[data-browser-har-copy]') as HTMLElement);
    await settle(10);
    expect(buildBrowserHar).toHaveBeenCalledWith(OWNER_ONE);
    expect(copyToClipboard).toHaveBeenCalledWith(har, expect.any(Function));
    expect(diag('[data-browser-notice]')?.textContent).toContain('HAR copied to clipboard.');
    expect(diag('[data-browser-diag-har]')?.getAttribute('aria-busy')).toBe('false');

    // Clipboard failure → clean inline failure notice.
    vi.mocked(copyToClipboard).mockResolvedValueOnce(false);
    click(diag('[data-browser-har-copy]') as HTMLElement);
    await settle(10);
    expect(diag('[data-browser-notice]')?.textContent).toContain(
      'Could not copy HAR to the clipboard.',
    );

    // Host build error → clean inline error.
    vi.mocked(buildBrowserHar).mockRejectedValueOnce(new Error('No page is loaded.'));
    click(diag('[data-browser-har-copy]') as HTMLElement);
    await settle(10);
    expect(diag('[data-browser-notice]')?.textContent).toContain(
      'Could not copy HAR: No page is loaded.',
    );

    // Host export error → clean inline error, busy state cleared.
    vi.mocked(exportBrowserHar).mockRejectedValueOnce(
      new Error('Choose a .har file for the HAR export.'),
    );
    click(diag('[data-browser-har-export]') as HTMLElement);
    await settle(12);
    expect(diag('[data-browser-notice]')?.textContent).toContain(
      'Could not export HAR: Choose a .har file for the HAR export.',
    );
    expect((diag('[data-browser-har-export]') as HTMLButtonElement).disabled).toBe(false);
    expect(diag('[data-browser-diag-har]')?.getAttribute('aria-busy')).toBe('false');

    // Dialog rejection → clean inline error too.
    vi.mocked(pickBrowserHarPath).mockRejectedValueOnce(new Error('dialog unavailable'));
    click(diag('[data-browser-har-export]') as HTMLElement);
    await settle(10);
    expect(diag('[data-browser-notice]')?.textContent).toContain(
      'Could not export HAR: dialog unavailable',
    );
  });

  it('drops rows synchronously and rejects delayed results for a same-address reload', async () => {
    await renderPanel();
    click(toggle());
    await settle();
    expect(diagAll('[data-browser-diag-row="console"]')).toHaveLength(5);
    let finish!: (value: typeof CONSOLE_DIAG) => void;
    vi.mocked(readBrowserConsole).mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
    click(diag('[data-browser-diag-refresh]')!);
    const reloaded = { ...STATE_ONE, sequence: 2, navigation: 2 };
    vi.mocked(readBrowserConsole).mockResolvedValueOnce({
      ...CONSOLE_DIAG, entries: [], errors: 0, returned: 0, total: 0, matched: 0,
    });
    act(() => lastStateHandler?.(reloaded));
    expect(diagAll('[data-browser-diag-row="console"]')).toHaveLength(0);
    expect(diag('[data-browser-diagnostics-badge]')).toBeNull();
    await act(async () => finish(CONSOLE_DIAG));
    await settle();
    expect(readBrowserConsole).toHaveBeenLastCalledWith({
      tabId: TAB_ONE, owner: { ...OWNER_ONE, sequence: 2, navigation: 2 }, limit: 400,
    });
    expect(diagAll('[data-browser-diag-row="console"]')).toHaveLength(0);
  });

  it('retires the HAR picker on a tab round trip even when React batches both changes', async () => {
    const state = { ...STATE_ONE, title: 'Account DEMO', url: 'https://private.test/?query=DEMO' };
    await renderPanel(state);
    click(toggle());
    await settle();
    click(diag('[data-browser-diag-tab="network"]')!);
    let select!: (value: string) => void;
    vi.mocked(pickBrowserHarPath).mockReturnValueOnce(new Promise((resolve) => { select = resolve; }));
    click(diag('[data-browser-har-export]')!);
    expect(pickBrowserHarPath).toHaveBeenCalledExactlyOnceWith('browser-network.har');
    expect((diag('[data-browser-diag-clear]') as HTMLButtonElement).disabled).toBe(true);
    act(() => {
      lastStateHandler?.(stateFor(TAB_TWO, state.url, 'Other'));
      lastStateHandler?.({ ...state, sequence: 3 });
    });
    await act(async () => select('/tmp/synthetic.har'));
    await settle();
    expect(exportBrowserHar).not.toHaveBeenCalled();
    expect(diag('[data-browser-notice]')).toBeNull();
    expect((diag('[data-browser-har-export]') as HTMLButtonElement).disabled).toBe(false);
  });

  it('never copies an obsolete HAR or lets it retire a newer action', async () => {
    await renderPanel();
    click(toggle());
    await settle();
    click(diag('[data-browser-diag-tab="network"]')!);
    let stale!: (value: string) => void;
    let current!: (value: string) => void;
    vi.mocked(buildBrowserHar)
      .mockReturnValueOnce(new Promise((resolve) => { stale = resolve; }))
      .mockReturnValueOnce(new Promise((resolve) => { current = resolve; }));
    click(diag('[data-browser-har-copy]')!);
    act(() => lastStateHandler?.({ ...STATE_ONE, sequence: 2, navigation: 2 }));
    await settle();
    click(diag('[data-browser-har-copy]')!);
    expect(buildBrowserHar).toHaveBeenCalledTimes(2);
    await act(async () => stale('old HAR'));
    expect(copyToClipboard).not.toHaveBeenCalled();
    expect(diag('[data-browser-diag-har]')?.getAttribute('aria-busy')).toBe('true');
    await act(async () => current('new HAR'));
    expect(copyToClipboard).toHaveBeenCalledExactlyOnceWith('new HAR', expect.any(Function));
    expect(diag('[data-browser-notice]')?.textContent).toBe('HAR copied to clipboard.');
    act(() => lastStateHandler?.({ ...STATE_ONE, sequence: 3, navigation: 3 }));
    await settle();
    expect(diag('[data-browser-notice]')).toBeNull();
  });

  it('abandons a pending copy after sheet closure and hides paths in errors', async () => {
    await renderPanel();
    click(toggle());
    await settle();
    click(diag('[data-browser-diag-tab="network"]')!);
    vi.mocked(buildBrowserHar).mockRejectedValueOnce(new Error('https://private.test/?secret=DEMO'));
    click(diag('[data-browser-har-copy]')!);
    await settle();
    expect(diag('[data-browser-notice]')?.textContent).toBe('Could not copy HAR.');
    let resolve!: (value: string) => void;
    vi.mocked(buildBrowserHar).mockReturnValueOnce(new Promise((done) => { resolve = done; }));
    click(diag('[data-browser-har-copy]')!);
    click(diag('[data-browser-diag-close]')!);
    click(toggle());
    await settle();
    await act(async () => resolve('old HAR'));
    expect(copyToClipboard).not.toHaveBeenCalled();
    expect(diag('[data-browser-notice]')).toBeNull();
  });

  it('disables HAR actions for an empty network ring and never calls HAR commands', async () => {
    await renderPanel();
    vi.mocked(readBrowserNetwork).mockResolvedValue({
      ...NETWORK_DIAG,
      entries: [],
      total: 0,
      matched: 0,
      returned: 0,
      errors: 0,
    });
    click(toggle());
    await settle(10);
    click(diag('[data-browser-diag-tab="network"]') as HTMLElement);
    const exportButton = diag('[data-browser-har-export]') as HTMLButtonElement;
    const copyButton = diag('[data-browser-har-copy]') as HTMLButtonElement;
    expect(exportButton.disabled).toBe(true);
    expect(copyButton.disabled).toBe(true);
    click(exportButton);
    click(copyButton);
    await settle(6);
    expect(pickBrowserHarPath).not.toHaveBeenCalled();
    expect(exportBrowserHar).not.toHaveBeenCalled();
    expect(buildBrowserHar).not.toHaveBeenCalled();
    expect(diag('[data-browser-notice]')).toBeNull();
  });
});

// T94 — WebSocket rows in the Diagnostics Network tab. Deterministic fixtures
// matching the host-validated `BrowserNetworkEntry` shape (one row per
// connection; counts/bytes only — no payloads exist to expand).
const WS_NETWORK_DIAG: BrowserNetworkDiagnostics = {
  kind: 'network',
  tabId: 'tab_1',
  url: 'http://127.0.0.1:3000/ws-fixture',
  title: 'WS fixture',
  instrumented: true,
  total: 6,
  matched: 6,
  returned: 6,
  errors: 3,
  dropped: 0,
  truncated: false,
  entries: [
    {
      id: 'w1',
      seq: 1,
      kind: 'websocket',
      method: 'WS',
      url: 'ws://127.0.0.1:3000/connecting',
      status: 0,
      ok: false,
      durationMs: 0,
      sizeBytes: 0,
      startedAt: T0,
      pending: true,
      ws: {
        state: 'connecting',
        protocol: '',
        sentMessages: 0,
        receivedMessages: 0,
        sentBytes: 0,
        receivedBytes: 0,
        closeCode: 0,
        closeReason: '',
      },
    },
    {
      id: 'w2',
      seq: 2,
      kind: 'websocket',
      method: 'WS',
      url: 'ws://127.0.0.1:3000/socket?token=REDACTED&room=1',
      status: 101,
      ok: true,
      durationMs: 1200,
      sizeBytes: 0,
      startedAt: T0 + 20,
      pending: false,
      ws: {
        state: 'open',
        protocol: 'chat',
        sentMessages: 2,
        receivedMessages: 3,
        sentBytes: 17,
        receivedBytes: 42,
        closeCode: 0,
        closeReason: '',
      },
    },
    {
      id: 'w3',
      seq: 3,
      kind: 'websocket',
      method: 'WS',
      url: 'ws://127.0.0.1:3000/chat',
      status: 101,
      ok: true,
      durationMs: 2500,
      sizeBytes: 0,
      startedAt: T0 + 40,
      pending: false,
      ws: {
        state: 'closed',
        protocol: 'chat',
        sentMessages: 1,
        receivedMessages: 0,
        sentBytes: 5,
        receivedBytes: 0,
        closeCode: 1000,
        closeReason: 'bye',
      },
    },
    {
      id: 'w4',
      seq: 4,
      kind: 'websocket',
      method: 'WS',
      url: 'ws://127.0.0.1:3000/abnormal',
      status: 101,
      ok: false,
      durationMs: 300,
      sizeBytes: 0,
      startedAt: T0 + 60,
      pending: false,
      error: 'WebSocket error',
      ws: {
        state: 'error',
        protocol: '',
        sentMessages: 0,
        receivedMessages: 0,
        sentBytes: 0,
        receivedBytes: 0,
        closeCode: 1006,
        closeReason: 'reset by peer',
        error: 'WebSocket error',
      },
    },
    {
      id: 'w5',
      seq: 5,
      kind: 'websocket',
      method: 'WS',
      url: 'ws://127.0.0.1:3000/bad?token=REDACTED',
      status: 0,
      ok: false,
      durationMs: 0,
      sizeBytes: 0,
      startedAt: T0 + 80,
      pending: false,
      error: 'WebSocket construction failed',
      ws: {
        state: 'failed',
        protocol: '',
        sentMessages: 0,
        receivedMessages: 0,
        sentBytes: 0,
        receivedBytes: 0,
        closeCode: 0,
        closeReason: '',
        error: 'WebSocket construction failed',
      },
    },
    {
      id: 'w6',
      seq: 6,
      kind: 'websocket',
      method: 'WS',
      url: 'ws://127.0.0.1:3000/error',
      status: 0,
      ok: false,
      durationMs: 5,
      sizeBytes: 0,
      startedAt: T0 + 100,
      pending: false,
      error: 'WebSocket error',
      ws: {
        state: 'error',
        protocol: '',
        sentMessages: 0,
        receivedMessages: 0,
        sentBytes: 0,
        receivedBytes: 0,
        closeCode: 0,
        closeReason: '',
        error: 'WebSocket error',
      },
    },
  ],
};

function wsRow(id: string): HTMLElement {
  const row = container.querySelector<HTMLElement>(`[data-browser-diag-id="${id}"]`);
  if (!row) throw new Error(`Missing WS row ${id}`);
  return row;
}

describe('T94 BrowserDiagnostics — WebSocket network rows', () => {
  it('renders WS rows with kind badge, state/status pill, counts/bytes, close details, protocol and duration — no body expander', () => {
    renderSheet({ networkData: WS_NETWORK_DIAG });
    click(diag('[data-browser-diag-tab="network"]') as HTMLElement);

    // Counts include WebSocket connections; failed count includes error/failed only.
    expect(diag('[data-browser-diag-count="network"]')?.textContent).toBe('6');
    expect(diag('[data-browser-diag-error-count="network"]')?.textContent).toBe('3');
    expect(diag('[data-browser-diag-summary="network"]')?.textContent).toBe(
      '6 requests · 3 failed',
    );

    const rows = diagAll('[data-browser-diag-row="network"]');
    expect(rows.map((row) => row.getAttribute('data-browser-diag-id'))).toEqual([
      'w6',
      'w5',
      'w4',
      'w3',
      'w2',
      'w1',
    ]);
    for (const row of rows) {
      expect(row.getAttribute('data-browser-diag-kind')).toBe('websocket');
      expect(row.querySelector('.browser-diag-tag')?.textContent).toBe('WS');
      expect(row.querySelector('[data-browser-diag-ws-note]')?.textContent).toBe(
        'WebSocket payloads are not captured.',
      );
    }

    // Open (101 green): counts + bytes, protocol, duration, no close details.
    const open = wsRow('w2');
    expect(open.getAttribute('data-browser-diag-tone')).toBe('ok');
    expect(open.getAttribute('data-browser-diag-ws-state')).toBe('open');
    expect(open.querySelector('[data-browser-diag-status]')?.textContent).toBe('101');
    expect(open.querySelector('[data-browser-diag-ws-counts]')?.textContent).toBe(
      'sent 2 msgs / 17 B · recv 3 msgs / 42 B',
    );
    expect(open.querySelector('[data-browser-diag-ws-close]')).toBeNull();
    expect(open.querySelector('[data-browser-diag-ws-protocol]')?.textContent).toBe(
      'protocol chat',
    );
    expect(open.textContent).toContain('1.20 s');
    expect(open.querySelector('[data-browser-diag-body]')).toBeNull();

    // Cleanly closed (muted): close code/reason; still not a failure.
    const closed = wsRow('w3');
    expect(closed.getAttribute('data-browser-diag-tone')).toBe('muted');
    expect(closed.getAttribute('data-browser-diag-ws-state')).toBe('closed');
    expect(closed.querySelector('[data-browser-diag-status]')?.textContent).toBe('1000');
    expect(closed.querySelector('[data-browser-diag-ws-close]')?.textContent).toBe(
      'close 1000 (bye)',
    );
    expect(closed.textContent).toContain('sent 1 msg / 5 B · recv 0 msgs / 0 B');

    // Abnormal close (amber): 1006 + reason + generic error text.
    const abnormal = wsRow('w4');
    expect(abnormal.getAttribute('data-browser-diag-tone')).toBe('warn');
    expect(abnormal.getAttribute('data-browser-diag-ws-state')).toBe('error');
    expect(abnormal.querySelector('[data-browser-diag-status]')?.textContent).toBe('1006');
    expect(abnormal.querySelector('[data-browser-diag-ws-close]')?.textContent).toBe(
      'close 1006 (reset by peer)',
    );
    expect(abnormal.querySelector('.browser-diag-error-text')?.textContent).toBe(
      'WebSocket error',
    );

    // Failed construction (red): failed pill + generic label.
    const failed = wsRow('w5');
    expect(failed.getAttribute('data-browser-diag-tone')).toBe('error');
    expect(failed.getAttribute('data-browser-diag-ws-state')).toBe('failed');
    expect(failed.querySelector('[data-browser-diag-status]')?.textContent).toBe('failed');
    expect(failed.querySelector('.browser-diag-error-text')?.textContent).toBe(
      'WebSocket construction failed',
    );

    // Error without a close code (red) → `error` pill.
    const errored = wsRow('w6');
    expect(errored.getAttribute('data-browser-diag-tone')).toBe('error');
    expect(errored.querySelector('[data-browser-diag-status]')?.textContent).toBe('error');

    // Connecting (pending): pending pill, no close details, no failure.
    const connecting = wsRow('w1');
    expect(connecting.getAttribute('data-browser-diag-tone')).toBe('pending');
    expect(connecting.querySelector('[data-browser-diag-status]')?.textContent).toBe('pending');
    expect(connecting.querySelector('[data-browser-diag-ws-close]')).toBeNull();

    // No WS row gets an expandable body; the footnote explains why.
    expect(diagAll('[data-browser-diag-body]')).toEqual([]);
    expect(diagAll('[data-browser-diag-body-toggle]')).toEqual([]);
    expect(container.textContent).not.toContain('Show body');
    expect(diag('[data-browser-diag-foot]')?.textContent).toContain(
      'WebSocket connections show counts/bytes only; no message payloads are stored.',
    );
  });

  it('filters All/Failed over WS rows and keeps HAR actions available for a WS-only ring', () => {
    const callbacks = renderSheet({ networkData: WS_NETWORK_DIAG });
    click(diag('[data-browser-diag-tab="network"]') as HTMLElement);
    click(diag('[data-browser-diag-filter="failed"]') as HTMLElement);
    expect(
      diagAll('[data-browser-diag-row="network"]').map((row) =>
        row.getAttribute('data-browser-diag-id'),
      ),
    ).toEqual(['w6', 'w5', 'w4']);
    const exportButton = diag('[data-browser-har-export]') as HTMLButtonElement;
    const copyButton = diag('[data-browser-har-copy]') as HTMLButtonElement;
    expect(exportButton.disabled).toBe(false);
    expect(copyButton.disabled).toBe(false);
    click(exportButton);
    click(copyButton);
    expect(callbacks.onExportHar).toHaveBeenCalledTimes(1);
    expect(callbacks.onCopyHar).toHaveBeenCalledTimes(1);
    click(diag('[data-browser-diag-filter="all"]') as HTMLElement);
    expect(diagAll('[data-browser-diag-row="network"]')).toHaveLength(6);
    click(diag('[data-browser-diag-clear]') as HTMLElement);
    expect(callbacks.onClear).toHaveBeenCalledWith('network');
  });

  it('renders untrusted WS close reason and protocol literally — never as HTML', () => {
    const hostile = '<img src=x onerror="window.__t94pwn=1">';
    const data: BrowserNetworkDiagnostics = {
      ...WS_NETWORK_DIAG,
      entries: [
        {
          ...WS_NETWORK_DIAG.entries[2]!,
          id: 'w9',
          url: 'ws://127.0.0.1:3000/hostile?token=REDACTED',
          ws: {
            ...WS_NETWORK_DIAG.entries[2]!.ws!,
            protocol: 'chat',
            closeReason: hostile,
          },
        },
      ],
      total: 1,
      matched: 1,
      returned: 1,
      errors: 0,
    };
    renderSheet({ networkData: data });
    click(diag('[data-browser-diag-tab="network"]') as HTMLElement);
    const row = wsRow('w9');
    expect(row.querySelector('img')).toBeNull();
    expect(row.querySelector('[data-browser-diag-ws-close]')?.textContent).toBe(
      `close 1000 (${hostile})`,
    );
    expect((window as unknown as { __t94pwn?: unknown }).__t94pwn).toBeUndefined();
    expect(container.textContent).toContain(hostile);
  });
});
