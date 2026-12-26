import { useMemo } from 'react';
import type { HomeSession } from '../contract';
import { matchSessionTitles, parseSessionReference, type ReferenceInventory } from './sessionReference';
import { parseSessionMention } from './sessionMentions';
import { searchHomeSessions } from './home';
import { useQuickSwitchRows } from './quickSwitchRows';
import type { ProjectInput } from './quickProject';
import type { PaletteResults } from './palette';
import { useSearchRecents } from './searchRecents';

export type PaletteInventory = ReferenceInventory;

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
  const rows = listed ? verified?.rows : history?.status === 'ready' ? history.sessions : undefined;
  const scoped = useQuickSwitchRows(!!project, archived, rows, inventory);
  const visible = useMemo(() => {
    if (!path) return [];
    return scoped.filtered.filter((row) => row.workspace_path === path);
  }, [scoped.filtered, path]);
  const results = useMemo<PaletteResults | null>(() => {
    if (!project) return null;
    const sessions = !archived ? matchSessionTitles(visible, query, pinned)
      : parseSessionMention(query) ? [] : searchHomeSessions(visible, query);
    const reference = !archived && parseSessionReference(query);
    return {
      order: ['session'], sessions, commands: [], projects: [], files: [],
      entries: sessions.map((session) => ({
        kind: 'session', session, scoped: true, ...(reference === session.id && { reference: true }),
      })),
    };
  }, [visible, query, pinned, project, archived]);
  return {
    results,
    loading: !!project && (!!inventory?.loading || history?.status === 'pending'),
    unavailable: !!project && !path,
    error: history?.status === 'error' || !!(path && !inventory?.loading && scoped.status),
    truncated: history?.status === 'ready' && history.truncated,
  };
}
