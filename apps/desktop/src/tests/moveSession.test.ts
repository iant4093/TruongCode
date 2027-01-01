// T89 pure helpers for the Move session dialog: target flattening/ordering,
// current-location disabling, preselecting the first valid target, validation,
// empty-state detection, kind labels, success/warning copy.
import { describe, expect, it } from 'vitest';
import type { MoveTargets } from '../contract';
import {
  MOVE_BUSY_HINT,
  MOVE_HISTORY_NOTE,
  MOVE_NO_TARGETS_MESSAGE,
  hasSelectableMoveTargets,
  initialMoveTargetPath,
  moveConfirmLabel,
  moveLocationKindLabel,
  moveRecoveryBlock,
  moveSelectionError,
  moveSuccessToast,
  moveTargetOptions,
  moveWarningsCopy,
  selectableMoveTargets,
} from '../lib/moveSession';

const A = '/work/aurora';
const A_WT = '/work/aurora-wt';
const B = '/work/borealis';
const B_WT = '/work/build/borealis-side';

const TARGETS: MoveTargets = {
  session_id: 'session-1',
  workspace_path: A,
  groups: [
    {
      project_path: A,
      project_name: 'aurora',
      is_current: true,
      is_active: true,
      locations: [
        { path: A, name: 'aurora', kind: 'root', branch: null, is_current: true, is_active: true },
        {
          path: A_WT,
          name: 'aurora-wt',
          kind: 'worktree',
          branch: 'truongcode/fix',
          is_current: false,
          is_active: false,
        },
      ],
    },
    {
      project_path: B,
      project_name: 'borealis',
      is_current: false,
      is_active: false,
      locations: [
        { path: B, name: 'borealis', kind: 'root', branch: null, is_current: false, is_active: false },
        {
          path: B_WT,
          name: 'borealis-side',
          kind: 'worktree',
          branch: 'truongcode/side',
          is_current: false,
          is_active: false,
        },
      ],
    },
  ],
};

const ONLY_CURRENT: MoveTargets = {
  session_id: 'session-1',
  workspace_path: A,
  groups: [
    {
      project_path: A,
      project_name: 'aurora',
      is_current: true,
      is_active: true,
      locations: [
        { path: A, name: 'aurora', kind: 'root', branch: null, is_current: true, is_active: true },
      ],
    },
  ],
};

describe('moveTargetOptions', () => {
  it('flattens host groups in order, keeps the current location disabled and indexes every row', () => {
    const options = moveTargetOptions(TARGETS);
    expect(options.map((option) => option.location.path)).toEqual([A, A_WT, B, B_WT]);
    expect(options.map((option) => option.index)).toEqual([0, 1, 2, 3]);
    expect(options.map((option) => option.disabled)).toEqual([true, false, false, false]);
    expect(options[0]?.location.is_current).toBe(true);
    expect(options[1]?.location.kind).toBe('worktree');
    expect(options[1]?.group.project_name).toBe('aurora');
    // Stable unique keys across groups (paths are unique per location).
    expect(new Set(options.map((option) => option.key)).size).toBe(4);
    expect(moveTargetOptions(null)).toEqual([]);
  });

  it('exposes only non-current locations as selectable and detects the empty state', () => {
    expect(selectableMoveTargets(TARGETS).map((location) => location.path)).toEqual([
      A_WT,
      B,
      B_WT,
    ]);
    expect(hasSelectableMoveTargets(TARGETS)).toBe(true);
    expect(hasSelectableMoveTargets(ONLY_CURRENT)).toBe(false);
    expect(hasSelectableMoveTargets(null)).toBe(false);
    expect(selectableMoveTargets(ONLY_CURRENT)).toEqual([]);
  });
});

describe('initialMoveTargetPath + moveSelectionError', () => {
  it('preselects the first selectable target (worktree before other projects) and never the current one', () => {
    expect(initialMoveTargetPath(TARGETS)).toBe(A_WT);
    expect(initialMoveTargetPath(ONLY_CURRENT)).toBeNull();
    expect(initialMoveTargetPath(null)).toBeNull();
  });

  it('accepts a selectable target and rejects missing/unknown/current selections cleanly', () => {
    expect(moveSelectionError(TARGETS, A_WT)).toBeNull();
    expect(moveSelectionError(TARGETS, B_WT)).toBeNull();
    expect(moveSelectionError(TARGETS, null)).toBe(
      'Choose a workspace or worktree to move the session to.',
    );
    expect(moveSelectionError(TARGETS, '   ')).toBe(
      'Choose a workspace or worktree to move the session to.',
    );
    expect(moveSelectionError(TARGETS, '/work/not-listed')).toBe(
      'Choose a workspace or worktree from the list.',
    );
    expect(moveSelectionError(TARGETS, A)).toBe('This session is already in that workspace.');
    expect(moveSelectionError(ONLY_CURRENT, A)).toBe(
      'This session is already in that workspace.',
    );
    expect(moveSelectionError(ONLY_CURRENT, null)).toBe(MOVE_NO_TARGETS_MESSAGE);
    expect(moveSelectionError(null, A_WT)).toBe(MOVE_NO_TARGETS_MESSAGE);
  });
});

