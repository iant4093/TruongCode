import { describe, expect, it, vi } from 'vitest';
import {
  decodeReviewComments, loadReviewComments, MAX_REVIEW_RECORD_CHARS, REVIEW_COMMENTS_LEGACY_STORAGE_KEY as LEGACY,
  REVIEW_COMMENTS_STORAGE_KEY as KEY, saveReviewComments, type ReviewComment, type ReviewCommentStorage,
} from '../lib/reviewComments';
import { writeReviewChanges } from '../lib/reviewCommentStorage';
import {
  recoverReviewComments, REVIEW_BACKUP_KEY as BACKUP, reviewRecovery, savedReviewBackup,
} from '../lib/reviewRecovery';

const unreadable = '{broken\r\n\t\0\ud800💡json';
const note: ReviewComment = {
  id: 'note', workspacePath: '/one', sessionId: 'first', source: 'session', path: 'one.ts', oldPath: null,
  side: 'new', line: 3, lineText: 'hello', hunkKey: '@@ -3 +3 @@', body: 'previous', author: 'You',
  createdAt: 2, updatedAt: 2, parentId: null, resolved: false, resolvedAt: null,
};
const other: ReviewComment = {
  ...note, id: 'other', workspacePath: '/two', sessionId: 'second', endLine: 4, lineText: 'a\nb',
};
const record = (rows: unknown[], version = 2) => JSON.stringify({ version, comments: rows });

function setup(raw: string | null = unreadable, legacy: string | null = null) {
  const values = new Map<string, string>();
  if (raw !== null) values.set(KEY, raw);
  if (legacy !== null) values.set(LEGACY, legacy);
  const target: ReviewCommentStorage = {
    getItem: key => values.get(key) ?? null,
    setItem: vi.fn((key, value) => { values.set(key, value); }),
  };
  const receipt = { observed: 'rc-first', advance: vi.fn() };
  const capture = () => {
    const source = reviewRecovery(target, { raw: target.getItem(KEY) }, receipt.observed);
    if (!source) throw new Error('Expected a recoverable record');
    return source;
  };
  return { target, values, receipt, capture };
}

