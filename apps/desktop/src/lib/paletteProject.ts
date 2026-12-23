import { useMemo } from 'react';
import { matchSessionTitles, parseSessionReference, type ReferenceInventory } from './sessionReference';
import { quickScopeRows } from './quickSwitch';
import type { PaletteResults } from './palette';
import { useSearchRecents } from './searchRecents';

export type PaletteInventory = ReferenceInventory;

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
    return quickScopeRows(rows, inventory).filter((row) => row.workspace_path === path);
  }, [rows, source, path, inventory]);
  const results = useMemo<PaletteResults | null>(() => {
    if (!project) return null;
    const sessions = matchSessionTitles(visible, query, pinned);
    const reference = parseSessionReference(query);
    return {
      order: ['session'], sessions, commands: [], projects: [], files: [],
      entries: sessions.map((session) => ({
        kind: 'session', session, scoped: true, ...(reference === session.id && { reference: true }),
      })),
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
