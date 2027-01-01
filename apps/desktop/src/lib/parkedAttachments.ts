import {
  isPendingContext, isPendingDocument, isPendingImage, isPendingRecording,
  MAX_ATTACHMENT_COUNT, MAX_IMAGE_BYTES, MAX_IMAGE_COUNT, MAX_PDF_BYTES,
  MAX_TOTAL_ATTACHMENT_BYTES, MAX_TOTAL_IMAGE_BYTES, sniffBase64ImageMime, sniffBase64Pdf,
  type PendingAttachment,
} from './attachments';
import { appendAttachmentMarks, restoreMarks, saveMarks, type SavedMarks } from './attachmentMentions';
import { contextError, MAX_CONTEXT_BYTES } from './localContext';
import { MAX_RECORDINGS, recordingBytes } from './recordings';
import { isPrivateCommand, isPrivatePrefix } from './secretCommands';
import { DRAFTS_STORAGE_KEY, MAX_DRAFT_LENGTH, replaceSavedDraft } from './drafts';
import { normalizeSessionId } from './sessionMentions';
import { readSessionState, SESSION_STATE_STORAGE_KEY, type SessionUiState } from './sessionState';
import { validAccessWorkspace } from './workspaceAccess';
import type { MessageQuote } from './messageQuotes';
import { canHoldQuotes, originalHeldQuotes, parkQuotes, type ParkedQuotes } from './parkedQuotes';
import type { UnsentMessage } from './sendRecovery';
import type { WorkbenchState } from './workbench';

// This window only. A saved root owns one complete, ordered tray. Never
// retain a session, editor, source path, permission, pending read or send.
export interface ParkedFiles {
  readonly workspace: string;
  readonly session: string;
  readonly created: number;
  readonly draft: string;
  readonly files: readonly PendingAttachment[];
  readonly quotes?: ParkedQuotes;
  readonly bytes: number;
}
type Visibility = Pick<SessionUiState, 'archived' | 'hidden'>;
interface Display {
  board: Pick<WorkbenchState, 'workspacePath' | 'activeSessionId' | 'activeSession' | 'sessions'> &
    Partial<Pick<WorkbenchState, 'turns'>>;
  quotes?: readonly MessageQuote[];
  sessionUi: Visibility;
  pendingDelete: { hiddenIds: string[] } | null;
  phase: string;
  draft: string;
  historyCursor: number | null;
  historyDraft: string;
  pendingAttachments: PendingAttachment[];
  attachmentRead: symbol | null;
  pendingSessionId: string | null;
  setupReconfigure: boolean;
  shellMode: boolean;
  sendingTurnId: string | null;
  rejected: readonly Pick<UnsentMessage, 'activeSessionId' | 'heldForReview'>[];
  retainedSubmission?: object;
  parkedAttachments: readonly ParkedFiles[];
}

export const PARKED_LIMIT = 6;
export const PARKED_BUDGET = MAX_TOTAL_ATTACHMENT_BYTES;
function visible(state: Visibility, id: string) {
  const matches = (key: string) => normalizeSessionId(key) === id;
  return !state.archived.some(matches) && !state.hidden.some(matches);
}

function owner(state: Display, id: string) {
  // A held draft is independent of the current editor. Parking a second
  // tray on a chat switch must not discard either one.
  if (state.rejected.some(row => row.activeSessionId === id && !row.heldForReview)) return null;
  return savedRoot(state, id);
}

function savedRoot(state: Display, id: string) {
  const { board } = state;
  if (state.phase !== 'ready' || !validAccessWorkspace(board.workspacePath) ||
      normalizeSessionId(id) !== id || id === '00000000-0000-0000-0000-000000000000' ||
      !visible(state.sessionUi, id) || state.pendingDelete?.hiddenIds.some(key => normalizeSessionId(key) === id)) return null;
  const rows = board.sessions.filter(row => normalizeSessionId(row.id) === id);
  const root = rows[0];
  if (rows.length !== 1 || root.id !== id || root.parent_id !== null ||
      !Number.isSafeInteger(root.created_at) || root.created_at <= 0) return null;
  if (board.activeSessionId === id && (board.activeSession?.id !== id ||
      board.activeSession.parent_id !== null || board.activeSession.created_at !== root.created_at)) return null;
  return root.created_at;
}

