// Pure update-UX state and formatting for the TruongCode Settings updates card.
//
// The native updater (T3.3) owns downloading, signature verification, restart
// and the install lock. Everything here is deterministic view logic: wire
// payload normalisation, feed classification, a small reducer for the dialog's
// phases, and byte / percent labels. No Tauri access lives here — all host I/O
// stays in `contract.ts`.

import type { UpdateFeedStatus, UpdateProgress } from '../contract';
import type { UpdateReview } from './updateReview';
import { describeError } from './format';

/** Phases the update dialog can be in, in approximate reading order. */
export type UpdatePhase =
  | 'idle'
  | 'checking'
  | 'up-to-date'
  | 'unavailable'
  | 'available'
  | 'confirming'
  | 'downloading'
  | 'installing'
  | 'error';

export interface UpdateState {
  phase: UpdatePhase;
  /** Feed response kept so an install failure can still offer the same build. */
  feed: UpdateFeedStatus | null;
  /** Latest progress event; cleared when a new check or install starts. */
  progress: UpdateProgress | null;
  /** Ephemeral, tied to a single visit to About. */
  review?: UpdateReview;
  reviewChanged?: true;
  /** Readable failure copy for `phase === 'error'`. */
  error: string | null;
}

export type UpdateAction =
  | { type: 'check-started' }
  | { type: 'check-succeeded'; feed: UpdateFeedStatus }
  | { type: 'check-failed'; message: string }
  | { type: 'install-requested'; review?: UpdateReview }
  | { type: 'install-cancelled'; changed?: boolean }
  | { type: 'install-started' }
  | { type: 'progress'; progress: UpdateProgress }
  | { type: 'install-restarting' }
  | { type: 'install-failed'; message: string };

export type UpdateFeedOutcome =
  | { kind: 'available'; version: string | null; notes: string | null }
  | { kind: 'up-to-date' }
  | { kind: 'unavailable'; message: string };

/** Matches the native refusal before download when another release is offered. */
export const UPDATE_RELEASE_CHANGED =
  'The available release changed. Check for updates again before installing.';

const FALLBACK_MESSAGE = 'The updater did not respond. Try again in a moment.';

/** Browser-preview copy when the Tauri IPC bridge is not present at all. */
export const UPDATE_BRIDGE_UNAVAILABLE_MESSAGE =
  'Updates are available in the packaged desktop app. This browser preview is not connected to the updater.';

export function initialUpdateState(): UpdateState {
  return { phase: 'idle', feed: null, progress: null, error: null };
}

function textField(value: unknown): string | null {
  if (typeof value !== 'string') {
    return null;
  }
  const trimmed = value.trim();
  return trimmed.length > 0 ? trimmed : null;
}

/**
 * Coerce an unknown `check_update_feed` payload into the typed wire shape.
 * Missing, blank or mistyped fields degrade to safe nulls / unavailable.
 */
export function normalizeUpdateFeed(raw: unknown): UpdateFeedStatus {
  if (raw === null || typeof raw !== 'object' || Array.isArray(raw)) {
    return { available: false, version: null, notes: null };
  }
  const record = raw as Record<string, unknown>;
  return {
    available: record.available === true,
    version: textField(record.version),
    notes: textField(record.notes),
  };
}

/**
 * Coerce an unknown `desktop-update-progress` payload. Returns `null` for
 * malformed events so the bridge drops them instead of rendering NaN.
 */
export function normalizeUpdateProgress(raw: unknown): UpdateProgress | null {
  if (raw === null || typeof raw !== 'object' || Array.isArray(raw)) {
    return null;
  }
  const record = raw as Record<string, unknown>;
  const downloaded = record.downloaded;
  if (typeof downloaded !== 'number' || !Number.isFinite(downloaded)) {
    return null;
  }
  const total = record.total;
  return {
    downloaded: Math.max(0, downloaded),
    total: typeof total === 'number' && Number.isFinite(total) && total > 0 ? total : null,
    finished: record.finished === true,
  };
}

/**
 * Classify a completed check. The host reports an unreachable feed as
 * `available: false` with explanatory `notes`; a bare `available: false` means
 * the installed build is already current.
 */
export function updateFeedOutcome(feed: UpdateFeedStatus | null): UpdateFeedOutcome | null {
  if (!feed) {
    return null;
  }
  const normalized = normalizeUpdateFeed(feed);
  if (normalized.available) {
    return { kind: 'available', version: normalized.version, notes: normalized.notes };
  }
  if (normalized.notes) {
    return { kind: 'unavailable', message: normalized.notes };
  }
  return { kind: 'up-to-date' };
}

/** True only while host work is in flight and the dialog must stay open. */
export function isUpdateInFlight(phase: UpdatePhase): boolean {
  return phase === 'downloading' || phase === 'installing';
}

