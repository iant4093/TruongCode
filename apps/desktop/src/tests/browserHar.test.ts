// T88 — pure helpers for Browser Diagnostics response-body display and the
// HAR 1.2 export actions (filenames, notices, error copy). No Tauri/DOM here.
import { describe, expect, it } from 'vitest';
import {
  BROWSER_DIAG_BODY_FOOTNOTE,
  HAR_COPIED_NOTICE,
  HAR_COPY_FAILED_NOTICE,
  HAR_EMPTY_NOTICE,
  HAR_EMPTY_TITLE,
  HAR_EXPORT_FALLBACK_STEM,
  HAR_EXPORT_NAME_MAX_CHARS,
  harCopyErrorNotice,
  harExportBasename,
  harExportErrorNotice,
  harExportFilename,
  harExportSavedNotice,
} from '../lib/browserHar';
import {
  networkBodyDetailNote,
  networkBodySkippedNote,
  networkContentTypeLabel,
  networkEntryHasBody,
} from '../lib/browserDiagnostics';
import type { BrowserNetworkEntry } from '../contract';

function entry(overrides: Partial<BrowserNetworkEntry> = {}): BrowserNetworkEntry {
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
    startedAt: 1_700_000_000_000,
    pending: false,
    ...overrides,
  };
}

describe('T88 HAR export helpers', () => {
  it('derives a filesystem-safe .har filename from the page title', () => {
    expect(harExportFilename('Fixture')).toBe('Fixture.har');
    expect(harExportFilename('Checkout — payment / card?')).toBe(
      'Checkout — payment card.har',
    );
    expect(harExportFilename('  a\\b:c*d?e"f<g>h|i  ')).toBe('a b c d e f g h i.har');
    expect(harExportFilename('..')).toBe('browser-network.har');
    expect(harExportFilename('')).toBe('browser-network.har');
    expect(harExportFilename('   ')).toBe('browser-network.har');
    expect(HAR_EXPORT_FALLBACK_STEM).toBe('browser-network');
    // Control characters, dots and trailing spaces are cleaned up.
    expect(harExportFilename('tab\u0000title.\u001f...')).toBe('tab title.har');
    // Windows reserved device names are prefixed.
    expect(harExportFilename('CON')).toBe('browser-CON.har');
    expect(harExportFilename('lpt1')).toBe('browser-lpt1.har');
    // Long titles are capped at 60 code points (without splitting emoji).
    const long = '😀'.repeat(100);
    const filename = harExportFilename(long);
    expect(filename.endsWith('.har')).toBe(true);
    expect(Array.from(filename.slice(0, -4)).length).toBe(HAR_EXPORT_NAME_MAX_CHARS);
    // A title that is already a .har name does not double the extension.
    expect(harExportFilename('capture.har')).toBe('capture.har.har');
  });

  it('builds basename notices and clean error copy', () => {
    expect(harExportBasename('/Users/me/Downloads/fixture.har')).toBe('fixture.har');
    expect(harExportBasename('C:\\Users\\me\\fixture.har')).toBe('fixture.har');
    expect(harExportBasename('fixture.har')).toBe('fixture.har');
    expect(harExportBasename('')).toBe('');
    expect(harExportSavedNotice('/tmp/picked/fixture.har')).toBe(
      'HAR exported: fixture.har',
    );
    expect(harExportSavedNotice('/tmp/picked/capture')).toBe('HAR exported: capture');
    expect(HAR_COPIED_NOTICE).toBe('HAR copied to clipboard.');
    expect(HAR_COPY_FAILED_NOTICE).toContain('Could not copy HAR');
    expect(HAR_EMPTY_NOTICE).toBe('No network activity to export yet.');
    expect(HAR_EMPTY_TITLE).toBe('No network activity to export yet.');
    expect(harExportErrorNotice('Choose a .har file for the HAR export.')).toBe(
      'Could not export HAR: Choose a .har file for the HAR export.',
    );
    expect(harExportErrorNotice('   ')).toBe('Could not export HAR.');
    expect(harCopyErrorNotice('No page is loaded.')).toBe(
      'Could not copy HAR: No page is loaded.',
    );
    expect(harCopyErrorNotice('')).toBe('Could not copy HAR.');
    // The footnote states the honest limits of body capture.
    expect(BROWSER_DIAG_BODY_FOOTNOTE).toContain('text-like snippets only');
    expect(BROWSER_DIAG_BODY_FOOTNOTE).toContain('max 2,000 chars / 2 KiB');
    expect(BROWSER_DIAG_BODY_FOOTNOTE).toContain('best-effort');
    expect(BROWSER_DIAG_BODY_FOOTNOTE).toContain('do not share blindly');
  });
});

describe('T88 network body display helpers', () => {
  it('labels content types and only expands non-empty snippets', () => {
    expect(networkContentTypeLabel(entry())).toBe('');
    expect(networkContentTypeLabel(entry({ contentType: 'application/json' }))).toBe(
      'application/json',
    );
    expect(networkEntryHasBody(entry())).toBe(false);
    expect(networkEntryHasBody(entry({ bodySnippet: '' }))).toBe(false);
    expect(networkEntryHasBody(entry({ bodySnippet: '{"ok":true}' }))).toBe(true);
  });

  it('explains informative skip reasons and stays quiet for binary/empty', () => {
    expect(networkBodySkippedNote(entry())).toBe('');
    expect(networkBodySkippedNote(entry({ bodySkipped: 'not-text' }))).toBe('');
    expect(networkBodySkippedNote(entry({ bodySkipped: 'empty' }))).toBe('');
    expect(networkBodySkippedNote(entry({ bodySkipped: 'too-large' }))).toBe(
      'body skipped: over 512 KiB',
    );
    expect(networkBodySkippedNote(entry({ bodySkipped: 'streaming' }))).toBe(
      'body skipped: event stream',
    );
    expect(networkBodySkippedNote(entry({ bodySkipped: 'timeout' }))).toBe(
      'body skipped: timed out',
    );
    expect(networkBodySkippedNote(entry({ bodySkipped: 'unreadable' }))).toBe(
      'body skipped: unreadable',
    );
    expect(networkBodySkippedNote(entry({ bodySkipped: 'error' }))).toBe(
      'body skipped: read failed',
    );
  });

  it('writes truncation and redaction notes for the expanded body', () => {
    const complete = networkBodyDetailNote(entry({ bodyBytes: 34 }));
    expect(complete).toBe('Captured 34 B raw bytes. Redaction is best-effort; treat as untrusted.');
    const truncated = networkBodyDetailNote(
      entry({ bodyBytes: 2048, bodyTruncated: true }),
    );
    expect(truncated).toContain('Cut at the snippet cap');
    expect(truncated).toContain('2.0 kB raw bytes read');
    expect(truncated).toContain('2,000-char / 2 KiB limit');
    expect(truncated).toContain('Redaction is best-effort');
    // Missing bodyBytes degrades cleanly to 0 B.
    expect(networkBodyDetailNote(entry())).toContain('Captured 0 B raw bytes');
  });
});