export function ownsHeldFollowUp(state: Display,
  row: Pick<UnsentMessage, 'activeSessionId' | 'workspacePath' | 'sessionCreatedAt'>,
) {
  return !!row.activeSessionId && row.workspacePath === state.board.workspacePath &&
    savedRoot(state, row.activeSessionId) === row.sessionCreatedAt;
}

// Keep inactive messages in the same bounded window list. Retaining
// a row never authorizes reading it or restoring it to another workspace.
export function retainSavedSubmission(
  state: Display, row: Pick<UnsentMessage, 'activeSessionId' | 'workspacePath' | 'sessionCreatedAt'>,
) {
  if (row.workspacePath === state.board.workspacePath) return ownsHeldFollowUp(state, row);
  const id = row.activeSessionId;
  const { board } = state;
  return !!id && normalizeSessionId(id) === id && id !== '00000000-0000-0000-0000-000000000000' &&
    state.phase === 'ready' && validAccessWorkspace(board.workspacePath) && validAccessWorkspace(row.workspacePath) &&
    !!row.sessionCreatedAt && Number.isSafeInteger(row.sessionCreatedAt) && row.sessionCreatedAt > 0 &&
    visible(state.sessionUi, id) && !state.pendingDelete?.hiddenIds.some(key => normalizeSessionId(key) === id) &&
    board.activeSessionId !== id && board.activeSession?.id !== id &&
    !board.sessions.some(session => normalizeSessionId(session.id) === id);
}

/** A hold has its own text, unlike a tray parked during navigation. A
 * later edit in another window must neither overwrite nor discard it. */
export function visibleForHold(id: string, source = readSessionState()) {
  return !!source && visible(source, id);
}

export function heldAfterExternalEdit(rows: readonly UnsentMessage[], event: StorageEvent) {
  if ((event.key !== SESSION_STATE_STORAGE_KEY && event.key !== null) || !rows.some(row => row.heldForReview)) return rows;
  const source = readSessionState({ getItem: () => event.newValue, setItem() { throw new Error('Read only'); } });
  if (!source) return rows;
  const kept = rows.filter(row => !row.heldForReview || (row.activeSessionId && visible(source, row.activeSessionId)));
  return kept.length === rows.length ? rows : kept;
}

export function canHoldFiles(s: Display) {
  const id = s.board.activeSessionId;
  return !!id && (s.pendingAttachments.length > 0 || !!s.quotes?.length) && !s.attachmentRead &&
    (!s.quotes?.length || canHoldQuotes(s.quotes)) &&
    !s.pendingSessionId && !s.shellMode && !s.setupReconfigure && !s.sendingTurnId &&
    !s.retainedSubmission && s.historyCursor === null && s.draft.length <= MAX_DRAFT_LENGTH &&
    !/^[\s\p{Cc}\p{Cf}\u2065]*\//u.test(s.draft) && !isPrivatePrefix(s.draft) && !isPrivateCommand(s.draft) &&
    !!owner(s, id);
}

// Keep only a weak witness to the exact immutable, ordered tray that was
// reviewed. A copied, reordered or reconstructed tray cannot be appended.
const heldTrays = new WeakSet<PendingAttachment[]>();

export function heldFiles(s: Display) {
  if (!canHoldFiles(s)) return;
  const files = checkedTray(s.pendingAttachments, s.draft);
  if (!files) return;
  Object.freeze(files);
  heldTrays.add(files);
  return files;
}

export function originalHeldTray(row: UnsentMessage) {
  return row.heldForReview && heldTrays.has(row.pendingAttachments) &&
    (row.quotes.length ? originalHeldQuotes(row.quotes) : row.pendingAttachments.length > 0);
}

