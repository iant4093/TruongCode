// T76 — pure helpers for the Browser dock's console/network diagnostics sheet.
// Covers filtering (All/Errors/level, All/Failed), badge counts, time/duration/
// size/status formatting, empty-state copy, and the shared option/summary
// contracts used by BrowserDiagnostics.tsx.
import { describe, expect, it } from 'vitest';
import {
  BROWSER_CONSOLE_FILTER_OPTIONS,
  BROWSER_CONSOLE_LEVELS,
  consoleEmptyCopy,
  consoleEntryIsError,
  consoleLevelLabel,
  consoleLevelTitle,
  consoleSourceLabel,
  consoleSummary,
  diagnosticsErrorCount,
  filterConsoleEntries,
  filterNetworkEntries,
  formatDiagBytes,
  formatDiagClock,
  formatDiagDuration,
  formatNetworkSize,
  networkEmptyCopy,
  networkEntryFailed,
  networkEntryHasBody,
  networkKindLabel,
  networkStatusLabel,
  networkStatusTone,
  networkSummary,
  networkWebSocketCloseLabel,
  networkWebSocketCountsLabel,
  networkWebSocketInfo,
  networkWebSocketProtocolLabel,
  networkWebSocketStateLabel,
  WEB_SOCKET_NO_PAYLOAD_NOTE,
  type BrowserConsoleFilter,
  type BrowserNetworkFilter,
} from '../lib/browserDiagnostics';
import type {
  BrowserConsoleDiagnostics,
  BrowserConsoleEntry,
  BrowserConsoleLevel,
  BrowserNetworkDiagnostics,
  BrowserNetworkEntry,
  BrowserWebSocketInfo,
} from '../contract';

function consoleEntry(overrides: Partial<BrowserConsoleEntry> = {}): BrowserConsoleEntry {
  return {
    id: 'c1',
    seq: 1,
    level: 'log',
    text: 'hello',
    timestamp: new Date(2026, 0, 2, 3, 4, 5).getTime(),
    ...overrides,
  };
}

function networkEntry(overrides: Partial<BrowserNetworkEntry> = {}): BrowserNetworkEntry {
  return {
    id: 'n1',
    seq: 1,
    kind: 'fetch',
    method: 'GET',
    url: 'http://127.0.0.1:3000/api/ok',
    status: 200,
    ok: true,
    durationMs: 12,
    sizeBytes: 34,
    startedAt: new Date(2026, 0, 2, 3, 4, 5).getTime(),
    pending: false,
    sizeCapped: false,
    ...overrides,
  };
}

function consoleData(overrides: Partial<BrowserConsoleDiagnostics> = {}): BrowserConsoleDiagnostics {
  return {
    kind: 'console',
    tabId: 'tab_1',
    url: 'http://127.0.0.1:3000/',
    title: 'Fixture',
    instrumented: true,
    entries: [],
    total: 0,
    matched: 0,
    returned: 0,
    errors: 0,
    dropped: 0,
    truncated: false,
    ...overrides,
  };
}

function networkData(overrides: Partial<BrowserNetworkDiagnostics> = {}): BrowserNetworkDiagnostics {
  return {
    kind: 'network',
    tabId: 'tab_1',
    url: 'http://127.0.0.1:3000/',
    title: 'Fixture',
    instrumented: true,
    entries: [],
    total: 0,
    matched: 0,
    returned: 0,
    errors: 0,
    dropped: 0,
    truncated: false,
    ...overrides,
  };
}

