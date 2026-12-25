import { expect, it, vi } from 'vitest';
import {
  addMessageQuote, changeQuoteComment, composePromptWithQuotes, type MessageQuote,
} from '../lib/messageQuotes';
import {
  bindReviewQuote, locateReviewQuote, reviewQuoteOrigin, reviewQuoteTarget, type ReviewCommentTarget,
} from '../lib/reviewCommentReveal';
import { watchReviewFiles, type ReviewRead } from '../lib/reviewCommentQuotes';
import { reviewCommentQuoteDraft, type ReviewComment } from '../lib/reviewComments';
import {
  checkSourceQuotes, keepSourceQuote, needsSourceReview, sourceQuoteReview, type SourceQuoteChecks,
} from '../lib/sourceCommentQuotes';

const root: ReviewComment = {
  workspacePath: '/project', sessionId: 'where-written', source: 'session',
  path: 'src/a.ts', oldPath: null, id: 'root', author: 'You', body: 'First note',
  line: 12, side: 'new', lineText: 'call(a);', hunkKey: 'header', createdAt: 1, updatedAt: 1,
  resolved: false, resolvedAt: null, parentId: null,
};
const reply = { ...root, body: 'Reply', parentId: 'root', id: 'reply', createdAt: 2, updatedAt: 2 };
const owner = { workspace: '/project', sessionId: 'active', createdAt: 8 };
const board = { workspacePath: owner.workspace, activeSessionId: owner.sessionId, activeSession: { created_at: 8 } };

function stage(replyTo = false, linked = true) {
  const comment = replyTo ? reply : root;
  const parent = replyTo ? root : null;
  const draft = reviewCommentQuoteDraft(comment, parent)!;
  const target: ReviewCommentTarget = {
    scope: {}, source: 'session', base: null, branch: 'main', comparison: null,
    snapshot: 'snapshot-private', snapshotTime: 10, whitespace: false, status: 'added',
    path: root.path, oldPath: null, comment, root: parent,
  };
  if (linked) locateReviewQuote(draft, target);
  bindReviewQuote(draft, owner, comment, parent);
  const { quotes } = addMessageQuote([], draft, { id: 'one' });
  const sourceChecks: SourceQuoteChecks = new Map();
  return checkSourceQuotes({ board, quotes, sourceChecks, sourceComments: [] });
}

it('ties only a genuine Review quote to its original owner and copied portions of the thread', () => {
  const original = stage();
  const first = original.quotes[0];
  expect(reviewQuoteOrigin(first)?.owner.sessionId).toBe('active');
  expect(reviewQuoteTarget(first)?.comment.sessionId).toBe('where-written');
  const copy = JSON.parse(JSON.stringify(original.quotes)) as MessageQuote[];
  expect(reviewQuoteOrigin(copy[0])).toBeUndefined();
  expect(composePromptWithQuotes('Prompt', copy)).toBe(composePromptWithQuotes('Prompt', original.quotes));
  expect(JSON.stringify(original.quotes)).not.toMatch(/snapshot-private|where-written|project|active/);
  const unrelated = { ...root, id: 'another' };
  const rows = [unrelated, root, { ...reply, body: 'New reply text' }];
  expect(checkSourceQuotes(original, { reviewRows: rows, savedReview: () => rows })).toBe(original);
  expect(checkSourceQuotes({ ...original, quotes: [] }).sourceChecks.size).toBe(0);
});

it.each([{ workspacePath: '/elsewhere' }, { activeSessionId: 'other' }, { activeSession: { created_at: 9 } }])(
  'refuses to grant a kept Review excerpt to a different owner %o', change => {
    const initial = stage();
    const replaced = checkSourceQuotes({ ...initial, board: { ...initial.board, ...change } });
    expect(needsSourceReview(replaced)).toBe(true);
    expect(sourceQuoteReview(replaced.sourceChecks, replaced.quotes[0])?.canKeep).toBe(false);
    expect(keepSourceQuote(replaced, replaced.quotes[0])).toBe(replaced);
  },
);

it.each([
  { which: 0, property: { body: 'Changed parent' } }, { which: 1, property: { body: 'Changed reply' } },
  { which: 0, property: { endLine: 18 } }, { which: 1, property: { side: 'old' as const } },
  { which: 0, property: { lineText: 'changed(a);' } }, { which: 0, property: { updatedAt: 11 } },
  { which: 0, property: { workspacePath: '/different' } },
])('binds Keep to the exact Review quote, saved row and parent revision %o', ({ which, property }) => {
  const initial = stage(true);
  const rows = [root, reply].map((row, i) => i === which ? { ...row, ...property } : row);
  const changed = checkSourceQuotes(initial, { reviewRows: rows, savedReview: () => rows });
  const quote = changed.quotes[0];
  expect(needsSourceReview(changed)).toBe(true);
  expect(keepSourceQuote(changed, { ...quote })).toBe(changed);
  const kept = keepSourceQuote(changed, quote);
  expect(needsSourceReview(kept)).toBe(false);
  expect(checkSourceQuotes(kept, { savedReview: () => rows })).toBe(kept);
  const altered = [{ ...root, updatedAt: 431 }, reply];
  const later = checkSourceQuotes(kept, { savedReview: () => altered });
  expect(needsSourceReview(later)).toBe(true);
  expect(checkSourceQuotes(later, { savedReview: () => rows }).sourceChecks).not.toBe(kept.sourceChecks);
  expect(needsSourceReview(checkSourceQuotes(kept, { retry: true }))).toBe(true);
  const edited = changeQuoteComment(kept.quotes, quote, { type: 'open' });
  expect(needsSourceReview(checkSourceQuotes({ ...kept, quotes: edited }))).toBe(true);
  expect(reviewQuoteOrigin(edited[0])).toBe(reviewQuoteOrigin(quote));
  const restored = checkSourceQuotes(later, { reviewRows: [root, reply], savedReview: () => [root, reply] });
  expect(needsSourceReview(restored)).toBe(false);
  expect(later.quotes).toBe(initial.quotes);
});

