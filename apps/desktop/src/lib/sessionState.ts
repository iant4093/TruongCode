import { historyKey } from './historyNamespace';
import { sessionDescendants } from './sessionTree';
import { parsePinFolders, samePin, withoutUnpinned, type PinFolder, type PinOwner } from './pinFolders';
import { readPinOrder, samePinOrder } from './pinOrder';

// Presentation-only local session state (T20 + T31): pinned, archived, unread,
// muted and hidden session ids.
//
// OpenCode keeps per-session presentation preferences locally (its
// `opencode.global.dat` / notification.manual-unread state): Pin/Archive hide
// or order a thread; Mark unread is a local mark cleared when the thread is
// viewed; Mute silences notifications and sounds and hides the unread dot;
// Hide takes a thread out of Recent (search still offers Unhide). The UI
// overlay persists in localStorage (`truongcode.sessions.v1`). Native archive
// overrides merge into this cache, leaving other presentation choices local.
//
// Storage is defensive: a missing/corrupt/partial value falls back per field,
// only unique non-empty string ids are kept, lists are capped, older payloads
// (pinned/archived only) still parse, and a failing storage backend never
// breaks the app.

/** The original five ID lists plus optional organization for pinned chats. */
export interface SessionUiState {
  pinned: string[];
  pinFolders?: PinFolder[];
  pinOrder?: PinOwner[];
  archived: string[];
  /** Manual "Mark as unread" marks (T31); cleared when the thread is opened. */
  unread: string[];
  /** Muted threads (T31): no OS notifications, no sounds, no unread dot. */
  muted: string[];
  /** Hidden threads (T31): out of sidebar/Home/palette; Search has "Show hidden". */
  hidden: string[];
}

export const SESSION_STATE_STORAGE_KEY = historyKey('truongcode.sessions.v1');

/** Hard cap on each id list so a corrupt/hostile value cannot grow unbounded. */
export const MAX_SESSION_STATE_IDS = 500;

/** Empty state (fresh object every call so callers can never share arrays). */
export function emptySessionUiState(): SessionUiState {
  return { pinned: [], archived: [], unread: [], muted: [], hidden: [] };
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function normalizeIds(value: unknown): string[] {
  if (!Array.isArray(value)) return [];
  const seen = new Set<string>();
  const result: string[] = [];
  for (const entry of value) {
    if (typeof entry !== 'string') continue;
    const id = entry.trim();
    if (id.length === 0 || seen.has(id)) continue;
    seen.add(id);
    result.push(id);
    if (result.length >= MAX_SESSION_STATE_IDS) break;
  }
  return result;
}

/**
 * Validate arbitrary parsed JSON into session UI state, falling back per list.
 * Unknown keys are ignored; non-string/empty/duplicate ids are dropped in first
 * occurrence order; each list is capped at `MAX_SESSION_STATE_IDS`. A T20
 * payload that only has `pinned`/`archived` parses with empty T31 lists.
 */
export function parseSessionState(raw: unknown): SessionUiState {
  if (!isRecord(raw)) return emptySessionUiState();
  const pinned = normalizeIds(raw.pinned);
  const folders = parsePinFolders(raw.pinFolders, pinned);
  const order = readPinOrder(raw.pinOrder, pinned, MAX_SESSION_STATE_IDS);
  return {
    pinned,
    ...(folders.length ? { pinFolders: folders } : {}),
    ...(order.length ? { pinOrder: order } : {}),
    archived: normalizeIds(raw.archived),
    unread: normalizeIds(raw.unread),
    muted: normalizeIds(raw.muted),
    hidden: normalizeIds(raw.hidden),
  };
}

/** Minimal storage surface so tests and non-browser callers can inject one. */
export interface SessionStateStorage {
  getItem: (key: string) => string | null;
  setItem: (key: string, value: string) => void;
}

function defaultStorage(): SessionStateStorage | null {
  try {
    if (typeof window === 'undefined' || window.localStorage === undefined) return null;
    return window.localStorage;
  } catch {
    return null;
  }
}

/** Load validated session UI state from localStorage (empty on missing/corrupt/errors). */
export function loadSessionState(
  storage: SessionStateStorage | null = defaultStorage(),
): SessionUiState {
  return readSessionState(storage) ?? emptySessionUiState();
}

/** During live synchronization a failed read is not an explicit unpin. */
export function readSessionState(
  storage: SessionStateStorage | null = defaultStorage(),
): SessionUiState | null {
  if (!storage) return null;
  try {
    const raw = storage.getItem(SESSION_STATE_STORAGE_KEY);
    if (raw === null) return emptySessionUiState();
    const parsed: unknown = JSON.parse(raw);
    return isRecord(parsed) ? parseSessionState(parsed) : null;
  } catch {
    return null;
  }
}

/** Persist session UI state; returns false when storage is unavailable or throws. */
export function saveSessionState(
  state: SessionUiState,
  storage: SessionStateStorage | null = defaultStorage(),
): boolean {
  if (storage === null) return false;
  try {
    storage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify(state));
    return true;
  } catch {
    return false;
  }
}

