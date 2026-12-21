import { describe, expect, it, vi } from 'vitest';
import { ArchiveSync } from '../lib/archive';
import { ARCHIVE_TOAST_MS, ArchiveHistory, restoredArchiveTabs } from '../lib/archiveHistory';
import { defaultPreferences, saveArchiveTabs, saveBackgroundTabs } from '../lib/preferences';
import { HARD_MAX_OPEN_TABS } from '../lib/tabs';

const owner = (n: number) => ({ id: 'chat-' + n, workspace_path: '/project/' + n, created_at: n + 1 });

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => { resolve = done; });
  return { promise, resolve };
}

describe('archive undo history', () => {
  it('extends only the current visible group and rejects superseded toast identities', () => {
    const trail = new ArchiveHistory();
    const first = trail.record('/home', owner(1), undefined, 0);
    const two = trail.record('/home', owner(2), first, 100);
    expect(two.owners).toEqual([owner(1), owner(2)]);
    expect(trail.finish(first, 'undo', true, 101)).toBeUndefined();
    expect(trail.latest('undo', 102)).toBe(two);
    const next = trail.record('/home', owner(3), two, 100 + ARCHIVE_TOAST_MS);
    expect(next.owners).toEqual([owner(3)]);
    const redo = trail.finish(next, 'undo', true, 8200)!;
    expect(trail.latest('undo', 8200)).toBe(two);
    expect(trail.latest('redo', 8200)).toBe(redo);
    expect(trail.finish(redo, 'redo', true, 8300)?.owners).toEqual([owner(3)]);
    trail.clear();
    expect(trail.latest('undo', 8301)).toBeUndefined();
    expect(trail.latest('redo', 8301)).toBeUndefined();
  });

  it('orders same-tick section changes, undo and redo while keeping explicit restores atomic', () => {
    const trail = new ArchiveHistory();
    trail.section(1);
    const one = trail.record('/home', owner(1), undefined, 1);
    trail.section(2);
    const next = trail.record('/home', owner(2), one, 1);
    expect(next.owners).toEqual([owner(2)]);
    expect(next.sectionToken).toBe(2);
    const group = trail.record('/home', owner(3), next, 1);
    trail.section(3);
    const redo = trail.finish(group, 'undo', true, 1)!;
    expect(redo.sectionToken).toBe(3);
    expect(trail.latest('undo', 1)).toBe(one);
    trail.forget(owner(2).id);
    expect(trail.latest('redo', 1)).toBeUndefined();
    trail.finish(one, 'undo', true, 2);
    trail.record('/home', owner(4), undefined, 3);
    expect(trail.latest('redo', 4)).toBeUndefined();
  });

  it('bounds group size, depth and age and refuses failed steps without creating redo', () => {
    const trail = new ArchiveHistory();
    let batch = trail.record('/home', owner(0), undefined, 0);
    for (let i = 1; i <= 50; i++) batch = trail.record('/home', owner(i), batch, i);
    expect(batch.owners).toEqual([owner(50)]);
    trail.finish(batch, 'undo', false, 51);
    expect(trail.latest('redo', 51)).toBeUndefined();
    expect(trail.latest('undo', 51)?.owners).toHaveLength(50);
    expect(trail.latest('undo', 300_051)).toBeUndefined();
    for (let i = 1; i <= 11; i++) trail.record('/home', owner(i), undefined, i);
    for (let i = 11; i >= 2; i--) {
      const entry = trail.latest('undo', 12)!;
      expect(entry.owners).toEqual([owner(i)]);
      trail.finish(entry, 'undo', true, 12);
    }
    expect(trail.latest('undo', 12)).toBeUndefined();
    expect(trail.latest('redo', 300_013)).toBeUndefined();
  });
});