/** Always take the ordered files and bytes from the original tray. Only
 * positions of the same intact named links can change in a held edit. */
export function editedHeldFiles(row: UnsentMessage, draft: string, marks: SavedMarks) {
  if (!originalHeldTray(row)) return;
  if (!row.pendingAttachments.some(file => file.mentions?.length)) return row.pendingAttachments;
  const shifted = restoreMarks(row.pendingAttachments, draft, marks);
  if (shifted.some((file, index) => {
    const before = row.pendingAttachments[index].mentions ?? [];
    return before.length !== (file.mentions?.length ?? 0) ||
      before.some((mark, i) => file.mentions?.[i].label !== mark.label);
  })) return;
  const files = checkedTray(shifted, draft);
  if (!files) return;
  Object.freeze(files);
  heldTrays.add(files);
  return files;
}

// Only unrelated held roots that can remain in this window qualify for a
// reviewed move. Check live storage again even if its event hasn't arrived.
export function canKeepMoveHolds(s: Omit<Display, 'rejected'> & { rejected: readonly UnsentMessage[] }, id: string) {
  if (s.board.activeSessionId !== id || !savedRoot(s, id)) return false;
  const ui = readSessionState();
  if (!ui || !visible(ui, id)) return false;
  let found = false;
  for (const row of s.rejected) {
    if (row.activeSessionId === id) return false;
    if (!row.heldForReview || row.workspacePath !== s.board.workspacePath) continue;
    if (!row.activeSessionId || !visible(ui, row.activeSessionId) ||
        !ownsHeldFollowUp(s, row) || !originalHeldTray(row)) return false;
    found = true;
  }
  return found;
}

export function appendedFiles(row: UnsentMessage, draft: string) {
  if (!originalHeldTray(row)) return;
  const files = appendAttachmentMarks(row.pendingAttachments, row.draft, draft);
  return files && checkedTray(files, draft);
}

function checkedTray(files: PendingAttachment[], draft: string) {
  if (!files.length) return [];
  const saved = snapshot(files, draft, saveMarks(files));
  if (!saved || saved.files.some((file, i) =>
      (file.mentions?.length ?? 0) !== (files[i].mentions?.length ?? 0))) return;
  return [...saved.files];
}

function originalDraft(s: Display) {
  return s.historyCursor === null ? s.draft : s.historyDraft;
}

/** Validate the already staged, inline payload once. Never reinterpret an
 * untrusted filename as a path, a textarea substring as a file reference,
 * or a display URL as the source of an attachment. */
function snapshot(files: PendingAttachment[], text: string, marks: SavedMarks) {
  if (!files.length || files.length > MAX_ATTACHMENT_COUNT) return null;
  const seen = new Set<string>();
  let media = 0, context = 0, images = 0, imageBytes = 0, recordings = 0;
  for (const file of files) {
    if (!file.id || file.id.length > 256 || seen.has(file.id) || !file.name || file.name.length > 400 ||
        /[\\/\p{Cc}\p{Cs}\p{Bidi_Control}]/u.test(file.name) ||
        !Number.isSafeInteger(file.size) || file.size <= 0) return null;
    seen.add(file.id);
    if (isPendingContext(file)) {
      context += file.size;
      if (context > MAX_CONTEXT_BYTES || contextError(file, file.media_type === 'text/x-directory-list')) return null;
      continue;
    }
    media += file.size;
    if (media > MAX_TOTAL_ATTACHMENT_BYTES || recordingBytes(file.data) !== file.size) return null;
    if (isPendingDocument(file)) {
      if (file.size > MAX_PDF_BYTES || !sniffBase64Pdf(file.data)) return null;
    } else if (isPendingRecording(file)) {
      if (++recordings > MAX_RECORDINGS) return null;
    } else {
      imageBytes += file.size;
      const prefix = 'data:' + file.media_type + ';base64,';
      if (++images > MAX_IMAGE_COUNT || imageBytes > MAX_TOTAL_IMAGE_BYTES || file.size > MAX_IMAGE_BYTES ||
          sniffBase64ImageMime(file.data) !== file.media_type || file.previewUrl?.length !== prefix.length + file.data.length ||
          !file.previewUrl.startsWith(prefix) || !file.previewUrl.endsWith(file.data)) return null;
    }
  }
  // The bytes are immutable strings. Detach mutable metadata from the old
  // tray and its undo stack, preserving only pre-existing, intact spans.
  const saved = restoreMarks(files, text, marks).map(file => Object.freeze({
    ...file,
    ...(isPendingImage(file) && file.optimization && { optimization: Object.freeze({ ...file.optimization }) }),
    ...(file.mentions && { mentions: Object.freeze(file.mentions.map(mark => Object.freeze({ ...mark }))) }),
  }));
  return { files: Object.freeze(saved), bytes: media + context };
}

