import {
  readChatWindow, subscribeChatWindow, type ChatWindowMessage, type ChatWindowSnapshot,
  type ChatWindowTarget, type HomeSession, type SessionDto,
} from '../contract';
import { goalCommand, isSetupCommand, sideCommand } from './secretCommands';
import { validAccessWorkspace } from './workspaceAccess';

const UUID = /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/;
const MAX_TEXT = 64 * 1024;
const MAX_TOTAL = 1024 * 1024;
const encoder = new TextEncoder();

function uuid(id: unknown): id is string {
  return typeof id === 'string' && UUID.test(id) && id !== '00000000-0000-0000-0000-000000000000';
}

/** Close events never include a title, workspace path, transcript or
 * session selector. Reject partial and mixed payloads as a whole. */
export function closedWindowReceipt(value: unknown): string | undefined {
  if (!value || typeof value !== 'object' || Array.isArray(value) || Object.keys(value).length !== 1 ||
      !Object.hasOwn(value, 'receipt')) return;
  const { receipt } = value as { receipt: unknown };
  return uuid(receipt) ? receipt : undefined;
}

export function noRecentWindow(reason: unknown) {
  return (reason instanceof Error ? reason.message : reason) === 'No recent chat windows to reopen.';
}

interface Source {
  board: {
    activeSessionId: string | null;
    activeSession: SessionDto | null;
    workspacePath: string;
    sessions: readonly SessionDto[];
  };
  overview: { sessions: readonly HomeSession[] } | null;
  sessionUi: { hidden: readonly string[]; archived: readonly string[] };
  pendingDelete: { hiddenIds: readonly string[] } | null;
}

/** Resolve only the displayed root on this board. Never navigate to open
 * another menu row. A stale cross-project row cannot claim this identity. */
export function chatWindowTarget(s: Source, row?: SessionDto, workspace?: string): ChatWindowTarget | null {
  const { activeSession: active, activeSessionId: id, workspacePath, sessions } = s.board;
  if (!active || !uuid(id) || active.id !== id || active.parent_id !== null ||
      !Number.isSafeInteger(active.created_at) || active.created_at <= 0 ||
      !validAccessWorkspace(workspacePath) || (workspace !== undefined && workspace !== workspacePath) ||
      s.sessionUi.hidden.includes(id) || s.sessionUi.archived.includes(id) ||
      s.pendingDelete?.hiddenIds.includes(id)) return null;
  const matches = (item: SessionDto) =>
    item.id === id && item.parent_id === null && item.created_at === active.created_at;
  if ((row && !matches(row)) || !sessions.some(matches) || sessions.some((item) => item.id === id && !matches(item)) ||
      s.overview?.sessions.some((item) => item.id === id && (!matches(item) || item.workspace_path !== workspacePath))) {
    return null;
  }
  return { sessionId: id, createdAt: active.created_at, workspacePath };
}

export function sameChatWindowTarget(target: ChatWindowTarget, current: ChatWindowTarget | null) {
  return target.sessionId === current?.sessionId && target.workspacePath === current.workspacePath &&
    target.createdAt === current.createdAt;
}

function short(value: unknown): value is string {
  return typeof value === 'string' && value.length <= 512 && encoder.encode(value).byteLength <= 512;
}

function validAgentLabel(agent: unknown): agent is string {
  return typeof agent === 'string' && !!agent && agent.length <= 64 && agent.trim() === agent &&
    encoder.encode(agent).byteLength <= 64 && !/[\p{Cc}\p{Cf}\p{Cs}\p{Zl}\p{Zp}]/u.test(agent);
}

export function chatPromptError(text: string): string | undefined {
  if (goalCommand(text) !== null) return 'Review goals separately in the workbench.';
  if (sideCommand(text) !== null) return 'Review side questions separately in the workbench.';
  if (isSetupCommand(text)) return 'Manage secrets and providers in the workbench.';
  if (/[\0\ud800-\udfff]/u.test(text)) return 'Remove invalid characters before sending.';
  if (text.length > MAX_TEXT || encoder.encode(text).byteLength > MAX_TEXT) {
    return 'Shorten this message to 64 KiB or less.';
  }
}

export type ChatIdentity = Pick<ChatWindowSnapshot, 'session_id' | 'created_at'>;

/** Check identity and byte bounds before rendering even a partial reply.
 * Rich message parts, uploads, tool data and unrecognized roles never enter
 * this view. The child remains pinned across retries. */
