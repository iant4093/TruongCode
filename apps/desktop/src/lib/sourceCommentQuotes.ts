import type { MessageQuote, QuoteDraft } from './messageQuotes';
import type { StoredSourceComment as Row } from './sourceComments';
import type { ReviewComment } from './reviewComments';
import { reviewQuoteOrigin, type ReviewQuoteOrigin } from './reviewCommentReveal';
import {
  checkReviewDiff, inspectReviewQuote, reviewQuoteWarning, type ReviewEvidence, type ReviewObservation, type ReviewRows,
} from './reviewCommentQuotes';

type Session = { workspacePath: string; activeSessionId: string | null; activeSession?: { created_at: number } | null };
type RecordView = { notes: readonly Row[]; blocked: boolean };
type Check = {
  saved?: () => RecordView;
  reviewRows?: ReviewComment[];
  savedReview?: () => ReviewRows;
  externalReviewChange?: boolean;
  sourceChanged?: boolean;
  reviewRead?: ReviewObservation;
  fileChanged?: (path: string) => boolean;
  preview?: { path: string; digest: Promise<string>; result?: string };
  retry?: boolean;
  verified?: Row;
};

interface FileOrigin {
  original: Row;
  createdAt?: number;
}

export type ExcerptOwner = Readonly<{ workspace: string; session: string; created: number }>;
type ExcerptOrigin = { excerpt: ExcerptOwner };
type Origin = FileOrigin | ReviewQuoteOrigin | ExcerptOrigin;
interface Checkpoint {
  review?: ReviewEvidence;
  current?: Row;
  saved?: Row | false;
  wrongChat: boolean;
  pending?: Promise<string>;
  fileChanged?: boolean;
  retry?: boolean;
  approved?: MessageQuote;
}

export type SourceQuoteChecks = ReadonlyMap<Origin, Checkpoint>;
type Staged = {
  quotes: readonly MessageQuote[];
  sourceChecks: SourceQuoteChecks;
  sourceComments: readonly Row[];
  board: Session;
};

// Only a real Add to chat gesture carries a source. Never infer a link from
// the abbreviated label or a copy of the body. This data is never serialized.
const origins = new WeakMap<QuoteDraft, FileOrigin>();
// Restored text is deliberately detached. It grants neither navigation
// nor a way to re-read a file, saved comment or comparison.
const excerpts = new WeakMap<MessageQuote, ExcerptOrigin>();

export function bindDetachedExcerpt(card: MessageQuote, owner: ExcerptOwner) {
  excerpts.set(card, { excerpt: owner });
}

export function isDetachedExcerpt(card: MessageQuote) {
  return excerpts.has(card);
}

function originOf(card: MessageQuote) {
  return excerpts.get(card) ?? origins.get(card) ?? reviewQuoteOrigin(card);
}

export function sameSourceComment(a?: Row | false, b?: Row | false) {
  return a === b || (!!a && !!b && a.id === b.id && a.workspace === b.workspace &&
    a.session === b.session && a.path === b.path && a.first === b.first && a.last === b.last &&
    a.fingerprint === b.fingerprint && a.body === b.body);
}

export function bindSourceQuote(draft: QuoteDraft, original: Row, createdAt?: number) {
  if (draft.role === 'file-comment') origins.set(draft, { original, createdAt });
}

export function inheritSourceQuote(from: QuoteDraft, to: MessageQuote) {
  const origin = origins.get(from);
  if (origin) origins.set(to, origin);
}

function warning(origin: Origin, check: Checkpoint) {
  if (check.wrongChat) return 'This quote belongs to an earlier chat. Remove it before sending.';
  if ('excerpt' in origin) return 'Saved excerpt. It may be out of date.';
  if ('owner' in origin) {
    const stale = check.review && reviewQuoteWarning(origin, check.review);
    return stale ?? (check.retry ? 'Review the comment before retrying.' : null);
  }
  const { original } = origin;
  if (check.pending) return 'Checking this quote against the opened file…';
  if (check.saved === false || !sameSourceComment(check.saved, check.current)) {
    return 'The saved file comment could not be verified.';
  }
  if (!check.current) return 'The original file comment was deleted.';
  if (!sameSourceComment(check.current, original)) return 'The original file comment changed.';
  if (check.fileChanged) return 'The file may have changed since you quoted these lines.';
  if (check.retry) return 'Review the file quote before retrying.';
  return null;
}

export function sourceQuoteReview(checks: SourceQuoteChecks | undefined, quote: MessageQuote) {
  const origin = originOf(quote);
  const check = origin && checks?.get(origin);
  if (!check) return null;
  const message = warning(origin, check);
  if (!message) return null;
  const pending = !!check.pending || typeof check.review?.diff === 'object';
  return { message, approved: check.approved === quote, canKeep: !check.wrongChat && !pending };
}

/** File identity is usable only while the exact saved comment still
 * belongs to this composer. A watcher notification alone still permits an
 * explicit read, so an unchanged snapshot can be verified again. */
export function sourceQuoteTarget(checks: SourceQuoteChecks | undefined, quote: MessageQuote) {
  const origin = origins.get(quote);
  const check = origin && checks?.get(origin);
  if (!check || check.wrongChat || origin.original.fingerprint.startsWith('live-') ||
      !sameSourceComment(check.current, origin.original) || !sameSourceComment(check.saved, origin.original)) return;
  return { note: origin.original, checking: !!check.pending };
}

