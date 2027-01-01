// T105 workspace filesystem-watch helpers: pure, DOM-free logic shared by the
// App shell (`handleWorkspaceFilesChanged`), the FileViewer and the tests.
//
// The host (`workspace_watch.rs`) emits one debounced `workspace-files-changed`
// Tauri event per burst: `{workspace, paths:[{path, kind, from?}], count,
// truncated, seq}`. Paths are workspace-relative and never leave the workspace.
// These helpers:
//  * normalize/compare workspace roots and parse incoming payloads defensively
//    (malformed events are ignored, invalid entries dropped, paths validated so
//    an event can never point outside the workspace);
//  * decide whether a batch affects the open FileViewer path (`matchWorkspaceChange`),
//    including paired/unpaired renames, ancestor directory events, the `.` rescan
//    wildcard and truncated batches;
//  * merge several matches inside one frontend debounce window;
//  * expose the small debounce constants used by App (80 ms FileViewer, 150 ms
//    tree/Quick Open/palette) so the backend 150 ms batch never piles up.
//
// T83's 1.8 s stat poll remains the fallback/reconciliation path; this module
// never replaces it.
import type {
  WorkspaceChangeKind,
  WorkspaceFileChange,
  WorkspaceFilesChangedEvent,
} from '../contract';

/** FileViewer debounce after a matching batch (within the 50–100 ms target). */
export const FILE_VIEWER_WATCH_DEBOUNCE_MS = 80;
/** Tree / Quick Open / palette debounce after a batch (coalesces bursts). */
export const WORKSPACE_SURFACE_WATCH_DEBOUNCE_MS = 150;
/** Mirrors `MAX_CHANGED_PATHS` in `workspace_watch.rs`: at most 200 per event. */
export const MAX_WATCH_EVENT_PATHS = 200;

const CHANGE_KINDS: readonly WorkspaceChangeKind[] = [
  'created',
  'changed',
  'removed',
  'renamed',
  'any',
];

/** How a matching batch should be handled by the open FileViewer. */
export type WorkspaceWatchMatch = 'changed' | 'removed' | 'renamed' | 'any';

