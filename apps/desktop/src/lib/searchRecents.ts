import { useEffect, useMemo, useState } from 'react';
import { getHomeOverview, type HomeOverview, type HomePageAnchor, type HomeSession } from '../contract';
import { compareHomeSessions, HOME_SESSION_LIMIT as HOME_LIMIT } from './home';
import { normalizeSessionId } from './sessionMentions';
import { validAccessWorkspace } from './workspaceAccess';

interface Request {
  status: 'missing';
  owner: string;
  workspace: string;
  retry: number;
}

type Rows = { status: 'ready'; sessions: HomeSession[]; truncated: boolean; source: HomeOverview };
type Result = { request: Request } & (Rows | { status: 'error' });

function selectProject(source: HomeOverview | undefined, workspace: string, retry: number): Request | Rows | null {
  if (!source || !workspace) return null;
  const project = source.projects.find((row) => row.path === workspace);
  if (!project) return null;
  // Count raw rows, before applying the current empty/hidden overlays.
  const sessions = source.sessions.filter((row) => row.parent_id === null && row.workspace_path === workspace);
  if (sessions.length >= Math.min(HOME_LIMIT, project.session_count)) {
    return { status: 'ready', sessions, truncated: project.session_count > sessions.length, source };
  }
  return { status: 'missing', owner: source.workspace_path, workspace, retry };
}

function checkedRows(request: Request, data: HomeOverview): Result {
  const project = data.projects[0];
  const { sessions } = data;
  if (data.workspace_path !== request.owner || data.projects.length !== 1 ||
      project?.path !== request.workspace || !Number.isSafeInteger(project.session_count) ||
      !Array.isArray(sessions) || sessions.length !== Math.min(HOME_LIMIT, project.session_count) ||
      new Set(sessions.map((row) => row.id)).size !== sessions.length ||
      sessions.some((row) => typeof row.id !== 'string' || !row.id || typeof row.title !== 'string' ||
        row.parent_id !== null || row.workspace_path !== request.workspace)) {
    return { request, status: 'error' };
  }
  return { request, status: 'ready', sessions, truncated: project.session_count > sessions.length, source: data };
}

/** A single raw primary page before hidden, archived and pinned overlays. */
export interface RecentPage {
  owner: string;
  workspace: string;
  projects: ReadonlyMap<string, number>;
  sessions: HomeSession[];
  offset: number;
  total: number;
  stamp?: string;
  older?: HomePageAnchor;
  newer?: HomePageAnchor;
}

const stamp = (value: string) => typeof value === 'string' && /^[0-9a-f]{16}$/.test(value);
function anchor(value: HomePageAnchor | undefined, offset: number, total: number) {
  if (offset < 0 || offset >= total) return value === undefined;
  return value?.offset === offset && stamp(value.stamp) && Object.keys(value).length === 2;
}

/** A scoped first page may already be present in the global snapshot.
 * Use only the separately issued project anchor in this case. */
