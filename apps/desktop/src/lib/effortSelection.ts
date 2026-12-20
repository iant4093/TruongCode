import type { AgentMode, EffortTarget, ReasoningEffort, WorkspaceSnapshot } from '../contract';
import { matchesReply, selectionDisabledReason } from './modelSelection';
import type { WorkbenchState } from './workbench';

export interface EffortSelection {
  target: EffortTarget;
  mode: AgentMode;
  previous: ReasoningEffort | null;
  effort: ReasoningEffort | null;
}

/** Bind callbacks to the rendered controls, even if the live state has
 * already switched to another chat before React updates the screen. */
export function effortOwner(board: WorkbenchState): Omit<EffortSelection, 'effort'> {
  return {
    target: {
      session_id: board.activeSessionId,
      workspace: board.workspacePath,
      agent: board.agent,
      model: board.modelId,
    },
    mode: board.mode,
    previous: board.reasoningEffort,
  };
}

export function effortDisabledReason(board: WorkbenchState): string | undefined {
  return selectionDisabledReason(board) ??
    (board.reasoningVariants.length <= 1 ? 'This model has no reasoning variants' : undefined);
}

export function ownsEffortSelection(board: WorkbenchState, selection: EffortSelection): boolean {
  const { target, mode, previous, effort } = selection;
  return target.workspace === board.workspacePath && target.session_id === board.activeSessionId &&
    target.agent === board.agent && target.model === board.modelId && mode === board.mode &&
    previous === board.reasoningEffort && previous !== effort && !effortDisabledReason(board) &&
    board.reasoningVariants.some((variant) => variant.id === (effort ?? 'default'));
}

/** Late snapshots must never replace newer turns, approvals, cancellation
 * state or background activity. Accept only this selection's settings. */
export function applyEffortSelection(
  board: WorkbenchState,
  selection: EffortSelection,
  snapshot: WorkspaceSnapshot,
): WorkbenchState {
  const { target, mode, effort } = selection;
  if (!ownsEffortSelection(board, selection) || !matchesReply(snapshot, target, mode) ||
      snapshot.model_id !== target.model || (snapshot.agent ?? 'build') !== target.agent ||
      snapshot.reasoning_effort !== effort ||
      !snapshot.reasoning_variants.some((variant) => variant.id === (effort ?? 'default'))) {
    return board;
  }
  return {
    ...board,
    reasoningEffort: snapshot.reasoning_effort,
    reasoningVariants: snapshot.reasoning_variants,
    warnings: snapshot.warnings,
  };
}
