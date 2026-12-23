import { describe, expect, it } from 'vitest';
import {
  addReviewComment, buildReviewAnchors, decodeReviewComments, editReviewComment,
  removeReviewComment, replyToComment, resolveReviewComments, reviewCommentLineLabel,
  reviewCommentQuoteDraft, validateStoredReviewComment, type ReviewAnchorLine,
} from '../lib/reviewComments';
import { indexReviewRanges, validReviewRange } from '../lib/reviewRanges';

const path = 'src/app.ts';
const scope = { workspacePath: '/project', sessionId: 'one', source: 'session' as const };
const diff = '@@ -3,4 +3,5 @@\n before\n-old\n-old2\n+new\n+  β\n+\n after\n';
const anchors = (text = diff) => buildReviewAnchors(path, null, text);
const range = indexReviewRanges(anchors());
function span(from: string, to: string): ReviewAnchorLine {
  const result = range(from, to);
  if (!result || result === 'limit') throw new Error('Missing range');
  return result;
}
const root = (anchor: ReviewAnchorLine, id = 'root') => {
  const result = addReviewComment([], { anchor, scope, body: 'Please explain' }, { id, now: 5 });
  if (!result.ok) throw new Error(result.message);
  return result.comment;
};

describe('Review comment ranges', () => {
  it('keeps line boundaries, whitespace, blank lines and direction-independent endpoints', () => {
    expect(span('new:7', 'new:4')).toEqual(span('new:4', 'new:7'));
    expect(span('new:7', 'new:4')).toMatchObject({
      key: 'new:4', endLine: 7, text: 'new\n  β\n\nafter',
    });
    expect(span('old:5', 'old:4')).toMatchObject({ key: 'old:4', endLine: 5, text: 'old\nold2' });
    expect(span('new:6', 'new:6')).not.toHaveProperty('endLine');
    expect(span('new:6', 'new:6').text).toBe('');
  });

  it('refuses other sides, intervening deletions, missing lines, duplicate keys and incomplete hunks', () => {
    expect(range('new:3', 'new:4')).toBeNull();
    expect(range('old:4', 'new:4')).toBeNull();
    expect(range('new:2', 'new:4')).toBeNull();
    expect(indexReviewRanges(anchors(diff.replace('3,5', '3,6')))('new:4', 'new:5')).toBeNull();
    expect(indexReviewRanges(anchors(diff + '@@ -1,0 +5 @@\n+other\n'))('new:4', 'new:7')).toBeNull();
    expect(indexReviewRanges(anchors(diff + '@@ -7 +8 @@\n after\n'))('new:7', 'new:8')).toBeNull();
    const missing = anchors().filter(row => row.key !== 'new:5');
    expect(indexReviewRanges(missing)('new:4', 'new:6')).toBeNull();
    const renamed = anchors().map(row => row.key === 'new:5' ? { ...row, oldPath: 'before.ts' } : row);
    expect(indexReviewRanges(renamed)('new:4', 'new:7')).toBeNull();
  });

  it('counts Unicode code points including LF, and never silently clips a range', () => {
    const from = (length: number) => indexReviewRanges(anchors(
      '@@ -1,0 +1,2 @@\n+' + '🧪'.repeat(length) + '\n+x\n',
    ))('new:1', 'new:2');
    expect(from(398)).toMatchObject({ endLine: 2, text: '🧪'.repeat(398) + '\nx' });
    expect(from(399)).toBe('limit');
    expect(from(998)).toBe('limit');
    expect(indexReviewRanges(anchors('@@ -1,0 +1,2 @@\n+' + ' '.repeat(402) + '\n+x\n'))(
      'new:1', 'new:2',
    )).toBe('limit');
    expect(validReviewRange(2, 402, '\n'.repeat(400))).toBe(true);
    expect(validReviewRange(2, 403, '\n'.repeat(401))).toBe(false);
    for (const invalid of [0, 1, 2, 3.1, Infinity, 100_000_001, '3', null, {}]) {
      expect(validReviewRange(2, invalid, 'a\nb')).toBe(false);
    }
  });

  it('keeps saved old-side targets and replies immutable and quotes only the selected lines', () => {
    const note = root(span('old:4', 'old:5'));
    expect(reviewCommentLineLabel(note)).toBe('src/app.ts:4–5 (old)');
    expect(reviewCommentQuoteDraft(note)).toMatchObject({
      text: 'old\nold2\nComment: Please explain', detail: 'src/app.ts:4–5 (old)',
    });
    const result = replyToComment([note], { targetId: note.id, body: 'Done' }, { id: 'reply', now: 10 });
    if (!result.ok) throw new Error(result.message);
    expect(result.reply).toMatchObject({ line: 4, endLine: 5, lineText: note.lineText });
    expect(reviewCommentQuoteDraft(result.reply, note)).toMatchObject({
      text: 'old\nold2\nReply to You: Please explain\nReply: Done', detail: 'src/app.ts:4–5 (old reply)',
    });
    const long = reviewCommentQuoteDraft({ ...result.reply, path: '🧪/'.repeat(100) + path }, note);
    expect(long?.detail).toMatch(/^….*app\.ts:4–5 \(old reply\)$/u);
    expect(Array.from(long?.detail ?? '')).toHaveLength(120);
    const edited = editReviewComment(result.comments, 'root', 'changed', 12);
    expect(edited.comments[0]).toMatchObject({ body: 'changed', lineText: note.lineText, endLine: 5 });
    expect(removeReviewComment(edited.comments, 'root')).toEqual([]);
    expect(decodeReviewComments(JSON.stringify(result.comments)).blocked).toBe(false);
    for (const reply of [{ ...result.reply, endLine: undefined }, { ...result.reply, lineText: 'old\nnew' }]) {
      expect(decodeReviewComments(JSON.stringify([note, reply])).blocked).toBe(true);
    }
  });

  it('accepts mixed old and new rows in either order and refuses lossy shapes', () => {
    const multi = root(span('new:4', 'new:7'));
    const legacy = root(span('old:5', 'old:5'), 'legacy');
    expect(legacy).not.toHaveProperty('endLine');
    for (const comments of [[multi, legacy], [legacy, multi]]) {
      const loaded = decodeReviewComments(JSON.stringify({ version: 2, comments }));
      expect(loaded.blocked).toBe(false);
      expect(loaded.comments).toHaveLength(2);
      expect(loaded.comments).toContainEqual(multi);
      expect(loaded.comments).toContainEqual(legacy);
    }
    for (const fields of [{ endLine: 4 }, { endLine: null }, { endLine: 5 },
      { lineText: 'x\ny\nz\n\r' }, { lineText: 'x\ny\nz\n\0' }, { lineText: 'a'.repeat(400) + '\n\n\n' }]) {
      const bad = { ...multi, ...fields };
      expect(validateStoredReviewComment(bad)).toBeNull();
      expect(decodeReviewComments(JSON.stringify([legacy, bad])).blocked).toBe(true);
    }
    expect(decodeReviewComments(JSON.stringify([multi, { ...legacy, future: true }])).blocked).toBe(true);
    expect(reviewCommentQuoteDraft({ ...multi, endLine: 5 })).toBeNull();
  });

  it('detects edits inside the span and detaches missing, shifted, truncated or unrelated targets', () => {
    const note = root(span('new:4', 'new:7'));
    const resolve = (text = diff, override = {}) => resolveReviewComments(
      [note], path, anchors(text), { ...scope, truncated: false, ...override },
    )[0];
    expect(resolve().status).toBe('current');
    expect(resolve(diff.replace('β', 'B')).status).toBe('changed');
    expect(resolve(diff.replace('3,5', '4,5')).status).toBe('detached');
    expect(resolve(diff.replace('3,5', '5,5')).status).toBe('detached');
    expect(resolve(diff, { source: 'branch' }).status).toBe('detached');
    expect(resolve(diff, { sessionId: 'two' }).status).toBe('detached');
    expect(resolve(diff, { truncated: true }).status).toBe('detached');
  });
});