describe('Review comment recovery', () => {
  it.each(['{broken json', ' ', '\r\n\t', unreadable])('requires confirmation for syntax errors including %j', raw => {
    const { values, target } = setup(raw);
    expect(decodeReviewComments(raw)).toMatchObject({ blocked: true, malformed: true });
    expect(writeReviewChanges([], [note], null, target)).toMatchObject({ ok: false, problem: 'unreadable' });
    expect(saveReviewComments([note], target)).toBe(false);
    expect(target.setItem).not.toHaveBeenCalled();
    expect(values.get(KEY)).toBe(raw);
  });

  it('keeps newer, oversized, partial and other valid JSON protected, including a newer fallback', () => {
    for (const raw of [record([note], 3), record([note, null]), 'false', '{}', 'null', '"not a record"',
      '\ufeff' + record([note], 3), record([{ ...note, future: true }]), 'x'.repeat(MAX_REVIEW_RECORD_CHARS + 1)]) {
      const { target } = setup(raw);
      expect(decodeReviewComments(raw).malformed).toBeUndefined();
      expect(writeReviewChanges([], [note], null, target)).toEqual({ ok: false, problem: 'damaged' });
      expect(reviewRecovery(target, { raw })).toBeNull();
      expect(target.setItem).not.toHaveBeenCalled();
      const second = setup(unreadable, raw);
      const blocked = reviewRecovery(second.target, { raw: unreadable });
      expect(blocked?.fallbackBlocked).toBe(true);
      expect(blocked?.unreadable).toEqual([{ key: KEY, raw: unreadable }]);
      expect(recoverReviewComments(blocked!, [], undefined, second.target)).toBe('conflict');
      expect(second.target.setItem).not.toHaveBeenCalled();
    }
    expect(decodeReviewComments('').blocked).toBe(false);
    expect(decodeReviewComments(null).blocked).toBe(false);
  });

  it('backs up exact code units before repairing an entire prior snapshot and permits explicit retry', () => {
    const { target, values, receipt, capture } = setup();
    const memory = [note, other];
    expect(recoverReviewComments(capture(), memory, receipt, target)).toBe('recovered');
    expect(vi.mocked(target.setItem).mock.calls.map(call => call[0])).toEqual([BACKUP, KEY]);
    const saved = savedReviewBackup(target)!;
    expect(JSON.parse(saved)).toEqual({ version: 1, records: [{ key: KEY, raw: unreadable }] });
    expect(saved).not.toContain('previous');
    expect(saved).not.toMatch(/[\r\n\0]/);
    const revision = JSON.parse(values.get(KEY)!).revision;
    expect(revision).toMatch(/^rc-/);
    expect(receipt.advance).toHaveBeenCalledWith(revision);
    expect(loadReviewComments(target)).toEqual(memory);
    const edited = { ...note, body: 'resubmitted' };
    expect(writeReviewChanges(memory, [edited, other], null, target,
      { observed: revision, advance: vi.fn() }).ok).toBe(true);
    // Equal creation timestamps retain merge order, with the changed row last.
    expect(loadReviewComments(target)).toEqual([other, edited]);
    expect(savedReviewBackup(target)).toBe(saved);
  });

  it('retains readable legacy entries and refuses to restore a different last-readable collection', () => {
    const legacy = record([note], 1);
    const { target, values, receipt, capture } = setup(unreadable, legacy);
    const source = capture();
    expect(recoverReviewComments(source, [other], receipt, target)).toBe('conflict');
    expect(target.setItem).not.toHaveBeenCalled();
    expect(recoverReviewComments(source, loadReviewComments(target), receipt, target)).toBe('recovered');
    expect(loadReviewComments(target)).toEqual([note]);
    expect(values.get(LEGACY)).toBe(legacy);
    expect(JSON.parse(values.get(BACKUP)!).records).toEqual([{ key: KEY, raw: unreadable }]);
  });

  it('keeps both malformed generations and appends later damage without deleting an earlier backup', () => {
    const { target, values, receipt, capture } = setup(null, 'broken-v1');
    expect(recoverReviewComments(capture(), [], receipt, target)).toBe('recovered');
    values.set(KEY, 'broken-v2');
    values.set(LEGACY, 'second-v1');
    expect(recoverReviewComments(capture(), [], receipt, target)).toBe('recovered');
    expect(JSON.parse(savedReviewBackup(target)!).records).toEqual([
      { key: LEGACY, raw: 'broken-v1' }, { key: KEY, raw: 'broken-v2' }, { key: LEGACY, raw: 'second-v1' },
    ]);
  });

  it.each([KEY, LEGACY, 'receipt'])('checks both generations and receipt on confirmation for %s', field => {
    const { target, values, receipt, capture } = setup();
    const source = capture();
    if (field === 'receipt') receipt.observed = 'rc-changed';
    else values.set(field, record([other]));
    const before = new Map(values);
    expect(recoverReviewComments(source, [], receipt, target)).toBe('conflict');
    expect(values).toEqual(before);
    expect(target.setItem).not.toHaveBeenCalled();
    expect(receipt.advance).not.toHaveBeenCalled();
  });

  it('checks sources again after backup and refuses a second confirmation after success', () => {
    const { target, values, receipt, capture } = setup();
    const source = capture();
    vi.mocked(target.setItem).mockImplementationOnce((key, value) => {
      values.set(key, value);
      values.set(KEY, record([note]));
    });
    expect(recoverReviewComments(source, [], receipt, target)).toBe('conflict');
    expect(values.get(KEY)).toBe(record([note]));
    expect(receipt.advance).not.toHaveBeenCalled();
    values.set(KEY, unreadable);
    expect(recoverReviewComments(source, [], receipt, target)).toBe('recovered');
    expect(recoverReviewComments(source, [], receipt, target)).toBe('conflict');
    expect(receipt.advance).toHaveBeenCalledTimes(1);
    expect(JSON.parse(values.get(BACKUP)!).records).toHaveLength(1);
  });

  it('requires exact backup readback and can retry after a denied or full write', () => {
    for (const failed of [BACKUP, KEY, 'readback']) {
      const { target, values, receipt, capture } = setup();
      const source = capture();
      const set = vi.mocked(target.setItem).getMockImplementation()!;
      vi.mocked(target.setItem).mockImplementation((key, value) => {
        if (failed === key) throw new Error('quota');
        if (failed !== 'readback') set(key, value);
      });
      expect(recoverReviewComments(source, [], receipt, target)).toBe('backup');
      expect(receipt.advance).not.toHaveBeenCalled();
      expect(values.get(KEY)).toBe(unreadable);
      vi.mocked(target.setItem).mockImplementation(set);
      expect(recoverReviewComments(source, [], receipt, target)).toBe('recovered');
      expect(JSON.parse(values.get(BACKUP)!).records).toEqual([{ key: KEY, raw: unreadable }]);
    }
  });

  it('will not replace or copy unknown, damaged, oversized or unrelated backup formats', () => {
    const { target, values, receipt, capture } = setup();
    for (const raw of ['{bad', 'null', 'x'.repeat(MAX_REVIEW_RECORD_CHARS + 1),
      JSON.stringify({ version: 2, records: [{ key: KEY, raw: unreadable }] }),
      JSON.stringify({ version: 1, records: [{ key: KEY, raw: record([note]) }] }),
      JSON.stringify({ version: 1, records: [{ key: 'other', raw: unreadable }] }),
      JSON.stringify({ version: 1, records: [{ key: KEY, raw: unreadable, extra: true }] })]) {
      values.set(BACKUP, raw);
      expect(savedReviewBackup(target)).toBeNull();
      expect(recoverReviewComments(capture(), [], receipt, target)).toBe('backup');
      expect(values.get(BACKUP)).toBe(raw);
      expect(values.get(KEY)).toBe(unreadable);
    }
    expect(target.setItem).not.toHaveBeenCalled();
  });
});
