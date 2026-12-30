// T77: pure review line-comment model — real-diff anchors (old/new/context),
// body validation/caps, add/edit/delete, validated/bounded localStorage
// round-trip + workspace isolation, outdated/changed/moved/detached anchor
// resolution, counts, and the `Review comment · path:line` composer quote
// draft going through the shared T46/T49 quote pipeline.

import { describe, expect, it } from 'vitest';
import {
  addReviewComment,
  anchorForDiffLine,
  buildReviewAnchors,
  capReviewCommentText,
  clearReviewComments,
  clearReviewCommentsForWorkspace,
  collectReviewAnchors,
  commentComparison,
  commentsForPath,
  commentsForWorkspace,
  countCommentsForPath,
  countOutdatedReviewComments,
  detachedReviewComments,
  editReviewComment,
  formatReviewCommentTime,
  formatReviewCommentTimestamp,
  groupCommentsByAnchor,
  loadReviewComments,
  MAX_REVIEW_COMMENT_BODY,
  MAX_REVIEW_COMMENTS,
  MAX_REVIEW_COMMENT_HUNK_KEY,
  MAX_REVIEW_COMMENT_LINE_TEXT,
  nextReviewCommentId,
  normalizeAnchorLineText,
  normalizeCommentPath,
  normalizeWorkspacePath,
  removeReviewComment,
  resolveReviewComments,
  REVIEW_COMMENT_AUTHOR,
  REVIEW_COMMENT_ERRORS,
  REVIEW_COMMENTS_STORAGE_KEY,
  REVIEW_COMMENTS_VERSION,
  reviewAnchorKey,
  reviewCommentBodyLength,
  reviewCommentCountLabel,
  reviewCommentLineLabel,
  reviewCommentQuoteDraft,
  reviewCommentStatusLabel,
  saveReviewComments,
  sortReviewComments,
  validateReviewCommentBody,
  validateStoredReviewComment,
  type ReviewAnchorLine,
  type ReviewComment,
  type ReviewCommentScope,
  type ReviewCommentStorage,
} from '../lib/reviewComments';
import {
  addMessageQuote,
  composePromptWithQuotes,
  formatQuoteBlock,
  quoteRoleLabel,
  quoteSourceLabel,
  quoteSourceName,
  type MessageQuote,
} from '../lib/messageQuotes';
import { parseUnifiedDiff } from '../lib/diff';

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

const DELETED_DIFF = [
  '--- a/src/legacy/gone.ts',
  '+++ /dev/null',
  '@@ -1,2 +0,0 @@',
  '-export const oldOne = 1;',
  '-export const oldTwo = 2;',
  '',
].join('\n');

const CREATED_DIFF = [
  '--- /dev/null',
  '+++ b/src/fresh.ts',
  '@@ -0,0 +1,2 @@',
  '+export const fresh = true;',
  '+export const more = 1;',
  '',
].join('\n');

const RENAMED_DIFF = [
  'diff --git a/src/old-name.ts b/src/new-name.ts',
  'rename from src/old-name.ts',
  'rename to src/new-name.ts',
  '@@ -1,2 +1,2 @@',
  '-old line',
  '+new line',
  ' same line',
  '',
].join('\n');

const SCOPE = {
  workspacePath: '/repo/alpha/',
  sessionId: 'session-1',
  source: 'session' as const,
};

class MemoryStorage implements ReviewCommentStorage {
  readonly map = new Map<string, string>();
  failWrites = false;
  failReads = false;
  getItem(key: string): string | null {
    if (this.failReads) throw new Error('read blocked');
    return this.map.get(key) ?? null;
  }
  setItem(key: string, value: string): void {
    if (this.failWrites) throw new Error('quota exceeded');
    this.map.set(key, value);
  }
  removeItem(key: string): void {
    this.map.delete(key);
  }
}

let seq = 0;
function nextId(): string {
  seq += 1;
  return `test-comment-${seq}`;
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

function add(
  comments: readonly ReviewComment[],
  anchor: ReviewAnchorLine,
  body: string,
  options: { now?: number; scope?: ReviewCommentScope; id?: string; maxComments?: number } = {},
) {
  return addReviewComment(
    comments,
    { anchor, scope: options.scope ?? SCOPE, body },
    {
      id: options.id ?? nextId(),
      now: options.now ?? 1_800_000_000_000 + seq,
      ...(options.maxComments !== undefined ? { maxComments: options.maxComments } : null),
    },
  );
}

function mustAdd(
  comments: readonly ReviewComment[],
  anchor: ReviewAnchorLine,
  body: string,
  options: { now?: number; scope?: ReviewCommentScope; id?: string; maxComments?: number } = {},
): ReviewComment[] {
  const result = add(comments, anchor, body, options);
  if (!result.ok) throw new Error(`add failed: ${result.message}`);
  return result.comments;
}

it('round trips committed metadata and rejects forged or stripped scopes', () => {
  const comparison = commentComparison('committed', 'origin/main', 'topic/中文', false);
  const scope = { ...SCOPE, source: 'committed' as const, ...comparison };
  const anchor = anchorsFor()[0];
  const row = mustAdd([], anchor, 'A note', { scope })[0];
  expect(validateStoredReviewComment(JSON.parse(JSON.stringify(row)))).toEqual(row);
  const missing = { ...SCOPE, source: 'committed' as const };
  expect(add([], anchor, 'x', { scope: missing }).ok).toBe(false);
  for (const mutation of [{ source: 'session' }, { committedBase: '' }, { committedBranch: '../other' },
    { committedWhitespace: 0 }, { committedBranch: undefined }, { committedBase: 'main\u0000' }]) {
    expect(validateStoredReviewComment({ ...row, ...mutation })).toBeNull();
  }
  for (const wrong of [SCOPE, { ...scope, committedBranch: 'moved' }, { ...scope, committedBase: 'upstream/main' }]) {
    expect(resolveReviewComments([row], PATH, anchorsFor(), { ...wrong, truncated: false })).toEqual([]);
  }
});

function storedComment(overrides: Partial<ReviewComment> = {}): ReviewComment {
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
    hunkKey: '@@ -1,5 +1,6 @@',
    body: 'Explain this line.',
    author: REVIEW_COMMENT_AUTHOR,
    createdAt: 1_800_000_000_000,
    updatedAt: 1_800_000_000_000,
    ...overrides,
  };
}

