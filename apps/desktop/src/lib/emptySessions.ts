// T71: hidden / pruned abandoned empty sessions.
//
// Before lazy new chats, every click on New session created an empty SQLite
// row (`Untitled`, no messages) that stayed in the sidebar forever. New chats
// are now ephemeral, but existing databases still hold those rows. The host
// answers `list_empty_sessions` with ids that are *safe candidates*:
//
//   * top-level (`parent_id === null`) and no child sessions,
//   * default title (empty host title or the literal "Untitled"),
//   * zero persisted messages.
//
// The frontend hides those candidates from the sidebar / Home / Search /
// palette / @mentions unless the session is open, starting, running, pinned,
// has a draft or queue, or is otherwise held (archived, hidden, unread, muted).
// On ready the host prunes only in the displayed project. It independently
// protects active/running sessions, child trees and anything with content.
//
// Pure module: no React/DOM/Tauri.

/** Title the UI shows for an untitled session; also treated as the default title. */
export const EMPTY_SESSION_TITLE = 'Untitled';

/** True for the default/untitled titles an abandoned empty session carries. */
export function isEmptySessionTitle(title: string): boolean {
  const trimmed = typeof title === 'string' ? title.trim() : '';
  return trimmed.length === 0 || trimmed.toLowerCase() === 'untitled';
}

/** Everything the UI knows that keeps an otherwise-empty session visible. */
export interface EmptySessionKeepState {
  /** The displayed session always stays visible while it is open. */
  activeSessionId?: string | null;
  /** The destination of an in-flight navigation. */
  pendingSessionId?: string | null;
  /** Persisted open tabs, including duplicate views and inactive projects. */
  openSessionIds?: readonly string[];
  /** Sessions with unsent follow-ups. */
  queuedSessionIds?: readonly string[];
  /** Running turn session ids (T70 may report several). */
  runningSessionIds?: readonly string[];
  /** Pinned/archived/hidden/unread/muted overlay ids (user intent). */
  pinnedIds?: readonly string[];
  archivedIds?: readonly string[];
  hiddenIds?: readonly string[];
  unreadIds?: readonly string[];
  mutedIds?: readonly string[];
  /** Sessions with a saved composer draft (`session:<id>` keys). */
  draftSessionIds?: readonly string[];
}

/** Ids exempt from empty-session hiding for the current UI snapshot. */
export function emptySessionKeepIds(state: EmptySessionKeepState): string[] {
  const keep = new Set<string>();
  const add = (id: string | null | undefined) => {
    if (typeof id === 'string' && id.trim().length > 0) keep.add(id.trim());
  };
  add(state.activeSessionId);
  add(state.pendingSessionId);
  for (const id of state.runningSessionIds ?? []) add(id);
  for (const id of state.openSessionIds ?? []) add(id);
  for (const id of state.queuedSessionIds ?? []) add(id);
  for (const id of state.pinnedIds ?? []) add(id);
  for (const id of state.archivedIds ?? []) add(id);
  for (const id of state.hiddenIds ?? []) add(id);
  for (const id of state.unreadIds ?? []) add(id);
  for (const id of state.mutedIds ?? []) add(id);
  for (const id of state.draftSessionIds ?? []) add(id);
  return [...keep];
}

/** Empty-session candidate ids that should be hidden for this snapshot. */
export function hiddenEmptySessionIds(
  emptyIds: readonly string[],
  keep: EmptySessionKeepState,
): string[] {
  const exempt = new Set(emptySessionKeepIds(keep));
  const seen = new Set<string>();
  const hidden: string[] = [];
  for (const raw of emptyIds) {
    const id = typeof raw === 'string' ? raw.trim() : '';
    if (id.length === 0 || seen.has(id) || exempt.has(id)) continue;
    seen.add(id);
    hidden.push(id);
  }
  return hidden;
}

/** Drop hidden empty ids from a session list (order preserved, input untouched). */
export function filterHiddenEmptySessions<T extends { id: string }>(
  sessions: readonly T[],
  hiddenEmptyIds: readonly string[],
): T[] {
  if (hiddenEmptyIds.length === 0) return [...sessions];
  const hidden = new Set(hiddenEmptyIds);
  return sessions.filter((session) => !hidden.has(session.id));
}

/** Session ids that have a saved draft in the T18 draft map (`session:<id>`). */
export function draftSessionIdsFromDrafts(drafts: Readonly<Record<string, string>>): string[] {
  const ids: string[] = [];
  for (const [key, value] of Object.entries(drafts)) {
    if (!key.startsWith('session:')) continue;
    if (typeof value !== 'string' || value.trim().length === 0) continue;
    const id = key.slice('session:'.length).trim();
    if (id.length > 0) ids.push(id);
  }
  return ids;
}

/** Only existing sessions can own a saved queue. Never read prompt bodies. */
export function queuedSessionIds(queues: Readonly<Record<string, readonly unknown[]>>): string[] {
  const ids: string[] = [];
  for (const [key, items] of Object.entries(queues)) {
    if (!key.startsWith('session:') || !Array.isArray(items) || !items.length) continue;
    const id = key.slice('session:'.length).trim();
    if (id) ids.push(id);
  }
  return ids;
}

/**
 * Keep list passed to `prune_empty_sessions`: every session the UI treats as
 * user-held (overlays, drafts, queues, tabs, active/running). The backend independently
 * protects active/running and never deletes a session with messages/children.
 */
export function pruneKeepIds(state: EmptySessionKeepState): string[] {
  return emptySessionKeepIds(state);
}

/**
 * Apply a successful prune to a session list: drop removed ids from the board
 * / overview so lists stay coherent without waiting for the next refresh.
 */
export function withoutRemovedSessions<T extends { id: string }>(
  sessions: readonly T[],
  removedIds: readonly string[],
): T[] {
  if (removedIds.length === 0) return [...sessions];
  const removed = new Set(removedIds);
  return sessions.filter((session) => !removed.has(session.id));
}
