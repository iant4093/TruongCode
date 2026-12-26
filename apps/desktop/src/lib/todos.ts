// Desktop working plans are projections of the loaded chat. Never read task
// labels from tool output, Markdown summaries, or another session's cache.
import type { MessageDto, MessagePart, SessionDto, TodoItem } from '../contract';
import type { TurnView } from './ledger';
import { toolOutcome } from './toolOutcome';

const MAX_ROWS = 256;
const MAX_TASKS = 512;
const MAX_LABEL_BYTES = 1024;
const MAX_ID_BYTES = 256;
const MAX_LABELS_BYTES = 32 * 1024;
const encoder = new TextEncoder();
const unsafeText = /[\p{Cc}\p{Cs}\u00ad\u061c\u200b-\u200f\u2028-\u202e\u2060-\u206f\ufeff\ufffd]/u;
const sensitive = /authorization|bearer |api[_-]?key|password|passwd|private key|secret|cookie|token|sk-|ghp_|github_pat_/i;

export interface TodoSummary {
  done: number;
  total: number;
  /** Zero-based position and count, without retaining extra task labels. */
  current?: { index: number; running: number };
}

export interface TodoView {
  todos: TodoItem[];
  todoInfo?: TodoSummary & { source: 'history' | 'live' | 'invalid' };
}

interface TodoOwner {
  workspacePath: string;
  activeSessionId: string | null;
  activeSession: SessionDto | null;
  busy: boolean;
  turns: readonly TurnView[];
}

function emptyPlan(source: 'invalid' | 'live' = 'invalid'): TodoView {
  return { todos: [], todoInfo: { source, done: 0, total: 0 } };
}

