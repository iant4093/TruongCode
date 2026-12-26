// T95 unit tests for the pure Browser Downloads helpers.
//
// Covers status labels/counts/summary/toggle names, host + bounded URL labels,
// byte/time formatting, live-event merging (upsert, newest-first, history-cap
// trim that never drops in-flight entries) and the untrusted-data copy.
import { describe, expect, it } from 'vitest';
import type { BrowserDownload, BrowserDownloadsSnapshot } from '../contract';
import {
  BROWSER_DOWNLOADS_CLEARED_NOTICE,
  BROWSER_DOWNLOADS_CLEAR_LABEL,
  BROWSER_DOWNLOADS_EMPTY_COPY,
  BROWSER_DOWNLOADS_EMPTY_TITLE,
  BROWSER_DOWNLOADS_FOOTNOTE,
  applyDownloadEvent,
  applyDownloadSnapshot,
  downloadActionReasons,
  downloadCounts,
  downloadSourceLabel,
  downloadStatusLabel,
  downloadSummaryLabel,
  downloadTimestampTitle,
  downloadToggleLabel,
  downloadUrlLabel,
  formatDownloadRelativeTime,
  formatDownloadSize,
  isFinishedDownload,
} from '../lib/browserDownloads';

const NOW = new Date(2026, 0, 2, 3, 4, 5).getTime();

function entry(overrides: Partial<BrowserDownload> = {}): BrowserDownload {
  return {
    id: 'dl_1',
    tab_id: 'tab_1',
    tab_label: 'Tab 1',
    url: 'http://127.0.0.1:4188/report.pdf',
    filename: 'report.pdf',
    path: '/Users/alice/Downloads/TruongCode/report.pdf',
    status: 'completed',
    requested_at: NOW - 30_000,
    finished_at: NOW - 25_000,
    size_bytes: 2048,
    error: null,
    ...overrides,
  };
}

function snapshot(
  entries: BrowserDownload[],
  max_entries = 100,
): BrowserDownloadsSnapshot {
  return { entries, max_entries };
}

describe('T95 browser download helpers — labels, counts and summaries', () => {
  it('labels all three statuses and classifies finished vs in-flight', () => {
    expect(downloadStatusLabel('downloading')).toBe('Downloading');
    expect(downloadStatusLabel('completed')).toBe('Completed');
    expect(downloadStatusLabel('failed')).toBe('Failed');
    expect(isFinishedDownload(entry({ status: 'downloading' }))).toBe(false);
    expect(isFinishedDownload(entry({ status: 'completed' }))).toBe(true);
    expect(isFinishedDownload(entry({ status: 'failed' }))).toBe(true);
  });

  it('counts entries per status and builds summary + accessible toggle labels', () => {
    const entries = [
      entry({ id: 'a', status: 'downloading', finished_at: null, size_bytes: null }),
      entry({ id: 'b', status: 'completed' }),
      entry({ id: 'c', status: 'completed' }),
      entry({ id: 'd', status: 'failed', error: 'The download failed.', size_bytes: null }),
    ];
    expect(downloadCounts(entries)).toEqual({ total: 4, downloading: 1, completed: 2, failed: 1 });
    expect(downloadSummaryLabel(entries)).toBe('1 downloading · 2 completed · 1 failed');
    expect(downloadToggleLabel(entries)).toBe('Downloads, 1 in progress, 2 completed, 1 failed');

    expect(downloadCounts([])).toEqual({ total: 0, downloading: 0, completed: 0, failed: 0 });
    expect(downloadSummaryLabel([])).toBe('0 downloads');
    expect(downloadToggleLabel([])).toBe('Downloads');
    expect(downloadSummaryLabel([entry({ status: 'downloading' })])).toBe('1 downloading');
    expect(downloadSummaryLabel([entry({ status: 'failed' })])).toBe('1 failed');
    expect(downloadToggleLabel([entry({ status: 'completed' })])).toBe('Downloads, 1 completed');
    expect(downloadToggleLabel([entry({ status: 'failed' })])).toBe('Downloads, 1 failed');
  });

  it('keeps exact empty-state/notice copy', () => {
    expect(BROWSER_DOWNLOADS_EMPTY_TITLE).toBe('No downloads yet.');
    expect(BROWSER_DOWNLOADS_EMPTY_COPY).toContain('Downloads/TruongCode');
    expect(BROWSER_DOWNLOADS_EMPTY_COPY).toContain('safe name');
    expect(BROWSER_DOWNLOADS_FOOTNOTE).toContain('~/Downloads/TruongCode');
    expect(BROWSER_DOWNLOADS_FOOTNOTE.toLowerCase()).toContain('untrusted');
    expect(BROWSER_DOWNLOADS_FOOTNOTE).toContain('Nothing is opened automatically');
    expect(BROWSER_DOWNLOADS_CLEARED_NOTICE).toContain('Files stay in Downloads/TruongCode');
    expect(BROWSER_DOWNLOADS_CLEAR_LABEL).toBe('Clear history');
  });
});

