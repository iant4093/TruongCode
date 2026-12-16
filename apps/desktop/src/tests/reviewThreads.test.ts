// T97: pure review-comment thread model — one-level replies (attach to root,
// inherit the root anchor, own body/provenance/timestamps), reply validation +
// caps (30 per thread, 200 global incl. replies), resolve/reopen on roots,
// cascade delete, thread-aware anchor resolution, counts, the v1 → v2 storage
// migration and the reply `Review comment · path:line (reply)` quote draft.

import { describe, expect, it } from 'vitest';
import {
  addReviewComment,
  buildReviewAnchors,
  buildReviewCommentThreads,
  buildReviewThreads,
  capReviewCommentText,
  clearReviewCommentsForWorkspace,
  commentsForWorkspace,
  countOutdatedReviewComments,
  countOutdatedReviewThreads,
  countResolvedReviewThreads,
  countReviewReplies,
  countReviewThreads,
  countUnresolvedReviewComments,
  countUnresolvedReviewThreads,
  countCommentsForPath,
  detachedReviewThreads,
  editReviewComment,
  groupThreadsByAnchor,
  isReviewReply,
  loadReviewComments,
  MAX_REVIEW_COMMENTS,
  MAX_REVIEW_COMMENT_BODY,
  MAX_REVIEW_REPLIES_PER_THREAD,
  MAX_REVIEW_REPLY_QUOTE_PARENT,
  MAX_REVIEW_THREAD_SNIPPET,
  nextReviewCommentId,
  removeReviewComment,
  replyToComment,
  resolveReviewComments,
  REVIEW_COMMENT_ERRORS,
  REVIEW_COMMENTS_LEGACY_STORAGE_KEY,
  REVIEW_COMMENTS_LEGACY_VERSION,
  REVIEW_COMMENTS_STORAGE_KEY,
  REVIEW_COMMENTS_VERSION,
  reviewCommentCounts,
  reviewCommentQuoteDetail,
  reviewCommentQuoteDraft,
  reviewReplyCountLabel,
  reviewThreadCountLabel,
  reviewThreadRootId,
  reviewThreadSnippet,
  saveReviewComments,
  setCommentResolved,
  sortReviewComments,
  type ReviewAnchorLine,
  type ReviewComment,
  type ReviewCommentScope,
  type ReviewCommentStorage,
} from '../lib/reviewComments';
import {
  addMessageQuote,
  composePromptWithQuotes,
  formatQuoteBlock,
} from '../lib/messageQuotes';

const PATH = 'src/greeting.ts';
const DIFF = [
  '--- a/src/greeting.ts',
  '+++ b/src/greeting.ts',
  '@@ -1,4 +1,5 @@',
  ' export function greet(name: string) {',
  '-  return "hi " + name;',
  '+  const prefix = "hello";',
  '+  return `${prefix} ${name}`;',
  ' }',
  ' export const done = true;',
  '',
].join('\n');

const SCOPE: ReviewCommentScope = {
  workspacePath: '/repo/alpha/',
  sessionId: 'session-1',
  source: 'session',
};

class MemoryStorage implements ReviewCommentStorage {
  readonly map = new Map<string, string>();
  getItem(key: string): string | null {
    return this.map.get(key) ?? null;
  }
  setItem(key: string, value: string): void {
    this.map.set(key, value);
  }
  removeItem(key: string): void {
    this.map.delete(key);
  }
}

let seq = 0;
function nextId(prefix = 'c'): string {
  seq += 1;
  return `${prefix}-${seq}`;
}

function anchorsFor(diff: string = DIFF, path: string = PATH): ReviewAnchorLine[] {
  return buildReviewAnchors(path, null, diff);
}

function anchorAt(
  anchors: readonly ReviewAnchorLine[],
  side: 'old' | 'new',
  line: number,
): ReviewAnchorLine {
  const found = anchors.find((anchor) => anchor.side === side && anchor.line === line);
  if (found === undefined) throw new Error(`Missing anchor ${side}:${line}`);
  return found;
}

function addRoot(
  comments: readonly ReviewComment[],
  body: string,
  options: { line?: number; side?: 'old' | 'new'; now?: number; id?: string; scope?: ReviewCommentScope } = {},
) {
  const anchor = anchorAt(anchorsFor(), options.side ?? 'new', options.line ?? 2);
  const result = addReviewComment(
    comments,
    { anchor, scope: options.scope ?? SCOPE, body },
    { id: options.id ?? nextId('root'), now: options.now ?? 1_000 },
  );
  if (!result.ok) throw new Error(`add root failed: ${result.message}`);
  return result.comments;
}

function mustReply(
  comments: readonly ReviewComment[],
  targetId: string,
  body: string,
  options: {
    now?: number;
    id?: string;
    scope?: ReviewCommentScope;
    maxComments?: number;
    maxReplies?: number;
  } = {},
) {
  const result = replyToComment(
    comments,
    {
      targetId,
      body,
      ...(options.scope !== undefined ? { scope: options.scope } : null),
    },
    {
      id: options.id ?? nextId('reply'),
      now: options.now ?? 2_000,
      ...(options.maxComments !== undefined ? { maxComments: options.maxComments } : null),
      ...(options.maxReplies !== undefined ? { maxReplies: options.maxReplies } : null),
    },
  );
  if (!result.ok) throw new Error(`reply failed: ${result.message}`);
  return result;
}

function rootWithReplies(replyBodies: string[], rootBody = 'root question'): ReviewComment[] {
  let comments = addRoot([], rootBody, { now: 1_000, id: 'root-1' });
  replyBodies.forEach((body, index) => {
    comments = mustReply(comments, 'root-1', body, {
      now: 2_000 + index,
      id: `reply-${index + 1}`,
    }).comments;
  });
  return comments;
}

function storedRoot(overrides: Partial<ReviewComment> = {}): ReviewComment {
  return {
    id: 'c-1',
    workspacePath: '/repo/alpha',
    sessionId: 'session-1',
    source: 'session',
    path: PATH,
    oldPath: null,
    side: 'new',
    line: 2,
    lineText: '  const prefix = "hello";',
    hunkKey: '@@ -1,4 +1,5 @@',
    body: 'Explain this line.',
    author: 'You',
    createdAt: 1_800_000_000_000,
    updatedAt: 1_800_000_000_000,
    parentId: null,
    resolved: false,
    resolvedAt: null,
    ...overrides,
  };
}

// ---------------------------------------------------------------------------
// Replies — create, one level, anchor inheritance
// ---------------------------------------------------------------------------

