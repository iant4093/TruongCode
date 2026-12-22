import { MAX_ATTACHMENT_COUNT, MAX_TOTAL_ATTACHMENT_BYTES, isPendingContext, sameComposerOrigin, type PendingAttachment } from './attachments';
import { MAX_CONTEXT_BYTES } from './localContext';
import { MAX_DRAFT_LENGTH } from './drafts';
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
    failed.pendingAttachments.reduce((sum, item) => sum + item.size, 0) <= MAX_TOTAL_ATTACHMENT_BYTES &&
    failed.quotes.length <= MAX_QUOTES &&
    failed.quotes.every((quote) => quote.text.length <= MAX_FILE_CONTEXT_CHARS &&
      quote.commentDraft === undefined &&
      (quote.comment === undefined || validQuoteComment(quote.comment)));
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