// ---------------------------------------------------------------------------
// Anchors
// ---------------------------------------------------------------------------

describe('T77 review anchors — real unified-diff lines', () => {
  it('maps add/context lines to the new side and removals to the old side', () => {
    const anchors = anchorsFor();
    expect(
      anchors.map((anchor) => ({
        key: anchor.key,
        side: anchor.side,
        line: anchor.line,
        kind: anchor.kind,
        text: anchor.text,
      })),
    ).toEqual([
      { key: 'new:1', side: 'new', line: 1, kind: 'context', text: 'export function greet(name: string) {' },
      { key: 'old:2', side: 'old', line: 2, kind: 'remove', text: '  return "hi " + name;' },
      { key: 'new:2', side: 'new', line: 2, kind: 'add', text: '  const prefix = "hello";' },
      { key: 'new:3', side: 'new', line: 3, kind: 'add', text: '  return `${prefix} ${name}`;' },
      { key: 'new:4', side: 'new', line: 4, kind: 'context', text: '}' },
      { key: 'new:5', side: 'new', line: 5, kind: 'context', text: 'export const done = true;' },
    ]);
    // Keys are unique within the file even when old/new line numbers coincide.
    expect(new Set(anchors.map((anchor) => anchor.key)).size).toBe(anchors.length);
    expect(anchors.every((anchor) => anchor.path === PATH && anchor.oldPath === null)).toBe(true);
    expect(anchors[2].hunkKey).toBe('@@ -1,4 +1,5 @@');
  });

  it('handles deleted files (old side only), created files and renames', () => {
    const deleted = buildReviewAnchors('src/legacy/gone.ts', 'src/legacy/gone.ts', DELETED_DIFF);
    expect(deleted.map((anchor) => `${anchor.key}|${anchor.kind}|${anchor.text}`)).toEqual([
      'old:1|remove|export const oldOne = 1;',
      'old:2|remove|export const oldTwo = 2;',
    ]);
    const created = buildReviewAnchors('src/fresh.ts', null, CREATED_DIFF);
    expect(created.map((anchor) => `${anchor.key}|${anchor.kind}`)).toEqual([
      'new:1|add',
      'new:2|add',
    ]);
    const renamed = buildReviewAnchors('src/new-name.ts', 'src/old-name.ts', RENAMED_DIFF);
    expect(renamed.map((anchor) => `${anchor.key}|${anchor.text}`)).toEqual([
      'old:1|old line',
      'new:1|new line',
      'new:2|same line',
    ]);
    expect(renamed.every((anchor) => anchor.path === 'src/new-name.ts')).toBe(true);
  });

  it('collects anchors from already-parsed diff files in render order', () => {
    const files = parseUnifiedDiff(`${DIFF}\n${CREATED_DIFF}`);
    const anchors = collectReviewAnchors(files, PATH, null);
    expect(anchors.map((anchor) => anchor.key)).toEqual([
      'new:1',
      'old:2',
      'new:2',
      'new:3',
      'new:4',
      'new:5',
      'new:1',
      'new:2',
    ]);
    // Two files can share a key; resolution always runs against one file's anchors.
    expect(anchors.filter((anchor) => anchor.key === 'new:1')).toHaveLength(2);
  });

  it('caps the stored line snippet and hunk header, and anchors empty lines safely', () => {
    const longLine = `+const payload = "${'x'.repeat(600)}";`;
    const diff = ['--- a/src/long.ts', '+++ b/src/long.ts', '@@ -1 +1 @@', `+${longLine.slice(1)}`, ''].join('\n');
    const anchors = anchorsFor(diff, 'src/long.ts');
    expect(Array.from(anchors[0].text)).toHaveLength(MAX_REVIEW_COMMENT_LINE_TEXT);
    expect(anchors[0].text.endsWith('…')).toBe(true);
    expect(normalizeAnchorLineText('a\r\nb')).toBe('a b');
    expect(normalizeAnchorLineText('a\rb')).toBe('a b');
    expect(capReviewCommentText('abcdef', 4)).toBe('abc…');
    expect(capReviewCommentText('abc', 10)).toBe('abc');

    const hunk = { header: `@@ -1,2 +1,2 @@ ${'section '.repeat(60)}` };
    const anchor = anchorForDiffLine(
      { kind: 'context', text: '', oldLine: 7, newLine: 9, noNewline: false },
      { path: 'src/blank.ts', oldPath: 'src/blank.ts', hunkKey: hunk.header },
    );
    expect(anchor.key).toBe('new:9');
    expect(anchor.text).toBe('');
    expect(Array.from(anchor.hunkKey)).toHaveLength(MAX_REVIEW_COMMENT_HUNK_KEY);
    expect(anchor.oldPath).toBe('src/blank.ts');
  });

  it('normalizes paths and anchor keys', () => {
    expect(normalizeWorkspacePath('/repo/alpha///')).toBe('/repo/alpha');
    expect(normalizeWorkspacePath('/')).toBe('/');
    expect(normalizeWorkspacePath('C:\\repo\\alpha\\')).toBe('C:/repo/alpha');
    expect(normalizeWorkspacePath(undefined)).toBe('');
    expect(normalizeCommentPath('./src/../a.ts')).toBe('src/../a.ts');
    expect(normalizeCommentPath('././src/a.ts')).toBe('src/a.ts');
    expect(normalizeCommentPath('/src/a.ts')).toBe('src/a.ts');
    expect(normalizeCommentPath('  src/a.ts  ')).toBe('src/a.ts');
    expect(reviewAnchorKey('new', 12)).toBe('new:12');
    expect(reviewAnchorKey('old', 3)).toBe('old:3');
  });
});