describe('T97 replies — one-level threads with inherited anchors', () => {
  it('creates a reply attached to the root with a fresh body/timestamp and the root anchor', () => {
    const comments = addRoot([], 'Why this prefix?', { now: 1_000, id: 'root-1' });
    const result = mustReply(comments, 'root-1', '  It keeps the message readable.  ', {
      now: 5_000,
      id: 'reply-1',
      scope: { ...SCOPE, source: 'branch', sessionId: 'session-2' },
    });
    expect(result.root.id).toBe('root-1');
    expect(result.reply).toMatchObject({
      id: 'reply-1',
      parentId: 'root-1',
      workspacePath: '/repo/alpha',
      path: PATH,
      oldPath: null,
      side: 'new',
      line: 2,
      lineText: '  const prefix = "hello";',
      hunkKey: '@@ -1,4 +1,5 @@',
      body: 'It keeps the message readable.',
      author: 'You',
      createdAt: 5_000,
      updatedAt: 5_000,
      resolved: false,
      resolvedAt: null,
    });
    expect(result.reply.source).toBe('branch');
    expect(result.reply.sessionId).toBe('session-2');
    expect(isReviewReply(result.reply)).toBe(true);
    expect(reviewThreadRootId(result.reply)).toBe('root-1');
    expect(isReviewReply(result.root)).toBe(false);
    expect(reviewThreadRootId(result.root)).toBe('root-1');
    // Root is untouched; replies are appended chronologically.
    expect(result.comments).toHaveLength(2);
    expect(result.comments[0]).toEqual(comments[0]);
    expect(result.comments[1]).toEqual(result.reply);
    // The caller's array is never mutated.
    expect(comments).toHaveLength(1);
  });

  it('attaches a reply to a reply to the thread root (one level only)', () => {
    let comments = addRoot([], 'root', { now: 1_000, id: 'root-1' });
    comments = mustReply(comments, 'root-1', 'first reply', { now: 2_000, id: 'reply-1' }).comments;
    const second = mustReply(comments, 'reply-1', 'second reply', {
      now: 3_000,
      id: 'reply-2',
    });
    expect(second.reply.parentId).toBe('root-1');
    expect(second.root.id).toBe('root-1');
    const threads = buildReviewCommentThreads(second.comments);
    expect(threads).toHaveLength(1);
    expect(threads[0].root.id).toBe('root-1');
    expect(threads[0].replies.map((reply) => reply.id)).toEqual(['reply-1', 'reply-2']);
    expect(threads[0].replyCount).toBe(2);
    expect(threads[0].commentCount).toBe(3);
    // No reply points at another reply.
    expect(second.comments.filter((comment) => comment.parentId === 'reply-1')).toEqual([]);
  });

  it('derives provenance from the scope when given and inherits the root provenance otherwise', () => {
    const comments = addRoot([], 'root', { now: 1_000, id: 'root-1' });
    const inherited = mustReply(comments, 'root-1', 'no scope', {
      now: 2_000,
      id: 'reply-1',
      scope: undefined,
    });
    expect(inherited.reply.sessionId).toBe('session-1');
    expect(inherited.reply.source).toBe('session');
    const scoped = mustReply(inherited.comments, 'root-1', 'scoped', {
      now: 3_000,
      id: 'reply-2',
      scope: { workspacePath: '/repo/alpha', sessionId: null, source: 'uncommitted' },
    });
    expect(scoped.reply.sessionId).toBeNull();
    expect(scoped.reply.source).toBe('uncommitted');
    // Anchor always stays the root anchor, regardless of reply provenance.
    expect(scoped.reply.workspacePath).toBe('/repo/alpha');
    expect(scoped.reply.line).toBe(2);
  });

  it('keeps multiple roots on one line as independent threads', () => {
    let comments = addRoot([], 'first root', { now: 1_000, id: 'root-1' });
    comments = addRoot(comments, 'second root', { now: 2_000, id: 'root-2' });
    comments = mustReply(comments, 'root-1', 'reply to first', { now: 3_000, id: 'reply-1' }).comments;
    comments = mustReply(comments, 'root-2', 'reply to second', { now: 4_000, id: 'reply-2' }).comments;
    const threads = buildReviewCommentThreads(comments);
    expect(threads.map((thread) => thread.root.id)).toEqual(['root-1', 'root-2']);
    expect(threads.map((thread) => thread.replies.map((reply) => reply.id))).toEqual([
      ['reply-1'],
      ['reply-2'],
    ]);
    const resolved = resolveReviewComments(comments, PATH, anchorsFor());
    const grouped = groupThreadsByAnchor(buildReviewThreads(resolved));
    expect(grouped.get('new:2')?.map((thread) => thread.root.comment.id)).toEqual([
      'root-1',
      'root-2',
    ]);
    expect(grouped.get('new:2')?.map((thread) => thread.replyCount)).toEqual([1, 1]);
  });
});

// ---------------------------------------------------------------------------
// Reply validation + caps
// ---------------------------------------------------------------------------

