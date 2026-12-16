// T77 — inline review line comments (local-only annotations on Review diffs).
//
// A review comment is anchored to a real diff line: workspace + path + side
// (`old` / `new`) + line number, plus the exact line text it was written
// against. Comments are stored only in this device's `localStorage` under one
// bounded, validated record (key `truongcode.ui.reviewComments.v1`, max 200
// comments, body ≤ 4000 characters) and are scoped per workspace path. They are
// NOT OpenCode's full annotations system: nothing is shared/synced, there are
// no GitHub PR comments, replies, mentions or resolve state.
//
// Everything here is pure (plus the two tiny storage wrappers) so anchors,
// validation, caps, storage sanitising, outdated detection and the composer
// quote draft are unit-testable without React/DOM/Tauri. The DOM mapping lives
// in `ReviewDiff.tsx` / `ReviewPanel.tsx`.

import type { ReviewSource } from '../contract';
import {
  parseUnifiedDiff,
  type DiffFile,
  type DiffHunk,
  type DiffHunkLine,
  type DiffLineKind,
} from './diff';
import { normalizeQuoteDetail, type QuoteDraft } from './messageQuotes';
import { normalizeReviewSource } from './review';

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

/** Single localStorage key holding every workspace's review comments. */
export const REVIEW_COMMENTS_STORAGE_KEY = 'truongcode.ui.reviewComments.v1';
/** Stored schema version; records with another version are ignored (not guessed). */
export const REVIEW_COMMENTS_VERSION = 1;
/** Global bound on stored comments (across all workspaces on this device). */
export const MAX_REVIEW_COMMENTS = 200;
/** Character cap for one comment body (code points, after trimming). */
export const MAX_REVIEW_COMMENT_BODY = 4000;
/** Cap for the stored code-line snippet (`lineText`), including the ellipsis. */
export const MAX_REVIEW_COMMENT_LINE_TEXT = 400;
/** Cap for the stored hunk header (`hunkKey`). */
export const MAX_REVIEW_COMMENT_HUNK_KEY = 160;
/** Single local user — there is no account or identity layer. */
export const REVIEW_COMMENT_AUTHOR = 'You' as const;

/** The two diff sides a comment can anchor to. */
export type ReviewCommentSide = 'old' | 'new';
export const REVIEW_COMMENT_SIDES: readonly ReviewCommentSide[] = ['old', 'new'];

/** Fixed error copy (kept literal and short, per project copy rules). */
export const REVIEW_COMMENT_ERRORS = {
  empty: 'Write a comment first.',
  tooLong: `Comments are limited to ${MAX_REVIEW_COMMENT_BODY.toLocaleString('en-US')} characters.`,
  limit: `Comment limit reached (${MAX_REVIEW_COMMENTS}). Delete a comment to add another.`,
  missing: 'This comment no longer exists.',
  storage: 'Local storage is unavailable — comments in this tab will be lost on reload.',
} as const;

/** Ellipsis appended when a stored snippet is capped (never counted twice). */
const SNIPPET_ELLIPSIS = '…';

// ---------------------------------------------------------------------------
// Shape + anchors
// ---------------------------------------------------------------------------

/** One stored review comment (local-only, single local author). */
export interface ReviewComment {
  id: string;
  /** Normalized absolute workspace path this comment belongs to. */
  workspacePath: string;
  /** Session that was active when the comment was written (provenance only). */
  sessionId: string | null;
  /** Review source that was showing when the comment was written (provenance only). */
  source: ReviewSource;
  /** Current file path (Review row path, `/` separators). */
  path: string;
  /** Original path for a rename/deletion diff, when the review row knows one. */
  oldPath: string | null;
  /** Which side of the diff the line number refers to. */
  side: ReviewCommentSide;
  /** 1-based line number in `side`. */
  line: number;
  /** Exact code line when the comment was written (capped snippet). */
  lineText: string;
  /** Hunk header the line originally lived under (best-effort context). */
  hunkKey: string;
  body: string;
  author: typeof REVIEW_COMMENT_AUTHOR;
  createdAt: number;
  updatedAt: number;
}

