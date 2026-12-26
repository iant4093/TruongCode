import type { HomeOverview, HomeSession, SessionDto } from '../contract';
import { canonicalTabId } from './closedTabHistory';
import { searchHomeSessions } from './home';
import { matchSessionTitles, parseSessionReference } from './sessionReference';
import { compileLiteralSearch } from './textSearch';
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

export function quickMatches(
  rows: readonly HomeSession[], query: string, pinned: readonly string[], names: ReadonlyMap<string, string>,
) {
  const text = query.trim();
  if (!text || !rows.length) return [];
  const hits = matchSessionTitles(rows, text, pinned).slice(0, QUICK_TITLE_LIMIT);
  // A name resembling a pasted reference cannot stand in for its owner.
  if (hits.length === QUICK_TITLE_LIMIT || parseSessionReference(text)) return hits;

  // Match only names on already eligible rows. Display labels may include
  // paths to distinguish projects with the same name. Never query those.
  const scan = compileLiteralSearch(text);
  const matches = new Map<string, boolean>();
  const seen = new Set(hits.map(row => row.id));
  const byProject = rows.filter(({ id, workspace_path: path }) => {
    if (seen.has(id)) return false;
    seen.add(id);
    if (!matches.has(path)) {
      const name = names.get(path)?.trim();
      let found = false;
      if (name && name !== path) scan(name, () => { found = true; });
      matches.set(path, found);
    }
    return matches.get(path);
  });
  return hits.concat(searchHomeSessions(byProject, '', pinned).slice(0, QUICK_TITLE_LIMIT - hits.length));
}