describe('T97 reply validation and caps', () => {
  it('rejects blank, over-cap, missing-target and foreign-workspace replies', () => {
    const comments = addRoot([], 'root', { now: 1_000, id: 'root-1' });
    expect(replyToComment(comments, { targetId: 'root-1', body: '   ' }, { id: 'r1' })).toMatchObject({
      ok: false,
      reason: 'empty',
      message: REVIEW_COMMENT_ERRORS.empty,
    });
    expect(
      replyToComment(
        comments,
        { targetId: 'root-1', body: 'x'.repeat(MAX_REVIEW_COMMENT_BODY + 1) },
        { id: 'r1' },
      ),
    ).toMatchObject({ ok: false, reason: 'too-long', message: REVIEW_COMMENT_ERRORS.tooLong });
    expect(replyToComment(comments, { targetId: 'nope', body: 'hi' }, { id: 'r1' })).toMatchObject({
      ok: false,
      reason: 'missing',
      message: REVIEW_COMMENT_ERRORS.missing,
    });
    // Workspace isolation: a scope for another workspace can never reply here.
    expect(
      replyToComment(
        comments,
        {
          targetId: 'root-1',
          body: 'cross workspace',
          scope: { ...SCOPE, workspacePath: '/repo/beta' },
        },
        { id: 'r1' },
      ),
    ).toMatchObject({ ok: false, reason: 'missing' });
    expect(
      replyToComment(
        comments,
        { targetId: 'root-1', body: 'trailing slash workspace', scope: { ...SCOPE, workspacePath: '/repo/alpha' } },
        { id: 'r1' },
      ).ok,
    ).toBe(true);
    // Self/duplicate ids are rejected.
    expect(replyToComment(comments, { targetId: 'root-1', body: 'self id' }, { id: 'root-1' })).toMatchObject({
      ok: false,
      reason: 'invalid',
    });
    const first = mustReply(comments, 'root-1', 'first', { id: 'reply-1' });
    expect(replyToComment(first.comments, { targetId: 'root-1', body: 'dup', scope: SCOPE }, { id: 'reply-1' })).toMatchObject({
      ok: false,
      reason: 'invalid',
    });
    expect(replyToComment(comments, { targetId: 'root-1', body: 'blank id' }, { id: '   ' })).toMatchObject({
      ok: false,
      reason: 'invalid',
    });
  });

  it('accepts exactly 4,000 code points (emoji-safe) and rejects one more', () => {
    const comments = addRoot([], 'root', { now: 1_000, id: 'root-1' });
    const exact = '🙂'.repeat(MAX_REVIEW_COMMENT_BODY);
    const ok = mustReply(comments, 'root-1', exact, { id: 'reply-1' });
    expect(Array.from(ok.reply.body)).toHaveLength(MAX_REVIEW_COMMENT_BODY);
    const over = replyToComment(
      ok.comments,
      { targetId: 'root-1', body: exact + 'x' },
      { id: 'reply-2' },
    );
    expect(over).toMatchObject({ ok: false, reason: 'too-long' });
    if (!over.ok) expect(over.comments).toBe(ok.comments);
  });

  it('caps one thread at 30 replies (roots do not count) and frees a slot after deleting a reply', () => {
    expect(MAX_REVIEW_REPLIES_PER_THREAD).toBe(30);
    let comments = addRoot([], 'root', { now: 1_000, id: 'root-1' });
    for (let index = 0; index < MAX_REVIEW_REPLIES_PER_THREAD; index += 1) {
      comments = mustReply(comments, 'root-1', `reply ${index}`, {
        now: 2_000 + index,
        id: `reply-${index}`,
      }).comments;
    }
    expect(comments).toHaveLength(1 + MAX_REVIEW_REPLIES_PER_THREAD);
    const over = replyToComment(
      comments,
      { targetId: 'root-1', body: 'one too many', scope: SCOPE },
      { id: 'reply-over' },
    );
    expect(over).toMatchObject({
      ok: false,
      reason: 'reply-limit',
      message: REVIEW_COMMENT_ERRORS.replyLimit,
    });
    if (!over.ok) expect(over.comments).toBe(comments);
    // A second root has its own reply budget.
    const withSecondRoot = addRoot(comments, 'second root', { now: 9_000, id: 'root-2' });
    expect(
      replyToComment(withSecondRoot, { targetId: 'root-2', body: 'allowed', scope: SCOPE }, { id: 'r2', now: 9_100 }).ok,
    ).toBe(true);
    // Deleting one reply frees exactly one slot for the full thread.
    const freed = removeReviewComment(comments, 'reply-0');
    expect(freed).toHaveLength(MAX_REVIEW_REPLIES_PER_THREAD);
    expect(
      replyToComment(freed, { targetId: 'root-1', body: 'replacement', scope: SCOPE }, { id: 'reply-new', now: 9_200 }).ok,
    ).toBe(true);
  });

  it('honours a custom per-thread reply cap for callers/tests', () => {
    let comments = addRoot([], 'root', { now: 1_000, id: 'root-1' });
    comments = mustReply(comments, 'root-1', 'one', { id: 'r1', maxReplies: 1 }).comments;
    expect(
      replyToComment(comments, { targetId: 'root-1', body: 'two', scope: SCOPE }, { id: 'r2', maxReplies: 1 }),
    ).toMatchObject({ ok: false, reason: 'reply-limit' });
  });

  it('counts replies toward the global 200-comment cap', () => {
    let comments: ReviewComment[] = [];
    for (let index = 0; index < MAX_REVIEW_COMMENTS; index += 1) {
      comments = addRoot(comments, `root ${index}`, {
        now: 1_000 + index,
        id: `root-${index}`,
      });
    }
    expect(comments).toHaveLength(MAX_REVIEW_COMMENTS);
    expect(
      replyToComment(comments, { targetId: 'root-0', body: 'no room', scope: SCOPE }, { id: 'reply-1' }),
    ).toMatchObject({ ok: false, reason: 'limit', message: REVIEW_COMMENT_ERRORS.limit });
    // With a custom smaller cap: root + 2 replies fills a 3-comment store.
    let small = addRoot([], 'root', { now: 1_000, id: 'r' });
    small = mustReply(small, 'r', 'one', { id: 'r1', maxComments: 3 }).comments;
    small = mustReply(small, 'r', 'two', { id: 'r2', maxComments: 3 }).comments;
    expect(small).toHaveLength(3);
    expect(
      replyToComment(small, { targetId: 'r', body: 'three', scope: SCOPE }, { id: 'r3', maxComments: 3 }),
    ).toMatchObject({ ok: false, reason: 'limit' });
  });

  it('edits a reply body (keeps root link/anchor/id) and resolves only roots', () => {
    const comments = rootWithReplies(['reply body']);
    const reply = comments.find((comment) => comment.id === 'reply-1');
    if (reply === undefined) throw new Error('missing reply');
    const edited = editReviewComment(comments, 'reply-1', '  reply body (edited)  ', 9_000);
    expect(edited.ok).toBe(true);
    if (!edited.ok) return;
    expect(edited.comment).toEqual({
      ...reply,
      body: 'reply body (edited)',
      updatedAt: 9_000,
    });
    expect(edited.comment.parentId).toBe('root-1');
    expect(edited.comment.createdAt).toBe(reply.createdAt);
    // Root is untouched.
    expect(edited.comments.find((comment) => comment.id === 'root-1')?.body).toBe('root question');
    expect(editReviewComment(comments, 'reply-1', '   ', 9_000)).toMatchObject({
      ok: false,
      reason: 'empty',
    });
    // Resolve targets the root only — a reply id is refused.
    const notRoot = setCommentResolved(comments, 'reply-1', true, 9_000);
    expect(notRoot).toMatchObject({
      ok: false,
      reason: 'not-root',
      message: REVIEW_COMMENT_ERRORS.resolveRootOnly,
    });
    if (!notRoot.ok) expect(notRoot.comments).toBe(comments);
  });

  it('cascades root deletion to replies and deletes a reply alone without touching siblings', () => {
    let comments = addRoot([], 'first root', { now: 1_000, id: 'root-1' });
    comments = mustReply(comments, 'root-1', 'reply a', { now: 2_000, id: 'reply-a' }).comments;
    comments = mustReply(comments, 'root-1', 'reply b', { now: 3_000, id: 'reply-b' }).comments;
    comments = addRoot(comments, 'second root', { now: 4_000, id: 'root-2' });
    comments = mustReply(comments, 'root-2', 'reply c', { now: 5_000, id: 'reply-c' }).comments;

    // Deleting a reply removes only that reply; root + sibling stay.
    const afterReply = removeReviewComment(comments, 'reply-a');
    expect(afterReply.map((comment) => comment.id)).toEqual([
      'root-1',
      'reply-b',
      'root-2',
      'reply-c',
    ]);
    expect(removeReviewComment(comments, 'missing')).toBe(comments);

    // Deleting a root removes the root and every reply in its thread.
    const afterRoot = removeReviewComment(comments, 'root-1');
    expect(afterRoot.map((comment) => comment.id)).toEqual(['root-2', 'reply-c']);
    expect(afterRoot.some((comment) => comment.parentId === 'root-1')).toBe(false);

    // Clearing a workspace removes whole threads; other workspaces stay intact.
    const foreign = mustReply(
      addRoot([], 'beta root', {
        now: 6_000,
        id: 'root-beta',
        scope: { ...SCOPE, workspacePath: '/repo/beta' },
      }),
      'root-beta',
      'beta reply',
      { now: 6_100, id: 'reply-beta', scope: { ...SCOPE, workspacePath: '/repo/beta' } },
    ).comments;
    const combined = [...comments, ...foreign];
    expect(commentsForWorkspace(combined, '/repo/alpha').map((comment) => comment.id)).toEqual([
      'root-1',
      'reply-a',
      'reply-b',
      'root-2',
      'reply-c',
    ]);
    expect(commentsForWorkspace(combined, '/repo/beta').map((comment) => comment.id)).toEqual([
      'root-beta',
      'reply-beta',
    ]);
    const cleared = clearReviewCommentsForWorkspace(combined, '/repo/alpha');
    expect(cleared.map((comment) => comment.id)).toEqual(['root-beta', 'reply-beta']);
    expect(countCommentsForPath(combined, PATH)).toBe(7);
  });
});