/** A real diff line the UI can attach a comment to. */
export interface ReviewAnchorLine {
  /** Per-file row key: `new:12` / `old:4` (unique within one file's diff). */
  key: string;
  path: string;
  oldPath: string | null;
  side: ReviewCommentSide;
  line: number;
  /** Normalized/capped line text used for anchor matching. */
  text: string;
  kind: DiffLineKind;
  /** Capped hunk header (`@@ -1,3 +1,3 @@`). */
  hunkKey: string;
}

export interface ReviewAnchorMeta {
  path: string;
  oldPath?: string | null;
  hunkKey?: string | null;
}

export interface ReviewCommentScope {
  workspacePath: string;
  sessionId: string | null;
  source: ReviewSource;
}

/** Normalize an absolute workspace path for storage keys/comparison. */
export function normalizeWorkspacePath(raw: unknown): string {
  if (typeof raw !== 'string') return '';
  let value = raw.replace(/\\/g, '/').trim();
  while (value.length > 1 && value.endsWith('/')) value = value.slice(0, -1);
  return value;
}

/** Normalize a workspace-relative file path (`./src/a.ts` → `src/a.ts`). */
export function normalizeCommentPath(raw: unknown): string {
  if (typeof raw !== 'string') return '';
  let value = raw.replace(/\\/g, '/').trim();
  while (value.startsWith('./')) value = value.slice(2);
  while (value.length > 1 && value.startsWith('/')) value = value.slice(1);
  return value;
}

/** Cap `text` to `max` code points; append `…` when truncated. */
export function capReviewCommentText(text: string, max: number): string {
  const limit = Math.max(2, Number.isFinite(max) ? Math.trunc(max) : MAX_REVIEW_COMMENT_LINE_TEXT);
  const chars = Array.from(text);
  if (chars.length <= limit) return text;
  return `${chars.slice(0, limit - 1).join('').trimEnd()}${SNIPPET_ELLIPSIS}`;
}

/** Normalize one diff line's text into the stored/compared snippet. */
export function normalizeAnchorLineText(raw: unknown): string {
  if (typeof raw !== 'string') return '';
  // Anchored snippets are single-line; a stray CR/LF (corrupt storage or a
  // hand-written record) is flattened to a space rather than kept.
  return capReviewCommentText(
    raw.replace(/[\r\n]+/g, ' '),
    MAX_REVIEW_COMMENT_LINE_TEXT,
  );
}

/** Row key inside one file (`new:12`, `old:4`). */
export function reviewAnchorKey(side: ReviewCommentSide, line: number): string {
  return `${side}:${line}`;
}

/** Build the anchor for one parsed diff line. Context lines anchor to the new side. */
export function anchorForDiffLine(
  line: DiffHunkLine,
  meta: ReviewAnchorMeta,
): ReviewAnchorLine {
  // A context line exists on both sides; its rendered row has one marker, so it
  // is anchored to the new file's line number (the current code).
  const side: ReviewCommentSide = line.kind === 'remove' ? 'old' : 'new';
  const rawLine =
    side === 'old'
      ? (line.oldLine ?? line.newLine ?? 0)
      : (line.newLine ?? line.oldLine ?? 0);
  const lineNumber = Number.isFinite(rawLine) ? Math.max(0, Math.trunc(rawLine)) : 0;
  return {
    key: reviewAnchorKey(side, lineNumber),
    path: normalizeCommentPath(meta.path),
    oldPath: normalizeCommentPath(meta.oldPath) || null,
    side,
    line: lineNumber,
    text: normalizeAnchorLineText(line.text),
    kind: line.kind,
    hunkKey: capReviewCommentText(
      typeof meta.hunkKey === 'string' ? meta.hunkKey : '',
      MAX_REVIEW_COMMENT_HUNK_KEY,
    ),
  };
}