export function withPinFolders(state: SessionUiState, folders: PinFolder[]): SessionUiState {
  const next = { ...state };
  if (folders.length) next.pinFolders = folders;
  else delete next.pinFolders;
  return next;
}

export function withPinOrder(state: SessionUiState, order: PinOwner[]) {
  const next = { ...state };
  if (order.length) next.pinOrder = order;
  else delete next.pinOrder;
  return next;
}

function retainPins(previous: SessionUiState, next: SessionUiState) {
  const folders = withoutUnpinned(previous.pinFolders ?? [], next.pinned);
  const pins = new Set(next.pinned);
  return withPinOrder(withPinFolders(next, folders), previous.pinOrder?.filter((member) => pins.has(member.id)) ?? []);
}

export function samePinLayout(a: SessionUiState, b: SessionUiState) {
  if (a.pinned !== b.pinned && (a.pinned.length !== b.pinned.length ||
      a.pinned.some((id, i) => id !== b.pinned[i]))) return false;
  if (!samePinOrder(a.pinOrder, b.pinOrder)) return false;
  if (a.pinFolders === b.pinFolders) return true;
  const left = a.pinFolders ?? [];
  const right = b.pinFolders ?? [];
  return left.length === right.length && left.every((folder, index) => {
    const other = right[index]!;
    return folder === other || (folder.id === other.id && folder.workspace === other.workspace &&
      folder.name === other.name && folder.color === other.color && folder.collapsed === other.collapsed &&
      folder.members.length === other.members.length &&
      folder.members.every((member, i) => samePin(member, other.members[i]!)));
  });
}

export function adoptPinLayout(state: SessionUiState, source: SessionUiState) {
  return samePinLayout(state, source) ? state
    : withPinOrder(withPinFolders({ ...state, pinned: source.pinned }, source.pinFolders ?? []), source.pinOrder ?? []);
}

/** One guarded write for both pin order and folder membership. Other
 * windows may also update read, mute or archive marks in this same key. */
export function saveSessionUpdate(
  before: SessionUiState, next: SessionUiState, storage: SessionStateStorage | null = defaultStorage(),
): 'ok' | 'stale' | 'failed' {
  if (!storage) return 'failed';
  try {
    const raw = storage.getItem(SESSION_STATE_STORAGE_KEY);
    const source: unknown = raw === null ? {} : JSON.parse(raw);
    if (!isRecord(source)) return 'failed';
    const pinsChanged = !samePinLayout(before, next);
    if (pinsChanged && !samePinLayout(before, parseSessionState(source))) return 'stale';
    if (pinsChanged && !samePinLayout(next, parseSessionState(next))) return 'failed';
    const output = { ...source };
    if (pinsChanged) {
      output.pinned = next.pinned;
      if (next.pinFolders) output.pinFolders = next.pinFolders;
      else delete output.pinFolders;
      if (!samePinOrder(before.pinOrder, next.pinOrder)) {
        if (next.pinOrder) output.pinOrder = next.pinOrder;
        else delete output.pinOrder;
      }
    }
    for (const field of ['archived', 'unread', 'muted', 'hidden'] as const) {
      if (before[field] !== next[field]) output[field] = next[field];
    }
    const body = JSON.stringify(output);
    if (storage.getItem(SESSION_STATE_STORAGE_KEY) !== raw) return 'stale';
    storage.setItem(SESSION_STATE_STORAGE_KEY, body);
    return 'ok';
  } catch {
    return 'failed';
  }
}

const sessionPreferences = ['muted', 'hidden', 'unread'] as const;
export type SessionPreference = typeof sessionPreferences[number];

