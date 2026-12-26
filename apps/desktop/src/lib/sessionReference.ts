import type { HomeOverview, HomeSession, SessionSearchHit } from '../contract';
import { closedOwner } from './closedTabHistory';
import { searchHomeSessions } from './home';
import type { HomeBoard } from './homeQuick';
import { normalizeSessionId, parseSessionMention, SESSION_MENTION_PREFIX } from './sessionMentions';
import { validAccessWorkspace } from './workspaceAccess';

export interface ReferenceInventory {
  board: HomeBoard;
  source?: HomeOverview;
  loading: boolean;
  error: boolean;
  hidden: readonly string[];
  archived: readonly string[];
  pending: readonly string[];
}

// Only a complete copied ID or composer token is a direct reference. A
// fragment, path, or sentence containing one remains an ordinary text query.
export function parseSessionReference(query: string): string | null {
  const raw = query.trim();
  const token = raw.startsWith(SESSION_MENTION_PREFIX) ? raw.slice(SESSION_MENTION_PREFIX.length) : raw;
  if (token.length !== 36) return null;
  const id = normalizeSessionId(token);
  return id === '00000000-0000-0000-0000-000000000000' ? null : id;
}

/** Home and scoped project rows already passed quickCandidates. For the
 * merged switcher and Search lists also check the original inventories,
 * before de-duplication could have hidden a conflicting owner. */
export function referenceMatch(
  rows: readonly HomeSession[],
  query: string,
  inventory?: ReferenceInventory,
): HomeSession | null {
  const id = parseSessionReference(query);
  if (!id) return null;
  const matches = rows.filter((row) => normalizeSessionId(row.id) === id);
  const row = matches[0];
  if (matches.length !== 1 || row?.id !== id || row.parent_id !== null || !validAccessWorkspace(row.workspace_path) ||
      !Number.isSafeInteger(row.created_at) || row.created_at <= 0) return null;
  if (!inventory) return row;
  const { board, source, loading, error, hidden, archived, pending } = inventory;
  if (!source || loading || error || source.workspace_path !== board.workspacePath ||
      !validAccessWorkspace(board.workspacePath) || hidden.includes(id) || archived.includes(id) || pending.includes(id) ||
      source.projects.filter((project) => project.path === row.workspace_path).length !== 1 ||
      source.sessions.filter((item) => normalizeSessionId(item.id) === id).length > 1 ||
      board.sessions.filter((item) => normalizeSessionId(item.id) === id).length > 1) return null;
  const owner = closedOwner({ board, overview: source }, id);
  return owner?.workspace === row.workspace_path && owner.createdAt === row.created_at ? row : null;
}

export function referenceFirst(matches: HomeSession[], row: HomeSession | null): HomeSession[] {
  return row ? [row, ...matches.filter((item) => item.id !== row.id)] : matches;
}

/** Resolving a copied ID is for chats outside the recent list, never a
 * fallback for a filtered, malformed or conflicting row in that list. */
export function unresolvedReference(id: string, workspace: string, board: HomeBoard, source: HomeOverview) {
  if (parseSessionReference(id) !== id || !validAccessWorkspace(board.workspacePath) ||
      source.workspace_path !== board.workspacePath || !source.projects.length ||
      source.sessions.some((row) => normalizeSessionId(row.id) === id)) return false;
  const local = board.sessions.filter((row) => normalizeSessionId(row.id) === id);
  if (local.length > 1 || (local.length && local[0]?.id !== id) ||
      (board.activeSession && normalizeSessionId(board.activeSession.id) === id && board.activeSession.id !== id)) return false;
  const owner = closedOwner({ board, overview: source }, id);
  if (owner === null || (workspace && owner && workspace !== owner.workspace)) return false;
  const project = workspace || owner?.workspace;
  return !project || (validAccessWorkspace(project) && source.projects.filter((p) => p.path === project).length === 1);
}

function descriptiveTitle(title: string, id: string) {
  return /[\p{L}\p{N}]/u.test(title.toLowerCase().replaceAll(SESSION_MENTION_PREFIX + id, ''));
}

/** Full-text results may include an unrelated chat whose entire title
 * copies the token. Keep real matches in its transcript, where the reader
 * can see what they're choosing, never that title alone. */
export function mentionSearchHits(rows: SessionSearchHit[], id: string | null) {
  if (!id) return rows;
  const token = SESSION_MENTION_PREFIX + id;
  return rows.flatMap(row => {
    if (!row.title.toLowerCase().includes(token) || descriptiveTitle(row.title, id)) return [row];
    const snippets = row.snippets.filter(item =>
      ((item.source === 'message' && row.message_matches > 0) || (item.source === 'tool' && row.tool_matches > 0)) &&
      item.text.toLowerCase().includes(token));
    if (!snippets.length) return [];
    return [{ ...row, snippets, title_matches: 0, match_count: Math.min(999, row.message_matches + row.tool_matches) }];
  });
}

export function matchSessionTitles(
  rows: readonly HomeSession[], query: string, pinned: readonly string[], inventory?: ReferenceInventory,
) {
  const titles = searchHomeSessions(rows, query, pinned);
  const id = parseSessionMention(query);
  const reference = referenceMatch(rows, query, inventory);
  if (!id) return referenceFirst(titles, reference);
  // A chat named after a copied token must never stand in for its owner.
  // Keep real notes mentioning it available for a deliberate title search.
  const excluded = inventory ? new Set([...inventory.hidden, ...inventory.pending, ...inventory.archived]) : null;
  const notes = titles.filter(row => row.parent_id === null && normalizeSessionId(row.id) !== id && !excluded?.has(row.id) &&
    descriptiveTitle(row.title, id));
  return referenceFirst(notes, reference);
}
