// Only Review can attach an origin. No path, quote label or message text can
// recreate it. The association dies with the last live quote object.
import type { ReviewFile, ReviewSource, SessionReview } from '../contract';
import type { QuoteDraft } from './messageQuotes';
import type { ReviewComment } from './reviewComments';

export interface ReviewCommentTarget {
  scope: object;
  source: ReviewSource;
  base: string | null;
  branch: string | null;
  comparison: string | null;
  snapshot: string | null;
  snapshotTime: number | null;
  whitespace: boolean;
  path: string;
  oldPath: string | null;
  status: ReviewFile['status'];
  comment: ReviewComment;
  root: ReviewComment | null;
}

const origins = new WeakMap<QuoteDraft, ReviewCommentTarget>();

export function locateReviewQuote(draft: QuoteDraft, origin: ReviewCommentTarget) {
  if (draft.role === 'review-comment') origins.set(draft, origin);
}

export function reviewQuoteTarget(draft: QuoteDraft) {
  return draft.role === 'review-comment' ? origins.get(draft) : undefined;
}

export function inheritReviewTarget(from: QuoteDraft, to: QuoteDraft) {
  const link = reviewQuoteTarget(from);
  if (link) locateReviewQuote(to, link);
}

export function reviewTargetFile(target: ReviewCommentTarget, review: SessionReview, session: string | null) {
  if ((review.source ?? 'session') !== target.source ||
      review.session_id !== (session ?? '00000000-0000-0000-0000-000000000000') ||
      (review.base ?? null) !== target.comparison || (review.current_branch ?? null) !== target.branch ||
      (review.baseline?.snapshot_id ?? null) !== target.snapshot ||
      (review.baseline?.created_at ?? null) !== target.snapshotTime ||
      (review.ignore_whitespace ?? false) !== target.whitespace) return null;
  if (!Array.isArray(review.files) || review.files.some(file => typeof file?.path !== 'string')) return null;
  const key = target.path.normalize('NFC').toLowerCase();
  const matches = review.files.filter(file => file.path.normalize('NFC').toLowerCase() === key);
  const file = matches[0];
  return matches.length === 1 && file && file.path === target.path &&
    (file.old_path ?? null) === target.oldPath && file.status === target.status &&
    file.binary === false && file.truncated === false && typeof file.diff === 'string' ? file : null;
}

export interface ReviewCommentRequest {
  target: ReviewCommentTarget;
  valid: () => boolean;
  open: () => void;
  finish: (problem?: string) => void;
}
