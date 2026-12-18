import { describe, expect, it, vi } from 'vitest';
import { ArchiveSync, mergeSessionArchives } from '../lib/archive';
import { emptySessionUiState } from '../lib/sessionState';

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((complete) => { resolve = complete; });
  return { promise, resolve };
}

describe('native session archives', () => {
  it('merges explicit booleans while keeping legacy IDs and unrelated preferences', () => {
    const ui = {
      pinned: ['a'], hidden: ['b'], muted: ['c'], unread: ['d'], archived: ['legacy', 'a'],
    };
    const next = mergeSessionArchives(ui, { a: false, b: true, '': true });
    expect(next).toEqual({ ...ui, archived: ['legacy', 'b'] });
    expect(next.pinned).toBe(ui.pinned);
    expect(ui.archived).toEqual(['legacy', 'a']);
    expect(mergeSessionArchives(next, { a: false, b: true })).toBe(next);
    expect(mergeSessionArchives(next, { a: 'true' } as unknown as Record<string, boolean>)).toBe(next);
  });

  it('drops out-of-order reads and protects writes made during a read', async () => {
    const previous = deferred<Record<string, boolean>>();
    const latest = deferred<Record<string, boolean>>();
    const load = vi.fn().mockReturnValueOnce(previous.promise).mockReturnValueOnce(latest.promise);
    const sync = new ArchiveSync(load, async () => {});
    let ui = emptySessionUiState();
    const commit = (values: Record<string, boolean>, protectedIds: ReadonlySet<string>) => {
      ui = mergeSessionArchives(ui, values, protectedIds);
    };
    const first = sync.refresh(commit);
    const second = sync.refresh(commit);
    await sync.set('restored', false);
    latest.resolve({ restored: true, elsewhere: true });
    await second;
    previous.resolve({ obsolete: true, elsewhere: false });
    await first;
    expect(ui.archived).toEqual(['elsewhere']);
  });

  it('invalidates late reads and their deferred cleanup on unmount', async () => {
    const response = deferred<Record<string, boolean>>();
    const sync = new ArchiveSync(() => response.promise, async () => {});
    const commit = vi.fn();
    const read = sync.refresh(commit);
    const cleanup = sync.beforePrune();
    sync.invalidate();
    response.resolve({ a: true });
    await read;
    expect(commit).not.toHaveBeenCalled();
    expect(await cleanup).toBe(false);
  });

  it('serializes rapid toggles per session and keeps independent chats responsive', async () => {
    const first = deferred<void>();
    const persist = vi.fn().mockReturnValueOnce(first.promise).mockResolvedValue(undefined);
    const sync = new ArchiveSync(async () => ({ a: true, b: true }), persist);
    const archive = sync.set('a', true);
    const restore = sync.set('a', false);
    await sync.set('b', true);
    expect(persist.mock.calls).toEqual([['a', true], ['b', true]]);
    let ui = emptySessionUiState();
    await sync.refresh((values, protectedIds) => {
      ui = mergeSessionArchives(ui, values, protectedIds);
    });
    expect(ui.archived).toEqual(['b']);
    first.resolve();
    await Promise.all([archive, restore]);
    expect(persist.mock.calls.at(-1)).toEqual(['a', false]);
  });

  it('holds a failed local restore through refresh until writing works again', async () => {
    const save = vi.fn().mockRejectedValueOnce(new Error('offline')).mockResolvedValue(undefined);
    const sync = new ArchiveSync(async () => ({ a: true }), save);
    let ui = emptySessionUiState();
    const refresh = () => sync.refresh((values, protectedIds) => {
      ui = mergeSessionArchives(ui, values, protectedIds);
    });
    await sync.set('a', false);
    await refresh();
    expect(ui.archived).toEqual([]);
    await sync.set('a', true);
    await refresh();
    expect(ui.archived).toEqual(['a']);
  });
});