describe('T76 diagnostics filters', () => {
  const entries: BrowserConsoleEntry[] = [
    consoleEntry({ id: 'c1', seq: 1, level: 'log', text: 'log line' }),
    consoleEntry({ id: 'c2', seq: 2, level: 'info', text: 'info line' }),
    consoleEntry({ id: 'c3', seq: 3, level: 'warn', text: 'warn line' }),
    consoleEntry({ id: 'c4', seq: 4, level: 'error', text: 'error line' }),
    consoleEntry({ id: 'c5', seq: 5, level: 'debug', text: 'debug line' }),
    consoleEntry({ id: 'c6', seq: 6, level: 'exception', text: 'exception line' }),
  ];

  it('treats only error and exception as console errors', () => {
    expect(entries.filter(consoleEntryIsError).map((entry) => entry.level)).toEqual([
      'error',
      'exception',
    ]);
  });

  it('filters All, Errors and every exact console level without mutating input', () => {
    const all = filterConsoleEntries(entries, 'all');
    expect(all.map((entry) => entry.id)).toEqual(['c1', 'c2', 'c3', 'c4', 'c5', 'c6']);
    expect(all).not.toBe(entries);
    const errors = filterConsoleEntries(entries, 'errors');
    expect(errors.map((entry) => entry.id)).toEqual(['c4', 'c6']);
    for (const level of BROWSER_CONSOLE_LEVELS) {
      const filtered = filterConsoleEntries(entries, level as BrowserConsoleFilter);
      expect(filtered.length).toBe(1);
      expect(filtered[0].level).toBe(level);
    }
    expect(filterConsoleEntries([], 'errors')).toEqual([]);
    expect(filterConsoleEntries(entries, 'debug').map((entry) => entry.id)).toEqual(['c5']);
    expect(entries.length).toBe(6);
  });

  it('defines All/Errors plus every level in the console select options', () => {
    const values = BROWSER_CONSOLE_FILTER_OPTIONS.map((option) => option.value);
    expect(values).toEqual(['all', 'errors', ...BROWSER_CONSOLE_LEVELS]);
    expect(BROWSER_CONSOLE_LEVELS).toEqual(['log', 'info', 'warn', 'error', 'debug', 'exception']);
    for (const option of BROWSER_CONSOLE_FILTER_OPTIONS) {
      expect(option.label.trim().length).toBeGreaterThan(0);
    }
  });

  it('treats settled non-2xx/zero-status requests as failed but never pending ones', () => {
    expect(networkEntryFailed(networkEntry({ status: 200, ok: true }))).toBe(false);
    expect(networkEntryFailed(networkEntry({ status: 404, ok: false }))).toBe(true);
    expect(networkEntryFailed(networkEntry({ status: 500, ok: false }))).toBe(true);
    expect(networkEntryFailed(networkEntry({ status: 0, ok: false }))).toBe(true);
    expect(
      networkEntryFailed(networkEntry({ status: 0, ok: false, pending: true })),
    ).toBe(false);
    expect(
      networkEntryFailed(networkEntry({ status: 200, ok: true, pending: true })),
    ).toBe(false);
  });

  it('filters network All/Failed (pending excluded from Failed, newest order preserved)', () => {
    const entries: BrowserNetworkEntry[] = [
      networkEntry({ id: 'n1', seq: 1, status: 200, ok: true }),
      networkEntry({ id: 'n2', seq: 2, status: 404, ok: false }),
      networkEntry({ id: 'n3', seq: 3, status: 0, ok: false, pending: true }),
      networkEntry({ id: 'n4', seq: 4, status: 0, ok: false, error: 'TypeError: Failed to fetch' }),
      networkEntry({ id: 'n5', seq: 5, kind: 'resource', status: 0, ok: false }),
    ];
    const all = filterNetworkEntries(entries, 'all');
    expect(all.map((entry) => entry.id)).toEqual(['n1', 'n2', 'n3', 'n4', 'n5']);
    expect(all).not.toBe(entries);
    const failed = filterNetworkEntries(entries, 'failed');
    expect(failed.map((entry) => entry.id)).toEqual(['n2', 'n4', 'n5']);
    const filter: BrowserNetworkFilter = 'failed';
    expect(filterNetworkEntries(entries, filter)).toHaveLength(3);
  });

  it('sums console + network error counts for the Diagnostics toggle badge', () => {
    expect(diagnosticsErrorCount(null, null)).toBe(0);
    expect(diagnosticsErrorCount(consoleData({ errors: 2 }), null)).toBe(2);
    expect(diagnosticsErrorCount(null, networkData({ errors: 3 }))).toBe(3);
    expect(
      diagnosticsErrorCount(consoleData({ errors: 2 }), networkData({ errors: 3 })),
    ).toBe(5);
  });
});

