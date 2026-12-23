import { expect, it, vi } from 'vitest';
import {
  loadReviewComments, MAX_REVIEW_COMMENTS, MAX_REVIEW_RECORD_CHARS, REVIEW_COMMENTS_STORAGE_KEY as KEY,
  REVIEW_COMMENTS_LEGACY_STORAGE_KEY as LEGACY, type ReviewComment, type ReviewCommentStorage,
} from '../lib/reviewComments';
import { repairReviewRevision, writeReviewChanges } from '../lib/reviewCommentStorage';

const root: ReviewComment = {
  id: 'root', workspacePath: '/work/project', sessionId: 'one', source: 'session', path: 'main.rs', oldPath: null,
  side: 'new', line: 7, lineText: 'let x = 1;', hunkKey: '@@ -7 +7 @@', body: 'Check x', author: 'You',
  createdAt: 1, updatedAt: 1, resolved: false, resolvedAt: null, parentId: null,
};
const reply = { ...root, parentId: 'root', id: 'reply', createdAt: 2, updatedAt: 2, body: 'Checking' };
const other = { ...root, id: 'other', workspacePath: '/work/other', sessionId: 'two', createdAt: 3, updatedAt: 3 };
const edit = { ...root, body: 'Changed here' };
const remote = { ...root, body: 'Changed in another window' };
const record = (comments: unknown[], revision?: string) => JSON.stringify({ version: 2, comments, revision });
function storage(rows: ReviewComment[] = [], revision?: string) {
  const values = new Map([[KEY, record(rows, revision)]]);
  const target: ReviewCommentStorage = {
    getItem: key => values.get(key) ?? null,
    setItem: vi.fn((key, value) => { values.set(key, value); }),
    removeItem: vi.fn(key => { values.delete(key); }),
  };
  return { values, target, rows: () => loadReviewComments(target) };
}

it('applies only the intended thread and retains unrelated projects and remote removals', () => {
  const removed = { ...root, id: 'removed' };
  const { target, rows } = storage([root, other]);
  expect(writeReviewChanges([root, removed], [edit, removed], null, target).ok).toBe(true);
  expect(rows()).toEqual([edit, other]);
  expect(writeReviewChanges([edit], [edit, reply], null, target).ok).toBe(true);
  expect(rows()).toEqual([edit, reply, other]);
  expect(writeReviewChanges([edit, reply], [], null, target).ok).toBe(true);
  expect(rows()).toEqual([other]);
});

it.each([
  ['edited at the same timestamp', [remote]], ['another owner', [{ ...root, workspacePath: '/copy' }]],
  ['same path, another session', [{ ...root, sessionId: 'new' }]], ['removed', []],
  ['line moved', [{ ...root, line: 99 }]], ['new reply', [root, reply]], ['resolved', [{ ...root, resolved: true }]],
] as const)('refuses edited, deleted and replied-to versions of a stale thread (%s)', (_, current) => {
  const { target } = storage([...current]);
  for (const desired of [[edit], [], [root, reply]]) {
    expect(writeReviewChanges([root], desired, null, target)).toEqual({ ok: false, problem: 'conflict' });
  }
  expect(target.setItem).not.toHaveBeenCalled();
});

it('guards the displayed editor and does not revive a removed reply or reuse its id', () => {
  const { target } = storage([remote]);
  expect(writeReviewChanges([root], [root, other], 'root', target).ok).toBe(false);
  expect(writeReviewChanges([remote, reply], [remote, { ...reply, body: 'late' }], null, target).ok).toBe(false);
  expect(writeReviewChanges([], [root], null, target).ok).toBe(false);
  expect(target.setItem).not.toHaveBeenCalled();
});

it('refuses new rows at capacity instead of deleting an unrelated comment', () => {
  const { target, rows } = storage(Array.from({ length: MAX_REVIEW_COMMENTS }, (_, i) => ({ ...other, id: 'c' + i })));
  expect(writeReviewChanges([], [root], null, target)).toEqual({ ok: false, problem: 'full' });
  expect(rows()).toHaveLength(MAX_REVIEW_COMMENTS);
  expect(target.setItem).not.toHaveBeenCalled();
});

