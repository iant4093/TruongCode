// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { DraftWrites } from '../lib/draftSync';
import { DRAFTS_STORAGE_KEY, draftRecord, loadDrafts, removeSavedDrafts, saveDrafts } from '../lib/drafts';
import { newDraftRevision } from '../lib/draftRevision';
import * as revisions from '../lib/reviewCommentRevision';

const id = 'one';
const key = 'session:' + id;
const latest = () => loadDrafts()[key] ?? '';
const baseline = { [key]: 'Original' };

function gate(point: 'admission' | 'commit' = 'admission') {
  let release!: () => void;
  const held = new Promise<void>(resolve => { release = resolve; });
  const history: string[] = [];
  let revision: string | undefined;
  vi.spyOn(revisions, 'withReviewRevision').mockImplementation(async (_signal, run, scope) => {
    expect(scope).toBe('draft');
    if (!history.length && point === 'admission') await held;
    let next = revision;
    run({ observed: revision, advance: value => { next = value; } });
    if (!history.length && point === 'commit') await held;
    revision = next;
    history.push(latest());
  });
  return { release, history, writer: new DraftWrites() };
}

beforeEach(() => {
  localStorage.clear();
  vi.stubGlobal('indexedDB', {});
  saveDrafts(baseline);
});

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  localStorage.clear();
});

it('coalesces only adjacent edits while ordered actions, adoptions and removals wait', async () => {
  const { writer, release, history } = gate();
  const warn = vi.fn();
  writer.edit(id, 'a', baseline, false, warn);
  writer.edit(id, 'ab', { [key]: 'a' }, false, warn);
  writer.edit(id, 'abc', { [key]: 'ab' }, false, warn);
  const seen: string[] = [];
  writer.run(() => seen.push(latest()), () => {});
  writer.edit(id, 'after', { [key]: 'abc' }, false, warn);
  writer.edit(id, '', { [key]: 'after' }, false, warn);
  writer.edit(id, 'Adopted', {}, true, warn);
  writer.edit(id, 'Next', { [key]: 'Adopted' }, false, warn);
  writer.run(storage => removeSavedDrafts(new Set([id]), storage), () => {});
  expect(writer.pending).toBeTruthy();
  expect(latest()).toBe('Original');
  release();
  await writer.pending;
  expect(history).toEqual(['a', 'abc', 'abc', 'after', '', 'Adopted', 'Next', '']);
  expect(seen).toEqual(['abc']);
  expect(warn).not.toHaveBeenCalled();
  expect(writer.pending).toBeUndefined();
});

it('leaves a late writer intact, notifying once and never inserting private content', async () => {
  const { writer, release } = gate();
  const warn = vi.fn();
  writer.edit(id, 'Local', baseline, false, warn);
  writer.edit(id, 'More', { [key]: 'Local' }, false, warn);
  saveDrafts({ [key]: 'Elsewhere' });
  release();
  await writer.pending;
  writer.edit(id, '/side private', { [key]: 'More' }, false, warn);
  await writer.pending;
  expect(warn).toHaveBeenCalledTimes(1);
  expect(latest()).toBe('Elsewhere');
  expect(JSON.stringify(localStorage)).not.toContain('private');
});

it.each(['admission', 'commit'] as const)('retires a lost approval before %s ahead of later typing', async point => {
  const { writer, release, history } = gate(point);
  let current = true;
  const done = vi.fn();
  const warn = vi.fn();
  writer.replace(id, 'Original', 'Suggestion', () => current, done);
  expect(latest()).toBe(point === 'admission' ? 'Original' : 'Suggestion');
  current = false;
  writer.edit(id, 'New input', baseline, false, warn);
  release();
  await writer.pending;
  expect(done).toHaveBeenCalledExactlyOnceWith(false);
  expect(warn).not.toHaveBeenCalled();
  expect(history).toEqual(point === 'admission' ? ['Original', 'New input'] :
    ['Suggestion', 'Original', 'New input']);
  expect(latest()).toBe('New input');
});

it('never rolls back a later writer even if the displayed text is identical', async () => {
  const { writer, release } = gate('commit');
  let current = true;
  const done = vi.fn();
  writer.replace(id, 'Original', 'Suggestion', () => current, done);
  expect(latest()).toBe('Suggestion');
  const other = JSON.stringify({ version: 1, drafts: loadDrafts(), revision: newDraftRevision() });
  expect(draftRecord(other)?.drafts).toEqual(loadDrafts());
  localStorage.setItem(DRAFTS_STORAGE_KEY, other);
  current = false;
  release();
  await writer.pending;
  expect(done).toHaveBeenCalledExactlyOnceWith(false);
  expect(localStorage.getItem(DRAFTS_STORAGE_KEY)).toBe(other);
});

it('keeps a mutation local when coordination is unavailable even with accessible storage', async () => {
  const warn = vi.fn();
  const writer = new DraftWrites();
  vi.spyOn(revisions, 'withReviewRevision').mockRejectedValue(Error('blocked'));
  writer.edit(id, 'Typed', baseline, false, warn);
  await writer.pending;
  expect(latest()).toBe('Original');
  expect(warn).toHaveBeenCalledTimes(1);
});

const originalOwner = { kind: 'chat', sessionId: id, createdAt: 101, workspace: '/alpha' } as const;
const replacementOwner = { ...originalOwner, createdAt: 124 };

it('does not coalesce a waiting edit with an identical-ID replacement chat', async () => {
  const { writer, release, history } = gate();
  const warn = vi.fn();
  writer.edit(id, '1', baseline, false, warn, originalOwner);
  writer.edit(id, '12', { [key]: '1' }, false, warn, originalOwner);
  writer.edit(id, '123', { [key]: '12' }, false, warn, replacementOwner);
  release();
  await writer.pending;
  expect(history).toEqual(['1', '12', '12']);
  expect(warn).toHaveBeenCalledTimes(1);
  expect(writer.unsavedFor(id)).toBe(true);
  expect(draftRecord(localStorage.getItem(DRAFTS_STORAGE_KEY))?.owners.get(id)).toEqual(originalOwner);
});

it('retains the original unbound record when a reviewed edit loses its owner during commit', async () => {
  const { writer, release, history } = gate('commit');
  let current = true;
  const done = vi.fn();
  writer.replace(id, 'Original', 'Proposed', () => current, done, originalOwner);
  expect(latest()).toBe('Proposed');
  expect(draftRecord(localStorage.getItem(DRAFTS_STORAGE_KEY))?.owners.get(id)).toEqual(originalOwner);
  current = false;
  release();
  await writer.pending;
  expect(done).toHaveBeenCalledExactlyOnceWith(false);
  expect(history).toEqual(['Proposed', 'Original']);
  expect(draftRecord(localStorage.getItem(DRAFTS_STORAGE_KEY))?.owners.size).toBe(0);
});
