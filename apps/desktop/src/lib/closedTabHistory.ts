import { historyKey } from './historyNamespace';
import type { HomeOverview, SessionDto, WorkspaceSnapshot } from '../contract';
import { HARD_MAX_OPEN_TABS, type OpenTab, type TabOrder } from './tabs';
import { validAccessWorkspace } from './workspaceAccess';

export const CLOSED_TABS_KEY = historyKey('truongcode.closed-tabs.v1');
export const CLOSED_TAB_AGE = 7 * 24 * 60 * 60 * 1000;
const KEEP = 10;
const OWNER_BATCH_SIZE = 10;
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

export type { Owner as ClosedOwner, Receipt as ClosedReceipt };

/** The same-launch stack also accepts workers and portable tab identifiers.
 * Only owner-checked, canonical top-level views survive a relaunch. */
export interface ClosedTab extends OpenTab {
  originalOrder?: TabOrder;
  worker?: boolean;
  closedAt?: number;
  owner?: Owner;
  restored?: Receipt;
}

export interface ClosedLookup {
  overview: HomeOverview;
  owners: ReadonlyMap<ClosedTab, Owner>;
}

interface Scope {
  board: {
    workspacePath: string;
    sessions: readonly SessionDto[];
    activeSession: SessionDto | null;
    activeSessionId?: string | null;
  };
  closedLookup?: ClosedLookup | null;
  overview: HomeOverview | null;
  sessionUi: { hidden: readonly string[]; archived: readonly string[] };
  emptySessionIds: readonly string[];
  pendingDelete: { hiddenIds: readonly string[] } | null;
  preferences: { openTabs: readonly OpenTab[]; snoozedTabs?: readonly OpenTab[] };
  closedTabs: readonly ClosedTab[];
  closedMetadataReady: boolean;
  closedWorkspaceIds: ReadonlyMap<string, string | null>;
}

function fresh(at: number, now: number) {
  return Number.isSafeInteger(at) && at > 0 && at <= now && now - at <= CLOSED_TAB_AGE;
}

// Portable legacy tab IDs can be arbitrary strings. Never write them to
// history or trust a restored view whose ID names a different session.
export function canonicalTabId(id: string, session: string) {
  if (typeof session !== 'string' || !UUID.test(session) || session === '00000000-0000-0000-0000-000000000000' ||
      typeof id !== 'string') return false;
  const base = 'tab:' + session;
  if (id === base) return true;
  const n = Number(id.slice(base.length + 1));
  return Number.isInteger(n) && n >= 2 && n <= HARD_MAX_OPEN_TABS && id === base + '~' + n;
}

export function validClosedReceipt(row: unknown, now: number): row is Receipt {
  if (!row || typeof row !== 'object') return false;
  const { id, sessionId, workspaceId, createdAt, closedAt } = row as Receipt;
  return canonicalTabId(id, sessionId) && typeof workspaceId === 'string' && DIGEST.test(workspaceId) &&
    fresh(closedAt, now) && Number.isSafeInteger(createdAt) && createdAt > 0 && createdAt <= closedAt;
}

