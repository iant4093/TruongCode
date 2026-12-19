import { isViewingRunningSession } from './backgroundSessions';
import type { WorkbenchState } from './workbench';

export interface ShellTarget {
  sessionId: string;
  workspace: string;
  messageId: string;
  callIds: string[];
}

/** A tool header may still be awaiting approval. The launch progress event is
 * the first point at which the native runtime can transfer ownership. */
export function foregroundShells(board: WorkbenchState): ShellTarget | null {
  const sessionId = board.activeSessionId;
  if (!sessionId || board.cancelling || !isViewingRunningSession(board) ||
    !board.workspacePath || board.activeSession?.parent_id || board.permissions.length) return null;
  let i = board.turns.length - 1;
  while (i >= 0 && board.turns[i].steerPending) i--;
  const turn = board.turns[i];
  if (!turn || turn.status !== 'streaming') return null;
  const messageId = turn.tools.at(-1)?.messageId;
  if (!messageId) return null;
  const callIds = turn.tools.filter((tool) =>
    tool.messageId === messageId && tool.status === 'running' && tool.name === 'bash' &&
    tool.progress.startsWith('Running in foreground'),
  ).map((tool) => tool.callId);
  return callIds.length ? { sessionId, workspace: board.workspacePath, messageId, callIds } : null;
}

/** A delayed click must never pick up a command that started later. */
export function sameShellTarget(target: ShellTarget, current: ShellTarget | null): boolean {
  return !!current && target.sessionId === current.sessionId && target.workspace === current.workspace &&
    target.messageId === current.messageId && target.callIds.some((id) => current.callIds.includes(id));
}
