import {
  readChatWindow, subscribeChatWindow, type ChatWindowMessage, type ChatWindowSnapshot,
  type ChatWindowTarget, type HomeSession, type SessionDto,
} from '../contract';
import { goalCommand, isSetupCommand, sideCommand } from './secretCommands';
import { compileLiteralSearch } from './textSearch';
import { startsBackgroundReport } from './backgroundReport';
import { validAccessWorkspace } from './workspaceAccess';
import { watchVisibility, windowVisible } from './visibility';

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

/** Only accept an empty, newly created primary. Never use this acknowledgement
 * to select the chat, reveal an existing row or replace a newer title. */
export function newWindowRow(value: unknown): SessionDto | undefined {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return;
  const row = value as Partial<SessionDto>;
  if (!uuid(row.id) || row.parent_id !== null || 'fork_origin' in row || row.title !== '' ||
      !short(row.model_id) || !row.model_id.trim() || /[\p{Cc}\p{Cf}\p{Cs}\p{Zl}\p{Zp}]/u.test(row.model_id) ||
      !row.created_at || !Number.isSafeInteger(row.created_at) || row.created_at <= 0 ||
      row.updated_at !== row.created_at ||
      (row.mode !== 'build' && row.mode !== 'plan' && row.mode !== 'explore')) return;
  return {
    id: row.id, parent_id: null, title: '', model_id: row.model_id, mode: row.mode,
    created_at: row.created_at, updated_at: row.updated_at,
  };
}

function validAgentLabel(agent: unknown): agent is string {
  return typeof agent === 'string' && !!agent && agent.length <= 64 && agent.trim() === agent &&
    encoder.encode(agent).byteLength <= 64 && !/[\p{Cc}\p{Cf}\p{Cs}\p{Zl}\p{Zp}]/u.test(agent);
}

/** Recognize command-shaped text without loading the workbench registry.
 * Match whole slash and MCP tokens so a path like /src/main.rs stays quiet. */
export function chatCommandText(text: string): boolean {
  return /^\s*\/(?:[a-zA-Z0-9][\w-]{0,31}|[\w-]+:[\w-]+)(?=\s|$)/.test(text) ||
    /^![a-zA-Z_][\w.-]*(?=\s|$)/.test(text);
}

/** Inspect transfer metadata only. Mixed file/text gestures can otherwise
 * insert a path or caption in place of the selected part of the draft. */