describe('T95 browser download helpers — source + bounded URL labels', () => {
  it('derives the display host, unwrapping blob URLs to their origin', () => {
    expect(downloadSourceLabel('http://127.0.0.1:4188/files/report.pdf')).toBe(
      '127.0.0.1:4188',
    );
    expect(downloadSourceLabel('https://example.com/a/b?token=REDACTED')).toBe('example.com');
    expect(downloadSourceLabel('https://example.com:8443/a')).toBe('example.com:8443');
    expect(
      downloadSourceLabel('blob:http://127.0.0.1:4188/1b9d6bcd-bbfd-4b2d-9b5d-ab8dfbbd4bed'),
    ).toBe('127.0.0.1:4188');
    expect(downloadSourceLabel('blob:https://example.com/uuid')).toBe('example.com');
    expect(downloadSourceLabel('data:[omitted]')).toBe('data');
    expect(downloadSourceLabel('data:text/plain,hi')).toBe('data');
    expect(downloadSourceLabel('about:blank')).toBe('about');
    expect(downloadSourceLabel('')).toBe('unknown');
    expect(downloadSourceLabel('not a url')).toBe('unknown');
  });

  it('bounds display URLs to one line and never adds anything but an ellipsis', () => {
    expect(downloadUrlLabel('http://127.0.0.1:4188/a.pdf?token=REDACTED')).toBe(
      'http://127.0.0.1:4188/a.pdf?token=REDACTED',
    );
    const long = `http://127.0.0.1:4188/${'x'.repeat(200)}?token=REDACTED`;
    const label = downloadUrlLabel(long, 40);
    expect(label).toHaveLength(40);
    expect(label.endsWith('…')).toBe(true);
    expect(label.startsWith('http://127.0.0.1:4188/')).toBe(true);
    // Control characters are flattened to spaces, repeated whitespace collapsed.
    expect(downloadUrlLabel('http://x/a\nb\tc  d', 200)).toBe('http://x/a b c d');
    // The helper never invents or unredacts content.
    expect(downloadUrlLabel('https://x/f?token=REDACTED', 200)).not.toContain('SEKRET');
  });
});

describe('T95 browser download helpers — sizes and relative times', () => {
  it('formats byte sizes with sensible units and a dash when unknown', () => {
    expect(formatDownloadSize(null)).toBe('—');
    expect(formatDownloadSize(undefined)).toBe('—');
    expect(formatDownloadSize(-1)).toBe('—');
    expect(formatDownloadSize(Number.NaN)).toBe('—');
    expect(formatDownloadSize(0)).toBe('0 B');
    expect(formatDownloadSize(1)).toBe('1 B');
    expect(formatDownloadSize(1023)).toBe('1023 B');
    expect(formatDownloadSize(1024)).toBe('1.0 KB');
    expect(formatDownloadSize(1536)).toBe('1.5 KB');
    expect(formatDownloadSize(100 * 1024)).toBe('100 KB');
    expect(formatDownloadSize(1024 * 1024 * 2.25)).toBe('2.3 MB');
    expect(formatDownloadSize(1024 * 1024 * 1024 * 1.5)).toBe('1.5 GB');
    expect(formatDownloadSize(1024 * 1024 * 1024 * 1024 * 2)).toBe('2.0 TB');
  });

  it('formats relative times from just now through days and falls back to a date', () => {
    expect(formatDownloadRelativeTime(NOW, NOW)).toBe('just now');
    expect(formatDownloadRelativeTime(NOW - 5_000, NOW)).toBe('just now');
    expect(formatDownloadRelativeTime(NOW + 10_000, NOW)).toBe('just now'); // clock skew
    expect(formatDownloadRelativeTime(NOW - 12_000, NOW)).toBe('12 sec ago');
    expect(formatDownloadRelativeTime(NOW - 59_000, NOW)).toBe('59 sec ago');
    expect(formatDownloadRelativeTime(NOW - 60_000, NOW)).toBe('1 min ago');
    expect(formatDownloadRelativeTime(NOW - 59 * 60_000, NOW)).toBe('59 min ago');
    expect(formatDownloadRelativeTime(NOW - 60 * 60_000, NOW)).toBe('1 h ago');
    expect(formatDownloadRelativeTime(NOW - 23 * 3600_000, NOW)).toBe('23 h ago');
    expect(formatDownloadRelativeTime(NOW - 24 * 3600_000, NOW)).toBe('1 d ago');
    expect(formatDownloadRelativeTime(NOW - 29 * 24 * 3600_000, NOW)).toBe('29 d ago');
    // ≥30 days: a stable date label (YYYY-MM-DD) instead of a huge day count.
    expect(formatDownloadRelativeTime(NOW - 40 * 24 * 3600_000, NOW)).toMatch(/^\d{4}-\d{2}-\d{2}$/);
    expect(formatDownloadRelativeTime(0, NOW)).toBe('just now');
    expect(formatDownloadRelativeTime(Number.NaN, NOW)).toBe('just now');
  });

  it('builds absolute timestamp tooltips and tolerates invalid values', () => {
    expect(downloadTimestampTitle(NOW)).not.toBe('');
    expect(downloadTimestampTitle(Number.NaN)).toBe('');
    expect(downloadTimestampTitle(0)).not.toBe('');
  });
});

