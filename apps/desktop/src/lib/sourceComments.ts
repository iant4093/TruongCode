// Saved notes keep a file fingerprint and line numbers. The source itself is
// only read from the displayed file when the user adds a note to the prompt.
import type { WorkspaceFileContent } from '../contract';
import { validTabPath } from './fileTabs';
import { fileQuoteDetail, MAX_FILE_CONTEXT_CHARS, normalizeQuoteDetail, type QuoteDraft } from './messageQuotes';
import { MAX_REVIEW_COMMENTS, validateReviewCommentBody } from './reviewComments';

export const SOURCE_COMMENTS_KEY = 'truongcode.ui.sourceComments.v1';
const MAX_STORAGE_LENGTH = 1024 * 1024;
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
  draft: boolean;
  items: readonly SourceComment[];
  /** Return a visible error if this snapshot is stale or storage is full. */
  save: (comments: readonly SourceComment[]) => string | null;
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

export function replaceSourceComments(
  notes: readonly StoredSourceComment[],
  owner: SourceOwner,
  next: readonly SourceComment[],
): StoredSourceComment[] | string {
  if (!validOwner(owner) || !next.every(validComment)) return 'Could not verify the file or chat.';
  const updated = notes.filter((note) => !belongs(note, owner));
  for (const note of next) updated.push(fields({ ...note, ...owner }));
  if (new Set(updated.map((note) => note.id)).size !== updated.length) return 'Comment already exists.';
  // Reserve space for the session ID when a new thread adopts these notes.
  if (updated.length > MAX_REVIEW_COMMENTS ||
      JSON.stringify(updated).length + updated.filter((note) => note.session === null).length *
        MAX_SESSION_LENGTH > MAX_STORAGE_LENGTH) {
    return 'Source comment storage is full. Delete or shorten a comment first.';
  }
  return updated;
}

/** Only the confirmed response to the first send may name this draft. */
export function adoptSourceComments(notes: StoredSourceComment[], workspace: string, session: string): StoredSourceComment[] {
  if (!validSession(session) || !notes.some((note) => note.session === null && note.workspace === workspace)) return notes;
  return notes.map((note) => note.session === null && note.workspace === workspace ? { ...note, session } : note);
}

export function loadSourceComments(): StoredSourceComment[] {
  try {
    const raw = localStorage.getItem(SOURCE_COMMENTS_KEY);
    if (!raw || raw.length > MAX_STORAGE_LENGTH) return [];
    const list: unknown = JSON.parse(raw);
    if (!Array.isArray(list) || list.length > MAX_REVIEW_COMMENTS) return [];
    const seen = new Set<string>();
    const valid: StoredSourceComment[] = [];
    for (const entry of list) {
      if (!entry || !validSession(entry.session) || !validOwner(entry) || !validComment(entry) || seen.has(entry.id)) continue;
      seen.add(entry.id);
      valid.push(fields(entry));
    }
    return valid;
  } catch {
    return [];
  }
}

export function saveSourceComments(notes: readonly StoredSourceComment[]): boolean {
  try {
    const named = notes.filter((note) => note.session !== null);
    if (named.length > MAX_REVIEW_COMMENTS || !named.every((note) => validOwner(note) && validComment(note))) return false;
    const encoded = JSON.stringify(named.map(fields));
    if (encoded.length > MAX_STORAGE_LENGTH) return false;
    if (named.length) localStorage.setItem(SOURCE_COMMENTS_KEY, encoded);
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
  const prefix = normalizeQuoteDetail(detail) === location ? '' : 'File: ' + location + '\n';
  const source = lines.slice(note.first - 1, note.last).join('\n');
  const text = prefix + source + '\nComment: ' + note.body;
  if (Array.from(text).length > MAX_FILE_CONTEXT_CHARS) {
    return 'The lines and comment exceed 12,000 characters. Shorten the comment or select fewer lines.';
  }
  return { role: 'file-comment', detail, text, turnId: '', messageId: null };
}