describe('T76 diagnostics formatting', () => {
  it('formats local wall-clock time from epoch ms and degrades on bad values', () => {
    expect(formatDiagClock(new Date(2026, 0, 2, 3, 4, 5).getTime())).toBe('03:04:05');
    expect(formatDiagClock(new Date(2026, 11, 31, 23, 59, 59).getTime())).toBe('23:59:59');
    expect(formatDiagClock(0)).toBe('—');
    expect(formatDiagClock(-1)).toBe('—');
    expect(formatDiagClock(Number.NaN)).toBe('—');
    expect(formatDiagClock(Number.POSITIVE_INFINITY)).toBe('—');
  });

  it('formats durations compactly at ms and second scales', () => {
    expect(formatDiagDuration(0)).toBe('0 ms');
    expect(formatDiagDuration(12)).toBe('12 ms');
    expect(formatDiagDuration(999)).toBe('999 ms');
    expect(formatDiagDuration(1000)).toBe('1.00 s');
    expect(formatDiagDuration(1234)).toBe('1.23 s');
    expect(formatDiagDuration(12345)).toBe('12.3 s');
    expect(formatDiagDuration(-1)).toBe('—');
    expect(formatDiagDuration(Number.NaN)).toBe('—');
  });

  it('formats byte sizes in B / kB / MB and marks capped reads with +', () => {
    expect(formatDiagBytes(0)).toBe('0 B');
    expect(formatDiagBytes(34)).toBe('34 B');
    expect(formatDiagBytes(512)).toBe('512 B');
    expect(formatDiagBytes(1024)).toBe('1.0 kB');
    expect(formatDiagBytes(1536)).toBe('1.5 kB');
    expect(formatDiagBytes(10240)).toBe('10 kB');
    expect(formatDiagBytes(1048576)).toBe('1.0 MB');
    expect(formatDiagBytes(65536, true)).toBe('64 kB+');
    expect(formatDiagBytes(-1)).toBe('—');
    expect(formatDiagBytes(Number.NaN)).toBe('—');
  });

  it('hides unmeasured sizes and keeps capped measurements visible', () => {
    expect(formatNetworkSize(networkEntry({ sizeBytes: 0, sizeCapped: false }))).toBe('');
    expect(formatNetworkSize(networkEntry({ sizeBytes: 34 }))).toBe('34 B');
    expect(formatNetworkSize(networkEntry({ sizeBytes: 0, sizeCapped: true }))).toBe('0 B+');
    expect(formatNetworkSize(networkEntry({ sizeBytes: 65536, sizeCapped: true }))).toBe('64 kB+');
  });

  it('maps network status to tone + label (ok / warn / error / pending)', () => {
    const cases: Array<[Partial<BrowserNetworkEntry>, string, string]> = [
      [{ status: 200, ok: true, pending: false }, '200', 'ok'],
      [{ status: 204, ok: true, pending: false }, '204', 'ok'],
      [{ status: 302, ok: false, pending: false }, '302', 'warn'],
      [{ status: 404, ok: false, pending: false }, '404', 'warn'],
      [{ status: 500, ok: false, pending: false }, '500', 'error'],
      [{ status: 0, ok: false, pending: false, error: 'TypeError: Failed to fetch' }, 'failed', 'error'],
      [{ status: 0, ok: false, pending: true }, 'pending', 'pending'],
      [{ status: 200, ok: true, pending: true }, 'pending', 'pending'],
    ];
    for (const [overrides, label, tone] of cases) {
      const entry = networkEntry(overrides);
      expect(networkStatusLabel(entry)).toBe(label);
      expect(networkStatusTone(entry)).toBe(tone);
    }
  });

  it('labels console levels and network kinds (resource subtype included)', () => {
    const expected: Array<[BrowserConsoleLevel, string, string]> = [
      ['log', 'LOG', 'Log'],
      ['info', 'INFO', 'Info'],
      ['warn', 'WARN', 'Warning'],
      ['error', 'ERROR', 'Error'],
      ['debug', 'DEBUG', 'Debug'],
      ['exception', 'EXCEPTION', 'Uncaught exception / rejection'],
    ];
    for (const [level, label, title] of expected) {
      expect(consoleLevelLabel(level)).toBe(label);
      expect(consoleLevelTitle(level)).toBe(title);
    }
    expect(networkKindLabel(networkEntry({ kind: 'fetch' }))).toBe('fetch');
    expect(networkKindLabel(networkEntry({ kind: 'xhr' }))).toBe('xhr');
    expect(
      networkKindLabel(networkEntry({ kind: 'resource', resourceType: 'image' })),
    ).toBe('resource/image');
    expect(networkKindLabel(networkEntry({ kind: 'resource' }))).toBe('resource');
  });

  it('builds console source labels from source + line', () => {
    expect(consoleSourceLabel(consoleEntry())).toBe('');
    expect(consoleSourceLabel(consoleEntry({ source: 'https://example.com/app.js' }))).toBe(
      'https://example.com/app.js',
    );
    expect(
      consoleSourceLabel(
        consoleEntry({ source: 'https://example.com/app.js', line: 12 }),
      ),
    ).toBe('https://example.com/app.js:12');
    expect(consoleSourceLabel(consoleEntry({ source: 'about:blank', line: 1 }))).toBe(
      'about:blank:1',
    );
  });
});

