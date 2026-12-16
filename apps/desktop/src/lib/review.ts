// Pure helpers behind the T30 session-wide Review panel: file grouping,
// summary labels, status marks, keyboard selection and the review shortcut.
// No React/DOM/Tauri here so the grouping and shortcut rules are unit-testable
// and shared by `ReviewPanel.tsx`, `App.tsx` and the command palette.

import type {
  ReviewFile,
  ReviewFileStatus,
  ReviewTotals,
  SessionReview,
} from '../contract';

/** Fixed display order of the review groups (Modified first, Deleted last). */
export const REVIEW_GROUP_ORDER: readonly ReviewFileStatus[] = [
  'modified',
  'added',
  'deleted',
];

/** Human group headings. */
export const REVIEW_GROUP_LABELS: Record<ReviewFileStatus, string> = {
  modified: 'Modified',
  added: 'Added',
  deleted: 'Deleted',
};

/** One-letter status marks shown in each row. */
export const REVIEW_STATUS_LETTERS: Record<ReviewFileStatus, string> = {
  modified: 'M',
  added: 'A',
  deleted: 'D',
};

/** One rendered group: heading, status and its changed files. */
export interface ReviewGroup {
  status: ReviewFileStatus;
  label: string;
  files: ReviewFile[];
}

/** Group changed files in fixed Modified → Added → Deleted order, dropping empty groups. */
export function groupReviewFiles(files: readonly ReviewFile[]): ReviewGroup[] {
  const groups: ReviewGroup[] = [];
  for (const status of REVIEW_GROUP_ORDER) {
    const matching = files.filter((file) => file.status === status);
    if (matching.length > 0) {
      groups.push({ status, label: REVIEW_GROUP_LABELS[status], files: matching });
    }
  }
  return groups;
}

/** Flatten files in the exact order the grouped list renders them. */
export function flattenReviewFiles(files: readonly ReviewFile[]): ReviewFile[] {
  return groupReviewFiles(files).flatMap((group) => group.files);
}

/** `3 files · +12 −4` (singular `1 file`). */
export function reviewSummary(totals: ReviewTotals): string {
  const files = totals.files === 1 ? '1 file' : `${totals.files} files`;
  return `${files} · +${totals.additions} −${totals.deletions}`;
}

/** Status label used in row accessible names and tooltips. */
export function reviewStatusLabel(status: ReviewFileStatus): string {
  return REVIEW_GROUP_LABELS[status];
}

/** First file in rendered order (the default selection), or `null` when clean. */
export function firstReviewPath(files: readonly ReviewFile[]): string | null {
  return flattenReviewFiles(files)[0]?.path ?? null;
}

/**
 * Move the active file by `delta` in rendered group order, wrapping at both
 * ends. A missing/unknown current path starts at the first file; `null` means
 * there are no files to select.
 */
export function nextReviewPath(
  files: readonly ReviewFile[],
  currentPath: string | null,
  delta: number,
): string | null {
  const flat = flattenReviewFiles(files);
  if (flat.length === 0) return null;
  const current = currentPath === null ? -1 : flat.findIndex((file) => file.path === currentPath);
  if (current < 0) return flat[0]?.path ?? null;
  const step = Math.trunc(delta);
  const next = (((current + step) % flat.length) + flat.length) % flat.length;
  return flat[next]?.path ?? null;
}

/** First or last path in rendered order (Home / End). */
export function edgeReviewPath(
  files: readonly ReviewFile[],
  edge: 'first' | 'last',
): string | null {
  const flat = flattenReviewFiles(files);
  if (flat.length === 0) return null;
  return edge === 'first' ? (flat[0]?.path ?? null) : (flat[flat.length - 1]?.path ?? null);
}

/** Whether a review payload has any changed files to show. */
export function hasReviewChanges(review: SessionReview | null): boolean {
  return review !== null && review.files.length > 0;
}

/** Shape of the keyboard event fields the review shortcut inspects. */
export interface ReviewShortcutEvent {
  key: string;
  metaKey: boolean;
  ctrlKey: boolean;
  altKey: boolean;
  shiftKey: boolean;
}

/**
 * OpenCode's review pane shortcut: `mod+alt+b` (or `mod+shift+r`) on macOS and
 * `mod+shift+r` elsewhere (`mod` = ⌘ on macOS, Ctrl on Windows/Linux). This is
 * the same chord OpenCode's `review.toggle` uses; not one of our existing
 * shell shortcuts (⌘B is Home, ⇧⌘R was unused before Review).
 */
export function isReviewShortcut(event: ReviewShortcutEvent, isMac: boolean): boolean {
  const key = event.key.toLowerCase();
  if (isMac) {
    if (event.ctrlKey) return false;
    if (event.metaKey && event.altKey && !event.shiftKey && key === 'b') return true;
    if (event.metaKey && event.shiftKey && !event.altKey && key === 'r') return true;
    return false;
  }
  return (
    event.ctrlKey &&
    !event.metaKey &&
    !event.altKey &&
    event.shiftKey &&
    key === 'r'
  );
}

/** Render a review error into one short line (host errors arrive as strings). */
export function describeReviewError(reason: unknown): string {
  if (typeof reason === 'string' && reason.trim().length > 0) return reason.trim();
  if (reason instanceof Error && reason.message.trim().length > 0) return reason.message.trim();
  return 'Could not load changes.';
}