/** A check may start from any settled state, never while a check/install runs. */
export function canCheckForUpdates(phase: UpdatePhase): boolean {
  return (
    phase === 'idle' ||
    phase === 'up-to-date' ||
    phase === 'unavailable' ||
    phase === 'available' ||
    phase === 'error'
  );
}

function releaseVersion(feed: UpdateFeedStatus | null): string | null {
  const version = feed?.version;
  return feed?.available && version && version.length <= 128 && !/[^0-9A-Za-z.+-]/.test(version)
    ? version : null;
}

/** Capture the version from the displayed decision. A late click from a
 * previous dialog cannot approve a newer offer. */
export function confirmedVersion(state: UpdateState, displayed: string | null): string | null {
  if (state.phase !== 'confirming' || displayed !== releaseVersion(state.feed)) return null;
  return displayed;
}

/** An install can start from an available feed, or be retried after a failed install. */
export function canInstallUpdate(state: UpdateState): boolean {
  if (state.phase === 'available' || state.phase === 'error') {
    return releaseVersion(state.feed) !== null;
  }
  return false;
}

/** Closing is locked from the moment install starts until the app restarts. */
export function canCloseUpdateDialog(phase: UpdatePhase): boolean {
  return !isUpdateInFlight(phase);
}

function cleanMessage(message: string): string {
  const trimmed = typeof message === 'string' ? message.trim() : '';
  return trimmed.length > 0 ? trimmed : FALLBACK_MESSAGE;
}

/**
 * Dialog state machine. Invalid or out-of-order actions return the previous
 * state unchanged, so a late progress event can never revive a cancelled flow
 * or reopen a closed decision.
 */
export function updateReducer(state: UpdateState, action: UpdateAction): UpdateState {
  switch (action.type) {
    case 'check-started': {
      if (!canCheckForUpdates(state.phase)) {
        return state;
      }
      return { phase: 'checking', feed: null, progress: null, error: null };
    }
    case 'check-succeeded': {
      if (state.phase !== 'checking') {
        return state;
      }
      const feed = normalizeUpdateFeed(action.feed);
      if (feed.available && !releaseVersion(feed)) {
        const notes = 'This update has no valid version. Check for updates again.';
        return { phase: 'unavailable', feed: { available: false, version: null, notes }, progress: null, error: null };
      }
      const outcome = updateFeedOutcome(feed);
      const phase: UpdatePhase =
        outcome?.kind === 'available'
          ? 'available'
          : outcome?.kind === 'unavailable'
            ? 'unavailable'
            : 'up-to-date';
      return { phase, feed, progress: null, error: null };
    }
    case 'check-failed': {
      if (state.phase !== 'checking') {
        return state;
      }
      return { phase: 'error', feed: null, progress: null, error: cleanMessage(action.message) };
    }
    case 'install-requested': {
      if (!canInstallUpdate(state)) {
        return state;
      }
      return { phase: 'confirming', feed: state.feed, progress: null, error: null,
        ...(action.review ? { review: action.review } : {}) };
    }
    case 'install-cancelled': {
      if (state.phase !== 'confirming' || state.feed?.available !== true) {
        return state;
      }
      return { phase: 'available', feed: state.feed, progress: null, error: null,
        ...(action.changed ? { reviewChanged: true } : {}) };
    }
    case 'install-started': {
      if (state.phase !== 'confirming') {
        return state;
      }
      return { phase: 'downloading', feed: state.feed, progress: null, error: null };
    }
    case 'progress': {
      if (state.phase !== 'downloading' && state.phase !== 'installing') {
        return state;
      }
      const progress = normalizeUpdateProgress(action.progress);
      if (!progress) {
        return state;
      }
      if (state.phase === 'installing') {
        // Do not regress to a partial bar on a late, out-of-order event.
        return progress.finished ? { ...state, progress } : state;
      }
      if (progress.finished) {
        return { ...state, phase: 'installing', progress, error: null };
      }
      return { ...state, progress, error: null };
    }
    case 'install-restarting': {
      if (state.phase !== 'downloading' && state.phase !== 'installing') {
        return state;
      }
      return { ...state, phase: 'installing', error: null };
    }
    case 'install-failed': {
      if (state.phase !== 'downloading' && state.phase !== 'installing') {
        return state;
      }
      if (action.message === UPDATE_RELEASE_CHANGED) {
        return { phase: 'error', feed: null, progress: null, error: action.message };
      }
      return { ...state, phase: 'error', error: cleanMessage(action.message) };
    }
    default: {
      return state;
    }
  }
}

// ---------------------------------------------------------------------------
// Formatting
// ---------------------------------------------------------------------------

const BYTE_UNITS = ['B', 'KB', 'MB', 'GB', 'TB'] as const;

