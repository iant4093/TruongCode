import { describe, expect, it } from 'vitest';
import type { UpdateFeedStatus } from '../contract';
import {
  UPDATE_BRIDGE_UNAVAILABLE_MESSAGE,
  UPDATE_RELEASE_CHANGED,
  confirmedVersion,
  canCheckForUpdates,
  canCloseUpdateDialog,
  canInstallUpdate,
  describeUpdateProgress,
  formatBytes,
  initialUpdateState,
  isUpdateInFlight,
  normalizeUpdateFeed,
  normalizeUpdateProgress,
  progressPercent,
  updateErrorMessage,
  updateFeedOutcome,
  updateReducer,
  versionLabel,
  type UpdateAction,
  type UpdateState,
} from '../lib/update';

const AVAILABLE_FEED: UpdateFeedStatus = {
  available: true,
  version: '0.2.0',
  notes: 'Adds the Copper Tide update dialog.\n\n- Signed releases\n- Restart hand-off',
};

const UP_TO_DATE_FEED: UpdateFeedStatus = { available: false, version: null, notes: null };

const UNAVAILABLE_FEED: UpdateFeedStatus = {
  available: false,
  version: null,
  notes: 'GitHub Releases could not be reached.',
};

function run(state: UpdateState, ...actions: UpdateAction[]): UpdateState {
  return actions.reduce(updateReducer, state);
}

function availableState(): UpdateState {
  return run(
    initialUpdateState(),
    { type: 'check-started' },
    { type: 'check-succeeded', feed: AVAILABLE_FEED },
  );
}

function confirmingState(): UpdateState {
  return updateReducer(availableState(), { type: 'install-requested' });
}

describe('normalizeUpdateFeed', () => {
  it('keeps a valid feed payload and trims text fields', () => {
    expect(
      normalizeUpdateFeed({ available: true, version: ' 1.2.3 ', notes: '  Notes\n' }),
    ).toEqual({ available: true, version: '1.2.3', notes: 'Notes' });
  });

  it('turns unavailable, blank, and missing fields into nulls', () => {
    expect(normalizeUpdateFeed({ available: false, version: '  ', notes: null })).toEqual({
      available: false,
      version: null,
      notes: null,
    });
    expect(normalizeUpdateFeed({ available: false })).toEqual({
      available: false,
      version: null,
      notes: null,
    });
  });

  it('only trusts a literal true for availability and survives junk payloads', () => {
    expect(normalizeUpdateFeed({ available: 'true', version: 42, notes: ['x'] })).toEqual({
      available: false,
      version: null,
      notes: null,
    });
    expect(normalizeUpdateFeed(null)).toEqual({ available: false, version: null, notes: null });
    expect(normalizeUpdateFeed('available')).toEqual({
      available: false,
      version: null,
      notes: null,
    });
    expect(normalizeUpdateFeed([])).toEqual({ available: false, version: null, notes: null });
    expect(normalizeUpdateFeed(undefined)).toEqual({
      available: false,
      version: null,
      notes: null,
    });
  });
});

describe('normalizeUpdateProgress', () => {
  it('keeps valid payloads and clamps negative byte counts to zero', () => {
    expect(normalizeUpdateProgress({ downloaded: 512, total: 2048, finished: false })).toEqual({
      downloaded: 512,
      total: 2048,
      finished: false,
    });
    expect(normalizeUpdateProgress({ downloaded: -20, total: 0, finished: 'yes' })).toEqual({
      downloaded: 0,
      total: null,
      finished: false,
    });
  });

  it('maps non-positive or non-finite totals to an unknown size', () => {
    for (const total of [0, -5, Number.NaN, Number.POSITIVE_INFINITY, null, undefined, '12']) {
      expect(normalizeUpdateProgress({ downloaded: 10, total, finished: true })).toEqual({
        downloaded: 10,
        total: null,
        finished: true,
      });
    }
  });

  it('drops payloads without a finite downloaded byte count', () => {
    expect(normalizeUpdateProgress(null)).toBeNull();
    expect(normalizeUpdateProgress('progress')).toBeNull();
    expect(normalizeUpdateProgress([])).toBeNull();
    expect(normalizeUpdateProgress({})).toBeNull();
    expect(normalizeUpdateProgress({ downloaded: '10', total: 20, finished: false })).toBeNull();
    expect(
      normalizeUpdateProgress({ downloaded: Number.NaN, total: 20, finished: false }),
    ).toBeNull();
    expect(
      normalizeUpdateProgress({ downloaded: Number.POSITIVE_INFINITY, total: 20, finished: false }),
    ).toBeNull();
  });
});