describe('T95 browser download helpers — live event merge + history cap', () => {
  it('prepends a new request newest-first and replaces an entry in place on finish', () => {
    const first = entry({ id: 'dl_1', status: 'completed' });
    const base = snapshot([first]);
    const downloading = entry({
      id: 'dl_2',
      filename: 'big.zip',
      status: 'downloading',
      finished_at: null,
      size_bytes: null,
    });
    const afterRequest = applyDownloadEvent(base, downloading);
    expect(afterRequest.entries.map((item) => item.id)).toEqual(['dl_2', 'dl_1']);
    expect(afterRequest.max_entries).toBe(100);

    const finished = { ...downloading, status: 'completed' as const, size_bytes: 4096, finished_at: NOW };
    const afterFinish = applyDownloadEvent(afterRequest, finished);
    expect(afterFinish.entries.map((item) => item.id)).toEqual(['dl_2', 'dl_1']);
    expect(afterFinish.entries[0].status).toBe('completed');
    expect(afterFinish.entries[0].size_bytes).toBe(4096);
    expect(afterFinish.entries[1]).toEqual(first);

    // A duplicate event for the same id never duplicates the row.
    const again = applyDownloadEvent(afterFinish, finished);
    expect(again.entries).toHaveLength(2);
    expect(again.entries.map((item) => item.id)).toEqual(['dl_2', 'dl_1']);

    // The original snapshot is not mutated (React state immutability).
    expect(base.entries.map((item) => item.id)).toEqual(['dl_1']);
  });

  it('trims the oldest finished entries to the cap and never drops in-flight rows', () => {
    const a = entry({ id: 'a', status: 'completed' });
    const b = entry({ id: 'b', status: 'failed', error: 'The download failed.' });
    const c = entry({ id: 'c', status: 'completed' });
    const cap3 = snapshot([a, b, c], 3);

    // New request → 4 entries; the oldest (c, last) finished entry is dropped.
    const d = entry({ id: 'd', status: 'downloading', finished_at: null, size_bytes: null });
    const one = applyDownloadEvent(cap3, d);
    expect(one.entries.map((item) => item.id)).toEqual(['d', 'a', 'b']);

    // All slots downloading: the UI never drops an active entry (the host caps
    // new requests before this can happen; this just refuses to lie).
    const downloading = ['d1', 'd2', 'd3'].map((id) =>
      entry({ id, status: 'downloading', finished_at: null, size_bytes: null }),
    );
    const full = snapshot(downloading, 3);
    const overflow = applyDownloadEvent(full, entry({ id: 'd4', status: 'downloading', finished_at: null, size_bytes: null }));
    expect(overflow.entries.map((item) => item.id)).toEqual(['d4', 'd1', 'd2', 'd3']);

    // An in-flight entry is skipped while a finished one further back is evicted.
    const mixed = snapshot(
      [
        entry({ id: 'x', status: 'downloading', finished_at: null, size_bytes: null }),
        entry({ id: 'y', status: 'completed' }),
        entry({ id: 'z', status: 'completed' }),
      ],
      3,
    );
    const next = applyDownloadEvent(mixed, entry({ id: 'w', status: 'completed' }));
    expect(next.entries.map((item) => item.id)).toEqual(['w', 'x', 'y']);
    expect(next.max_entries).toBe(3);
  });
});


