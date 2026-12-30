import type { ActiveWorker, WorkerActivity, WorkerActivityTarget } from '../contract';
import { workerParentId } from './workerTranscript';
import type { WorkbenchState } from './workbench';
import { validAccessWorkspace } from './workspaceAccess';

export interface WorkerOwner {
  target: WorkerActivityTarget;
  generation: number;
  tab: string | null;
  stream: string | null;
}

export function workerOwner(board: WorkbenchState, generation: number, tab: string | null): WorkerOwner | null {
  return displayedWorkerOwner(board, generation, tab, workerParentId(board));
}

/** Project the workbench header from a single render. Always use workerOwner
 * for the live decision before opening or updating the worker panel. */
export function displayedWorkerOwner(
  board: WorkbenchState,
  generation: number,
  tab: string | null,
  parent: string | null,
): WorkerOwner | null {
  const { activeSession: chat, workspacePath: workspace, agent, modelId: model, mode } = board;
  if (!chat?.id || chat.id !== board.activeSessionId || chat.parent_id !== null || parent !== null ||
      !board.busy || board.cancelling || chat.mode !== mode || !agent || !model ||
      !validAccessWorkspace(workspace) || !Number.isSafeInteger(chat.created_at) ||
      (board.runningSessionIds.length && !board.runningSessionIds.includes(chat.id)) ||
      (board.runningSessionId && board.runningSessionId !== chat.id)) return null;
  return {
    generation, tab, stream: board.streamingTurnId,
    target: { chat: { session_id: chat.id, workspace, model, agent }, mode, created_at: chat.created_at, model_id: chat.model_id },
  };
}

export function sameWorkerOwner(owner: WorkerOwner, next: WorkerOwner | null) {
  if (!next || owner.generation !== next.generation || owner.tab !== next.tab || owner.stream !== next.stream) return false;
  const a = owner.target;
  const b = next.target;
  return a.chat.session_id === b.chat.session_id && a.chat.workspace === b.chat.workspace &&
    a.chat.agent === b.chat.agent && a.chat.model === b.chat.model && a.mode === b.mode &&
    a.model_id === b.model_id && a.created_at === b.created_at;
}

function uuid(id: string) {
  return typeof id === 'string' && /^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/.test(id);
}

/** Accept bounded identity and mode data only. Never show wire descriptions
 * or raw errors. An ambiguous ticket invalidates the entire review. */
export function checkedWorkerActivity(target: WorkerActivityTarget, result: WorkerActivity): WorkerActivity {
  if (!result || !uuid(result.review_id) || !Array.isArray(result.rows) || result.rows.length > 128 ||
      typeof result.truncated !== 'boolean') throw new Error();
  const seen = new Set([target.chat.session_id, result.review_id]);
  function unique(id: string) {
    if (!uuid(id) || seen.has(id)) throw new Error();
    seen.add(id);
  }
  const direct: ActiveWorker[] = [];
  const helpers = new Map<string, ActiveWorker[]>();
  for (const { id, mode, ticket, parent_id } of result.rows) {
    unique(id);
    if (mode !== 'build' && mode !== 'plan' && mode !== 'explore') throw new Error();
    if (ticket !== null) {
      if (target.mode !== 'build') throw new Error();
      unique(ticket);
    }
    if (parent_id === undefined) {
      direct.push({ id, mode, ticket });
      if (mode === 'build') helpers.set(id, []);
    } else {
      // Only a live General worker can request a read-only helper. The
      // native inventory is parent-first, even when it has been capped.
      const group = helpers.get(parent_id);
      if (!group || target.mode !== 'build' || mode !== 'explore' || ticket !== null) throw new Error();
      group.push({ id, mode, ticket, parent_id });
    }
  }
  const rows = direct.flatMap(worker => [worker, ...(helpers.get(worker.id) ?? [])]);
  return { review_id: result.review_id, truncated: result.truncated, rows };
}
