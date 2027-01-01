import { useMemo } from 'react';
import type { HomeSession } from '../contract';
import { matchSessionTitles, parseSessionReference, type ReferenceInventory } from './sessionReference';
import { parseSessionMention, sessionMentionDirectory } from './sessionMentions';
import { compareHomeSessions, HOME_SESSION_LIMIT, searchHomeSessions } from './home';
import { useQuickSwitchRows } from './quickSwitchRows';
import type { ProjectInput } from './quickProject';
import type { PaletteResults } from './palette';
import { recentPage, useSearchRecents } from './searchRecents';

export type PaletteInventory = ReferenceInventory;

/** Archive recovery can use every current board root. Other projects
 * have only the verified global first page. Check its raw coverage,
 * never the number, identity or visibility of archived matches. */
export function partialArchiveHistory(inventory?: PaletteInventory, workspace?: string) {
  if (!inventory?.source || inventory.error || inventory.loading) return false;
  const owner = inventory.board.workspacePath;
  const page = recentPage(inventory.source, owner, '');
  if (!page?.older || page.offset !== 0) return false;
  const missing = new Map(page.projects);
  for (const row of page.sessions) missing.set(row.workspace_path, missing.get(row.workspace_path)! - 1);
  for (const [path, count] of missing) {
    if (count > 0 && path !== owner && (workspace === undefined || path === workspace)) return true;
  }
  return false;
}

export interface ProjectDrill extends ProjectInput {
  path: string;
  key: string;
}

export function useProjectChats(
  inventory: PaletteInventory | undefined,
  project: { path: string } | null,
  blocked: boolean,
  retry: number,
  query: string,
  pinned: readonly string[],
  verified?: { archived: boolean; rows: readonly HomeSession[] | undefined },
) {
  const source = inventory?.source;
  const path = !blocked && project && inventory && !inventory.error &&
    source?.workspace_path === inventory.board.workspacePath &&
    source.projects.filter((row) => row.path === project.path).length === 1 ? project.path : '';
  // Reuse Home's bounded owner-checked metadata. No files, bodies or
  // full-text search are needed while filtering one project's recent chats.
  // Archived restores require an owner in the live inventory. The current
  // board already includes older chats outside Home's recent results.
  const archived = !!verified?.archived;
  const listed = archived || (!!verified && path === inventory?.board.workspacePath);
  const history = useSearchRecents(source, listed ? '' : path, !!inventory?.loading, retry);
  // Keep the empty drill-down bounded to its recent page. For a typed
  // query, supplement it once per inventory with verified older local
  // roots. The page's own metadata always wins for a known ID.
  const localSearch = !!query.trim() && path === inventory?.board.workspacePath &&
    history?.status === 'ready' && history.truncated;
  const rows = useMemo(() => {
    if (listed) return verified?.rows;
    if (history?.status !== 'ready') return;
    const recent = history.sessions;
    const last = recent.at(-1);
    if (!localSearch || !inventory || !last || recent.length !== HOME_SESSION_LIMIT) return recent;
    const { board, hidden, archived, pending } = inventory;
    const owners = sessionMentionDirectory(board, source ?? null, null, hidden, archived, pending);
    const known = new Set(recent.map(row => row.id));
    const all = [...recent];
    for (const row of board.sessions) {
      if (known.has(row.id) || row.parent_id !== null || typeof row.title !== 'string' ||
          !Number.isSafeInteger(row.updated_at) || row.updated_at < row.created_at) continue;
      const owner = owners.owner(row.id);
      if (owner?.workspace === path && owner.createdAt === row.created_at && compareHomeSessions(last, row) < 0) {
        all.push({ ...row, workspace_path: path });
      }
    }
    return all;
  }, [listed, verified?.rows, history, localSearch, inventory, source, path]);
  const scoped = useQuickSwitchRows(!!project, archived, rows, inventory);
  const visible = useMemo(() => {
    if (!path) return [];
    return scoped.filtered.filter((row) => row.workspace_path === path);
  }, [scoped.filtered, path]);
  const matches = useMemo(() => !project ? [] : !archived ? matchSessionTitles(visible, query, pinned)
    : parseSessionMention(query) ? [] : searchHomeSessions(visible, query), [visible, query, pinned, project, archived]);
  const limited = localSearch && matches.length > HOME_SESSION_LIMIT;
  const results = useMemo<PaletteResults | null>(() => {
    if (!project) return null;
    const sessions = limited ? matches.slice(0, HOME_SESSION_LIMIT) : matches;
    const reference = !archived && parseSessionReference(query);
    return {
      order: ['session'], sessions, commands: [], projects: [], files: [],
      entries: sessions.map((session) => ({
        kind: 'session', session, scoped: true, ...(reference === session.id && { reference: true }),
      })),
    };
  }, [matches, limited, project, archived, query]);
  return {
    results,
    localSearch,
    limited,
    loading: !!project && (!!inventory?.loading || history?.status === 'pending'),
    unavailable: !!project && !path,
    error: history?.status === 'error' || !!(path && !inventory?.loading && scoped.status),
    truncated: history?.status === 'ready' && history.truncated,
  };
}