/** Collect every anchor in parse order for already-parsed diff files. */
export function collectReviewAnchors(
  files: readonly DiffFile[],
  path: string,
  oldPath?: string | null,
): ReviewAnchorLine[] {
  const anchors: ReviewAnchorLine[] = [];
  for (const file of files) {
    for (const hunk of file.hunks) {
      for (const line of hunk.lines) {
        anchors.push(anchorForDiffLine(line, { path, oldPath, hunkKey: hunk.header }));
      }
    }
  }
  return anchors;
}

/** Parse a unified diff and collect its line anchors in render order. */
export function buildReviewAnchors(
  path: string,
  oldPath: string | null | undefined,
  diff: string,
): ReviewAnchorLine[] {
  const files = parseUnifiedDiff(diff);
  return collectReviewAnchors(files, path, oldPath);
}

// ---------------------------------------------------------------------------
// Validation
// ---------------------------------------------------------------------------

export type ReviewCommentBodyReason = 'empty' | 'too-long';

export type ReviewCommentBodyResult =
  | { ok: true; body: string }
  | { ok: false; reason: ReviewCommentBodyReason; message: string };

/** Normalize a comment body: CRLF → LF, strip NUL/C0 controls (keep \n and \t). */
export function sanitizeCommentBody(raw: unknown): string {
  if (typeof raw !== 'string') return '';
  return raw
    .replace(/\r\n?/g, '\n')
    .replace(/[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f]/g, '')
    .trim();
}

/** Character (code point) length after sanitising, for the composer counter. */
export function reviewCommentBodyLength(raw: unknown): number {
  return Array.from(sanitizeCommentBody(raw)).length;
}

/**
 * Validate + normalize a comment body before saving: trimmed non-empty, at
 * most {@link MAX_REVIEW_COMMENT_BODY} code points. The trimmed body is
 * returned so callers persist exactly what the user will see.
 */
