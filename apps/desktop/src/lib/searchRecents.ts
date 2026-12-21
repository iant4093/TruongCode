import { useEffect, useMemo, useState } from 'react';
import { getHomeOverview, type HomeOverview, type HomeSession } from '../contract';

// Matches the native Home metadata bound, independent of full-text results.
const HOME_LIMIT = 200;

interface Request {
  status: 'missing';
  owner: string;
  workspace: string;
  retry: number;
}

type Rows = { status: 'ready'; sessions: HomeSession[]; truncated: boolean };
type Result = { request: Request } & (Rows | { status: 'error' });

function selectProject(source: HomeOverview | undefined, workspace: string, retry: number): Request | Rows | null {
  if (!source || !workspace) return null;
  const project = source.projects.find((row) => row.path === workspace);
  if (!project) return null;
  // Count raw rows, before applying the current empty/hidden overlays.
  const sessions = source.sessions.filter((row) => row.parent_id === null && row.workspace_path === workspace);
  if (sessions.length >= Math.min(HOME_LIMIT, project.session_count)) {
    return { status: 'ready', sessions, truncated: project.session_count > sessions.length };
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
  return { request, status: 'ready', sessions, truncated: project.session_count > sessions.length };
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
