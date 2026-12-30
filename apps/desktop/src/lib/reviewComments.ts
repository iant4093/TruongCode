// T77 — inline review line comments (local-only annotations on Review diffs).
// T97 — one-level reply threads and resolve/unresolve.
//
// A review comment is anchored to a real diff line: workspace + path + side
// (`old` / `new`) + line number, plus the exact line text it was written
// against. T97 adds a root → reply thread (replies inherit the root's anchor
// and are always at most one level deep; replies to replies attach to the
// root) and a root-only `resolved` state. Comments, replies included, are
// stored only in this device's `localStorage` under one bounded, validated
// record (schema version 2 at `truongcode.ui.reviewComments.v2`; the T77
// `…v1` key is read once for migration, max 200 comments in total, at most 30
// replies per thread, body ≤ 4000 characters) and are scoped per workspace
// path. They are NOT OpenCode's full annotations system: nothing is
// shared/synced, there are no GitHub PR comments, mentions, notifications or
// multi-user authors.
//
// Everything here is pure (plus the two tiny storage wrappers) so anchors,
// validation, caps, storage sanitising, outdated detection and the composer
// quote draft are unit-testable without React/DOM/Tauri. The DOM mapping lives
// in `ReviewDiff.tsx` / `ReviewPanel.tsx`.

import { historyKey } from './historyNamespace';
import type { ReviewSource } from '../contract';
import {
  parseUnifiedDiff,
  type DiffFile,
  type DiffHunk,
  type DiffHunkLine,
  type DiffLineKind,
} from './diff';
import { MAX_QUOTE_DETAIL_CHARS, normalizeQuoteDetail, type QuoteDraft } from './messageQuotes';
import { normalizeReviewSource, reviewRef } from './review';
import { indexReviewRanges, MAX_REVIEW_COMMENT_LINE_TEXT, validReviewRange } from './reviewRanges';

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

/**
 * T97: current localStorage key holding every workspace's review comments
 * (roots + replies + resolve state). T77 wrote the same record at `…v1`.
 */
export const REVIEW_COMMENTS_STORAGE_KEY = historyKey('truongcode.ui.reviewComments.v2');
/** T77 key, kept readable for a one-time migration on the next save. */
export const REVIEW_COMMENTS_LEGACY_STORAGE_KEY = historyKey('truongcode.ui.reviewComments.v1');
/** Stored schema version written by this build. T77 wrote version 1. */
export const REVIEW_COMMENTS_VERSION = 2;
/** Legacy schema version still accepted by the loader (migrated on save). */
export const REVIEW_COMMENTS_LEGACY_VERSION = 1;
/** Global bound on stored comments, replies included (across all workspaces). */
export const MAX_REVIEW_COMMENTS = 200;
/** T97: cap on replies in one thread (roots are not counted). */
export const MAX_REVIEW_REPLIES_PER_THREAD = 30;
/** Character cap for one comment body (code points, after trimming). */
export const MAX_REVIEW_COMMENT_BODY = 4000;
/** Cap for the stored code-line snippet (`lineText`), including the ellipsis. */
export { MAX_REVIEW_COMMENT_LINE_TEXT };
/** Cap for the stored hunk header (`hunkKey`). */
export const MAX_REVIEW_COMMENT_HUNK_KEY = 160;
/** T97: cap for the parent body excerpt included in a reply's chat quote. */
export const MAX_REVIEW_REPLY_QUOTE_PARENT = 160;
/** T97: cap for the collapsed resolved-thread summary snippet. */
export const MAX_REVIEW_THREAD_SNIPPET = 96;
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
  replyLimit: `This thread has reached its reply limit (${MAX_REVIEW_REPLIES_PER_THREAD}).`,
  missing: 'This comment no longer exists.',
  resolveRootOnly: 'Only the first comment of a thread can be resolved.',
  storage: 'Local storage is unavailable — comments in this tab will be lost on reload.',
} as const;

/** Ellipsis appended when a stored snippet is capped (never counted twice). */
const SNIPPET_ELLIPSIS = '…';

// ---------------------------------------------------------------------------
// Shape + anchors
// ---------------------------------------------------------------------------

interface Comparison {
  /** Historical anchors may only reattach to this exact comparison. */
  committedBase?: string;
  committedBranch?: string | null;
  committedWhitespace?: boolean;
}

/** One stored review comment (local-only, single local author). */
export interface ReviewComment extends Comparison {
  id: string;
  /** Normalized absolute workspace path this comment belongs to. */
  workspacePath: string;
  /** Session that was active when the comment was written (provenance only). */
  sessionId: string | null;
  /** Committed comments are isolated from all working-tree views. */
  source: ReviewSource;
  /** Current file path (Review row path, `/` separators). */
  path: string;
  /** Original path for a rename/deletion diff, when the review row knows one. */
  oldPath: string | null;
  /** Which side of the diff the line number refers to. */
  side: ReviewCommentSide;
  /** 1-based line number in `side`. */
  line: number;
  /** Inclusive final line on the same side. Absent in single-line records. */
  endLine?: number;
  /** Capped single-line snippet or exact lines, separated by LF. */
  lineText: string;
  /** Hunk header the line originally lived under (best-effort context). */
  hunkKey: string;
  body: string;
  author: typeof REVIEW_COMMENT_AUTHOR;
  createdAt: number;
  updatedAt: number;
  /**
   * T97: id of the root comment this entry replies to. `null` (or missing in
   * T77 data) for a root comment. Threads are one level deep: a reply always
   * points at a root, never at another reply.
   */
  parentId?: string | null;
  /** T97: resolve state, stored on the root only (replies inherit it). */
  resolved?: boolean;
  /** T97: epoch-ms timestamp when the root was resolved; `null` while open. */
  resolvedAt?: number | null;
}