function parkedOwner(row: ParkedFiles) {
  return { kind: 'chat' as const, sessionId: row.session, workspace: row.workspace, createdAt: row.created };
}

/** Equal expected and replacement values make replaceSavedDraft a strictly
 * read-only comparison, including for an empty draft with just an image. */
export function stillSaved(row: ParkedFiles) {
  const ui = readSessionState();
  return !!ui && visible(ui, row.session) && !!replaceSavedDraft(row.session, row.draft, row.draft, undefined, parkedOwner(row));
}

/** Check the event itself, even if an intervening edit or archive was
 * already reversed in another window. No storage changes are made here. */
export function afterExternalEdit(rows: readonly ParkedFiles[], event: StorageEvent) {
  if (!rows.length || (event.key !== null && event.key !== DRAFTS_STORAGE_KEY &&
      event.key !== SESSION_STATE_STORAGE_KEY)) return rows;
  if (!event.newValue || !event.key) return [];
  const source = { getItem: () => event.newValue, setItem() { throw new Error('Read only'); } };
  const ui = event.key === SESSION_STATE_STORAGE_KEY && readSessionState(source);
  const kept = rows.filter(row => ui === false
    ? !!replaceSavedDraft(row.session, row.draft, row.draft, source, parkedOwner(row))
    : ui && visible(ui, row.session));
  return kept.length === rows.length ? rows : kept;
}

// Only a primary can own a tray. A worker is a read-only destination, so
// establish its path back to that primary without making it an owner.
function workerLinks(state: Display) {
  const rows = new Map<string, Display['board']['sessions'][number] | null>();
  for (const row of state.board.sessions) {
    const id = normalizeSessionId(row.id);
    if (id) rows.set(id, id !== row.id || rows.has(id) ? null : row);
  }
  const exclude = (id: string) => rows.delete(normalizeSessionId(id) ?? '');
  state.sessionUi.archived.forEach(exclude);
  state.sessionUi.hidden.forEach(exclude);
  state.pendingDelete?.hiddenIds.forEach(exclude);
  for (const row of state.rejected) if (row.activeSessionId && !row.heldForReview) exclude(row.activeSessionId);
  return rows;
}

function inspectingWorker(from: Display, to: Display, primary: string, destination: string) {
  const active = to.board.activeSession;
  if (active?.id !== destination || !active.parent_id || to.pendingSessionId !== null ||
      to.setupReconfigure || to.sendingTurnId || to.retainedSubmission || to.attachmentRead ||
      to.pendingAttachments.length || to.quotes?.length) return false;
  const before = workerLinks(from);
  const after = workerLinks(to);
  let id = destination;
  while (id !== primary) {
    const prior = before.get(id);
    const row = after.get(id);
    if (!prior || !row || id === '00000000-0000-0000-0000-000000000000' ||
        !row.parent_id || row.parent_id !== prior.parent_id || row.created_at !== prior.created_at ||
        !Number.isSafeInteger(row.created_at) || row.created_at <= 0) return false;
    if (id === destination && (row.parent_id !== active.parent_id || row.created_at !== active.created_at)) return false;
    // Visiting each link once also rejects cycles in imported history.
    before.delete(id);
    id = row.parent_id;
  }
  // capture and reconcileAttachments check the same primary before and after.
  return true;
}