describe('updateFeedOutcome', () => {
  it('classifies available, up-to-date, and unavailable feeds', () => {
    expect(updateFeedOutcome(AVAILABLE_FEED)).toEqual({
      kind: 'available',
      version: '0.2.0',
      notes: AVAILABLE_FEED.notes,
    });
    expect(updateFeedOutcome({ available: true, version: null, notes: null })).toEqual({
      kind: 'available',
      version: null,
      notes: null,
    });
    expect(updateFeedOutcome(UP_TO_DATE_FEED)).toEqual({ kind: 'up-to-date' });
    expect(updateFeedOutcome(UNAVAILABLE_FEED)).toEqual({
      kind: 'unavailable',
      message: 'GitHub Releases could not be reached.',
    });
  });

  it('does not confuse a blank note with an unavailable feed', () => {
    expect(updateFeedOutcome({ available: false, version: null, notes: '   ' })).toEqual({
      kind: 'up-to-date',
    });
    expect(updateFeedOutcome(null)).toBeNull();
  });
});

describe('progressPercent', () => {
  it('computes a floored, clamped percentage when the total is known', () => {
    expect(progressPercent({ downloaded: 0, total: 100, finished: false })).toBe(0);
    expect(progressPercent({ downloaded: 1, total: 4, finished: false })).toBe(25);
    expect(progressPercent({ downloaded: 2, total: 3, finished: false })).toBe(66);
    // Multiplying before dividing keeps these exact percentages off the floor.
    expect(progressPercent({ downloaded: 29, total: 100, finished: false })).toBe(29);
    expect(progressPercent({ downloaded: 57, total: 100, finished: false })).toBe(57);
    expect(progressPercent({ downloaded: 100, total: 100, finished: false })).toBe(100);
    expect(progressPercent({ downloaded: 150, total: 100, finished: false })).toBe(100);
    expect(progressPercent({ downloaded: -50, total: 100, finished: false })).toBe(0);
  });

  it('returns null while the total is null or unusable', () => {
    expect(progressPercent(null)).toBeNull();
    expect(progressPercent({ downloaded: 500, total: null, finished: false })).toBeNull();
    expect(progressPercent({ downloaded: 500, total: 0, finished: false })).toBeNull();
    expect(progressPercent({ downloaded: 500, total: -10, finished: false })).toBeNull();
    expect(progressPercent({ downloaded: 500, total: Number.NaN, finished: false })).toBeNull();
    expect(progressPercent({ downloaded: 500, total: Number.POSITIVE_INFINITY, finished: false })).toBeNull();
    expect(progressPercent({ downloaded: Number.NaN, total: 100, finished: false })).toBe(0);
  });

  it('treats a finished event as 100% even when the total was never known', () => {
    expect(progressPercent({ downloaded: 500, total: null, finished: true })).toBe(100);
    expect(progressPercent({ downloaded: 0, total: 0, finished: true })).toBe(100);
    expect(progressPercent({ downloaded: 500, total: 1000, finished: true })).toBe(100);
  });
});