export function validateReviewCommentBody(raw: unknown): ReviewCommentBodyResult {
  const body = sanitizeCommentBody(raw);
  if (body.length === 0) {
    return { ok: false, reason: 'empty', message: REVIEW_COMMENT_ERRORS.empty };
  }
  if (Array.from(body).length > MAX_REVIEW_COMMENT_BODY) {
    return { ok: false, reason: 'too-long', message: REVIEW_COMMENT_ERRORS.tooLong };
  }
  return { ok: true, body };
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function normalizeSessionId(raw: unknown): string | null {
  return typeof raw === 'string' && raw.trim().length > 0 ? raw.trim() : null;
}

function normalizeTimestamp(raw: unknown): number | null {
  if (typeof raw !== 'number' || !Number.isFinite(raw) || raw < 0) return null;
  return Math.trunc(raw);
}

/**
 * Validate one untrusted record (from localStorage) into a canonical comment,
 * or return null when it is corrupt/incompatible. Corrupt entries are dropped,
 * never repaired with guessed defaults; body/snippet caps are enforced.
 */
export function validateStoredReviewComment(raw: unknown): ReviewComment | null {
  if (!isRecord(raw)) return null;
  if (typeof raw.id !== 'string') return null;
  const id = raw.id.trim();
  if (id.length === 0 || id.length > 200) return null;
  if (typeof raw.workspacePath !== 'string') return null;
  if (typeof raw.path !== 'string') return null;
  const path = normalizeCommentPath(raw.path);
  if (path.length === 0 || path.length > 1024) return null;
  if (raw.side !== 'old' && raw.side !== 'new') return null;
  if (typeof raw.line !== 'number' || !Number.isInteger(raw.line) || raw.line < 1 || raw.line > 100_000_000) {
    return null;
  }
  if (typeof raw.lineText !== 'string') return null;
  const lineText = normalizeAnchorLineText(raw.lineText);
  if (typeof raw.hunkKey !== 'string') return null;
  if (typeof raw.body !== 'string') return null;
  const bodyResult = validateReviewCommentBody(raw.body);
  if (!bodyResult.ok) return null;
  const createdAt = normalizeTimestamp(raw.createdAt);
  if (createdAt === null) return null;
  const rawUpdatedAt = normalizeTimestamp(raw.updatedAt);
  const updatedAt = rawUpdatedAt === null ? createdAt : Math.max(createdAt, rawUpdatedAt);
  const oldPathRaw = typeof raw.oldPath === 'string' ? normalizeCommentPath(raw.oldPath) : '';
  const sessionId = normalizeSessionId(raw.sessionId);
  return {
    id,
    workspacePath: normalizeWorkspacePath(raw.workspacePath),
    sessionId,
    source: normalizeReviewSource(raw.source),
    path,
    oldPath: oldPathRaw.length > 0 ? oldPathRaw : null,
    side: raw.side,
    line: raw.line,
    lineText,
    hunkKey: capReviewCommentText(raw.hunkKey, MAX_REVIEW_COMMENT_HUNK_KEY),
    body: bodyResult.body,
    author: REVIEW_COMMENT_AUTHOR,
    createdAt,
    updatedAt,
  };
}

// ---------------------------------------------------------------------------
// Storage
// ---------------------------------------------------------------------------

/** Minimal storage surface (the DOM `localStorage` satisfies it). */
export interface ReviewCommentStorage {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
  removeItem?(key: string): void;
}

function resolveStorage(storage?: ReviewCommentStorage | null): ReviewCommentStorage | null {
  if (storage !== undefined) return storage;
  try {
    if (typeof window === 'undefined') return null;
    return window.localStorage;
  } catch {
    return null;
  }
}

/** Sort comments chronologically (stable: equal timestamps keep insertion order). */
export function sortReviewComments(comments: readonly ReviewComment[]): ReviewComment[] {
  return [...comments].sort((left, right) => left.createdAt - right.createdAt);
}

function validatedList(rawList: readonly unknown[]): ReviewComment[] {
  const seen = new Set<string>();
  const out: ReviewComment[] = [];
  for (const entry of rawList) {
    const comment = validateStoredReviewComment(entry);
    if (comment === null) continue;
    if (seen.has(comment.id)) continue;
    seen.add(comment.id);
    out.push(comment);
  }
  const sorted = sortReviewComments(out);
  return sorted.length > MAX_REVIEW_COMMENTS
    ? sorted.slice(sorted.length - MAX_REVIEW_COMMENTS)
    : sorted;
}

/**
 * Load all stored comments for this device. Missing, corrupt, incompatible or
 * invalid entries are dropped; duplicate ids keep the first occurrence; the
 * result is sorted by `createdAt` and capped at {@link MAX_REVIEW_COMMENTS}.
 * Storage failures degrade to an empty list (never throw into the UI).
 */
export function loadReviewComments(storage?: ReviewCommentStorage | null): ReviewComment[] {
  const target = resolveStorage(storage);
  if (target === null) return [];
  let raw: string | null;
  try {
    raw = target.getItem(REVIEW_COMMENTS_STORAGE_KEY);
  } catch {
    return [];
  }
  if (typeof raw !== 'string' || raw.trim().length === 0) return [];
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return [];
  }
  if (Array.isArray(parsed)) return validatedList(parsed);
  if (!isRecord(parsed)) return [];
  if (parsed.version !== REVIEW_COMMENTS_VERSION) return [];
  if (!Array.isArray(parsed.comments)) return [];
  return validatedList(parsed.comments);
}

/**
 * Persist comments (validated/normalized/sorted/bounded) as one versioned
 * record. Returns false when storage is unavailable or the write fails (quota,
 * private mode) — the in-memory list is still usable for the open tab.
 */