describe('copy helpers', () => {
  it('labels project roots and worktree branches (or detached)', () => {
    expect(
      moveLocationKindLabel({
        path: A,
        name: 'aurora',
        kind: 'root',
        branch: null,
        is_current: true,
        is_active: true,
      }),
    ).toBe('Project root');
    expect(
      moveLocationKindLabel({
        path: A_WT,
        name: 'aurora-wt',
        kind: 'worktree',
        branch: 'truongcode/fix',
        is_current: false,
        is_active: false,
      }),
    ).toBe('Worktree · truongcode/fix');
    expect(
      moveLocationKindLabel({
        path: A_WT,
        name: 'aurora-wt',
        kind: 'worktree',
        branch: null,
        is_current: false,
        is_active: false,
      }),
    ).toBe('Worktree · detached');
  });

  it('uses the exact busy hint and confirm labels', () => {
    expect(MOVE_BUSY_HINT).toBe('Stop the turn before moving');
    expect(moveConfirmLabel(false)).toBe('Move session');
    expect(moveConfirmLabel(true)).toBe('Moving…');
  });

  it('names the session and destination in the success toast', () => {
    expect(moveSuccessToast('Harden the runner', '/work/aurora-wt')).toBe(
      'Moved “Harden the runner” to aurora-wt.',
    );
    expect(moveSuccessToast('  ', '/work/borealis')).toBe('Moved “Untitled session” to borealis.');
  });

  it('states the snapshot/history limits honestly in the dialog note', () => {
    expect(MOVE_HISTORY_NOTE).toContain('Messages, title, model, agent and drafts stay');
    expect(MOVE_HISTORY_NOTE).toContain('Snapshot history resets');
    expect(MOVE_HISTORY_NOTE).toContain('never restored into the new workspace');
    expect(MOVE_HISTORY_NOTE).toMatch(/undo, redo and rewind/i);
    expect(MOVE_HISTORY_NOTE).toContain('clears saved goals');
    expect(MOVE_HISTORY_NOTE).toContain('working directories, effort overrides, worker names and shell logs');
    expect(MOVE_HISTORY_NOTE).toContain('stops background shells');
    expect(MOVE_NO_TARGETS_MESSAGE).toBe('No other workspaces or worktrees are available.');
  });

  it('formats warning copy and hides it when there are no warnings', () => {
    expect(moveWarningsCopy(undefined)).toBeNull();
    expect(moveWarningsCopy([])).toBeNull();
    const single = moveWarningsCopy(['Git unavailable for /work/aurora']);
    expect(single).toContain('Some worktrees could not be listed');
    expect(single).toContain('Git unavailable for /work/aurora');
    const many = moveWarningsCopy(['first problem', 'second problem']);
    expect(many).toContain("2 projects' worktrees could not be listed");
    expect(many).toContain('first problem');
  });
});

describe('recovery before moving a chat', () => {
  const target = { workspace: A, createdAt: 123 };
  const message = { activeSessionId: 'a', workspacePath: A, sessionCreatedAt: 123 };
  const held = { ...message, heldForReview: true as const };

  it('keeps only messages of the exact target in the way of a background move', () => {
    for (const entry of [message, held]) {
      expect(moveRecoveryBlock('a', target, 'b', A, [entry])).toContain('Restore');
      expect(moveRecoveryBlock('b', target, 'a', A, [entry])).toBeUndefined();
      expect(moveRecoveryBlock('a', { ...target, workspace: B }, 'b', A, [entry])).toBeUndefined();
      expect(moveRecoveryBlock('a', { ...target, createdAt: 456 }, 'b', A, [entry])).toBeUndefined();
    }
  });

  it('checks other held follow-ups at the time of confirmation', () => {
    expect(moveRecoveryBlock('b', target, 'b', A, [])).toBeUndefined();
    expect(moveRecoveryBlock('b', target, 'b', A, [held])).toContain('Other chats');
    expect(moveRecoveryBlock('b', target, 'b', A, [message])).toBeUndefined();
    expect(moveRecoveryBlock('b', target, 'b', B, [held])).toBeUndefined();
  });
});