describe('formatBytes', () => {
  it('formats byte sizes with decimal units across magnitudes', () => {
    expect(formatBytes(0)).toBe('0 B');
    expect(formatBytes(-5)).toBe('0 B');
    expect(formatBytes(Number.NaN)).toBe('0 B');
    expect(formatBytes(Number.POSITIVE_INFINITY)).toBe('0 B');
    expect(formatBytes(null)).toBe('0 B');
    expect(formatBytes(undefined)).toBe('0 B');
    expect(formatBytes(512)).toBe('512 B');
    expect(formatBytes(999)).toBe('999 B');
    expect(formatBytes(1000)).toBe('1 KB');
    expect(formatBytes(1500)).toBe('1.5 KB');
    expect(formatBytes(12_345)).toBe('12.3 KB');
    expect(formatBytes(123_456)).toBe('123 KB');
    expect(formatBytes(1_500_000)).toBe('1.5 MB');
    expect(formatBytes(12_345_678)).toBe('12.3 MB');
    expect(formatBytes(123_456_789)).toBe('123 MB');
    expect(formatBytes(1_000_000_000)).toBe('1 GB');
  });

  it('promotes values that round up to the next unit', () => {
    expect(formatBytes(999_600)).toBe('1 MB');
    expect(formatBytes(999_499)).toBe('999 KB');
    expect(formatBytes(1_999_999)).toBe('2 MB');
  });
});

describe('describeUpdateProgress', () => {
  it('describes a known-size download with bytes, percent, and an aria sentence', () => {
    expect(
      describeUpdateProgress({ downloaded: 4_200_000, total: 12_000_000, finished: false }),
    ).toEqual({
      percent: 35,
      bytes: '4.2 MB of 12 MB',
      aria: '4.2 MB of 12 MB downloaded, 35%',
    });
  });

  it('describes a download whose total is unknown without inventing a percentage', () => {
    expect(describeUpdateProgress({ downloaded: 1_500_000, total: null, finished: false })).toEqual(
      {
        percent: null,
        bytes: '1.5 MB downloaded',
        aria: '1.5 MB downloaded, total size unknown',
      },
    );
  });

  it('describes a finished download', () => {
    expect(
      describeUpdateProgress({ downloaded: 12_000_000, total: 12_000_000, finished: true }),
    ).toEqual({
      percent: 100,
      bytes: 'Download complete · 12 MB',
      aria: 'Download complete, 12 MB',
    });
    expect(describeUpdateProgress({ downloaded: 0, total: null, finished: true })).toEqual({
      percent: 100,
      bytes: 'Download complete',
      aria: 'Download complete',
    });
  });

  it('clamps an over-reported download to the total for display', () => {
    expect(describeUpdateProgress({ downloaded: 200, total: 100, finished: false })).toEqual({
      percent: 100,
      bytes: '100 B of 100 B',
      aria: '100 B of 100 B downloaded, 100%',
    });
  });

  it('treats a zero total as unknown and negative bytes as zero', () => {
    expect(describeUpdateProgress({ downloaded: 500, total: 0, finished: false })).toEqual({
      percent: null,
      bytes: '500 B downloaded',
      aria: '500 B downloaded, total size unknown',
    });
    expect(describeUpdateProgress({ downloaded: -500, total: 1000, finished: false })).toEqual({
      percent: 0,
      bytes: '0 B of 1 KB',
      aria: '0 B of 1 KB downloaded, 0%',
    });
  });

  it('describes the starting state before any progress event arrives', () => {
    expect(describeUpdateProgress(null)).toEqual({
      percent: null,
      bytes: 'Starting download…',
      aria: 'Download starting; total size unknown',
    });
  });
});

describe('versionLabel', () => {
  it('normalises version labels with a single v prefix', () => {
    expect(versionLabel('0.1.0')).toBe('v0.1.0');
    expect(versionLabel('v1.2.3')).toBe('v1.2.3');
    expect(versionLabel(' V2.0.0 ')).toBe('v2.0.0');
    expect(versionLabel('1.0.0-rc.1')).toBe('v1.0.0-rc.1');
    expect(versionLabel(null)).toBe('');
    expect(versionLabel(undefined)).toBe('');
    expect(versionLabel('   ')).toBe('');
  });
});

