// Presentation-only local session state (T20): pinned and archived session ids.
//
// OpenCode's session menu exposes pin/archive; the SQLite session schema is
// frozen, so these are a validated UI overlay persisted in localStorage
// (`truongcode.sessions.v1`) and never read by the Rust host. Archiving hides a
// session from the sidebar, Home, Search (unless "Show archived" is on) and the
// command palette without deleting anything; pinning orders a thread first.
//
// Storage is defensive: a missing/corrupt/partial value falls back to the empty
// state, only unique non-empty string ids are kept, lists are capped, and a
// failing storage backend never breaks the app.

/** Stored shape: two id lists, deduplicated and capped by `parseSessionState`. */
export interface SessionUiState {
  pinned: string[];
  archived: string[];
}

export const SESSION_STATE_STORAGE_KEY = 'truongcode.sessions.v1';

/** Hard cap on each id list so a corrupt/hostile value cannot grow unbounded. */
export const MAX_SESSION_STATE_IDS = 500;

/** Empty state (fresh object every call so callers can never share arrays). */
export function emptySessionUiState(): SessionUiState {
  return { pinned: [], archived: [] };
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
 * occurrence order; each list is capped at `MAX_SESSION_STATE_IDS`.
 */
export function parseSessionState(raw: unknown): SessionUiState {
  if (!isRecord(raw)) return emptySessionUiState();
  return {
    pinned: normalizeIds(raw.pinned),
    archived: normalizeIds(raw.archived),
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
  if (storage === null) return emptySessionUiState();
  try {
    const raw = storage.getItem(SESSION_STATE_STORAGE_KEY);
    if (raw === null || raw.trim().length === 0) return emptySessionUiState();
    return parseSessionState(JSON.parse(raw) as unknown);
  } catch {
    return emptySessionUiState();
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

function toggleId(ids: readonly string[], id: string): string[] {
  const key = id.trim();
  if (key.length === 0) return [...ids];
  if (ids.includes(key)) return ids.filter((entry) => entry !== key);
  return [...ids, key].slice(-MAX_SESSION_STATE_IDS);
}

/** Add/remove one pinned id; returns a new state and never mutates the input. */
export function togglePinned(state: SessionUiState, id: string): SessionUiState {
  return { ...state, pinned: toggleId(state.pinned, id) };
}

/** Add/remove one archived id; returns a new state and never mutates the input. */
export function toggleArchived(state: SessionUiState, id: string): SessionUiState {
  return { ...state, archived: toggleId(state.archived, id) };
}

export function isSessionPinned(state: SessionUiState, id: string): boolean {
  return state.pinned.includes(id);
}

export function isSessionArchived(state: SessionUiState, id: string): boolean {
  return state.archived.includes(id);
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

/**
 * Sidebar visibility: drop archived sessions and children of an archived
 * parent, except `keepId` — the active thread stays visible/active until the
 * user switches away (or unarchives it), so archiving the open thread never
 * yanks it out from under the transcript.
 */
export function filterVisibleSessions<T extends { id: string; parent_id: string | null }>(
  sessions: readonly T[],
  state: SessionUiState,
  keepId: string | null = null,
): T[] {
  if (state.archived.length === 0) return [...sessions];
  const archived = new Set(state.archived);
  return sessions.filter((session) => {
    if (session.id === keepId) return true;
    if (archived.has(session.id)) return false;
    if (session.parent_id !== null && archived.has(session.parent_id)) return false;
    return true;
  });
}