export function recentPage(
  data: HomeOverview, owner: string, workspace: string, fromGlobal = false,
): RecentPage | null {
  const page = data?.page;
  if (!page || data.workspace_path !== owner || !validAccessWorkspace(owner) ||
      !Number.isSafeInteger(page.offset) || page.offset < 0 || page.offset % HOME_LIMIT || !stamp(page.stamp) ||
      !Array.isArray(data.sessions) || !Array.isArray(data.projects)) return null;
  const projects = new Map<string, number>();
  let total = 0;
  for (const project of data.projects) {
    if (!project || !validAccessWorkspace(project.path) || projects.has(project.path) ||
        !Number.isSafeInteger(project.session_count) || project.session_count < 0) return null;
    projects.set(project.path, project.session_count);
    total += project.session_count;
  }
  const { sessions } = data;
  const { offset, newer, older } = page;
  if (!Number.isSafeInteger(total) || total <= HOME_LIMIT || offset >= total || (!workspace && !projects.has(owner)) ||
      sessions.length !== Math.min(HOME_LIMIT, total - offset) ||
      !anchor(newer, offset - HOME_LIMIT, total) || !anchor(older, offset + HOME_LIMIT, total) ||
      newer?.stamp === page.stamp || older?.stamp === page.stamp || (newer && older && newer.stamp === older.stamp) ||
      (workspace && (!projects.has(workspace) || (!fromGlobal && projects.size !== 1)))) return null;
  const counts = new Map(projects);
  const ids = new Set<string>();
  for (const [i, row] of sessions.entries()) {
    if (!row || row.parent_id !== null || typeof row.id !== 'string' || normalizeSessionId(row.id) !== row.id ||
        row.id === '00000000-0000-0000-0000-000000000000' || ids.has(row.id) ||
        typeof row.title !== 'string' || typeof row.model_id !== 'string' || !['build', 'plan', 'explore'].includes(row.mode) ||
        !Number.isSafeInteger(row.created_at) || !Number.isSafeInteger(row.updated_at) ||
        (workspace && workspace !== row.workspace_path) || (i && compareHomeSessions(sessions[i - 1]!, row) >= 0)) return null;
    const remaining = counts.get(row.workspace_path);
    if (!remaining) return null;
    counts.set(row.workspace_path, remaining - 1);
    ids.add(row.id);
  }
  if (fromGlobal && workspace) {
    const count = projects.get(workspace)!;
    if (offset !== 0 || count <= HOME_LIMIT || !anchor(page.project_older, HOME_LIMIT, count) ||
        page.project_older?.stamp === older?.stamp) return null;
    return { owner, workspace, sessions, offset, total: count,
      projects: new Map([[workspace, count]]), older: page.project_older };
  }
  if ((workspace || offset) && page.project_older) return null;
  return { owner, workspace, projects, sessions, offset, total, stamp: page.stamp, older, newer };
}

/** In addition to the native freshness check, require the requested
 * destination, owner and exact consecutive, disjoint metadata ranges. */
export function adjacentRecents(
  previous: RecentPage, direction: 'older' | 'newer', reply: HomeOverview,
): RecentPage | null {
  const request = previous[direction];
  const next = recentPage(reply, previous.owner, previous.workspace);
  if (!request || !next || next.offset !== request.offset || next.stamp !== request.stamp ||
      next.total !== previous.total || next.projects.size !== previous.projects.size) return null;
  for (const [path, count] of previous.projects) if (next.projects.get(path) !== count) return null;
  const back = direction === 'older' ? next.newer : next.older;
  if (back?.offset !== previous.offset || (previous.stamp && previous.stamp !== back.stamp)) return null;
  const ids = new Set(previous.sessions.map(row => row.id));
  const [before, after] = direction === 'older' ? [previous, next] : [next, previous];
  if (next.sessions.some(row => ids.has(row.id)) ||
      compareHomeSessions(before.sessions.at(-1)!, after.sessions[0]!) >= 0) return null;
  return next;
}

/** Load only a project underrepresented in Home. The response is local to
 * the current Search view, never a replacement for the global overview. */
export function useSearchRecents(
  source: HomeOverview | undefined, workspace: string, loading: boolean, retry: number, cacheOnly = false,
) {
  const selection = useMemo(() => selectProject(source, workspace, retry), [source, workspace, retry]);
  const request = selection?.status === 'missing' ? selection : null;
  const [result, setResult] = useState<Result | null>(null);
  useEffect(() => {
    if (!request || loading) {
      setResult(null);
      return;
    }
    // While filtering, use only a response already shown for this exact
    // source and project. Cancel pending reads and never start a new one.
    if (cacheOnly) return;
    let current = true;
    void getHomeOverview(request.workspace).then((data) => {
      if (current) setResult(checkedRows(request, data));
    }).catch(() => {
      if (current) setResult({ request, status: 'error' });
    });
    return () => { current = false; };
  }, [request, loading, cacheOnly]);
  if (!selection || selection.status === 'ready') return selection;
  if (cacheOnly) return !loading && result?.request === request && result.status === 'ready' ? result : null;
  return !loading && result?.request === request ? result : { status: 'pending' as const };
}
