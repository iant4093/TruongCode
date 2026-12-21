import type { HomeOverview, HomeSession, SessionDto } from '../contract';
import { canonicalTabId } from './closedTabHistory';
import { matchSessionTitles } from './sessionReference';
import { validAccessWorkspace } from './workspaceAccess';

export interface HomeBoard {
  workspacePath: string;
  sessions: readonly SessionDto[];
  activeSession: SessionDto | null;
}

export const QUICK_TITLE_LIMIT = 8;

/** Build the candidate set once per inventory, before matching keystrokes.
 * Only the rows in Home may surface. Reject an ambiguous owner, and defer
 * to the active board's primary session list for its project. */
export function quickCandidates(
  overview: HomeOverview,
  board: HomeBoard,
  visible: readonly HomeSession[],
): HomeSession[] {
  if (board.workspacePath !== overview.workspace_path || !validAccessWorkspace(board.workspacePath)) return [];
  const projects = new Map<string, number>();
  for (const row of overview.projects) projects.set(row.path, (projects.get(row.path) ?? 0) + 1);
  const available = new Map<string, HomeSession | null>();
  for (const row of overview.sessions) available.set(row.id, available.has(row.id) ? null : row);
  const local = new Set<string>();
  const visit = (item: SessionDto) => {
    const row = available.get(item.id);
    if (!row) return;
    if (row.workspace_path !== board.workspacePath || item.parent_id !== null || item.created_at !== row.created_at) {
      available.delete(item.id);
    } else local.add(item.id);
  };
  for (const item of board.sessions) {
    if (local.has(item.id)) available.delete(item.id);
    else visit(item);
  }
  if (board.activeSession) visit(board.activeSession);
  return visible.filter((row) => available.get(row.id) === row && row.parent_id === null &&
    canonicalTabId('tab:' + row.id, row.id) && Number.isSafeInteger(row.created_at) && row.created_at > 0 &&
    validAccessWorkspace(row.workspace_path) && projects.get(row.workspace_path) === 1 &&
    (row.workspace_path !== board.workspacePath || local.has(row.id)));
}

export function quickTitleMatches(rows: readonly HomeSession[], query: string, pinned: readonly string[]) {
  return query.trim() ? matchSessionTitles(rows, query, pinned).slice(0, QUICK_TITLE_LIMIT) : [];
}