// Startup tolerates damaged data. A live edit must never turn a truncated
// or normalized list back into the authoritative list for another window.
function preferenceSnapshot(raw: string | null) {
  const source: unknown = raw === null ? {} : JSON.parse(raw);
  if (!isRecord(source)) return null;
  const state = parseSessionState(source);
  for (const key of [...sessionPreferences, 'archived'] as const) {
    const entries = source[key];
    if (entries !== undefined && (!Array.isArray(entries) || entries.length !== state[key].length ||
        state[key].some((entry, index) => entry !== entries[index]))) return null;
  }
  return { state, source };
}

function sameIds(left: readonly string[], right: readonly string[]) {
  return left.length === right.length && left.every((id, index) => id === right[index]);
}

/** Project only demonstrable preference changes from another window. A
 * bare invalidation still retires held actions, without replacing rendered
 * references or a local completion mark on an unrelated storage write.
 * Explicit refreshes, including storage.clear(), read all three lists. */
export function refreshSessionPreferences(
  current: SessionUiState, storage: SessionStateStorage | null = defaultStorage(),
  change?: Pick<StorageEvent, 'oldValue' | 'newValue'>,
): SessionUiState {
  if (!storage) return current;
  try {
    const latest = preferenceSnapshot(storage.getItem(SESSION_STATE_STORAGE_KEY));
    if (!latest) return current;
    const from = change && preferenceSnapshot(change.oldValue);
    const to = change && preferenceSnapshot(change.newValue);
    let next = current;
    for (const key of sessionPreferences) {
      const entries = latest.state[key];
      if (sameIds(entries, current[key])) continue;
      if (change && (!from || !to || sameIds(from.state[key], to.state[key]) ||
          !sameIds(entries, to.state[key]))) continue;
      next = { ...next, [key]: entries };
    }
    return next;
  } catch {
    return current;
  }
}

/** The displayed menu authorizes changing one mark on one visible owner.
 * Never toggle a newer choice, evict another ID or rewrite an adjacent key. */
export function saveSessionPreference(
  before: SessionUiState, key: SessionPreference, id: string,
  storage: SessionStateStorage | null = defaultStorage(),
): SessionUiState | 'stale' | 'full' | 'failed' {
  if (!storage || !id || id.trim() !== id) return 'failed';
  try {
    const raw = storage.getItem(SESSION_STATE_STORAGE_KEY);
    const latest = preferenceSnapshot(raw);
    if (!latest) return 'failed';
    const { state, source } = latest;
    const entries = state[key];
    const remove = entries.includes(id);
    if (remove !== before[key].includes(id) ||
        state.hidden.includes(id) !== before.hidden.includes(id) ||
        state.archived.includes(id) !== before.archived.includes(id)) return 'stale';
    if (!remove && entries.length >= MAX_SESSION_STATE_IDS) return 'full';
    const changed = remove ? entries.filter(entry => entry !== id) : [...entries, id];
    const body = JSON.stringify({ ...source, [key]: changed });
    if (storage.getItem(SESSION_STATE_STORAGE_KEY) !== raw) return 'stale';
    storage.setItem(SESSION_STATE_STORAGE_KEY, body);
    return { ...before, [key]: changed };
  } catch {
    return 'failed';
  }
}

/** A completion adds one mark to the current list. Only a mark that was
 * actually added here can be cleared automatically. Reject an intervening
 * read, manual edit or malformed list instead of replacing another window's
 * data. Other fields, including ones this version doesn't know, are retained. */
export function saveCompletionMark(
  before: SessionUiState, id: string, action: 'finish' | 'view',
  storage: SessionStateStorage | null = defaultStorage(),
): SessionUiState | null {
  if (!storage || !id || id.trim() !== id) return null;
  const mark = action === 'finish';
  if (before.unread.includes(id) === mark) return null;
  try {
    const raw = storage.getItem(SESSION_STATE_STORAGE_KEY);
    const source: unknown = raw === null ? {} : JSON.parse(raw);
    if (!isRecord(source)) return null;
    const list = source.unread === undefined ? [] : source.unread;
    if (!Array.isArray(list) || list.length > MAX_SESSION_STATE_IDS) return null;
    const unread = normalizeIds(list);
    if (unread.length !== list.length || unread.some((entry, index) => entry !== list[index]) ||
        unread.includes(id) === mark) return null;
    // A failed earlier save may exist only in this window. Don't drop
    // those local marks or write them back over another window's choice.
    if (mark && before.unread.some((entry) => !unread.includes(entry))) return null;
    if (!mark && (unread.length !== before.unread.length ||
        unread.some((entry, index) => entry !== before.unread[index]))) return null;
    const next = mark ? markSessionUnread({ ...before, unread }, id) : markSessionRead(before, id);
    const body = JSON.stringify({ ...source, unread: next.unread });
    if (storage.getItem(SESSION_STATE_STORAGE_KEY) !== raw) return null;
    storage.setItem(SESSION_STATE_STORAGE_KEY, body);
    return next;
  } catch {
    return null;
  }
}

