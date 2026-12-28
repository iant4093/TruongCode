import { historyKey } from './historyNamespace';
import type { DraftCheckout, WorktreeList } from '../contract';
import { worktreesForWorkspace } from './worktrees';

export const CHECKOUT_CHOICES_KEY = historyKey('truongcode.worktrees.last.v1');
const MAX_PROJECTS = 128;

export type CheckoutMode = 'current' | 'last' | 'new';
// A creation preference is deliberately not a restorable checkout. Never
// persist a path or pass this record to the native restore operation.
export type CheckoutChoice = DraftCheckout | { create: true; repo_root: string; project_id: string };

export function checkoutMode(choice?: CheckoutChoice): CheckoutMode {
  return choice ? ('create' in choice ? 'new' : 'last') : 'current';
}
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

export { absolute as absoluteCheckoutPath };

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
function parse(text: string | null): CheckoutChoice[] | null {
  if (text === null) return [];
  if (text.length > 1_500_000) return null;
  const rows: unknown = JSON.parse(text);
  if (!Array.isArray(rows) || rows.length > MAX_PROJECTS) return null;
  const roots = new Set<string>();
  const choices: CheckoutChoice[] = [];
  for (const row of rows) {
    if (!row || typeof row !== 'object' || Array.isArray(row) || roots.has(row.repo_root)) return null;
    roots.add(row.repo_root);
    if ('create' in row) {
      if (row.create !== true || !absolute(row.repo_root) || !validId(row.project_id) ||
          'path' in row || 'checkout_id' in row) return null;
      choices.push({ create: true, repo_root: row.repo_root, project_id: row.project_id });
    } else {
      if (!validCheckout(row, row.repo_root, row.path)) return null;
      const { repo_root, path, project_id, checkout_id } = row;
      choices.push({ repo_root, path, project_id, checkout_id });
    }
  }
  return choices;
}

export function checkoutChoices(storage = local()): CheckoutChoice[] {
  try {
    return storage ? parse(storage.getItem(CHECKOUT_CHOICES_KEY)) ?? [] : [];
  } catch {
    return [];
  }
}

export function sameCheckout(a?: CheckoutChoice, b?: CheckoutChoice) {
  if (a === b) return true;
  if (!a || !b || a.repo_root !== b.repo_root || a.project_id !== b.project_id) return false;
  if ('create' in a || 'create' in b) return 'create' in a && 'create' in b;
  return a.path === b.path && a.checkout_id === b.checkout_id;
}

export function saveCheckoutChoice(
  root: string, expected: CheckoutChoice | undefined, next: CheckoutChoice | undefined, storage = local(),
): CheckoutChoice[] | null {
  if (!storage || !absolute(root) || (next && next.repo_root !== root) ||
      (next && expected && next.project_id !== expected.project_id)) return null;
  try {
    const raw = storage.getItem(CHECKOUT_CHOICES_KEY);
    const rows = parse(raw);
    if (!rows || !sameCheckout(rows.find((row) => row.repo_root === root), expected)) return null;
    const updated = rows.filter((row) => row.repo_root !== root);
    if (next) updated.push(next);
    const checked = parse(JSON.stringify(updated));
    if (!checked || storage.getItem(CHECKOUT_CHOICES_KEY) !== raw) return null;
    storage.setItem(CHECKOUT_CHOICES_KEY, JSON.stringify(checked));
    return checked;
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

/** Only suggest the newly selected mode from the project's main checkout.
 * A different window recording its latest checkout isn't a settings change. */
export function changedDraftCheckout(
  list: WorktreeList | null, workspace: string, before: CheckoutChoice[], after: CheckoutChoice[],
) {
  if (!list || checkoutRoot(list, workspace) !== workspace) return;
  const previous = before.find((row) => row.repo_root === workspace);
  const next = after.find((row) => row.repo_root === workspace);
  if (!next || checkoutMode(next) === checkoutMode(previous) ||
      (previous && next.project_id !== previous.project_id)) return;
  if ('create' in next) return next;
  if (next.path !== workspace && validCheckout(next, workspace, next.path) &&
      list.worktrees.some((row) => row.path === next.path && !row.is_current && !row.prunable)) return next;
}
