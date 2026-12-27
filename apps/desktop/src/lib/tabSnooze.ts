import {
  canonicalTabId, closedOwner, closedWorkspaceId, parseClosedOwners, validClosedReceipt,
  type ClosedOwner, type ClosedReceipt,
} from './closedTabHistory';
import { HARD_MAX_OPEN_TABS, type OpenTab } from './tabs';

/** The owner lookup accepts at most ten distinct primary chat IDs. */
export const MAX_SNOOZED = 10;
export const SNOOZE_OPTIONS = [
  [30, '30 minutes'], [60, '1 hour'], [180, '3 hours'], ['tomorrow', 'Tomorrow at 9 AM'],
] as const;
export type SnoozeFor = (typeof SNOOZE_OPTIONS)[number][0];
export interface SnoozedTab extends ClosedReceipt {
  wakeAt: number;
  index: number;
}

/** Kept only while this window observes the original turn. Restarting or
 * losing its owner leaves the ordinary saved one-hour return in effect. */
export interface ReplySnooze {
  tab: SnoozedTab;
  workspace: string;
  state: 'running' | 'input' | 'ready';
}

export function snoozeUntil(duration: SnoozeFor, now: number) {
  if (duration !== 'tomorrow') return now + duration * 60_000;
  // Local calendar arithmetic keeps 9 AM across daylight saving changes.
  const tomorrow = new Date(now);
  tomorrow.setDate(tomorrow.getDate() + 1);
  return tomorrow.setHours(9, 0, 0, 0);
}

function validSnooze(value: unknown, now: number): value is SnoozedTab {
  if (!validClosedReceipt(value, now)) return false;
  const { index, wakeAt, closedAt } = value as SnoozedTab;
  return Number.isInteger(index) && index >= 0 && index < HARD_MAX_OPEN_TABS &&
    Number.isSafeInteger(wakeAt) && wakeAt > closedAt && wakeAt <= closedAt + 36 * 3_600_000;
}

/** Persist only the exact canonical view, time and provenance. In particular
 * never spread untrusted input, titles, content or paths back into settings. */
export function parseSnoozes(value: unknown, open: readonly OpenTab[], now = Date.now()): SnoozedTab[] {
  if (!Array.isArray(value) || value.length > MAX_SNOOZED) return [];
  const seen = new Set(open.map((tab) => tab.id));
  const result: SnoozedTab[] = [];
  for (const row of value) {
    if (!validSnooze(row, now) || seen.has(row.id)) continue;
    const { id, sessionId, workspaceId, createdAt, closedAt, wakeAt, index } = row;
    seen.add(id);
    result.push({ id, sessionId, workspaceId, createdAt, closedAt, wakeAt, index });
  }
  return result.sort((a, b) => a.wakeAt - b.wakeAt);
}

type Scope = Parameters<typeof closedOwner>[0] & {
  closedWorkspaceIds?: ReadonlyMap<string, string | null>;
  sessionUi: { hidden: readonly string[]; archived: readonly string[] };
  emptySessionIds: readonly string[];
  pendingDelete: { hiddenIds: readonly string[] } | null;
  preferences: {
    activeTabId: string | null;
    openTabs: OpenTab[];
    snoozedTabs: SnoozedTab[];
  };
};

function excluded(s: Scope, id: string) {
  return s.sessionUi.archived.includes(id) || s.sessionUi.hidden.includes(id) ||
    s.emptySessionIds.includes(id) || !!s.pendingDelete?.hiddenIds.includes(id);
}

export interface SnoozeTarget {
  tab: OpenTab;
  active: boolean;
  next: OpenTab | null;
  owner: ClosedOwner;
}

/** An explicit active close may select a neighbor in this workspace only.
 * Never make a cross-project open the side effect of putting a tab away. */
export function snoozeTarget(s: Scope, tab: OpenTab): SnoozeTarget | null {
  const { openTabs, activeTabId } = s.preferences;
  const index = openTabs.indexOf(tab);
  if (index < 0 || !canonicalTabId(tab.id, tab.sessionId) || excluded(s, tab.sessionId)) return null;
  const owner = closedOwner(s, tab.sessionId);
  if (!owner) return null;
  const active = activeTabId === tab.id;
  let next: OpenTab | null = null;
  if (active && openTabs.length > 1) {
    next = [...openTabs.slice(index + 1), ...openTabs.slice(0, index).reverse()].find((other) =>
      !excluded(s, other.sessionId) && s.board.sessions.some((row) => row.id === other.sessionId) &&
      closedOwner(s, other.sessionId)?.workspace === s.board.workspacePath) ?? null;
    if (!next) return null;
  }
  return { tab, owner, active, next };
}

export function sameSnoozeTarget(s: Scope, target: SnoozeTarget) {
  const current = snoozeTarget(s, target.tab);
  return current && current.active === target.active && current.next === target.next &&
    current.owner.workspace === target.owner.workspace && current.owner.createdAt === target.owner.createdAt;
}

