// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest';
import {
  LEGACY_SOURCE_COMMENTS_KEY as legacy, SOURCE_COMMENTS_KEY as key,
  MAX_SOURCE_RECORD, adoptSourceComments, decodeSourceComments, loadSourceComments,
  readSourceRecord, replaceSourceComments, saveSourceComments, type StoredSourceComment,
} from '../lib/sourceComments';
import { MAX_REVIEW_COMMENTS } from '../lib/reviewComments';
import { repairSourceRevision, writeSourceChanges } from '../lib/sourceCommentStorage';

const one = {
  workspace: '/one', session: 'session-1', path: 'src/index.ts', id: 'a'.repeat(32),
  fingerprint: '0'.repeat(64), first: 1, last: 3, body: 'one',
};
const two = {
  ...one, workspace: 'C:\\work\\two', session: 'session-2', path: 'src/two.ts', id: 'b'.repeat(32), body: 'two',
};
const three = { ...one, id: 'c'.repeat(32), body: 'three' };
const revision = 'sc-' + '3'.repeat(32);
const draft = { ...one, session: null, body: 'temporary', id: 'd'.repeat(32) };

afterEach(() => {
  vi.restoreAllMocks();
  localStorage.clear();
});

function changed(rows: StoredSourceComment[], target: StoredSourceComment, values: StoredSourceComment[]) {
  const next = replaceSourceComments(rows, target, values);
  if (typeof next === 'string') throw new Error(next);
  return next;
}

it('keeps changes to other files, chats, workspaces and independent notes in one file', () => {
  const a = loadSourceComments();
  const b = loadSourceComments();
  expect(writeSourceChanges(a, changed(a, one, [one]))).toEqual({ notes: [one] });
  expect(writeSourceChanges(b, changed(b, two, [two]))).toEqual({ notes: [one, two] });
  const both = loadSourceComments();
  const edit = { ...one, body: 'changed' };
  expect(writeSourceChanges(both, changed(both, one, [edit]), one.id)).toEqual({ notes: [edit, two] });
  expect(writeSourceChanges(both, changed(both, one, [one, three]), three.id)).toEqual({ notes: [edit, two, three] });
  const otherEdit = { ...two, first: 2 };
  expect(writeSourceChanges(both, changed(both, two, [otherEdit]), two.id)).toEqual({ notes: [edit, otherEdit, three] });
  expect(loadSourceComments()).toEqual([edit, otherEdit, three]);
});

it.each([
  { workspace: 'D:\\other' }, { path: 'other.ts' }, { session: 'other' },
  { fingerprint: 'c'.repeat(64) }, { body: 'new' }, { first: 2 }, { last: 2 },
])('requires the exact saved note during edit, deletion and unchanged submission (%j)', patch => {
  const changed = { ...one, ...patch };
  expect(writeSourceChanges([], [changed])).toEqual({ notes: [changed] });
  const before = localStorage.getItem(key);
  for (const desired of [[], [{ ...one, body: 'rewrite' }], [one]]) {
    expect(writeSourceChanges([one], desired, one.id)).toMatchObject({ error: expect.stringMatching(/changed/) });
    expect(localStorage.getItem(key)).toBe(before);
  }
  if ('workspace' in patch || 'path' in patch || 'session' in patch) {
    expect(writeSourceChanges([changed], [one], one.id)).toHaveProperty('error');
    expect(localStorage.getItem(key)).toBe(before);
  }
});

it('does not resurrect a stale deletion, overwrite a newly reused ID, or silently drop concurrent additions on Undo', () => {
  expect(writeSourceChanges([], [one, two])).toHaveProperty('notes');
  expect(writeSourceChanges([one, two], [two], one.id)).toHaveProperty('notes');
  expect(writeSourceChanges([one, two], [{ ...one, body: 'late' }, two], one.id)).toHaveProperty('error');
  expect(writeSourceChanges([two], [two, three])).toHaveProperty('notes');
  expect(writeSourceChanges([two], [one, two], one.id)).toEqual({ notes: [one, two, three] });
  expect(writeSourceChanges([two], [{ ...one, body: 'late undo' }, two], one.id)).toHaveProperty('error');
  expect(loadSourceComments()).toEqual([one, two, three]);
});

it('only adopts confirmed draft rows, preserving a remote deletion and rejecting stale session cleanup atomically', () => {
  expect(writeSourceChanges([], [one, two, draft])).toEqual({ notes: [one, two] });
  const old = [...loadSourceComments(), draft];
  const edit = { ...two, body: 'remote change' };
  expect(writeSourceChanges([one, two], [edit])).toEqual({ notes: [edit] });
  const adopted = adoptSourceComments(old, draft.workspace, 'new-verified-id');
  expect(writeSourceChanges(old, adopted)).toEqual({ notes: [edit, { ...draft, session: 'new-verified-id' }] });
  const before = localStorage.getItem(key);
  expect(writeSourceChanges(adopted, [])).toHaveProperty('error');
  expect(localStorage.getItem(key)).toBe(before);
  expect(writeSourceChanges([edit], [])).toEqual({ notes: [{ ...draft, session: 'new-verified-id' }] });
});

