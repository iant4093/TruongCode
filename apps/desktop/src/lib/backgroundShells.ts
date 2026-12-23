import { isViewingRunningSession } from './backgroundSessions';
import type { EffectiveKeymap } from './keymap';
import type { ToolStepView } from './ledger';
import type { WorkbenchState } from './workbench';

export interface ShellTarget {
  sessionId: string;
  workspace: string;
  messageId: string;
  callIds: string[];
}

export interface ShellMove {
  /** Bound to this display instance, tab and session birth. Never sent to the host. */
  owner: string;
  target: ShellTarget;
  launchedAt: number | null;
  key: string;
}

/** Existing tool arrays stay stable through unrelated text deltas. */
export function shellSteps(board: WorkbenchState): readonly ToolStepView[] | null {
  const id = board.activeSessionId;
  if (!id || board.cancelling || !isViewingRunningSession(board) ||
    !board.workspacePath || board.activeSession?.parent_id || board.permissions.length ||
    (board.activeSession && board.activeSession.id !== id) ||
    (board.runningSessionIds.length && !board.runningSessionIds.includes(id))) return null;
  let i = board.turns.length - 1;
  while (i >= 0 && board.turns[i].steerPending) i--;
  const turn = board.turns[i];
  return turn?.status === 'streaming' && turn.tools.length ? turn.tools : null;
}

/** A header may still be awaiting approval. Only a foreground launch event
 * or a fresh native snapshot makes a call eligible for transfer. */
export function shellMove(
  steps: readonly ToolStepView[] | null, sessionId: string | null, workspace: string,
  owner: string, transferred?: ShellTarget,
): ShellMove | null {
  const messageId = steps?.at(-1)?.messageId;
  if (!sessionId || !steps || !messageId) return null;
  const target: ShellTarget = { sessionId, workspace, messageId, callIds: [] };
  const skip = transferred && sameMessage(transferred, target) ? new Set(transferred.callIds) : null;
  let launchedAt: number | null = null;
  for (const tool of steps) {
    if (tool.messageId !== messageId || tool.status !== 'running' || tool.name !== 'bash' ||
        tool.progress !== 'Running in foreground' || skip?.has(tool.callId)) continue;
    // Match the host's per-call UTF-8 limit before offering this batch.
    if (!tool.callId || tool.callId.length > 1024 ||
        (tool.callId.length > 341 && new TextEncoder().encode(tool.callId).length > 1024)) return null;
    target.callIds.push(tool.callId);
    launchedAt = tool.foregroundAt ?? null;
  }
  const { callIds } = target;
  if (!callIds.length || callIds.length > 256 || new Set(callIds).size !== callIds.length) return null;
  return { owner, target, launchedAt, key: JSON.stringify([owner, sessionId, workspace, messageId, callIds]) };
}

export function foregroundShells(board: WorkbenchState): ShellTarget | null {
  return shellMove(shellSteps(board), board.activeSessionId, board.workspacePath, '')?.target ?? null;
}

function sameMessage(a: ShellTarget, b: ShellTarget): boolean {
  return a.sessionId === b.sessionId && a.workspace === b.workspace && a.messageId === b.messageId;
}

export function sameShellTarget(target: ShellTarget, current: ShellTarget | null): boolean {
  return !!current && sameMessage(target, current) && target.callIds.some((id) => current.callIds.includes(id));
}

/** Completed calls can disappear between pointer down and activation. Only
 * the original calls still running can move. Never include a new sibling. */
export function pendingShells(gesture: ShellMove, current: ShellMove | null): ShellTarget | null {
  if (!current || gesture.owner !== current.owner || !sameShellTarget(gesture.target, current.target)) return null;
  const live = new Set(current.target.callIds);
  return { ...gesture.target, callIds: gesture.target.callIds.filter((id) => live.has(id)) };
}

/** A count covering all requested calls is definitive before their tool
 * results arrive. A partial count cannot identify which calls moved. */
export function movedShells(target: ShellTarget, previous?: ShellTarget): ShellTarget {
  if (!previous || !sameMessage(target, previous)) return target;
  return { ...target, callIds: [...new Set([...previous.callIds, ...target.callIds])] };
}

export function backgroundShortcut(keymap: EffectiveKeymap, homeCustomized: boolean): boolean {
  const chord = keymap.isMac ? 'Ctrl+B' : 'Mod+B';
  const action = keymap.byChord[chord];
  if (action) return action === 'toggleHome' && !homeCustomized;
  return !Object.keys(keymap.byChord).some(key => key.startsWith(chord + ' '));
}
