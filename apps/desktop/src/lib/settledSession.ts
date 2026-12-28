import type { TurnStopReason } from '../contract';
import { savedTailOwner, savedTurnRequest, turnStopNotice, type TurnView } from './ledger';
import { resolveTool, type ToolOwner } from './toolSelection';
import type { WorkbenchState } from './workbench';

// Completed background chats are loaded from storage on demand. Keep a
// small, one-use overlay for display details that storage cannot reproduce.
const CHAT_LIMIT = 16;
const TIMING_LIMIT = 16;
type View = Pick<WorkbenchState, 'activeSession' | 'activeSessionId' | 'workspacePath' |
  'busy' | 'streamingTurnId' | 'selectedToolCallId' | 'selectedToolOwner'> & {
    turns: readonly TurnView[]; sessions?: WorkbenchState['sessions'];
  };
interface ToolRef {
  call: string;
  owner: ToolOwner;
}
interface Receipt {
  workspace: string;
  session: string;
  parent: string | null;
  createdAt: number;
  request: string | null;
  requestAt: number | null;
  response: string | null;
  status: TurnStopReason;
  steps: number;
  finishedAt: number;
  selected?: ToolRef;
  timings: (ToolRef & { duration: number })[];
}

function valid(value: unknown, max = 256): value is string {
  return typeof value === 'string' && value.length > 0 && value.length <= max &&
    !!value.trim() && !/[\u0000-\u001f\u007f]/.test(value);
}

function exactSession(view: View) {
  const row = view.activeSession;
  if (!row || row.id !== view.activeSessionId || view.busy || view.streamingTurnId !== null ||
      !valid(view.workspacePath, 4096) || !valid(row.id) || !Number.isSafeInteger(row.created_at) ||
      row.created_at < 0 || (row.parent_id !== null && !valid(row.parent_id))) return;
  let seen = false;
  for (const item of view.sessions ?? []) {
    if (item.id !== row.id) continue;
    if (seen || item.created_at !== row.created_at || item.parent_id !== row.parent_id) return;
    seen = true;
  }
  return row;
}

function finalResponse(turn: TurnView) {
  const tool = turn.tools.at(-1);
  for (let i = turn.blocks.length - 1; i >= 0; i--) {
    const block = turn.blocks[i];
    if (block.kind !== 'compaction') return tool && tool.seq > block.seq ? tool.messageId : block.messageId;
  }
  return tool?.messageId ?? null;
}

function toolRef(call: string, owner: ToolOwner): ToolRef | undefined {
  if (valid(call) && valid(owner.request) && valid(owner.assistant) && valid(owner.name) &&
      (owner.result === undefined || valid(owner.result))) return { call, owner };
}

/** Never retain a turn, arbitrary diagnostic, provider output or file data.
 * In particular, an optimistic request without a saved id needs the exact
 * assistant message in the final saved turn, never a text match. */
export function settledReceipt(view: View): Receipt | undefined {
  const row = exactSession(view);
  const turn = view.turns.at(-1);
  const request = turn?.request;
  if (!row || !turn || !request || request.report || turn.steerPending || turn.status === 'streaming' ||
      !['completed', 'cancelled', 'max_steps', 'error'].includes(turn.status) ||
      !Number.isSafeInteger(turn.steps) || turn.steps < 0 || turn.finishedAt === null ||
      !Number.isSafeInteger(turn.finishedAt)) return;
  const response = finalResponse(turn);
  if (response !== null && !valid(response)) return;
  const saved = savedTailOwner(request) === row.id;
  if (request.id !== null && (!valid(request.id) || turn.id !== 'turn-' + request.id)) return;
  if (saved) {
    if (!request.id || !Number.isSafeInteger(request.createdAt)) return;
  } else if (!response || (request.id !== null && !request.steered)) return;

  const selected = resolveTool(view.turns, view.selectedToolCallId, view.selectedToolOwner);
  const timings: Receipt['timings'] = [];
  for (const tool of turn.tools.slice(-TIMING_LIMIT)) {
    if (tool.durationMs === null || !Number.isSafeInteger(tool.durationMs) || tool.durationMs < 0) continue;
    const ref = toolRef(tool.callId, {
      request: request.id, assistant: tool.messageId, result: tool.resultId, name: tool.name,
    });
    if (ref) timings.push({ ...ref, duration: tool.durationMs });
  }
  return {
    workspace: view.workspacePath, session: row.id, parent: row.parent_id, createdAt: row.created_at,
    request: request.id, requestAt: saved ? request.createdAt : null, response,
    status: turn.status, steps: turn.steps, finishedAt: turn.finishedAt,
    selected: selected ? toolRef(selected.tool.callId, selected.owner) : undefined, timings,
  };
}

export function restoreSettlement(board: WorkbenchState, receipt?: Receipt): WorkbenchState {
  if (!receipt) return board;
  const row = exactSession(board);
  const turn = board.turns.at(-1);
  if (!row || row.id !== receipt.session || row.parent_id !== receipt.parent ||
      row.created_at !== receipt.createdAt || board.workspacePath !== receipt.workspace ||
      !turn || turn.status !== 'completed' || turn.steerPending) return board;
  const request = savedTurnRequest(turn, row.id);
  if (!request || request.report || (receipt.request !== null && request.id !== receipt.request) ||
      (receipt.requestAt !== null && request.createdAt !== receipt.requestAt) ||
      finalResponse(turn) !== receipt.response) return board;

  let tools = turn.tools;
  for (const { call, owner, duration } of receipt.timings) {
    const target = resolveTool([turn], call, owner);
    if (!target || target.tool.durationMs !== null) continue;
    if (tools === turn.tools) tools = tools.slice();
    tools[turn.tools.indexOf(target.tool)] = { ...target.tool, durationMs: duration };
  }
  const stop = turnStopNotice(receipt.status, receipt.steps);
  // A provider diagnostic may not be in saved history. Avoid pointing the
  // reader at a transient error or copying that private text into the cache.
  if (stop && receipt.status === 'error') stop.text = 'Turn ended with an error.';
  const restored: TurnView = {
    ...turn, tools, status: receipt.status, steps: Math.max(receipt.steps, turn.steps),
    finishedAt: receipt.finishedAt,
    notices: stop ? [...turn.notices, { id: 'background-stop', ...stop }] : turn.notices,
  };
  const selected = receipt.selected &&
    resolveTool(board.turns, receipt.selected.call, receipt.selected.owner);
  return {
    ...board, turns: [...board.turns.slice(0, -1), restored],
    ...(selected && { selectedToolCallId: selected.tool.callId, selectedToolOwner: selected.owner }),
  };
}

export class SettledSessions {
  private readonly rows = new Map<string, Receipt>();

  forget(id: string) {
    this.rows.delete(id);
  }

  remember(id: string, view?: View) {
    this.forget(id);
    if (!view || view.activeSessionId !== id) return;
    const receipt = settledReceipt(view);
    if (!receipt) return;
    this.rows.set(id, receipt);
    if (this.rows.size > CHAT_LIMIT) {
      const oldest = this.rows.keys().next();
      if (!oldest.done) this.forget(oldest.value);
    }
  }

  restore(board: WorkbenchState) {
    const id = board.activeSessionId;
    if (!id) return board;
    const receipt = this.rows.get(id);
    this.forget(id);
    return restoreSettlement(board, receipt);
  }
}
