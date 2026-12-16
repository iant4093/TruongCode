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
// palette / @mentions unless the session is active, running, pinned, has a
// local draft, or is otherwise explicitly held by the user (archived, hidden,
// unread, muted). On ready the host prunes candidates that are not in the keep
// list (`prune_empty_sessions`); the backend additionally refuses to delete
// the active/running session or anything with content.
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
  add(state.activeSessionId ?? null);
  for (const id of state.runningSessionIds ?? []) add(id);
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

/**
 * Keep list passed to `prune_empty_sessions`: every session the UI treats as
 * user-held (overlay ids, drafts, active/running). The backend independently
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
