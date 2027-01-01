// T89: pure presentation helpers for the Move session dialog. No React, DOM
// or Tauri here so ordering, selection validation, empty-state detection and
// copy stay unit-testable.
import type {
  MoveTargetGroup, MoveTargetLocation, MoveTargets, WorktreeCreateResult, WorktreeInfo, WorktreeList,
} from '../contract';
import {
  validateWorktreeName, worktreeBranchName, worktreeStartupSummary, worktreesForWorkspace, type WorktreeCreation,
} from './worktrees';
import type { UnsentMessage } from './sendRecovery';
import { workspaceBasename } from './view';

/** Visible hint on the disabled Move item / disabled confirm for a running session. */
export const MOVE_BUSY_HINT = 'Stop the turn before moving';

type MoveMessage = Pick<UnsentMessage, 'activeSessionId' | 'workspacePath' | 'sessionCreatedAt' | 'heldForReview'>;

// A manual move can leave other chats' held messages here after reviewing
// the exact list. It can never transfer or release a message of its own.
export function moveRecoveryBlock(
  session: string, owner: { workspace: string; createdAt: number } | null | undefined,
  active: string | null, workspace: string,
  messages: readonly MoveMessage[], keep?: WeakRef<readonly MoveMessage[]>,
): string | undefined {
  if (messages.some(row => row.activeSessionId === session &&
      (!owner || (row.workspacePath === owner.workspace && row.sessionCreatedAt === owner.createdAt)))) {
    return 'Open this chat. Restore and save its unsent messages or discard them before moving.';
  }
  if (session === active && keep?.deref() !== messages &&
      messages.some(row => row.heldForReview && row.workspacePath === workspace)) {
    return 'Other chats have held follow-ups. Restore and save them or discard them before moving this chat.';
  }
}

/** Empty-state copy when the session has nowhere else known to go. */
export const MOVE_NO_TARGETS_MESSAGE = 'No other workspaces or worktrees are available.';

/**
 * Honest snapshot/history policy shown in the dialog (and documented in the
 * README): messages/title/model/drafts stay with the session id, while the
 * old workspace's snapshot history is detached. Undo/redo/rewind only act on
 * edits made after the move and never restore old-workspace files into the
 * target.
 */
export const MOVE_HISTORY_NOTE =
  'Messages, title, model, agent and drafts stay with this chat. Drafts lose unsent quotes and attachments. ' +
  'Files and comments stay in the original workspace. Move back for file comments. Review comments appear on matching lines. ' +
  'Snapshot history resets. Undo, redo and rewind cover new edits only. Old snapshots are never restored into the new workspace. ' +
  'Moving clears saved goals, working directories, effort overrides, worker names and shell logs and stops background shells.';

/** Label for one selectable location (project root vs worktree + branch). */
export function moveLocationKindLabel(location: MoveTargetLocation): string {
  if (location.kind === 'root') return 'Project root';
  return location.branch !== null && location.branch.trim().length > 0
    ? `Worktree · ${location.branch}`
    : 'Worktree · detached';
}

/** Stable DOM id for a radio input in the dialog. */
export function moveLocationInputId(index: number): string {
  return `move-session-target-${index}`;
}

export interface MoveTargetOption {
  /** Stable key (`<group>\0<path>`); never used as a raw DOM id. */
  key: string;
  group: MoveTargetGroup;
  location: MoveTargetLocation;
  /** Index in the flattened order (0-based; matches the radio id suffix). */
  index: number;
  /** The session's current workspace: shown, marked Current, not selectable. */
  disabled: boolean;
}

/** Flatten every location in host group order. The current location is kept (disabled). */
export function moveTargetOptions(targets: MoveTargets | null): MoveTargetOption[] {
  if (targets === null) return [];
  const options: MoveTargetOption[] = [];
  for (const group of targets.groups) {
    for (const location of group.locations) {
      options.push({
        key: `${group.project_path}\u0000${location.path}`,
        group,
        location,
        index: options.length,
        disabled: location.is_current,
      });
    }
  }
  return options;
}

/** Selectable (non-current) locations only — used for empty-state detection. */
export function selectableMoveTargets(targets: MoveTargets | null): MoveTargetLocation[] {
  return moveTargetOptions(targets)
    .filter((option) => !option.disabled)
    .map((option) => option.location);
}

/** True when at least one non-current target exists across all groups. */
export function hasSelectableMoveTargets(targets: MoveTargets | null): boolean {
  return selectableMoveTargets(targets).length > 0;
}

/** First selectable target (the dialog preselects it), or null when none exists. */
export function initialMoveTargetPath(targets: MoveTargets | null): string | null {
  return selectableMoveTargets(targets)[0]?.path ?? null;
}

/**
 * Validate the chosen target before confirming. Returns a user-facing reason
 * string, or null when the selection can be submitted.
 */
export function moveSelectionError(
  targets: MoveTargets | null,
  selectedPath: string | null,
): string | null {
  if (targets === null) {
    return MOVE_NO_TARGETS_MESSAGE;
  }
  const options = moveTargetOptions(targets);
  const hasSelectable = options.some((option) => !option.disabled);
  if (selectedPath === null || selectedPath.trim().length === 0) {
    return hasSelectable
      ? 'Choose a workspace or worktree to move the session to.'
      : MOVE_NO_TARGETS_MESSAGE;
  }
  const selected = options.find((option) => option.location.path === selectedPath);
  if (selected === undefined) {
    return hasSelectable
      ? 'Choose a workspace or worktree from the list.'
      : MOVE_NO_TARGETS_MESSAGE;
  }
  if (selected.disabled) {
    return 'This session is already in that workspace.';
  }
  return null;
}

