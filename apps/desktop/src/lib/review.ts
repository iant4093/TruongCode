// Pure helpers behind the T30 session-wide Review panel: file grouping,
// summary labels, status marks, keyboard selection and the review shortcut.
// No React/DOM/Tauri here so the grouping and shortcut rules are unit-testable
// and shared by `ReviewPanel.tsx`, `App.tsx` and the command palette.

import type {
  ReviewFile,
  ReviewFileStatus,
  ReviewSource,
  ReviewTotals,
  SessionReview,
} from '../contract';

/** Fixed display order of the review groups (Modified first, Renamed last). */
export const REVIEW_GROUP_ORDER: readonly ReviewFileStatus[] = [
  'modified',
  'added',
  'deleted',
  'renamed',
];

/** Human group headings. */
export const REVIEW_GROUP_LABELS: Record<ReviewFileStatus, string> = {
  modified: 'Modified',
  added: 'Added',
  deleted: 'Deleted',
  renamed: 'Renamed',
};

/** One-letter status marks shown in each row. */
export const REVIEW_STATUS_LETTERS: Record<ReviewFileStatus, string> = {
  modified: 'M',
  added: 'A',
  deleted: 'D',
  renamed: 'R',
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

// ---------------------------------------------------------------------------
// Native review sources
// ---------------------------------------------------------------------------

/** Source tabs in display order. */
export const REVIEW_SOURCES: readonly ReviewSource[] = ['session', 'uncommitted', 'branch', 'committed'];

/** Short labels on the source selector. */
export const REVIEW_SOURCE_LABELS: Record<ReviewSource, string> = {
  session: 'Session',
  uncommitted: 'Uncommitted',
  branch: 'Branch',
  committed: 'Committed',
};

/** Tooltips describing each source. */
export const REVIEW_SOURCE_TITLES: Record<ReviewSource, string> = {
  session: 'Changes since this session started',
  uncommitted: 'Working tree changes vs HEAD',
  branch: 'Branch commits and working tree changes against a base ref',
  committed: 'Only commits on this branch since it diverged from the base',
};

export function reviewUsesBase(source: ReviewSource) {
  return source === 'branch' || source === 'committed';
}

/** Match labels from the guarded Git comparison. Never turn arbitrary
 * stored text or an option edited in the DOM into a requested Git ref. */
export function reviewRef(name: unknown): name is string {
  return typeof name === 'string' && name.length > 0 && name.length <= 213 &&
    new TextEncoder().encode(name.replace(/^refs\/(?:heads|remotes)\//, '')).length <= 200 &&
    name.split('/').every(part => /^[\p{Alphabetic}\p{N}_+][\p{Alphabetic}\p{N}_.+-]*$/u.test(part) &&
      !part.endsWith('.') && !part.endsWith('.lock') && !part.includes('..'));
}

export function committedReview(review: SessionReview, base: string | null, whitespace: boolean) {
  return review.source === 'committed' && review.is_git === true && review.baseline === null &&
    reviewRef(review.base) && (base === null || review.base === base) &&
    (review.current_branch == null || reviewRef(review.current_branch)) &&
    review.ignore_whitespace === whitespace;
}

/** The review's source, defaulting to `session` for pre-T68 payloads/mocks. */
export function reviewSourceOf(review: SessionReview | null): ReviewSource {
  return review?.source ?? 'session';
}

/** Normalize an untrusted source string (e.g. from storage) to a known source. */
export function normalizeReviewSource(value: unknown): ReviewSource {
  return value === 'uncommitted' || value === 'branch' || value === 'committed' ? value : 'session';
}

/** `vs main` — the Branch scope label for a base ref (`''` when absent). */
export function reviewBaseLabel(base: string | null | undefined): string {
  const trimmed = base?.trim() ?? '';
  return trimmed.length > 0 ? `vs ${trimmed}` : '';
}

/** Empty-state copy for each source. */
export function reviewEmptyMessage(
  source: ReviewSource,
  base?: string | null,
  ignoreWhitespace = false,
): string {
  if (source === 'committed') {
    if (!base) return 'Committed comparison unavailable. Choose a base branch.';
    return ignoreWhitespace ? 'No non-whitespace changes committed against ' + base + '.' :
      'No changes committed against ' + base + '.';
  }
  // T102: when the Git `-w` filter is active an empty review may simply mean
  // every change was whitespace; say so rather than claiming a clean tree.
  if (ignoreWhitespace && source !== 'session') {
    const trimmed = base?.trim() ?? '';
    if (source === 'uncommitted') return 'No non-whitespace changes in the working tree.';
    return trimmed.length > 0
      ? `No non-whitespace changes against ${trimmed}.`
      : 'No non-whitespace changes against the base branch.';
  }
  if (source === 'uncommitted') return 'Working tree is clean.';
  if (source === 'branch') {
    const trimmed = base?.trim() ?? '';
    return trimmed.length > 0
      ? `No changes against ${trimmed}.`
      : 'No changes against the base branch.';
  }
  return 'No session changes yet.';
}

// ---------------------------------------------------------------------------
// T102 — ignore-whitespace toggle (`git diff -w`)
// ---------------------------------------------------------------------------

/** Toolbar label for the T102 ignore-whitespace toggle. */
export const REVIEW_IGNORE_WHITESPACE_LABEL = 'Ignore whitespace';

/** Honest hint shown beside the disabled toggle on the Session source. */
export const REVIEW_WHITESPACE_SESSION_HINT =
  'Ignore whitespace applies to Uncommitted, Branch and Committed reviews.';

/** Whether a source supports the real `git diff --ignore-all-space` filter. */
export function reviewSupportsIgnoreWhitespace(source: ReviewSource): boolean {
  return source === 'uncommitted' || reviewUsesBase(source);
}

/**
 * Effective filter state: the panel remembers the toggle for Git sources, but
 * the Session snapshot source never sends or applies it.
 */
export function reviewIgnoreWhitespaceActive(
  ignoreWhitespace: boolean,
  source: ReviewSource,
): boolean {
  return ignoreWhitespace && reviewSupportsIgnoreWhitespace(source);
}

/** Availability of the Git-backed sources for the current review metadata. */
export interface ReviewSourceAvailability {
  /** `Uncommitted` can be selected. */
  uncommitted: boolean;
  /** Both comparisons can be selected (a Git repo with at least one base ref). */
  branch: boolean;
  /** Candidate base refs from the latest review response. */
  bases: string[];
  /** Short muted note shown beside the tabs (non-Git / no base). */
  note: string | null;
}

/**
 * Derive selector availability from the latest review's additive metadata.
 *
 * A pre-T68 payload (or a mock) without `is_git` leaves every source enabled —
 * the host gives the clean error when a Git source is actually requested. Once
 * metadata is known, non-Git workspaces disable all Git sources, and a Git
 * repo with no candidate base disables Branch and Committed.
 */
export function reviewSourceAvailability(review: SessionReview | null): ReviewSourceAvailability {
  const bases = (review?.bases ?? []).filter((base) => base.trim().length > 0);
  if (review?.is_git === undefined) {
    return { uncommitted: true, branch: true, bases, note: null };
  }
  if (!review.is_git) {
    return {
      uncommitted: false,
      branch: false,
      bases: [],
      note: 'Not a git repository.',
    };
  }
  return {
    uncommitted: true,
    branch: bases.length > 0,
    bases,
    note: bases.length === 0 ? 'No base branch available.' : null,
  };
}

/**
 * Base options for either comparison: the currently returned base first, then
 * the requested base, then every candidate from Git metadata — deduped.
 */
export function reviewBaseOptions(
  review: SessionReview | null,
  selectedBase?: string | null,
): string[] {
  const options: string[] = [];
  const push = (value: string | null | undefined) => {
    const trimmed = value?.trim() ?? '';
    if (trimmed.length > 0 && !options.includes(trimmed)) options.push(trimmed);
  };
  push(review?.base);
  push(selectedBase);
  for (const base of review?.bases ?? []) push(base);
  return options;
}

/**
 * Value shown in the base `<select>`: the user's explicit choice, else the base
 * the host resolved, else the auto base (first candidate), else `''`.
 */
export function selectedReviewBase(
  review: SessionReview | null,
  explicitBase: string | null,
): string {
  const chosen = explicitBase?.trim() ?? '';
  if (chosen.length > 0) return chosen;
  const resolved = review?.base?.trim() ?? '';
  if (resolved.length > 0) return resolved;
  return review?.bases?.[0]?.trim() ?? '';
}
