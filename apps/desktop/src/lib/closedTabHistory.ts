import type { HomeOverview, SessionDto, WorkspaceSnapshot } from '../contract';
import { HARD_MAX_OPEN_TABS, type OpenTab } from './tabs';
import { validAccessWorkspace } from './workspaceAccess';

export const CLOSED_TABS_KEY = 'truongcode.closed-tabs.v1';
export const CLOSED_TAB_AGE = 7 * 24 * 60 * 60 * 1000;
const KEEP = 10;
const MAX_LENGTH = 16_384;
const UUID = /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/;
const DIGEST = /^[0-9a-f]{64}$/;

interface Owner {
  workspace: string;
  createdAt: number;
}

interface Receipt {
  id: string;
  sessionId: string;
  workspaceId: string;
  createdAt: number;
  closedAt: number;
}

/** The same-launch stack also accepts workers and portable tab identifiers.
 * Only owner-checked, canonical top-level views survive a relaunch. */
export interface ClosedTab extends OpenTab {
  worker?: boolean;
  closedAt?: number;
  owner?: Owner;
  restored?: Receipt;
}

interface Scope {
  board: { workspacePath: string; sessions: readonly SessionDto[]; activeSession: SessionDto | null };
  overview: HomeOverview | null;
  sessionUi: { hidden: readonly string[]; archived: readonly string[] };
  emptySessionIds: readonly string[];
  pendingDelete: { hiddenIds: readonly string[] } | null;
  preferences: { openTabs: readonly OpenTab[] };
  closedTabs: readonly ClosedTab[];
  closedMetadataReady: boolean;
  closedWorkspaceIds: ReadonlyMap<string, string | null>;
}

function fresh(at: number, now: number) {
  return Number.isSafeInteger(at) && at > 0 && at <= now && now - at <= CLOSED_TAB_AGE;
}

// Portable legacy tab IDs can be arbitrary strings. Never write them to
// history or trust a restored view whose ID names a different session.
function canonical(id: string, session: string) {
  if (typeof session !== 'string' || !UUID.test(session) || typeof id !== 'string') return false;
  const base = 'tab:' + session;
  if (id === base) return true;
  const n = Number(id.slice(base.length + 1));
  return Number.isInteger(n) && n >= 2 && n <= HARD_MAX_OPEN_TABS && id === base + '~' + n;
}

function receipts(rows: unknown[], now: number): Receipt[] {
  const newest = new Map<string, Receipt>();
  for (const row of rows) {
    if (!row || typeof row !== 'object') continue;
    const { id, sessionId, workspaceId, createdAt, closedAt } = row as Receipt;
    if (!canonical(id, sessionId) || typeof workspaceId !== 'string' || !DIGEST.test(workspaceId) ||
        !fresh(closedAt, now) || !Number.isSafeInteger(createdAt) || createdAt <= 0 || createdAt > closedAt) continue;
    if ((newest.get(id)?.closedAt ?? 0) > closedAt) continue;
    newest.delete(id);
    newest.set(id, { id, sessionId, workspaceId, createdAt, closedAt });
  }
  return [...newest.values()].sort((a, b) => a.closedAt - b.closedAt).slice(-KEEP);
}

export function loadClosedTabs(now = Date.now()): ClosedTab[] {
  try {
    const raw = window.localStorage.getItem(CLOSED_TABS_KEY);
    if (!raw || raw.length > MAX_LENGTH) return [];
    const rows: unknown = JSON.parse(raw);
    return Array.isArray(rows) ? receipts(rows, now).map((restored) =>
      ({ id: restored.id, sessionId: restored.sessionId, restored })) : [];
  } catch {
    return [];
  }
}

export async function closedWorkspaceId(path: string): Promise<string | null> {
  if (!validAccessWorkspace(path)) return null;
  try {
    const bytes = new TextEncoder().encode('truongcode.closed-tabs.v1\0' + path);
    const hash = await crypto.subtle.digest('SHA-256', bytes);
    return Array.from(new Uint8Array(hash), (n) => n.toString(16).padStart(2, '0')).join('');
  } catch {
    // A WebView without secure digests can still use this launch's stack.
    return null;
  }
}

/** An absent row in the bounded Home list is unresolved. A conflicting
 * owner, child session or invalid workspace cannot claim a saved view. */
export function closedOwner(s: Pick<Scope, 'board' | 'overview'>, id: string): Owner | null | undefined {
  const { board, overview } = s;
  let owner: Owner | undefined;
  function accept(row: SessionDto, workspace: string) {
    if (row.parent_id !== null || !validAccessWorkspace(workspace) ||
        !Number.isSafeInteger(row.created_at) || row.created_at <= 0 ||
        (owner && (owner.workspace !== workspace || owner.createdAt !== row.created_at))) return false;
    owner = { workspace, createdAt: row.created_at };
    return true;
  }
  if (board.activeSession?.id === id && !accept(board.activeSession, board.workspacePath)) return null;
  for (const row of board.sessions) {
    if (row.id === id && !accept(row, board.workspacePath)) return null;
  }
  for (const row of overview?.sessions ?? []) {
    if (row.id !== id) continue;
    // The current workspace's complete session list wins over stale Home
    // data. For other workspaces the project must still be listed.
    if (row.workspace_path === board.workspacePath ? !owner :
        !overview?.projects.some((p) => p.path === row.workspace_path)) return null;
    if (!accept(row, row.workspace_path)) return null;
  }
  return owner;
}

