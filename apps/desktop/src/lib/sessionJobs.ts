import {
  listSessionJobs, readSessionJob, stopSessionJob, type PermissionRequest,
  type SessionJobOutput, type SessionJobRow,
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
export type JobsAction = Request | { type: 'confirm' | 'copy' | 'copy-now'; row: SessionJobRow } | { type: 'cancel' };
type CopyState =
  | { phase: 'checking' | 'copied' | 'failed' }
  | { phase: 'ready' | 'writing'; expires: number };

export interface SessionJobsReview {
  owner: SessionJobsOwner;
  rows: SessionJobRow[];
  pending?: Request;
  output?: SessionJobOutput;
  confirming?: SessionJobRow;
  copy?: CopyState;
  copyPermission?: PermissionRequest;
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
  const { owner, rows, pending, output, confirming, copy } = review;
  if (copy?.phase === 'writing') return null;
  if (action.type === 'list' && !confirming && (!pending || pending.type === 'read')) {
    return { owner, rows: [], pending: action };
  }
  if (pending) return null;
  const checking = copy?.phase === 'checking' || copy?.phase === 'ready';
  if (action.type === 'cancel') return confirming || checking ? { owner, rows, output } : null;
  if (action.type === 'list' || !rows.includes(action.row)) return null;
  if (action.type === 'read') return confirming ? null : { owner, rows, pending: action };
  if (!output || output.job !== action.row) return null;
  if (action.type === 'copy-now') {
    if (confirming || copy?.phase !== 'ready' || Date.now() >= copy.expires) return null;
    return { owner, rows, output, copy: { phase: 'writing', expires: copy.expires } };
  }
  if (checking) return null;
  if (action.type === 'copy') {
    if (confirming || !output.lines.join('\n')) return null;
    return { owner, rows, output, copy: { phase: 'checking' } };
  }
  if (!canStopJob(action.row)) return null;
  if (action.type === 'confirm') return confirming ? null : { owner, rows, output, confirming: action.row };
  return action.type === 'stop' && confirming === action.row ? { owner, rows, pending: action } : null;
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
  return Object.freeze({ id, notification_id, status, stopping, elapsed_ms });
}

function checkedRows(rows: SessionJobRow[]): SessionJobRow[] {
  if (!Array.isArray(rows) || rows.length > 32) throw new Error();
  const checked = Array.from(rows, (row) => checkedRow(row));
  if (new Set(checked.map((row) => row.id)).size !== rows.length ||
      new Set(checked.map((row) => row.notification_id)).size !== rows.length) throw new Error();
  return checked;
}

function checkedOutput(output: SessionJobOutput, expected: SessionJobRow): SessionJobOutput {
  const { job, clipped } = output;
  if (typeof clipped !== 'boolean' || !Array.isArray(output.lines) || output.lines.length > 256) throw new Error();
  const lines = Array.from(output.lines);
  if (lines.some((line) => typeof line !== 'string' || line.length > 16_384 ||
        /[\u0000-\u001f\u007f-\u009f\u061c\u200b\u200e\u200f\u2028-\u202e\u2060-\u206f\ud800-\udfff\ufeff\ufffd]/u.test(line)) ||
      new TextEncoder().encode(lines.join('\n')).length > 16_384) throw new Error();
  const reviewed = { job: checkedRow(job, expected), lines, clipped };
  Object.freeze(reviewed.lines);
  return Object.freeze(reviewed);
}

export function interruptJobCopy(review: SessionJobsReview): SessionJobsReview {
  if (review.copy?.phase !== 'checking' && review.copy?.phase !== 'ready') return review;
  return { owner: review.owner, rows: review.rows, notice: 'Copy canceled. Select a job to review its output again.' };
}

/** Only the exact output read can park a copy behind a permission dialog.
 * Remember that prompt even after it closes, so a second prompt revokes the
 * check. A permission reply alone can never authorize a clipboard write. */
export function reconcileJobCopy(review: SessionJobsReview, permissions: readonly PermissionRequest[]) {
  const { copy, copyPermission, output } = review;
  if (!permissions.length || (copy?.phase !== 'checking' && copy?.phase !== 'ready')) return review;
  const request = permissions[0];
  if (permissions.length !== 1 || !output || request.action !== 'shell' ||
      request.session_id !== review.owner.sessionId || request.target !== 'bash_output ' + output.job.id) {
    return interruptJobCopy(review);
  }
  if (request === copyPermission) return review;
  if (copyPermission || copy.phase !== 'checking') return interruptJobCopy(review);
  return { ...review, copyPermission: request };
}

/** Never render or copy data from the second read. It is only an authority
 * and equality check against the original, immutable review. Compare line
 * boundaries too. No trimming, normalization or comparison of previews. */
export async function checkJobCopy(review: SessionJobsReview): Promise<SessionJobsReview> {
  const { copy, owner, output } = review;
  if (copy?.phase !== 'checking' || !output) return review;
  const { job } = output;
  try {
    const current = checkedOutput(await readSessionJob(
      owner.sessionId, owner.workspace, job.id, job.notification_id,
    ), job);
    if (current.clipped !== output.clipped || current.job.status !== job.status || current.job.stopping !== job.stopping ||
        current.lines.length !== output.lines.length || current.lines.some((line, i) => line !== output.lines[i])) {
      return { owner, rows: [], error: 'Output changed. Refresh jobs and review the new output.' };
    }
    return { ...review, copy: { phase: 'ready', expires: Date.now() + 15_000 } };
  } catch {
    return { owner, rows: [], error: 'Couldn’t verify output. Refresh jobs and check permissions.' };
  }
}

/** Called synchronously from a new user gesture. No deferred clipboard
 * fallback, retry, or hidden textarea containing the reviewed output. */
export async function writeJobCopy(review: SessionJobsReview): Promise<SessionJobsReview> {
  const { copy, output, owner, rows } = review;
  if (copy?.phase !== 'writing' || !output) return review;
  try {
    if (Date.now() >= copy.expires) throw new Error();
    await navigator.clipboard.writeText(output.lines.join('\n'));
    return { owner, rows, output, copy: { phase: 'copied' } };
  } catch {
    return { owner, rows, output, copy: { phase: 'failed' } };
  }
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