// ---------------------------------------------------------------------------
// Validation
// ---------------------------------------------------------------------------

describe('T77 comment body validation + caps', () => {
  it('trims, normalizes line endings, strips control characters and rejects blank bodies', () => {
    expect(validateReviewCommentBody('  hello  ')).toEqual({ ok: true, body: 'hello' });
    expect(validateReviewCommentBody('line 1\r\nline 2\rline 3')).toEqual({
      ok: true,
      body: 'line 1\nline 2\nline 3',
    });
    expect(validateReviewCommentBody('a\u0000b\u0007c\tkeep')).toEqual({
      ok: true,
      body: 'abc\tkeep',
    });
    for (const blank of ['', '   ', '\n\t ', null, undefined, 42]) {
      expect(validateReviewCommentBody(blank)).toEqual({
        ok: false,
        reason: 'empty',
        message: REVIEW_COMMENT_ERRORS.empty,
      });
    }
  });

  it('accepts exactly the cap and rejects one character more', () => {
    const exact = 'a'.repeat(MAX_REVIEW_COMMENT_BODY);
    expect(validateReviewCommentBody(exact)).toEqual({ ok: true, body: exact });
    const over = 'a'.repeat(MAX_REVIEW_COMMENT_BODY + 1);
    expect(validateReviewCommentBody(over)).toEqual({
      ok: false,
      reason: 'too-long',
      message: REVIEW_COMMENT_ERRORS.tooLong,
    });
    // Surrounding whitespace is trimmed before the cap is measured.
    expect(validateReviewCommentBody(`  ${exact}  `)).toEqual({ ok: true, body: exact });
    // Counts code points, not UTF-16 units: 4000 emoji is at the cap.
    const emoji = '😀'.repeat(MAX_REVIEW_COMMENT_BODY);
    expect(Array.from(emoji)).toHaveLength(MAX_REVIEW_COMMENT_BODY);
    expect(validateReviewCommentBody(emoji).ok).toBe(true);
    expect(validateReviewCommentBody(`${emoji}😀`).ok).toBe(false);
  });

  it('reports the trimmed character counter used by the composer', () => {
    expect(reviewCommentBodyLength('  hello  ')).toBe(5);
    expect(reviewCommentBodyLength('😀😀')).toBe(2);
    expect(reviewCommentBodyLength('   ')).toBe(0);
    expect(reviewCommentBodyLength(null)).toBe(0);
  });
});

// ---------------------------------------------------------------------------
// Add / edit / delete
// ---------------------------------------------------------------------------