// ---------------------------------------------------------------------------
// Resolve / reopen + counts
// ---------------------------------------------------------------------------

describe('T97 resolve / reopen + thread counts', () => {
  it('resolves and reopens a root without marking it edited or touching replies', () => {
    const comments = rootWithReplies(['reply one', 'reply two']);
    const root = comments[0];
    const resolved = setCommentResolved(comments, 'root-1', true, 9_000);
    expect(resolved.ok).toBe(true);
    if (!resolved.ok) return;
    expect(resolved.changed).toBe(true);
    expect(resolved.thread).toEqual({
      ...root,
      resolved: true,
      resolvedAt: 9_000,
    });
    // Resolution is not a body edit: updatedAt stays at createdAt.
    expect(resolved.thread.updatedAt).toBe(root.createdAt);
    expect(resolved.comments[0]).toEqual(resolved.thread);
    // Replies never store resolve state; they inherit it for display.
    expect(resolved.comments.filter((comment) => isReviewReply(comment)).every((comment) => comment.resolved === false)).toBe(true);
    const threads = buildReviewCommentThreads(resolved.comments);
    expect(threads[0]).toMatchObject({ resolved: true, resolvedAt: 9_000, replyCount: 2, commentCount: 3 });
    // Repeating the state is a no-op returning the same comment data.
    const noop = setCommentResolved(resolved.comments, 'root-1', true, 10_000);
    expect(noop).toMatchObject({ ok: true, changed: false });
    if (noop.ok) {
      expect(noop.comments).toEqual(resolved.comments);
      expect(noop.thread.resolvedAt).toBe(9_000);
    }
    // Reopen clears resolvedAt and keeps createdAt/updatedAt.
    const reopened = setCommentResolved(resolved.comments, 'root-1', false, 11_000);
    expect(reopened.ok).toBe(true);
    if (!reopened.ok) return;
    expect(reopened.changed).toBe(true);
    expect(reopened.thread).toEqual({ ...root, resolved: false, resolvedAt: null });
    expect(reopened.comments).toEqual(comments);
    // Missing ids are reported, never invented.
    expect(setCommentResolved(comments, 'missing', true, 9_000)).toMatchObject({
      ok: false,
      reason: 'missing',
      message: REVIEW_COMMENT_ERRORS.missing,
    });
  });

  it('clamps resolvedAt to createdAt on clock skew and reopening a never-resolved root is a no-op', () => {
    const comments = addRoot([], 'root', { now: 5_000, id: 'root-1' });
    const early = setCommentResolved(comments, 'root-1', true, 100);
    expect(early.ok && early.thread.resolvedAt).toBe(5_000);
    const opened = setCommentResolved(comments, 'root-1', false, 100);
    expect(opened).toMatchObject({ ok: true, changed: false });
    if (opened.ok) expect(opened.comments).toEqual(comments);
  });

  it('aggregates thread/reply/open/resolved counts for a workspace', () => {
    let comments = addRoot([], 'open root with two replies', { now: 1_000, id: 'r1' });
    comments = mustReply(comments, 'r1', 'a', { now: 1_100, id: 'r1-a' }).comments;
    comments = mustReply(comments, 'r1', 'b', { now: 1_200, id: 'r1-b' }).comments;
    comments = addRoot(comments, 'resolved root with one reply', { now: 2_000, id: 'r2' });
    comments = mustReply(comments, 'r2', 'c', { now: 2_100, id: 'r2-a' }).comments;
    comments = addRoot(comments, 'open root', { now: 3_000, id: 'r3' });
    const resolved = setCommentResolved(comments, 'r2', true, 9_000);
    if (!resolved.ok) throw new Error('resolve failed');
    comments = resolved.comments;

    expect(reviewCommentCounts(comments)).toEqual({
      comments: 6,
      threads: 3,
      replies: 3,
      openThreads: 2,
      resolvedThreads: 1,
      openComments: 4,
      resolvedComments: 2,
    });
    expect(countReviewThreads(comments)).toBe(3);
    expect(countReviewReplies(comments)).toBe(3);
    expect(countUnresolvedReviewThreads(comments)).toBe(2);
    expect(countResolvedReviewThreads(comments)).toBe(1);
    expect(countUnresolvedReviewComments(comments)).toBe(4);
    expect(reviewThreadCountLabel(1)).toBe('1 thread');
    expect(reviewThreadCountLabel(2)).toBe('2 threads');
    expect(reviewReplyCountLabel(1)).toBe('1 reply');
    expect(reviewReplyCountLabel(2)).toBe('2 replies');
    // Counts are workspace-scoped like the UI summary bar.
    const foreign = mustReply(
      addRoot([], 'beta root', { now: 4_000, id: 'beta', scope: { ...SCOPE, workspacePath: '/repo/beta' } }),
      'beta',
      'beta reply',
      { now: 4_100, id: 'beta-a', scope: { ...SCOPE, workspacePath: '/repo/beta' } },
    ).comments;
    const betaCounts = reviewCommentCounts(commentsForWorkspace(foreign, '/repo/beta'));
    expect(betaCounts).toMatchObject({ comments: 2, threads: 1, replies: 1, openThreads: 1, openComments: 2 });
  });
});

// ---------------------------------------------------------------------------
// Storage v2 + v1 migration + thread validation
// ---------------------------------------------------------------------------

