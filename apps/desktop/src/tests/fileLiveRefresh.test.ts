// T83 FileViewer live refresh: pure stat-poll + auto-refresh policy helpers.
import { describe, expect, it } from 'vitest';
import {
  FILE_STAT_POLL_MS,
  REFRESHING_LABEL,
  UPDATED_BADGE_MS,
  UPDATED_LABEL,
  compareFileStat,
  filePollAction,
  freshnessBadgeLabel,
  shouldPollFileStat,
  statBaselineFromFile,
} from '../lib/fileLiveRefresh';

const baseline = { size: 120, mtime_ms: 1_700_000_000_000 };

describe('T83 stat baseline + freshness comparison', () => {
  it('builds the baseline from the loaded snapshot size and mtime', () => {
    expect(statBaselineFromFile({ size: 42, mtime_ms: 1_700_000_000_123 })).toEqual({
      size: 42,
      mtime_ms: 1_700_000_000_123,
    });
    // A host that could not report mtime degrades to a size-only comparison
    // rather than treating every poll as a change.
    expect(statBaselineFromFile({ size: 42 })).toEqual({ size: 42, mtime_ms: null });
    expect(statBaselineFromFile({ size: 42, mtime_ms: null })).toEqual({
      size: 42,
      mtime_ms: null,
    });
    expect(statBaselineFromFile({ size: 42, mtime_ms: Number.NaN })).toEqual({
      size: 42,
      mtime_ms: null,
    });
  });

  it('reports current when size and mtime are unchanged', () => {
    expect(
      compareFileStat(baseline, { exists: true, size: 120, mtime_ms: 1_700_000_000_000 }),
    ).toBe('current');
  });

  it('reports changed on a new mtime or a new size', () => {
    expect(
      compareFileStat(baseline, { exists: true, size: 120, mtime_ms: 1_700_000_000_001 }),
    ).toBe('changed');
    expect(
      compareFileStat(baseline, { exists: true, size: 121, mtime_ms: 1_700_000_000_000 }),
    ).toBe('changed');
    // Same-size rewrites are caught by mtime; same-mtime appends by size.
    expect(
      compareFileStat(baseline, { exists: true, size: 121, mtime_ms: 1_700_000_000_001 }),
    ).toBe('changed');
  });

  it('reports removed whenever the path no longer exists (or is not a regular file)', () => {
    expect(compareFileStat(baseline, { exists: false, size: 0, mtime_ms: 0 })).toBe('removed');
    // Even if a weird stat still carries the old size/mtime.
    expect(compareFileStat(baseline, { exists: false, size: 120, mtime_ms: 1_700_000_000_000 })).toBe(
      'removed',
    );
  });

  it('falls back to size-only when the baseline mtime is unknown', () => {
    const unknown = { size: 120, mtime_ms: null };
    expect(compareFileStat(unknown, { exists: true, size: 120, mtime_ms: 99 })).toBe('current');
    expect(compareFileStat(unknown, { exists: true, size: 121, mtime_ms: 99 })).toBe('changed');
    expect(compareFileStat(unknown, { exists: false, size: 0, mtime_ms: 0 })).toBe('removed');
  });
});

describe('T83 poll action policy', () => {
  it('does nothing while the stat matches the snapshot', () => {
    expect(filePollAction('current', true)).toBe('none');
    expect(filePollAction('current', false)).toBe('none');
  });

  it('auto-refreshes text/Source changes and marks media as stale for the Refresh button', () => {
    expect(filePollAction('changed', true)).toBe('auto-refresh');
    expect(filePollAction('changed', false)).toBe('mark-stale');
  });

  it('never auto-refreshes a removed file, even for text previews', () => {
    expect(filePollAction('removed', true)).toBe('mark-stale');
    expect(filePollAction('removed', false)).toBe('mark-stale');
  });
});

describe('T83 poll visibility/focus and badge copy', () => {
  it('polls only while the document is visible and the window has focus', () => {
    expect(shouldPollFileStat('visible', true)).toBe(true);
    expect(shouldPollFileStat('visible', false)).toBe(false);
    expect(shouldPollFileStat('hidden', true)).toBe(false);
    expect(shouldPollFileStat('hidden', false)).toBe(false);
  });

  it('labels stale/removed files and stays silent while current', () => {
    expect(freshnessBadgeLabel('changed')).toBe('File changed — Refresh');
    expect(freshnessBadgeLabel('removed')).toBe('File removed — Refresh');
    expect(freshnessBadgeLabel('current')).toBeNull();
  });

  it('uses a ~1.8 s poll cadence and a short Updated just now confirmation', () => {
    expect(FILE_STAT_POLL_MS).toBeGreaterThanOrEqual(1500);
    expect(FILE_STAT_POLL_MS).toBeLessThanOrEqual(2000);
    expect(UPDATED_BADGE_MS).toBeGreaterThanOrEqual(1500);
    expect(UPDATED_LABEL).toBe('Updated just now');
    expect(REFRESHING_LABEL).toBe('Refreshing…');
  });
});