function trimDecimal(value: number): string {
  return Number.isInteger(value) ? String(value) : value.toFixed(1);
}

/**
 * Compact byte size using decimal units (1 KB = 1,000 B), matching how release
 * assets are advertised: `0 B`, `999 B`, `1.5 KB`, `12.3 MB`, `1.2 GB`.
 */
export function formatBytes(bytes: number | null | undefined): string {
  if (bytes === null || bytes === undefined || !Number.isFinite(bytes) || bytes <= 0) {
    return '0 B';
  }
  let value = bytes;
  let unit = 0;
  while (value >= 1000 && unit < BYTE_UNITS.length - 1) {
    value /= 1000;
    unit += 1;
  }
  if (unit === 0) {
    const rounded = Math.round(value);
    return rounded >= 1000 ? '1 KB' : `${rounded} B`;
  }
  const rounded = value < 100 ? Math.round(value * 10) / 10 : Math.round(value);
  if (rounded >= 1000 && unit < BYTE_UNITS.length - 1) {
    return `${trimDecimal(Math.round((rounded / 1000) * 10) / 10)} ${BYTE_UNITS[unit + 1]}`;
  }
  return `${trimDecimal(rounded)} ${BYTE_UNITS[unit]}`;
}

/** Display form of a version string, always prefixed exactly once with `v`. */
export function versionLabel(version: string | null | undefined): string {
  const clean = typeof version === 'string' ? version.trim() : '';
  if (clean.length === 0) {
    return '';
  }
  return /^v/i.test(clean) ? `v${clean.slice(1)}` : `v${clean}`;
}

/**
 * Download percentage, floored so a bar never reads 100% before the host says
 * the download is finished. Returns `null` while the total size is unknown.
 */
export function progressPercent(progress: UpdateProgress | null): number | null {
  if (!progress) {
    return null;
  }
  if (progress.finished) {
    return 100;
  }
  const downloaded = Number.isFinite(progress.downloaded) ? Math.max(0, progress.downloaded) : 0;
  const total = progress.total;
  if (total === null || !Number.isFinite(total) || total <= 0) {
    return null;
  }
  // Multiply before dividing so exact values such as 29/100 do not floor to 28.
  return Math.min(100, Math.max(0, Math.floor((downloaded * 100) / total)));
}

export interface UpdateProgressLabel {
  /** 0–100 when the total is known or the download finished; null when unknown. */
  percent: number | null;
  /** Compact byte readout for the gauge row. */
  bytes: string;
  /** Screen-reader sentence for `aria-valuetext`. */
  aria: string;
}

/** Turn a progress event (or its absence) into gauge + screen-reader labels. */
export function describeUpdateProgress(progress: UpdateProgress | null): UpdateProgressLabel {
  if (!progress) {
    return {
      percent: null,
      bytes: 'Starting download…',
      aria: 'Download starting; total size unknown',
    };
  }
  const downloaded = Number.isFinite(progress.downloaded) ? Math.max(0, progress.downloaded) : 0;
  const total =
    progress.total !== null && Number.isFinite(progress.total) && progress.total > 0
      ? progress.total
      : null;
  const percent = progressPercent(progress);

  if (progress.finished) {
    const bytes =
      downloaded > 0 ? `Download complete · ${formatBytes(downloaded)}` : 'Download complete';
    const aria =
      downloaded > 0 ? `Download complete, ${formatBytes(downloaded)}` : 'Download complete';
    return { percent: 100, bytes, aria };
  }

  if (total !== null) {
    const shown = Math.min(downloaded, total);
    const byteText = `${formatBytes(shown)} of ${formatBytes(total)}`;
    return {
      percent,
      bytes: byteText,
      aria: `${byteText} downloaded, ${percent ?? 0}%`,
    };
  }

  const bytes = `${formatBytes(downloaded)} downloaded`;
  return {
    percent: null,
    bytes,
    aria: `${bytes}, total size unknown`,
  };
}

const BRIDGE_ERROR =
  /__TAURI_INTERNALS__|reading ['"](?:invoke|transformCallback)['"]|evaluating ['"][^'"]*__TAURI/i;

/**
 * Turn a rejected check/install into readable copy. Strings from the host pass
 * through; a plain browser preview's missing IPC bridge gets a calm fallback.
 */
export function updateErrorMessage(reason: unknown): string {
  if (reason === null || reason === undefined) {
    return FALLBACK_MESSAGE;
  }
  const raw = describeError(reason);
  if (raw.trim().length === 0 || raw === 'Unexpected error') {
    return FALLBACK_MESSAGE;
  }
  if (BRIDGE_ERROR.test(raw)) {
    return UPDATE_BRIDGE_UNAVAILABLE_MESSAGE;
  }
  return raw;
}