/** A real diff line the UI can attach a comment to. */
export interface ReviewAnchorLine {
  /** Per-file row key: `new:12` / `old:4` (unique within one file's diff). */
  key: string;
  path: string;
  oldPath: string | null;
  side: ReviewCommentSide;
  line: number;
  endLine?: number;
  /** Assigned only within a complete visible hunk. Never persisted. */
  hunkIndex?: number;
  /** A single line may use a snippet, an inclusive range needs the exact text. */
  snippetOnly?: boolean;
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

export interface ReviewCommentScope extends Comparison {
  workspacePath: string;
  sessionId: string | null;
  source: ReviewSource;
}

export function commentComparison(source: ReviewSource, base: string | null | undefined,
  branch: string | null | undefined, whitespace: boolean): Comparison {
  return source === 'committed' && reviewRef(base) && (branch == null || reviewRef(branch))
    ? { committedBase: base, committedBranch: branch ?? null, committedWhitespace: whitespace } : {};
}

function checkedComparison(row: {
  source?: unknown; committedBase?: unknown; committedBranch?: unknown; committedWhitespace?: unknown;
}): Comparison | null {
  const { committedBase, committedBranch, committedWhitespace } = row;
  if (row.source === 'committed') {
    return reviewRef(committedBase) && (committedBranch === null || reviewRef(committedBranch)) &&
      typeof committedWhitespace === 'boolean' ? { committedBase, committedBranch, committedWhitespace } : null;
  }
  return committedBase === undefined && committedBranch === undefined && committedWhitespace === undefined ? {} : null;
}

type Scope = Comparison & { source: ReviewSource };

/** A normal workspace thread may span sources. A committed hunk never
 * borrows a comment from a checkout, snapshot or different branch pair. */
export function sameReviewComparison(a: Scope, b: Scope) {
  if (a.source !== 'committed' && b.source !== 'committed') return true;
  return a.source === b.source && !!checkedComparison(a) && a.committedBase === b.committedBase &&
    a.committedBranch === b.committedBranch && a.committedWhitespace === b.committedWhitespace;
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
    for (const [hunkIndex, hunk] of file.hunks.entries()) {
      let oldCount = 0;
      let newCount = 0;
      for (const line of hunk.lines) {
        if (line.kind !== 'add') oldCount++;
        if (line.kind !== 'remove') newCount++;
      }
      const complete = files.length === 1 && oldCount === hunk.oldCount && newCount === hunk.newCount;
      for (const line of hunk.lines) {
        const anchor = anchorForDiffLine(line, { path, oldPath, hunkKey: hunk.header });
        if (complete) anchor.hunkIndex = hunkIndex;
        if (anchor.text !== line.text) anchor.snippetOnly = true;
        anchors.push(anchor);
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

/** T97: absent/blank parentId = root; a present value must be a short id string. */
function normalizeParentId(raw: unknown): { ok: true; value: string | null } | { ok: false } {
  if (raw === undefined || raw === null) return { ok: true, value: null };
  if (typeof raw !== 'string') return { ok: false };
  const value = raw.trim();
  if (value.length === 0) return { ok: true, value: null };
  if (value.length > 200) return { ok: false };
  return { ok: true, value };
}

/**
 * Validate one untrusted record (from localStorage) into a canonical comment,
 * or return null when it is corrupt/incompatible. Corrupt entries are dropped,
 * never repaired with guessed defaults; body/snippet caps are enforced. T97
 * adds the optional `parentId` / `resolved` / `resolvedAt` fields: missing
 * ones default to root / open (so T77 records load unchanged), self-replies
 * are rejected, replies can never carry resolve state, and resolve state is
 * read only for roots. Cross-entry thread checks (orphan / reply-to-reply /
 * anchor mismatch) happen in {@link validatedList}.
 */
export function validateStoredReviewComment(raw: unknown): ReviewComment | null {
  if (!isRecord(raw)) return null;
  // Limit work before normalizing paths, trimming or iterating code points.
  if (Object.values(raw).some(value => typeof value === 'string' && value.length > 32_768)) return null;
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
  const endLine = raw.endLine;
  if (endLine !== undefined && !validReviewRange(raw.line, endLine, raw.lineText)) return null;
  const lineText = endLine === undefined ? normalizeAnchorLineText(raw.lineText) : raw.lineText;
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
  const comparison = checkedComparison(raw);
  if (!comparison) return null;
  const parentResult = normalizeParentId(raw.parentId);
  if (!parentResult.ok) return null;
  const parentId = parentResult.value;
  if (parentId !== null && parentId === id) return null;
  let resolved = false;
  let resolvedAt: number | null = null;
  if (parentId === null) {
    if (raw.resolved !== undefined && raw.resolved !== null) {
      if (typeof raw.resolved !== 'boolean') return null;
      resolved = raw.resolved;
    }
    if (resolved && raw.resolvedAt !== undefined && raw.resolvedAt !== null) {
      const parsedResolvedAt = normalizeTimestamp(raw.resolvedAt);
      if (parsedResolvedAt === null) return null;
      resolvedAt = parsedResolvedAt;
    }
  }
  return {
    id,
    workspacePath: normalizeWorkspacePath(raw.workspacePath),
    sessionId,
    source: normalizeReviewSource(raw.source),
    ...comparison,
    path,
    oldPath: oldPathRaw.length > 0 ? oldPathRaw : null,
    side: raw.side,
    line: raw.line,
    ...(endLine === undefined ? {} : { endLine }),
    lineText,
    hunkKey: capReviewCommentText(raw.hunkKey, MAX_REVIEW_COMMENT_HUNK_KEY),
    body: bodyResult.body,
    author: REVIEW_COMMENT_AUTHOR,
    createdAt,
    updatedAt,
    parentId,
    resolved,
    resolvedAt,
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

/**
 * Validate/normalize a raw list, enforce one-level thread integrity and apply
 * the caps. Order of operations matters:
 *  1. per-entry validation + duplicate-id drop (first wins);
 *  2. replies are kept only when their `parentId` names an existing **root**
 *     with the same workspace/path/side/line anchor (orphans,
 *     reply-to-reply/cycles and anchor mismatches are dropped);
 *  3. at most {@link MAX_REVIEW_REPLIES_PER_THREAD} replies per thread;
 *  4. newest {@link MAX_REVIEW_COMMENTS} entries (roots + replies); replies
 *     whose root fell outside that window are dropped with it so a thread is
 *     never half-restored.
 */
function validatedList(
  rawList: readonly unknown[],
  limits: { maxComments?: number; maxReplies?: number } = {},
): ReviewComment[] {
  const maxComments = Math.max(
    1,
    typeof limits.maxComments === 'number' && Number.isFinite(limits.maxComments)
      ? Math.trunc(limits.maxComments)
      : MAX_REVIEW_COMMENTS,
  );
  const maxReplies = Math.max(
    0,
    typeof limits.maxReplies === 'number' && Number.isFinite(limits.maxReplies)
      ? Math.trunc(limits.maxReplies)
      : MAX_REVIEW_REPLIES_PER_THREAD,
  );
  const seen = new Set<string>();
  const candidates: ReviewComment[] = [];
  for (const entry of rawList) {
    const comment = validateStoredReviewComment(entry);
    if (comment === null) continue;
    if (seen.has(comment.id)) continue;
    seen.add(comment.id);
    candidates.push(comment);
  }
  const sorted = sortReviewComments(candidates);
  const byId = new Map<string, ReviewComment>();
  for (const comment of sorted) byId.set(comment.id, comment);
  const replyCounts = new Map<string, number>();
  const valid: ReviewComment[] = [];
  for (const comment of sorted) {
    const parentId = comment.parentId ?? null;
    if (parentId === null) {
      valid.push(comment);
      continue;
    }
    const root = byId.get(parentId);
    if (root === undefined || (root.parentId ?? null) !== null) continue;
    if (root.id === comment.id) continue;
    if (
      root.workspacePath !== comment.workspacePath ||
      !sameReviewComparison(root, comment) ||
      (root.source === 'committed' && (root.hunkKey !== comment.hunkKey ||
        root.lineText !== comment.lineText || root.oldPath !== comment.oldPath)) ||
      root.path !== comment.path ||
      root.side !== comment.side ||
      root.line !== comment.line ||
      root.endLine !== comment.endLine ||
      (root.endLine !== undefined && (root.lineText !== comment.lineText || root.oldPath !== comment.oldPath))
    ) {
      continue;
    }
    const count = replyCounts.get(root.id) ?? 0;
    if (count >= maxReplies) continue;
    replyCounts.set(root.id, count + 1);
    valid.push(comment);
  }
  const bounded =
    valid.length > maxComments ? valid.slice(valid.length - maxComments) : valid;
  const keptRoots = new Set<string>();
  for (const comment of bounded) {
    if ((comment.parentId ?? null) === null) keptRoots.add(comment.id);
  }
  return bounded.filter(
    (comment) => (comment.parentId ?? null) === null || keptRoots.has(comment.parentId as string),
  );
}

export const MAX_REVIEW_RECORD_CHARS = 5 * 1024 * 1024;

/** Reading is tolerant, but a partial or newer record must not be replaced
 * with just the subset of comments this version understands. */
export function decodeReviewComments(raw: string | null): {
  comments: ReviewComment[] | null;
  blocked: boolean;
  malformed?: true;
  revision?: string;
} {
  const empty = { comments: null, blocked: false };
  const blocked = { comments: null, blocked: true };
  if (typeof raw !== 'string') return empty;
  if (raw.length > MAX_REVIEW_RECORD_CHARS) return blocked;
  if (!raw.length) return empty;
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch (error) {
    // Only syntax errors permit explicit recovery. A byte-order mark may
    // precede a valid but newer document, so treat that as unsupported.
    return error instanceof SyntaxError && !/^\s*\ufeff/u.test(raw) ? { ...blocked, malformed: true } : blocked;
  }
  // T77 also accepted a bare array (hand-written/older payloads).
  const bare = Array.isArray(parsed);
  if (!bare && (!isRecord(parsed) ||
      (parsed.version !== REVIEW_COMMENTS_VERSION && parsed.version !== REVIEW_COMMENTS_LEGACY_VERSION))) return blocked;
  const rows = bare ? parsed : isRecord(parsed) ? parsed.comments : null;
  if (!Array.isArray(rows) || rows.length > MAX_REVIEW_COMMENTS * 4) return blocked;
  const comments = validatedList(rows);
  // Validation also sorts the record. Compare each row's own shape by ID
  // so optional range coordinates may coexist with old single-line data.
  const byId = new Map(comments.map(row => [row.id, row]));
  const revision = isRecord(parsed) ? parsed.revision : undefined;
  const partial = comments.length !== rows.length ||
    (isRecord(parsed) && Object.keys(parsed).some(key => !['version', 'comments', 'revision'].includes(key))) ||
    (revision !== undefined && (typeof revision !== 'string' || !/^rc-[a-z0-9-]{1,64}$/i.test(revision))) ||
    rows.some(row => {
      const entry = isRecord(row) && typeof row.id === 'string' ? byId.get(row.id.trim()) : undefined;
      return !entry || Object.keys(row).some(key => !Object.hasOwn(entry, key));
    });
  return { comments, blocked: partial, revision: typeof revision === 'string' ? revision : undefined };
}

function readStoredString(storage: ReviewCommentStorage, key: string): string | null {
  try {
    return storage.getItem(key);
  } catch {
    return null;
  }
}

/**
 * Load all stored comments for this device. The T97 record (`…v2`, version 2)
 * is read first; when it is absent/corrupt/incompatible the T77 record
 * (`…v1`, version 1 or a bare array) is read and its roots come back with
 * `parentId: null, resolved: false, resolvedAt: null` — nothing is lost and
 * the next save migrates the data to v2. Missing, corrupt, incompatible or
 * invalid entries are dropped; duplicate ids keep the first occurrence;
 * orphan/reply-to-reply replies are dropped; the result is sorted by
 * `createdAt` and capped at {@link MAX_REVIEW_COMMENTS} (threads stay whole).
 * Storage failures degrade to an empty list (never throw into the UI).
 */
export function loadReviewComments(storage?: ReviewCommentStorage | null): ReviewComment[] {
  const target = resolveStorage(storage);
  if (target === null) return [];
  const current = decodeReviewComments(readStoredString(target, REVIEW_COMMENTS_STORAGE_KEY)).comments;
  if (current !== null) return current;
  const legacy = decodeReviewComments(
    readStoredString(target, REVIEW_COMMENTS_LEGACY_STORAGE_KEY),
  ).comments;
  return legacy ?? [];
}

/**
 * Persist comments (validated/normalized/sorted/bounded) as one versioned
 * v2 record at {@link REVIEW_COMMENTS_STORAGE_KEY}; after a successful write
 * the migrated T77 key is removed (best effort). Returns false when storage is
 * unavailable or the write fails (quota, private mode) — the in-memory list
 * is still usable for the open tab and the legacy record is left untouched.
 */
export function saveReviewComments(
  comments: readonly ReviewComment[],
  storage?: ReviewCommentStorage | null,
): boolean {
  const target = resolveStorage(storage);
  if (target === null) return false;
  const clean = validatedList(comments);
  try {
    // This direct helper cannot resolve a damaged or coordinated store.
    // The panel owns the explicit recovery and revision transaction.
    for (const key of [REVIEW_COMMENTS_STORAGE_KEY, REVIEW_COMMENTS_LEGACY_STORAGE_KEY]) {
      const saved = decodeReviewComments(target.getItem(key));
      if ((saved.blocked && !saved.comments) || saved.revision !== undefined) return false;
    }
    target.setItem(
      REVIEW_COMMENTS_STORAGE_KEY,
      JSON.stringify({ version: REVIEW_COMMENTS_VERSION, comments: clean }),
    );
    if (typeof target.removeItem === 'function') {
      try {
        target.removeItem(REVIEW_COMMENTS_LEGACY_STORAGE_KEY);
      } catch {
        // Legacy cleanup is best effort; the v2 record is already durable.
      }
    }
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
      target.removeItem(REVIEW_COMMENTS_LEGACY_STORAGE_KEY);
    } else {
      target.setItem(REVIEW_COMMENTS_STORAGE_KEY, '');
      target.setItem(REVIEW_COMMENTS_LEGACY_STORAGE_KEY, '');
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

/** `1 thread` / `2 threads`. */
export function reviewThreadCountLabel(count: number): string {
  return `${count} thread${count === 1 ? '' : 's'}`;
}

/** `1 reply` / `2 replies`. */
export function reviewReplyCountLabel(count: number): string {
  return `${count} repl${count === 1 ? 'y' : 'ies'}`;
}

/** True when `comment` is a reply (it carries a parent root id). */
export function isReviewReply(comment: Pick<ReviewComment, 'parentId'>): boolean {
  return typeof comment.parentId === 'string' && comment.parentId.length > 0;
}

/** Root id of a comment's thread (a root's own id for a root). */
export function reviewThreadRootId(comment: Pick<ReviewComment, 'id' | 'parentId'>): string {
  return isReviewReply(comment) ? (comment.parentId as string) : comment.id;
}

/** One raw (unresolved) thread: root + its chronological replies. */
export interface ReviewCommentThread {
  root: ReviewComment;
  replies: ReviewComment[];
  /** Resolve state inherited from the root. */
  resolved: boolean;
  resolvedAt: number | null;
  replyCount: number;
  /** Root + replies. */
  commentCount: number;
}

/**
 * Group comments into one-level threads (roots in chronological order, replies
 * under their root in chronological order). Orphan replies — only possible in
 * hand-built input, never from the storage loader or add/reply helpers — are
 * ignored; they never become roots.
 */
export function buildReviewCommentThreads(
  comments: readonly ReviewComment[],
): ReviewCommentThread[] {
  const roots: ReviewComment[] = [];
  const replies = new Map<string, ReviewComment[]>();
  for (const comment of sortReviewComments(comments)) {
    if (isReviewReply(comment)) {
      const rootId = comment.parentId as string;
      const list = replies.get(rootId);
      if (list === undefined) replies.set(rootId, [comment]);
      else list.push(comment);
    } else {
      roots.push(comment);
    }
  }
  return roots.map((root) => {
    const threadReplies = replies.get(root.id) ?? [];
    const resolved = root.resolved === true;
    return {
      root,
      replies: threadReplies,
      resolved,
      resolvedAt: resolved ? (root.resolvedAt ?? null) : null,
      replyCount: threadReplies.length,
      commentCount: 1 + threadReplies.length,
    };
  });
}

/** Aggregate thread/comment counts used by the Review comments summary bar. */
export interface ReviewCommentCounts {
  /** Every comment stored for the scope, replies included. */
  comments: number;
  threads: number;
  replies: number;
  openThreads: number;
  resolvedThreads: number;
  /** Comments (root + replies) whose thread root is unresolved. */
  openComments: number;
  /** Comments (root + replies) whose thread root is resolved. */
  resolvedComments: number;
}

/** Aggregate counts for a list of comments (roots + replies, e.g. one workspace). */
export function reviewCommentCounts(comments: readonly ReviewComment[]): ReviewCommentCounts {
  const threads = buildReviewCommentThreads(comments);
  let openThreads = 0;
  let resolvedThreads = 0;
  let openComments = 0;
  let resolvedComments = 0;
  for (const thread of threads) {
    if (thread.resolved) {
      resolvedThreads += 1;
      resolvedComments += thread.commentCount;
    } else {
      openThreads += 1;
      openComments += thread.commentCount;
    }
  }
  return {
    comments: comments.length,
    threads: threads.length,
    replies: comments.filter((comment) => isReviewReply(comment)).length,
    openThreads,
    resolvedThreads,
    openComments,
    resolvedComments,
  };
}

/** Number of root threads in a list (orphan replies excluded). */
export function countReviewThreads(comments: readonly ReviewComment[]): number {
  return comments.filter((comment) => !isReviewReply(comment)).length;
}

/** Number of replies (one-level) in a list. */
export function countReviewReplies(comments: readonly ReviewComment[]): number {
  return comments.filter((comment) => isReviewReply(comment)).length;
}

/** Root threads whose root is not resolved. */
export function countUnresolvedReviewThreads(comments: readonly ReviewComment[]): number {
  return comments.filter(
    (comment) => !isReviewReply(comment) && comment.resolved !== true,
  ).length;
}

/** Root threads whose root is resolved. */
export function countResolvedReviewThreads(comments: readonly ReviewComment[]): number {
  return comments.filter(
    (comment) => !isReviewReply(comment) && comment.resolved === true,
  ).length;
}

/** Comments (root + replies) belonging to an unresolved thread. */
export function countUnresolvedReviewComments(comments: readonly ReviewComment[]): number {
  const rootResolved = new Map<string, boolean>();
  for (const comment of comments) {
    if (!isReviewReply(comment)) rootResolved.set(comment.id, comment.resolved === true);
  }
  let count = 0;
  for (const comment of comments) {
    if (!isReviewReply(comment)) {
      if (comment.resolved !== true) count += 1;
      continue;
    }
    if (rootResolved.get(comment.parentId as string) === false) count += 1;
  }
  return count;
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
  /** T97: id of the thread root (the comment's own id when it is a root). */
  rootId: string;
  /** T97: true for a reply; its anchor/status always follow the root. */
  isReply: boolean;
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
 *
 * T97: roots are resolved first; every reply inherits its root's resolved
 * anchor and status for display (the whole thread is current / changed /
 * moved / detached together). Replies are still returned in the flat list
 * (chronological) with `rootId` + `isReply` set, so existing flat helpers keep
 * working; the UI builds threads with {@link buildReviewThreads}. Replies
 * whose root is absent from this file are ignored (never shown as roots).
 */
export function resolveReviewComments(
  comments: readonly ReviewComment[],
  path: string,
  anchors: readonly ReviewAnchorLine[],
  rangeScope?: Scope & { sessionId: string | null; truncated: boolean },
): ResolvedReviewComment[] {
  const filePath = normalizeCommentPath(path);
  const exact = new Map<string, ReviewAnchorLine>();
  let ranges: ReturnType<typeof indexReviewRanges> | undefined;
  for (const anchor of anchors) exact.set(anchor.key, anchor);
  const resolveAnchor = (
    comment: ReviewComment,
  ): Pick<ResolvedReviewComment, 'anchor' | 'status' | 'originalLine' | 'originalSide'> => {
    const originalSide = comment.side;
    const originalLine = comment.line;
    if (comment.source === 'committed') {
      const row = exact.get(reviewAnchorKey(originalSide, originalLine));
      if (!row || row.snippetOnly || row.oldPath !== comment.oldPath || row.hunkKey !== comment.hunkKey ||
          rangeScope?.truncated || (comment.endLine === undefined && row.text !== comment.lineText)) {
        return { anchor: null, status: 'detached', originalLine, originalSide };
      }
    }
    if (comment.endLine !== undefined) {
      if (rangeScope && (rangeScope.truncated || rangeScope.source !== comment.source ||
          (comment.source === 'session' && rangeScope.sessionId !== comment.sessionId))) {
        return { anchor: null, status: 'detached', originalLine, originalSide };
      }
      ranges ??= indexReviewRanges(anchors);
      const span = ranges(reviewAnchorKey(comment.side, comment.line), reviewAnchorKey(comment.side, comment.endLine));
      if (!span || span === 'limit' || span.oldPath !== comment.oldPath || span.path !== comment.path ||
          (comment.source === 'committed' && span.text !== comment.lineText)) {
        return { anchor: null, status: 'detached', originalLine, originalSide };
      }
      return { anchor: span, status: span.text === comment.lineText ? 'current' : 'changed', originalLine, originalSide };
    }
    const exactAnchor = exact.get(reviewAnchorKey(comment.side, comment.line));
    if (exactAnchor !== undefined) {
      return {
        anchor: exactAnchor,
        status: exactAnchor.text === comment.lineText ? 'current' : 'changed',
        originalLine,
        originalSide,
      };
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
        return {
          anchor: best,
          status: 'moved',
          originalLine,
          originalSide,
        };
      }
    }
    return {
      anchor: null,
      status: 'detached',
      originalLine,
      originalSide,
    };
  };
  const roots = new Set<string>();
  const rootItems = new Map<string, ResolvedReviewComment>();
  const resolved: ResolvedReviewComment[] = [];
  // Pass 1: roots (in input order; sorted chronologically at the end).
  for (const comment of comments) {
    if (rangeScope && !sameReviewComparison(comment, rangeScope)) continue;
    if (normalizeCommentPath(comment.path) !== filePath) continue;
    if (isReviewReply(comment)) continue;
    const item: ResolvedReviewComment = {
      comment,
      ...resolveAnchor(comment),
      rootId: comment.id,
      isReply: false,
    };
    roots.add(comment.id);
    rootItems.set(comment.id, item);
    resolved.push(item);
  }
  // Pass 2: replies follow their root's current anchor/status.
  for (const comment of comments) {
    if (rangeScope && !sameReviewComparison(comment, rangeScope)) continue;
    if (normalizeCommentPath(comment.path) !== filePath) continue;
    if (!isReviewReply(comment)) continue;
    const rootId = comment.parentId as string;
    if (!roots.has(rootId)) continue;
    const rootItem = rootItems.get(rootId);
    if (rootItem === undefined || !sameReviewComparison(rootItem.comment, comment)) continue;
    resolved.push({
      comment,
      anchor: rootItem.anchor,
      status: rootItem.status,
      originalLine: rootItem.originalLine,
      originalSide: rootItem.originalSide,
      rootId,
      isReply: true,
    });
  }
  return resolved.sort(
    (left, right) => left.comment.createdAt - right.comment.createdAt,
  );
}

/**
 * Group resolved comments by their current anchor row key (detached dropped).
 * Flat: replies are included; the thread UI uses {@link groupThreadsByAnchor}.
 */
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
  if (item.status === 'changed' && item.comment.endLine !== undefined) return 'Range changed since this comment';
  if (item.status === 'changed') return 'Line changed since this comment';
  if (item.status === 'moved') return `Moved from line ${item.originalLine}`;
  if (item.status === 'detached') return 'Not shown in this diff';
  return '';
}

// ---------------------------------------------------------------------------
// T97: resolved threads (display grouping)
// ---------------------------------------------------------------------------

/** A root + its replies paired with current-anchor state; the UI renders these. */
export interface ReviewThread {
  root: ResolvedReviewComment;
  replies: ResolvedReviewComment[];
  /** Resolve state inherited from the root. */
  resolved: boolean;
  resolvedAt: number | null;
  replyCount: number;
  /** Root + replies. */
  commentCount: number;
}

/**
 * Build display threads from the flat resolved list: roots in chronological
 * order, replies (chronological) attached to their root. Replies already carry
 * the root's anchor/status. Orphan replies are skipped.
 */
export function buildReviewThreads(
  resolved: readonly ResolvedReviewComment[],
): ReviewThread[] {
  const roots: ResolvedReviewComment[] = [];
  const replies = new Map<string, ResolvedReviewComment[]>();
  for (const item of resolved) {
    if (!item.isReply) {
      roots.push(item);
      continue;
    }
    const list = replies.get(item.rootId);
    if (list === undefined) replies.set(item.rootId, [item]);
    else list.push(item);
  }
  roots.sort((left, right) => left.comment.createdAt - right.comment.createdAt);
  return roots.map((root) => {
    const threadReplies = (replies.get(root.comment.id) ?? []).sort(
      (left, right) => left.comment.createdAt - right.comment.createdAt,
    );
    const resolvedThread = root.comment.resolved === true;
    return {
      root,
      replies: threadReplies,
      resolved: resolvedThread,
      resolvedAt: resolvedThread ? (root.comment.resolvedAt ?? null) : null,
      replyCount: threadReplies.length,
      commentCount: 1 + threadReplies.length,
    };
  });
}

/** Group threads by their root's current anchor row key (detached dropped). */
export function groupThreadsByAnchor(
  threads: readonly ReviewThread[],
): Map<string, ReviewThread[]> {
  const grouped = new Map<string, ReviewThread[]>();
  for (const thread of threads) {
    const anchor = thread.root.anchor;
    if (anchor === null) continue;
    const list = grouped.get(anchor.key);
    if (list === undefined) grouped.set(anchor.key, [thread]);
    else list.push(thread);
  }
  return grouped;
}

/** Threads whose root no longer has a row in this diff (whole thread follows). */
export function detachedReviewThreads(threads: readonly ReviewThread[]): ReviewThread[] {
  return threads.filter((thread) => thread.root.anchor === null);
}

/** Threads whose root anchor is outdated (changed, moved or detached). */
export function countOutdatedReviewThreads(threads: readonly ReviewThread[]): number {
  return threads.filter((thread) => thread.root.status !== 'current').length;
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
    anchor.line >= 1 &&
    (anchor.endLine === undefined || validReviewRange(anchor.line, anchor.endLine, anchor.text))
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
  const comparison = input.scope && checkedComparison(input.scope);
  if (!validAnchor(input.anchor) || !comparison ||
      (input.scope.source === 'committed' && input.anchor.snippetOnly)) {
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
    ...comparison,
    path: normalizeCommentPath(anchor.path),
    oldPath: normalizeCommentPath(anchor.oldPath) || null,
    side: anchor.side,
    line: anchor.line,
    ...(anchor.endLine === undefined ? {} : { endLine: anchor.endLine }),
    lineText: anchor.endLine === undefined ? normalizeAnchorLineText(anchor.text) : anchor.text,
    hunkKey: capReviewCommentText(anchor.hunkKey ?? '', MAX_REVIEW_COMMENT_HUNK_KEY),
    body: bodyResult.body,
    author: REVIEW_COMMENT_AUTHOR,
    createdAt: now,
    updatedAt: now,
    parentId: null,
    resolved: false,
    resolvedAt: null,
  };
  return { ok: true, comments: sortReviewComments([...comments, comment]), comment };
}

// ---------------------------------------------------------------------------
// T97: replies
// ---------------------------------------------------------------------------

export interface ReplyToReviewCommentInput {
  /** Root or reply being replied to. Replies to a reply attach to the root. */
  targetId: string;
  body: string;
  /**
   * Current workspace/session/source. The workspace must match the thread's
   * workspace; `sessionId`/`source` are captured as the reply's provenance
   * (when omitted the root's provenance is inherited).
   */
  scope?: ReviewCommentScope | null;
}

export interface ReplyToReviewCommentOptions {
  /** Caller-assigned unique id (see {@link nextReviewCommentId}). */
  id: string;
  /** Timestamp override for deterministic tests; defaults to `Date.now()`. */
  now?: number;
  /** Override the global cap (tests); defaults to {@link MAX_REVIEW_COMMENTS}. */
  maxComments?: number;
  /** Override the per-thread reply cap (tests); defaults to {@link MAX_REVIEW_REPLIES_PER_THREAD}. */
  maxReplies?: number;
}

export type ReplyToReviewCommentResult =
  | { ok: true; comments: ReviewComment[]; reply: ReviewComment; root: ReviewComment }
  | {
      ok: false;
      reason: 'empty' | 'too-long' | 'limit' | 'reply-limit' | 'missing' | 'invalid';
      message: string;
      comments: readonly ReviewComment[];
    };

/**
 * T97: add a reply to a root thread. One level only — a reply to a reply is
 * attached to the thread's root. A reply inherits the root's anchor (workspace,
 * path, oldPath, side, line, lineText, hunkKey), never the author's own; only
 * `body` (trimmed ≤ 4,000 code points), `sessionId`/`source` provenance and
 * timestamps are new. Rejects a missing/foreign target, blank or over-cap
 * bodies, the global 200-comment cap (replies count) and the 30-reply thread
 * cap. The returned list is chronological and immutable.
 */
export function replyToComment(
  comments: readonly ReviewComment[],
  input: ReplyToReviewCommentInput,
  options: ReplyToReviewCommentOptions,
): ReplyToReviewCommentResult {
  const targetId = typeof input?.targetId === 'string' ? input.targetId.trim() : '';
  const target = comments.find((comment) => comment.id === targetId);
  const scope =
    input?.scope === null || input?.scope === undefined ? null : input.scope;
  const scopeWorkspace = scope === null ? null : normalizeWorkspacePath(scope.workspacePath);
  let root: ReviewComment | null = null;
  if (target !== undefined) {
    if (!isReviewReply(target)) {
      root = target;
    } else {
      const parent = comments.find((comment) => comment.id === target.parentId);
      if (
        parent !== undefined &&
        !isReviewReply(parent) &&
        sameReviewComparison(parent, target) &&
        parent.workspacePath === target.workspacePath &&
        parent.path === target.path &&
        parent.side === target.side &&
        parent.line === target.line &&
        parent.endLine === target.endLine &&
        (parent.endLine === undefined || (parent.lineText === target.lineText && parent.oldPath === target.oldPath))
      ) {
        root = parent;
      }
    }
  }
  if (
    target === undefined ||
    root === null ||
    (scope !== null && !sameReviewComparison(root, scope)) ||
    (scopeWorkspace !== null &&
      scopeWorkspace !== normalizeWorkspacePath(root.workspacePath))
  ) {
    return {
      ok: false,
      reason: 'missing',
      message: REVIEW_COMMENT_ERRORS.missing,
      comments,
    };
  }
  const bodyResult = validateReviewCommentBody(input.body);
  if (!bodyResult.ok) {
    return {
      ok: false,
      reason: bodyResult.reason,
      message: bodyResult.message,
      comments,
    };
  }
  const id = typeof options.id === 'string' ? options.id.trim() : '';
  if (
    id.length === 0 ||
    id === root.id ||
    comments.some((comment) => comment.id === id)
  ) {
    return {
      ok: false,
      reason: 'invalid',
      message: 'Could not create this reply.',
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
  const maxReplies = Math.max(
    0,
    Number.isFinite(options.maxReplies)
      ? Math.trunc(options.maxReplies as number)
      : MAX_REVIEW_REPLIES_PER_THREAD,
  );
  const replyCount = comments.filter(
    (comment) => isReviewReply(comment) && comment.parentId === root.id,
  ).length;
  if (replyCount >= maxReplies) {
    return {
      ok: false,
      reason: 'reply-limit',
      message: REVIEW_COMMENT_ERRORS.replyLimit,
      comments,
    };
  }
  const now =
    typeof options.now === 'number' && Number.isFinite(options.now)
      ? Math.max(0, Math.trunc(options.now))
      : Date.now();
  const reply: ReviewComment = {
    id,
    workspacePath: root.workspacePath,
    sessionId: scope === null ? root.sessionId : normalizeSessionId(scope.sessionId),
    source: scope === null ? root.source : normalizeReviewSource(scope.source),
    ...checkedComparison(root),
    path: root.path,
    oldPath: root.oldPath ?? null,
    side: root.side,
    line: root.line,
    ...(root.endLine === undefined ? {} : { endLine: root.endLine }),
    lineText: root.lineText,
    hunkKey: root.hunkKey,
    body: bodyResult.body,
    author: REVIEW_COMMENT_AUTHOR,
    createdAt: now,
    updatedAt: now,
    parentId: root.id,
    resolved: false,
    resolvedAt: null,
  };
  return {
    ok: true,
    comments: sortReviewComments([...comments, reply]),
    reply,
    root,
  };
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

// ---------------------------------------------------------------------------
// T97: resolve / reopen
// ---------------------------------------------------------------------------

export type SetReviewCommentResolvedResult =
  | { ok: true; comments: ReviewComment[]; thread: ReviewComment; changed: boolean }
  | {
      ok: false;
      reason: 'missing' | 'not-root';
      message: string;
      comments: readonly ReviewComment[];
    };

/**
 * T97: resolve or reopen one root thread. Only a root can be resolved — a
 * reply id is rejected with `resolveRootOnly`; its state is inherited for
 * display. Resolving stamps `resolvedAt = max(createdAt, now)`; reopening
 * clears it. `updatedAt` is untouched (resolution is not a body edit, so the
 * card is never marked `edited`). Repeating the current state is a no-op.
 */
export function setCommentResolved(
  comments: readonly ReviewComment[],
  id: string,
  resolved: boolean,
  now: number = Date.now(),
): SetReviewCommentResolvedResult {
  const index = comments.findIndex((comment) => comment.id === id);
  if (index < 0) {
    return {
      ok: false,
      reason: 'missing',
      message: REVIEW_COMMENT_ERRORS.missing,
      comments,
    };
  }
  const current = comments[index];
  if (isReviewReply(current)) {
    return {
      ok: false,
      reason: 'not-root',
      message: REVIEW_COMMENT_ERRORS.resolveRootOnly,
      comments,
    };
  }
  const desired = resolved === true;
  if ((current.resolved === true) === desired) {
    return { ok: true, comments: [...comments], thread: current, changed: false };
  }
  const timestamp =
    typeof now === 'number' && Number.isFinite(now) ? Math.trunc(now) : Date.now();
  const next: ReviewComment = {
    ...current,
    resolved: desired,
    resolvedAt: desired ? Math.max(current.createdAt, timestamp) : null,
  };
  const nextComments = [...comments];
  nextComments[index] = next;
  return { ok: true, comments: nextComments, thread: next, changed: true };
}

/**
 * Delete one comment by id; unknown ids return the same array reference.
 * T97: deleting a root comment cascades to its replies (the whole thread goes
 * — the UI confirm copy names the reply count); deleting a reply removes only
 * that reply and leaves the root thread intact.
 */
export function removeReviewComment(
  comments: readonly ReviewComment[],
  id: string,
): ReviewComment[] {
  const target = comments.find((comment) => comment.id === id);
  if (target === undefined) return comments as ReviewComment[];
  const cascadeRootId = isReviewReply(target) ? null : target.id;
  const next = comments.filter(
    (comment) =>
      comment.id !== id && (cascadeRootId === null || comment.parentId !== cascadeRootId),
  );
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
  comment: Pick<ReviewComment, 'path' | 'line' | 'endLine' | 'side'>,
): string {
  return reviewCommentQuoteDetail({ ...comment, parentId: null });
}

/**
 * T97: quote source detail for a comment. Roots keep the T77 `path:line`
 * (`(old)` on the old side); replies add `(reply)` / `(old reply)` so the quote
 * card and composed prompt identify them as a reply in the thread.
 */
export function reviewCommentQuoteDetail(
  comment: Pick<ReviewComment, 'path' | 'line' | 'endLine' | 'side' | 'parentId'>,
): string {
  const span = comment.endLine === undefined ? comment.line : `${comment.line}–${comment.endLine}`;
  const base = `${normalizeCommentPath(comment.path)}:${span}`;
  const old = comment.side === 'old';
  if (isReviewReply(comment)) return old ? `${base} (old reply)` : `${base} (reply)`;
  return old ? `${base} (old)` : base;
}

/**
 * Build the composer quote draft for a review comment: the card reads
 * `Review comment · <path>:<line>` and the quoted text carries the commented
 * code line plus the comment body. Goes through the shared T46/T49 quote
 * pipeline (cap/dedupe/limit, blockquote formatting, send/queue/steer), so the
 * sent prompt contains the same context the user saw in the card.
 *
 * T97: for a reply, pass the thread root as `parent` — the quoted text keeps
 * the code line, adds a capped `Reply to You: <root excerpt>` line and then
 * `Reply: <body>`, and the detail becomes `path:line (reply)`. Roots are
 * unchanged. The shared per-quote 1,200-char cap still applies afterwards.
 */
export function reviewCommentQuoteDraft(
  comment: Pick<
    ReviewComment,
    'path' | 'line' | 'endLine' | 'side' | 'lineText' | 'body' | 'parentId'
  >,
  parent?: Pick<ReviewComment, 'body' | 'author'> | null,
): QuoteDraft | null {
  const body = sanitizeCommentBody(comment.body);
  if (body.length === 0) return null;
  if (comment.endLine !== undefined && !validReviewRange(comment.line, comment.endLine, comment.lineText)) return null;
  const lineText = comment.endLine === undefined ? normalizeAnchorLineText(comment.lineText) : comment.lineText;
  let text: string;
  if (isReviewReply(comment)) {
    const lines: string[] = [];
    if (lineText.length > 0) lines.push(lineText);
    const parentBody = parent === undefined || parent === null ? '' : sanitizeCommentBody(parent.body);
    if (parentBody.length > 0) {
      const excerpt = capReviewCommentText(
        parentBody.replace(/\s+/g, ' ').trim(),
        MAX_REVIEW_REPLY_QUOTE_PARENT,
      );
      lines.push(`Reply to ${parent?.author ?? REVIEW_COMMENT_AUTHOR}: ${excerpt}`);
    }
    lines.push(`Reply: ${body}`);
    text = lines.join('\n');
  } else {
    text = lineText.length > 0 ? `${lineText}\nComment: ${body}` : `Comment: ${body}`;
  }
  // Preserve both endpoints and the old/reply qualifier on long paths.
  const location = reviewCommentQuoteDetail(comment);
  const points = comment.endLine === undefined ? [] : Array.from(location);
  const detail = normalizeQuoteDetail(points.length > MAX_QUOTE_DETAIL_CHARS
    ? '…' + points.slice(1 - MAX_QUOTE_DETAIL_CHARS).join('') : location, 'review-comment');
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

/** T97: one-line capped snippet for a collapsed resolved-thread summary bar. */
export function reviewThreadSnippet(
  body: string,
  max: number = MAX_REVIEW_THREAD_SNIPPET,
): string {
  const flat = sanitizeCommentBody(body).replace(/\s+/g, ' ').trim();
  return capReviewCommentText(flat, max);
}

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