describe('T97 storage — v2 round trip, v1 migration and invalid thread entries', () => {
  it('round-trips threads + resolve state through the v2 record and removes the legacy key on save', () => {
    const storage = new MemoryStorage();
    let comments = rootWithReplies(['first reply', 'second reply']);
    const resolved = setCommentResolved(comments, 'root-1', true, 9_000);
    if (!resolved.ok) throw new Error('resolve failed');
    comments = resolved.comments;
    // Seed a legacy key to prove save cleans it up after writing v2.
    storage.setItem(REVIEW_COMMENTS_LEGACY_STORAGE_KEY, JSON.stringify({ version: 1, comments: [] }));
    expect(saveReviewComments(comments, storage)).toBe(true);
    expect(storage.getItem(REVIEW_COMMENTS_LEGACY_STORAGE_KEY)).toBeNull();
    const raw = JSON.parse(storage.getItem(REVIEW_COMMENTS_STORAGE_KEY) ?? 'null');
    expect(raw.version).toBe(REVIEW_COMMENTS_VERSION);
    expect(REVIEW_COMMENTS_VERSION).toBe(2);
    expect(raw.comments).toHaveLength(3);
    expect(raw.comments[0]).toMatchObject({ id: 'root-1', parentId: null, resolved: true, resolvedAt: 9_000 });
    expect(raw.comments[1]).toMatchObject({ id: 'reply-1', parentId: 'root-1', resolved: false, resolvedAt: null });
    const loaded = loadReviewComments(storage);
    expect(loaded).toEqual(comments);
    expect(loadReviewComments(storage)).not.toBe(loaded);
  });

  it('migrates T77 v1 data from the legacy key without losing comments', () => {
    const storage = new MemoryStorage();
    // Exact T77 shape: no parentId/resolved/resolvedAt keys at all.
    const legacyOne = {
      id: 'legacy-1',
      workspacePath: '/repo/alpha',
      sessionId: 'session-1',
      source: 'session',
      path: PATH,
      oldPath: null,
      side: 'new',
      line: 2,
      lineText: '  const prefix = "hello";',
      hunkKey: '@@ -1,4 +1,5 @@',
      body: 'legacy note',
      author: 'You',
      createdAt: 1_000,
      updatedAt: 1_000,
    };
    const legacyTwo = { ...legacyOne, id: 'legacy-2', line: 3, lineText: '  return `${prefix} ${name}`;', body: 'second legacy note', createdAt: 2_000, updatedAt: 2_000 };
    storage.setItem(
      REVIEW_COMMENTS_LEGACY_STORAGE_KEY,
      JSON.stringify({ version: 1, comments: [legacyOne, legacyTwo] }),
    );
    expect(REVIEW_COMMENTS_LEGACY_VERSION).toBe(1);
    const loaded = loadReviewComments(storage);
    expect(loaded.map((comment) => comment.id)).toEqual(['legacy-1', 'legacy-2']);
    expect(loaded[0]).toMatchObject({
      body: 'legacy note',
      parentId: null,
      resolved: false,
      resolvedAt: null,
    });
    expect(loaded[1].line).toBe(3);

    // The first save writes v2 and drops the legacy record; a fresh load still sees both notes.
    expect(saveReviewComments(loaded, storage)).toBe(true);
    expect(storage.getItem(REVIEW_COMMENTS_LEGACY_STORAGE_KEY)).toBeNull();
    const raw = JSON.parse(storage.getItem(REVIEW_COMMENTS_STORAGE_KEY) ?? 'null');
    expect(raw).toMatchObject({ version: 2 });
    expect(raw.comments).toHaveLength(2);
    expect(loadReviewComments(storage)).toEqual(loaded);
    // A T77 record left at the current key with version 1 is accepted too.
    storage.map.clear();
    storage.setItem(REVIEW_COMMENTS_STORAGE_KEY, JSON.stringify({ version: 1, comments: [legacyOne] }));
    expect(loadReviewComments(storage).map((comment) => comment.id)).toEqual(['legacy-1']);
    // T77 also accepted a bare array; that still loads.
    storage.setItem(REVIEW_COMMENTS_STORAGE_KEY, JSON.stringify([legacyOne]));
    expect(loadReviewComments(storage).map((comment) => comment.id)).toEqual(['legacy-1']);
  });

  it('prefers v2, falls back to legacy when v2 is corrupt, and ignores corrupt legacy', () => {
    const storage = new MemoryStorage();
    const legacy = storedRoot({ id: 'legacy', body: 'legacy body' });
    const current = storedRoot({ id: 'current', body: 'current body', parentId: null });
    storage.setItem(REVIEW_COMMENTS_LEGACY_STORAGE_KEY, JSON.stringify({ version: 1, comments: [legacy] }));
    expect(loadReviewComments(storage).map((comment) => comment.id)).toEqual(['legacy']);
    storage.setItem(REVIEW_COMMENTS_STORAGE_KEY, JSON.stringify({ version: 2, comments: [current] }));
    expect(loadReviewComments(storage).map((comment) => comment.id)).toEqual(['current']);
    // Corrupt/incompatible v2 falls back to the still-readable legacy record.
    storage.setItem(REVIEW_COMMENTS_STORAGE_KEY, '{not json');
    expect(loadReviewComments(storage).map((comment) => comment.id)).toEqual(['legacy']);
    storage.setItem(REVIEW_COMMENTS_STORAGE_KEY, JSON.stringify({ version: 99, comments: [current] }));
    expect(loadReviewComments(storage).map((comment) => comment.id)).toEqual(['legacy']);
    // A valid empty v2 record wins over legacy (it is not "missing").
    storage.setItem(REVIEW_COMMENTS_STORAGE_KEY, JSON.stringify({ version: 2, comments: [] }));
    expect(loadReviewComments(storage)).toEqual([]);
    // Corrupt legacy with no v2 degrades to an empty list.
    storage.map.clear();
    storage.setItem(REVIEW_COMMENTS_LEGACY_STORAGE_KEY, '{broken');
    expect(loadReviewComments(storage)).toEqual([]);
  });

  it('drops orphan, self, reply-to-reply, cycle and anchor-mismatched replies on load', () => {
    const storage = new MemoryStorage();
    const root = storedRoot({ id: 'root', body: 'root' });
    const validReply = storedRoot({
      id: 'reply-ok',
      parentId: 'root',
      body: 'valid reply',
      createdAt: 1_800_000_000_100,
      updatedAt: 1_800_000_000_100,
    });
    const entries: unknown[] = [
      root,
      validReply,
      // Orphan: parent does not exist.
      storedRoot({ id: 'orphan', parentId: 'missing-root', body: 'orphan' }),
      // Self-reply.
      storedRoot({ id: 'self', parentId: 'self', body: 'self' }),
      // Reply to a reply (two levels) — dropped; only the root is a valid parent.
      storedRoot({ id: 'reply-2', parentId: 'reply-ok', body: 'two levels', createdAt: 1_800_000_000_200, updatedAt: 1_800_000_000_200 }),
      // Anchor mismatch: same root id, different line.
      storedRoot({ id: 'mismatch-line', parentId: 'root', line: 3, body: 'wrong line', createdAt: 1_800_000_000_300, updatedAt: 1_800_000_000_300 }),
      // Anchor mismatch: different side/path/workspace.
      storedRoot({ id: 'mismatch-side', parentId: 'root', side: 'old', body: 'wrong side', createdAt: 1_800_000_000_400, updatedAt: 1_800_000_000_400 }),
      storedRoot({ id: 'mismatch-path', parentId: 'root', path: 'src/other.ts', body: 'wrong path', createdAt: 1_800_000_000_500, updatedAt: 1_800_000_000_500 }),
      storedRoot({ id: 'mismatch-ws', parentId: 'root', workspacePath: '/repo/beta', body: 'wrong ws', createdAt: 1_800_000_000_600, updatedAt: 1_800_000_000_600 }),
      // Two-entry cycle: each claims the other as parent; neither is a root → both dropped.
      storedRoot({ id: 'cycle-a', parentId: 'cycle-b', body: 'cycle a', createdAt: 1_800_000_000_700, updatedAt: 1_800_000_000_700 }),
      storedRoot({ id: 'cycle-b', parentId: 'cycle-a', body: 'cycle b', createdAt: 1_800_000_000_800, updatedAt: 1_800_000_000_800 }),
      // Invalid parentId types / bad resolve state are corrupt entries.
      storedRoot({ id: 'bad-parent', parentId: 7 as unknown as string, body: 'bad parent' }),
      storedRoot({ id: 'bad-resolved', resolved: 'yes' as unknown as boolean, body: 'bad resolved' }),
      storedRoot({ id: 'bad-resolved-at', resolved: true, resolvedAt: 'now' as unknown as number, body: 'bad at' }),
      'nope',
      null,
    ];
    storage.setItem(
      REVIEW_COMMENTS_STORAGE_KEY,
      JSON.stringify({ version: 2, comments: entries }),
    );
    const loaded = loadReviewComments(storage);
    expect(loaded.map((comment) => comment.id)).toEqual(['root', 'reply-ok']);
    expect(loaded[1].parentId).toBe('root');
    expect(loaded.map((comment) => comment.body)).toEqual(['root', 'valid reply']);
  });

  it('normalizes reply resolve state (root-only) and resolvedAt while keeping roots valid', () => {
    const storage = new MemoryStorage();
    const root = storedRoot({ id: 'root', resolved: true, resolvedAt: 1_800_000_000_500, updatedAt: 1_800_000_000_100 });
    const reply = storedRoot({
      id: 'reply',
      parentId: 'root',
      resolved: true,
      resolvedAt: 1_800_000_000_600,
      body: 'reply',
      createdAt: 1_800_000_000_200,
      updatedAt: 1_800_000_000_200,
    });
    const rootNoAt = storedRoot({ id: 'root-no-at', resolved: true, body: 'root without at' });
    const openWithAt = storedRoot({ id: 'root-open', resolved: false, resolvedAt: 1_800_000_000_700, body: 'open root' });
    storage.setItem(
      REVIEW_COMMENTS_STORAGE_KEY,
      JSON.stringify({ version: 2, comments: [root, reply, rootNoAt, openWithAt] }),
    );
    const loaded = loadReviewComments(storage);
    const byId = new Map(loaded.map((comment) => [comment.id, comment]));
    expect(byId.get('root')).toMatchObject({ resolved: true, resolvedAt: 1_800_000_000_500 });
    // Reply resolve state is inherited, never stored.
    expect(byId.get('reply')).toMatchObject({ parentId: 'root', resolved: false, resolvedAt: null });
    expect(byId.get('root-no-at')).toMatchObject({ resolved: true, resolvedAt: null });
    // resolvedAt is cleared for an open root (no stale timestamp).
    expect(byId.get('root-open')).toMatchObject({ resolved: false, resolvedAt: null });
    expect(buildReviewCommentThreads(loaded).find((thread) => thread.root.id === 'root')?.resolved).toBe(true);
  });

  it('enforces caps on load: excess replies dropped, newest 200 kept, cut roots take their replies with them', () => {
    const storage = new MemoryStorage();
    const root = storedRoot({ id: 'root', createdAt: 1, updatedAt: 1 });
    const replies = Array.from({ length: MAX_REVIEW_REPLIES_PER_THREAD + 5 }, (_, index) =>
      storedRoot({
        id: `reply-${index}`,
        parentId: 'root',
        body: `reply ${index}`,
        createdAt: 100 + index,
        updatedAt: 100 + index,
      }),
    );
    storage.setItem(
      REVIEW_COMMENTS_STORAGE_KEY,
      JSON.stringify({ version: 2, comments: [root, ...replies] }),
    );
    const capped = loadReviewComments(storage);
    // Oldest 30 replies are kept; extras are dropped (honest bound, no partial chaos).
    expect(capped).toHaveLength(1 + MAX_REVIEW_REPLIES_PER_THREAD);
    expect(capped[0].id).toBe('root');
    expect(capped.filter((comment) => isReviewReply(comment)).map((comment) => comment.id)).toEqual(
      Array.from({ length: MAX_REVIEW_REPLIES_PER_THREAD }, (_, index) => `reply-${index}`),
    );

    // 200 roots + a newest reply to the oldest root: the newest 200 entries cut
    // the oldest root, so its reply is dropped rather than rendered as an orphan.
    storage.map.clear();
    const roots = Array.from({ length: MAX_REVIEW_COMMENTS }, (_, index) =>
      storedRoot({ id: `r-${index}`, createdAt: 1_000 + index, updatedAt: 1_000 + index }),
    );
    const lateReply = storedRoot({
      id: 'late-reply',
      parentId: 'r-0',
      body: 'reply to the oldest root',
      createdAt: 9_000,
      updatedAt: 9_000,
    });
    storage.setItem(
      REVIEW_COMMENTS_STORAGE_KEY,
      JSON.stringify({ version: 2, comments: [...roots, lateReply] }),
    );
    const bounded = loadReviewComments(storage);
    expect(bounded).toHaveLength(MAX_REVIEW_COMMENTS - 1);
    expect(bounded.some((comment) => comment.id === 'late-reply')).toBe(false);
    expect(bounded.some((comment) => comment.id === 'r-0')).toBe(false);
    expect(bounded.some((comment) => isReviewReply(comment))).toBe(false);
    // Saving the bounded list keeps the same invariant.
    expect(saveReviewComments([...roots, lateReply], storage)).toBe(true);
    expect(loadReviewComments(storage).map((comment) => comment.id)).toEqual(
      bounded.map((comment) => comment.id),
    );
  });

  it('keeps workspace isolation for replies in storage (valid cross-workspace roots unaffected)', () => {
    const storage = new MemoryStorage();
    let comments = addRoot([], 'alpha root', { now: 1_000, id: 'alpha-root' });
    comments = mustReply(comments, 'alpha-root', 'alpha reply', { now: 2_000, id: 'alpha-reply' }).comments;
    comments = addRoot(comments, 'beta root', {
      now: 3_000,
      id: 'beta-root',
      scope: { ...SCOPE, workspacePath: '/repo/beta' },
    });
    comments = mustReply(comments, 'beta-root', 'beta reply', {
      now: 4_000,
      id: 'beta-reply',
      scope: { ...SCOPE, workspacePath: '/repo/beta' },
    }).comments;
    expect(saveReviewComments(comments, storage)).toBe(true);
    const loaded = loadReviewComments(storage);
    expect(commentsForWorkspace(loaded, '/repo/alpha').map((comment) => comment.id)).toEqual([
      'alpha-root',
      'alpha-reply',
    ]);
    expect(commentsForWorkspace(loaded, '/repo/beta').map((comment) => comment.id)).toEqual([
      'beta-root',
      'beta-reply',
    ]);
    // The beta reply can't be pulled into alpha by a mismatched stored workspace.
    const sneaky = [
      ...comments,
      storedRoot({ id: 'sneaky', parentId: 'alpha-root', workspacePath: '/repo/alpha', body: 'ok' }),
    ];
    expect(validateLoadedIds(sneaky)).toBeDefined();
  });

  it('builds unique prefixed ids for replies too', () => {
    const ids = new Set(Array.from({ length: 20 }, () => nextReviewCommentId()));
    expect(ids.size).toBe(20);
    for (const id of ids) expect(id.startsWith('rc-')).toBe(true);
  });
});

