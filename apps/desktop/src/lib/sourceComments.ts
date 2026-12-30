// Saved notes keep a file fingerprint and line numbers. The source itself is
// only read from the displayed file when the user adds a note to the prompt.
import { historyKey } from './historyNamespace';
import type { WorkspaceFileContent } from '../contract';
import type { CommentProject } from './commentFiles';
import { validTabPath } from './fileTabs';
import {
  fileQuoteDetail, MAX_FILE_CONTEXT_CHARS, normalizeQuoteDetail, normalizeQuoteTextForSource, type QuoteDraft,
} from './messageQuotes';
import { matchesFileLabel } from './filePathCopy';
import { diagnosticFile } from './lspDiagnostic';
import { splitFileLines } from './files';
import { MAX_REVIEW_COMMENTS, validateReviewCommentBody } from './reviewComments';

export const LEGACY_SOURCE_COMMENTS_KEY = historyKey('truongcode.ui.sourceComments.v1');
export const SOURCE_COMMENTS_KEY = historyKey('truongcode.ui.sourceComments.v2');
export const MAX_SOURCE_RECORD = 1024 * 1024;
const MAX_SESSION_LENGTH = 128;
const MAX_LINES = 512 * 1024 + 1;

export type SourceRange = { first: number; last: number };

export interface SourceComment extends SourceRange {
  id: string;
  fingerprint: string;
  body: string;
}

export interface SourceOwner {
  workspace: string;
  session: string | null;
  path: string;
}

export type StoredSourceComment = SourceOwner & SourceComment;

export interface SourceCommentActions {
  project?: CommentProject;
  draft: boolean;
  items: readonly SourceComment[];
  /** A single verified initial location, never restored from file tabs. */
  reveal?: SourceComment;
  /** Return a visible error if this snapshot is stale or storage is full. */
  save: (comments: readonly SourceComment[], id: string, ready: () => boolean) => string | null | Promise<string | null>;
  repair?: () => Promise<string | null>;
}

function hex(bytes: Uint8Array) {
  return Array.from(bytes, (byte) => byte.toString(16).padStart(2, '0')).join('');
}

export function sourceCommentId(): string {
  return hex(crypto.getRandomValues(new Uint8Array(16)));
}

/** Unrelated edits can shift identical lines, so validate the entire loaded
 * revision. If the webview lacks Web Crypto, only trust this live preview. */
export async function sourceFingerprint(file: Pick<WorkspaceFileContent, 'content' | 'truncated' | 'size'>) {
  try {
    const bytes = new TextEncoder().encode(JSON.stringify([file.size, file.truncated, file.content]));
    return hex(new Uint8Array(await crypto.subtle.digest('SHA-256', bytes)));
  } catch {
    return 'live-' + sourceCommentId();
  }
}

// The viewer and the staged quote can inspect the same immutable preview.
// Share only the in-flight digest. A live fallback must expire on reopening.
const checking = new WeakMap<WorkspaceFileContent, Promise<string>>();

export function loadedSourceFingerprint(file: WorkspaceFileContent) {
  let digest = checking.get(file);
  if (!digest) {
    digest = sourceFingerprint(file).finally(() => checking.delete(file));
    checking.set(file, digest);
  }
  return digest;
}

function validSession(id: unknown): id is string {
  return typeof id === 'string' && id.length <= MAX_SESSION_LENGTH && /^[\w-]+$/.test(id) && id !== 'new';
}

function validOwner(owner: SourceOwner) {
  return typeof owner.workspace === 'string' && owner.workspace.trim().length > 0 && owner.workspace.length <= 4096 &&
    !/[\u0000-\u001f\u007f]/.test(owner.workspace) && (owner.session === null || validSession(owner.session)) &&
    validTabPath(owner.path);
}

function validRange({ first, last }: SourceRange) {
  return Number.isSafeInteger(first) && Number.isSafeInteger(last) && first >= 1 && last >= first && last <= MAX_LINES;
}

function validComment(note: SourceComment) {
  if (typeof note.id !== 'string' || !/^[a-f0-9]{32}$/.test(note.id) ||
      typeof note.fingerprint !== 'string' || !/^(?:[a-f0-9]{64}|live-[a-f0-9]{32})$/.test(note.fingerprint) ||
      !validRange(note)) return false;
  const result = validateReviewCommentBody(note.body);
  return result.ok && result.body === note.body;
}

function fields({ workspace, session, path, id, fingerprint, first, last, body }: StoredSourceComment): StoredSourceComment {
  return { workspace, session, path, id, fingerprint, first, last, body };
}

