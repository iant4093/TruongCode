import type { WorkspaceFileChange, WorkspaceFilesChangedEvent } from '../contract';
import { matchWorkspaceChange } from './workspaceWatch';
import type { ReviewComment } from './reviewComments';
import type { ReviewCommentTarget, ReviewQuoteOrigin } from './reviewCommentReveal';

export type QuotedThread = Pick<ReviewQuoteOrigin, 'comment' | 'root'>;
export function sameCommentRow(a: ReviewComment, b: ReviewComment | undefined) {
  return a === b || !!b && a.endLine === b.endLine &&
    (Object.keys(a) as (keyof ReviewComment)[]).every(key => a[key] === b[key]);
}

export function sameCommentRows(a: ReviewComment[], b: ReviewComment[]) {
  return a.length === b.length && a.every((row, i) => sameCommentRow(row, b[i]));
}

export type ReviewRows = ReviewComment[] | null;
export type ReviewRead = { owner: ReviewQuoteOrigin['owner']; file?: string };
export type ReviewObservation = {
  read: ReviewRead;
  result: 'loading' | 'unavailable' | ((target: ReviewCommentTarget) => boolean);
};

type DiffState = 'watched' | 'different' | 'unavailable' | ReviewRead;
export type ReviewEvidence = { displayed: ReviewComment[]; saved: ReviewRows; diff?: DiffState };

/** Track notifications since the displayed read began, even before the
 * first quote. Retain only a bounded batch of local changes while open. */
export function watchReviewFiles(workspace: string) {
  const touched = new Set<string>();
  let truncated = false;
  return {
    workspace,
    record(event: Pick<WorkspaceFilesChangedEvent, 'paths' | 'truncated'>) {
      if (truncated) return;
      for (const entry of event.paths) {
        touched.add(entry.path);
        if (entry.kind === 'renamed' && entry.from) touched.add(entry.from);
      }
      if (event.truncated || touched.size > 256) {
        touched.clear();
        truncated = true;
      }
    },
    changed(path: string, oldPath: string | null) {
      const paths = Array.from(touched, (path): WorkspaceFileChange => ({ path, kind: 'any' }));
      const batch = { paths, truncated };
      return !!matchWorkspaceChange(batch, path) || (!!oldPath && !!matchWorkspaceChange(batch, oldPath));
    },
  };
}

export type ReviewFileWatch = ReturnType<typeof watchReviewFiles>;

/** A watcher supersedes any older in-flight read, including a read of the
 * very same path. Only a subsequent explicit display can clear the warning. */
export function checkReviewDiff(
  origin: ReviewQuoteOrigin, evidence: ReviewEvidence, change?: ReviewObservation, changed?: (path: string) => boolean,
) {
  const { owner, comment, target } = origin;
  if (changed?.(comment.path) || (comment.oldPath && changed?.(comment.oldPath))) {
    return { ...evidence, diff: 'watched' as const };
  }
  if (!change) return evidence;
  const { read, result } = change;
  if (read.owner.workspace !== owner.workspace || read.owner.sessionId !== owner.sessionId ||
      read.owner.createdAt !== owner.createdAt ||
      (read.file && read.file !== comment.path && read.file !== comment.oldPath)) return evidence;
  if (result === 'loading') return { ...evidence, diff: read };
  if (read !== evidence.diff) return evidence;
  const diff: DiffState | undefined = result === 'unavailable' ? 'unavailable'
    : target && result(target) ? undefined : 'different';
  return { ...evidence, diff };
}

/** Bind only the quoted row and, for a reply, its quoted parent. Review
 * can display local edits that did not fit in the saved record. */
function relevant(origin: QuotedThread, rows: ReviewComment[]) {
  return captured(origin).flatMap(item => rows.filter(row =>
    row.workspacePath === item.workspacePath && row.id === item.id));
}

function captured({ comment, root }: QuotedThread) {
  return root ? [root, comment] : [comment];
}

export function exactReviewRows(origin: QuotedThread, rows: ReviewRows) {
  return rows !== null && captured(origin).every(item =>
    sameCommentRows([item], rows.filter(row => row.id === item.id)));
}

export function inspectReviewQuote(
  origin: ReviewQuoteOrigin, before: ReviewEvidence | undefined,
  displayed: ReviewComment[] | undefined, saved: ReviewRows | undefined,
): ReviewEvidence {
  const rows = displayed ? relevant(origin, displayed) : before?.displayed ?? captured(origin);
  const durable = saved === undefined ? (before ? before.saved : rows) : saved && relevant(origin, saved);
  if (before && sameCommentRows(before.displayed, rows) && (durable === before.saved ||
      (durable && before.saved && sameCommentRows(before.saved, durable)))) return before;
  return { displayed: rows, saved: durable, diff: before ? before.diff : origin.watched ? 'watched' : undefined };
}

export function reviewQuoteWarning(origin: ReviewQuoteOrigin, evidence: ReviewEvidence) {
  const { saved, displayed, diff } = evidence;
  if (typeof diff === 'object') return 'Checking these lines against Review…';
  if (!saved || !sameCommentRows(saved, displayed)) return 'The saved Review comment could not be verified.';
  if (displayed.length !== (origin.root ? 2 : 1)) return 'The original Review comment was deleted.';
  if (!exactReviewRows(origin, displayed)) return origin.root
    ? 'The quoted reply or its parent changed.'
    : 'The original Review comment changed.';
  if (diff === 'watched') return 'The file may have changed since Review loaded these lines.';
  if (diff === 'unavailable') return 'Review could not verify these lines.';
  if (diff === 'different') return 'These lines or the Review comparison changed.';
  if (!origin.target) return 'These lines could not be verified against the displayed diff.';
  return null;
}