/** A project read action is all-or-nothing. Recheck the raw unread list and
 * visibility at commit time and preserve unrelated fields from other windows. */
export function saveHomeRead(
  before: SessionUiState, ids: readonly string[], storage: SessionStateStorage | null = defaultStorage(),
): SessionUiState | 'failed' | 'stale' {
  if (!storage) return 'failed';
  try {
    const raw = storage.getItem(SESSION_STATE_STORAGE_KEY);
    if (raw === null) return 'stale';
    const source: unknown = JSON.parse(raw);
    if (!isRecord(source) || !Array.isArray(source.unread)) return 'failed';
    const targets = new Set(ids);
    if (!targets.size || targets.size !== ids.length ||
        source.unread.length !== before.unread.length ||
        source.unread.some((id, index) => id !== before.unread[index]) ||
        ids.some((id) => !before.unread.includes(id))) return 'stale';
    for (const key of ['muted', 'archived', 'hidden'] as const) {
      const list = source[key];
      if (list !== undefined && (!Array.isArray(list) ||
          list.some((id) => typeof id !== 'string' || id.trim() !== id))) return 'failed';
      if (ids.some((id) => before[key].includes(id) || list?.includes(id))) return 'stale';
    }
    const unread = before.unread.filter((id) => !targets.has(id));
    const body = JSON.stringify({ ...source, unread });
    if (storage.getItem(SESSION_STATE_STORAGE_KEY) !== raw) return 'stale';
    storage.setItem(SESSION_STATE_STORAGE_KEY, body);
    return { ...before, unread };
  } catch {
    return 'failed';
  }
}

function normalizeId(id: string): string {
  return typeof id === 'string' ? id.trim() : '';
}

function toggleId(ids: readonly string[], id: string): string[] {
  const key = normalizeId(id);
  if (key.length === 0) return [...ids];
  if (ids.includes(key)) return ids.filter((entry) => entry !== key);
  return [...ids, key].slice(-MAX_SESSION_STATE_IDS);
}

/** Add/remove one pinned id; returns a new state and never mutates the input. */
export function togglePinned(state: SessionUiState, id: string): SessionUiState {
  const pinned = toggleId(state.pinned, id);
  return retainPins(state, { ...state, pinned });
}

/** Add/remove one archived id; returns a new state and never mutates the input. */
export function toggleArchived(state: SessionUiState, id: string): SessionUiState {
  return { ...state, archived: toggleId(state.archived, id) };
}

/** Add/remove one manual unread mark; returns a new state and never mutates the input. */
export function toggleUnread(state: SessionUiState, id: string): SessionUiState {
  return { ...state, unread: toggleId(state.unread, id) };
}

/** Add/remove one muted id; returns a new state and never mutates the input. */
export function toggleMuted(state: SessionUiState, id: string): SessionUiState {
  return { ...state, muted: toggleId(state.muted, id) };
}

/** Add/remove one hidden id; returns a new state and never mutates the input. */
export function toggleHidden(state: SessionUiState, id: string): SessionUiState {
  return { ...state, hidden: toggleId(state.hidden, id) };
}

export function isSessionPinned(state: SessionUiState, id: string): boolean {
  return state.pinned.includes(id);
}

export function isSessionArchived(state: SessionUiState, id: string): boolean {
  return state.archived.includes(id);
}

/** True when the session carries a manual unread mark (even while muted). */
export function isSessionUnread(state: SessionUiState, id: string): boolean {
  return state.unread.includes(id);
}

export function isSessionMuted(state: SessionUiState, id: string): boolean {
  return state.muted.includes(id);
}

export function isSessionHidden(state: SessionUiState, id: string): boolean {
  return state.hidden.includes(id);
}

/**
 * Whether a row should draw the unread indicator. OpenCode's recent-status
 * mapping treats a muted session as read, so the dot is suppressed while the
 * manual/auto mark itself is kept (unmuting shows it again if still unread).
 */
