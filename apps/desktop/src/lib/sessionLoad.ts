import type { SessionDetail, SessionLoadNode, SessionLoadTarget, SessionLoadWorker } from '../contract';

type LocalSessions = { workspacePath: string; sessions: readonly SessionLoadNode[] };

function identifier(id: string) {
  return typeof id === 'string' && id.length > 0 && id.trim() === id && !id.includes('\0');
}

function valid(row: SessionLoadNode) {
  return identifier(row.id) && Number.isSafeInteger(row.created_at) && row.created_at >= 0 &&
    (row.parent_id === null || identifier(row.parent_id));
}

function same(a: SessionLoadNode, b: SessionLoadNode) {
  return a.id === b.id && a.created_at === b.created_at && a.parent_id === b.parent_id;
}

/** Never infer a local target from a cross-project search result, a cached
 * transcript or just an id. The host checks this identity before switching. */
export function sessionLoadTarget(
  board: LocalSessions, id: string, worker?: SessionLoadWorker,
): SessionLoadTarget | undefined {
  const workspace = board.workspacePath;
  if (!workspace.trim() || workspace.includes('\0')) return;
  const row = board.sessions.find(entry => entry.id === id);
  if (!row || !valid(row) || board.sessions.some(entry => entry.id === id && !same(entry, row))) return;
  if (worker && (!worker.to.length || !same(worker.to[0], row))) return;
  return { workspace, created_at: row.created_at, parent_id: row.parent_id, ...(worker && { worker }) };
}

export function sessionLoadCurrent(board: LocalSessions, id: string, target: SessionLoadTarget) {
  const live = sessionLoadTarget(board, id);
  return live?.workspace === target.workspace && live.parent_id === target.parent_id &&
    live.created_at === target.created_at;
}

export function sessionLoadMatches(detail: SessionDetail, id: string, target: SessionLoadTarget) {
  return detail.session?.id === id && detail.session.created_at === target.created_at &&
    detail.session.parent_id === target.parent_id && Array.isArray(detail.messages) &&
    detail.messages.every(row => row.session_id === id);
}

/** Copy identity fields only. A newer title, mode or append is harmless.
 * An ambiguous ancestor or an incomplete path cannot authorize a link. */
export function workerPathIndex(listed: readonly SessionLoadNode[]) {
  const rows = new Map<string, SessionLoadNode | undefined>();
  for (const row of listed) {
    const { id, created_at, parent_id } = row;
    const previous = rows.get(id);
    if (!valid(row) || (rows.has(id) && (!previous || !same(row, previous)))) rows.set(id, undefined);
    else rows.set(id, { id, created_at, parent_id });
  }
  return (id: string, root: string): SessionLoadNode[] | undefined => {
    const path: SessionLoadNode[] = [];
    let next = rows.get(id);
    while (next && path.length < 128) {
      path.push(next);
      if (next.parent_id === null) return next.id === root ? path : undefined;
      next = rows.get(next.parent_id);
    }
    return;
  };
}

function samePath(a: readonly SessionLoadNode[], b: readonly SessionLoadNode[]) {
  return a.length === b.length && a.every((node, index) => same(node, b[index]));
}

export function sameWorkerPaths(a: SessionLoadWorker, b: SessionLoadWorker) {
  return samePath(a.from, b.from) && samePath(a.to, b.to);
}