/** Confirmation button label while idle / in flight. */
export function moveConfirmLabel(busy: boolean): string {
  return busy ? 'Moving…' : 'Move session';
}

/** Success toast copy naming the session and its new location. */
export function moveSuccessToast(title: string, targetPath: string): string {
  const name = title.trim().length > 0 ? title.trim() : 'Untitled session';
  return `Moved “${name}” to ${workspaceBasename(targetPath)}.`;
}

/** Non-fatal warning copy listing worktree lookup problems (dialog shows Retry). */
export function moveWarningsCopy(warnings: readonly string[] | undefined): string | null {
  if (warnings === undefined || warnings.length === 0) return null;
  return warnings.length === 1
    ? `Some worktrees could not be listed: ${warnings[0]}`
    : `${warnings.length} projects' worktrees could not be listed. ${warnings[0]}`;
}

/** The result of creation never grants permission to move a chat. Carry
 * only enough information to identify it in a fresh inventory and catalog. */
export interface MoveCheckout {
  workspace: string;
  repo: string;
  path: string;
  name: string;
  branch: string;
  commit: string;
  startup: string;
  failed: boolean;
}

function matchesCheckout(row: WorktreeInfo, checkout: MoveCheckout) {
  return row?.name === checkout.name && row.path === checkout.path && row.branch === checkout.branch &&
    row.head === checkout.commit && row.is_current === false && row.is_main === false &&
    row.detached === false && row.locked === false && row.prunable === false;
}

export function moveCheckout(
  workspace: string, list: WorktreeList, name: string, review: WorktreeCreation, result: WorktreeCreateResult,
): MoveCheckout | undefined {
  const run = result?.startup;
  if (validateWorktreeName(name) || !worktreesForWorkspace(list, workspace) ||
      !list.worktrees_dir || !run || typeof run.output !== 'string' || typeof run.truncated !== 'boolean' ||
      (run.exit_code !== null && !Number.isSafeInteger(run.exit_code)) ||
      !Number.isSafeInteger(run.duration_ms) || run.duration_ms < 0 ||
      (review.startup.trim() ? !['ok', 'timeout', 'failed'].includes(run.status) : run.status !== 'skipped')) return;
  const checkout = {
    workspace, repo: list.repo_root, name, branch: worktreeBranchName(name),
    path: list.worktrees_dir.replace(/\/+$/, '') + '/' + name,
    commit: review.commit, startup: worktreeStartupSummary(run),
    failed: run.status === 'failed' || run.status === 'timeout',
  };
  if (matchesCheckout(result.worktree, checkout) &&
      !list.worktrees.some(row => row.path === checkout.path || row.branch === checkout.branch)) return checkout;
}

export function hasMoveCheckout(list: WorktreeList | null, checkout: MoveCheckout): boolean {
  if (!list || list.repo_root !== checkout.repo || !worktreesForWorkspace(list, checkout.workspace)) return false;
  const rows = list.worktrees.filter(row => row.path === checkout.path || row.branch === checkout.branch);
  return rows.length === 1 && matchesCheckout(rows[0], checkout);
}

export function moveCheckoutTarget(
  targets: MoveTargets, sessionId: string, checkout: MoveCheckout,
): MoveTargets | undefined {
  if (targets.session_id !== sessionId || targets.workspace_path !== checkout.workspace) return;
  const groups = targets.groups.map(group => ({
    ...group, locations: group.locations.filter(row => row.path === checkout.path),
  })).filter(group => group.locations.length);
  if (groups.length !== 1 || groups[0].project_path !== checkout.repo || groups[0].locations.length !== 1) return;
  const row = groups[0].locations[0];
  if (row.kind === 'worktree' && row.is_current === false && row.is_active === false &&
      row.branch === checkout.branch && row.name === checkout.name) return { ...targets, groups };
}

/** A move can retire the displayed tray and parked trays when leaving the
 * workspace. A background move affects only its own parked items. Keep all
 * filenames, quotes and attachment bytes out of the confirmation. */
export interface MoveItems {
  quotes: number;
  attachments: number;
}
export interface MoveLoss {
  chat: MoveItems;
  other: MoveItems;
}

export function moveLoss(
  session: string, current: MoveItems | undefined, parked: readonly (MoveItems & { session: string })[],
): MoveLoss | undefined {
  const chat = current ? { ...current } : { quotes: 0, attachments: 0 };
  const other = { quotes: 0, attachments: 0 };
  for (const row of parked) {
    if (!current && row.session !== session) continue;
    const to = row.session === session ? chat : other;
    to.quotes += row.quotes;
    to.attachments += row.attachments;
  }
  if (chat.quotes || chat.attachments || other.quotes || other.attachments) return { chat, other };
}

export function moveLossLabel({ chat, other }: MoveLoss): string {
  const count = ({ quotes, attachments }: MoveItems) => [
    quotes && (quotes + (quotes === 1 ? ' unsent quote' : ' unsent quotes')),
    attachments && (attachments + (attachments === 1 ? ' attachment' : ' attachments')),
  ].filter(Boolean).join(' and ');
  const source = count(chat);
  const rest = count(other);
  return 'Clear ' + [
    source && source + ' from this chat',
    rest && rest + ' parked in other chats here',
  ].filter(Boolean).join(' and ') + ' when the move succeeds.';
}