export function showsUnreadIndicator(state: SessionUiState, id: string): boolean {
  return state.unread.includes(id) && !state.muted.includes(id);
}

/** Clear the manual unread mark for `id`; returns the same state when unchanged. */
export function markSessionRead(state: SessionUiState, id: string): SessionUiState {
  const key = normalizeId(id);
  if (key.length === 0 || !state.unread.includes(key)) return state;
  return { ...state, unread: state.unread.filter((entry) => entry !== key) };
}

/** Add the manual unread mark for `id`; returns the same state when already marked. */
export function markSessionUnread(state: SessionUiState, id: string): SessionUiState {
  const key = normalizeId(id);
  if (key.length === 0 || state.unread.includes(key)) return state;
  return { ...state, unread: [...state.unread, key].slice(-MAX_SESSION_STATE_IDS) };
}

/**
 * Remove deleted session ids from every overlay list (pin/archive/unread/mute/
 * hide). Called only when the backend delete commits, so an undone or failed
 * delete leaves the user's marks untouched. Returns the same state when no
 * list mentioned these ids.
 */
export function forgetSessions(
  state: SessionUiState,
  ids: readonly string[],
): SessionUiState {
  const gone = new Set(ids.map(normalizeId).filter((id) => id.length > 0));
  if (gone.size === 0) return state;
  const strip = (list: readonly string[]): readonly string[] =>
    list.some((id) => gone.has(id)) ? list.filter((id) => !gone.has(id)) : list;
  const pinned = strip(state.pinned);
  const archived = strip(state.archived);
  const unread = strip(state.unread);
  const muted = strip(state.muted);
  const hidden = strip(state.hidden);
  if (
    pinned === state.pinned &&
    archived === state.archived &&
    unread === state.unread &&
    muted === state.muted &&
    hidden === state.hidden
  ) {
    return state;
  }
  return retainPins(state, {
    pinned: [...pinned],
    archived: [...archived],
    unread: [...unread],
    muted: [...muted],
    hidden: [...hidden],
  });
}

type SessionParent = { id: string; parent_id?: string | null };

/** Finish/error notices are separate from requests for intervention. A
 * deliberately displayed worker may announce its own outcome. A background
 * worker never competes with the primary chat's notice. Archive evidence
 * from either window wins, including an archived ancestor. */
export function quietSessionOutcome(
  id: string, displayed: boolean, local: Pick<SessionUiState, 'archived'>,
  persisted: Pick<SessionUiState, 'archived'> | null,
  ...boards: ({ activeSession: SessionParent | null; sessions: readonly SessionParent[] } | undefined)[]
): boolean {
  if (local.archived.includes(id) || persisted?.archived.includes(id)) return true;
  const worker = (row: SessionParent) => row.id === id && !!row.parent_id;
  const child = boards.some(board => board && ((board.activeSession && worker(board.activeSession)) ||
    board.sessions.some(worker)));
  if (!displayed || !child) return child;
  if (!local.archived.length && !persisted?.archived.length) return false;
  const archived = new Set([...local.archived, ...(persisted?.archived ?? [])]);
  const parents = new Map<string, string[]>();
  const add = (row: SessionParent) => {
    if (!row.parent_id) return;
    const links = parents.get(row.id);
    if (links) links.push(row.parent_id);
    else parents.set(row.id, [row.parent_id]);
  };
  for (const board of boards) {
    if (!board) continue;
    if (board.activeSession) add(board.activeSession);
    for (const row of board.sessions) add(row);
  }
  // Visit each known ancestor once even for conflicting or cyclic rows.
  const seen = new Set([id]);
  for (const child of seen) for (const parent of parents.get(child) ?? []) {
    if (archived.has(parent)) return true;
    seen.add(parent);
  }
  return false;
}

/**
 * True when `sessionId` or any ancestor is muted. OpenCode silences a session
 * muted itself or through its root (`preferences::silenced`), so a subagent's
 * notifications and sounds are suppressed by a muted parent. `sessions` is any
 * list with `id`/`parent_id` (board sessions or the Home overview).
 */
