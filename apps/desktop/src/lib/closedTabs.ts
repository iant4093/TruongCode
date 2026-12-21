import type { KeyboardEvent } from 'react';
import type { HomeSession } from '../contract';
import { homeSessionProject, homeSessionTitle, sortHomeSessions } from './home';
import { MAX_CLOSED_TABS, type OpenTab } from './tabs';
import type { ClosedTab } from './closedTabHistory';

export interface ClosedSearch {
  open: readonly OpenTab[];
  snoozed?: readonly OpenTab[];
  closed: readonly ClosedTab[];
  checking?: boolean;
  /** Verified, currently listed workspaces for rows outside Home. Never use
   * an orphaned tab ID as display text or invent a session title. */
  resolved?: ReadonlyMap<ClosedTab, string>;
  /** Includes pending deletes, hidden, archived, worker and empty chats. */
  excluded: ReadonlySet<string>;
  activeSessionId: string | null;
  blocked?: string;
  switchBlocked?: string;
}

export interface ClosedHit {
  /** Keep the exact record, not an index into the mutable history stack. */
  tab?: ClosedTab;
  sessionId: string;
  workspace?: string;
  project: string;
  title: string;
  position?: number;
  disabledReason?: string;
}

/** Resolve labels only against live metadata. Same-launch tabs outside
 * the Home index can still be retried by identity. Restored tabs require
 * a verified owner before they can enter the picker. */
export function closedSearchRows(
  sessions: readonly HomeSession[],
  query: string,
  scope: ClosedSearch,
): ClosedHit[] {
  const needle = query.trim().normalize().toLowerCase();
  const excluded = new Set(scope.excluded);
  const visible = new Map<string, HomeSession>();
  for (const row of sessions) {
    if (row.parent_id || !row.workspace_path || (visible.has(row.id) &&
        visible.get(row.id)?.workspace_path !== row.workspace_path)) excluded.add(row.id);
    else visible.set(row.id, row);
  }
  const rows: ClosedHit[] = [];
  const occupied = [...scope.open, ...(scope.snoozed ?? [])];
  const seen = new Set(occupied.map((tab) => tab.id));
  const listed = new Set(occupied.map((tab) => tab.sessionId));
  function add(sessionId: string, tab?: ClosedTab, position?: number) {
    if (excluded.has(sessionId) || rows.length >= MAX_CLOSED_TABS) return;
    const session = visible.get(sessionId);
    const workspace = session?.workspace_path ?? (tab ? scope.resolved?.get(tab) : undefined);
    const title = session ? homeSessionTitle(session) : 'Closed tab';
    const project = workspace ? homeSessionProject({ workspace_path: workspace }) : '';
    if (needle && ![title, project].some((text) => text.normalize().toLowerCase().includes(needle))) return;
    rows.push({
      sessionId, tab, title, project, position, workspace,
      disabledReason: scope.blocked ?? (scope.activeSessionId !== sessionId ? scope.switchBlocked : undefined),
    });
  }
  // Tab IDs may be reused after ordinary navigation. Show the newest
  // occurrence once, but retain distinct duplicate tabs of the same chat.
  const closed = scope.closed.slice(-MAX_CLOSED_TABS).reverse();
  let position = 0;
  for (const tab of closed) {
    if (seen.has(tab.id) || tab.worker || excluded.has(tab.sessionId) ||
        (tab.restored && !visible.has(tab.sessionId) && !scope.resolved?.has(tab))) continue;
    seen.add(tab.id);
    listed.add(tab.sessionId);
    add(tab.sessionId, tab, ++position);
  }
  if (rows.length < MAX_CLOSED_TABS) {
    for (const session of sortHomeSessions([...visible.values()])) {
      if (!listed.has(session.id)) add(session.id);
      if (rows.length === MAX_CLOSED_TABS) break;
    }
  }
  return rows;
}

/** Re-resolve selection after a refresh or a route change. */
export function sameClosedHit(previous: ClosedHit, next: ClosedHit): boolean {
  return next.tab === previous.tab && next.sessionId === previous.sessionId &&
    next.workspace === previous.workspace && !next.disabledReason;
}

export type ShowClosedSearch = (anchor?: HTMLElement) => void;

/** Secondary click, keyboard Context Menu and Shift+F10 on each New tab
 * control open the same picker. Keep native primary click and focus intact. */
export function closedSearchTrigger(open?: ShowClosedSearch) {
  if (!open) return {};
  const show = (event: { currentTarget: HTMLElement; preventDefault(): void; stopPropagation(): void }) => {
    event.preventDefault();
    event.stopPropagation();
    open(event.currentTarget);
  };
  return {
    'aria-description': 'Right-click or press Shift+F10 to search recently closed tabs',
    onContextMenu: show,
    onKeyDown: (event: KeyboardEvent<HTMLButtonElement>) => {
      if (!event.repeat && !event.nativeEvent.isComposing && !event.ctrlKey && !event.metaKey && !event.altKey &&
          (event.key === 'ContextMenu' || (event.key === 'F10' && event.shiftKey))) show(event);
    },
  };
}