export function saveReviewComments(
  comments: readonly ReviewComment[],
  storage?: ReviewCommentStorage | null,
): boolean {
  const target = resolveStorage(storage);
  if (target === null) return false;
  const clean = validatedList(comments);
  try {
    target.setItem(
      REVIEW_COMMENTS_STORAGE_KEY,
      JSON.stringify({ version: REVIEW_COMMENTS_VERSION, comments: clean }),
    );
    return true;
  } catch {
    return false;
  }
}

/** Remove the whole review-comments record (reset/clear helper). */
export function clearReviewComments(storage?: ReviewCommentStorage | null): boolean {
  const target = resolveStorage(storage);
  if (target === null) return false;
  try {
    if (typeof target.removeItem === 'function') {
      target.removeItem(REVIEW_COMMENTS_STORAGE_KEY);
    } else {
      target.setItem(REVIEW_COMMENTS_STORAGE_KEY, '');
    }
    return true;
  } catch {
    return false;
  }
}

// ---------------------------------------------------------------------------
// Scoping + counts
// ---------------------------------------------------------------------------

/** Keep only comments belonging to one workspace (normalized path match). */
export function commentsForWorkspace(
  comments: readonly ReviewComment[],
  workspacePath: string | null | undefined,
): ReviewComment[] {
  const key = normalizeWorkspacePath(workspacePath);
  return comments.filter(
    (comment) => normalizeWorkspacePath(comment.workspacePath) === key,
  );
}

/** All comments stored for one file path (any side/source/session). */
export function commentsForPath(
  comments: readonly ReviewComment[],
  path: string | null | undefined,
): ReviewComment[] {
  const key = normalizeCommentPath(path);
  return comments.filter((comment) => normalizeCommentPath(comment.path) === key);
}

/** Number of comments stored for one file path (used for the row badge). */
export function countCommentsForPath(
  comments: readonly ReviewComment[],
  path: string | null | undefined,
): number {
  return commentsForPath(comments, path).length;
}

/** `1 comment` / `2 comments`. */
export function reviewCommentCountLabel(count: number): string {
  return `${count} comment${count === 1 ? '' : 's'}`;
}

// ---------------------------------------------------------------------------
// Anchor resolution (current / changed / moved / detached)
// ---------------------------------------------------------------------------

export type ReviewCommentAnchorStatus = 'current' | 'changed' | 'moved' | 'detached';

/** One comment paired with the diff row it renders under now (if any). */
export interface ResolvedReviewComment {
  comment: ReviewComment;
  /** Current row anchor; null when the line no longer exists in the diff. */
  anchor: ReviewAnchorLine | null;
  /**
   * current  — same file+side+line, same line text;
   * changed  — same file+side+line, text changed (outdated context);
   * moved    — the exact line text now lives at another line on the same side;
   * detached — no matching line and no unique text match (shown separately).
   */
  status: ReviewCommentAnchorStatus;
  /** Line number the comment was written against (stored anchor). */
  originalLine: number;
  /** Side the comment was written against (stored anchor). */
  originalSide: ReviewCommentSide;
}

/**
 * Resolve workspace-scoped comments against one file's current diff anchors.
 *
 * Primary match is path + side + line. When that exact row exists and its text
 * matches, the comment is current; when the row exists with different text the
 * comment stays on the row flagged `changed`. When the row is gone, a
 * best-effort text match on the same side relocates it (`moved`) to the nearest
 * line with the identical snippet — skipped for blank/non-distinctive lines.
 * Anything else is `detached` (still persisted/counted, listed separately).
 */