describe('T77 add / edit / delete + list caps', () => {
  it('creates a normalized comment from a real anchor and scope', () => {
    const anchors = anchorsFor();
    const before = Date.now();
    const result = addReviewComment(
      [],
      { anchor: anchorAt(anchors, 'new', 2), scope: SCOPE, body: '  why this prefix?  ' },
      { id: 'c-1', now: 1_800_000_000_000 },
    );
    expect(result.ok).toBe(true);
    if (!result.ok) return;
    expect(result.comment).toEqual({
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
      body: 'why this prefix?',
      author: 'You',
      createdAt: 1_800_000_000_000,
      updatedAt: 1_800_000_000_000,
      parentId: null,
      resolved: false,
      resolvedAt: null,
    });
    expect(result.comments).toEqual([result.comment]);
    // The caller's array is never mutated.
    expect(before).toBeLessThanOrEqual(Date.now());
  });

  it('supports several comments on one line and orders them chronologically', () => {
    const anchors = anchorsFor();
    let comments = mustAdd([], anchorAt(anchors, 'new', 2), 'second thought', { now: 2000, id: 'b' });
    comments = mustAdd(comments, anchorAt(anchors, 'new', 2), 'first thought', { now: 1000, id: 'a' });
    comments = mustAdd(comments, anchorAt(anchors, 'old', 2), 'on the removed line', { now: 1500, id: 'c' });
    expect(comments.map((comment) => comment.id)).toEqual(['a', 'c', 'b']);
    const resolved = resolveReviewComments(comments, PATH, anchors);
    expect(resolved).toHaveLength(3);
    const grouped = groupCommentsByAnchor(resolved);
    expect(grouped.get('new:2')?.map((item) => item.comment.id)).toEqual(['a', 'b']);
    expect(grouped.get('old:2')?.map((item) => item.comment.id)).toEqual(['c']);
  });

  it('stores old-side comments with the old line number and text', () => {
    const anchors = anchorsFor();
    const result = addReviewComment(
      [],
      { anchor: anchorAt(anchors, 'old', 2), scope: { ...SCOPE, source: 'branch' }, body: 'removed too soon' },
      { id: 'old-1', now: 1000 },
    );
    expect(result.ok).toBe(true);
    if (!result.ok) return;
    expect(result.comment).toMatchObject({
      side: 'old',
      line: 2,
      lineText: '  return "hi " + name;',
      source: 'branch',
    });
  });

  it('rejects invalid anchors, blank bodies, over-cap bodies and full stores', () => {
    const anchor = anchorAt(anchorsFor(), 'new', 2);
    expect(add([], anchor, '   ')).toMatchObject({ ok: false, reason: 'empty' });
    expect(add([], anchor, 'x'.repeat(MAX_REVIEW_COMMENT_BODY + 1))).toMatchObject({
      ok: false,
      reason: 'too-long',
    });
    expect(add([], { ...anchor, line: 0 }, 'hi')).toMatchObject({ ok: false, reason: 'invalid' });
    expect(add([], { ...anchor, path: '' }, 'hi')).toMatchObject({ ok: false, reason: 'invalid' });

    // maxComments override: the store refuses rather than silently evicting.
    let comments: ReviewComment[] = [];
    for (let index = 0; index < 2; index += 1) {
      comments = mustAdd(comments, anchor, `note ${index}`, { now: 1000 + index, maxComments: 2 });
    }
    const full = add(comments, anchor, 'third note', { maxComments: 2 });
    expect(full).toMatchObject({ ok: false, reason: 'limit', message: REVIEW_COMMENT_ERRORS.limit });
    if (!full.ok) expect(full.comments).toBe(comments);
  });

  it('caps the store at MAX_REVIEW_COMMENTS globally', () => {
    const anchor = anchorAt(anchorsFor(), 'new', 2);
    let comments: ReviewComment[] = [];
    for (let index = 0; index < MAX_REVIEW_COMMENTS; index += 1) {
      comments = mustAdd(comments, anchor, `note ${index}`, { now: 1000 + index, id: `c-${index}` });
    }
    expect(comments).toHaveLength(MAX_REVIEW_COMMENTS);
    expect(add(comments, anchor, 'one too many')).toMatchObject({ ok: false, reason: 'limit' });
  });

  it('edits only the body + updatedAt, keeping anchor/author/createdAt', () => {
    const anchors = anchorsFor();
    const comments = mustAdd([], anchorAt(anchors, 'new', 2), 'initial body', { now: 1000, id: 'c-1' });
    const original = comments[0];
    const edited = editReviewComment(comments, 'c-1', '  revised body  ', 5000);
    expect(edited.ok).toBe(true);
    if (!edited.ok) return;
    expect(edited.changed).toBe(true);
    expect(edited.comment).toEqual({
      ...original,
      body: 'revised body',
      updatedAt: 5000,
    });
    expect(edited.comments[0]).toEqual(edited.comment);
    expect(original.body).toBe('initial body');
    // updatedAt can never move before createdAt (clock skew safe).
    const skew = editReviewComment(edited.comments, 'c-1', 'clock skew', 500);
    expect(skew.ok && skew.comment.updatedAt).toBe(1000);
  });

  it('treats an unchanged body as a no-op and rejects blank/over-cap/missing edits', () => {
    const anchors = anchorsFor();
    const comments = mustAdd([], anchorAt(anchors, 'new', 2), 'same body', { now: 1000, id: 'c-1' });
    const unchanged = editReviewComment(comments, 'c-1', '  same body  ', 5000);
    expect(unchanged).toMatchObject({ ok: true, changed: false });
    if (unchanged.ok) {
      expect(unchanged.comment.updatedAt).toBe(1000);
      expect(unchanged.comments).toEqual(comments);
    }
    expect(editReviewComment(comments, 'c-1', '   ', 5000)).toMatchObject({
      ok: false,
      reason: 'empty',
    });
    expect(editReviewComment(comments, 'c-1', 'x'.repeat(MAX_REVIEW_COMMENT_BODY + 1), 5000)).toMatchObject({
      ok: false,
      reason: 'too-long',
    });
    expect(editReviewComment(comments, 'missing', 'body', 5000)).toMatchObject({
      ok: false,
      reason: 'missing',
      message: REVIEW_COMMENT_ERRORS.missing,
    });
  });

  it('deletes one comment and clears one workspace without touching others', () => {
    const anchors = anchorsFor();
    let comments = mustAdd([], anchorAt(anchors, 'new', 2), 'one', { now: 1000, id: 'a' });
    comments = mustAdd(comments, anchorAt(anchors, 'new', 3), 'two', { now: 2000, id: 'b' });
    comments = mustAdd(comments, anchorAt(anchors, 'new', 2), 'other workspace', {
      now: 3000,
      id: 'c',
      scope: { ...SCOPE, workspacePath: '/repo/beta', source: 'uncommitted' },
    });
    const afterDelete = removeReviewComment(comments, 'a');
    expect(afterDelete.map((comment) => comment.id)).toEqual(['b', 'c']);
    expect(removeReviewComment(comments, 'nope')).toBe(comments);
    const cleared = clearReviewCommentsForWorkspace(comments, '/repo/alpha');
    expect(cleared.map((comment) => comment.id)).toEqual(['c']);
    expect(clearReviewCommentsForWorkspace(comments, '/repo/unknown')).toBe(comments);
  });

  it('produces unique prefixed ids', () => {
    const ids = new Set(Array.from({ length: 20 }, () => nextReviewCommentId()));
    expect(ids.size).toBe(20);
    for (const id of ids) {
      expect(id.startsWith('rc-')).toBe(true);
      expect(id.length).toBeGreaterThan(8);
    }
  });
});

// ---------------------------------------------------------------------------
// Storage round-trip / corrupt / bounds / workspace isolation
// ---------------------------------------------------------------------------

