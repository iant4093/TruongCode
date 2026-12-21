import type { ClosedChatOwner, HomeOverview, HomeSession } from '../contract';
import { canonicalTabId, closedOwner } from './closedTabHistory';
import type { InboxWaitingSignal } from './inbox';
import type { SessionUiState } from './sessionState';
import type { TabFailure } from './tabActivity';

type HomeScope = Parameters<typeof closedOwner>[0] & {
  sessionUi: SessionUiState;
  pendingDelete: { hiddenIds: readonly string[] } | null;
  tabFailures: readonly TabFailure[];
};

export interface HomeReadTarget extends ClosedChatOwner {
  updated_at: number;
}

export interface HomeProjectActivity {
  unread: number;
  waiting: number;
  failed: number;
  readable: HomeReadTarget[];
}

/** The input is precisely the two displayed groups, after pinning, visibility
 * filters and per-day caps. An unread mark alone never establishes ownership. */
export function projectActivity(
  scope: HomeScope,
  rows: readonly HomeSession[],
  running: readonly string[],
  waiting: readonly InboxWaitingSignal[],
) {
  const projects = new Map<string, HomeProjectActivity>();
  const { sessionUi, overview, board } = scope;
  if (!overview || overview.workspace_path !== board.workspacePath ||
      (!sessionUi.unread.length && !waiting.length)) return projects;
  const blocked = new Set([
    ...sessionUi.muted, ...sessionUi.archived, ...sessionUi.hidden, ...(scope.pendingDelete?.hiddenIds ?? []),
  ]);
  const busy = new Set([...running, ...(overview.running_session_ids ?? [])]);
  const needsInput = new Set(waiting.map((item) => item.sessionId));
  const unread = new Set(sessionUi.unread);
  for (const row of rows) {
    const { id, workspace_path: path, created_at, updated_at } = row;
    const attention = needsInput.has(id) && busy.has(id);
    if (blocked.has(id) || (!attention && !unread.has(id)) || row.parent_id !== null ||
        !canonicalTabId('tab:' + id, id) || !Number.isSafeInteger(updated_at) ||
        overview.projects.filter((p) => p.path === path).length !== 1 ||
        overview.sessions.filter((item) => item.id === id).length !== 1) continue;
    const owner = closedOwner(scope, id);
    if (owner?.workspace !== path || owner.createdAt !== created_at) continue;
    const entry = projects.get(path) ?? { unread: 0, failed: 0, waiting: 0, readable: [] };
    if (attention) entry.waiting++;
    if (unread.has(id)) {
      entry.unread++;
      if (!busy.has(id) && !needsInput.has(id)) {
        entry.readable.push({ id, workspace_path: path, created_at, updated_at });
        if (scope.tabFailures.some((failure) => failure.sessionId === id &&
            failure.workspace === path && failure.createdAt === created_at)) entry.failed++;
      }
    }
    projects.set(path, entry);
  }
  return projects;
}

export function projectActivityLabel(activity: HomeProjectActivity) {
  const { unread, failed, waiting } = activity;
  return [
    unread && `${unread} unread recent chat${unread === 1 ? '' : 's'}`,
    waiting && `${waiting} waiting for input`,
    failed && `${failed} failed`,
  ].filter(Boolean).join(' · ');
}

/** Recheck ownership without loading content or switching projects. Scoped
 * metadata catches newer turns, while closed_chat_owners excludes archived
 * sessions, including changes made by another window. It accepts up to 10 IDs. */
export async function verifyHomeRead(
  workspace: string, project: string, rows: readonly HomeReadTarget[],
  lookup: (ids: string[]) => Promise<ClosedChatOwner[]>,
  recent: (project: string) => Promise<HomeOverview>,
) {
  if (!rows.length || rows.length > 16 || new Set(rows.map((row) => row.id)).size !== rows.length ||
      rows.some((row) => row.workspace_path !== project)) return false;
  try {
    const overview = await recent(project);
    if (overview.workspace_path !== workspace || overview.projects.length !== 1 ||
        overview.projects[0]?.path !== project) return false;
    for (const row of rows) {
      const matching = overview.sessions.filter((item) => item.id === row.id);
      const item = matching[0];
      if (!item || matching.length !== 1 || item.workspace_path !== project || item.parent_id !== null ||
          item.created_at !== row.created_at || item.updated_at !== row.updated_at ||
          overview.running_session_ids?.includes(row.id)) return false;
    }
    const ids = rows.map((row) => row.id);
    const owners = (await Promise.all([lookup(ids.slice(0, 10)), ids.length > 10 ? lookup(ids.slice(10)) : []])).flat();
    return owners.length === rows.length && rows.every((row) => owners.some((owner) =>
      owner.id === row.id && owner.workspace_path === project && owner.created_at === row.created_at));
  } catch {
    return false;
  }
}
