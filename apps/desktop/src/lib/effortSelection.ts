import type { AgentMode, EffortTarget, ReasoningEffort, SessionDto, WorkspaceSnapshot } from '../contract';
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

function primary(id: string | null, session: SessionDto | null, mode: AgentMode): boolean {
  return id === null ? session === null
    : !!id && session?.id === id && session.parent_id === null && session.mode === mode;
}

function runningTurn(
  id: string | null,
  sessions: SessionDto[],
  running: string[] | undefined,
  legacy: string | null,
): boolean {
  if (id === null || (!legacy && !running?.length)) return false;
  if (legacy === id || running?.includes(id)) return true;
  // A command may run in a child of this chat. Unrelated background turns
  // do not own these controls.
  return sessions.some((row) =>
    row.parent_id === id && (row.id === legacy || running?.includes(row.id)),
  );
}

export function effortDisabledReason(board: WorkbenchState): string | undefined {
  if (!board.workspacePath.trim() || !board.modelId.trim() || !board.agent.trim() ||
      !primary(board.activeSessionId, board.activeSession, board.mode)) return 'Open a primary chat';
  if (board.busy || board.cancelling || runningTurn(
    board.activeSessionId, board.sessions, board.runningSessionIds, board.runningSessionId,
  )) return 'Finish the running turn first';
  if (board.reasoningVariants.length <= 1) return 'This model has no reasoning variants';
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
  if (!ownsEffortSelection(board, selection) || snapshot.busy || snapshot.mode !== mode ||
      snapshot.workspace_path !== target.workspace || snapshot.model_id !== target.model ||
      (snapshot.agent ?? 'build') !== target.agent || snapshot.reasoning_effort !== effort ||
      !primary(target.session_id, snapshot.session, mode) ||
      runningTurn(target.session_id, snapshot.sessions, snapshot.running_session_ids, snapshot.running_session_id) ||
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
