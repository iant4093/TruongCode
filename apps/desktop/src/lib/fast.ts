import type { FastTarget } from '../contract';
import type { WorkbenchState } from './workbench';

/** No saved preference. The host repeats this comparison against the runtime
 * that will actually perform the turn, including agent model overrides. */
export interface FastChoice {
  status: 'confirming' | 'armed';
  target: FastTarget;
}

export function fastTarget(board: WorkbenchState): FastTarget | null {
  const { activeSessionId: sessionId, activeSession, agent, mode, modelId, workspacePath: workspace } = board;
  if (!workspace.trim() || !agent.trim() || !modelId.trim() ||
      (sessionId === null ? activeSession !== null : !sessionId || activeSession?.id !== sessionId ||
        activeSession.parent_id !== null || activeSession.mode !== mode)) return null;

  // An id alone is ambiguous if two providers advertise the same model.
  const matches = board.models.filter((model) => model.id === modelId);
  const selected = matches.length === 1 ? matches[0] : undefined;
  if (selected?.supports_fast !== true || !selected.provider.trim()) return null;
  return { sessionId, workspace, agent, mode, modelId, provider: selected.provider };
}

export function sameFastTarget(a: FastTarget, b: FastTarget | null): boolean {
  return b !== null && a.sessionId === b.sessionId && a.workspace === b.workspace &&
    a.agent === b.agent && a.mode === b.mode && a.provider === b.provider && a.modelId === b.modelId;
}