describe('T76 diagnostics empty states and summaries', () => {
  it('uses the exact empty-state copy', () => {
    expect(consoleEmptyCopy(0, 'all')).toBe('No console messages yet.');
    expect(consoleEmptyCopy(0, 'errors')).toBe('No console messages yet.');
    expect(consoleEmptyCopy(3, 'all')).toBe('No console messages yet.');
    expect(consoleEmptyCopy(3, 'errors')).toBe('No console messages match this filter.');
    expect(consoleEmptyCopy(3, 'warn')).toBe('No console messages match this filter.');
    expect(networkEmptyCopy(0, 'all')).toBe('No network activity yet.');
    expect(networkEmptyCopy(0, 'failed')).toBe('No network activity yet.');
    expect(networkEmptyCopy(3, 'all')).toBe('No network activity yet.');
    expect(networkEmptyCopy(3, 'failed')).toBe('No failed network activity.');
  });

  it('summarizes counts, errors and ring-buffer drops', () => {
    expect(consoleSummary(null)).toBe('');
    expect(consoleSummary(consoleData({ total: 0 }))).toBe('0 messages');
    expect(consoleSummary(consoleData({ total: 1 }))).toBe('1 message');
    expect(consoleSummary(consoleData({ total: 5, errors: 2 }))).toBe('5 messages · 2 errors');
    expect(
      consoleSummary(consoleData({ total: 5, errors: 1, dropped: 4 })),
    ).toBe('5 messages · 1 error · 4 dropped');
    expect(networkSummary(null)).toBe('');
    expect(networkSummary(networkData({ total: 1 }))).toBe('1 request');
    expect(networkSummary(networkData({ total: 6, errors: 2 }))).toBe('6 requests · 2 failed');
    expect(
      networkSummary(networkData({ total: 6, errors: 0, dropped: 10 })),
    ).toBe('6 requests · 10 dropped');
  });
});

function wsEntry(
  ws: Partial<BrowserWebSocketInfo> = {},
  overrides: Partial<BrowserNetworkEntry> = {},
): BrowserNetworkEntry {
  return networkEntry({
    kind: 'websocket',
    method: 'WS',
    url: 'ws://127.0.0.1:3000/socket?token=REDACTED',
    status: 101,
    ok: true,
    durationMs: 1200,
    sizeBytes: 0,
    sizeCapped: false,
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
      ...ws,
    },
    ...overrides,
  });
}