export function resolveReviewComments(
  comments: readonly ReviewComment[],
  path: string,
  anchors: readonly ReviewAnchorLine[],
): ResolvedReviewComment[] {
  const filePath = normalizeCommentPath(path);
  const exact = new Map<string, ReviewAnchorLine>();
  for (const anchor of anchors) exact.set(anchor.key, anchor);
  const resolved: ResolvedReviewComment[] = [];
  for (const comment of comments) {
    if (normalizeCommentPath(comment.path) !== filePath) continue;
    const originalSide = comment.side;
    const originalLine = comment.line;
    const exactAnchor = exact.get(reviewAnchorKey(comment.side, comment.line));
    if (exactAnchor !== undefined) {
      resolved.push({
        comment,
        anchor: exactAnchor,
        status: exactAnchor.text === comment.lineText ? 'current' : 'changed',
        originalLine,
        originalSide,
      });
      continue;
    }
    if (comment.lineText.trim().length > 0) {
      let best: ReviewAnchorLine | null = null;
      for (const anchor of anchors) {
        if (anchor.side !== comment.side || anchor.text !== comment.lineText) continue;
        if (
          best === null ||
          Math.abs(anchor.line - comment.line) < Math.abs(best.line - comment.line) ||
          (Math.abs(anchor.line - comment.line) === Math.abs(best.line - comment.line) &&
            anchor.line < best.line)
        ) {
          best = anchor;
        }
      }
      if (best !== null) {
        resolved.push({
          comment,
          anchor: best,
          status: 'moved',
          originalLine,
          originalSide,
        });
        continue;
      }
    }
    resolved.push({
      comment,
      anchor: null,
      status: 'detached',
      originalLine,
      originalSide,
    });
  }
  return resolved.sort(
    (left, right) => left.comment.createdAt - right.comment.createdAt,
  );
}

/** Group resolved comments by their current anchor row key (detached dropped). */
export function groupCommentsByAnchor(
  resolved: readonly ResolvedReviewComment[],
): Map<string, ResolvedReviewComment[]> {
  const grouped = new Map<string, ResolvedReviewComment[]>();
  for (const item of resolved) {
    if (item.anchor === null) continue;
    const list = grouped.get(item.anchor.key);
    if (list === undefined) grouped.set(item.anchor.key, [item]);
    else list.push(item);
  }
  return grouped;
}

/** Resolved comments that currently have no row in the diff. */
export function detachedReviewComments(
  resolved: readonly ResolvedReviewComment[],
): ResolvedReviewComment[] {
  return resolved.filter((item) => item.anchor === null);
}

/** How many resolved comments are outdated (changed, moved or detached). */
export function countOutdatedReviewComments(
  resolved: readonly ResolvedReviewComment[],
): number {
  return resolved.filter((item) => item.status !== 'current').length;
}

/** Human copy for an outdated/detached badge. */
export function reviewCommentStatusLabel(item: ResolvedReviewComment): string {
  if (item.status === 'changed') return 'Line changed since this comment';
  if (item.status === 'moved') return `Moved from line ${item.originalLine}`;
  if (item.status === 'detached') return 'Not shown in this diff';
  return '';
}

// ---------------------------------------------------------------------------
// Add / edit / delete
// ---------------------------------------------------------------------------

export interface AddReviewCommentInput {
  anchor: ReviewAnchorLine;
  scope: ReviewCommentScope;
  body: string;
}

export interface AddReviewCommentOptions {
  /** Caller-assigned unique id (see {@link nextReviewCommentId}). */
  id: string;
  /** Timestamp override for deterministic tests; defaults to `Date.now()`. */
  now?: number;
  /** Override the global cap (tests); defaults to {@link MAX_REVIEW_COMMENTS}. */
  maxComments?: number;
}

export type AddReviewCommentResult =
  | { ok: true; comments: ReviewComment[]; comment: ReviewComment }
  | {
      ok: false;
      reason: 'empty' | 'too-long' | 'limit' | 'invalid';
      message: string;
      comments: readonly ReviewComment[];
    };

function validAnchor(anchor: ReviewAnchorLine): boolean {
  return (
    typeof anchor.key === 'string' &&
    anchor.key.length > 0 &&
    normalizeCommentPath(anchor.path).length > 0 &&
    (anchor.side === 'old' || anchor.side === 'new') &&
    Number.isInteger(anchor.line) &&
    anchor.line >= 1
  );
}