function receipts(rows: unknown[], now: number): Receipt[] {
  const newest = new Map<string, Receipt>();
  for (const row of rows) {
    if (!validClosedReceipt(row, now)) continue;
    const { id, sessionId, workspaceId, createdAt, closedAt } = row;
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

function listed(overview: HomeOverview, workspace: string) {
  return workspace !== overview.workspace_path && validAccessWorkspace(workspace) &&
    overview.projects.some((project) => project.path === workspace);
}

/** Only saved, otherwise eligible views missing from both live sources
 * need a lookup. Distinct duplicate tabs share one native ID. */
export function missingClosedTabs(s: Scope, now = Date.now()) {
  const overview = s.overview;
  if (!s.closedMetadataReady || !overview || overview.workspace_path !== s.board.workspacePath ||
      !s.closedTabs.some((tab) => tab.restored)) return;
  const tabs = s.closedTabs.filter((tab) => {
    const saved = tab.restored;
    return validClosedReceipt(saved, now) && tab.id === saved.id && tab.sessionId === saved.sessionId &&
      tab.sessionId !== s.board.activeSessionId && !historyExcluded(s, tab.sessionId) &&
      !s.preferences.openTabs.some((open) => open.id === tab.id) && ownerForView(s, tab) === undefined;
  });
  const sessionIds = [...new Set(tabs.map((tab) => tab.sessionId))];
  if (!sessionIds.length || sessionIds.length > KEEP ||
      !overview.projects.some((p) => p.path !== overview.workspace_path && validAccessWorkspace(p.path))) return;
  return { overview, tabs, sessionIds };
}

type LookupRequest = NonNullable<ReturnType<typeof missingClosedTabs>>;

/** A malformed batch cannot grant or retire a saved view. */
export function parseClosedOwners(ids: readonly string[], rows: unknown) {
  if (!Array.isArray(rows) || rows.length > ids.length) return null;
  const found = new Map<string, Owner>();
  for (const row of rows) {
    if (!row || typeof row !== 'object' || Array.isArray(row) || Object.keys(row).length !== 3 ||
        !Object.hasOwn(row, 'id') || !Object.hasOwn(row, 'created_at') || !Object.hasOwn(row, 'workspace_path') ||
        !ids.includes(row.id) || found.has(row.id) ||
        !Number.isSafeInteger(row.created_at) || row.created_at <= 0 ||
        !validAccessWorkspace(row.workspace_path)) return null;
    found.set(row.id, { workspace: row.workspace_path, createdAt: row.created_at });
  }
  return found;
}

/** The local board lists its entire workspace. For other projects Home can
 * omit older chats, even while those chats are still open in the tab strip. */
export function homeOmitsChats(home: HomeOverview, active = home.workspace_path): boolean {
  if (!home.projects.some(project => project.path !== active && project.session_count > 0)) return false;
  const visible = new Map<string, Set<string>>();
  for (const row of home.sessions) {
    if (row.workspace_path === active || row.parent_id !== null) continue;
    const ids = visible.get(row.workspace_path) ?? new Set<string>();
    ids.add(row.id);
    visible.set(row.workspace_path, ids);
  }
  return home.projects.some(project => project.path !== active &&
    project.session_count > (visible.get(project.path)?.size ?? 0));
}

export interface PendingClosedOwners {
  sessionIds: readonly string[];
  rows: Promise<unknown>;
}

/** Only a complete, consistent lookup can remove a view. A positive reply
 * protects the slot without exposing a title or authorizing navigation. */
export async function missingOpenChats(
  home: HomeOverview, candidates: ReadonlySet<string>, lookup: (ids: string[]) => Promise<unknown>,
  current: () => boolean, pending?: PendingClosedOwners,
) {
  if (!candidates.size || candidates.size > HARD_MAX_OPEN_TABS || !homeOmitsChats(home)) return;
  const ids = [...candidates].filter(id => UUID.test(id) && id !== '00000000-0000-0000-0000-000000000000');
  const remaining = pending ? ids.filter(id => !pending.sessionIds.includes(id)) : ids;
  const missing = new Set<string>();
  function accept(batch: readonly string[], rows: unknown) {
    const owners = parseClosedOwners(batch, rows);
    if (!current() || !owners) return false;
    for (const id of batch) {
      if (!ids.includes(id)) continue;
      const owner = owners.get(id);
      if (!owner) missing.add(id);
      else if (!listed(home, owner.workspace)) return false;
    }
    return true;
  }
  try {
    // Start independent lookups immediately. Wait for the closed batch
    // only if it covers an open view from this same refresh.
    for (let i = 0; i < remaining.length; i += OWNER_BATCH_SIZE) {
      if (!current()) return;
      const batch = remaining.slice(i, i + OWNER_BATCH_SIZE);
      if (!accept(batch, await lookup(batch))) return;
    }
    if (pending && remaining.length < ids.length &&
        (!current() || !accept(pending.sessionIds, await pending.rows))) return;
    return missing;
  } catch {
    // A temporary failure is not evidence that a tab vanished.
    return;
  }
}

/** A changed project listing retires a pending batch. Its old reply can
 * only narrow a fresh check to the same views in still-listed projects.
 * No owner from that reply is used for display or navigation. */
export function retryClosedLookup(
  s: Scope, previous: LookupRequest, rows: unknown, now = Date.now(),
): LookupRequest | undefined {
  const fresh = missingClosedTabs(s, now);
  if (!fresh || fresh.overview.workspace_path !== previous.overview.workspace_path ||
      fresh.overview.projects === previous.overview.projects) return;
  const prior = parseClosedOwners(previous.sessionIds, rows);
  if (!prior) return;
  const tabs = fresh.tabs.filter(tab => {
    const owner = prior.get(tab.sessionId);
    return previous.tabs.includes(tab) && owner && owner.createdAt === tab.restored?.createdAt &&
      listed(previous.overview, owner.workspace) && listed(fresh.overview, owner.workspace);
  });
  if (tabs.length) return { overview: fresh.overview, tabs, sessionIds: [...new Set(tabs.map(tab => tab.sessionId))] };
}

/** Check the response against the original batch and the exact still-closed
 * view objects. Ignore a superseded refresh, even on a round trip back to
 * the same workspace. A malformed reply grants no previously missing row. */
export function resolveClosedLookup(
  s: Scope, request: LookupRequest, rows: unknown, now = Date.now(),
): ClosedLookup | null {
  const fresh = missingClosedTabs(s, now);
  if (!fresh || fresh.overview !== request.overview) return null;
  const found = parseClosedOwners(request.sessionIds, rows);
  if (!found || [...found.values()].some((owner) => !listed(fresh.overview, owner.workspace))) return null;
  const owners = new Map(s.closedLookup?.overview === fresh.overview ? s.closedLookup.owners : []);
  for (const tab of request.tabs) {
    const owner = found.get(tab.sessionId);
    if (owner && fresh.tabs.includes(tab)) owners.set(tab, owner);
  }
  return { overview: fresh.overview, owners };
}

// Opening the picker itself refreshes Home. Carry native owners across
// an unchanged project refresh so the keyboard selection stays put. A
// project activity change requires a fresh check. The host still verifies
// the exact primary, workspace and creation time on every navigation.
export function retainClosedLookup(s: Scope, overview: HomeOverview, now = Date.now()): ClosedLookup | null {
  const previous = s.closedLookup;
  if (!previous || previous.overview !== s.overview || overview.workspace_path !== s.board.workspacePath ||
      previous.overview.workspace_path !== overview.workspace_path) return null;
  const owners = new Map<ClosedTab, Owner>();
  for (const [tab, owner] of previous.owners) {
    // A native response can precede the workspace digest. Retain it to
    // avoid issuing duplicate IPC while verification is still in flight.
    // Only restoredOwner can admit the resulting view for navigation.
    if (!s.closedTabs.includes(tab) || candidateOwner(s, tab, now) !== owner ||
        (s.closedWorkspaceIds.has(owner.workspace) && s.closedWorkspaceIds.get(owner.workspace) !== tab.restored?.workspaceId) ||
        closedOwner({ board: s.board, overview }, tab.sessionId) !== undefined) continue;
    const prior = previous.overview.projects.find((p) => p.path === owner.workspace);
    const current = overview.projects.find((p) => p.path === owner.workspace);
    if (prior && current && Number.isSafeInteger(prior.updated_at) && Number.isSafeInteger(prior.session_count) &&
        prior.session_count === current.session_count && prior.updated_at === current.updated_at) owners.set(tab, owner);
  }
  return owners.size ? { overview, owners } : null;
}

function ownerForView(s: Scope, tab: ClosedTab) {
  const primary = closedOwner(s, tab.sessionId);
  if (primary !== undefined) return primary;
  const lookup = s.closedLookup;
  if (!tab.restored || !lookup || lookup.overview !== s.overview ||
      s.board.workspacePath !== lookup.overview.workspace_path || s.board.activeSessionId === tab.sessionId) return;
  const owner = lookup.owners.get(tab);
  if (owner && listed(lookup.overview, owner.workspace)) return owner;
}

export function closedWorkspacePaths(s: Scope) {
  const paths = new Set<string>();
  if (s.board.workspacePath) paths.add(s.board.workspacePath);
  for (const tab of s.closedTabs) {
    const owner = tab.owner ?? ownerForView(s, tab);
    if (owner) paths.add(owner.workspace);
  }
  // Warm the small open set so a close immediately followed by quit can
  // write synchronously without a second digest round trip.
  for (const tab of [...s.preferences.openTabs, ...(s.preferences.snoozedTabs ?? [])]) {
    const owner = closedOwner(s, tab.sessionId);
    if (owner) paths.add(owner.workspace);
  }
  return paths;
}

/** Keep unavailable live views on the undo stack, but do not offer or
 * reopen them. At activation a newer saved exclusion also takes priority. */
export function historyExcluded(s: Scope, id: string, latest?: Scope['sessionUi'] | null) {
  return s.sessionUi.hidden.includes(id) || s.sessionUi.archived.includes(id) ||
    s.emptySessionIds.includes(id) || !!s.pendingDelete?.hiddenIds.includes(id) ||
    !!latest?.hidden.includes(id) || !!latest?.archived.includes(id);
}

function candidateOwner(s: Scope, tab: ClosedTab, now: number): Owner | undefined {
  const saved = tab.restored;
  if (!s.closedMetadataReady || !validClosedReceipt(saved, now) || saved.id !== tab.id || saved.sessionId !== tab.sessionId ||
      historyExcluded(s, tab.sessionId) || s.preferences.openTabs.some((open) => open.id === tab.id)) return;
  const owner = ownerForView(s, tab);
  if (owner && saved.createdAt === owner.createdAt) return owner;
}

export function checkingClosedTabs(s: Scope, now = Date.now()) {
  return s.closedTabs.some((tab) => {
    const owner = candidateOwner(s, tab, now);
    return owner && !s.closedWorkspaceIds.has(owner.workspace);
  });
}

export function restoredOwner(s: Scope, tab: ClosedTab, now = Date.now()): Owner | undefined {
  const owner = candidateOwner(s, tab, now);
  if (owner && tab.restored && s.closedWorkspaceIds.get(owner.workspace) === tab.restored.workspaceId) return owner;
}

export function availableClosedTabs(s: Scope, now = Date.now()) {
  return s.closedTabs.filter((tab) => !s.preferences.snoozedTabs?.some((away) => away.id === tab.id) &&
    (tab.restored ? restoredOwner(s, tab, now) : !historyExcluded(s, tab.sessionId)));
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
    if (s.preferences.snoozedTabs?.some((away) => away.id === tab.id)) return false;
    if (!saved || !s.closedMetadataReady) return true;
    if (!fresh(saved.closedAt, now) || s.sessionUi.hidden.includes(tab.sessionId) ||
        s.sessionUi.archived.includes(tab.sessionId) || s.emptySessionIds.includes(tab.sessionId) ||
        s.preferences.openTabs.some((open) => open.id === tab.id)) return false;
    const owner = ownerForView(s, tab);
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
    if (tab.worker || !tab.owner || historyExcluded(s, tab.sessionId) ||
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