function belongs(note: StoredSourceComment, owner: SourceOwner) {
  return note.workspace === owner.workspace && note.session === owner.session && note.path === owner.path;
}

export function commentsForSource(notes: readonly StoredSourceComment[], owner: SourceOwner): readonly SourceComment[] {
  return notes.filter((note) => belongs(note, owner));
}

/** Never use a display label, tab history or the active path to recover a comment. */
export function commentsForChat(notes: readonly StoredSourceComment[], workspace: string, session: string | null) {
  return notes.filter(note => note.session === session && note.workspace === workspace &&
    diagnosticFile(workspace, note.path) === note.path)
    .sort((a, b) => a.path === b.path ? a.first - b.first || a.last - b.last : a.path < b.path ? -1 : 1);
}

export function replaceSourceComments(
  notes: readonly StoredSourceComment[],
  owner: SourceOwner,
  next: readonly SourceComment[],
): StoredSourceComment[] | string {
  if (!validOwner(owner) || !next.every(validComment)) return 'Could not verify the file or chat.';
  const updated = notes.filter((note) => !belongs(note, owner));
  const { workspace, session, path } = owner;
  for (const note of next) updated.push(fields({ ...note, workspace, session, path }));
  if (new Set(updated.map((note) => note.id)).size !== updated.length) return 'Comment already exists.';
  // Reserve space for the session ID when a new thread adopts these notes.
  if (updated.length > MAX_REVIEW_COMMENTS ||
      JSON.stringify(updated).length + updated.filter((note) => note.session === null).length *
        MAX_SESSION_LENGTH + 96 > MAX_SOURCE_RECORD) {
    return 'Source comment storage is full. Delete or shorten a comment first.';
  }
  return updated;
}

/** Only the confirmed response to the first send may name this draft. */
export function adoptSourceComments(notes: StoredSourceComment[], workspace: string, session: string): StoredSourceComment[] {
  if (!validSession(session) || !notes.some((note) => note.session === null && note.workspace === workspace)) return notes;
  return notes.map((note) => note.session === null && note.workspace === workspace ? { ...note, session } : note);
}

export interface SourceRecord {
  notes: StoredSourceComment[];
  blocked: boolean;
  revision?: string;
}

/** Salvage recognizable rows for display, but never rewrite an incomplete
 * record. A newer writer may have attached meaning to an unknown field. */
export function decodeSourceComments(raw: string | null, legacy = false): SourceRecord {
  if (raw === null) return { notes: [], blocked: false };
  const unreadable = { notes: [], blocked: true };
  try {
    if (raw.length > MAX_SOURCE_RECORD) return unreadable;
    const record = JSON.parse(raw);
    const bare = Array.isArray(record);
    if (!bare && (legacy || record?.version !== 2 ||
      Object.keys(record).some(key => !['version', 'comments', 'revision'].includes(key)) ||
      ('revision' in record && (typeof record.revision !== 'string' || !/^sc-[a-f0-9]{32}$/.test(record.revision))))) {
      return unreadable;
    }
    const list = bare ? record : record.comments;
    if (!Array.isArray(list) || list.length > MAX_REVIEW_COMMENTS) return unreadable;
    const seen = new Set<string>();
    const valid: StoredSourceComment[] = [];
    let blocked = false;
    for (const entry of list) {
      if (!entry || !validSession(entry.session) || !validOwner(entry) || !validComment(entry) || seen.has(entry.id)) {
        blocked = true;
        continue;
      }
      seen.add(entry.id);
      const note = fields(entry);
      if (Object.keys(entry).length !== Object.keys(note).length) blocked = true;
      valid.push(note);
    }
    return { notes: valid, blocked, revision: bare ? undefined : record.revision };
  } catch {
    return unreadable;
  }
}

export function readSourceRecord() {
  const raw = localStorage.getItem(SOURCE_COMMENTS_KEY);
  const legacy = localStorage.getItem(LEGACY_SOURCE_COMMENTS_KEY);
  const decoded = decodeSourceComments(raw ?? legacy, raw === null);
  // An old window may still be writing. Never pick a winner or clear
  // either collection if the two versions coexist.
  return { raw, legacy, ...decoded, blocked: decoded.blocked || (raw !== null && legacy !== null) };
}

export function loadSourceComments(): StoredSourceComment[] {
  try {
    return readSourceRecord().notes;
  } catch {
    return [];
  }
}

