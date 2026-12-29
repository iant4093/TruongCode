import { MAX_ATTACHMENT_COUNT, MAX_TOTAL_ATTACHMENT_BYTES, isPendingContext, sameComposerOrigin, type PendingAttachment } from './attachments';
import { MAX_CONTEXT_BYTES } from './localContext';
import { MAX_DRAFT_LENGTH } from './drafts';
import { ordinaryDraft } from './queueDraft';
import { MAX_FILE_CONTEXT_CHARS, MAX_QUOTES, validQuoteComment, type MessageQuote } from './messageQuotes';
import type { WorkbenchState } from './workbench';

export interface AttachmentRead {
  current: () => boolean;
  release: () => void;
}

interface Draft {
  draft: string;
  pendingAttachments: PendingAttachment[];
  quotes: readonly MessageQuote[];
}

type Origin = Pick<WorkbenchState, 'activeSessionId' | 'workspacePath'>;

export interface ComposerState extends Draft {
  board: Origin & { activeSession?: { created_at: number } | null };
  attachmentRead: symbol | null;
  composerRevision: number;
  composerOwner: number;
}

/** Memory-only. Never retain an entire workbench, expanded prompt, command
 * overrides, access mode or one-turn service tier along with the user's text. */
export interface RejectedDraft extends Draft, Origin {
  sessionCreatedAt?: number;
  composerOwner: number;
}

/** Stable only within this window. Even identical failed prompts have
 * separate identities and may carry different attachments or quotes. */
export interface UnsentMessage extends RejectedDraft {
  readonly sequence: number;
  /** An explicit temporary hold shares the recovery budget. It has never
   * been submitted and never acquires an automatic delivery action. */
  readonly heldForReview?: true;
}

export const MAX_UNSENT_MESSAGES = 8;
export const MAX_UNSENT_MEDIA_BYTES = 2 * MAX_TOTAL_ATTACHMENT_BYTES;

function mediaBytes(input: Pick<Draft, 'pendingAttachments'>): number {
  return input.pendingAttachments.reduce((total, file) => total + file.size, 0);
}

/** Use a fixed window budget, independently of the number of open chats.
 * The caller keeps the current draft in the editor when there is no room. */
export function recoveryFull(
  entries: readonly RejectedDraft[], next: Pick<Draft, 'pendingAttachments'>,
): boolean {
  if (entries.length >= MAX_UNSENT_MESSAGES) return true;
  if (!next.pendingAttachments.length) return false;
  let total = mediaBytes(next);
  for (const entry of entries) total += mediaBytes(entry);
  return !Number.isSafeInteger(total) || total < 0 || total > MAX_UNSENT_MEDIA_BYTES;
}

export function composerEmpty(input: Draft & { attachmentRead: symbol | null }): boolean {
  return !input.attachmentRead && !input.draft.length && !input.pendingAttachments.length &&
    !input.quotes.length;
}

/** Owner changes invalidate anonymous drafts even after an A → B → A trip.
 * Persisted roots may be recovered only by explicit choice after returning. */
export function ownsRejectedDraft(input: ComposerState, failed: RejectedDraft): boolean {
  return sameComposerOrigin(failed, input.board) &&
    (failed.sessionCreatedAt === undefined || failed.sessionCreatedAt === input.board.activeSession?.created_at) &&
    (failed.activeSessionId !== null || failed.composerOwner === input.composerOwner);
}

export function hasUnsent(input: ComposerState & { rejected: readonly UnsentMessage[] }): boolean {
  return input.rejected.some(row => ownsRejectedDraft(input, row));
}

export function sameSubmission(start: ComposerState, now: ComposerState): boolean {
  return !start.attachmentRead && !now.attachmentRead && !changedInputs(start, now) &&
    now.composerRevision === start.composerRevision &&
    start.board.activeSession?.created_at === now.board.activeSession?.created_at &&
    now.composerOwner === start.composerOwner && sameComposerOrigin(start.board, now.board);
}

/** A single retained payload has at most the existing staging budget and a
 * normal-sized draft. Never truncate text or recover only some of the files. */
export function keepRejectedDraft(failed: RejectedDraft): boolean {
  return failed.draft.length <= MAX_DRAFT_LENGTH &&
    failed.pendingAttachments.length <= MAX_ATTACHMENT_COUNT &&
    failed.pendingAttachments.reduce((n, file) => n + (isPendingContext(file) ? file.size : 0), 0) <= MAX_CONTEXT_BYTES &&
    failed.pendingAttachments.every(file => Number.isSafeInteger(file.size) && file.size >= 0) &&
    mediaBytes(failed) <= MAX_TOTAL_ATTACHMENT_BYTES &&
    failed.quotes.length <= MAX_QUOTES &&
    failed.quotes.every((quote) => quote.text.length <= MAX_FILE_CONTEXT_CHARS &&
      quote.commentDraft === undefined &&
      (quote.comment === undefined || validQuoteComment(quote.comment)));
}

// A held message is never pasted into a command, generated context or
// protected text. Keep a files-only addition from changing a single space
// in the current draft. All textarea lengths and ranges are UTF-16.
export function appendedDraftText(current: string, held: UnsentMessage): string | undefined {
  if (!held.heldForReview || !held.activeSessionId || !held.sessionCreatedAt ||
      (!held.pendingAttachments.length && !held.quotes.length) || !keepRejectedDraft(held) ||
      !current || current.length > MAX_DRAFT_LENGTH) return;
  const words = !!held.draft.trim();
  const draft = words ? current.trimEnd() + '\n\n' + held.draft : current;
  if (draft.length > MAX_DRAFT_LENGTH) return;
  const ordinary = (text: string) =>
    !/^[\s\p{Cc}\p{Cf}\u2065]*(?:[!/]|$)/u.test(text) && ordinaryDraft(text);
  if (!ordinary(current) || (words && (!ordinary(held.draft) || !ordinary(draft)))) return;
  return draft;
}

export function rejectedDraft(input: ComposerState): RejectedDraft {
  return {
    activeSessionId: input.board.activeSessionId,
    ...(input.board.activeSession && { sessionCreatedAt: input.board.activeSession.created_at }),
    workspacePath: input.board.workspacePath,
    composerOwner: input.composerOwner,
    draft: input.draft,
    pendingAttachments: input.pendingAttachments,
    quotes: input.quotes,
  };
}

/** The existing App reducer owns the monotonically increasing revision.
 * Reference checks include changes later reversed, e.g. adding then removing
 * a file or starting and canceling a native picker. */
export function changedInputs(before: ComposerState, after: ComposerState): boolean {
  return before.draft !== after.draft || before.pendingAttachments !== after.pendingAttachments ||
    before.quotes !== after.quotes || before.attachmentRead !== after.attachmentRead;
}
