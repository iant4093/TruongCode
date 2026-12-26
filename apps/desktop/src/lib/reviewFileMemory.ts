import type { ReviewFile, ReviewSource, SessionReview } from '../contract';
import { validTabPath } from './fileTabs';
import { committedReview, reviewUsesBase } from './review';
import { validAccessWorkspace } from './workspaceAccess';

const UUID = /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/;
const KEEP = 24;

export interface ReviewOwner {
  workspace: string;
  sessionId: string | null;
  createdAt?: number | null;
}

export interface ReviewView {
  owner: ReviewOwner;
  source: ReviewSource;
  base: string | null;
  whitespace: boolean;
}

interface Choice extends ReviewOwner {
  path: string;
  oldPath: string | null;
  status: ReviewFile['status'];
  branch: string | null;
}

/** One window's explicit row choices. Never retain a review, its ticket,
 * diff text or a workspace permission. */
export type ReviewFileMemory = Map<string, Choice>;

/** A moved or recreated chat loses its places even if it later moves back. */
export function retireReviewChoices(memory: ReviewFileMemory, owner: ReviewOwner) {
  for (const [key, entry] of memory) {
    if (entry.sessionId === owner.sessionId &&
        (entry.workspace !== owner.workspace || entry.createdAt !== owner.createdAt)) memory.delete(key);
  }
}

const NIL = '00000000-0000-0000-0000-000000000000';

export function validReviewOwner({ sessionId, workspace, createdAt }: ReviewOwner) {
  return typeof workspace === 'string' && workspace.length <= 32768 && validAccessWorkspace(workspace) &&
    (sessionId === null ? createdAt == null : !!sessionId && UUID.test(sessionId) && sessionId !== NIL &&
      createdAt != null && Number.isSafeInteger(createdAt) && createdAt >= 0);
}

export function reviewLocation(view: ReviewView, review: SessionReview, draft = false) {
  const { owner: { sessionId, workspace, createdAt }, source, whitespace } = view;
  if (!validReviewOwner(view.owner) || (!sessionId && (!draft || source === 'session')) ||
      (source === 'session' && whitespace) ||
      review.session_id !== (sessionId ?? NIL) || (review.source ?? 'session') !== source ||
      (review.ignore_whitespace ?? false) !== whitespace) return null;
  const base = review.base ?? null;
  if (reviewUsesBase(source) ? !base || (view.base !== null && view.base !== base) : base !== null) return null;
  if (source === 'committed' && !committedReview(review, view.base, whitespace)) return null;
  const branch = source === 'session' ? null : review.current_branch ?? null;
  if ((source !== 'session' && review.is_git !== true) ||
      [base, branch].some(ref => ref !== null && (typeof ref !== 'string' || ref.length > 1024))) return null;
  return { key: JSON.stringify([workspace, sessionId, createdAt, source, base, whitespace]), branch };
}

export function uniqueReviewFile(review: SessionReview, path: string) {
  if (!validTabPath(path)) return null;
  // Case and Unicode normalization can alias separate-looking entries on
  // both supported platforms. Use them to detect ambiguity, never to match.
  const key = path.normalize('NFC').toLowerCase();
  const matches = review.files.filter(row => typeof row.path === 'string' &&
    row.path.normalize('NFC').toLowerCase() === key);
  const file = matches[0];
  if (matches.length !== 1 || !file || file.path !== path ||
      (file.old_path != null && !validTabPath(file.old_path)) ||
      !['modified', 'added', 'deleted', 'renamed'].includes(file.status)) return null;
  return file;
}

/** Record only an explicit pick. A Find result, timeline jump or single
 * Files request has its own destination and must not change this choice. */
export function rememberReviewFile(memory: ReviewFileMemory, view: ReviewView, review: SessionReview, path: string) {
  const place = reviewLocation(view, review);
  if (!place) return;
  memory.delete(place.key);
  const file = uniqueReviewFile(review, path);
  if (!file) return;
  const { sessionId, workspace, createdAt } = view.owner;
  memory.set(place.key, { sessionId, workspace, createdAt, path,
    oldPath: file.old_path ?? null, status: file.status, branch: place.branch });
  while (memory.size > KEEP) memory.delete(memory.keys().next().value!);
}

/** Resolve strictly against the freshly approved list, with no extra reads. */
export function recallReviewFile(memory: ReviewFileMemory, view: ReviewView, review: SessionReview) {
  const place = reviewLocation(view, review);
  if (!place) return null;
  const entry = memory.get(place.key);
  if (!entry) return null;
  memory.delete(place.key);
  const file = uniqueReviewFile(review, entry.path);
  if (!file || file.status !== entry.status || (file.old_path ?? null) !== entry.oldPath ||
      place.branch !== entry.branch) return null;
  // A successful revisit moves this entry to the newest end of the map.
  memory.set(place.key, entry);
  return file.path;
}