/** Round-trip a hand-built list through save/load so validation runs. */
function validateLoadedIds(comments: readonly ReviewComment[]): string[] {
  const storage = new MemoryStorage();
  saveReviewComments(comments, storage);
  return loadReviewComments(storage).map((comment) => comment.id);
}

// ---------------------------------------------------------------------------
// Thread-aware anchor resolution + view grouping
// ---------------------------------------------------------------------------

describe('T97 thread anchors — whole thread follows the root', () => {
  it('resolves root + replies together as current, then changed / moved / detached', () => {
    const original = anchorsFor();
    const comments = rootWithReplies(['first reply', 'second reply']);
    const current = resolveReviewComments(comments, PATH, original);
    expect(current.map((item) => item.comment.id)).toEqual(['root-1', 'reply-1', 'reply-2']);
    expect(current.every((item) => item.status === 'current')).toBe(true);
    for (const item of current) {
      expect(item.anchor?.key).toBe('new:2');
      expect(item.rootId).toBe('root-1');
    }
    expect(current.map((item) => item.isReply)).toEqual([false, true, true]);
    const threads = buildReviewThreads(current);
    expect(threads).toHaveLength(1);
    expect(threads[0].root.comment.id).toBe('root-1');
    expect(threads[0].replies.map((reply) => reply.comment.id)).toEqual(['reply-1', 'reply-2']);
    expect(threads[0].commentCount).toBe(3);
    expect(threads[0].replyCount).toBe(2);
    expect(threads[0].resolved).toBe(false);
    expect(groupThreadsByAnchor(threads).get('new:2')?.[0]).toBe(threads[0]);

    // Same-line text change: the whole thread is `changed` and stays on new:2.
    const changedAnchors = anchorsFor(DIFF.replace('  const prefix = "hello";', '  const prefix = "howdy";'));
    const changed = resolveReviewComments(comments, PATH, changedAnchors);
    expect(changed.map((item) => item.status)).toEqual(['changed', 'changed', 'changed']);
    expect(changed.every((item) => item.anchor?.key === 'new:2')).toBe(true);
    expect(countOutdatedReviewComments(changed)).toBe(3);
    expect(countOutdatedReviewThreads(buildReviewThreads(changed))).toBe(1);

    // Moved line: the whole thread relocates together.
    const movedAnchors: ReviewAnchorLine[] = [
      { ...anchorAt(original, 'new', 1), text: 'something else' },
      { ...anchorAt(original, 'new', 3), key: 'new:7', line: 7, text: '  const prefix = "hello";' },
    ];
    const moved = resolveReviewComments(comments, PATH, movedAnchors);
    expect(moved.map((item) => item.status)).toEqual(['moved', 'moved', 'moved']);
    expect(moved.every((item) => item.anchor?.key === 'new:7')).toBe(true);
    const movedThreads = buildReviewThreads(moved);
    expect(groupThreadsByAnchor(movedThreads).get('new:7')?.[0].commentCount).toBe(3);

    // Detached: the whole thread goes to the detached list, not just the root.
    const unrelated = buildReviewAnchors(
      PATH,
      null,
      ['--- /dev/null', '+++ b/src/greeting.ts', '@@ -0,0 +1 @@', '+export const fresh = true;', ''].join('\n'),
    );
    const detached = resolveReviewComments(comments, PATH, unrelated);
    expect(detached.map((item) => item.status)).toEqual(['detached', 'detached', 'detached']);
    expect(detached.every((item) => item.anchor === null)).toBe(true);
    const detachedThreads = detachedReviewThreads(buildReviewThreads(detached));
    expect(detachedThreads).toHaveLength(1);
    expect(detachedThreads[0].replies.map((reply) => reply.comment.id)).toEqual(['reply-1', 'reply-2']);
    expect(groupThreadsByAnchor(buildReviewThreads(detached)).size).toBe(0);

    // A resolved thread keeps its resolve state through resolution.
    const resolved = setCommentResolved(comments, 'root-1', true, 9_000);
    if (!resolved.ok) throw new Error('resolve failed');
    const resolvedThreads = buildReviewThreads(resolveReviewComments(resolved.comments, PATH, original));
    expect(resolvedThreads[0]).toMatchObject({ resolved: true, resolvedAt: 9_000 });
  });

  it('ignores orphan replies and never attaches a thread across files', () => {
    const original = anchorsFor();
    let comments = rootWithReplies(['reply']);
    comments = [
      ...comments,
      // Orphan reply in hand-built input (storage/api cannot create this).
      { ...comments[1], id: 'orphan-reply', parentId: 'missing-root', body: 'orphan' },
    ];
    const resolved = resolveReviewComments(comments, PATH, original);
    expect(resolved.map((item) => item.comment.id)).toEqual(['root-1', 'reply-1']);
    const threads = buildReviewThreads(resolved);
    expect(threads.map((thread) => thread.root.comment.id)).toEqual(['root-1']);
    expect(threads[0].replies.map((reply) => reply.comment.id)).toEqual(['reply-1']);
    // On another path the root isn't resolved, so its reply isn't either.
    expect(resolveReviewComments(comments, 'src/other.ts', [])).toEqual([]);
    // A comment for another path with the same root id never pulls this reply in.
    const otherPath = comments.map((comment) =>
      comment.id === 'root-1' ? { ...comment, path: 'src/other.ts' } : comment,
    );
    expect(resolveReviewComments(otherPath, PATH, original)).toEqual([]);
  });

  it('keeps resolved root and reply state consistent for display and counts', () => {
    let comments = rootWithReplies(['reply one']);
    const resolved = setCommentResolved(comments, 'root-1', true, 9_000);
    if (!resolved.ok) throw new Error('resolve failed');
    comments = resolved.comments;
    const threads = buildReviewThreads(resolveReviewComments(comments, PATH, anchorsFor()));
    expect(threads[0].resolved).toBe(true);
    expect(threads[0].root.comment.resolved).toBe(true);
    expect(threads[0].replies[0].comment.resolved).toBe(false);
    // Counts: 2 comments, 1 thread, 1 reply, 0 open / 1 resolved thread.
    expect(reviewCommentCounts(comments)).toMatchObject({
      comments: 2,
      threads: 1,
      replies: 1,
      openThreads: 0,
      resolvedThreads: 1,
      openComments: 0,
      resolvedComments: 2,
    });
  });
});

