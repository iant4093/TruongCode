import type { ForkOriginDto, SessionDto } from '../contract';
import { sessionTitle } from './sessions';
import type { WorkbenchState } from './workbench';

export const FORK_DISCONNECTED = 'These chats are no longer linked in this workspace.';

export interface ForkScope {
  fromSessionId: string;
  workspace: string;
}

export interface ForkLink {
  id: string;
  title: string;
  summary: string;
}

export interface ForkLinks extends ForkScope {
  source: ForkLink | null;
  copies: ForkLink[];
}

// These are counts from creation, never positions in the current transcript.
// Either chat can be rewound, and the copy has fresh message ids.
function describeFork(link: ForkOriginDto): string | null {
  const count = link.copied_messages;
  if (!Number.isSafeInteger(count) || count < 0) return null;
  const boundary = link.boundary;
  if (boundary?.type === 'empty') return count === 0 ? '0 messages copied from an empty chat' : null;
  if (!boundary || typeof boundary.message_id !== 'string' || !boundary.message_id.trim()) return null;
  if (boundary.type === 'through') return count ? 'Copied through message ' + count : null;
  if (boundary.type !== 'before') return null;
  return count + (count === 1 ? ' message' : ' messages') + ' copied before the selected prompt';
}

type LocalChats = Pick<WorkbenchState, 'activeSession' | 'activeSessionId' | 'workspacePath' | 'sessions'>;

/** No worker links, cross-project overview lookup or guesses from chat titles. */
export function forkLinks(board: LocalChats, hidden: readonly string[] = []): ForkLinks | null {
  const active = board.activeSession;
  if (!board.workspacePath || !active?.id || active.id !== board.activeSessionId ||
      active.parent_id !== null || hidden.includes(active.id)) return null;
  let source: ForkLink | null = null;
  const copies: ForkLink[] = [];
  for (const row of board.sessions) {
    if (row.id === active.id) {
      if (row.parent_id !== null) return null;
      continue;
    }
    if (!row.id || row.parent_id !== null || hidden.includes(row.id)) continue;
    if (active.fork_origin?.session_id === row.id) {
      const summary = describeFork(active.fork_origin);
      if (summary) source = { id: row.id, title: sessionTitle(row), summary };
    } else if (row.fork_origin?.session_id === active.id) {
      const summary = describeFork(row.fork_origin);
      if (summary) copies.push({ id: row.id, title: sessionTitle(row), summary });
    }
  }
  return source || copies.length
    ? { fromSessionId: active.id, workspace: board.workspacePath, source, copies }
    : null;
}

export function canOpenFork(links: ForkLinks | null, scope: ForkScope, id: string): boolean {
  return !!links && links.workspace === scope.workspace && links.fromSessionId === scope.fromSessionId &&
    (links.source?.id === id || links.copies.some((link) => link.id === id));
}

/** Forget just a disconnected edge. Neither endpoint nor any draft is deleted. */
export function forgetFork(board: WorkbenchState, scope: ForkScope, id: string): WorkbenchState {
  if (board.workspacePath !== scope.workspace || board.activeSessionId !== scope.fromSessionId) return board;
  function detach(row: SessionDto) {
    const origin = row.fork_origin?.session_id;
    return (row.id === scope.fromSessionId && origin === id) || (row.id === id && origin === scope.fromSessionId)
      ? { ...row, fork_origin: null } : row;
  }
  return {
    ...board, sessions: board.sessions.map(detach),
    activeSession: board.activeSession ? detach(board.activeSession) : null,
  };
}
