// Pure presentation/validation helpers for T37 Git worktrees. Mirrors the
// host's validation and clean error copy from
// `apps/desktop/src-tauri/src/worktrees.rs` so inline form errors match the
// backend and both surfaces (Settings → Worktrees and the new-thread worktree
// picker) render the same labels. No Tauri access here.

import type {
  WorktreeInfo,
  WorktreeList,
  WorktreeSettings,
  WorktreeStartupResult,
  WorktreeStartupStatus,
} from '../contract';
import { validNativeTicket, validWorktreeCommit } from '../contract';
import { normalizeProjectPath } from './projects';

export type WorktreePickerTarget = 'name' | 'location' | 'branch' | 'create';

/** Git reports the checkout containing the workspace, including when a user
 * opens a subfolder. Never use another repository's last loaded inventory. */
export function worktreesForWorkspace(list: WorktreeList | null, workspace: string): boolean {
  if (!Array.isArray(list?.worktrees) || !Array.isArray(list.branches)) return false;
  const current = list.worktrees.filter((row) => row.is_current);
  if (current.length !== 1 || current[0].prunable) return false;
  const root = normalizeProjectPath(current[0].path);
  const path = normalizeProjectPath(workspace);
  if (!root || !normalizeProjectPath(list.repo_root) || /(^|\/)\.{1,2}(\/|$)/.test(path)) return false;
  if (current[0].is_main && root !== normalizeProjectPath(list.repo_root)) return false;
  return path === root || path.startsWith(root.endsWith('/') ? root : root + '/');
}

/** The inventory and startup configuration come from separate host calls.
 * Both a linked checkout and its primary must show the primary config. */
export function worktreeSettingsMatch(list: WorktreeList, settings: WorktreeSettings): boolean {
  const root = normalizeProjectPath(list.repo_root);
  return !!root && typeof settings.startup === 'string' &&
    normalizeProjectPath(settings.config_path) === root.replace(/\/$/, '') + '/opencode.toml';
}

export interface WorktreeCreation {
  id: string;
  commit: string;
  startup: string;
}

/** Only approve what can be shown verbatim. Resolve the exact local branch
 * from the same inventory, never substitute the current HEAD on failure. */
export function worktreeCreation(
  list: WorktreeList | null, settings: WorktreeSettings | null, base: string,
): WorktreeCreation | undefined {
  const receipt = list?.creation;
  if (!list || !Array.isArray(list.branches) || !Array.isArray(list.worktrees) ||
      !receipt || !validNativeTicket(receipt.id) || !validWorktreeCommit(receipt.head) ||
      !settings || !worktreeSettingsMatch(list, settings) || receipt.startup !== settings.startup ||
      validateWorktreeStartup(receipt.startup) || /[\p{Cf}\p{Cs}\u2028\u2029]/u.test(receipt.startup) ||
      !Array.isArray(receipt.branches) || receipt.branches.length > 4096 ||
      receipt.branches.length !== list.branches.length || base === 'HEAD' ||
      base.startsWith('-') || /[\s\p{C}]/u.test(base)) return;
  const current = list.worktrees.filter(row => row.is_current);
  if (current.length !== 1 || current[0].prunable || current[0].head !== receipt.head) return;
  const seen = new Set<string>();
  let commit = base ? undefined : receipt.head;
  for (const [i, pair] of receipt.branches.entries()) {
    if (!Array.isArray(pair) || pair.length !== 2) return;
    const [name, tip] = pair;
    if (!name || typeof name !== 'string' || name !== list.branches[i] || seen.has(name) ||
        !validWorktreeCommit(tip) || tip.length !== receipt.head.length ||
        (name === current[0].branch && tip !== receipt.head)) return;
    seen.add(name);
    if (name === base) commit = tip;
  }
  if (commit) return { id: receipt.id, commit, startup: receipt.startup };
}

/** Relisting identical choices may return the same id. Do not reset its
 * age or reuse a submitted id, including when the host call threw. Native
 * remains authoritative for expiry, owner and filesystem changes. */