describe('updateErrorMessage', () => {
  it('passes host error strings and Error messages through', () => {
    expect(updateErrorMessage('Signature verification failed for latest.json')).toBe(
      'Signature verification failed for latest.json',
    );
    expect(updateErrorMessage('  feed unreachable  ')).toBe('feed unreachable');
    expect(updateErrorMessage(new Error('Install lock is already held'))).toBe(
      'Install lock is already held',
    );
  });

  it('maps a missing browser IPC bridge to calm preview copy', () => {
    expect(
      updateErrorMessage(new TypeError("Cannot read properties of undefined (reading 'invoke')")),
    ).toBe(UPDATE_BRIDGE_UNAVAILABLE_MESSAGE);
    expect(
      updateErrorMessage(
        new TypeError(
          "undefined is not an object (evaluating 'window.__TAURI_INTERNALS__.invoke')",
        ),
      ),
    ).toBe(UPDATE_BRIDGE_UNAVAILABLE_MESSAGE);
  });

  it('falls back when the updater rejects without a reason', () => {
    const fallback = 'The updater did not respond. Try again in a moment.';
    expect(updateErrorMessage(null)).toBe(fallback);
    expect(updateErrorMessage(undefined)).toBe(fallback);
    expect(updateErrorMessage('   ')).toBe(fallback);
  });
});

describe('updateReducer — check flow', () => {
  it('starts idle without a feed, progress, or error', () => {
    expect(initialUpdateState()).toEqual({
      phase: 'idle',
      feed: null,
      progress: null,
      error: null,
    });
  });

  it('walks idle → checking → available with a normalised feed', () => {
    const checking = updateReducer(initialUpdateState(), { type: 'check-started' });
    expect(checking).toEqual({ phase: 'checking', feed: null, progress: null, error: null });
    const state = updateReducer(checking, {
      type: 'check-succeeded',
      feed: { available: true, version: ' 0.2.0 ', notes: '  Notes  ' },
    });
    expect(state).toEqual({
      phase: 'available',
      feed: { available: true, version: '0.2.0', notes: 'Notes' },
      progress: null,
      error: null,
    });
  });

  it('classifies a bare available:false feed as up to date', () => {
    const state = run(
      initialUpdateState(),
      { type: 'check-started' },
      { type: 'check-succeeded', feed: UP_TO_DATE_FEED },
    );
    expect(state.phase).toBe('up-to-date');
    expect(state.feed).toEqual(UP_TO_DATE_FEED);
    expect(state.error).toBeNull();
  });

  it('classifies available:false with notes as unavailable, not an error', () => {
    const state = run(
      initialUpdateState(),
      { type: 'check-started' },
      { type: 'check-succeeded', feed: UNAVAILABLE_FEED },
    );
    expect(state.phase).toBe('unavailable');
    expect(state.error).toBeNull();
    expect(state.feed).toEqual(UNAVAILABLE_FEED);
  });

  it('keeps a readable error when the check rejects, with a fallback for empty text', () => {
    const failed = run(
      initialUpdateState(),
      { type: 'check-started' },
      { type: 'check-failed', message: ' release feed offline ' },
    );
    expect(failed).toEqual({
      phase: 'error',
      feed: null,
      progress: null,
      error: 'release feed offline',
    });
    const blank = run(
      initialUpdateState(),
      { type: 'check-started' },
      { type: 'check-failed', message: '   ' },
    );
    expect(blank.error).toBe('The updater did not respond. Try again in a moment.');
  });

  it('allows re-checking from settled states and clears the old result', () => {
    const settled = [
      initialUpdateState(),
      availableState(),
      run(initialUpdateState(), { type: 'check-started' }, { type: 'check-succeeded', feed: UP_TO_DATE_FEED }),
      run(initialUpdateState(), { type: 'check-started' }, { type: 'check-succeeded', feed: UNAVAILABLE_FEED }),
      run(initialUpdateState(), { type: 'check-started' }, { type: 'check-failed', message: 'offline' }),
    ];
    for (const state of settled) {
      expect(updateReducer(state, { type: 'check-started' })).toEqual({
        phase: 'checking',
        feed: null,
        progress: null,
        error: null,
      });
    }
  });

  it('a failed re-check no longer offers the previously available install', () => {
    const checking = updateReducer(availableState(), { type: 'check-started' });
    expect(checking.feed).toBeNull();
    const failed = updateReducer(checking, { type: 'check-failed', message: 'offline' });
    expect(failed.phase).toBe('error');
    expect(canInstallUpdate(failed)).toBe(false);
  });

  it('ignores check actions outside the checking phase', () => {
    const checking = updateReducer(initialUpdateState(), { type: 'check-started' });
    expect(updateReducer(checking, { type: 'check-started' })).toBe(checking);
    const available = availableState();
    expect(updateReducer(available, { type: 'check-succeeded', feed: UP_TO_DATE_FEED })).toBe(
      available,
    );
    expect(updateReducer(available, { type: 'check-failed', message: 'late' })).toBe(available);
    const confirming = confirmingState();
    expect(updateReducer(confirming, { type: 'check-started' })).toBe(confirming);
  });
});