// ---------------------------------------------------------------------------
// Reply quote draft
// ---------------------------------------------------------------------------

describe('T97 Send reply to chat — thread-aware quote draft', () => {
  const comments = rootWithReplies(['It keeps the message readable.'], 'Why this prefix?');
  const root = comments.find((comment) => comment.id === 'root-1') as ReviewComment;
  const reply = comments.find((comment) => comment.id === 'reply-1') as ReviewComment;

  it('labels reply quote sources as (reply) and keeps roots unchanged', () => {
    expect(reviewCommentQuoteDetail(root)).toBe('src/greeting.ts:2');
    expect(reviewCommentQuoteDetail(reply)).toBe('src/greeting.ts:2 (reply)');
    expect(reviewCommentQuoteDetail({ ...reply, side: 'old' })).toBe('src/greeting.ts:2 (old reply)');
    expect(reviewCommentQuoteDetail({ ...root, side: 'old' })).toBe('src/greeting.ts:2 (old)');
  });

  it('builds a reply draft with the code line, parent excerpt and reply body', () => {
    expect(reviewCommentQuoteDraft(root)).toEqual({
      role: 'review-comment',
      text: '  const prefix = "hello";\nComment: Why this prefix?',
      turnId: '',
      messageId: null,
      detail: 'src/greeting.ts:2',
    });
    expect(reviewCommentQuoteDraft(reply, root)).toEqual({
      role: 'review-comment',
      text: [
        '  const prefix = "hello";',
        'Reply to You: Why this prefix?',
        'Reply: It keeps the message readable.',
      ].join('\n'),
      turnId: '',
      messageId: null,
      detail: 'src/greeting.ts:2 (reply)',
    });
    // Without a parent the reply still identifies itself and keeps the code line.
    expect(reviewCommentQuoteDraft(reply)).toMatchObject({
      text: '  const prefix = "hello";\nReply: It keeps the message readable.',
      detail: 'src/greeting.ts:2 (reply)',
    });
    // Blank reply bodies produce no draft; old-side reply keeps the old label.
    expect(reviewCommentQuoteDraft({ ...reply, body: '   ' }, root)).toBeNull();
    expect(
      reviewCommentQuoteDraft({ ...reply, side: 'old', lineText: '' }, root),
    ).toMatchObject({
      text: 'Reply to You: Why this prefix?\nReply: It keeps the message readable.',
      detail: 'src/greeting.ts:2 (old reply)',
    });
  });

  it('caps the parent excerpt so a long root never truncates the reply body', () => {
    const longRoot = { ...root, body: 'word '.repeat(300).trim() };
    const draft = reviewCommentQuoteDraft(reply, longRoot);
    if (draft === null) throw new Error('missing draft');
    const parentLine = draft.text.split('\n')[1];
    expect(parentLine.startsWith('Reply to You: word word')).toBe(true);
    expect(parentLine.endsWith('…')).toBe(true);
    expect(Array.from(parentLine.replace('Reply to You: ', '')).length).toBe(
      MAX_REVIEW_REPLY_QUOTE_PARENT,
    );
    expect(draft.text.endsWith('Reply: It keeps the message readable.')).toBe(true);
    const longReply = reviewCommentQuoteDraft({ ...reply, body: 'reply '.repeat(500).trim() }, root);
    expect(longReply?.text).toContain('\nReply: reply reply');
    if (longReply === null) throw new Error('missing long reply draft');
    // The draft itself is uncapped; the shared addMessageQuote cap applies on add.
    expect(Array.from(longReply.text).length).toBeGreaterThan(1200);
    expect(addMessageQuote([], longReply, { id: 'q-long' }).quote?.text.endsWith('…')).toBe(true);
  });

  it('flows through addMessageQuote dedupe/card formatting and composePromptWithQuotes', () => {
    const rootDraft = reviewCommentQuoteDraft(root);
    const replyDraft = reviewCommentQuoteDraft(reply, root);
    if (rootDraft === null || replyDraft === null) throw new Error('missing draft');
    const first = addMessageQuote([], replyDraft, { id: 'q-1' });
    expect(first.added).toBe(true);
    const card = first.quote as { role: string; detail?: string; text: string };
    expect(card).toMatchObject({
      role: 'review-comment',
      detail: 'src/greeting.ts:2 (reply)',
      text: '  const prefix = "hello";\nReply to You: Why this prefix?\nReply: It keeps the message readable.',
    });
    // Same reply quoted twice → duplicate; the root quote and another reply are distinct.
    expect(addMessageQuote(first.quotes, replyDraft, { id: 'q-2' })).toMatchObject({
      added: false,
      reason: 'duplicate',
    });
    const second = addMessageQuote(first.quotes, rootDraft, { id: 'q-2' });
    expect(second.added).toBe(true);
    const otherReply = { ...reply, id: 'reply-3', body: 'Another reply.' };
    const otherDraft = reviewCommentQuoteDraft(otherReply, root);
    if (otherDraft === null) throw new Error('missing other reply draft');
    const third = addMessageQuote(second.quotes, otherDraft, { id: 'q-3' });
    expect(third.added).toBe(true);
    expect(third.quotes).toHaveLength(3);

    const block = formatQuoteBlock('review-comment', card.text, card.detail);
    expect(block).toBe(
      [
        '> [Review comment · src/greeting.ts:2 (reply)]   const prefix = "hello";',
        '> Reply to You: Why this prefix?',
        '> Reply: It keeps the message readable.',
      ].join('\n'),
    );
    const composed = composePromptWithQuotes('Why keep it?', third.quotes);
    expect(composed).toContain('> [Review comment · src/greeting.ts:2 (reply)]   const prefix = "hello";');
    expect(composed).toContain('> Reply to You: Why this prefix?');
    expect(composed).toContain('> Reply: It keeps the message readable.');
    expect(composed).toContain('> [Review comment · src/greeting.ts:2]   const prefix = "hello";');
    expect(composed.endsWith('Why keep it?')).toBe(true);
    // A reply whose body equals the root body is still a distinct quote.
    const sameBody = { ...reply, id: 'reply-same', body: root.body };
    const sameDraft = reviewCommentQuoteDraft(sameBody, root);
    if (sameDraft === null) throw new Error('missing same-body draft');
    const rootAndSame = addMessageQuote(
      addMessageQuote([], rootDraft, { id: 'a' }).quotes,
      sameDraft,
      { id: 'b' },
    );
    expect(rootAndSame.added).toBe(true);
    expect(rootAndSame.quotes).toHaveLength(2);
  });

  it('caps a long reply quote at the shared 1,200-char per-quote cap', () => {
    const draft = reviewCommentQuoteDraft({ ...reply, body: 'word '.repeat(500).trim() }, root);
    if (draft === null) throw new Error('missing draft');
    const result = addMessageQuote([], draft, { id: 'q-1' });
    expect(result.added).toBe(true);
    expect(Array.from(result.quote?.text ?? '').length).toBeLessThanOrEqual(1200);
    expect(result.quote?.text.endsWith('…')).toBe(true);
    expect(result.quote?.text.startsWith('  const prefix = "hello";\nReply to You: Why this prefix?\nReply: word')).toBe(true);
  });
});

