import type { DraftCheckout, WorktreeList, WorktreeSettings } from '../contract';
import { sanitizeNotificationText } from './notifications';
import { absoluteCheckoutPath, validCheckout } from './worktreeChoice';
import { worktreeDraftSource } from './worktreeDraft';
import { validateWorktreeName, worktreeBranchName, worktreeCreation } from './worktrees';

/** An in-memory form preset only. No prompt, copy consent or checkout ticket.
 * The existing settings value stays private, solely for exact comparison. */
export interface WorktreePreset {
  stage: 'kept' | 'checking' | 'review';
  owner: number;
  source: DraftCheckout;
  name: string;
  base: string;
  directory: string;
  head: string;
  branch: string | null;
  baseHead: string;
  settings: WorktreeSettings;
}

function available(list: WorktreeList, name: string, base: string) {
  if (validateWorktreeName(name) || name.trim() !== name || !absoluteCheckoutPath(list.worktrees_dir) ||
      sanitizeNotificationText(name, '', name.length) !== name || base.length > 255 ||
      base === 'HEAD' || base.startsWith('-') || /[\s\p{C}]/u.test(base) ||
      sanitizeNotificationText(base, '', base.length) !== base ||
      (base && list.branches.filter(item => item === base).length !== 1)) return false;
  const branch = worktreeBranchName(name).toLowerCase();
  const destination = list.worktrees_dir.replace(/\/$/, '') + '/' + name;
  return absoluteCheckoutPath(destination) && !list.branches.some(item => item.toLowerCase() === branch) &&
    !list.worktrees.some(row => row.path.toLowerCase() === destination.toLowerCase() ||
      row.branch?.toLowerCase() === branch);
}

export function worktreePreset(
  owner: number, workspace: string, source: DraftCheckout, name: string, base: string,
  list: WorktreeList | null, settings: WorktreeSettings | null,
): WorktreePreset | undefined {
  const creation = worktreeCreation(list, settings, base);
  if (!creation || !list || !settings || !worktreeDraftSource(list, workspace) ||
      !validCheckout(source, list.repo_root, workspace) || !available(list, name, base)) return;
  const current = list.worktrees.find(row => row.is_current);
  if (!current?.head || current.path !== workspace || current.locked) return;
  const candidates = base ? list.worktrees.filter(row => row.branch === base) : [];
  if (candidates.length > 1 || candidates[0]?.prunable || (candidates[0] && candidates[0].head !== creation.commit)) return;
  return {
    stage: 'kept', owner, source: { ...source }, name, base, directory: list.worktrees_dir, settings: { ...settings },
    head: current.head, branch: current.branch, baseHead: creation.commit,
  };
}

/** Compare the listed commit even when there is no checkout of this
 * branch. A preset can never supply an old creation receipt. */
export function matchesWorktreePreset(
  preset: WorktreePreset, workspace: string, source: DraftCheckout,
  list: WorktreeList | null, settings: WorktreeSettings | null,
) {
  const fresh = worktreePreset(preset.owner, workspace, source, preset.name, preset.base, list, settings);
  return !!fresh && fresh.source.checkout_id === preset.source.checkout_id &&
    fresh.source.project_id === preset.source.project_id && fresh.source.repo_root === preset.source.repo_root &&
    fresh.source.path === preset.source.path && fresh.directory === preset.directory &&
    fresh.head === preset.head && fresh.branch === preset.branch && fresh.baseHead === preset.baseHead &&
    fresh.settings.config_path === preset.settings.config_path && fresh.settings.startup === preset.settings.startup;
}
