// T31 undoable session delete: the pending-delete controller's 8 s Undo
// window, with an injected manual scheduler and `vi.useFakeTimers` for the
// default scheduler. Pure: no React/DOM/Tauri.
import { describe, expect, it, vi } from 'vitest';
import { session } from './fixtures';
import {
  DELETE_UNDO_LABEL,
  DELETE_UNDO_MS,
  DELETE_UNDO_SECONDS,
  SESSION_DELETED_TOAST,
  createPendingDeleteController,
  deletionReview,
  deletionStillCurrent,
  type DeleteScheduler,
  type PendingDeleteEntry,
  type PendingDeleteHooks,
} from '../lib/pendingDelete';

function entry(overrides: Partial<PendingDeleteEntry> = {}): PendingDeleteEntry {
  return {
    sessionId: 's1',
    title: 'First thread',
    reviewId: 'review',
    review: deletionReview('/work', [session({ id: 's1', title: 'First thread' })], 's1')!,
    hiddenIds: ['s1'],
    restoreId: null,
    ...overrides,
  };
}

function manualScheduler() {
  let seq = 0;
  const timers = new Map<number, { fn: () => void; ms: number }>();
  const scheduler: DeleteScheduler = {
    setTimeout: (fn, ms) => {
      const id = (seq += 1);
      timers.set(id, { fn, ms });
      return id;
    },
    clearTimeout: (id) => {
      timers.delete(id);
    },
  };
  return {
    scheduler,
    timers,
    delays: () => [...timers.values()].map((timer) => timer.ms),
    fireAll: () => {
      const due = [...timers.values()];
      timers.clear();
      for (const timer of due) timer.fn();
    },
  };
}

async function settle(): Promise<void> {
  await Promise.resolve();
  await Promise.resolve();
  await Promise.resolve();
  await Promise.resolve();
}

function harness(overrides: Partial<PendingDeleteHooks> = {}) {
  const events: string[] = [];
  const commits: PendingDeleteEntry[] = [];
  const undos: PendingDeleteEntry[] = [];
  const hooks: PendingDeleteHooks = {
    onArm: (value) => events.push(`arm:${value.sessionId}`),
    onDismiss: () => events.push('dismiss'),
    onCommit: async (value) => {
      events.push(`commit:${value.sessionId}`);
      commits.push(value);
    },
    onUndo: async (value) => {
      events.push(`undo:${value.sessionId}`);
      undos.push(value);
    },
    ...overrides,
  };
  return { hooks, events, commits, undos };
}

describe('pending delete constants (OpenCode parity)', () => {
  it('uses an 8 second Undo window and OpenCode-sized copy', () => {
    expect(DELETE_UNDO_MS).toBe(8000);
    expect(DELETE_UNDO_SECONDS).toBe(8);
    expect(DELETE_UNDO_LABEL).toBe('Undo');
    expect(SESSION_DELETED_TOAST).toBe('Session deleted.');
  });
});

