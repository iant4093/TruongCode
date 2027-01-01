// T89: pure presentation helpers for the Move session dialog. No React, DOM
// or Tauri here so ordering, selection validation, empty-state detection and
// copy stay unit-testable.
import type { MoveTargetGroup, MoveTargetLocation, MoveTargets } from '../contract';
import type { UnsentMessage } from './sendRecovery';
import { workspaceBasename } from './view';

/** Visible hint on the disabled Move item / disabled confirm for a running session. */
export const MOVE_BUSY_HINT = 'Stop the turn before moving';

// These messages have their own unsaved text. A displayed move also
// leaves the current workspace, retiring holds from its other chats.
export function moveRecoveryBlock(
  session: string, owner: { workspace: string; createdAt: number } | null | undefined,
  active: string | null, workspace: string,
  messages: readonly Pick<UnsentMessage, 'activeSessionId' | 'workspacePath' | 'sessionCreatedAt' | 'heldForReview'>[],
): string | undefined {
  if (messages.some(row => row.activeSessionId === session &&
      (!owner || (row.workspacePath === owner.workspace && row.sessionCreatedAt === owner.createdAt)))) {
    return 'Open this chat. Restore and save its unsent messages or discard them before moving.';
  }
  if (session === active && messages.some(row => row.heldForReview && row.workspacePath === workspace)) {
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
  'Messages, title, model, agent and drafts stay with this session. Snapshot history resets. ' +
  'Undo, redo and rewind cover only later edits. Old snapshots are never restored into the new workspace. ' +
  'The move clears working directories, effort overrides, worker names and shell logs. It clears saved goals and stops background shells. Files stay in place.';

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