interface VerifiedOwner extends ClosedOwner {
  workspaceId: string;
}

/** Always verify against the live primary owner, including on this launch.
 * A failed IPC or digest is retryable. An authoritative missing row is not. */
export async function verifySnoozeOwners(
  tabs: readonly OpenTab[], lookup: (ids: string[]) => Promise<unknown>,
): Promise<Map<string, VerifiedOwner> | null> {
  if (!tabs.length || tabs.length > MAX_SNOOZED ||
      tabs.some((tab) => !canonicalTabId(tab.id, tab.sessionId))) return null;
  const ids = [...new Set(tabs.map((tab) => tab.sessionId))];
  const hashes = new Map<string, Promise<string | null>>();
  try {
    const rows = parseClosedOwners(ids, await lookup(ids));
    if (!rows) return null;
    const verified = new Map<string, VerifiedOwner>();
    for (const [id, owner] of rows) {
      const hash = hashes.get(owner.workspace) ?? closedWorkspaceId(owner.workspace);
      hashes.set(owner.workspace, hash);
      const workspaceId = await hash;
      if (!workspaceId) return null;
      verified.set(id, { ...owner, workspaceId });
    }
    return verified;
  } catch {
    return null;
  }
}

export function retainSnooze(s: Scope, tab: SnoozedTab, now: number): boolean {
  if (!validSnooze(tab, now) || excluded(s, tab.sessionId) ||
      s.preferences.openTabs.some((open) => open.id === tab.id)) return false;
  const owner = closedOwner(s, tab.sessionId);
  const workspaceId = owner && s.closedWorkspaceIds?.get(owner.workspace);
  return owner !== null && (!owner || owner.createdAt === tab.createdAt) &&
    (!workspaceId || workspaceId === tab.workspaceId);
}

export function watchReplies(
  s: Scope, previous: readonly ReplySnooze[], running: readonly string[],
  waiting: ReadonlySet<string>, now: number,
): readonly ReplySnooze[] {
  const next: ReplySnooze[] = [];
  for (const watch of previous) {
    const { tab, workspace, state } = watch;
    if (!s.preferences.snoozedTabs.includes(tab) || !retainSnooze(s, tab, now) ||
        workspace !== s.board.workspacePath || closedOwner(s, tab.sessionId)?.workspace !== workspace) continue;
    // An idle snapshot alone cannot prove which turn finished. Only a live
    // terminal event or a verified request for input shortens a snooze.
    const active = running.includes(tab.sessionId);
    if (state === 'running' && !active) continue;
    const status = state === 'ready' ? state : active && waiting.has(tab.sessionId)
      ? 'input' : state === 'input' ? 'ready' : state;
    next.push(status === state ? watch : { ...watch, state: status });
  }
  return next.length === previous.length && next.every((item, index) => item === previous[index]) ? previous : next;
}

export function finishReply(
  previous: readonly ReplySnooze[], sessionId: string, workspace: string,
): readonly ReplySnooze[] {
  const matches = (row: ReplySnooze) => row.state !== 'ready' && row.tab.sessionId === sessionId &&
    row.workspace === workspace;
  return previous.some(matches) ? previous.map(row => matches(row) ? { ...row, state: 'ready' } : row) : previous;
}

/** Timed returns append without activating or running the LRU policy.
 * Undo restores the original slot. A full strip defers, never evicts. */
export function reconcileSnoozes(
  s: Scope, owners: ReadonlyMap<string, VerifiedOwner>, now: number, chosen?: SnoozedTab,
  ready?: ReadonlySet<SnoozedTab>, onlyReady = false,
) {
  const { openTabs, snoozedTabs } = s.preferences;
  const open = openTabs.slice();
  const waiting: SnoozedTab[] = [];
  for (const tab of snoozedTabs) {
    if ((chosen && chosen !== tab) || (onlyReady && !ready?.has(tab))) { waiting.push(tab); continue; }
    if (!retainSnooze(s, tab, now)) continue;
    const owner = owners.get(tab.sessionId);
    if (!owner || owner.createdAt !== tab.createdAt || owner.workspaceId !== tab.workspaceId) continue;
    const live = closedOwner(s, tab.sessionId);
    if (live && live.workspace !== owner.workspace) continue;
    const listed = owner.workspace === s.board.workspacePath ? !!live :
      s.overview?.workspace_path === s.board.workspacePath &&
      s.overview.projects.some((project) => project.path === owner.workspace);
    if (!listed || (!chosen && tab.wakeAt > now && !ready?.has(tab)) || open.length >= HARD_MAX_OPEN_TABS) {
      waiting.push(tab);
      continue;
    }
    const at = chosen ? Math.min(tab.index, open.length) : open.length;
    open.splice(at, 0, { id: tab.id, sessionId: tab.sessionId, lastUsedAt: now });
  }
  return {
    openTabs: open.length === openTabs.length ? openTabs : open,
    snoozedTabs: waiting.length === snoozedTabs.length ? snoozedTabs : waiting,
  };
}
