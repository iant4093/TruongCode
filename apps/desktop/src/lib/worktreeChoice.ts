import type { DraftCheckout, WorktreeList } from '../contract';
import { worktreesForWorkspace } from './worktrees';

export const CHECKOUT_CHOICES_KEY = 'truongcode.worktrees.last.v1';
const MAX_PROJECTS = 128;
type Store = Pick<Storage, 'getItem' | 'setItem'>;

function local(): Store | null {
  try {
    return window.localStorage;
  } catch {
    return null;
  }
}

function absolute(value: unknown): value is string {
  return typeof value === 'string' && value.length <= 4096 && value.trim() === value &&
    /^(?:[a-z]:)?\//i.test(value) && !/[\\\u0000-\u001f\u007f]/.test(value) &&
    !/(?:^|\/)\.{1,2}(?:\/|$)/.test(value);
}

function validId(value: unknown) {
  return typeof value === 'string' && value.length <= 200 && /^[0-9:]+-[0-9:]+$/.test(value);
}

export function validCheckout(row: DraftCheckout, root: string, path: string) {
  return !!row && absolute(row.repo_root) && absolute(row.path) &&
    row.repo_root === root && row.path === path && validId(row.project_id) && validId(row.checkout_id) &&
    (row.path !== row.repo_root || row.project_id === row.checkout_id);
}

/** One opt-in per canonical project. Never interpret an invalid record as
 * permission to change projects, or clobber another window's choices. */
function parse(text: string | null): DraftCheckout[] | null {
  if (text === null) return [];
  if (text.length > 1_500_000) return null;
  const rows: unknown = JSON.parse(text);
  if (!Array.isArray(rows) || rows.length > MAX_PROJECTS) return null;
  const roots = new Set<string>();
  const choices: DraftCheckout[] = [];
  for (const row of rows) {
    if (!row || !validCheckout(row, row.repo_root, row.path) || roots.has(row.repo_root)) return null;
    roots.add(row.repo_root);
    const { repo_root, path, project_id, checkout_id } = row;
    choices.push({ repo_root, path, project_id, checkout_id });
  }
  return choices;
}

export function checkoutChoices(storage = local()): DraftCheckout[] {
  try {
    return storage ? parse(storage.getItem(CHECKOUT_CHOICES_KEY)) ?? [] : [];
  } catch {
    return [];
  }
}

export function sameCheckout(a?: DraftCheckout, b?: DraftCheckout) {
  return a === b || !!a && !!b && a.repo_root === b.repo_root && a.path === b.path &&
    a.project_id === b.project_id && a.checkout_id === b.checkout_id;
}

export function saveCheckoutChoice(
  root: string, expected: DraftCheckout | undefined, next: DraftCheckout | undefined, storage = local(),
): DraftCheckout[] | null {
  if (!storage || !absolute(root) || (next && !validCheckout(next, root, next.path)) ||
      (next && expected && next.project_id !== expected.project_id)) return null;
  try {
    const raw = storage.getItem(CHECKOUT_CHOICES_KEY);
    const rows = parse(raw);
    if (!rows || !sameCheckout(rows.find((row) => row.repo_root === root), expected)) return null;
    const updated = rows.filter((row) => row.repo_root !== root);
    if (next) updated.push(next);
    if (updated.length > MAX_PROJECTS || storage.getItem(CHECKOUT_CHOICES_KEY) !== raw) return null;
    storage.setItem(CHECKOUT_CHOICES_KEY, JSON.stringify(updated));
    return updated;
  } catch {
    return null;
  }
}

/** A subfolder opened as a workspace is deliberately narrower than its
 * containing repository. Never recall an enclosing checkout in that case. */
export function checkoutRoot(list: WorktreeList | null, workspace: string) {
  if (!list || !absolute(workspace) || !worktreesForWorkspace(list, workspace) ||
      !list.worktrees.some((row) => row.is_current && row.path === workspace) ||
      !list.worktrees.some((row) => row.is_main && row.path === list.repo_root && !row.prunable) ||
      new Set(list.worktrees.map((row) => row.path)).size !== list.worktrees.length) return;
  return list.repo_root;
}

export function recallCheckout(
  list: WorktreeList, workspace: string, current: DraftCheckout, saved: DraftCheckout,
) {
  const root = checkoutRoot(list, workspace);
  return !!root && validCheckout(current, root, workspace) && validCheckout(saved, root, saved.path) &&
    current.project_id === saved.project_id && current.path !== saved.path &&
    list.worktrees.some((row) => row.path === saved.path && !row.prunable && !row.is_current);
}
