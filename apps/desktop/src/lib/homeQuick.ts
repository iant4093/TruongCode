import type { HomeOverview, HomeSession, SessionDto } from '../contract';
import { canonicalTabId } from './closedTabHistory';
import { HOME_SESSION_LIMIT, searchHomeSessions } from './home';
import { normalizeSessionId } from './sessionMentions';
import { MAX_SESSION_STATE_IDS, type SessionUiState } from './sessionState';
import { matchSessionTitles, parseSessionReference } from './sessionReference';
import { compileLiteralSearch } from './textSearch';
import { validAccessWorkspace } from './workspaceAccess';

export interface HomeBoard {
  workspacePath: string;
  sessions: readonly SessionDto[];
  activeSession: SessionDto | null;
}

export const QUICK_TITLE_LIMIT = 8;

/** The native recent page can omit an older pin even though the current
 * board already lists its root. Preserve that page and supplement only
 * missing visible pins with one local owner. Never infer a foreign owner
 * from a preference, or use the supplement to replace stale metadata. */
export function olderProjectPins(
  source: HomeOverview | null, board: HomeBoard, ui: SessionUiState, excluded: readonly string[],
): HomeSession[] {
  const workspace = board.workspacePath;
  if (!source || source.sessions.length !== HOME_SESSION_LIMIT || source.workspace_path !== workspace ||
      !validAccessWorkspace(workspace) || !ui.pinned.length || ui.pinned.length > MAX_SESSION_STATE_IDS) return [];
  const owners = source.projects.filter(project => project.path === workspace);
  const project = owners[0];
  if (owners.length !== 1 || !project || !Number.isSafeInteger(project.session_count) ||
      project.session_count <= source.sessions.filter(row => row.workspace_path === workspace).length) return [];

  const wanted = new Set(ui.pinned);
  for (const row of source.sessions) wanted.delete(normalizeSessionId(row.id) ?? row.id);
  for (const id of [...ui.hidden, ...ui.archived, ...excluded]) wanted.delete(normalizeSessionId(id) ?? id);
  if (!wanted.size) return [];
  const rows = new Map<string, SessionDto>();
  const active = board.activeSession;
  const activeId = active && normalizeSessionId(active.id);
  for (const row of board.sessions) {
    const id = normalizeSessionId(row.id);
    if (!id || !wanted.has(id)) continue;
    if (rows.has(id) || row.id !== id || !canonicalTabId('tab:' + id, id) || row.parent_id !== null ||
        typeof row.title !== 'string' || !Number.isSafeInteger(row.created_at) || row.created_at <= 0 ||
        !Number.isSafeInteger(row.updated_at) || row.updated_at < row.created_at ||
        (active && id === activeId && (active.id !== id || active.parent_id !== null || active.created_at !== row.created_at))) {
      wanted.delete(id);
      rows.delete(id);
    } else rows.set(id, row);
  }
  // Older installs stored only IDs. Respect stronger version/workspace
  // evidence when the user has ordered a pin or assigned it to a folder.
  for (const pin of ui.pinOrder ?? []) {
    if (pin.workspace !== workspace || pin.createdAt !== rows.get(pin.id)?.created_at) rows.delete(pin.id);
  }
  for (const folder of ui.pinFolders ?? []) {
    for (const pin of folder.members) {
      if (folder.workspace !== workspace || pin.createdAt !== rows.get(pin.id)?.created_at) rows.delete(pin.id);
    }
  }
  return Array.from(rows.values(), row => ({ ...row, workspace_path: workspace }));
}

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