it('moves a verified legacy record only on a successful write, persisting allowlisted fields and an opaque receipt', () => {
  localStorage.setItem(legacy, JSON.stringify([one]));
  expect(loadSourceComments()).toEqual([one]);
  expect(localStorage.getItem(key)).toBeNull();
  const untrusted = { ...two, source: 'private source', preview: 'private preview' };
  const advance = vi.fn();
  expect(writeSourceChanges([one], [one, untrusted, draft], two.id, { observed: undefined, advance })).toHaveProperty('notes');
  const saved = JSON.parse(localStorage.getItem(key)!);
  expect(saved).toEqual({ version: 2, revision: expect.stringMatching(/^sc-[0-9a-f]{32}$/), comments: [one, two] });
  expect(advance.mock.calls).toEqual([[saved.revision]]);
  expect(localStorage.getItem(legacy)).toBeNull();
  expect(saveSourceComments([])).toBe(false);
  const late = JSON.stringify([three]);
  localStorage.setItem(legacy, late);
  expect(writeSourceChanges([one, two], [], undefined, { observed: saved.revision, advance })).toHaveProperty('error');
  expect(localStorage.getItem(legacy)).toBe(late);
  expect(JSON.parse(localStorage.getItem(key)!)).toEqual(saved);
});

it('refuses unreadable, mixed, duplicated, newer and oversized records without modifying either store', () => {
  for (const value of [
    '', '{', 'null', 'false', ' '.repeat(MAX_SOURCE_RECORD + 1),
    JSON.stringify([one, one]), JSON.stringify([one, null]), JSON.stringify([one, draft]),
    JSON.stringify([one, { ...two, extension: 'new' }]),
    JSON.stringify({ version: 2, comments: [one], extra: 'future' }),
    JSON.stringify({ version: 3, comments: [one] }),
    JSON.stringify({ version: 2, revision: 'rc-' + 'a'.repeat(32), comments: [one] }),
  ]) {
    expect(decodeSourceComments(value).blocked).toBe(true);
    for (const target of [key, legacy]) {
      localStorage.clear();
      localStorage.setItem(target, value);
      const advance = vi.fn();
      expect(writeSourceChanges(loadSourceComments(), [three], three.id, { observed: undefined, advance })).toHaveProperty('error');
      expect(advance).not.toHaveBeenCalled();
      expect(localStorage.getItem(target)).toBe(value);
      expect(localStorage.length).toBe(1);
    }
  }
});

it('checks both revision values and every displayed comment before an explicit receipt repair', () => {
  const raw = JSON.stringify({ version: 2, revision, comments: [one, two] });
  localStorage.setItem(key, raw);
  const advance = vi.fn();
  const receipt = { observed: undefined, advance };
  const result = writeSourceChanges([one, two], [two], one.id, receipt);
  expect(result).toMatchObject({ mismatch: { observed: undefined, revision } });
  expect(repairSourceRevision([one], { revision }, receipt)).toBe(false);
  expect(repairSourceRevision([one, two], { revision: 'old' }, receipt)).toBe(false);
  expect(repairSourceRevision([one, two], { revision }, { observed: 'different', advance })).toBe(false);
  expect(advance).not.toHaveBeenCalled();
  expect(repairSourceRevision([one, two], { revision }, receipt)).toBe(true);
  expect(advance.mock.calls).toEqual([[revision]]);
  expect(localStorage.getItem(key)).toBe(raw);
});

it('retains the previous comments if quota or capacity prevents a merged save', () => {
  const notes = Array.from({ length: MAX_REVIEW_COMMENTS }, (_, i) => ({ ...one, id: i.toString().padStart(32, '0') }));
  expect(writeSourceChanges([], notes)).toHaveProperty('notes');
  expect(writeSourceChanges([], [three])).toHaveProperty('error');
  const before = readSourceRecord();
  expect(before.notes).toHaveLength(MAX_REVIEW_COMMENTS);
  const large = notes.map(item => ({ ...item, workspace: '/' + 'x'.repeat(4000), body: 'b'.repeat(4000) }));
  expect(writeSourceChanges([], large.map(row => ({ ...row, id: 'f' + row.id.slice(1) })))).toHaveProperty('error');
  const save = vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => { throw new Error('Quota'); });
  expect(writeSourceChanges(notes, [])).toMatchObject({ error: expect.stringMatching(/storage/) });
  expect(save).toHaveBeenCalledTimes(1);
  expect(readSourceRecord()).toEqual(before);
});