export function isSessionSilenced(
  state: Pick<SessionUiState, 'muted'>,
  sessionId: string | null | undefined,
  sessions: readonly SessionParent[],
  active?: SessionParent | null,
  recent: readonly SessionParent[] = [],
): boolean {
  if (typeof sessionId !== 'string' || !sessionId || !state.muted.length) return false;
  const muted = new Set(state.muted);
  if (muted.has(sessionId)) return true;

  // Preserve the local board's parent links, including explicit roots.
  // The active row and then Home can only supply missing identities.
  const parents = new Map<string, string | null>();
  for (const row of sessions) parents.set(row.id, row.parent_id ?? null);
  if (active && !parents.has(active.id)) parents.set(active.id, active.parent_id ?? null);
  for (const row of recent) {
    if (!parents.has(row.id)) parents.set(row.id, row.parent_id ?? null);
  }
  const seen = new Set([sessionId]);
  let current = parents.get(sessionId) ?? null;
  while (current !== null && !seen.has(current)) {
    if (muted.has(current)) return true;
    seen.add(current);
    current = parents.get(current) ?? null;
  }
  return false;
}

/**
 * Whether a finished turn should raise an unread mark when the user is not
 * looking at it (OpenCode's server viewed watermark: a run completing while
 * the thread is open and focused is seen; one completing on Home/Search/
 * Settings, behind a covering panel or while the window is hidden stays unread).
 * Cancellation stays quiet. Muting hides the indicator but preserves the mark.
 */
export function shouldMarkUnreadOnTurnFinish(options: {
  reason: string;
  view: string;
  documentHidden: boolean;
  windowFocused?: boolean;
  transcriptCovered?: boolean;
}): boolean {
  if (options.reason === 'cancelled') return false;
  return options.documentHidden || options.windowFocused === false ||
    options.transcriptCovered === true || options.view !== 'workbench';
}

/**
 * Stable pinned-first ordering: pinned ids first (in their incoming order),
 * everything else after (also in incoming order). Base lists are expected to be
 * newest-first already; ES2019 `Array.prototype.sort` is stable.
 */
export function orderPinnedFirst<T extends { id: string }>(
  sessions: readonly T[],
  pinned: readonly string[],
): T[] {
  if (pinned.length === 0) return [...sessions];
  const pinnedSet = new Set(pinned);
  return [...sessions].sort(
    (left, right) => Number(pinnedSet.has(right.id)) - Number(pinnedSet.has(left.id)),
  );
}

/** Remove archived ids from a session list (used by Home and the palette). */
export function excludeArchived<T extends { id: string }>(
  sessions: readonly T[],
  archived: readonly string[],
): T[] {
  if (archived.length === 0) return [...sessions];
  const archivedSet = new Set(archived);
  return sessions.filter((session) => !archivedSet.has(session.id));
}

/** Remove hidden ids from a session list (Home recents and the palette). */
export function excludeHidden<T extends { id: string }>(
  sessions: readonly T[],
  hidden: readonly string[],
): T[] {
  if (hidden.length === 0) return [...sessions];
  const hiddenSet = new Set(hidden);
  return sessions.filter((session) => !hiddenSet.has(session.id));
}

/**
 * Remove ids that must never show in a list: archived + hidden overlay ids,
 * plus any pending-delete ids (optimistically removed from sidebar/Home/
 * palette/Search until the undo window settles).
 */
export function excludeSessionOverlay<T extends { id: string }>(
  sessions: readonly T[],
  state: SessionUiState,
  pendingDeletedIds: readonly string[] = [],
): T[] {
  const excluded = new Set([...state.archived, ...state.hidden, ...pendingDeletedIds]);
  if (excluded.size === 0) return [...sessions];
  return sessions.filter((session) => !excluded.has(session.id));
}

/**
 * Sidebar visibility: drop archived/hidden sessions (and children of an
 * archived/hidden parent) and pending-deleted sessions, except `keepId` — the
 * active thread stays visible/active until the user switches away (or
 * unarchives/unhides it), so archiving/hiding the open thread never yanks it
 * out from under the transcript. A pending-deleted thread is never kept.
 */
export function filterVisibleSessions<T extends { id: string; parent_id: string | null }>(
  sessions: readonly T[],
  state: SessionUiState,
  keepId: string | null = null,
  pendingDeletedIds: readonly string[] = [],
): T[] {
  if (!state.archived.length && !state.hidden.length && !pendingDeletedIds.length) return [...sessions];
  const pending = sessionDescendants(sessions, pendingDeletedIds);
  const hidden = sessionDescendants(sessions, [...state.archived, ...state.hidden]);
  return sessions.filter(({ id }) => !pending.has(id) && (id === keepId || !hidden.has(id)));
}
