import { expect, it } from 'vitest';
import { sidebarActivity, sidebarUnreadMarks } from '../lib/tabActivity';
import { NOW, SESSION_ID_2, session } from './fixtures';

const first = session();
const second = session({ id: SESSION_ID_2 });
const workspace = '/work/demo';
const other = '/work/other';
const firstTab = { sessionId: first.id, active: false, unread: true, busy: false };
const secondTab = { ...firstTab, sessionId: second.id, failed: true };
const failure = { workspace, sessionId: second.id, createdAt: second.created_at };
const scope = {
  board: { workspacePath: workspace, sessions: [first, second], activeSession: null },
  preferences: {
    interfaceLayout: 'side', snoozedTabs: [],
    openTabs: [{ id: 'a', sessionId: first.id }, { id: 'b', sessionId: second.id }, { id: 'c', sessionId: second.id }],
  },
  sessionUi: { muted: [], archived: [], hidden: [], unread: [first.id, second.id] },
  tabFailures: [failure], backgroundTabs: [], pendingDelete: null, overview: null,
};

it('prioritizes an exact failure once and excludes each copy of selected or displayed chats', () => {
  const marks = sidebarUnreadMarks(scope);
  expect(marks.size).toBe(2);
  const tabs = [firstTab, secondTab, { ...secondTab }];
  expect(sidebarActivity(marks, tabs, null)).toBe('failed');
  expect(sidebarActivity(marks, tabs, second.id)).toBe('unread');
  const selected = [firstTab, secondTab, { ...secondTab, active: true }];
  expect(sidebarActivity(marks, selected, first.id)).toBeUndefined();
  for (const flags of [{ busy: true }, { stopping: true }, { waiting: 'approval' as const }, { unread: false }]) {
    expect(sidebarActivity(marks, [firstTab, { ...secondTab, ...flags }], first.id)).toBeUndefined();
  }
});

it('rejects unseen, deleted, reparented or conflicting owners and does not reattribute an old failure', () => {
  for (const sessions of [
    [first], [first, { ...second, parent_id: first.id }],
    [first, second, { ...second, created_at: NOW + 1 }],
  ]) {
    expect(sidebarUnreadMarks({ ...scope, board: { ...scope.board, sessions } }).has(second.id)).toBe(false);
  }
  expect(sidebarUnreadMarks({ ...scope, pendingDelete: { hiddenIds: [second.id] } }).has(second.id)).toBe(false);
  expect(sidebarUnreadMarks({ ...scope, preferences: { ...scope.preferences, openTabs: [] } }).size).toBe(0);
  for (const stamp of [{ ...failure, workspace: other }, { ...failure, createdAt: NOW + 1 }]) {
    const marks = sidebarUnreadMarks({ ...scope, tabFailures: [stamp] });
    expect(sidebarActivity(marks, [secondTab], null)).toBe('unread');
  }
});

it('only admits a foreign unread chat in a listed project with a consistent, current owner', () => {
  const foreign = { ...second, workspace_path: other };
  const project = { path: other, name: 'Other', session_count: 1, updated_at: NOW };
  const latest = {
    ...scope, board: { ...scope.board, sessions: [first] },
    overview: { workspace_path: workspace, projects: [project], sessions: [foreign] },
    tabFailures: [{ ...failure, workspace: other }],
  };
  expect(sidebarUnreadMarks(latest).get(second.id)).toBe('failed');
  expect(sidebarUnreadMarks({ ...latest, board: scope.board }).has(second.id)).toBe(false);
  for (const change of [{ projects: [] }, { workspace_path: '/work/stale' }]) {
    expect(sidebarUnreadMarks({ ...latest, overview: { ...latest.overview, ...change } }).has(second.id)).toBe(false);
  }
  const background = { ...foreign, tabId: 'b' };
  expect(sidebarUnreadMarks({
    ...latest, overview: { ...latest.overview, sessions: [] }, backgroundTabs: [background],
  }).get(second.id)).toBe('failed');
  expect(sidebarUnreadMarks({
    ...latest, backgroundTabs: [{ ...background, created_at: NOW + 1 }],
  }).has(second.id)).toBe(false);
});