describe('updateReducer — install flow', () => {
  it('asks for confirmation before downloading and can cancel back to available', () => {
    const confirming = confirmingState();
    expect(confirming.phase).toBe('confirming');
    expect(confirming.feed).toEqual(AVAILABLE_FEED);
    expect(confirming.progress).toBeNull();
    expect(confirming.error).toBeNull();
    // Confirming is not yet an in-flight install, so closing/checking stay allowed.
    expect(isUpdateInFlight(confirming.phase)).toBe(false);
    expect(canInstallUpdate(confirming)).toBe(false);

    const cancelled = updateReducer(confirming, { type: 'install-cancelled' });
    expect(cancelled).toEqual({
      phase: 'available',
      feed: AVAILABLE_FEED,
      progress: null,
      error: null,
    });
  });

  it('moves from confirming to downloading with empty progress', () => {
    const state = updateReducer(confirmingState(), { type: 'install-started' });
    expect(state.phase).toBe('downloading');
    expect(state.progress).toBeNull();
    expect(state.error).toBeNull();
    expect(state.feed).toEqual(AVAILABLE_FEED);
  });

  it('records progress events, including unknown totals, while downloading', () => {
    let state = updateReducer(confirmingState(), { type: 'install-started' });
    state = updateReducer(state, {
      type: 'progress',
      progress: { downloaded: 1_500_000, total: null, finished: false },
    });
    expect(state.phase).toBe('downloading');
    expect(state.progress).toEqual({ downloaded: 1_500_000, total: null, finished: false });
    state = updateReducer(state, {
      type: 'progress',
      progress: { downloaded: 3_000_000, total: 12_000_000, finished: false },
    });
    expect(state.progress).toEqual({ downloaded: 3_000_000, total: 12_000_000, finished: false });
  });

  it('moves to installing on finished and ignores late partial events', () => {
    let state = updateReducer(confirmingState(), { type: 'install-started' });
    state = updateReducer(state, {
      type: 'progress',
      progress: { downloaded: 6_000_000, total: 12_000_000, finished: false },
    });
    state = updateReducer(state, {
      type: 'progress',
      progress: { downloaded: 12_000_000, total: 12_000_000, finished: true },
    });
    expect(state.phase).toBe('installing');
    expect(state.progress?.finished).toBe(true);
    expect(isUpdateInFlight(state.phase)).toBe(true);

    const late = updateReducer(state, {
      type: 'progress',
      progress: { downloaded: 11_000_000, total: 12_000_000, finished: false },
    });
    expect(late).toBe(state);
  });

  it('moves to installing when the install command resolves without a finished event', () => {
    let state = updateReducer(confirmingState(), { type: 'install-started' });
    state = updateReducer(state, { type: 'install-restarting' });
    expect(state.phase).toBe('installing');
    expect(state.feed).toEqual(AVAILABLE_FEED);
    expect(isUpdateInFlight(state.phase)).toBe(true);
  });

  it('re-enables a retry when install rejects, keeping the available feed', () => {
    let state = updateReducer(confirmingState(), { type: 'install-started' });
    state = updateReducer(state, {
      type: 'progress',
      progress: { downloaded: 4_000_000, total: 12_000_000, finished: false },
    });
    state = updateReducer(state, {
      type: 'install-failed',
      message: ' Signature verification failed. ',
    });
    expect(state.phase).toBe('error');
    expect(state.error).toBe('Signature verification failed.');
    expect(state.feed).toEqual(AVAILABLE_FEED);
    expect(canInstallUpdate(state)).toBe(true);

    const retry = updateReducer(state, { type: 'install-requested' });
    expect(retry.phase).toBe('confirming');
    expect(retry.error).toBeNull();
    expect(retry.progress).toBeNull();
    expect(retry.feed).toEqual(AVAILABLE_FEED);
  });

  it('handles a rejection after finished progress and falls back on empty messages', () => {
    let state = updateReducer(confirmingState(), { type: 'install-started' });
    state = updateReducer(state, {
      type: 'progress',
      progress: { downloaded: 12_000_000, total: 12_000_000, finished: true },
    });
    state = updateReducer(state, { type: 'install-failed', message: '' });
    expect(state.phase).toBe('error');
    expect(state.error).toBe('The updater did not respond. Try again in a moment.');
    expect(canInstallUpdate(state)).toBe(true);
  });

  it('ignores install actions outside their valid phases', () => {
    const idle = initialUpdateState();
    expect(updateReducer(idle, { type: 'install-requested' })).toBe(idle);
    expect(updateReducer(idle, { type: 'install-started' })).toBe(idle);
    expect(updateReducer(idle, { type: 'install-restarting' })).toBe(idle);
    expect(updateReducer(idle, { type: 'install-failed', message: 'x' })).toBe(idle);

    const available = availableState();
    expect(updateReducer(available, { type: 'install-started' })).toBe(available);
    expect(updateReducer(available, { type: 'install-cancelled' })).toBe(available);
    expect(updateReducer(available, { type: 'install-restarting' })).toBe(available);
    expect(updateReducer(available, { type: 'install-failed', message: 'x' })).toBe(available);

    const confirming = confirmingState();
    expect(updateReducer(confirming, { type: 'install-restarting' })).toBe(confirming);
    expect(updateReducer(confirming, { type: 'install-failed', message: 'x' })).toBe(confirming);
    expect(updateReducer(confirming, { type: 'install-requested' })).toBe(confirming);

    const upToDate = run(
      initialUpdateState(),
      { type: 'check-started' },
      { type: 'check-succeeded', feed: UP_TO_DATE_FEED },
    );
    expect(updateReducer(upToDate, { type: 'install-requested' })).toBe(upToDate);

    const unavailable = run(
      initialUpdateState(),
      { type: 'check-started' },
      { type: 'check-succeeded', feed: UNAVAILABLE_FEED },
    );
    expect(updateReducer(unavailable, { type: 'install-requested' })).toBe(unavailable);
  });

  it('ignores progress events outside an active install and drops malformed payloads', () => {
    const available = availableState();
    expect(
      updateReducer(available, {
        type: 'progress',
        progress: { downloaded: 1, total: 2, finished: false },
      }),
    ).toBe(available);

    const downloading = updateReducer(confirmingState(), { type: 'install-started' });
    const malformed = updateReducer(downloading, {
      type: 'progress',
      progress: { downloaded: Number.NaN, total: null, finished: false },
    });
    expect(malformed).toBe(downloading);

    const checking = updateReducer(initialUpdateState(), { type: 'check-started' });
    expect(
      updateReducer(checking, {
        type: 'progress',
        progress: { downloaded: 1, total: 2, finished: true },
      }),
    ).toBe(checking);
  });
});