/**
 * Build + insert a new comment. Blank bodies and over-cap bodies are rejected
 * with user-facing copy; a full store (global cap) is rejected rather than
 * silently evicting someone's note. On success the returned list is sorted
 * chronologically and contains the new comment.
 */
export function addReviewComment(
  comments: readonly ReviewComment[],
  input: AddReviewCommentInput,
  options: AddReviewCommentOptions,
): AddReviewCommentResult {
  const bodyResult = validateReviewCommentBody(input.body);
  if (!bodyResult.ok) {
    return {
      ok: false,
      reason: bodyResult.reason,
      message: bodyResult.message,
      comments,
    };
  }
  if (!validAnchor(input.anchor) || input.scope === null || input.scope === undefined) {
    return {
      ok: false,
      reason: 'invalid',
      message: 'This line can no longer be commented on.',
      comments,
    };
  }
  const id = typeof options.id === 'string' ? options.id.trim() : '';
  if (id.length === 0) {
    return {
      ok: false,
      reason: 'invalid',
      message: 'Could not create this comment.',
      comments,
    };
  }
  const maxComments = Math.max(
    1,
    Number.isFinite(options.maxComments)
      ? Math.trunc(options.maxComments as number)
      : MAX_REVIEW_COMMENTS,
  );
  if (comments.length >= maxComments) {
    return {
      ok: false,
      reason: 'limit',
      message: REVIEW_COMMENT_ERRORS.limit,
      comments,
    };
  }
  const now =
    typeof options.now === 'number' && Number.isFinite(options.now)
      ? Math.max(0, Math.trunc(options.now))
      : Date.now();
  const anchor = input.anchor;
  const comment: ReviewComment = {
    id,
    workspacePath: normalizeWorkspacePath(input.scope.workspacePath),
    sessionId: normalizeSessionId(input.scope.sessionId),
    source: normalizeReviewSource(input.scope.source),
    path: normalizeCommentPath(anchor.path),
    oldPath: normalizeCommentPath(anchor.oldPath) || null,
    side: anchor.side,
    line: anchor.line,
    lineText: normalizeAnchorLineText(anchor.text),
    hunkKey: capReviewCommentText(anchor.hunkKey ?? '', MAX_REVIEW_COMMENT_HUNK_KEY),
    body: bodyResult.body,
    author: REVIEW_COMMENT_AUTHOR,
    createdAt: now,
    updatedAt: now,
  };
  return { ok: true, comments: sortReviewComments([...comments, comment]), comment };
}

export type EditReviewCommentResult =
  | { ok: true; comments: ReviewComment[]; comment: ReviewComment; changed: boolean }
  | {
      ok: false;
      reason: 'empty' | 'too-long' | 'missing';
      message: string;
      comments: readonly ReviewComment[];
    };

/** Update one comment's body (anchor, author and createdAt never change). */
export function editReviewComment(
  comments: readonly ReviewComment[],
  id: string,
  rawBody: string,
  now: number = Date.now(),
): EditReviewCommentResult {
  const index = comments.findIndex((comment) => comment.id === id);
  if (index < 0) {
    return {
      ok: false,
      reason: 'missing',
      message: REVIEW_COMMENT_ERRORS.missing,
      comments,
    };
  }
  const bodyResult = validateReviewCommentBody(rawBody);
  if (!bodyResult.ok) {
    return {
      ok: false,
      reason: bodyResult.reason,
      message: bodyResult.message,
      comments,
    };
  }
  const current = comments[index];
  if (current.body === bodyResult.body) {
    return { ok: true, comments: [...comments], comment: current, changed: false };
  }
  const next: ReviewComment = {
    ...current,
    body: bodyResult.body,
    updatedAt: Math.max(
      current.createdAt,
      Number.isFinite(now) ? Math.trunc(now) : Date.now(),
    ),
  };
  const nextComments = [...comments];
  nextComments[index] = next;
  return { ok: true, comments: nextComments, comment: next, changed: true };
}

