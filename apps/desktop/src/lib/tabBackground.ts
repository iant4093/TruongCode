import type { HomeSession } from '../contract';
import { canonicalTabId, closedOwner, parseClosedOwners } from './closedTabHistory';
import { HARD_MAX_OPEN_TABS, makeTabId, type OpenTab } from './tabs';

type Gesture = Pick<MouseEvent, 'button' | 'altKey' | 'shiftKey' | 'ctrlKey' | 'metaKey'>;
export function backgroundGesture(event: Gesture, mac: boolean) {
  if (event.button === 1) return true;
  return event.button === 0 && !event.altKey && !event.shiftKey &&
    (mac ? event.metaKey && !event.ctrlKey : event.ctrlKey && !event.metaKey);
}

/** Search can find older chats beyond Home's recent list. Keep just the
 * preview and original identity while that view waits for its first open.
 * A result may contain transcript snippets. Never spread it here. */
export type BackgroundTab = Pick<HomeSession, 'id' | 'title' | 'parent_id' | 'workspace_path' | 'created_at'> &
  { tabId: string };

type Scope = Parameters<typeof closedOwner>[0] & {
  sessionUi: { archived: readonly string[]; hidden: readonly string[] };
  pendingDelete: { hiddenIds: readonly string[] } | null;
  preferences: {
    openTabs: readonly OpenTab[];
    snoozedTabs: readonly OpenTab[];
    interfaceLayout: string;
  };
};

export function backgroundOwner(s: Scope, row: Omit<BackgroundTab, 'tabId'>) {
  const { id, workspace_path: workspace, created_at: createdAt } = row;
  if (row.parent_id !== null || !canonicalTabId('tab:' + id, id) || !Number.isSafeInteger(createdAt) ||
      createdAt <= 0 || !workspace || s.pendingDelete?.hiddenIds.includes(id) ||
      s.sessionUi.archived.includes(id) || s.sessionUi.hidden.includes(id)) return;
  const current = closedOwner(s, id);
  // A missing local chat is stale. Other projects may have fallen outside
  // Home's 200 recent rows, but the project itself must still be known.
  if (current === null || (current ? current.workspace !== workspace || current.createdAt !== createdAt :
      workspace === s.board.workspacePath || !s.overview?.projects.some((project) => project.path === workspace))) return;
  return { workspace, createdAt };
}

export const unavailableBackground = 'Could not verify this chat. Refresh and try again.';

export function backgroundPlan(s: Scope, row: HomeSession): BackgroundTab | string {
  const { openTabs, interfaceLayout, snoozedTabs } = s.preferences;
  if (interfaceLayout === 'inbox') return 'Choose Side or Top tabs to open chats in the background.';
  if (!backgroundOwner(s, row)) return unavailableBackground;
  if (openTabs.some((tab) => tab.sessionId === row.id)) return 'This chat is already open in a tab.';
  if (openTabs.length >= HARD_MAX_OPEN_TABS) return 'Close a tab before opening another.';
  // Leave a snoozed view's explicit return time intact.
  const tabId = makeTabId(row.id, [...openTabs, ...snoozedTabs]);
  if (!canonicalTabId(tabId, row.id)) return unavailableBackground;
  const { id, title, workspace_path, created_at, parent_id } = row;
  return { id, title, workspace_path, created_at, parent_id, tabId };
}

export async function verifyBackground(
  row: BackgroundTab, lookup: (ids: string[]) => Promise<unknown>,
): Promise<boolean> {
  try {
    const ids = [row.id];
    const current = parseClosedOwners(ids, await lookup(ids))?.get(row.id);
    return current?.workspace === row.workspace_path && current.createdAt === row.created_at;
  } catch {
    return false;
  }
}