function capture(from: Display, to: Display, marks: SavedMarks): ParkedFiles | undefined {
  const session = from.board.activeSessionId;
  const destination = to.board.activeSessionId;
  const workspace = from.board.workspacePath;
  if (!session || !destination || session === destination || from.pendingSessionId !== destination ||
      workspace !== to.board.workspacePath || (!from.pendingAttachments.length && !from.quotes?.length) || from.attachmentRead ||
      from.sendingTurnId || from.retainedSubmission || from.setupReconfigure || from.shellMode ||
      (!owner(to, destination) && !inspectingWorker(from, to, session, destination))) return;
  const created = owner(from, session);
  const draft = originalDraft(from);
  if (!created || draft.length > MAX_DRAFT_LENGTH || isPrivateCommand(draft) || isPrivatePrefix(draft)) return;
  const quotes = parkQuotes(from.quotes, from.board);
  const saved = from.pendingAttachments.length ? snapshot(from.pendingAttachments, draft,
    from.historyCursor === null ? saveMarks(from.pendingAttachments) : marks) :
    quotes ? { files: Object.freeze([]), bytes: 0 } : undefined;
  if (!saved) return;
  const row = Object.freeze({ session, workspace, created, draft, ...saved, ...(quotes && { quotes }) });
  if (stillSaved(row)) return row;
}

export function reconcileAttachments(
  previous: Display, next: Display, savedDraft: (id: string) => string, marks: SavedMarks,
): readonly ParkedFiles[] {
  const added = capture(previous, next, marks);
  const rows = next.parkedAttachments;
  if (!added && !rows.length) return rows;
  const result: ParkedFiles[] = [];
  let bytes = 0;
  for (const row of added ? [added, ...rows] : rows) {
    if (result.length >= PARKED_LIMIT) break;
    if (row.workspace !== next.board.workspacePath || owner(next, row.session) !== row.created ||
        savedDraft(row.session) !== row.draft || (row !== added && row.session === added?.session) ||
        (next.board.activeSessionId === row.session && (next.pendingAttachments.length ||
          next.sendingTurnId || next.retainedSubmission || originalDraft(next) !== row.draft))) continue;
    // A storage event can arrive later than the return trip. Recheck only
    // the newly displayed tray here, and again when Restore is pressed.
    if (previous.board.activeSessionId !== row.session && next.board.activeSessionId === row.session &&
        !stillSaved(row)) continue;
    if (bytes + row.bytes > PARKED_BUDGET) continue;
    bytes += row.bytes;
    if (row.quotes && row.session === next.board.activeSessionId && next.quotes?.length) {
      if (row.files.length) result.push(withoutQuotes(row));
    } else result.push(row);
  }
  return result.length === rows.length && result.every((item, i) => item === rows[i]) ? rows : result;
}

export function withoutQuotes(row: ParkedFiles): ParkedFiles {
  const { session, workspace, created, draft, files, bytes } = row;
  return Object.freeze({ session, workspace, created, draft, files, bytes });
}

export function currentParkedFiles(state: Display) {
  const session = state.board.activeSessionId;
  if (!session || !state.parkedAttachments.length || state.historyCursor !== null || state.shellMode ||
      state.setupReconfigure || state.pendingSessionId || state.sendingTurnId || state.retainedSubmission ||
      state.attachmentRead || state.pendingAttachments.length) return;
  const row = state.parkedAttachments.find(item => item.session === session);
  if (row && !(row.quotes && state.quotes?.length) && row.workspace === state.board.workspacePath && row.draft === state.draft &&
      owner(state, session) === row.created) return row;
}
