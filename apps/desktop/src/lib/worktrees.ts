// Pure presentation/validation helpers for T37 Git worktrees. Mirrors the
// host's validation and clean error copy from
// `apps/desktop/src-tauri/src/worktrees.rs` so inline form errors match the
// backend and both surfaces (Settings → Worktrees and the new-thread worktree
// picker) render the same labels. No Tauri access here.

import type { WorktreeInfo, WorktreeList } from '../contract';

/** Largest accepted worktree name (mirrors the Rust host). */
export const WORKTREE_NAME_MAX_CHARS = 64;
/** Branch namespace for branches created by TruongCode. */
export const WORKTREE_BRANCH_PREFIX = 'truongcode';
/** Exact copy for a workspace that is not inside a Git working tree. */
export const WORKTREE_NOT_GIT = 'Not a git repository.';
/** Short suffix used to recognise the dirty-removal refusal from the host. */
export const WORKTREE_DIRTY_PREFIX = 'Worktree has uncommitted changes.';
/** Branch fallback for detached HEAD rows. */
export const WORKTREE_DETACHED_LABEL = 'Detached HEAD';
/** Quiet explanation under the non-Git empty state. */
export const WORKTREE_NOT_GIT_HINT =
  'Open a Git repository as your workspace to create and switch between worktrees. Your main checkout stays untouched.';

const RESERVED_NAMES = /^(con|prn|aux|nul|com[1-9]|lpt[1-9])$/;

/**
 * Validate a worktree name exactly like the Rust host (trimmed first):
 * empty → length → `..` → allowed slug characters → trailing `.`/`.lock` →
 * reserved Windows device names. Returns a user-facing message or `null`.
 */
export function validateWorktreeName(raw: string): string | null {
  const name = raw.trim();
  if (name.length === 0) {
    return 'Enter a worktree name.';
  }
  if (Array.from(name).length > WORKTREE_NAME_MAX_CHARS) {
    return `Worktree names must be ${WORKTREE_NAME_MAX_CHARS} characters or fewer.`;
  }
  if (name.includes('..')) {
    return "Worktree names cannot contain '..'.";
  }
  if (!/^[A-Za-z0-9]/.test(name) || /[^A-Za-z0-9._-]/.test(name)) {
    return "Use letters, numbers, '.', '_' or '-' for the worktree name, starting with a letter or number.";
  }
  const lower = name.toLowerCase();
  if (lower.endsWith('.') || lower.endsWith('.lock')) {
    return "Worktree names cannot end with '.' or '.lock'.";
  }
  const stem = lower.split('.')[0] ?? '';
  if (RESERVED_NAMES.test(stem)) {
    return 'That worktree name is reserved. Choose another name.';
  }
  return null;
}

/** Branch created for a worktree name (`truongcode/<name>`). */
export function worktreeBranchName(name: string): string {
  return `${WORKTREE_BRANCH_PREFIX}/${name.trim()}`;
}

/** True when a host error is the non-Git empty state (not a generic failure). */
export function isNotGitRepository(message: string | null | undefined): boolean {
  return (message ?? '').trim() === WORKTREE_NOT_GIT;
}

/** True when a removal failed because the worktree has uncommitted changes. */
export function isDirtyWorktreeError(message: string | null | undefined): boolean {
  return (message ?? '').includes(WORKTREE_DIRTY_PREFIX);
}

/** `No worktrees` / `1 worktree` / `3 worktrees`. */
export function worktreeCountLabel(count: number): string {
  if (!Number.isFinite(count) || count <= 0) {
    return 'No worktrees';
  }
  const whole = Math.trunc(count);
  return whole === 1 ? '1 worktree' : `${whole} worktrees`;
}

/** Branch shown for a row; detached checkouts read as `Detached HEAD`. */
export function worktreeBranchLabel(info: Pick<WorktreeInfo, 'branch'>): string {
  const branch = typeof info.branch === 'string' ? info.branch.trim() : '';
  return branch.length > 0 ? branch : WORKTREE_DETACHED_LABEL;
}

/**
 * Quiet status badges for one row, in display order: Main, Current, Detached,
 * Locked, Prunable. Callers render them as template `Badge`s.
 */
export function worktreeBadges(
  info: Pick<WorktreeInfo, 'is_main' | 'is_current' | 'detached' | 'locked' | 'prunable'>,
): string[] {
  const badges: string[] = [];
  if (info.is_main) badges.push('Main');
  if (info.is_current) badges.push('Current');
  if (info.detached) badges.push('Detached');
  if (info.locked) badges.push('Locked');
  if (info.prunable) badges.push('Prunable');
  return badges;
}