describe('pending delete controller', () => {
  it('arms immediately and only sends the delete when the 8 s window closes', async () => {
    const clock = manualScheduler();
    const h = harness();
    const controller = createPendingDeleteController(h.hooks, clock.scheduler);
    const first = entry({ hiddenIds: ['s1', 'child'] });
    await controller.arm(first);
    // Confirm hides/notifies at once; nothing has been committed yet.
    expect(h.events).toEqual(['arm:s1']);
    expect(controller.pending).toBe(first);
    expect(controller.committing).toBe(false);
    expect(clock.delays()).toEqual([8000]);
    expect(h.commits).toEqual([]);
    // The window closes: toast goes first, then exactly one delete commit.
    clock.fireAll();
    await settle();
    expect(controller.pending).toBeNull();
    expect(controller.committing).toBe(false);
    expect(h.events).toEqual(['arm:s1', 'dismiss', 'commit:s1']);
    expect(h.commits).toEqual([first]);
    expect(clock.timers.size).toBe(0);
    // The fake clock firing twice can never double-commit.
    clock.fireAll();
    await settle();
    expect(h.commits).toHaveLength(1);
  });

  it('Undo cancels the timer, restores with no commit and dismisses the toast', async () => {
    const clock = manualScheduler();
    const h = harness();
    const controller = createPendingDeleteController(h.hooks, clock.scheduler);
    const first = entry({ restoreId: 's1' });
    await controller.arm(first);
    await expect(controller.undo()).resolves.toBe(true);
    expect(h.events).toEqual(['arm:s1', 'dismiss', 'undo:s1']);
    expect(h.commits).toEqual([]);
    expect(h.undos).toEqual([first]);
    expect(controller.pending).toBeNull();
    expect(clock.timers.size).toBe(0);
    // Nothing can fire after Undo.
    clock.fireAll();
    await settle();
    expect(h.commits).toEqual([]);
    // A second Undo is an honest no-op.
    await expect(controller.undo()).resolves.toBe(false);
    expect(h.undos).toHaveLength(1);
  });

  it('supports only one undo window: arming another commits the previous first', async () => {
    const clock = manualScheduler();
    const h = harness();
    const controller = createPendingDeleteController(h.hooks, clock.scheduler);
    const first = entry({ sessionId: 'a', hiddenIds: ['a'] });
    const second = entry({ sessionId: 'b', hiddenIds: ['b'] });
    await controller.arm(first);
    expect(clock.delays()).toEqual([8000]);
    const pendingArm = controller.arm(second);
    await pendingArm;
    // Previous delete was sent now (its Undo is gone), new one is pending.
    expect(h.commits.map((value) => value.sessionId)).toEqual(['a']);
    expect(controller.pending?.sessionId).toBe('b');
    expect(clock.timers.size).toBe(1);
    expect(h.events).toEqual(['arm:a', 'dismiss', 'commit:a', 'arm:b']);
    // Undo now restores only the latest (b); a stays committed.
    await expect(controller.undo()).resolves.toBe(true);
    expect(h.undos.map((value) => value.sessionId)).toEqual(['b']);
    expect(h.commits.map((value) => value.sessionId)).toEqual(['a']);
    clock.fireAll();
    await settle();
    expect(h.commits.map((value) => value.sessionId)).toEqual(['a']);
  });

  it('flush commits the open window immediately and clears its timer', async () => {
    const clock = manualScheduler();
    const h = harness();
    const controller = createPendingDeleteController(h.hooks, clock.scheduler);
    await controller.arm(entry());
    await controller.flush();
    expect(h.events).toEqual(['arm:s1', 'dismiss', 'commit:s1']);
    expect(controller.pending).toBeNull();
    expect(clock.timers.size).toBe(0);
    // Undo after the flush is too late; a later expiry cannot double-send.
    await expect(controller.undo()).resolves.toBe(false);
    clock.fireAll();
    await settle();
    expect(h.commits).toHaveLength(1);
    // Flushing with nothing pending is a silent no-op.
    await controller.flush();
    expect(h.events).toEqual(['arm:s1', 'dismiss', 'commit:s1']);
  });

  it('dispose clears the timer without sending a delete (reload/quit is safe)', async () => {
    const clock = manualScheduler();
    const h = harness();
    const controller = createPendingDeleteController(h.hooks, clock.scheduler);
    await controller.arm(entry());
    controller.dispose();
    expect(controller.pending).toBeNull();
    expect(clock.timers.size).toBe(0);
    clock.fireAll();
    await settle();
    expect(h.commits).toEqual([]);
    expect(h.events).toEqual(['arm:s1']);
  });

  it('keeps committing state while the backend call is in flight and refuses Undo then', async () => {
    let release: (() => void) | null = null;
    const h = harness({
      onCommit: async (value) => {
        h.commits.push(value);
        await new Promise<void>((resolve) => {
          release = resolve;
        });
      },
    });
    const clock = manualScheduler();
    const controller = createPendingDeleteController(h.hooks, clock.scheduler);
    await controller.arm(entry({ restoreId: 's1' }));
    clock.fireAll();
    await settle();
    expect(controller.pending).toBeNull();
    expect(controller.committing).toBe(true);
    await expect(controller.undo()).resolves.toBe(false);
    expect(h.undos).toEqual([]);
    // A flush while the backend call is in flight waits for it instead of
    // sending a second delete or deadlocking.
    const flushing = controller.flush();
    expect(release).not.toBeNull();
    (release as unknown as () => void)();
    await flushing;
    await settle();
    expect(controller.committing).toBe(false);
    expect(h.commits).toHaveLength(1);
  });

  it('contains a rejected commit, recovers, and can arm again', async () => {
    let failFirst = true;
    const h = harness({
      onCommit: async (value) => {
        h.commits.push(value);
        if (failFirst) {
          failFirst = false;
          throw new Error('backend refused');
        }
      },
    });
    const clock = manualScheduler();
    const controller = createPendingDeleteController(h.hooks, clock.scheduler);
    await controller.arm(entry({ sessionId: 'a', hiddenIds: ['a'] }));
    clock.fireAll();
    await settle();
    // No unhandled rejection; the controller is idle again (App restores rows).
    expect(controller.committing).toBe(false);
    expect(controller.pending).toBeNull();
    await controller.arm(entry({ sessionId: 'b', hiddenIds: ['b'] }));
    expect(controller.pending?.sessionId).toBe('b');
    clock.fireAll();
    await settle();
    expect(h.commits.map((value) => value.sessionId)).toEqual(['a', 'b']);
    expect(controller.committing).toBe(false);
  });

  it('honours the configured window through the default scheduler (fake timers)', async () => {
    vi.useFakeTimers();
    try {
      const h = harness();
      const controller = createPendingDeleteController(h.hooks);
      await controller.arm(entry({ sessionId: 'timed', hiddenIds: ['timed'], restoreId: 'timed' }));
      expect(h.commits).toEqual([]);
      await vi.advanceTimersByTimeAsync(7999);
      expect(h.commits).toEqual([]);
      await vi.advanceTimersByTimeAsync(1);
      expect(h.commits.map((value) => value.sessionId)).toEqual(['timed']);
      expect(h.events).toEqual(['arm:timed', 'dismiss', 'commit:timed']);
      expect(controller.pending).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });
});

it('binds the complete family and parent chain without depending on display order', () => {
  const root = session({ id: 'top' });
  const worker = session({ id: 'worker', parent_id: root.id });
  const child = session({ id: 'child', parent_id: worker.id });
  const grandchild = session({ id: 'grandchild', parent_id: child.id });
  const rows = [root, worker, child, grandchild];
  const review = deletionReview('/work', rows, worker.id)!;
  expect(review.members.map((row) => row.id).sort()).toEqual(['child', 'grandchild', 'worker']);
  expect(review.parents.map((row) => row.id)).toEqual(['top']);
  expect(deletionStillCurrent(review, '/work', [...rows].reverse(), worker.id)).toBe(true);
  expect(deletionStillCurrent(review, '/other', rows, worker.id)).toBe(false);
  expect(deletionStillCurrent(review, '/work', rows, child.id)).toBe(false);
  for (const changed of [
    [root, worker, child], [...rows, session({ id: 'late', parent_id: child.id })],
    [root, worker, child, { ...grandchild, parent_id: worker.id }],
    [{ ...root, created_at: root.created_at + 1 }, worker, child, grandchild],
    [{ ...root, parent_id: child.id }, worker, child, grandchild],
    [root, worker, { ...child, title: 'Renamed' }, grandchild],
    [root, worker, { ...child, updated_at: child.updated_at + 1 }, grandchild],
  ]) expect(deletionStillCurrent(review, '/work', changed, worker.id)).toBe(false);
  expect(deletionReview('/work', rows.slice(1), worker.id)).toBeNull();
  expect(deletionReview('/work', [...rows, worker], worker.id)).toBeNull();
});
