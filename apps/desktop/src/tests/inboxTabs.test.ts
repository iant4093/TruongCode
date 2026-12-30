import { describe, expect, it } from 'vitest';
import { inboxTabRows, sameInboxTabs } from '../lib/inboxTabs';
import { session, SESSION_ID_2 } from './fixtures';

const local = session({ title: 'Editor' });
const remote = { ...session({ title: 'Tracker', id: SESSION_ID_2 }), workspace_path: '/work/remote' };
const other = { path: remote.workspace_path, name: 'remote', session_count: 1, updated_at: remote.updated_at };
const first = { id: 'first', sessionId: local.id };
const second = { id: 'second', sessionId: remote.id };
const third = { id: 'third', sessionId: local.id };
const saved = { hidden: [], archived: [] };
type Scope = Parameters<typeof inboxTabRows>[0];
const scope: Scope = {
  board: { workspacePath: '/work/demo', sessions: [local], activeSession: local },
  overview: { workspace_path: '/work/demo', sessions: [remote], projects: [other] },
  preferences: { openTabs: [first, second, third], activeTabId: third.id, snoozedTabs: [], interfaceLayout: 'inbox' },
  backgroundTabs: [], projectNames: new Map([['/work/demo', 'Night shift']]), pendingDelete: null, sessionUi: saved,
};

describe('Inbox exact tab positions', () => {
  it('uses the saved view order, current view identity and project names, independent of the recent list', () => {
    const rows = inboxTabRows(scope, saved, true);
    expect(rows.map(row => row.label)).toEqual([
      'View 1 of 2 · Editor — Night shift', 'Tracker — remote', 'Current · View 2 of 2 · Editor — Night shift',
    ]);
    expect(rows.map(row => row.shortcut)).toEqual(['⌘1', '⌘2', '⌘3']);
    expect(rows.map(row => row.destination?.id)).toEqual(['first', 'second', 'third']);
    expect(rows[1]?.destination).toEqual({ ...second, workspace: other.path, createdAt: remote.created_at });
    expect(rows.map(row => row.current)).toEqual([false, false, true]);
  });

  it('keeps real keyboard slots, with no names or shortcuts for invisible owners or digits past nine', () => {
    const openTabs = [...scope.preferences.openTabs, ...Array.from({ length: 7 }, (_, i) => ({
      id: 'copy-' + i, sessionId: local.id,
    }))];
    const data = { ...scope, preferences: { ...scope.preferences, openTabs } };
    const rows = inboxTabRows(data, { ...saved, hidden: [remote.id] }, false);
    expect(rows[1]).toEqual({ label: 'Tab 2 unavailable', current: false });
    expect(rows.map(row => row.shortcut)).toEqual([
      'Ctrl+1', undefined, 'Ctrl+3', 'Ctrl+4', 'Ctrl+5', 'Ctrl+6', 'Ctrl+7', 'Ctrl+8', 'Ctrl+9', undefined,
    ]);
    expect(rows[9]?.label).toBe('View 9 of 9 · Editor — Night shift');
    expect(rows[9]?.destination?.id).toBe('copy-6');
  });

  it('withholds stale, worker, hidden, unowned, conflicting and pending identities before exposing a title', () => {
    const overview = scope.overview!;
    for (const patch of [
      { overview: null }, { overview: { ...overview, projects: [] } },
      { overview: { ...overview, workspace_path: '/work/other' } },
      { overview: { ...overview, sessions: [remote, remote] } },
      { overview: { ...overview, sessions: [{ ...remote, parent_id: local.id }] } },
      { overview: { ...overview, sessions: [{ ...remote, created_at: 0 }] } },
      { board: { ...scope.board, sessions: [local, remote] } },
      { pendingDelete: { hiddenIds: [remote.id] } },
      { sessionUi: { ...saved, archived: [remote.id] } }, { sessionUi: { ...saved, hidden: [remote.id] } },
      { backgroundTabs: [{ ...remote, tabId: second.id, created_at: 1 }] },
    ]) {
      expect(inboxTabRows({ ...scope, ...patch }, saved, false)[1]).toEqual({
        label: 'Tab 2 unavailable', current: false,
      });
    }
    expect(inboxTabRows(scope, null, false).every(row => !row.destination)).toBe(true);
    expect(inboxTabRows(scope, saved, false, [remote.id])[1]?.destination).toBeUndefined();
    expect(inboxTabRows(scope, { ...saved, archived: [local.id] }, false)[2]?.current).toBe(false);
    const background = { ...scope, overview: { ...overview, sessions: [] },
      backgroundTabs: [{ ...remote, tabId: second.id }] };
    expect(inboxTabRows(background, saved, false)[1]?.label).toBe('Tracker — remote');
  });

  it('invalidates the menu on reordered views, replaced owners with the same title, and disappeared chats', () => {
    const rows = inboxTabRows(scope, saved, true);
    expect(sameInboxTabs(rows, inboxTabRows(scope, saved, true))).toBe(true);
    for (const patch of [
      { preferences: { ...scope.preferences, activeTabId: first.id } },
      { preferences: { ...scope.preferences, openTabs: [third, second, first] } },
      { preferences: { ...scope.preferences, openTabs: [first, third] } },
      { overview: { ...scope.overview!, sessions: [{ ...remote, created_at: remote.created_at + 1 }] } },
      { overview: null }, { projectNames: new Map() },
    ]) expect(sameInboxTabs(rows, inboxTabRows({ ...scope, ...patch }, saved, true))).toBe(false);
  });
});