export class WorktreeCreationReviews {
  private readonly seen = new Map<string, number>();

  receive(list: WorktreeList, now = Date.now()): WorktreeList {
    const id = list?.creation?.id;
    if (!validNativeTicket(id)) return list;
    if (!this.seen.has(id)) {
      if (this.seen.size >= 64) this.seen.delete(this.seen.keys().next().value!);
      this.seen.set(id, now);
    }
    return this.available(id, now) ? list : { ...list, creation: undefined };
  }

  private available(id: string, now: number) {
    const start = this.seen.get(id);
    return start !== undefined && start >= 0 && now >= start && now - start < 15 * 60_000;
  }

  consume(id: string, now = Date.now()) {
    if (!this.available(id, now)) return false;
    this.seen.set(id, -1);
    return true;
  }
}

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

// ---------------------------------------------------------------------------
// T48: project-level worktree startup script helpers
// ---------------------------------------------------------------------------

/** Largest accepted startup script length (mirrors the Rust host / OpenCode). */
export const WORKTREE_STARTUP_MAX_CHARS = 2000;
/** Minimal hint under the Settings → Worktrees startup field. */
export const WORKTREE_STARTUP_HINT = 'Runs once after creating a worktree.';
/** Env vars exposed to the script (also set under OpenCode's names). */
export const WORKTREE_STARTUP_ENV_HINT =
  'Use $TRUONGCODE_WORKTREE_PATH for the new worktree and $TRUONGCODE_WORKTREE_BASE for the base repository.';
/** Placeholder example for the startup textarea. */
export const WORKTREE_STARTUP_PLACEHOLDER = 'e.g. npm install';
/** Default script timeout in milliseconds (mirrors the Rust host). */
export const WORKTREE_STARTUP_TIMEOUT_MS = 180_000;
/** Max startup output tail bytes kept by the host (mirrors Rust). */
export const WORKTREE_STARTUP_OUTPUT_MAX_BYTES = 64 * 1024;

/**
 * Validate a startup script exactly like the Rust host: ≤ 2000 characters
 * (Unicode scalar values) and no control characters other than newlines (`\n`,
 * `\r`) and tabs. Blank is valid and means "no startup script". Returns a
 * user-facing message or `null`.
 */
export function validateWorktreeStartup(raw: string): string | null {
  if (Array.from(raw).length > WORKTREE_STARTUP_MAX_CHARS) {
    return `Startup scripts must be ${WORKTREE_STARTUP_MAX_CHARS} characters or fewer.`;
  }
  for (const character of raw) {
    const code = character.codePointAt(0) ?? 0;
    const isControl = code < 0x20 || (code >= 0x7f && code <= 0x9f);
    if (isControl && character !== '\n' && character !== '\r' && character !== '\t') {
      return 'Startup scripts cannot contain control characters other than newlines and tabs.';
    }
  }
  return null;
}

/** Character count used for the live `x / 2000` counter. */
export function worktreeStartupLength(raw: string): number {
  return Array.from(raw).length;
}

/**
 * Short duration label for startup runs: `0ms`, `450ms`, `1.2s`, `180.0s`.
 * Values below one second are rounded milliseconds; longer runs show one
 * decimal second.
 */
export function formatWorktreeDuration(durationMs: number): string {
  if (!Number.isFinite(durationMs) || durationMs <= 0) {
    return '0ms';
  }
  if (durationMs < 1000) {
    return `${Math.round(durationMs)}ms`;
  }
  return `${(durationMs / 1000).toFixed(1)}s`;
}

/** True when a startup run finished with an error/timeout the user should see. */
export function worktreeStartupFailed(
  result: Pick<WorktreeStartupResult, 'status'>,
): boolean {
  return result.status === 'failed' || result.status === 'timeout';
}

/**
 * Concise one-line summary of a startup run, used in Settings → Worktrees
 * (the full output tail sits behind a details disclosure):
 * `Startup script failed (exit 1).`, `Startup script timed out after 180.0s.`,
 * `Startup script finished.`, `No startup script configured.`.
 */