/** How a watched surface should react to a batch. */
export interface WorkspaceWatchTargets {
  /** Open FileViewer path is affected: its match kind, or null. */
  viewer: WorkspaceWatchMatch | null;
  /** Workspace tree/Files tab is visible and should refetch. */
  tree: boolean;
  /** Quick Open is open and should refetch its index/results. */
  quickOpen: boolean;
  /** Command palette is open and should refetch its Files section. */
  palette: boolean;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function isChangeKind(value: unknown): value is WorkspaceChangeKind {
  return typeof value === 'string' && (CHANGE_KINDS as readonly string[]).includes(value);
}

/**
 * Normalize a workspace root for comparison: trim, `\` → `/`, strip trailing
 * slashes (except a bare `/` or a Windows drive root). Returns null for
 * non-strings/empty input.
 */
export function normalizeWorkspacePath(value: unknown): string | null {
  if (typeof value !== 'string') return null;
  let path = value.trim().replace(/\\/g, '/');
  if (path.length === 0) return null;
  while (path.length > 1 && path.endsWith('/') && !/^[a-zA-Z]:\/$/.test(path)) {
    path = path.slice(0, -1);
  }
  if (path.length === 0) return null;
  return path;
}

/** True when an event's `workspace` is the currently displayed workspace. */
export function workspacePathMatches(eventWorkspace: unknown, currentWorkspace: unknown): boolean {
  const left = normalizeWorkspacePath(eventWorkspace);
  const right = normalizeWorkspacePath(currentWorkspace);
  return left !== null && right !== null && left === right;
}

/**
 * Validate/normalize a workspace-relative path. Accepts `.` (the host rescan
 * wildcard), rejects absolute paths, drive paths, `..` segments and empty
 * values so a malformed event can never make the UI read outside the workspace.
 * Backslashes are normalized to `/`.
 */
export function normalizeRelativeWatchPath(value: unknown): string | null {
  if (typeof value !== 'string') return null;
  const trimmed = value.trim().replace(/\\/g, '/');
  if (trimmed.length === 0) return null;
  if (trimmed === '.' || trimmed === './') return '.';
  if (trimmed.startsWith('/') || /^[a-zA-Z]:\//.test(trimmed)) return null;
  const parts = trimmed.split('/').filter((part) => part.length > 0 && part !== '.');
  if (parts.length === 0 || parts.some((part) => part === '..')) return null;
  return parts.join('/');
}

/**
 * Parse and validate one `workspace-files-changed` payload. Returns null for
 * anything that is not a usable event (missing/invalid workspace or paths
 * array, all-invalid entries); invalid individual changes are dropped and the
 * result is capped to the backend's 200-path limit. A malformed event is
 * ignored (the 1.8 s stat poll still reconciles), never thrown.
 */
export function parseWorkspaceFilesChangedEvent(
  raw: unknown,
): WorkspaceFilesChangedEvent | null {
  if (!isRecord(raw)) return null;
  const workspace = normalizeWorkspacePath(raw.workspace);
  if (workspace === null) return null;
  if (!Array.isArray(raw.paths)) return null;
  const changes: WorkspaceFileChange[] = [];
  for (const candidate of raw.paths) {
    if (changes.length >= MAX_WATCH_EVENT_PATHS) break;
    if (!isRecord(candidate)) continue;
    const path = normalizeRelativeWatchPath(candidate.path);
    if (path === null || !isChangeKind(candidate.kind)) continue;
    const from = normalizeRelativeWatchPath(candidate.from);
    const allowedFrom =
      candidate.kind === 'renamed' && from !== null && from !== '.' && from !== path
        ? from
        : undefined;
    changes.push({
      path,
      kind: candidate.kind,
      ...(allowedFrom !== undefined ? { from: allowedFrom } : {}),
    });
  }
  if (changes.length === 0 && raw.paths.length > 0) return null;
  const rawCount =
    typeof raw.count === 'number' && Number.isFinite(raw.count) && raw.count >= 0
      ? Math.floor(raw.count)
      : Math.max(changes.length, raw.paths.length);
  const count = Math.max(changes.length, rawCount);
  const rawSeq =
    typeof raw.seq === 'number' && Number.isFinite(raw.seq) && raw.seq >= 0
      ? Math.floor(raw.seq)
      : 0;
  return {
    workspace,
    paths: changes,
    count,
    truncated:
      raw.truncated === true || raw.paths.length > MAX_WATCH_EVENT_PATHS || count > changes.length,
    seq: rawSeq,
  };
}

function watchKindFor(change: WorkspaceFileChange): WorkspaceWatchMatch {
  switch (change.kind) {
    case 'removed':
      return 'removed';
    case 'renamed':
      return 'renamed';
    case 'created':
    case 'changed':
      return 'changed';
    default:
      return 'any';
  }
}

function isStrictAncestor(candidate: string, target: string): boolean {
  return candidate.length > 0 && target.startsWith(`${candidate}/`);
}

// A watch can report the on-disk spelling on a case-insensitive volume.
// Compare only for invalidation. The viewer still probes its own exact path.
function mayAlias(candidate: string, foldedTarget: string): boolean {
  const folded = candidate.toLowerCase();
  return folded === foldedTarget || isStrictAncestor(folded, foldedTarget);
}

/**
 * Decide whether a `workspace-files-changed` batch affects the open workspace
 * file `openPath`, and how.
 *
 *  * exact `path` match → the change's coarse kind (created/changed → `changed`,
 *    removed → `removed`, renamed → `renamed`, any → `any`);
 *  * a paired rename whose `from` is the open path → `removed`;
 *  * an ancestor-directory event (`src` for `src/app.ts`), the `.` rescan
 *    wildcard, or a truncated batch that may omit the path → `removed` only for
 *    a removed ancestor, otherwise `any` (the FileViewer confirms with the
 *    T83 stat probe before refreshing or showing the removed badge);
 *  * a case-only match of the file or an ancestor → `any` (the names
 *    can also be distinct files on a case-sensitive volume);
 *  * anything else → null (the FileViewer is left alone).
 *
 * Exact matches win over ancestor/wildcard matches. The FileViewer still
 * probes `workspace_file_stat` before acting, so `changed` vs `removed` is
 * always confirmed against disk (macOS FSEvents rename/modify hints are
 * imprecise).
 */
export function matchWorkspaceChange(
  event: Pick<WorkspaceFilesChangedEvent, 'paths' | 'truncated'>,
  openPath: unknown,
): WorkspaceWatchMatch | null {
  const target = normalizeRelativeWatchPath(openPath);
  if (target === null) return null;
  const foldedTarget = target.toLowerCase();
  let possibleAlias = false;
  let fallback: WorkspaceWatchMatch | null = null;
  for (const change of event.paths ?? []) {
    if (!isRecord(change) || typeof change.path !== 'string' || !isChangeKind(change.kind)) {
      continue;
    }
    const path = change.path;
    const kind = change.kind;
    if (path === target) return watchKindFor(change);
    if (kind === 'renamed' && change.from === target) return 'removed';
    if (fallback === null && path === '.') fallback = 'any';
    if (fallback === null && isStrictAncestor(path, target)) {
      fallback = kind === 'removed' ? 'removed' : kind === 'renamed' ? 'renamed' : 'any';
    }
    if (
      fallback === null &&
      kind === 'renamed' &&
      typeof change.from === 'string' &&
      isStrictAncestor(change.from, target)
    ) {
      fallback = 'removed';
    }
    if (fallback === null && !possibleAlias) {
      possibleAlias = mayAlias(path, foldedTarget) ||
        (kind === 'renamed' && typeof change.from === 'string' && mayAlias(change.from, foldedTarget));
    }
  }
  if (fallback !== null) return fallback;
  if (event.truncated || possibleAlias) return 'any';
  return null;
}

const MATCH_PRIORITY: Record<WorkspaceWatchMatch, number> = {
  changed: 0,
  any: 1,
  renamed: 2,
  removed: 3,
};

/**
 * Merge two matches that arrived inside one frontend debounce window. `removed`
 * is sticky (never auto-refresh a path that may be gone); `renamed`/`any` win
 * over a plain `changed` so the stat probe confirms the file first.
 */
export function mergeWorkspaceWatchKinds(
  previous: WorkspaceWatchMatch | null,
  next: WorkspaceWatchMatch | null,
): WorkspaceWatchMatch | null {
  if (previous === null) return next;
  if (next === null) return previous;
  return MATCH_PRIORITY[next] > MATCH_PRIORITY[previous] ? next : previous;
}

/**
 * Which open surfaces a validated batch should refresh. Pure counterpart of
 * the timer wiring in App: other workspaces and closed surfaces are ignored.
 */
export function workspaceWatchTargets(args: {
  eventWorkspace: unknown;
  currentWorkspace: unknown;
  viewerOpen: boolean;
  viewerPath: string;
  filesTabOpen: boolean;
  quickOpenOpen: boolean;
  paletteOpen: boolean;
  event: Pick<WorkspaceFilesChangedEvent, 'paths' | 'truncated'> | null;
}): WorkspaceWatchTargets {
  const none: WorkspaceWatchTargets = {
    viewer: null,
    tree: false,
    quickOpen: false,
    palette: false,
  };
  if (args.event === null) return none;
  if (!workspacePathMatches(args.eventWorkspace, args.currentWorkspace)) return none;
  return {
    viewer:
      args.viewerOpen && args.viewerPath.trim().length > 0
        ? matchWorkspaceChange(args.event, args.viewerPath)
        : null,
    tree: args.filesTabOpen,
    quickOpen: args.quickOpenOpen,
    palette: args.paletteOpen,
  };
}

/** Surfaces refreshed by a workspace filesystem batch (besides the FileViewer). */
export type WorkspaceWatchSurface = 'tree' | 'quickOpen' | 'palette';

/** Injectable timer functions (tests pass `vi` fake timers; App passes window). */
export interface WorkspaceWatchTimers {
  setTimeout(handler: () => void, ms: number): number;
  clearTimeout(id: number): void;
}

export interface WorkspaceWatchSchedulerOptions {
  /**
   * Fired once per FileViewer debounce window with the merged match kind and
   * the workspace the batch belonged to (App re-checks both before refreshing).
   */
  onViewerMatch: (kind: WorkspaceWatchMatch, workspace: string) => void;
  /** Fired once per surface debounce window. */
  onSurfaceRefresh: (surface: WorkspaceWatchSurface, workspace: string) => void;
  timers?: WorkspaceWatchTimers;
}

export interface WorkspaceWatchScheduler {
  /** Drop a pending match when the active file changes. Keep tree/search timers. */
  cancelViewer(): void;
  /** Queue a FileViewer match (80 ms trailing; kinds merge in the window). */
  viewer(kind: WorkspaceWatchMatch, workspace: string): void;
  /** Queue a tree/Quick Open/palette refresh (150 ms trailing, coalesced). */
  surface(surface: WorkspaceWatchSurface, workspace: string): void;
  /** Clear every pending timer (unmount). No callback fires afterwards. */
  cancel(): void;
}

function defaultWatchTimers(): WorkspaceWatchTimers {
  return {
    // `globalThis` works in the WebView and in the node-env unit tests; the
    // App's window.setTimeout IS globalThis.setTimeout in the browser.
    setTimeout: (handler, ms) => globalThis.setTimeout(handler, ms) as unknown as number,
    clearTimeout: (id) => globalThis.clearTimeout(id),
  };
}

/**
 * Per-surface debounce scheduler for T105. The host already debounces batches
 * (150 ms quiet), so this is a thin frontend coalescer:
 *  * FileViewer: trailing 80 ms window; several matches inside it merge with
 *    `mergeWorkspaceWatchKinds`, and the first match opens the window (a burst
 *    cannot starve the refresh).
 *  * tree / Quick Open / palette: one trailing 150 ms window per surface; only
 *    the first queued batch's workspace is retained.
 * App re-validates the workspace and whether the surface is still open inside
 * the callbacks (the user may close a panel or switch workspace mid-window).
 */
export function createWorkspaceWatchScheduler(
  options: WorkspaceWatchSchedulerOptions,
): WorkspaceWatchScheduler {
  const timers = options.timers ?? defaultWatchTimers();
  let viewerTimer: number | null = null;
  let viewerKind: WorkspaceWatchMatch | null = null;
  let viewerWorkspace = '';
  const surfaceTimers = new Map<WorkspaceWatchSurface, { id: number; workspace: string }>();

  function flushViewer(): void {
    viewerTimer = null;
    const kind = viewerKind;
    const workspace = viewerWorkspace;
    viewerKind = null;
    viewerWorkspace = '';
    if (kind !== null) options.onViewerMatch(kind, workspace);
  }

  function cancelViewer(): void {
    if (viewerTimer !== null) timers.clearTimeout(viewerTimer);
    viewerTimer = null;
    viewerKind = null;
    viewerWorkspace = '';
  }

  return {
    cancelViewer,
    viewer(kind, workspace) {
      viewerKind = mergeWorkspaceWatchKinds(viewerKind, kind);
      if (viewerTimer !== null) return;
      viewerWorkspace = workspace;
      viewerTimer = timers.setTimeout(flushViewer, FILE_VIEWER_WATCH_DEBOUNCE_MS);
    },
    surface(surface, workspace) {
      if (surfaceTimers.has(surface)) return;
      const id = timers.setTimeout(() => {
        surfaceTimers.delete(surface);
        options.onSurfaceRefresh(surface, workspace);
      }, WORKSPACE_SURFACE_WATCH_DEBOUNCE_MS);
      surfaceTimers.set(surface, { id, workspace });
    },
    cancel() {
      cancelViewer();
      for (const entry of surfaceTimers.values()) timers.clearTimeout(entry.id);
      surfaceTimers.clear();
    },
  };
}