function object(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

// The host checks against actual configured credentials. Keep a second,
// conservative display guard here for unsafe or older imported labels.
function label(raw: string): string {
  return !raw.trim() || unsafeText.test(raw) || sensitive.test(raw) ||
      (raw.includes('://') && raw.includes('@'))
    ? '[label hidden]' : raw.trim();
}

export function projectTodos(rows: unknown, source: 'live' | 'history'): TodoView {
  const invalid = () => emptyPlan(source === 'live' ? 'live' : 'invalid');
  if (!Array.isArray(rows) || rows.length > MAX_TASKS) return invalid();
  const todos: TodoItem[] = [];
  const ids = new Set<string>();
  let bytes = 0;
  let done = 0;
  let running = 0;
  let current: number | undefined;
  let next: number | undefined;
  for (const [index, row] of rows.entries()) {
    if (!object(row)) return invalid();
    if (Object.hasOwn(row, 'id')) {
      const id = row.id;
      if (typeof id !== 'string' || id.length > MAX_ID_BYTES || !id.trim() ||
          unsafeText.test(id) || ids.has(id)) return invalid();
      if (encoder.encode(id).length > MAX_ID_BYTES) return invalid();
      ids.add(id);
    }
    const { status, content } = row;
    if (status !== 'pending' && status !== 'in_progress' && status !== 'completed' &&
        status !== 'cancelled') return invalid();
    if (typeof content !== 'string' || content.length > MAX_LABEL_BYTES) return invalid();
    const size = encoder.encode(content).length;
    bytes += size;
    if (size > MAX_LABEL_BYTES || bytes > MAX_LABELS_BYTES) return invalid();
    if (status === 'completed') done++;
    if (status === 'in_progress') {
      running++;
      current ??= index;
    } else if (status === 'pending') next ??= index;
    // Validate the complete replacement even when displaying only a prefix.
    // Provider IDs never become DOM identities, attributes or visible text.
    if (todos.length < MAX_ROWS) {
      todos.push({ id: String(todos.length + 1), status, content: label(content) });
    }
  }
  const index = current ?? next;
  return { todos, todoInfo: {
    source, total: rows.length, done,
    current: index === undefined ? undefined : { index, running },
  } };
}

type Result = Extract<MessagePart, { type: 'tool_result' }>;

function visible(value: object): boolean {
  return !('hidden' in value && value.hidden) && !('visible' in value && value.visible === false);
}

export function restoreTodos(sessionId: string | null, messages: readonly MessageDto[]): TodoView {
  if (!sessionId?.trim() || messages.some((row) => row.session_id !== sessionId)) return emptyPlan();

  // Match within the adjacent batch only. IDs can recur in later assistant
  // messages. Imported results may be reordered, so use assistant call order.
  for (let i = messages.length - 1; i >= 1; i--) {
    const row = messages[i];
    const request = messages[i - 1];
    if (row.role !== 'tool' || request.role !== 'assistant' || !visible(row) ||
        !visible(request) || !row.id || !request.id || row.id === request.id) continue;
    const calls = request.parts.filter((part) => part.type === 'tool_call');
    if (!calls.some((part) => part.name === 'todowrite')) continue;

    const seen = new Set<string>();
    const duplicate = new Set<string>();
    for (const call of calls) {
      if (seen.has(call.call_id)) duplicate.add(call.call_id);
      seen.add(call.call_id);
    }
    const results = new Map<string, Result>();
    for (const part of row.parts) {
      if (part.type !== 'tool_result') continue;
      if (results.has(part.call_id)) duplicate.add(part.call_id);
      results.set(part.call_id, part);
    }
    for (let j = calls.length - 1; j >= 0; j--) {
      const call = calls[j];
      if (call.name !== 'todowrite' || !visible(call) || typeof call.call_id !== 'string' ||
          !call.call_id.trim() || duplicate.has(call.call_id)) continue;
      const result = results.get(call.call_id);
      if (result?.name !== 'todowrite' || !visible(result) ||
          toolOutcome(result) !== 'completed' || result.truncated !== false) continue;
      // Even a malformed successful replacement supersedes earlier rows.
      return object(call.arguments) ? projectTodos(call.arguments.todos, 'history') : emptyPlan();
    }
  }
  return { todos: [], todoInfo: undefined };
}

export function reconcileTodos(
  board: TodoOwner,
  restored: TodoView,
  live?: TodoOwner & { todos: readonly TodoItem[]; todoInfo?: TodoView['todoInfo'] },
): TodoView {
  const owner = board.activeSession;
  if (!live || !owner || !board.workspacePath || live.workspacePath !== board.workspacePath ||
      owner.id !== board.activeSessionId || owner.id !== live.activeSessionId ||
      live.activeSession?.id !== owner.id || live.activeSession.created_at !== owner.created_at ||
      restored.todoInfo?.source === 'invalid') return restored;

  // A delayed snapshot can predate the latest event, including an empty
  // replacement. A cached *replay* is never evidence of a newer live update.
  if (live.todoInfo?.source !== 'live' && (live.todoInfo || !live.todos.length)) return restored;
  if (board.busy && live.busy) {
    const end = Math.min(board.turns.length, live.turns.length) - 1;
    const before = live.turns[end]?.request?.id;
    const after = board.turns[end]?.request?.id;
    if (before && after && before !== after) return restored;
    return { todos: [...live.todos], todoInfo: live.todoInfo };
  }
  if (restored.todoInfo || board.turns.length !== live.turns.length) return restored;
  // Older hosts can omit plan calls on the first settled resync. Retain the
  // live list only if this is the same prompt, including optimistic adoption.
  const before = live.turns.at(-1)?.request;
  const after = board.turns.at(-1)?.request;
  if (live.todoInfo && (!before || !after)) return restored;
  if (before?.id != null ? before.id !== after?.id : before?.text !== after?.text) return restored;
  return { todos: [...live.todos], todoInfo: live.todoInfo };
}

// A runner-generated compaction suffix can contain legacy raw labels and
// provider IDs. Show only the actual summary and a pointer to the safe plan.
export function displaySummary(raw: string): string {
  const start = raw.search(/(?:^|\r?\n\r?\n)## Current todo list\r?\n- \[(pending|in_progress|completed|cancelled)\] /);
  if (start < 0 || !raw.includes(' (id: ', start)) return raw;
  return (start > 0 ? raw.slice(0, start) + '\n\n' : '') + 'Task list omitted. Review tasks in the Inspector.';
}
