import {
  listSessionJobs, readSessionJob, stopSessionJob, type SessionJobOutput, type SessionJobRow,
} from '../contract';
import type { WorkbenchState } from './workbench';
import { validAccessWorkspace } from './workspaceAccess';

export interface SessionJobsOwner {
  sessionId: string;
  workspace: string;
  createdAt: number;
  tab: string | null;
  generation: number;
}

export function sessionJobsOwner(
  board: Pick<WorkbenchState, 'activeSession' | 'activeSessionId' | 'agent' | 'mode' | 'workspacePath'>,
  tab: string | null,
  generation: number,
): SessionJobsOwner | null {
  const chat = board.activeSession;
  if (!chat?.id || chat.id !== board.activeSessionId || chat.parent_id !== null ||
      chat.mode !== 'build' || board.mode !== 'build' || board.agent !== 'build' ||
      !validAccessWorkspace(board.workspacePath) || !Number.isSafeInteger(chat.created_at)) return null;
  return { sessionId: chat.id, workspace: board.workspacePath, createdAt: chat.created_at, tab, generation };
}

export function sameJobsOwner(target: SessionJobsOwner, current: SessionJobsOwner | null) {
  return current !== null && current.sessionId === target.sessionId && current.workspace === target.workspace &&
    current.createdAt === target.createdAt && current.generation === target.generation && current.tab === target.tab;
}

type Request = { type: 'list' } | { type: 'read' | 'stop'; row: SessionJobRow };
export type JobsAction = Request | { type: 'confirm'; row: SessionJobRow } | { type: 'cancel' };

export interface SessionJobsReview {
  owner: SessionJobsOwner;
  rows: SessionJobRow[];
  pending?: Request;
  output?: SessionJobOutput;
  confirming?: SessionJobRow;
  error?: string;
  notice?: string;
}

export function jobStatus(row: SessionJobRow) {
  switch (row.status) {
    case 'running': return row.stopping ? 'Stopping' : 'Running';
    case 'exited': return 'Exited';
    case 'killed': return 'Stopped';
    case 'timed_out': return 'Timed out';
  }
}

export function canStopJob(row: SessionJobRow) {
  return row.status === 'running' && !row.stopping;
}

/** Never turn a list selection into a stop request without reviewing the
 * exact output snapshot first. A refresh destroys that review immediately. */
export function chooseJobAction(review: SessionJobsReview, action: JobsAction): SessionJobsReview | null {
  const { owner, rows, pending, output, confirming } = review;
  if (action.type === 'list' && !confirming && (!pending || pending.type === 'read')) {
    return { owner, rows: [], pending: action };
  }
  if (pending) return null;
  if (action.type === 'cancel') return confirming ? { owner, rows, output } : null;
  if (action.type === 'list' || !rows.includes(action.row)) return null;
  if (action.type === 'read') return confirming ? null : { owner, rows, pending: action };
  if (!output || output.job !== action.row || !canStopJob(action.row)) return null;
  if (action.type === 'confirm') return confirming ? null : { owner, rows, output, confirming: action.row };
  return confirming === action.row ? { owner, rows, pending: action } : null;
}

// Project only the documented fields. Process output is already guarded in
// the native host. Malformed identities, ambiguous lists, and unsafe or
// oversized text must never become an actionable review in the webview.
function checkedRow(row: SessionJobRow, expected?: SessionJobRow): SessionJobRow {
  if (!row || typeof row.id !== 'string' || !/^sh_[a-f0-9]{8}$/.test(row.id) ||
      typeof row.notification_id !== 'string' ||
      !/^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/.test(row.notification_id) ||
      !['running', 'exited', 'killed', 'timed_out'].includes(row.status) ||
      typeof row.stopping !== 'boolean' || !Number.isSafeInteger(row.elapsed_ms) || row.elapsed_ms < 0 ||
      (expected && (expected.id !== row.id || expected.notification_id !== row.notification_id ||
        (expected.status !== 'running' && row.status !== expected.status) ||
        (expected.stopping && row.status === 'running' && !row.stopping)))) throw new Error();
  const { id, notification_id, status, stopping, elapsed_ms } = row;
  return { id, notification_id, status, stopping, elapsed_ms };
}

function checkedRows(rows: SessionJobRow[]): SessionJobRow[] {
  if (!Array.isArray(rows) || rows.length > 32) throw new Error();
  const checked = rows.map((row) => checkedRow(row));
  if (new Set(checked.map((row) => row.id)).size !== rows.length ||
      new Set(checked.map((row) => row.notification_id)).size !== rows.length) throw new Error();
  return checked;
}

function checkedOutput(output: SessionJobOutput, expected: SessionJobRow): SessionJobOutput {
  const { job, lines, clipped } = output;
  if (typeof clipped !== 'boolean' || !Array.isArray(lines) || lines.length > 256 ||
      lines.some((line) => typeof line !== 'string' || line.length > 16_384 ||
        /[\u0000-\u001f\u007f-\u009f\u061c\u200b\u200e\u200f\u2028-\u202e\u2060-\u206f\ufeff\ufffd]/u.test(line)) ||
      new TextEncoder().encode(lines.join('\n')).length > 16_384) throw new Error();
  return { job: checkedRow(job, expected), lines: [...lines], clipped };
}

/** One native call per user intent. The caller retains this exact review as
 * the receipt's owner and discards late completions after a close or refresh. */
export async function requestJobSnapshot(review: SessionJobsReview): Promise<SessionJobsReview> {
  const { owner, rows, pending } = review;
  const { sessionId, workspace } = owner;
  if (!pending) return review;
  try {
    if (pending.type === 'list') {
      return { owner, rows: checkedRows(await listSessionJobs(sessionId, workspace)) };
    }
    const { row } = pending;
    const replace = (job: SessionJobRow) => rows.map((entry) => entry === row ? job : entry);
    if (pending.type === 'read') {
      const output = checkedOutput(await readSessionJob(sessionId, workspace, row.id, row.notification_id), row);
      return { owner, rows: replace(output.job), output };
    }
    const job = checkedRow(await stopSessionJob(sessionId, workspace, row.id, row.notification_id), row);
    if (canStopJob(job)) throw new Error();
    return { owner, rows: replace(job), notice: job.status === 'running'
      ? 'Stop requested. Refresh to check the job.' : 'The job is no longer running.' };
  } catch (reason) {
    if (reason === 'Shell access was denied. No action taken.') {
      return { owner, rows: [], error: 'Shell access was denied. No action taken.' };
    }
    const error = pending.type === 'stop' ? 'Couldn’t confirm the stop. Refresh to check the job.'
      : pending.type === 'read' ? 'Output unavailable. Refresh the list and review permissions.'
        : 'Couldn’t load background jobs. Check permissions and try again.';
    return { owner, rows: [], error };
  }
}
