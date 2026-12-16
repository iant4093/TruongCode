// T83 FileViewer live refresh: pure helpers for the stat poll and its policy.
//
// The open FileViewer polls `workspace_file_stat(path)` (a tiny path-guarded
// `{path, exists, size, mtime_ms}` probe — never file bytes) and compares the
// answer with the snapshot it rendered (`size` + `mtime_ms` from
// `read_workspace_file`). Polling only runs while the viewer is open, the
// document is visible and the window focused; blur/visibility changes pause it
// and focus resumes with an immediate check. See `autoRefreshAllowed` in
// `filePreview.ts` for which kinds refresh automatically vs. wait for Refresh.
import type { WorkspaceFileStat } from '../contract';

/** Poll cadence for the open FileViewer's lightweight stat probe. */
export const FILE_STAT_POLL_MS = 1800;
/** How long the `Updated just now` confirmation stays visible after a refresh. */
export const UPDATED_BADGE_MS = 2400;
/** Copy shown while a manual Refresh is in flight. */
export const REFRESHING_LABEL = 'Refreshing…';
/** Copy shown briefly after a refresh completes. */
export const UPDATED_LABEL = 'Updated just now';

/** The part of the loaded snapshot the stat poll compares against. */
export interface FileStatBaseline {
  size: number;
  /** `null` when the host could not report an mtime (size-only comparison). */
  mtime_ms: number | null;
}

/** Baseline from a loaded `WorkspaceFileContent` (or media payload). */
export function statBaselineFromFile(file: {
  size: number;
  mtime_ms?: number | null;
}): FileStatBaseline {
  const mtime = file.mtime_ms;
  return {
    size: file.size,
    mtime_ms: typeof mtime === 'number' && Number.isFinite(mtime) ? mtime : null,
  };
}

/** How the file on disk relates to the snapshot the viewer is showing. */
export type FileFreshness = 'current' | 'changed' | 'removed';

/**
 * Compare a polled stat with the loaded snapshot.
 *  * `removed` — the path no longer exists (or is no longer a regular file);
 *  * `changed` — size or mtime differ from the rendered snapshot;
 *  * `current` — same size and mtime (or no mtime baseline to compare).
 */
export function compareFileStat(
  baseline: FileStatBaseline,
  stat: Pick<WorkspaceFileStat, 'exists' | 'size' | 'mtime_ms'>,
): FileFreshness {
  if (!stat.exists) return 'removed';
  if (stat.size !== baseline.size) return 'changed';
  if (baseline.mtime_ms !== null && stat.mtime_ms !== baseline.mtime_ms) return 'changed';
  return 'current';
}

/** What the poller should do for one freshness reading. */
export type FilePollAction = 'none' | 'auto-refresh' | 'mark-stale';

/**
 * Decide how to react to a poll. Text previews and Source with auto-refresh
 * enabled refresh in place; media previews, deleted files and anything with
 * auto-refresh off only mark themselves stale for the Refresh button.
 */
export function filePollAction(freshness: FileFreshness, autoRefresh: boolean): FilePollAction {
  if (freshness === 'current') return 'none';
  if (freshness === 'changed' && autoRefresh) return 'auto-refresh';
  return 'mark-stale';
}

/** Poll only while the document is visible and the window has focus. */
export function shouldPollFileStat(
  visibilityState: DocumentVisibilityState,
  hasFocus: boolean,
): boolean {
  return visibilityState === 'visible' && hasFocus;
}

/** Header badge copy for a stale/missing file (null while current). */
export function freshnessBadgeLabel(freshness: FileFreshness): string | null {
  switch (freshness) {
    case 'changed':
      return 'File changed — Refresh';
    case 'removed':
      return 'File removed — Refresh';
    default:
      return null;
  }
}