/** Delete one comment by id; unknown ids return the same array reference. */
export function removeReviewComment(
  comments: readonly ReviewComment[],
  id: string,
): ReviewComment[] {
  const next = comments.filter((comment) => comment.id !== id);
  return next.length === comments.length ? (comments as ReviewComment[]) : next;
}

/** Delete every comment stored for one workspace; same reference when none. */
export function clearReviewCommentsForWorkspace(
  comments: readonly ReviewComment[],
  workspacePath: string,
): ReviewComment[] {
  const key = normalizeWorkspacePath(workspacePath);
  const next = comments.filter(
    (comment) => normalizeWorkspacePath(comment.workspacePath) !== key,
  );
  return next.length === comments.length ? (comments as ReviewComment[]) : next;
}

/** Unique id for a new comment (`crypto.randomUUID` when available). */
export function nextReviewCommentId(): string {
  try {
    if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
      return `rc-${crypto.randomUUID()}`;
    }
  } catch {
    // fall through to the timestamp/random id
  }
  return `rc-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
}

// ---------------------------------------------------------------------------
// Send-to-chat quote draft
// ---------------------------------------------------------------------------

/** Source detail shown after `Review comment ·`: `src/foo.ts:12` (or `(old)`). */
export function reviewCommentLineLabel(
  comment: Pick<ReviewComment, 'path' | 'line' | 'side'>,
): string {
  const base = `${normalizeCommentPath(comment.path)}:${comment.line}`;
  return comment.side === 'old' ? `${base} (old)` : base;
}

/**
 * Build the composer quote draft for a review comment: the card reads
 * `Review comment · <path>:<line>` and the quoted text carries the commented
 * code line plus the comment body. Goes through the shared T46/T49 quote
 * pipeline (cap/dedupe/limit, blockquote formatting, send/queue/steer), so the
 * sent prompt contains the same context the user saw in the card.
 */
export function reviewCommentQuoteDraft(
  comment: Pick<ReviewComment, 'path' | 'line' | 'side' | 'lineText' | 'body'>,
): QuoteDraft | null {
  const body = sanitizeCommentBody(comment.body);
  if (body.length === 0) return null;
  const lineText = normalizeAnchorLineText(comment.lineText);
  const text = lineText.length > 0 ? `${lineText}\nComment: ${body}` : `Comment: ${body}`;
  const detail = normalizeQuoteDetail(reviewCommentLineLabel(comment));
  return {
    role: 'review-comment',
    text,
    turnId: '',
    messageId: null,
    ...(detail !== undefined ? { detail } : null),
  };
}

// ---------------------------------------------------------------------------
// Display helpers
// ---------------------------------------------------------------------------

/** Short relative timestamp for comment headers (`just now`, `4m ago`, `Dec 16`). */
export function formatReviewCommentTime(timestamp: number, now: number = Date.now()): string {
  if (typeof timestamp !== 'number' || !Number.isFinite(timestamp)) return '';
  const delta = now - timestamp;
  if (delta >= 0 && delta < 60_000) return 'just now';
  if (delta >= 0 && delta < 3_600_000) return `${Math.floor(delta / 60_000)}m ago`;
  if (delta >= 0 && delta < 86_400_000) return `${Math.floor(delta / 3_600_000)}h ago`;
  try {
    return new Date(timestamp).toLocaleDateString(undefined, { month: 'short', day: 'numeric' });
  } catch {
    return '';
  }
}

/** Full local timestamp for a comment's `title` tooltip. */
export function formatReviewCommentTimestamp(timestamp: number): string {
  if (typeof timestamp !== 'number' || !Number.isFinite(timestamp)) return '';
  try {
    return new Date(timestamp).toLocaleString();
  } catch {
    return '';
  }
}

/** Anchor snippet for a hunk-level tooltip (`@@ -1,3 +1,3 @@`). */
export function reviewHunkKey(hunk: Pick<DiffHunk, 'header'>): string {
  return capReviewCommentText(hunk.header, MAX_REVIEW_COMMENT_HUNK_KEY);
}
