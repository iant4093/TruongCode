import { useMemo } from 'react';
import type { HomeOverview } from '../contract';
import { searchHomeSessions } from './home';
import { quickCandidates, type HomeBoard } from './homeQuick';
import type { PaletteResults } from './palette';
import { useSearchRecents } from './searchRecents';

export interface PaletteInventory {
  board: HomeBoard;
  source?: HomeOverview;
  loading: boolean;
  error: boolean;
  hidden: readonly string[];
  archived: readonly string[];
  pending: readonly string[];
}

export interface ProjectDrill {
  path: string;
  query: string;
  key: string;
  start: number;
  end: number;
  direction: 'forward' | 'backward' | 'none';
}

export function useProjectChats(
  inventory: PaletteInventory | undefined,
  project: ProjectDrill | null,
  blocked: boolean,
  retry: number,
  query: string,
  pinned: readonly string[],
) {
  const source = inventory?.source;
  const path = !blocked && project && inventory && !inventory.error &&
    source?.workspace_path === inventory.board.workspacePath &&
    source.projects.some((row) => row.path === project.path) ? project.path : '';
  // Reuse Home's bounded owner-checked metadata. No files, bodies or
  // full-text search are needed while filtering one project's recent chats.
  const history = useSearchRecents(source, path, !!inventory?.loading, retry);
  const rows = history?.status === 'ready' ? history.sessions : null;
  const visible = useMemo(() => {
    if (!rows || !inventory || !source || !path || inventory.loading) return [];
    const excluded = new Set([...inventory.hidden, ...inventory.archived, ...inventory.pending]);
    const known = new Map(source.sessions.map((row) => [row.id, row]));
    return quickCandidates({ ...source, sessions: rows }, inventory.board, rows).filter((row) => {
      const old = known.get(row.id);
      return !excluded.has(row.id) && row.workspace_path === path &&
        (!old || (old.parent_id === null && old.workspace_path === path && old.created_at === row.created_at));
    });
  }, [rows, source, path, inventory]);
  const results = useMemo<PaletteResults | null>(() => {
    if (!project) return null;
    const sessions = searchHomeSessions(visible, query, pinned);
    return {
      order: ['session'], sessions, commands: [], projects: [], files: [],
      entries: sessions.map((session) => ({ kind: 'session', session, scoped: true })),
    };
  }, [visible, query, pinned, project]);
  return {
    results,
    loading: !!project && (!!inventory?.loading || history?.status === 'pending'),
    unavailable: !!project && !path,
    error: history?.status === 'error',
    truncated: history?.status === 'ready' && history.truncated,
  };
}
