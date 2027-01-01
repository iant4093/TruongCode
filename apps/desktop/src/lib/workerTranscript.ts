import type { SessionLoadWorker } from '../contract';
import { sameWorkerPaths, workerPathIndex } from './sessionLoad';
import type { WorkbenchState } from './workbench';
import { filterVisibleSessions, type SessionUiState } from './sessionState';
import { layoutSessions, sessionTitle } from './sessions';

type SessionSelection = Pick<WorkbenchState, 'activeSessionId' | 'activeSession' | 'sessions'>;

/** A persisted parent marker always makes this a read-only transcript,
 * even if the parent's details have not loaded or the chain is malformed.
 * Actual navigation additionally requires a validated worker family. */
export function workerParentId(
  board: SessionSelection,
  sessionId: string | null = board.activeSessionId,
): string | null {
  if (sessionId === null) return null;
  if (board.activeSession?.id === sessionId && board.activeSession.parent_id !== null) {
    return board.activeSession.parent_id;
  }
  return board.sessions.find((item) => item.id === sessionId && item.parent_id !== null)?.parent_id ?? null;
}

export interface WorkerChoice {
  id: string;
  parentId: string | null;
  rootId: string;
  sourceId: string;
  paths: SessionLoadWorker;
  workspace: string;
  depth: number;
  title: string;
  parentTitle?: string;
  running: boolean;
}

export interface WorkerFamily {
  rows: WorkerChoice[];
  parent?: WorkerChoice;
  root?: WorkerChoice;
  previous?: WorkerChoice;
  next?: WorkerChoice;
}

/** Current workspace only. A full, visible path to a known primary must
 * exist before we show any title or enable any link. In particular, never
 * complete a missing chain using search results from a different project. */
export function workerFamily(
  board: SessionSelection & Pick<WorkbenchState, 'workspacePath'>,
  ui: SessionUiState,
  pending: readonly string[],
  running: ReadonlySet<string>,
): WorkerFamily {
  const { activeSessionId: sourceId, activeSession: active, workspacePath: workspace } = board;
  if (!sourceId || active?.id !== sourceId || !workspace.trim()) return { rows: [] };
  const listed = [active, ...board.sessions];
  if (!listed.some((row) => row.parent_id !== null)) return { rows: [] };
  const visible = filterVisibleSessions(listed, ui, null, pending);
  const all = layoutSessions(visible);
  const rootId = all.find((row) => row.session.id === sourceId)?.rootId;
  if (!rootId) return { rows: [] };
  const family = all.filter((row) => row.rootId === rootId);
  if (family.length < 2) return { rows: [] };
  const byId = new Map(family.map((row) => [row.session.id, row.session]));
  const trace = workerPathIndex(listed);
  const from = trace(sourceId, rootId);
  if (!from) return { rows: [] };
  const rows: WorkerChoice[] = [];
  for (const { session, depth } of family) {
    const to = trace(session.id, rootId);
    if (!to) continue;
    rows.push({
      id: session.id, parentId: session.parent_id, rootId, sourceId, workspace, paths: { from, to },
      depth, title: sessionTitle(session), running: running.has(session.id),
      parentTitle: session.parent_id ? sessionTitle(byId.get(session.parent_id)) : undefined,
    });
  }
  if (rows.length < 2) return { rows: [] };
  const parent = rows.find((row) => row.id === active.parent_id);
  const root = parent && parent.id !== rootId ? rows.find((row) => row.id === rootId) : undefined;
  const siblings = rows.filter((row) => row.parentId === active.parent_id);
  const i = siblings.findIndex((row) => row.id === sourceId);
  if (!parent || i < 0 || siblings.length < 2) return { rows, parent, root };
  return {
    rows, parent, root,
    previous: siblings[(i + siblings.length - 1) % siblings.length],
    next: siblings[(i + 1) % siblings.length],
  };
}

export function sameWorkerChoice(family: WorkerFamily, choice: WorkerChoice) {
  return choice.id !== choice.sourceId && family.rows.some((row) =>
    row.id === choice.id && row.workspace === choice.workspace && row.sourceId === choice.sourceId &&
    row.rootId === choice.rootId && row.parentId === choice.parentId && row.depth === choice.depth &&
    sameWorkerPaths(row.paths, choice.paths));
}