describe('T94 WebSocket diagnostics helpers', () => {
  it('labels WS rows, counts/bytes, close details, protocol and state', () => {
    const open = wsEntry();
    expect(networkKindLabel(open)).toBe('WS');
    expect(networkWebSocketInfo(open)?.state).toBe('open');
    expect(networkStatusTone(open)).toBe('ok');
    expect(networkStatusLabel(open)).toBe('101');
    expect(networkWebSocketCountsLabel(open)).toBe('sent 2 msgs / 17 B · recv 3 msgs / 42 B');
    expect(networkWebSocketCloseLabel(open)).toBe('');
    expect(networkWebSocketProtocolLabel(open)).toBe('protocol chat');
    expect(networkWebSocketStateLabel(open)).toBe('Open (handshake succeeded, 101)');
    expect(networkEntryFailed(open)).toBe(false);
    expect(networkEntryHasBody(open)).toBe(false);
    expect(WEB_SOCKET_NO_PAYLOAD_NOTE).toBe('WebSocket payloads are not captured.');

    const singular = wsEntry(
      { protocol: '', sentMessages: 1, receivedMessages: 0, sentBytes: 5, receivedBytes: 0 },
      { status: 101, ok: true },
    );
    expect(networkWebSocketCountsLabel(singular)).toBe('sent 1 msg / 5 B · recv 0 msgs / 0 B');
    expect(networkWebSocketProtocolLabel(singular)).toBe('');
    expect(networkWebSocketCloseLabel(singular)).toBe('');
  });

  it('maps every WS state to status tone, pill label and failure semantics', () => {
    const connecting = wsEntry(
      { state: 'connecting', protocol: '' },
      { status: 0, ok: false, pending: true },
    );
    expect(networkStatusTone(connecting)).toBe('pending');
    expect(networkStatusLabel(connecting)).toBe('pending');
    expect(networkEntryFailed(connecting)).toBe(false);
    expect(networkWebSocketStateLabel(connecting)).toBe('Connecting (handshake in flight)');

    const closing = wsEntry(
      { state: 'closing', protocol: '' },
      { status: 101, ok: false, pending: true },
    );
    expect(networkStatusTone(closing)).toBe('pending');
    expect(networkStatusLabel(closing)).toBe('closing');
    expect(networkEntryFailed(closing)).toBe(false);
    expect(networkWebSocketStateLabel(closing)).toBe('Closing (close handshake in flight)');

    const closed = wsEntry(
      { state: 'closed', closeCode: 1000, closeReason: 'bye' },
      { status: 101, ok: true },
    );
    expect(networkStatusTone(closed)).toBe('muted');
    expect(networkStatusLabel(closed)).toBe('1000');
    expect(networkWebSocketCloseLabel(closed)).toBe('close 1000 (bye)');
    expect(networkWebSocketStateLabel(closed)).toBe('Closed cleanly');
    expect(networkEntryFailed(closed)).toBe(false);

    const closedNoCode = wsEntry(
      { state: 'closed', closeCode: 0, closeReason: '' },
      { status: 101, ok: true },
    );
    expect(networkStatusLabel(closedNoCode)).toBe('closed');

    const abnormal = wsEntry(
      {
        state: 'error',
        closeCode: 1006,
        closeReason: 'reset by peer',
        error: 'WebSocket error',
      },
      { status: 101, ok: false, error: 'WebSocket error' },
    );
    expect(networkStatusTone(abnormal)).toBe('warn');
    expect(networkStatusLabel(abnormal)).toBe('1006');
    expect(networkWebSocketCloseLabel(abnormal)).toBe('close 1006 (reset by peer)');
    expect(networkWebSocketStateLabel(abnormal)).toBe('Abnormal close (1006)');
    expect(networkEntryFailed(abnormal)).toBe(true);

    const errored = wsEntry(
      { state: 'error', closeCode: 0, closeReason: '', error: 'WebSocket error' },
      { status: 0, ok: false, error: 'WebSocket error' },
    );
    expect(networkStatusTone(errored)).toBe('error');
    expect(networkStatusLabel(errored)).toBe('error');
    expect(networkWebSocketCloseLabel(errored)).toBe('');
    expect(networkWebSocketStateLabel(errored)).toBe('WebSocket error');
    expect(networkEntryFailed(errored)).toBe(true);

    const failed = wsEntry(
      {
        state: 'failed',
        protocol: '',
        closeCode: 0,
        closeReason: '',
        error: 'WebSocket construction failed',
      },
      { status: 0, ok: false, error: 'WebSocket construction failed' },
    );
    expect(networkStatusTone(failed)).toBe('error');
    expect(networkStatusLabel(failed)).toBe('failed');
    expect(networkWebSocketStateLabel(failed)).toBe('WebSocket construction failed');
    expect(networkEntryFailed(failed)).toBe(true);
  });

  it('filters All/Failed over WS rows and leaves non-WS helpers untouched', () => {
    const open = wsEntry();
    const closed = wsEntry({ state: 'closed', closeCode: 1000 }, { status: 101, ok: true });
    const abnormal = wsEntry(
      { state: 'error', closeCode: 1006, error: 'WebSocket error' },
      { status: 101, ok: false, error: 'WebSocket error' },
    );
    const failed = wsEntry(
      { state: 'failed', error: 'WebSocket construction failed' },
      { status: 0, ok: false, error: 'WebSocket construction failed' },
    );
    const connecting = wsEntry(
      { state: 'connecting', protocol: '' },
      { status: 0, ok: false, pending: true },
    );
    const fetch = networkEntry();
    expect(filterNetworkEntries([open, closed, abnormal, failed, connecting, fetch], 'all')).toHaveLength(6);
    expect(
      filterNetworkEntries([open, closed, abnormal, failed, connecting, fetch], 'failed').map(
        (entry) => entry.id,
      ),
    ).toEqual([abnormal.id, failed.id]);

    // Non-WS entries: T76 behaviour is unchanged and ws-only helpers are empty.
    expect(networkWebSocketInfo(fetch)).toBeUndefined();
    expect(networkWebSocketCountsLabel(fetch)).toBe('');
    expect(networkWebSocketCloseLabel(fetch)).toBe('');
    expect(networkWebSocketProtocolLabel(fetch)).toBe('');
    expect(networkWebSocketStateLabel(fetch)).toBe('');
    expect(networkStatusTone(fetch)).toBe('ok');
    expect(networkStatusLabel(fetch)).toBe('200');
    expect(networkEntryFailed(fetch)).toBe(false);

    // A WS entry never exposes a body expander, even if a tampered payload
    // somehow carried body fields.
    const withSmuggledBody = wsEntry({}, { bodySnippet: 'SECRET', contentType: 'text/plain' });
    expect(networkEntryHasBody(withSmuggledBody)).toBe(false);
  });
});