export function needsSourceReview({ sourceChecks, quotes }: Staged) {
  return quotes.some(quote => sourceQuoteReview(sourceChecks, quote)?.approved === false);
}

export function keepSourceQuote<S extends Staged>(state: S, quote: MessageQuote): S {
  const origin = originOf(quote);
  const check = origin && state.sourceChecks.get(origin);
  if (!check || check.approved === quote || !state.quotes.includes(quote) ||
      quote.commentDraft !== undefined || !sourceQuoteReview(state.sourceChecks, quote)?.canKeep) return state;
  const sourceChecks = new Map(state.sourceChecks);
  sourceChecks.set(origin, { ...check, approved: quote });
  return { ...state, sourceChecks };
}

export function hasSourceQuote(quotes: readonly MessageQuote[], path: string) {
  return quotes.some(quote => origins.get(quote)?.original.path === path);
}

/** Check local evidence only. Revision identity guards an in-flight prompt
 * expansion, while observing a file change alone is never a draft edit. */
export function checkSourceQuotes<S extends Staged>(state: S, check: Check = {}): S {
  const { sourceChecks, quotes, board, sourceComments } = state;
  if (!sourceChecks.size && !quotes.length) return state;
  let updated: Map<Origin, Checkpoint> | undefined;
  let record: RecordView | undefined;
  let reviewRecord: ReviewRows | undefined;
  let count = 0;
  for (const quote of quotes) {
    const origin = originOf(quote);
    if (!origin) continue;
    count++;
    const before = sourceChecks.get(origin);
    if ('excerpt' in origin) {
      const { workspace, session, created } = origin.excerpt;
      const wrongChat = board.workspacePath !== workspace || board.activeSessionId !== session ||
        board.activeSession?.created_at !== created;
      // A previous decision does not cover another restoration, a retry,
      // a new source notification or a changed card.
      if (before && before.wrongChat === wrongChat && (!before.approved || before.approved === quote) &&
          !check.retry && !check.fileChanged && !check.externalReviewChange &&
          !check.reviewRows && !check.sourceChanged) continue;
      updated ??= new Map(sourceChecks);
      updated.set(origin, { wrongChat });
      continue;
    }
    if ('owner' in origin) {
      const { owner } = origin;
      const wrongChat = board.workspacePath !== owner.workspace || board.activeSessionId !== owner.sessionId ||
        (board.activeSession?.created_at ?? null) !== (owner.createdAt ?? null);
      if (reviewRecord === undefined && check.savedReview && !wrongChat) reviewRecord = check.savedReview();
      const notes = inspectReviewQuote(origin, before?.review, check.reviewRows, wrongChat ? undefined : reviewRecord);
      const review = checkReviewDiff(origin, notes, check.reviewRead, check.fileChanged);
      if (before && !check.retry && before.review === review && before.wrongChat === wrongChat &&
          !(check.externalReviewChange && !review.saved) && (!before.approved || before.approved === quote)) continue;
      updated ??= new Map(sourceChecks);
      updated.set(origin, { review, wrongChat, retry: check.retry || before?.retry });
      continue;
    }
    const { original } = origin;
    const wrongChat = board.workspacePath !== original.workspace || board.activeSessionId !== original.session ||
      board.activeSession?.created_at !== origin.createdAt;
    const matches = (row: Row) => row.id === original.id && row.path === original.path &&
      row.workspace === original.workspace && row.session === original.session;
    const current = sourceComments.find(matches);
    let saved = before && sameSourceComment(before.current, current) ? before.saved : current;
    if (check.saved && original.session !== null && !wrongChat) {
      try {
        record ??= check.saved();
        saved = record.blocked ? false : record.notes.find(matches);
      } catch {
        saved = false;
      }
    }
    let pending = before?.pending;
    let fileChanged = before?.fileChanged;
    const { preview } = check;
    const changed = check.fileChanged?.(original.path);
    if (changed) {
      pending = undefined;
      fileChanged = true;
    } else if (check.verified?.path === original.path) {
      pending = undefined;
      fileChanged = check.verified.fingerprint !== original.fingerprint;
    } else if (preview?.path === original.path) {
      if (preview.result === undefined) pending = preview.digest;
      else if (pending === preview.digest) {
        pending = undefined;
        fileChanged = preview.result !== original.fingerprint;
      }
    }
    if (before && !check.retry && !changed && pending === before.pending && !!fileChanged === !!before.fileChanged &&
        wrongChat === before.wrongChat && sameSourceComment(before.current, current) &&
        sameSourceComment(before.saved, saved) && (!before.approved || before.approved === quote)) continue;
    updated ??= new Map(sourceChecks);
    updated.set(origin, { current, saved, wrongChat, pending, fileChanged, retry: check.retry || before?.retry });
  }
  if (!updated && count === sourceChecks.size) return state;
  updated ??= new Map(sourceChecks);
  for (const origin of updated.keys()) {
    if (!quotes.some(quote => originOf(quote) === origin)) updated.delete(origin);
  }
  return { ...state, sourceChecks: updated };
}
