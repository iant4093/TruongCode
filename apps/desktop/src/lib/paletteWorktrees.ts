import { validNativeTicket, type WorktreeInfo, type WorktreeList } from '../contract';
import { validProjectNamePath } from './projectNames';
import { isNotGitRepository, worktreeBranchLabel, worktreesForWorkspace } from './worktrees';

/** Linked checkouts can have identical basenames. Keep the folder visible
 * and use the complete branch and path in action names for those rows. */
export function checkoutRowText(list: WorktreeList | null) {
  const counts = new Map<string, number>();
  const key = (row: WorktreeInfo) => row.name.normalize('NFKC').toLowerCase();
  for (const row of list?.worktrees ?? []) counts.set(key(row), (counts.get(key(row)) ?? 0) + 1);
  return (row: WorktreeInfo) => {
    const duplicate = (counts.get(key(row)) ?? 0) > 1;
    const branch = worktreeBranchLabel(row) + (row.detached && row.head ? ' · ' + row.head.slice(0, 9) : '');
    return {
      branch,
      location: duplicate ? row.path.split('/').slice(-2).join('/') : row.name,
      action: duplicate ? [row.name, branch, row.path].join(' · ') : row.name,
    };
  };
}

export interface PaletteCheckouts {
  owner: number;
  list: () => Promise<WorktreeList | null>;
  open: (path: string, reviewId: string) => boolean;
}

type Inventory = { rows: WorktreeInfo[]; current: WorktreeInfo; main: WorktreeInfo; reviewId?: string };
export type CheckoutResult = { data: Inventory } | { error: string };

const changed = 'The checkouts changed. Refresh worktrees and choose again.';
const clean = (label: unknown) => typeof label === 'string' && label.length > 0 && label.length <= 1024 &&
  !/[\p{Cc}\p{Cs}\p{Bidi_Control}\u2028\u2029\u200b\u2060\ufeff]/u.test(label);
const contains = (root: string, path: string) =>
  path === root || path.startsWith(root.endsWith('/') ? root : root + '/');

// Do not infer another project's membership from a folder name, branch or
// path prefix. Git identifies the deepest containing checkout as current.
function inventory(list: WorktreeList | null, workspace: string): Inventory | null {
  if (!validProjectNamePath(workspace) || !list || !validProjectNamePath(list.repo_root) ||
      !Array.isArray(list.worktrees) || list.worktrees.length > 512) return null;
  const paths = new Set<string>();
  const rows: WorktreeInfo[] = [];
  for (const row of list.worktrees) {
    if (!row || !validProjectNamePath(row.path) || !clean(row.name) ||
        row.name !== (row.path.split('/').at(-1) || row.path) ||
        (row.branch !== null && !clean(row.branch)) ||
        (row.head !== null && (typeof row.head !== 'string' || !/^(?:[a-f\d]{40}|[a-f\d]{64})$/i.test(row.head))) ||
        ![row.is_current, row.is_main, row.locked, row.prunable, row.detached].every(flag => typeof flag === 'boolean') ||
        row.is_main !== (row.path === list.repo_root)) return null;
    const key = /^(?:[a-z]:\/|\/\/)/i.test(row.path) ? row.path.toLowerCase() : row.path;
    if (paths.has(key)) return null;
    paths.add(key);
    rows.push({ ...row });
  }
  const main = rows.find(row => row.is_main);
  const current = rows.find(row => row.is_current);
  if (!main || main.prunable || !current || !worktreesForWorkspace(list, workspace) ||
      !contains(current.path, workspace) || rows.some(row =>
        row.path.length > current.path.length && contains(row.path, workspace))) return null;
  if (rows.some(row => !row.prunable && !row.is_current) && !validNativeTicket(list.review_id)) return null;
  return { rows, current, main, reviewId: list.review_id };
}

function same(a: WorktreeInfo, b: WorktreeInfo) {
  return a.path === b.path && a.name === b.name && a.branch === b.branch && a.head === b.head &&
    a.is_current === b.is_current && a.is_main === b.is_main && a.prunable === b.prunable &&
    a.locked === b.locked && a.detached === b.detached;
}

// Load on explicit drill, Refresh or selection only. A stale row never
// becomes usable by changing the search query or clicking it a second time.
export async function paletteWorktrees(workspace: string, list: PaletteCheckouts['list'],
  selection?: { data: Inventory; row: WorktreeInfo }): Promise<CheckoutResult> {
  try {
    const data = inventory(await list(), workspace);
    if (!data) return { error: changed };
    if (selection) {
      const { data: old, row } = selection;
      if (!validNativeTicket(old.reviewId) || old.reviewId !== data.reviewId ||
          !old.rows.includes(row) || row.is_current || row.prunable || !same(old.current, data.current) ||
          !same(old.main, data.main) || !data.rows.some(item => same(row, item))) return { error: changed };
    }
    return { data };
  } catch (error) {
    const message = typeof error === 'string' ? error : error instanceof Error ? error.message : null;
    return { error: isNotGitRepository(message) ? 'This project is not a Git repository.'
      : 'Could not verify worktrees. Try again.' };
  }
}

export function matchingWorktrees(rows: WorktreeInfo[], query: string) {
  const words = query.toLowerCase().trim().split(/\s+/);
  return words[0] ? rows.filter(row => {
    const text = [row.path, row.branch, row.head, row.detached ? 'detached' : ''].join(' ').toLowerCase();
    return words.every(word => text.includes(word));
  }) : rows;
}