export function chatTransferHasFiles(data: DataTransfer | null): boolean {
  return !!data && (Array.from(data.types ?? []).includes('Files') || !!data.files?.length ||
    Array.from(data.items ?? []).some(item => item.kind === 'file'));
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

/** A focus read or busy heartbeat may issue another send token without
 * changing a single rendered row. Only reuse the index for that exact text. */
export function sameChatTranscript(before: ChatWindowSnapshot, after: ChatWindowSnapshot) {
  return before.session_id === after.session_id && before.created_at === after.created_at &&
    before.truncated === after.truncated && before.messages.length === after.messages.length &&
    before.messages.every((message, i) => {
      const next = after.messages[i];
      return next.id === message.id && next.role === message.role &&
        next.clipped === message.clipped && next.text === message.text;
    });
}

const REFRESH_DELAY = 300;
const BUSY_FALLBACK = 4000;
const READ_TIMEOUT = 12000;

/** One subscription per attempt. Only one read may run at once. Notices
 * arriving during a read cause exactly one follow-up. A busy fallback
 * catches the final transition even if the native turn registry emptied
 * after its last notification. Idle and hidden windows never poll.
 * Keep the subscription live for native close requests while hidden. */
export function watchChatWindow(
  identity: { current: ChatIdentity | null },
  deliver: (snapshot: ChatWindowSnapshot | null, fresh: boolean) => void,
  suspend: () => void,
  close?: (request: string) => void,
) {
  let active = true;
  let disposed = false;
  let visible = windowVisible();
  let reading: 'subscribe' | 'refresh' | 'resume' | 'stale' | undefined;
  let unwatch: (() => void) | undefined;
  let dirty = false;
  let delayed: number | undefined;
  let busy: number | undefined;
  let timeout: number | undefined;

  function clearRefresh() {
    window.clearTimeout(delayed);
    delayed = undefined;
    window.clearTimeout(busy);
  }

  function stopReading() {
    active = false;
    clearRefresh();
    window.clearTimeout(timeout);
    window.removeEventListener('focus', focus);
    unwatch?.();
  }

  function unavailable() {
    if (!active) return;
    stopReading();
    deliver(null, false);
  }

  // Read errors must not orphan a draft. The native subscription can
  // still review a close until a retry or unmount actually replaces it.
  function receive(notice: unknown) {
    if (disposed) return;
    if (notice === null) return schedule();
    if (close && uuid(notice) && notice[14] === '4' && /[89ab]/.test(notice[19]!)) {
      return close(notice);
    }
    unavailable();
  }

  function schedule() {
    if (!active || !visible) return;
    suspend();
    dirty = true;
    if (reading || delayed !== undefined) return;
    window.clearTimeout(busy);
    delayed = window.setTimeout(refresh, REFRESH_DELAY);
  }

  function refresh() {
    if (active && visible && !reading) void read('refresh');
    else schedule();
  }

  function focus() {
    // Restoring a minimized window can also fire focus during its read.
    if (reading !== 'resume') refresh();
  }

  function visibilityChanged() {
    const next = windowVisible();
    if (!active || next === visible) return;
    visible = next;
    if (!visible) {
      suspend();
      clearRefresh();
      if (reading) reading = 'stale';
    } else if (!reading) void read('resume');
  }

  async function read(reason: 'subscribe' | 'refresh' | 'resume') {
    suspend();
    reading = visible ? reason : 'stale';
    dirty = false;
    clearRefresh();
    timeout = window.setTimeout(unavailable, READ_TIMEOUT);
    try {
      const result = reason === 'subscribe'
        ? await subscribeChatWindow(receive)
        : await readChatWindow();
      if (!active) return;
      window.clearTimeout(timeout);
      if (!validChatSnapshot(result, identity.current)) return unavailable();
      identity.current ??= { session_id: result.session_id, created_at: result.created_at };
      // Check identity even for a stale subscription. Never display a read
      // from before the hide or let it authorize a send after returning.
      const stale = reading === 'stale';
      reading = undefined;
      if (!visible) return;
      if (stale) return void read('resume');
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
    visible = windowVisible();
    unwatch = watchVisibility(visibilityChanged);
    window.addEventListener('focus', focus);
    void read('subscribe');
  });
  return { stop: () => { disposed = true; stopReading(); }, refresh };
}

export const FIND_LIMIT = 500;
export const QUERY_LIMIT = 256;

export interface ChatMatch {
  id: string;
  start: number;
  end: number;
  index: number;
}

// A loaded snapshot is at most 1 MiB, with each row at most 64 KiB. Store
// the inclusive last offset so even a match ending at 65536 fits in 16 bits.
// Four bytes per hit, allocated in blocks only for nonempty results.
const BLOCK = 1024;

export function chatMatches(messages: readonly ChatWindowMessage[], query: string) {
  const blocks: Uint16Array[] = [];
  const rows: { id: string; first: number; after: number }[] = [];
  let total = 0;
  if (query && query.length <= QUERY_LIMIT) {
    const scan = compileLiteralSearch(query);
    for (const { id, role, text } of messages) {
      if (text.length > MAX_TEXT || (role === 'user' && startsBackgroundReport(text))) continue;
      const first = total;
      scan(text, (start, end) => {
        const pos = (total++ % BLOCK) * 2;
        if (!pos) blocks.push(new Uint16Array(BLOCK * 2));
        const block = blocks[blocks.length - 1];
        block[pos] = start;
        block[pos + 1] = end - 1;
      });
      if (total !== first) rows.push({ id, first, after: total });
    }
  }

  function hit(id: string, index: number): ChatMatch {
    const block = blocks[Math.floor(index / BLOCK)];
    const pos = (index % BLOCK) * 2;
    return { id, index, start: block[pos], end: block[pos + 1] + 1 };
  }

  // Notices can add or evict earlier rows. Restore an exact message and
  // source range, never an ordinal that now refers to a different message.
  function locate(selected?: ChatMatch) {
    if (!selected) return 0;
    const row = rows.find(({ id }) => id === selected.id);
    if (!row) return -1;
    let lo = row.first;
    let hi = row.after;
    while (lo < hi) {
      const mid = (lo + hi) >>> 1;
      const current = hit(row.id, mid);
      if (current.start === selected.start) return current.end === selected.end ? mid : -1;
      if (current.start < selected.start) lo = mid + 1;
      else hi = mid;
    }
    return -1;
  }

  function at(index: number) {
    if (!Number.isInteger(index) || index < 0 || index >= total) return;
    // At most 160 messages. Never walk the hits before the requested one.
    const row = rows.find(({ after }) => index < after);
    return row && hit(row.id, index);
  }

  function step(selected: ChatMatch | undefined, direction: 1 | -1) {
    if (!total) return;
    const index = (Math.max(0, locate(selected)) + direction + total) % total;
    return at(index);
  }

  // Limit DOM nodes, not navigation. Keep a slice on either side of the
  // active hit and leave the surrounding message text intact.
  function near(selected?: ChatMatch) {
    const found = locate(selected);
    const index = Math.max(0, found);
    const first = Math.max(0, Math.min(index - FIND_LIMIT / 2, total - FIND_LIMIT));
    const matches: ChatMatch[] = [];
    const grouped = new Map<string, ChatMatch[]>();
    for (const row of rows) {
      const start = Math.max(first, row.first);
      const end = Math.min(first + FIND_LIMIT, row.after);
      if (start >= end) continue;
      const group: ChatMatch[] = [];
      for (let i = start; i < end; i++) group.push(hit(row.id, i));
      grouped.set(row.id, group);
      matches.push(...group);
    }
    return { matches, grouped, index, match: matches[index - first], stale: found < 0 };
  }

  return { total, limited: total > FIND_LIMIT, at, step, near, ...near() };
}