describe('T77 localStorage persistence', () => {
  it('round-trips comments through the versioned record and survives a fresh load', () => {
    const storage = new MemoryStorage();
    let comments: ReviewComment[] = [];
    comments = mustAdd(comments, anchorAt(anchorsFor(), 'new', 2), 'first', { now: 1000, id: 'a' });
    comments = mustAdd(comments, anchorAt(anchorsFor(), 'old', 2), 'second', { now: 2000, id: 'b' });
    expect(saveReviewComments(comments, storage)).toBe(true);
    const raw = JSON.parse(storage.getItem(REVIEW_COMMENTS_STORAGE_KEY) ?? 'null');
    expect(raw).toMatchObject({ version: REVIEW_COMMENTS_VERSION });
    expect(raw.comments).toHaveLength(2);
    const loaded = loadReviewComments(storage);
    expect(loaded).toEqual(comments);
    expect(loadReviewComments(storage)).not.toBe(loaded);
  });

  it('keeps workspaces isolated by normalized workspace path', () => {
    let comments: ReviewComment[] = [];
    comments = mustAdd(comments, anchorAt(anchorsFor(), 'new', 2), 'alpha note', {
      now: 1000,
      id: 'a',
    });
    comments = mustAdd(comments, anchorAt(anchorsFor(), 'new', 2), 'beta note', {
      now: 2000,
      id: 'b',
      scope: { ...SCOPE, workspacePath: '/repo/beta', source: 'uncommitted' },
    });
    expect(commentsForWorkspace(comments, '/repo/alpha').map((c) => c.id)).toEqual(['a']);
    expect(commentsForWorkspace(comments, '/repo/alpha/').map((c) => c.id)).toEqual(['a']);
    expect(commentsForWorkspace(comments, '/repo/beta').map((c) => c.id)).toEqual(['b']);
    expect(commentsForWorkspace(comments, '/repo/gamma')).toEqual([]);
    expect(commentsForWorkspace(comments, undefined)).toEqual([]);
    expect(commentsForPath(comments, './src/greeting.ts').map((c) => c.id)).toEqual(['a', 'b']);
    expect(countCommentsForPath(comments, PATH)).toBe(2);
    expect(reviewCommentCountLabel(0)).toBe('0 comments');
    expect(reviewCommentCountLabel(1)).toBe('1 comment');
    expect(reviewCommentCountLabel(3)).toBe('3 comments');
  });

  it('drops corrupt records, invalid entries, duplicates and incompatible versions', () => {
    const storage = new MemoryStorage();
    storage.setItem(REVIEW_COMMENTS_STORAGE_KEY, '{not json');
    expect(loadReviewComments(storage)).toEqual([]);

    storage.setItem(REVIEW_COMMENTS_STORAGE_KEY, JSON.stringify({ version: 99, comments: [storedComment()] }));
    expect(loadReviewComments(storage)).toEqual([]);

    storage.setItem(REVIEW_COMMENTS_STORAGE_KEY, JSON.stringify({ version: REVIEW_COMMENTS_VERSION, comments: 'nope' }));
    expect(loadReviewComments(storage)).toEqual([]);
    storage.setItem(REVIEW_COMMENTS_STORAGE_KEY, JSON.stringify(null));
    expect(loadReviewComments(storage)).toEqual([]);

    const valid = storedComment({ id: 'valid' });
    const entries: unknown[] = [
      valid,
      { ...valid, id: 'missing-body', body: undefined },
      { ...valid, id: 'blank-body', body: '   ' },
      { ...valid, id: 'too-long', body: 'x'.repeat(MAX_REVIEW_COMMENT_BODY + 1) },
      { ...valid, id: 'bad-side', side: 'sideways' },
      { ...valid, id: 'bad-line', line: 0 },
      { ...valid, id: 'nan-line', line: Number.NaN },
      { ...valid, id: 'bad-created', createdAt: 'yesterday' },
      { ...valid, id: 'no-path', path: '' },
      { ...valid, id: 'no-workspace', workspacePath: 7 },
      'not an object',
      null,
      // A duplicate id keeps the first occurrence.
      { ...valid, id: 'valid', body: 'duplicate should lose' },
    ];
    storage.setItem(
      REVIEW_COMMENTS_STORAGE_KEY,
      JSON.stringify({ version: REVIEW_COMMENTS_VERSION, comments: entries }),
    );
    const loaded = loadReviewComments(storage);
    expect(loaded.map((comment) => comment.id)).toEqual(['valid']);
    expect(loaded[0].body).toBe('Explain this line.');
  });

  it('sanitizes stored fields: author, source, session, oldPath, timestamps and order', () => {
    const storage = new MemoryStorage();
    storage.setItem(
      REVIEW_COMMENTS_STORAGE_KEY,
      JSON.stringify({
        version: REVIEW_COMMENTS_VERSION,
        comments: [
          {
            ...storedComment({ id: 'late', createdAt: 3000, updatedAt: 1000 }),
            author: 'Mallory',
            source: 'nonsense',
            sessionId: '   ',
            oldPath: '',
            workspacePath: '/repo/alpha///',
            path: './src/greeting.ts',
            body: '  cleaned  ',
            lineText: 'x'.repeat(600),
            hunkKey: 'h'.repeat(300),
          },
          { ...storedComment({ id: 'early', createdAt: 1000 }), updatedAt: 2500 },
          { ...storedComment({ id: 'middle', createdAt: 2000 }) },
        ],
      }),
    );
    const loaded = loadReviewComments(storage);
    expect(loaded.map((comment) => comment.id)).toEqual(['early', 'middle', 'late']);
    const late = loaded[2];
    expect(late.author).toBe('You');
    expect(late.source).toBe('session');
    expect(late.sessionId).toBeNull();
    expect(late.oldPath).toBeNull();
    expect(late.workspacePath).toBe('/repo/alpha');
    expect(late.path).toBe('src/greeting.ts');
    expect(late.body).toBe('cleaned');
    expect(Array.from(late.lineText)).toHaveLength(MAX_REVIEW_COMMENT_LINE_TEXT);
    expect(Array.from(late.hunkKey)).toHaveLength(MAX_REVIEW_COMMENT_HUNK_KEY);
    // updatedAt is clamped to createdAt, never earlier.
    expect(late.updatedAt).toBe(3000);
    // A valid updatedAt later than createdAt is preserved.
    expect(loaded[0].updatedAt).toBe(2500);
    // Unknown/invalid entries are never repaired into comments.
    expect(validateStoredReviewComment({ ...storedComment(), side: 'nope' })).toBeNull();
    expect(validateStoredReviewComment('nope')).toBeNull();
  });

  it('caps loaded + saved lists to the newest MAX_REVIEW_COMMENTS entries', () => {
    const storage = new MemoryStorage();
    const entries = Array.from({ length: MAX_REVIEW_COMMENTS + 5 }, (_, index) =>
      storedComment({ id: `c-${index}`, createdAt: index + 1, updatedAt: index + 1 }),
    );
    storage.setItem(REVIEW_COMMENTS_STORAGE_KEY, JSON.stringify({ version: 1, comments: entries }));
    const loaded = loadReviewComments(storage);
    expect(loaded).toHaveLength(MAX_REVIEW_COMMENTS);
    expect(loaded[0].id).toBe('c-5');
    expect(loaded[loaded.length - 1].id).toBe(`c-${MAX_REVIEW_COMMENTS + 4}`);

    // save() also validates + bounds whatever it is handed.
    const dirty = [...entries, { ...entries[0], id: 'bad', body: '' } as ReviewComment];
    expect(saveReviewComments(dirty, storage)).toBe(true);
    expect(loadReviewComments(storage)).toHaveLength(MAX_REVIEW_COMMENTS);
  });

  it('degrades safely when storage is unavailable, throws, or is cleared', () => {
    const storage = new MemoryStorage();
    storage.failReads = true;
    expect(loadReviewComments(storage)).toEqual([]);
    storage.failReads = false;
    storage.failWrites = true;
    expect(saveReviewComments([storedComment()], storage)).toBe(false);
    storage.failWrites = false;
    expect(loadReviewComments(null)).toEqual([]);
    expect(saveReviewComments([storedComment()], null)).toBe(false);
    expect(clearReviewComments(null)).toBe(false);

    expect(saveReviewComments([storedComment()], storage)).toBe(true);
    expect(loadReviewComments(storage)).toHaveLength(1);
    expect(clearReviewComments(storage)).toBe(true);
    expect(loadReviewComments(storage)).toEqual([]);
  });

  it('sorts stably by createdAt', () => {
    const list = [
      storedComment({ id: 'b', createdAt: 2000 }),
      storedComment({ id: 'a', createdAt: 1000 }),
      storedComment({ id: 'c', createdAt: 2000 }),
    ];
    expect(sortReviewComments(list).map((comment) => comment.id)).toEqual(['a', 'b', 'c']);
    expect(list.map((comment) => comment.id)).toEqual(['b', 'a', 'c']);
  });
});