export function encodeSourceComments(notes: readonly StoredSourceComment[], revision?: string): string | null {
  const named = notes.filter(note => note.session !== null);
  if (named.length > MAX_REVIEW_COMMENTS || new Set(named.map(note => note.id)).size !== named.length ||
      !named.every(note => validOwner(note) && validComment(note))) return null;
  const encoded = JSON.stringify({ version: 2, revision, comments: named.map(fields) });
  return encoded.length <= MAX_SOURCE_RECORD ? encoded : null;
}

/** Synchronous compatibility writer for uncoordinated bare records. The
 * workbench uses the revision-checked source comment transaction instead. */
export function saveSourceComments(notes: readonly StoredSourceComment[]): boolean {
  try {
    if (typeof indexedDB !== 'undefined' || typeof navigator.locks?.request === 'function') return false;
    const current = readSourceRecord();
    if (current.blocked || current.revision || current.legacy !== null || !encodeSourceComments(notes)) return false;
    const named = notes.filter(note => note.session !== null);
    if (named.length) localStorage.setItem(SOURCE_COMMENTS_KEY, JSON.stringify(named.map(fields)));
    else localStorage.removeItem(SOURCE_COMMENTS_KEY);
    return true;
  } catch {
    return false;
  }
}

export function sourceLineLabel(range: SourceRange): string {
  return range.first === range.last ? 'Line ' + range.first : 'Lines ' + range.first + '–' + range.last;
}

export function currentSourceComment(
  note: SourceComment,
  fingerprint: string | null,
  file: WorkspaceFileContent,
  lines: readonly string[],
): boolean {
  return !file.binary && note.fingerprint === fingerprint && validRange(note) && note.last <= lines.length &&
    !(file.truncated && note.last === lines.length && !file.content.endsWith('\n'));
}

/** A matching line alone is insufficient when other lines have shifted. */
async function matchingSource(file: WorkspaceFileContent, note: StoredSourceComment) {
  if (!matchesFileLabel(file) || file.path !== note.path ||
      file.binary !== false || file.office !== undefined || typeof file.truncated !== 'boolean' ||
      !Number.isSafeInteger(file.size) || file.size < 0 || typeof file.content !== 'string' ||
      file.content.length > 512 * 1024 || /[\0\p{Cs}]/u.test(file.content) ||
      note.fingerprint.startsWith('live-')) return null;
  const fingerprint = await loadedSourceFingerprint(file);
  return fingerprint === note.fingerprint ? splitFileLines(file.content) : null;
}

/** The navigator needs a complete revision, never an excerpt or a rebuilt chat attachment. */
export async function verifiesSourceComment(file: WorkspaceFileContent, note: StoredSourceComment) {
  if (file.truncated !== false || file.size > 512 * 1024) return false;
  const lines = await matchingSource(file, note);
  return lines !== null && new TextEncoder().encode(file.content).length === file.size &&
    currentSourceComment(note, note.fingerprint, file, lines);
}

/** Rebuild the exact capture from this one requested source snapshot. */
export async function verifiesSourceQuote(file: WorkspaceFileContent, note: StoredSourceComment, quote: QuoteDraft) {
  if (quote.role !== 'file-comment') return false;
  const lines = await matchingSource(file, note);
  if (!lines) return false;
  const draft = sourceCommentQuote(note, note.fingerprint, file, lines);
  return typeof draft !== 'string' && normalizeQuoteDetail(draft.detail, draft.role) === quote.detail &&
    normalizeQuoteTextForSource(draft.role, draft.text) === quote.text;
}

/** Every attach is explicit and all or nothing, including the comment body. */
export function sourceCommentQuote(
  note: SourceComment,
  fingerprint: string | null,
  file: WorkspaceFileContent,
  lines: readonly string[],
): QuoteDraft | string {
  if (!currentSourceComment(note, fingerprint, file, lines)) return 'File changed. Select the current lines and reattach the comment.';
  const detail = fileQuoteDetail(file.path, note.first, note.last);
  const location = file.path + ':' + note.first + (note.first === note.last ? '' : '-' + note.last);
  const prefix = normalizeQuoteDetail(detail, 'file-comment') === location ? '' : 'File: ' + location + '\n';
  const source = lines.slice(note.first - 1, note.last).join('\n');
  const text = prefix + source + '\nComment: ' + note.body;
  if (Array.from(text).length > MAX_FILE_CONTEXT_CHARS) {
    return 'The lines and comment exceed 12,000 characters. Shorten the comment or select fewer lines.';
  }
  return { role: 'file-comment', detail, text, turnId: '', messageId: null };
}
