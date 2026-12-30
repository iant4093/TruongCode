import { formatChord, TAB_DIGITS } from './keymap';
import type { ProjectNames } from './projectNames';
import { backgroundOwner, type BackgroundTab } from './tabBackground';
import { sameDestination, type TabDestination, type TabPick } from './tabNavigation';
import { workspaceBasename } from './view';
import { validAccessWorkspace } from './workspaceAccess';

type Scope = Parameters<typeof backgroundOwner>[0] & {
  preferences: { activeTabId: string | null };
  pendingSessionId?: string | null;
  backgroundTabs: readonly BackgroundTab[];
  projectNames: ProjectNames;
};

export interface InboxTabRow {
  label: string;
  current: boolean;
  destination?: TabDestination;
  shortcut?: string;
}

// Use the same evidence for names, shortcuts, palette commands and close
// fallback. A pending local switch already owns its optimistic tab ID.
function inboxSlots(s: Scope, stored: Scope['sessionUi'] | null, excluded: readonly string[]) {
  const { openTabs, activeTabId } = s.preferences;
  const { board, overview } = s;
  return openTabs.map(({ id, sessionId }, index) => {
    if (!stored || excluded.includes(sessionId) || stored.hidden.includes(sessionId) || stored.archived.includes(sessionId) ||
        openTabs.some((tab, i) => i !== index && tab.id === id)) return;

    const local = board.sessions.filter(row => row.id === sessionId);
    const recent = overview?.sessions.filter(row => row.id === sessionId) ?? [];
    const background = s.backgroundTabs.find(row => row.tabId === id && row.id === sessionId);
    if (local.length > 1 || recent.length > 1 || (background && !backgroundOwner(s, background))) return;
    const primary = board.activeSession?.id === sessionId ? board.activeSession : local[0];
    const row = primary ? { ...primary, workspace_path: board.workspacePath } : recent[0] ?? background;
    const owner = row && backgroundOwner(s, row);
    if (!row || !owner || !validAccessWorkspace(owner.workspace) ||
        (!primary && overview?.workspace_path !== board.workspacePath) ||
        (id === activeTabId && board.activeSession?.id !== sessionId && s.pendingSessionId !== sessionId)) return;

    return { destination: { id, sessionId, ...owner }, title: row.title };
  });
}

/** A digit is a native position, while cycling skips holes. Translate digits
 * into the same eligible order used for queued keyboard moves. An unavailable
 * active slot only anchors the direction of the next step. */
export function inboxNavigation(s: Scope, stored: Scope['sessionUi'] | null, excluded: readonly string[] = []) {
  const slots = inboxSlots(s, stored, excluded);
  const targets = new Map<string, TabDestination>();
  const order = s.preferences.openTabs.filter((tab, index) => {
    const target = slots[index]?.destination;
    if (target) targets.set(tab.id, target);
    return !!target || tab.id === s.preferences.activeTabId;
  });
  return {
    order,
    resolve: (id: string) => targets.get(id),
    pick(input: TabPick): TabPick | undefined {
      if ('step' in input) return order.length > 1 || !s.preferences.activeTabId ? input : undefined;
      const target = slots[input.index]?.destination;
      return target ? { index: order.findIndex(tab => tab.id === target.id) } : undefined;
    },
  };
}

/** Inbox groups are not tab positions. Keep one slot per exact view, including
 * unavailable slots, without using a saved tab ID or stale title for display. */
export function inboxTabRows(
  s: Scope, stored: Scope['sessionUi'] | null, mac: boolean, excluded: readonly string[] = [],
): InboxTabRow[] {
  const { openTabs, activeTabId } = s.preferences;
  return inboxSlots(s, stored, excluded).map((slot, index) => {
    if (!slot) return { label: 'Tab ' + (index + 1) + ' unavailable', current: false };
    const { id, sessionId, workspace } = slot.destination;
    const n = openTabs.slice(0, index + 1).filter(tab => tab.sessionId === sessionId).length;
    const count = openTabs.filter(tab => tab.sessionId === sessionId).length;
    const view = count > 1 ? 'View ' + n + ' of ' + count + ' · ' : '';
    const project = s.projectNames.get(workspace) ?? workspaceBasename(workspace);
    const title = typeof slot.title === 'string' && slot.title.trim() || 'New thread';
    const current = id === activeTabId;
    const digit = TAB_DIGITS[index];
    return {
      label: (current ? 'Current · ' : '') + view + title + ' — ' + project,
      current,
      destination: slot.destination,
      shortcut: digit ? formatChord('Mod+' + digit, mac) : undefined,
    };
  });
}

export function sameInboxTabs(before: readonly InboxTabRow[], next: readonly InboxTabRow[]) {
  return before.length === next.length && before.every((row, i) => {
    const other = next[i]!;
    return row.current === other.current && row.label === other.label &&
      (row.destination ? sameDestination(row.destination, other.destination) : !other.destination);
  });
}
