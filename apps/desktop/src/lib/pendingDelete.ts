// Undoable session delete controller (T31) — pending delete + 8 s Undo window.
//
// Mirrors OpenCode Desktop's Delete flow (`features/session-menu/src/delete.rs`):
// confirming Delete takes the session (and its subagent tree) off the UI at
// once and shows a `Session deleted.` toast with Undo for 8 seconds; nothing is
// sent to the backend until that window closes. Undo cancels the timer and
// restores the rows / active selection with no delete IPC. When the window
// expires the real `delete_session` call runs; a refusal restores the rows and
// raises an error toast (the App's `onCommit` owns that recovery).
//
// Reload/quit before expiry sends nothing, so the session is still there next
// launch — an honest, safe outcome (no `pagehide` flush is attempted).
//
// Pure state machine with injectable timers: no React/DOM/Tauri here so Vitest
// can drive it with a manual scheduler or `vi.useFakeTimers`.

import type { DeleteIdentity, SessionDeleteRequest, SessionDto } from '../contract';
import { sessionSubtreeIds } from './sessions';

function identity({ id, parent_id, created_at, updated_at, title }: SessionDto): DeleteIdentity {
  return { id, parent_id, created_at, updated_at, title };
}

/** Use the complete workspace list, including hidden and archived workers.
 * Copy only the review metadata, never the live row or transcript. */
export function deletionReview(
  workspace: string, rows: readonly SessionDto[], id: string,
): SessionDeleteRequest | null {
  const index = new Map(rows.map((row) => [row.id, row]));
  const selected = index.get(id);
  if (!workspace || !selected || index.size !== rows.length) return null;
  const ids = sessionSubtreeIds(rows, id);
  const members = ids.map((key) => identity(index.get(key)!));
  const seen = new Set(ids);
  const parents: DeleteIdentity[] = [];
  let parent = selected.parent_id;
  while (parent !== null) {
    const row = index.get(parent);
    if (!row || seen.has(parent)) return null;
    seen.add(parent);
    parents.push(identity(row));
    parent = row.parent_id;
  }
  return { workspace, members, parents };
}

export function deletionStillCurrent(
  review: SessionDeleteRequest, workspace: string, rows: readonly SessionDto[], id: string,
): boolean {
  if (review.workspace !== workspace) return false;
  const current = deletionReview(workspace, rows, id);
  if (!current || current.members.length !== review.members.length || current.parents.length !== review.parents.length) {
    return false;
  }
  const index = new Map([...current.members, ...current.parents].map((row) => [row.id, row]));
  return [...review.members, ...review.parents].every((row) => {
    const now = index.get(row.id);
    return now && row.title === now.title && row.created_at === now.created_at &&
      row.updated_at === now.updated_at && row.parent_id === now.parent_id;
  });
}

/** OpenCode's session-delete undo window, 8 seconds. */
export const DELETE_UNDO_MS = 8000;
export const DELETE_UNDO_SECONDS = DELETE_UNDO_MS / 1000;
export const DELETE_UNDO_LABEL = 'Undo';
export const SESSION_DELETED_TOAST = 'Session deleted.';

/** The session tree hidden while its delete is waiting for the undo window. */
export interface PendingDeleteEntry {
  sessionId: string;
  review: SessionDeleteRequest;
  reviewId: string;
  title: string;
  /** Target + every descendant id hidden from lists while pending. */
  hiddenIds: string[];
  /** Exact active chat in this tree, including a nested worker. */
  restoreId: string | null;
}

/** Minimal timer surface so tests can inject a manual clock. */
export interface DeleteScheduler {
  setTimeout: (callback: () => void, ms: number) => number;
  clearTimeout: (handle: number) => void;
}

function defaultScheduler(): DeleteScheduler {
  return {
    setTimeout: (callback, ms) => globalThis.setTimeout(callback, ms) as unknown as number,
    clearTimeout: (handle) => globalThis.clearTimeout(handle),
  };
}

/** What the App does around the timer; all state lives in the App. */
export interface PendingDeleteHooks {
  /** Hide the tree, publish the pending state and raise the Undo toast. */
  onArm: (entry: PendingDeleteEntry) => void;
  /** Remove the Undo toast (its window closed or Undo was pressed). */
  onDismiss: () => void;
  /** The window closed: call `delete_session`, clean up or restore on failure. */
  onCommit: (entry: PendingDeleteEntry) => void | Promise<void>;
  /** Undo: restore visibility/selection; nothing is deleted. */
  onUndo: (entry: PendingDeleteEntry) => void | Promise<void>;
}

export interface PendingDeleteController {
  /** The entry whose undo window is open (null while committing/idle). */
  readonly pending: PendingDeleteEntry | null;
  /** True while a closed-window delete is being sent to the backend. */
  readonly committing: boolean;
  /**
   * Arm a pending delete. At most one undo window is open: a previous pending
   * entry is committed first (its Undo is gone), then this one is armed.
   */
  arm: (entry: PendingDeleteEntry) => Promise<void>;
  /** Undo the open window; false when nothing is pending. Never deletes. */
  undo: () => Promise<boolean>;
  /** Commit the open window now (before a workspace switch), if any. */
  flush: () => Promise<void>;
  /** Clear the timer without committing (unmount/reload: the session survives). */
  dispose: () => void;
}

export function createPendingDeleteController(
  hooks: PendingDeleteHooks,
  scheduler: DeleteScheduler = defaultScheduler(),
  windowMs: number = DELETE_UNDO_MS,
): PendingDeleteController {
  let pending: PendingDeleteEntry | null = null;
  let timer: number | null = null;
  let committing: Promise<void> | null = null;

  function clearTimer(): void {
    if (timer !== null) {
      scheduler.clearTimeout(timer);
      timer = null;
    }
  }

  /** Dismiss the toast, then send the delete. Never throws (the App recovers). */
  function startCommit(entry: PendingDeleteEntry): Promise<void> {
    hooks.onDismiss();
    let run: Promise<void>;
    run = Promise.resolve()
      .then(() => hooks.onCommit(entry))
      .catch(() => undefined)
      .finally(() => {
        if (committing === run) committing = null;
      });
    committing = run;
    return run;
  }

  function scheduleExpiry(): void {
    timer = scheduler.setTimeout(
      () => {
        timer = null;
        const entry = pending;
        pending = null;
        if (entry !== null) void startCommit(entry);
      },
      Math.max(0, windowMs),
    );
  }

  return {
    get pending() {
      return pending;
    },
    get committing() {
      return committing !== null;
    },
    async arm(entry) {
      if (committing !== null) await committing;
      if (pending !== null) {
        // One undo window at a time: the previous delete is sent now, then the
        // new row is hidden and gets the fresh Undo toast.
        const previous = pending;
        pending = null;
        clearTimer();
        await startCommit(previous);
      }
      pending = entry;
      hooks.onArm(entry);
      scheduleExpiry();
    },
    async undo() {
      if (pending === null || committing !== null) return false;
      const entry = pending;
      pending = null;
      clearTimer();
      hooks.onDismiss();
      await hooks.onUndo(entry);
      return true;
    },
    async flush() {
      if (committing !== null) await committing;
      if (pending === null) return;
      const entry = pending;
      pending = null;
      clearTimer();
      await startCommit(entry);
    },
    dispose() {
      clearTimer();
      pending = null;
    },
  };
}