describe('update phase predicates', () => {
  it('locks closing while downloading or installing, and allows it everywhere else', () => {
    for (const phase of ['downloading', 'installing'] as const) {
      expect(isUpdateInFlight(phase)).toBe(true);
      expect(canCloseUpdateDialog(phase)).toBe(false);
      expect(canCheckForUpdates(phase)).toBe(false);
    }
    for (const phase of [
      'idle',
      'checking',
      'up-to-date',
      'unavailable',
      'available',
      'confirming',
      'error',
    ] as const) {
      expect(isUpdateInFlight(phase)).toBe(false);
      expect(canCloseUpdateDialog(phase)).toBe(true);
    }
  });

  it('allows checks only from settled states', () => {
    for (const phase of ['idle', 'up-to-date', 'unavailable', 'available', 'error'] as const) {
      expect(canCheckForUpdates(phase)).toBe(true);
    }
    for (const phase of ['checking', 'confirming', 'downloading', 'installing'] as const) {
      expect(canCheckForUpdates(phase)).toBe(false);
    }
  });

  it('only offers install when the feed reported an update', () => {
    expect(canInstallUpdate(availableState())).toBe(true);
    expect(canInstallUpdate(initialUpdateState())).toBe(false);
    expect(canInstallUpdate(confirmingState())).toBe(false);
    expect(canInstallUpdate(run(initialUpdateState(), { type: 'check-started' }))).toBe(false);
    expect(
      canInstallUpdate(
        run(
          initialUpdateState(),
          { type: 'check-started' },
          { type: 'check-succeeded', feed: UP_TO_DATE_FEED },
        ),
      ),
    ).toBe(false);
    expect(
      canInstallUpdate(
        run(
          initialUpdateState(),
          { type: 'check-started' },
          { type: 'check-succeeded', feed: UNAVAILABLE_FEED },
        ),
      ),
    ).toBe(false);
    expect(
      canInstallUpdate(
        run(initialUpdateState(), { type: 'check-started' }, { type: 'check-failed', message: 'x' }),
      ),
    ).toBe(false);
  });
});