export function closedWorkspacePaths(s: Scope) {
  const paths = new Set<string>();
  if (s.board.workspacePath) paths.add(s.board.workspacePath);
  for (const tab of s.closedTabs) {
    const owner = tab.owner ?? closedOwner(s, tab.sessionId);
    if (owner) paths.add(owner.workspace);
  }
  // Warm the small open set so a close immediately followed by quit can
  // write synchronously without a second digest round trip.
  for (const tab of s.preferences.openTabs) {
    const owner = closedOwner(s, tab.sessionId);
    if (owner) paths.add(owner.workspace);
  }
  return paths;
}

function excluded(s: Scope, id: string) {
  return s.sessionUi.hidden.includes(id) || s.sessionUi.archived.includes(id) ||
    s.emptySessionIds.includes(id) || s.pendingDelete?.hiddenIds.includes(id);
}

export function restoredOwner(s: Scope, tab: ClosedTab, now = Date.now()): Owner | undefined {
  const saved = tab.restored;
  if (!saved || !s.closedMetadataReady || !fresh(saved.closedAt, now) || excluded(s, tab.sessionId) ||
      s.preferences.openTabs.some((open) => open.id === tab.id)) return;
  const owner = closedOwner(s, tab.sessionId);
  if (owner && saved.createdAt === owner.createdAt &&
      s.closedWorkspaceIds.get(owner.workspace) === saved.workspaceId) return owner;
}

export function availableClosedTabs(s: Scope, now = Date.now()) {
  return s.closedTabs.filter((tab) => !tab.restored || restoredOwner(s, tab, now));
}

export function matchesRestoredSnapshot(snapshot: WorkspaceSnapshot, id: string, owner: Owner) {
  const matches = (row: SessionDto) => row.id === id && row.parent_id === null && row.created_at === owner.createdAt;
  return snapshot.workspace_path === owner.workspace && snapshot.session && matches(snapshot.session) &&
    snapshot.sessions.some(matches) && !snapshot.sessions.some((row) => row.id === id && !matches(row)) &&
    snapshot.messages.every((message) => message.session_id === id);
}

/** Retain unresolved receipts, without advertising them to the picker. A
 * temporary delete keeps its place until the undo window is committed. */
export function retainedClosedTabs(s: Scope, now = Date.now()) {
  return s.closedTabs.filter((tab) => {
    const saved = tab.restored;
    if (!saved || !s.closedMetadataReady) return true;
    if (!fresh(saved.closedAt, now) || s.sessionUi.hidden.includes(tab.sessionId) ||
        s.sessionUi.archived.includes(tab.sessionId) || s.emptySessionIds.includes(tab.sessionId) ||
        s.preferences.openTabs.some((open) => open.id === tab.id)) return false;
    const owner = closedOwner(s, tab.sessionId);
    if (owner === undefined) return true;
    if (!owner || owner.createdAt !== saved.createdAt) return false;
    const workspaceId = s.closedWorkspaceIds.get(owner.workspace);
    return !workspaceId || workspaceId === saved.workspaceId;
  });
}

export function saveClosedTabs(s: Scope, now = Date.now()) {
  const rows: unknown[] = [];
  for (const tab of s.closedTabs) {
    if (tab.restored) {
      rows.push(tab.restored);
      continue;
    }
    if (tab.worker || !tab.owner || excluded(s, tab.sessionId) ||
        s.preferences.openTabs.some((open) => open.id === tab.id)) continue;
    const workspaceId = s.closedWorkspaceIds.get(tab.owner.workspace);
    if (workspaceId === undefined) return; // Wait for provenance before replacing the prior list.
    const current = closedOwner(s, tab.sessionId);
    if (current === null || (current && (current.workspace !== tab.owner.workspace ||
        current.createdAt !== tab.owner.createdAt))) continue;
    rows.push({ id: tab.id, sessionId: tab.sessionId, workspaceId, createdAt: tab.owner.createdAt, closedAt: tab.closedAt });
  }
  const stored = receipts(rows, now);
  try {
    const raw = stored.length ? JSON.stringify(stored) : null;
    if (window.localStorage.getItem(CLOSED_TABS_KEY) === raw) return;
    if (raw) window.localStorage.setItem(CLOSED_TABS_KEY, raw);
    else window.localStorage.removeItem(CLOSED_TABS_KEY);
  } catch {
    // Quota and privacy settings must never strand an open tab.
  }
}