export function worktreeStartupSummary(
  result: Pick<WorktreeStartupResult, 'status' | 'exit_code' | 'duration_ms'>,
): string {
  switch (result.status) {
    case 'skipped':
      return 'No startup script configured.';
    case 'ok':
      return 'Startup script finished.';
    case 'timeout':
      return `Startup script timed out after ${formatWorktreeDuration(result.duration_ms)}.`;
    case 'failed': {
      const exit = result.exit_code;
      return typeof exit === 'number' && Number.isFinite(exit)
        ? `Startup script failed (exit ${exit}).`
        : 'Startup script failed.';
    }
    default:
      return 'Startup script finished.';
  }
}

/**
 * Metadata line for one startup run: status token + duration + truncated note.
 * Kept short so the report stays compact at 940 px.
 */
export function worktreeStartupMeta(
  result: Pick<WorktreeStartupResult, 'status' | 'duration_ms' | 'truncated' | 'output'>,
): string {
  const parts: string[] = [];
  if (result.status !== 'skipped') {
    parts.push(`Ran for ${formatWorktreeDuration(result.duration_ms)}`);
  }
  if (result.status === 'ok') {
    parts.push('exited 0');
  }
  if (result.status === 'failed') {
    parts.push('non-zero exit');
  }
  if (result.status === 'timeout') {
    parts.push('process group killed');
  }
  if (result.truncated) {
    parts.push(`output truncated to last ${Math.round(WORKTREE_STARTUP_OUTPUT_MAX_BYTES / 1024)} KiB`);
  }
  if (result.output.length === 0 && result.status !== 'skipped') {
    parts.push('no output');
  }
  return parts.join(' · ');
}

/** Toast outcome for a completed create (kind + short copy). */
export interface WorktreeCreatedToast {
  kind: 'success' | 'error';
  text: string;
}

/** Exact success copy required by the worktree create flow. */
export const WORKTREE_CREATED_TOAST = 'Worktree created.';
export const WORKTREE_CREATED_STARTUP_OK_TOAST = 'Worktree created; startup finished.';

/**
 * Toast for a completed create based on the startup outcome:
 * - skipped → `Worktree created.` (success)
 * - ok → `Worktree created; startup finished.` (success)
 * - failed/timeout → concise attention message explaining the worktree still
 *   exists (error), with the full output available in Settings → Worktrees.
 */
export function worktreeCreatedToast(
  result: Pick<WorktreeStartupResult, 'status' | 'exit_code'>,
): WorktreeCreatedToast {
  if (result.status === 'skipped') {
    return { kind: 'success', text: WORKTREE_CREATED_TOAST };
  }
  if (result.status === 'ok') {
    return { kind: 'success', text: WORKTREE_CREATED_STARTUP_OK_TOAST };
  }
  if (result.status === 'timeout') {
    return {
      kind: 'error',
      text: 'Worktree created, but the startup script timed out.',
    };
  }
  const exit = typeof result.exit_code === 'number' ? ` (exit ${result.exit_code})` : '';
  return {
    kind: 'error',
    text: `Worktree created, but the startup script failed${exit}.`,
  };
}

/** Frontend-only state shape for the last startup run shown in Settings. */
export interface WorktreeStartupReport {
  /** Name of the worktree the script ran in. */
  worktree: string;
  /** Worktree path, kept for the report tooltip. */
  path: string;
  /** Base repository root the report belongs to (hides stale reports on switch). */
  repoRoot: string;
  /** Startup outcome returned by `create_worktree`. */
  result: WorktreeStartupResult;
}

/** Status token shown on the compact startup report badge. */
export function worktreeStartupStatusLabel(status: WorktreeStartupStatus): string {
  switch (status) {
    case 'skipped':
      return 'Skipped';
    case 'ok':
      return 'Finished';
    case 'failed':
      return 'Failed';
    case 'timeout':
      return 'Timed out';
    default:
      return 'Unknown';
  }
}