it('blocks detached rows and checks both the displayed and saved record once per attempt', () => {
  const initial = stage();
  const stale = stage(true, false);
  expect(needsSourceReview(stale)).toBe(true);
  expect(reviewQuoteTarget(stale.quotes[0])).toBeUndefined();
  const savedReview = vi.fn(() => [root, reply]);
  const changed = checkSourceQuotes({ ...initial, quotes: [...initial.quotes, ...stale.quotes] }, {
    reviewRows: [{ ...root, body: 'Local-only change' }, reply], savedReview,
  });
  expect(savedReview).toHaveBeenCalledOnce();
  expect(sourceQuoteReview(changed.sourceChecks, initial.quotes[0])?.message).toContain('could not be verified');
  const unreadable = checkSourceQuotes(initial, { savedReview: () => null });
  expect(needsSourceReview(unreadable)).toBe(true);
  const kept = keepSourceQuote(unreadable, unreadable.quotes[0]);
  expect(needsSourceReview(checkSourceQuotes(kept, { savedReview: () => null, externalReviewChange: true }))).toBe(true);
});

it('requires an exact new Review read after a matching watcher event, including delayed replies', () => {
  const initial = stage();
  const quote = initial.quotes[0];
  const read = { owner };
  const changed = checkSourceQuotes(initial, { fileChanged: path => path === root.path });
  expect(needsSourceReview(changed)).toBe(true);
  expect(checkSourceQuotes(initial, { fileChanged: () => false })).toBe(initial);
  const pending = checkSourceQuotes(changed, { reviewRead: { read, result: 'loading' } });
  expect(sourceQuoteReview(pending.sourceChecks, quote)?.canKeep).toBe(false);
  expect(keepSourceQuote(pending, quote)).toBe(pending);
  const stale = checkSourceQuotes(pending, { fileChanged: () => true });
  const valid = vi.fn(() => true);
  expect(checkSourceQuotes(stale, { reviewRead: { read, result: valid } })).toBe(stale);
  expect(valid).not.toHaveBeenCalled();
  const consent = keepSourceQuote(stale, quote);
  expect(needsSourceReview(consent)).toBe(false);
  expect(needsSourceReview(checkSourceQuotes(consent, { fileChanged: () => true }))).toBe(true);
  const fresh = { owner };
  const refreshing = checkSourceQuotes(consent, { reviewRead: { read: fresh, result: 'loading' } });
  expect(checkSourceQuotes(refreshing, { reviewRead: { read, result: valid } })).toBe(refreshing);
  const verified = checkSourceQuotes(refreshing, { reviewRead: { read: fresh, result: valid } });
  expect(valid).toHaveBeenCalledExactlyOnceWith(reviewQuoteTarget(quote));
  expect(sourceQuoteReview(verified.sourceChecks, quote)).toBeNull();
  expect(verified.quotes).toBe(initial.quotes);
});

it('does not let unrelated or old comparisons affect a quotation, or a failed matching read approve it', () => {
  const original = stage(true);
  const read = { owner };
  const start = (identity: ReviewRead) => checkSourceQuotes(original, {
    reviewRead: { read: identity, result: 'loading' },
  });
  expect(start({ owner: { ...owner, workspace: '/other' } })).toBe(original);
  expect(start({ owner: { ...owner, sessionId: 'other' } })).toBe(original);
  expect(start({ owner: { ...owner, createdAt: 9 } })).toBe(original);
  expect(start({ owner, file: 'src/b.ts' })).toBe(original);
  const current = start(read);
  const declined = checkSourceQuotes(current, { reviewRead: { read, result: 'unavailable' } });
  expect(sourceQuoteReview(declined.sourceChecks, declined.quotes[0])?.message).toContain('could not verify');
  const moved = checkSourceQuotes(current, { reviewRead: { read, result: () => false } });
  expect(sourceQuoteReview(moved.sourceChecks, moved.quotes[0])?.message).toContain('comparison changed');
  const edited = checkSourceQuotes(moved, { reviewRows: [root, { ...reply, body: 'New' }] });
  const undone = checkSourceQuotes(edited, { reviewRows: [root, reply] });
  expect(needsSourceReview(undone)).toBe(true);
});

it('tracks only a bounded set of paths before staging and includes rename sources and parent folders', () => {
  const watch = watchReviewFiles('/project');
  for (let index = 0; index < 500; index++) {
    watch.record({ paths: [{ path: 'elsewhere', kind: 'changed' }], truncated: false });
  }
  expect(watch.changed(root.path, null)).toBe(false);
  watch.record({ paths: [{ path: 'renamed', from: 'old', kind: 'renamed' }], truncated: false });
  expect(watch.changed(root.path, 'old/file.ts')).toBe(true);
  expect(watch.changed(root.path, null)).toBe(false);
  watch.record({ paths: [{ path: 'src', kind: 'removed' }], truncated: false });
  expect(watch.changed(root.path, null)).toBe(true);
  watch.record({ paths: [], truncated: true });
  expect(watch.changed('any/path.ts', null)).toBe(true);
  const many = watchReviewFiles('/project');
  many.record({ paths: Array.from({ length: 257 }, (_, i) => ({ path: 'path' + i, kind: 'changed' })), truncated: false });
  expect(many.changed('unseen.ts', null)).toBe(true);
});