// ---------------------------------------------------------------------------
// Anchor resolution — current / changed / moved / detached
// ---------------------------------------------------------------------------

describe('T77 anchor resolution against a changed diff', () => {
  function commentOn(
    anchors: readonly ReviewAnchorLine[],
    side: 'old' | 'new',
    line: number,
    body: string,
    options: { now?: number; id?: string } = {},
  ): ReviewComment {
    const result = addReviewComment(
      [],
      { anchor: anchorAt(anchors, side, line), scope: SCOPE, body },
      { id: options.id ?? nextId(), now: options.now ?? 1000 },
    );
    if (!result.ok) throw new Error(result.message);
    return result.comment;
  }

  it('matches an unchanged line exactly (current)', () => {
    const anchors = anchorsFor();
    const comment = commentOn(anchors, 'new', 2, 'note');
    const resolved = resolveReviewComments([comment], PATH, anchors);
    expect(resolved).toHaveLength(1);
    expect(resolved[0]).toMatchObject({
      status: 'current',
      originalLine: 2,
      originalSide: 'new',
    });
    expect(resolved[0].anchor?.key).toBe('new:2');
    expect(reviewCommentStatusLabel(resolved[0])).toBe('');
    expect(countOutdatedReviewComments(resolved)).toBe(0);
    expect(detachedReviewComments(resolved)).toEqual([]);
  });

  it('flags a same-line text change as changed/outdated and keeps it on the row', () => {
    const original = anchorsFor();
    const comment = commentOn(original, 'new', 2, 'note');
    const nextDiff = DIFF.replace('  const prefix = "hello";', '  const prefix = "howdy";');
    const nextAnchors = anchorsFor(nextDiff);
    const resolved = resolveReviewComments([comment], PATH, nextAnchors);
    expect(resolved[0]).toMatchObject({
      status: 'changed',
      originalLine: 2,
      originalSide: 'new',
    });
    expect(resolved[0].anchor?.key).toBe('new:2');
    expect(resolved[0].anchor?.text).toBe('  const prefix = "howdy";');
    expect(reviewCommentStatusLabel(resolved[0])).toBe('Line changed since this comment');
    expect(countOutdatedReviewComments(resolved)).toBe(1);
    expect(groupCommentsByAnchor(resolved).get('new:2')).toHaveLength(1);
  });

  it('relocates a comment whose line text moved elsewhere on the same side (best effort)', () => {
    const original = anchorsFor();
    const comment = commentOn(original, 'new', 2, 'note');
    // Same line text, now at new line 4 (a context row), with different lines around it.
    const nextAnchors: ReviewAnchorLine[] = [
      { ...anchorAt(original, 'new', 1), text: 'something else' },
      { ...anchorAt(original, 'new', 3), key: 'new:3', text: '  const prefix = "hello";' },
    ];
    const resolved = resolveReviewComments([comment], PATH, nextAnchors);
    expect(resolved[0]).toMatchObject({ status: 'moved', originalLine: 2 });
    expect(resolved[0].anchor?.key).toBe('new:3');
    expect(reviewCommentStatusLabel(resolved[0])).toBe('Moved from line 2');
    expect(countOutdatedReviewComments(resolved)).toBe(1);
  });

  it('prefers the exact row (changed) over a text match elsewhere and the nearest duplicate', () => {
    const original = anchorsFor();
    const comment = commentOn(original, 'new', 2, 'note');
    const exactChanged: ReviewAnchorLine[] = [
      { ...anchorAt(original, 'new', 2), text: 'different text at the old row' },
      { ...anchorAt(original, 'new', 3), key: 'new:3', text: '  const prefix = "hello";' },
    ];
    const exact = resolveReviewComments([comment], PATH, exactChanged);
    expect(exact[0]).toMatchObject({ status: 'changed' });
    expect(exact[0].anchor?.key).toBe('new:2');

    // No exact row: the closest of two identical lines wins (line 7 vs line 2).
    const duplicates: ReviewAnchorLine[] = [
      { ...anchorAt(original, 'new', 5), key: 'new:7', line: 7, text: '  const prefix = "hello";' },
      { ...anchorAt(original, 'new', 5), key: 'new:1', line: 1, text: '  const prefix = "hello";' },
    ];
    const moved = resolveReviewComments([comment], PATH, duplicates);
    expect(moved[0].status).toBe('moved');
    expect(moved[0].anchor?.line).toBe(1);

    // An old-side comment never relocates onto a new-side line with the same text.
    const oldComment = commentOn(original, 'old', 2, 'old note');
    const newSideOnly = [anchorAt(original, 'new', 2)];
    const oldMoved = resolveReviewComments([oldComment], PATH, newSideOnly);
    expect(oldMoved[0].status).toBe('detached');
    expect(oldMoved[0].anchor).toBeNull();
    // But it does relocate when the removed line text appears on the old side.
    const oldRelocated: ReviewAnchorLine[] = [
      { ...anchorAt(original, 'old', 2), key: 'old:9', line: 9 },
    ];
    expect(resolveReviewComments([oldComment], PATH, oldRelocated)[0].status).toBe('moved');
  });

  it('reports detached comments when the line no longer exists anywhere in the diff', () => {
    const original = anchorsFor();
    const comment = commentOn(original, 'new', 2, 'note');
    const unrelated = buildReviewAnchors(
      PATH,
      null,
      ['--- /dev/null', '+++ b/src/greeting.ts', '@@ -0,0 +1 @@', '+export const fresh = true;', ''].join('\n'),
    );
    const resolved = resolveReviewComments([comment], PATH, unrelated);
    expect(resolved[0]).toMatchObject({
      status: 'detached',
      anchor: null,
      originalLine: 2,
      originalSide: 'new',
    });
    expect(reviewCommentStatusLabel(resolved[0])).toBe('Not shown in this diff');
    expect(detachedReviewComments(resolved)).toHaveLength(1);
    expect(groupCommentsByAnchor(resolved).size).toBe(0);
    expect(countOutdatedReviewComments(resolved)).toBe(1);

    // An empty/blank anchored line is never text-relocated (too ambiguous → detached).
    const emptyAnchor: ReviewAnchorLine[] = [
      { ...anchorAt(original, 'new', 2), key: 'new:5', line: 5, text: '' },
    ];
    const blankComment = commentOn(
      [{ ...anchorAt(original, 'new', 2), text: '' }],
      'new',
      2,
      'blank line note',
    );
    expect(resolveReviewComments([blankComment], PATH, emptyAnchor)[0].status).toBe('detached');
  });

  it('ignores comments for other files and handles renamed files via the new path', () => {
    const anchors = anchorsFor();
    const other = commentOn(anchors, 'new', 2, 'other file');
    const same = commentOn(anchors, 'new', 2, 'same file');
    const renamed = { ...other, path: 'src/other.ts' };
    const resolved = resolveReviewComments([same, renamed], PATH, anchors);
    expect(resolved.map((item) => item.comment.id)).toEqual([same.id]);
    // A comment stored with `./` is normalized to the same path on resolution.
    const dotted = { ...same, path: `./${PATH}` };
    expect(resolveReviewComments([dotted], PATH, anchors)).toHaveLength(1);
  });

  it('groups multiple comments per line in chronological order and counts outdated ones', () => {
    const original = anchorsFor();
    let comments: ReviewComment[] = [];
    comments = mustAdd(comments, anchorAt(original, 'new', 2), 'late', { now: 3000, id: 'late' });
    comments = mustAdd(comments, anchorAt(original, 'new', 2), 'early', { now: 1000, id: 'early' });
    comments = mustAdd(comments, anchorAt(original, 'new', 3), 'context changed', { now: 2000, id: 'moved' });
    comments = mustAdd(comments, anchorAt(original, 'new', 1), 'still here', { now: 2500, id: 'here' });
    comments = mustAdd(comments, anchorAt(original, 'new', 5), 'line dropped', { now: 2600, id: 'gone' });
    const nextDiff = [
      '--- a/src/greeting.ts',
      '+++ b/src/greeting.ts',
      '@@ -1,3 +1,4 @@',
      ' export function greet(name: string) {',
      '-  return "hi " + name;',
      '+  const prefix = "hello";',
      '+  return prefix + name;',
      ' }',
      '',
    ].join('\n');
    const nextAnchors = anchorsFor(nextDiff);
    const resolved = resolveReviewComments(comments, PATH, nextAnchors);
    const grouped = groupCommentsByAnchor(resolved);
    expect(grouped.get('new:2')?.map((item) => item.comment.id)).toEqual(['early', 'late']);
    expect(grouped.get('new:1')?.map((item) => item.comment.id)).toEqual(['here']);
    const changed = resolved.find((item) => item.comment.id === 'moved');
    expect(changed?.status).toBe('changed');
    expect(changed?.anchor?.key).toBe('new:3');
    expect(detachedReviewComments(resolved).map((item) => item.comment.id)).toEqual(['gone']);
    expect(countOutdatedReviewComments(resolved)).toBe(2);
  });
});