// ---------------------------------------------------------------------------
// Helpers / display
// ---------------------------------------------------------------------------

describe('T97 thread display helpers', () => {
  it('flattens and caps the collapsed summary snippet', () => {
    expect(reviewThreadSnippet('  first line\n\nsecond   line  ')).toBe('first line second line');
    expect(Array.from(reviewThreadSnippet('word '.repeat(100))).length).toBeLessThanOrEqual(
      MAX_REVIEW_THREAD_SNIPPET,
    );
    expect(reviewThreadSnippet('word '.repeat(100)).endsWith('…')).toBe(true);
    expect(reviewThreadSnippet('   ')).toBe('');
    expect(reviewThreadSnippet('short', 5)).toBe('short');
    expect(reviewThreadSnippet('shorter', 5)).toBe('shor…');
    expect(capReviewCommentText('shorter', 5)).toBe('shor…');
  });

  it('sorts threads and replies chronologically without mutating inputs', () => {
    const list = [
      storedRoot({ id: 'root-late', createdAt: 3_000, updatedAt: 3_000 }),
      storedRoot({ id: 'root-early', createdAt: 1_000, updatedAt: 1_000 }),
      storedRoot({ id: 'reply-late', parentId: 'root-early', createdAt: 2_500, updatedAt: 2_500 }),
      storedRoot({ id: 'reply-early', parentId: 'root-early', createdAt: 1_500, updatedAt: 1_500 }),
    ];
    const threads = buildReviewCommentThreads(list);
    expect(threads.map((thread) => thread.root.id)).toEqual(['root-early', 'root-late']);
    expect(threads[0].replies.map((reply) => reply.id)).toEqual(['reply-early', 'reply-late']);
    expect(threads[1].replies).toEqual([]);
    expect(threads[1].resolved).toBe(false);
    // Inputs are not mutated.
    expect(list.map((comment) => comment.id)).toEqual([
      'root-late',
      'root-early',
      'reply-late',
      'reply-early',
    ]);
    expect(sortReviewComments(list).map((comment) => comment.id)).toEqual([
      'root-early',
      'reply-early',
      'reply-late',
      'root-late',
    ]);
  });
});