export function validChatSnapshot(value: unknown, identity: ChatIdentity | null): value is ChatWindowSnapshot {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return false;
  const item = value as ChatWindowSnapshot;
  const hasToken = Object.hasOwn(item, 'send_token');
  const hasAgent = Object.hasOwn(item, 'agent');
  if (Object.keys(item).length !== 8 + Number(hasToken) + Number(hasAgent) ||
      (hasToken ? item.send_token !== null && (item.busy || !uuid(item.send_token)) : 'send_token' in item) ||
      (hasAgent ? !validAgentLabel(item.agent) : 'agent' in item)) {
    return false;
  }
  if (!uuid(item.session_id) || !Number.isSafeInteger(item.created_at) || item.created_at <= 0 ||
      (identity && (identity.session_id !== item.session_id || identity.created_at !== item.created_at)) ||
      !short(item.title) || !short(item.model_id) || !['build', 'plan', 'explore'].includes(item.mode) ||
      typeof item.busy !== 'boolean' || typeof item.truncated !== 'boolean' ||
      !Array.isArray(item.messages) || item.messages.length > 160) return false;
  const ids = new Set<string>();
  let bytes = 0;
  for (const message of item.messages) {
    if (!message || typeof message !== 'object' || Array.isArray(message) || Object.keys(message).length !== 4 ||
        !uuid(message.id) || ids.has(message.id) || (message.role !== 'user' && message.role !== 'assistant') ||
        typeof message.clipped !== 'boolean' || typeof message.text !== 'string' ||
        message.text.length > MAX_TEXT) return false;
    ids.add(message.id);
    const size = encoder.encode(message.text).byteLength;
    bytes += size;
    if (size > MAX_TEXT || bytes > MAX_TOTAL) return false;
  }
  return true;
}

const REFRESH_DELAY = 300;
const BUSY_FALLBACK = 4000;
const READ_TIMEOUT = 12000;

/** One subscription per attempt. Only one read may run at once. Notices
 * arriving during a read cause exactly one follow-up. A busy fallback
 * catches the final transition even if the native turn registry emptied
 * after its last notification. Idle windows never poll. */
export function watchChatWindow(
  identity: { current: ChatIdentity | null },
  deliver: (snapshot: ChatWindowSnapshot | null, fresh: boolean) => void,
  suspend: () => void,
) {
  let active = true;
  let reading = false;
  let dirty = false;
  let delayed: number | undefined;
  let busy: number | undefined;
  let timeout: number | undefined;

  function stop() {
    active = false;
    window.clearTimeout(delayed);
    window.clearTimeout(busy);
    window.clearTimeout(timeout);
    window.removeEventListener('focus', refresh);
  }

  function unavailable() {
    if (!active) return;
    stop();
    deliver(null, false);
  }

  function schedule() {
    if (!active) return;
    suspend();
    dirty = true;
    if (reading || delayed !== undefined) return;
    window.clearTimeout(busy);
    delayed = window.setTimeout(refresh, REFRESH_DELAY);
  }

  function refresh() {
    if (active && !reading) void read(false);
    else schedule();
  }

  async function read(initial: boolean) {
    suspend();
    reading = true;
    dirty = false;
    window.clearTimeout(busy);
    window.clearTimeout(delayed);
    delayed = undefined;
    timeout = window.setTimeout(unavailable, READ_TIMEOUT);
    try {
      const result = initial
        ? await subscribeChatWindow((notice) => notice === null ? schedule() : unavailable())
        : await readChatWindow();
      if (!active) return;
      window.clearTimeout(timeout);
      if (!validChatSnapshot(result, identity.current)) return unavailable();
      identity.current ??= { session_id: result.session_id, created_at: result.created_at };
      reading = false;
      deliver(result, !dirty);
      if (dirty) schedule();
      else if (result.busy) busy = window.setTimeout(refresh, BUSY_FALLBACK);
    } catch {
      unavailable();
    }
  }

  // StrictMode can immediately dispose a first mount. Avoid replacing a
  // live native channel with an already abandoned subscription.
  queueMicrotask(() => {
    if (!active) return;
    window.addEventListener('focus', refresh);
    void read(true);
  });
  return { stop, refresh };
}

export const FIND_LIMIT = 500;
export const QUERY_LIMIT = 256;

export interface ChatMatch {
  id: string;
  start: number;
  end: number;
  index: number;
}

/** Literal case-insensitive matching. Preserve offsets in the original
 * string and cap markers even for a megabyte of repeated text. */
export function chatMatches(messages: readonly ChatWindowMessage[], query: string) {
  const matches: ChatMatch[] = [];
  const grouped = new Map<string, ChatMatch[]>();
  if (query && query.length <= QUERY_LIMIT) {
    const pattern = new RegExp(query.replace(/[.*+?^$()|[\]{}\\]/g, '\\$&'), 'giu');
    for (const message of messages) {
      const group: ChatMatch[] = [];
      for (const hit of message.text.matchAll(pattern)) {
        if (matches.length >= FIND_LIMIT) return { matches, grouped, limited: true };
        const mark = { id: message.id, start: hit.index, end: hit.index + hit[0].length, index: matches.length };
        if (!group.length) grouped.set(message.id, group);
        group.push(mark);
        matches.push(mark);
      }
    }
  }
  return { matches, grouped, limited: false };
}