describe('reviewed update version', () => {
  it('refuses an old confirmation, including a changed build qualifier', () => {
    const offer = availableState();
    expect(confirmedVersion(offer, '0.2.0')).toBeNull();
    const decision = confirmingState();
    expect(confirmedVersion(decision, '0.2.0')).toBe('0.2.0');
    for (const version of ['0.2.1', '0.2.0+different', '', null]) {
      expect(confirmedVersion(decision, version)).toBeNull();
    }
    const started = updateReducer(decision, { type: 'install-started' });
    expect(confirmedVersion(started, '0.2.0')).toBeNull();
    const changed = updateReducer(started, { type: 'install-failed', message: UPDATE_RELEASE_CHANGED });
    expect(changed).toEqual({ phase: 'error', feed: null, error: UPDATE_RELEASE_CHANGED, progress: null });
    expect(canInstallUpdate(changed)).toBe(false);
    expect(canCheckForUpdates(changed.phase)).toBe(true);
    const refreshed = run(changed, { type: 'check-started' },
      { type: 'check-succeeded', feed: { ...AVAILABLE_FEED, version: '0.2.1' } }, { type: 'install-requested' });
    expect(confirmedVersion(refreshed, '0.2.0')).toBeNull();
    expect(confirmedVersion(refreshed, '0.2.1')).toBe('0.2.1');
  });

  it('keeps an unnamed or malformed offer out of confirmation', () => {
    for (const version of [null, '', '1.0.0\nwrong', 'a'.repeat(129)]) {
      const offer = run(initialUpdateState(), { type: 'check-started' },
        { type: 'check-succeeded', feed: { ...AVAILABLE_FEED, version } });
      expect(offer.phase).toBe('unavailable');
      expect(canInstallUpdate(offer)).toBe(false);
      expect(updateReducer(offer, { type: 'install-requested' })).toBe(offer);
    }
  });
});