describe('archive replay serialization', () => {
  it('waits for every save, protects all rows from stale reads and leaves newer toggles last', async () => {
    const first = deferred<void>();
    const later = deferred<boolean>();
    const read = deferred<Record<string, boolean>>();
    const persist = vi.fn().mockReturnValueOnce(first.promise).mockResolvedValue(undefined);
    const sync = new ArchiveSync(() => read.promise, persist);
    const commit = vi.fn();
    const refresh = sync.refresh(commit);
    const saving = sync.set('a', true);
    const send = vi.fn(() => later.promise);
    const replay = sync.replay(['a', 'b'], send);
    await sync.set('c', true);
    expect(send).not.toHaveBeenCalled();
    first.resolve();
    await saving;
    await Promise.resolve();
    expect(send).toHaveBeenCalledTimes(1);
    const last = sync.set('b', false);
    expect(persist).not.toHaveBeenCalledWith('b', false);
    later.resolve(true);
    expect(await replay).toBe(false);
    await last;
    expect(persist.mock.calls.at(-1)).toEqual(['b', false]);
    read.resolve({ a: true, b: true, other: true });
    await refresh;
    expect(commit.mock.calls[0]?.[1]).toEqual(new Set(['a', 'b', 'c']));
  });

  it('rejects partial saves, newer pending toggles and unsupported replay without stranding locks', async () => {
    const persist = vi.fn().mockRejectedValueOnce(new Error('offline')).mockResolvedValue(undefined);
    const sync = new ArchiveSync(async () => ({}), persist);
    const send = vi.fn(async () => true);
    await sync.set('a', true);
    expect(await sync.replay(['a', 'b'], send)).toBe(false);
    await sync.set('a', true);
    const queued = sync.replay(['a', 'b'], send);
    const toggle = sync.set('a', false);
    expect(await queued).toBe(false);
    await toggle;
    expect(send).not.toHaveBeenCalled();
    expect(await sync.replay(['b'], async () => { throw new Error('unsupported'); })).toBe(false);
    expect(await sync.replay(['b'], send)).toBe(true);
  });
});

describe('background archive tabs', () => {
  const tab = (n: number) => ({ id: 'tab-' + n, sessionId: owner(n).id, lastUsedAt: n + 1 });
  const first = tab(0);
  const target = tab(1);
  const second = { ...target, id: 'duplicate' };
  const latest = tab(2);
  const before = { ...defaultPreferences(), openTabs: [first, latest], activeTabId: latest.id };
  const returned = [target, first, second, latest];

  it('restores only automatic closes of captured primary views, preserving later tabs and identities', () => {
    const history = new ArchiveHistory();
    const child = tab(9);
    const later = { ...target, id: 'later' };
    const original = [target, first, second, latest, child];
    const batch = history.record('/home', owner(1), undefined, 0, original);
    history.autoClosed([...original, later], [target, second, child, later]);
    expect(restoredArchiveTabs([first, latest, tab(3)], batch)).toEqual([...returned, tab(3)]);
    expect(restoredArchiveTabs([first, latest, { ...target, sessionId: 'reused' }], batch)).toBeUndefined();
    expect(restoredArchiveTabs(returned, batch)).toBe(returned);
    const redo = history.finish(batch, 'undo', true, 1)!;
    const reArchived = history.finish(redo, 'redo', true, 2, [second, first, latest])!;
    history.autoClosed([target, second, first, latest], [target, second]);
    expect(restoredArchiveTabs([first, latest], reArchived)).toEqual([second, first, latest]);
  });

  it('keeps the current focus, other settings and the single-background-open checks', () => {
    const raw = JSON.stringify({ ...before, custom: 'unchanged' });
    const storage = { getItem: () => raw, setItem: vi.fn() };
    expect(saveBackgroundTabs(before, returned, storage)).toBe(false);
    expect(saveArchiveTabs(before, [latest, target, first], storage)).toBe(false);
    expect(saveArchiveTabs(before, [target, latest], storage)).toBe(false);
    expect(saveArchiveTabs(before, returned, storage)).toBe(true);
    expect(storage.setItem).toHaveBeenCalledTimes(1);
    expect(JSON.parse(storage.setItem.mock.calls[0]![1])).toEqual({
      ...before, openTabs: returned, custom: 'unchanged',
    });
  });

  it('never evicts a newer view, overwrites a changed strip or assumes unavailable storage worked', () => {
    const raw = JSON.stringify(before);
    const changed = JSON.stringify({ ...before, activeTabId: first.id });
    const storage = { getItem: vi.fn(() => raw), setItem: vi.fn() };
    const full = Array.from({ length: HARD_MAX_OPEN_TABS }, (_, i) => tab(i));
    expect(saveArchiveTabs({ ...before, openTabs: full }, [...full, second], storage)).toBe(false);
    storage.getItem.mockReturnValueOnce(changed);
    expect(saveArchiveTabs(before, returned, storage)).toBe(false);
    storage.getItem.mockReturnValueOnce(raw).mockReturnValueOnce(changed);
    expect(saveArchiveTabs(before, returned, storage)).toBe(false);
    expect(storage.setItem).not.toHaveBeenCalled();
    storage.setItem.mockImplementationOnce(() => { throw new Error('quota exceeded'); });
    expect(saveArchiveTabs(before, returned, storage)).toBe(false);
    expect(saveArchiveTabs(before, returned, null)).toBe(false);
  });
});