/** Opening needs an existing checkout; prunable rows have no folder to open. */
export function worktreeCanOpen(info: Pick<WorktreeInfo, 'prunable'>): boolean {
  return !info.prunable;
}

/**
 * The main checkout and the active worktree can never be removed. Locked rows
 * stay actionable so the host's clean "locked" refusal is shown in the dialog.
 */
export function worktreeCanRemove(
  info: Pick<WorktreeInfo, 'is_main' | 'is_current'>,
): boolean {
  return !info.is_main && !info.is_current;
}

/** The current worktree row, if the inventory has loaded. */
export function currentWorktree(list: WorktreeList | null): WorktreeInfo | null {
  return list?.worktrees.find((entry) => entry.is_current) ?? null;
}

/**
 * Shorten a long worktree path for a compact row while keeping the trailing
 * folder/branch context. Short paths are returned unchanged; long paths start
 * with `…/` and never exceed `maxChars`.
 */
export function compactWorktreePath(raw: string, maxChars = 44): string {
  const path = raw.trim();
  const limit = Math.max(8, Math.trunc(maxChars));
  if (path.length <= limit) {
    return path;
  }
  const prefix = '…/';
  const keep = limit - prefix.length;
  let tail = path.slice(-keep);
  if (tail.length < path.length) {
    // Drop the leading partial component when the rest still carries meaning.
    const slash = tail.indexOf('/');
    if (slash >= 0) {
      const rest = tail.slice(slash + 1);
      if (rest.length >= 6) {
        tail = rest;
      }
    }
  }
  return `${prefix}${tail}`;
}

/** Options for the base-branch select: Current HEAD first, then local branches. */
export interface WorktreeBaseOption {
  value: string;
  label: string;
}

export function worktreeBaseOptions(branches: readonly string[]): WorktreeBaseOption[] {
  const seen = new Set<string>();
  const options: WorktreeBaseOption[] = [{ value: '', label: 'Current HEAD' }];
  for (const raw of branches) {
    const branch = raw.trim();
    if (branch.length === 0 || branch === 'HEAD' || seen.has(branch)) continue;
    seen.add(branch);
    options.push({ value: branch, label: branch });
  }
  return options;
}

/** Human base label for summaries (`Current HEAD` when blank). */
export function worktreeBaseLabel(base: string | null | undefined): string {
  const trimmed = typeof base === 'string' ? base.trim() : '';
  return trimmed.length > 0 ? trimmed : 'Current HEAD';
}

/**
 * Preview line for the create forms: which branch is created, from what, and
 * where. Uses `…`-free full paths (the form shows the real app data folder).
 */
export function worktreeCreateHint(name: string, base: string, worktreesDir: string): string {
  const trimmed = name.trim();
  const safeName = trimmed.length > 0 ? trimmed : '<name>';
  const branch = worktreeBranchName(safeName);
  const dir = worktreesDir.replace(/\/+$/, '');
  const from = base.trim().length > 0 ? ` from ${base.trim()}` : ' from the current HEAD';
  return `Creates branch ${branch}${from} in ${dir}/${safeName}.`;
}

/** Last path component (used for toasts when a row is no longer listed). */
export function worktreeNameFromPath(path: string): string {
  const trimmed = path.trim().replace(/[\\/]+$/, '');
  if (trimmed.length === 0) return 'worktree';
  const parts = trimmed.split(/[\\/]/);
  return parts[parts.length - 1] || 'worktree';
}

/** What the compact composer location control shows for the current repo. */
export interface ComposerWorktreeControl {
  /** Visible label: worktree name when inside a linked worktree, else `Worktrees`. */
  label: string;
  /** Tooltip with branch/path (current) or repository/error context. */
  title: string;
  /** True when the active workspace is a linked worktree (not the main checkout). */
  active: boolean;
}

export function composerWorktreeControl(
  list: WorktreeList | null,
  error: string | null,
): ComposerWorktreeControl {
  const current = currentWorktree(list);
  if (list !== null && current !== null && !current.is_main) {
    return {
      label: current.name,
      title: `Worktree: ${worktreeBranchLabel(current)} · ${current.path}`,
      active: true,
    };
  }
  if (list !== null) {
    return {
      label: 'Worktrees',
      title: `Worktrees · ${list.repo_name} (${worktreeCountLabel(list.worktrees.length)})`,
      active: false,
    };
  }
  if (isNotGitRepository(error)) {
    return { label: 'Worktrees', title: 'Worktrees — Not a git repository.', active: false };
  }
  return { label: 'Worktrees', title: 'Worktrees', active: false };
}
