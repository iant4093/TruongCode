import type { FilesReviewTarget, SessionReview } from '../contract';
import { gitTicket } from './fileTreeGit';
import { validTabPath } from './fileTabs';

export interface FilesReviewRequest {
  target: FilesReviewTarget;
  sessionId: string | null;
  anchor: HTMLElement;
}

export const unavailableFileReview = 'This change is unavailable. Refresh Files and try again.';

export function matchesFilesRequest(request: FilesReviewRequest, session: string | null, workspace: string): boolean {
  const { target } = request;
  return request.sessionId === session && !!workspace && target.expectedWorkspace === workspace &&
    !!gitTicket(target.statusTicket) && validTabPath(target.path) &&
    !target.path.split('/').some(part => part.startsWith('.'));
}

/** Guard the entire response. Even a second row at the requested path is
 * ambiguous. A file request must never default to the first review row. */
export function exactFileReview(review: SessionReview, request: FilesReviewRequest): boolean {
  const id = request.sessionId ?? '00000000-0000-0000-0000-000000000000';
  const [file] = review.files;
  return review.session_id === id && review.source === 'uncommitted' && review.is_git === true &&
    !review.ignore_whitespace && !review.base && review.files.length === 1 &&
    review.totals.files === 1 && review.totals.truncated === false &&
    file.path === request.target.path && file.old_path == null &&
    (file.status === 'added' || file.status === 'modified') &&
    file.binary === false && file.truncated === false && typeof file.diff === 'string' && !!file.diff;
}
