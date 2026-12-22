import type { HomeSession, SessionDto } from '../contract';
import { homeSessionToDto } from './home';
import { sameProjectPath } from './projects';
import type { WorkbenchState } from './workbench';

export interface SessionMenuTarget {
  sessionId: string;
  /** Snapshot at the gesture, including creation time and worker ownership. */
  session: SessionDto;
  workspacePath: string;
  source: 'board' | 'overview' | 'search';
}

type Board = Pick<WorkbenchState, 'activeSessionId' | 'activeSession' | 'sessions' | 'workspacePath'>;

/** Reconcile identity across the authoritative workspace and the recent list.
 * A title or timestamp refresh is ordinary. A duplicate or conflicting owner
 * must not inherit the menu. Search alone can reach beyond both bounded lists
 * and is additionally tied to the originating keyed result button. */
export function sessionMenuRow(
  target: SessionMenuTarget,
  board: Board,
  recent: readonly HomeSession[],
  pendingDelete: readonly string[],
): SessionDto | null {
  const { sessionId: id, session, workspacePath, source } = target;
  if (!id || id !== session.id || pendingDelete.includes(id) ||
      !Number.isSafeInteger(session.created_at) || !workspacePath.trim()) return null;
  const matches = (row: SessionDto, path: string) =>
    row.created_at === session.created_at && row.parent_id === session.parent_id &&
    sameProjectPath(path, workspacePath);

  let local: SessionDto | null = null;
  for (const row of board.sessions) {
    if (row.id !== id) continue;
    if (local || !matches(row, board.workspacePath)) return null;
    local = row;
  }
  if (board.activeSession?.id === id) {
    if (board.activeSessionId !== id || !matches(board.activeSession, board.workspacePath)) return null;
    local ??= board.activeSession;
  }

  let other: HomeSession | null = null;
  for (const row of recent) {
    if (row.id !== id) continue;
    if (other || !matches(row, row.workspace_path)) return null;
    other = row;
  }
  if (source === 'board') return local;
  if (source === 'overview' && !other) return null;
  return local ?? (other ? homeSessionToDto(other) : session);
}