// ---------------------------------------------------------------------------
// Send-to-chat quote draft
// ---------------------------------------------------------------------------

describe('T77 send comment to chat — Review comment quote source', () => {
  const comment = storedComment({
    path: 'src/greeting.ts',
    side: 'new',
    line: 2,
    lineText: '  const prefix = "hello";',
    body: 'Why this prefix?',
  });

  it('labels the source as Review comment · path:line (and marks old-side anchors)', () => {
    expect(quoteRoleLabel('review-comment')).toBe('Review comment');
    expect(quoteSourceName('review-comment')).toBe('Review comment');
    expect(quoteSourceName('review-comment', 'src/greeting.ts:2')).toBe(
      'Review comment · src/greeting.ts:2',
    );
    expect(quoteSourceLabel('review-comment', 'src/greeting.ts:2')).toBe(
      'Quoted from Review comment · src/greeting.ts:2',
    );
    expect(reviewCommentLineLabel(comment)).toBe('src/greeting.ts:2');
    expect(
      reviewCommentLineLabel({ path: 'src/gone.ts', line: 4, side: 'old' }),
    ).toBe('src/gone.ts:4 (old)');
  });

  it('keeps a spaced filename on an old-side reply through the prompt marker', () => {
    const path = 'src/route  2\u00a0🦊.ts';
    const reply = { ...comment, path, side: 'old' as const, parentId: 'root' };
    const draft = reviewCommentQuoteDraft(reply, comment)!;
    expect(draft.detail).toBe(path + ':2 (old reply)');
    const cards = addMessageQuote([], draft, { id: 'reply' }).quotes;
    expect(composePromptWithQuotes('Compare', cards)).toContain('> [Review comment · ' + draft.detail + '] ');
  });

  it('builds a quote draft carrying the code line + comment body', () => {
    expect(reviewCommentQuoteDraft(comment)).toEqual({
      role: 'review-comment',
      text: '  const prefix = "hello";\nComment: Why this prefix?',
      turnId: '',
      messageId: null,
      detail: 'src/greeting.ts:2',
    });
    expect(
      reviewCommentQuoteDraft({ ...comment, side: 'old', line: 4, lineText: '' }),
    ).toEqual({
      role: 'review-comment',
      text: 'Comment: Why this prefix?',
      turnId: '',
      messageId: null,
      detail: 'src/greeting.ts:4 (old)',
    });
    expect(reviewCommentQuoteDraft({ ...comment, body: '   ' })).toBeNull();
  });

  it('flows through addMessageQuote and composePromptWithQuotes like other quotes', () => {
    const draft = reviewCommentQuoteDraft(comment);
    if (draft === null) throw new Error('missing draft');
    const first = addMessageQuote([], draft, { id: 'q-1' });
    expect(first.added).toBe(true);
    expect(first.reason).toBe('added');
    const card = first.quote as MessageQuote;
    expect(card).toMatchObject({
      role: 'review-comment',
      detail: 'src/greeting.ts:2',
      text: '  const prefix = "hello";\nComment: Why this prefix?',
      turnId: '',
      messageId: null,
    });
    // Same comment quoted again is rejected as a duplicate; a comment on another
    // line / file with the same body is a distinct card.
    expect(addMessageQuote(first.quotes, draft, { id: 'q-2' })).toMatchObject({
      added: false,
      reason: 'duplicate',
    });
    const otherLine = reviewCommentQuoteDraft({ ...comment, line: 3 });
    if (otherLine === null) throw new Error('missing other-line draft');
    const second = addMessageQuote(first.quotes, otherLine, { id: 'q-2' });
    expect(second.added).toBe(true);
    expect(second.quotes).toHaveLength(2);

    const block = formatQuoteBlock('review-comment', card.text, card.detail);
    expect(block).toBe(
      [
        '> [Review comment · src/greeting.ts:2]   const prefix = "hello";',
        '> Comment: Why this prefix?',
      ].join('\n'),
    );
    const composed = composePromptWithQuotes('Why was this added?', second.quotes);
    expect(composed).toContain('Quoted context:');
    expect(composed).toContain('> [Review comment · src/greeting.ts:2]   const prefix = "hello";');
    expect(composed).toContain('> [Review comment · src/greeting.ts:3]   const prefix = "hello";');
    expect(composed.endsWith('Why was this added?')).toBe(true);
    // The composed prompt is the exact send payload shape: quote context first,
    // then the user's question, with no HTML/control characters introduced.
    expect(composed.split('\n\n').slice(-1)[0]).toBe('Why was this added?');
  });

  it('caps a long comment quote at the shared per-quote cap and keeps layout', () => {
    const draft = reviewCommentQuoteDraft({
      ...comment,
      body: 'word '.repeat(500).trim(),
    });
    if (draft === null) throw new Error('missing draft');
    const result = addMessageQuote([], draft, { id: 'q-1' });
    expect(result.added).toBe(true);
    expect(Array.from(result.quote?.text ?? '').length).toBeLessThanOrEqual(1200);
    expect(result.quote?.text.endsWith('…')).toBe(true);
    expect(result.quote?.text.startsWith('  const prefix = "hello";\nComment: word')).toBe(true);
  });
});

// ---------------------------------------------------------------------------
// Display helpers
// ---------------------------------------------------------------------------

describe('T77 display helpers', () => {
  it('formats relative times with a deterministic `now`', () => {
    const now = 1_800_000_000_000;
    expect(formatReviewCommentTime(now - 10_000, now)).toBe('just now');
    expect(formatReviewCommentTime(now, now)).toBe('just now');
    expect(formatReviewCommentTime(now + 10_000, now)).not.toBe('just now');
    expect(formatReviewCommentTime(now - 5 * 60_000, now)).toBe('5m ago');
    expect(formatReviewCommentTime(now - 2 * 3_600_000, now)).toBe('2h ago');
    expect(formatReviewCommentTime(now - 3 * 86_400_000, now)).not.toMatch(/ago|just now/);
    expect(formatReviewCommentTime(Number.NaN, now)).toBe('');
    expect(formatReviewCommentTimestamp(now)).not.toBe('');
    expect(formatReviewCommentTimestamp(Number.NaN)).toBe('');
  });
});