describe('Browser download revisions and native action hints', () => {
  const first = entry({ id: 'dl_1', requested_sequence: 1, sequence: 3, open_allowed: true });
  const second = entry({ id: 'dl_2', requested_sequence: 2, sequence: 4, open_allowed: true });
  const pending = entry({
    id: 'dl_1', requested_sequence: 1, sequence: 1, open_allowed: false,
    status: 'downloading', size_bytes: null, finished_at: null,
  });
  const empty = { ...snapshot([]), sequence: 0 };

  it('orders by request even for identical timestamps and reverse completion delivery', () => {
    const newer = applyDownloadEvent(empty, second);
    const both = applyDownloadEvent(newer, first);
    expect(both.entries).toEqual([second, first]);
    expect(applyDownloadEvent(both, pending)).toBe(both);
    expect(applyDownloadEvent(both, first)).toBe(both);
    expect(applyDownloadEvent(both, { ...first, status: 'failed', sequence: 5 })).toBe(both);
    expect(applyDownloadEvent(both, entry({ id: 'dl_legacy' }))).toBe(both);
    expect(applyDownloadEvent(both, { ...first, id: 'dl_invalid', sequence: NaN })).toBe(both);
  });

  it('merges events newer than a full read and rejects stale snapshots, including after clear', () => {
    const current = applyDownloadEvent(applyDownloadEvent(empty, second), first);
    const read = { ...snapshot([pending]), sequence: 1 };
    const merged = applyDownloadSnapshot(current, read);
    expect(merged.entries).toEqual([second, first]);
    expect(merged.sequence).toBe(1);
    const clear = { ...empty, sequence: 5 };
    expect(applyDownloadSnapshot(merged, clear)).toBe(clear);
    expect(applyDownloadSnapshot(clear, read)).toBe(clear);
    expect(applyDownloadSnapshot(clear, snapshot([first]))).toBe(clear);
    expect(applyDownloadSnapshot(clear, { ...snapshot([first]), sequence: NaN })).toBe(clear);
    expect(applyDownloadSnapshot(clear, { ...snapshot([entry()]), sequence: 6 })).toBe(clear);
    expect(applyDownloadEvent(clear, second)).toBe(clear);
    expect(applyDownloadEvent(clear, pending)).toBe(clear);
  });

  it('keeps later requests and in-flight completions across a delayed clear response', () => {
    const barrier = { ...snapshot([pending]), sequence: 5 };
    const done = { ...first, sequence: 6 };
    const newest = { ...pending, id: 'dl_3', requested_sequence: 7, sequence: 7 };
    const current = applyDownloadEvent(applyDownloadEvent(applyDownloadEvent(empty, second), newest), done);
    const result = applyDownloadSnapshot(current, barrier);
    expect(result.entries).toEqual([newest, done]);
    expect(result.sequence).toBe(5);
    expect(applyDownloadEvent(result, second)).toBe(result);
  });

  it('requires a positive host hint even on macOS and rejects unsupported Windows names', () => {
    for (const win of [true, false]) {
      expect(downloadActionReasons(first, win)).toEqual({ open: '', reveal: '' });
      for (const hint of [undefined, null, 1, 'true', false]) {
        const reasons = downloadActionReasons({ ...first, open_allowed: hint as boolean }, win);
        expect(reasons.open).toContain('Reveal');
        expect(reasons.reveal).toBe('');
      }
      expect(downloadActionReasons(entry(), win).open).toContain('unavailable');
      for (const bad of [{ sequence: -1 }, { size_bytes: -1 }, { finished_at: null }, { id: '' },
        { filename: 'fake\u202e.pdf' }, { filename: '../secret.pdf' }, { requested_sequence: NaN }]) {
        expect(downloadActionReasons({ ...first, ...bad }, win).reveal).toContain('Refresh');
      }
    }
    for (const filename of ['report.exe', 'report.txt.url', 'run.LNK', 'run.cmd', 'report.pdf.zip', 'report', 'unverified.M4V']) {
      expect(downloadActionReasons({ ...first, filename }, true)).toEqual({
        open: 'This file type can only be revealed in File Explorer.', reveal: '',
      });
    }
    expect(downloadActionReasons({ ...first, filename: 'test.JPEG' }, true).open).toBe('');
    expect(downloadActionReasons({ ...first, filename: 'report.zip' }, false).open).toBe('');
  });
});
