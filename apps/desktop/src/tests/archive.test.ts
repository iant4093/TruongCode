import { describe, expect, it, vi } from 'vitest';
import { ArchiveSync, mergeSessionArchives } from '../lib/archive';
import { emptySessionUiState } from '../lib/sessionState';

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((complete) => { resolve = complete; });
  return { promise, resolve };
}

describe('native session archives', () => {
  const target = '10000000-1000-4000-8000-10000000001a';

  it('requires a current native archive or a proven absent override before restoring a local archive', async () => {
    const load = vi.fn();
    const sync = new ArchiveSync(load, async () => {});
    load.mockResolvedValueOnce({ [target]: true }).mockResolvedValueOnce({});
    expect(await sync.review(target)).toBe(true);
    expect(await sync.review(target)).toBe('legacy');
    for (const invalid of [{ [target]: false }, null, undefined, 'missing', [], new Map(), { [target]: 1 },
      { [target.toUpperCase()]: true }, { [target]: true, other: false }]) {
      load.mockResolvedValueOnce(invalid);
      expect(await sync.review(target)).toBeNull();
    }
    load.mockRejectedValueOnce(new Error('offline'));
    expect(await sync.review(target)).toBeNull();
  });

  it('waits for the original archive and refuses failed, superseded or retired reviews', async () => {
    const save = deferred<void>();
    const first = deferred<Record<string, boolean>>();
    const load = vi.fn().mockReturnValueOnce(first.promise).mockResolvedValue({ [target]: true });
    const sync = new ArchiveSync(load, async () => save.promise);
    const initial = sync.set(target, true);
    const review = sync.review(target);
    await Promise.resolve();
    expect(load).not.toHaveBeenCalled();
    save.resolve();
    await initial;
    await Promise.resolve();
    expect(load).toHaveBeenCalledOnce();
    const later = sync.set(target, false);
    first.resolve({ [target]: true });
    expect(await review).toBeNull();
    await later;
    const ending = sync.review(target);
    sync.invalidate();
    expect(await ending).toBeNull();
    const failed = new ArchiveSync(load, async () => { throw new Error('failed write'); });
    await failed.set(target, true);
    const calls = load.mock.calls.length;
    expect(await failed.review(target)).toBeNull();
    expect(load).toHaveBeenCalledTimes(calls);
  });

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