it('protects unsupported, partial, ambiguous and oversized records while leaving valid rows readable', () => {
  const { target, values, rows } = storage();
  for (const raw of [
    record([other, { body: 'invalid' }]), record([other, other]), record([other, reply]),
    record([{ ...other, extraField: 'newer' }]), record([other], 'not-a-revision'),
    JSON.stringify({ version: 3, comments: [other] }), ' '.repeat(MAX_REVIEW_RECORD_CHARS + 1),
  ]) {
    values.set(KEY, raw);
    expect(writeReviewChanges([], [root], null, target)).toEqual({ ok: false, problem: 'damaged' });
    expect(values.get(KEY)).toBe(raw);
  }
  values.set(KEY, record([other, null]));
  expect(rows()).toEqual([other]);
  expect(target.setItem).not.toHaveBeenCalled();
});

it('preserves pending changes after quota failure and retries only on another explicit save', () => {
  const { target, values, rows } = storage([root]);
  vi.mocked(target.setItem).mockImplementationOnce(() => { throw new Error('quota'); });
  const failed = writeReviewChanges([root], [edit], null, target);
  expect(failed).toEqual({ ok: true, comments: [edit], durable: [root] });
  expect(rows()).toEqual([root]);
  values.set(KEY, record([root, other]));
  expect(writeReviewChanges([root], [edit, reply], null, target).ok).toBe(true);
  expect(rows()).toEqual([edit, reply, other]);
});

it('refuses a late legacy write before migration and checks the actual stored value after a write', () => {
  const { target, values } = storage();
  values.delete(KEY);
  values.set(LEGACY, record([other]));
  const read = target.getItem;
  let count = 0;
  target.getItem = key => {
    if (key === LEGACY && ++count === 2) values.set(LEGACY, record([root, other]));
    return read(key);
  };
  expect(writeReviewChanges([], [root], null, target)).toEqual({ ok: false, problem: 'conflict' });
  expect(target.setItem).not.toHaveBeenCalled();
  expect(target.removeItem).not.toHaveBeenCalled();
  values.delete(LEGACY);
  vi.mocked(target.setItem).mockImplementationOnce(() => { values.set(KEY, record([other])); });
  const advance = vi.fn();
  expect(writeReviewChanges([], [root], null, target, { observed: undefined, advance }))
    .toEqual({ ok: false, problem: 'conflict' });
  expect(advance).not.toHaveBeenCalled();
});

it.each([['lost', undefined, 'rc-old'], ['replica', 'rc-new', 'rc-old'], ['legacy client', 'rc-new', undefined]])(
  'repairs a mismatched receipt only for the reviewed records and never replays the edit (%s)',
  (_, observed, revision) => {
    const { target, rows } = storage([root], revision);
    const advance = vi.fn();
    const receipt = { observed, advance };
    const mismatch = { observed, revision };
    expect(writeReviewChanges([root], [edit], null, target, receipt)).toEqual({ ok: false, problem: 'receipt', mismatch });
    expect(repairReviewRevision([edit], mismatch, receipt, target)).toBe(false);
    expect(repairReviewRevision([root], mismatch, { ...receipt, observed: 'rc-another' }, target)).toBe(false);
    expect(advance).not.toHaveBeenCalled();
    expect(repairReviewRevision([root], mismatch, receipt, target)).toBe(true);
    expect(advance).toHaveBeenCalledExactlyOnceWith(revision);
    expect(target.setItem).not.toHaveBeenCalled();
    expect(rows()).toEqual([root]);
    expect(writeReviewChanges([root], [edit], null, target, { observed: revision, advance }).ok).toBe(true);
    expect(rows()).toEqual([edit]);
    const saved = JSON.parse(target.getItem(KEY)!);
    expect(saved.revision).toMatch(/^rc-[a-z0-9-]+$/i);
    expect(advance).toHaveBeenLastCalledWith(saved.revision);
  });

it('retains mixed single and range comments and refuses stale edits to a changed span', () => {
  const span = { ...root, endLine: 8, lineText: 'one\ntwo' };
  const widened = { ...span, endLine: 9, lineText: 'one\ntwo\nthree' };
  const { values, target, rows } = storage([span, other]);
  expect(writeReviewChanges([other], [{ ...other, body: 'other edit' }], null, target).ok).toBe(true);
  expect(rows()[0]).toEqual(span);
  values.set(KEY, record([widened, other]));
  for (const local of [root, span]) {
    expect(writeReviewChanges([local], [{ ...local, body: 'stale' }], null, target).ok).toBe(false);
    expect(values.get(KEY)).toBe(record([widened, other]));
  }
  expect(writeReviewChanges([widened], [{ ...widened, body: 'checked' }], null, target).ok).toBe(true);
  expect(rows()[0]).toEqual({ ...widened, body: 'checked' });
});
