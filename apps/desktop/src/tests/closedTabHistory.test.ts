// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest';
import {
  CLOSED_TABS_KEY, CLOSED_TAB_AGE, availableClosedTabs, checkingClosedTabs, closedOwner, closedWorkspaceId, closedWorkspacePaths,
  homeOmitsChats, loadClosedTabs, matchesRestoredSnapshot, missingClosedTabs, missingOpenChats, resolveClosedLookup, restoredOwner,
  retainClosedLookup, retainedClosedTabs, retryClosedLookup, saveClosedTabs, type ClosedTab,
} from '../lib/closedTabHistory';
import { closedSearchRows } from '../lib/closedTabs';
import { MESSAGE_ID, NOW, SESSION_ID, SESSION_ID_2, session, snapshot, userMessage } from './fixtures';

const chat = session({ created_at: NOW - CLOSED_TAB_AGE - 1000 });
const workspace = 'C:/Users/Private Folder/project';
const owner = { workspace, createdAt: chat.created_at };
const id = 'tab:' + chat.id;
const receipt = { id, sessionId: chat.id, workspaceId: 'c'.repeat(64), createdAt: chat.created_at, closedAt: NOW };
const restored = { id, sessionId: chat.id, restored: receipt };
const live = { id, sessionId: chat.id, closedAt: NOW, owner };
const scope = (closedTabs: ClosedTab[] = [restored]) => ({
  closedTabs, closedMetadataReady: true, closedWorkspaceIds: new Map([[workspace, receipt.workspaceId]]),
  board: { workspacePath: workspace, sessions: [chat], activeSession: null },
  overview: null,
  sessionUi: { hidden: [], archived: [] },
  emptySessionIds: [], pendingDelete: null, preferences: { openTabs: [] },
});
const store = (value: unknown) => localStorage.setItem(CLOSED_TABS_KEY, JSON.stringify(value));
const read = () => localStorage.getItem(CLOSED_TABS_KEY);

afterEach(() => {
  vi.restoreAllMocks();
  localStorage.clear();
});

it('persists only a canonical tab ID, opaque chat/workspace IDs and timestamps', async () => {
  const workspaceId = await closedWorkspaceId(workspace);
  expect(workspaceId).toMatch(/^[a-f0-9]{64}$/);
  expect(await closedWorkspaceId(workspace)).toBe(workspaceId);
  expect(await closedWorkspaceId(workspace + '2')).not.toBe(workspaceId);
  expect(await closedWorkspaceId('relative/projects')).toBeNull();
  const extra = { ...live, title: 'Secret', draft: 'with API key', file: 'image.png', lastUsedAt: 17 };
  saveClosedTabs({
    ...scope([extra, { ...live, id: 'portable title' }, { ...live, id: id + '~2', worker: true }]),
    closedWorkspaceIds: new Map([[workspace, workspaceId]]),
  }, NOW);
  expect(JSON.parse(read()!)).toEqual([{ ...receipt, workspaceId }]);
  expect(loadClosedTabs(NOW)).toEqual([{ ...restored, restored: { ...receipt, workspaceId } }]);
});

it('keeps the original neighbors in memory only, leaving receipts and legacy reads unchanged', () => {
  const originalOrder = [{ id: 'neighbor', sessionId: SESSION_ID_2 }, live];
  saveClosedTabs(scope([{ ...live, originalOrder }]), NOW);
  expect(JSON.parse(read()!)).toEqual([receipt]);
  expect(loadClosedTabs(NOW)).toEqual([restored]);
});

it('retains the latest ten distinct views in close order, including duplicate chat tabs', () => {
  const views = Array.from({ length: 13 }, (_, i) => ({ ...receipt, closedAt: NOW - i, id: id + '~' + (i + 2) }));
  store([...views, { ...views[0], closedAt: NOW - 100 }, { ...views[1], draft: 'ignore' }]);
  const loaded = loadClosedTabs(NOW);
  expect(loaded.map((x) => x.restored)).toEqual(views.slice(0, 10).reverse());
  saveClosedTabs(scope(loaded), NOW);
  expect(JSON.parse(read()!)).toEqual(views.slice(0, 10).reverse());
});

it('keeps seven days inclusive without refreshing the close time, even across reloads', () => {
  saveClosedTabs(scope([live]), NOW);
  expect(loadClosedTabs(NOW + CLOSED_TAB_AGE)).toEqual([restored]);
  saveClosedTabs(scope(loadClosedTabs(NOW)), NOW + 100);
  expect(loadClosedTabs(NOW + CLOSED_TAB_AGE + 1)).toEqual([]);
  expect(availableClosedTabs(scope(), NOW + CLOSED_TAB_AGE + 1)).toEqual([]);
  expect(availableClosedTabs(scope([live]), NOW + CLOSED_TAB_AGE + 1)).toEqual([live]);
  saveClosedTabs(scope([live]), NOW + CLOSED_TAB_AGE + 1);
  expect(read()).toBeNull();
});

it('ignores corrupt, oversized, mismatched, future, pre-creation and legacy records', () => {
  for (const raw of ['[', 'null', '{}', ' '.repeat(16384) + JSON.stringify([receipt])]) {
    localStorage.setItem(CLOSED_TABS_KEY, raw);
    expect(loadClosedTabs(NOW)).toEqual([]);
  }
  const nil = '00000000-0000-0000-0000-000000000000';
  store([null, false, [], live, {}, ...[
    { id: 'tab:' + nil, sessionId: nil },
    { id: 'tab:' + SESSION_ID_2 }, { id: 'secret' }, { id: id + '~01' }, { id: id + '~99' },
    { id: 'tab:/a', sessionId: '/a' }, { workspaceId: workspace }, { workspaceId: 11 },
    { createdAt: NOW + 1 }, { createdAt: -1 }, { createdAt: '199' }, { createdAt: 0.11 },
    { closedAt: NOW + 10 }, { closedAt: NOW - CLOSED_TAB_AGE - 1 }, { closedAt: null },
  ].map((extra) => ({ ...receipt, ...extra }))]);
  expect(loadClosedTabs(NOW)).toEqual([]);
});

it('keeps same-launch history usable with denied storage, quota errors and unavailable digests', async () => {
  vi.spyOn(Storage.prototype, 'getItem').mockImplementationOnce(() => { throw new Error('disabled'); });
  expect(loadClosedTabs(NOW)).toEqual([]);
  vi.spyOn(Storage.prototype, 'setItem').mockImplementationOnce(() => { throw new Error('quota'); });
  expect(() => saveClosedTabs(scope([live]), NOW)).not.toThrow();
  vi.spyOn(crypto.subtle, 'digest').mockRejectedValueOnce(new Error('unsupported'));
  expect(await closedWorkspaceId(workspace)).toBeNull();
  const s = { ...scope([live, restored]), closedWorkspaceIds: new Map([[workspace, null]]) };
  expect(availableClosedTabs(s, NOW)).toEqual([live]);
  expect(retainedClosedTabs(s, NOW)).toEqual([live, restored]);
});

it('keeps unresolved rows private until a visible project and a matching current owner exist', () => {
  const outside = { ...scope(), board: { workspacePath: '/other', sessions: [], activeSession: null } };
  const overview = {
    workspace_path: '/other', sessions: [{ ...chat, workspace_path: workspace }],
    projects: [{ path: workspace, name: 'project', session_count: 1, updated_at: NOW }],
  };
  expect(closedOwner(outside, chat.id)).toBeUndefined();
  expect(retainedClosedTabs(outside, NOW)).toEqual([restored]);
  expect(availableClosedTabs(outside, NOW)).toEqual([]);
  expect(closedSearchRows([], '', { open: [], closed: [restored], activeSessionId: null, excluded: new Set() })).toEqual([]);
  expect(availableClosedTabs({ ...outside, overview: { ...overview, projects: [] } }, NOW)).toEqual([]);
  const resolved = { ...outside, overview };
  expect(restoredOwner(resolved, restored, NOW)).toEqual(owner);
  expect(closedWorkspacePaths(resolved)).toEqual(new Set(['/other', workspace]));
  expect(availableClosedTabs(resolved, NOW)[0]).toBe(restored);
  expect(availableClosedTabs({ ...resolved, closedMetadataReady: false }, NOW)).toEqual([]);
  expect(availableClosedTabs({ ...resolved, closedWorkspaceIds: new Map() }, NOW)).toEqual([]);
  expect(availableClosedTabs({ ...resolved, pendingDelete: { hiddenIds: [chat.id] } }, NOW)).toEqual([]);
  expect(retainedClosedTabs({ ...resolved, pendingDelete: { hiddenIds: [chat.id] } }, NOW)).toEqual([restored]);
});

it('filters in-memory closed views by visibility without discarding history on a reversible change', () => {
  const s = scope([live]);
  for (const hidden of [
    { ...s, sessionUi: { hidden: [chat.id], archived: [] } },
    { ...s, sessionUi: { hidden: [], archived: [chat.id] } },
    { ...s, emptySessionIds: [chat.id] },
    { ...s, pendingDelete: { hiddenIds: [chat.id] } },
  ]) {
    expect(availableClosedTabs(hidden, NOW)).toEqual([]);
    expect(retainedClosedTabs(hidden, NOW)).toEqual([live]);
    saveClosedTabs(hidden, NOW);
    expect(loadClosedTabs()).toEqual([]);
  }
  expect(availableClosedTabs(s, NOW)).toEqual([live]);
});

it('drops workers, conflicting or moved projects, replaced chats, already open, archived, empty or hidden views', () => {
  const s = scope();
  for (const invalid of [
    { ...s, board: { ...s.board, sessions: [{ ...chat, parent_id: SESSION_ID_2 }] } },
    { ...s, board: { ...s.board, sessions: [{ ...chat, created_at: NOW - 1 }] } },
    { ...s, board: { ...s.board, workspacePath: '/new' }, closedWorkspaceIds: new Map([['/new', 'd'.repeat(64)]]) },
    { ...s, overview: { workspace_path: '/other', sessions: [{ ...chat, workspace_path: '/other' }],
      projects: [{ path: '/other', session_count: 1, name: 'other', updated_at: NOW }] } },
    { ...s, board: { ...s.board, sessions: [] }, overview: {
      workspace_path: workspace, sessions: [{ ...chat, workspace_path: workspace }], projects: [],
    } },
    { ...s, preferences: { openTabs: [live] } },
    { ...s, sessionUi: { hidden: [chat.id], archived: [] } },
    { ...s, sessionUi: { hidden: [], archived: [chat.id] } },
    { ...s, emptySessionIds: [chat.id] },
  ]) {
    expect(availableClosedTabs(invalid, NOW)).toEqual([]);
    expect(retainedClosedTabs(invalid, NOW)).toEqual([]);
  }
  expect(availableClosedTabs({ ...s, preferences: { openTabs: [{ ...live, id: id + '~2' }] } }, NOW)).toEqual([restored]);
});

it('rejects stale or mixed host replies before adopting the transcript', () => {
  const valid = snapshot({ workspace_path: workspace, session: chat, sessions: [chat],
    messages: [userMessage(MESSAGE_ID, 'message', NOW, SESSION_ID)] });
  expect(matchesRestoredSnapshot(valid, SESSION_ID, owner)).toBe(true);
  for (const changed of [
    { ...valid, workspace_path: '/changed' },
    { ...valid, session: { ...chat, id: SESSION_ID_2 } },
    { ...valid, session: { ...chat, created_at: NOW } },
    { ...valid, session: { ...chat, parent_id: SESSION_ID_2 } },
    { ...valid, sessions: [] },
    { ...valid, sessions: [chat, { ...chat, created_at: NOW }] },
    { ...valid, messages: [userMessage(MESSAGE_ID, 'wrong', NOW, SESSION_ID_2)] },
  ]) expect(matchesRestoredSnapshot(changed, SESSION_ID, owner)).toBeFalsy();
});

const remoteBoard = () => ({
  ...scope(),
  board: { workspacePath: '/current', sessions: [], activeSession: null, activeSessionId: null },
  overview: {
    workspace_path: '/current', sessions: [],
    projects: [{ path: workspace, name: 'project', session_count: 240, updated_at: NOW }],
  },
});
const row = { id: chat.id, workspace_path: workspace, created_at: chat.created_at };

it('checks distinct foreign project coverage rather than the length of a full or filtered page', () => {
  const home = remoteBoard().overview;
  const foreign = { ...chat, workspace_path: workspace };
  const local = { ...home.projects[0], path: home.workspace_path, session_count: 400 };
  const complete = { ...home, projects: [local, { ...home.projects[0], session_count: 1 }], sessions: [foreign] };
  expect(homeOmitsChats(complete)).toBe(false);
  // A global page can outlive the board it was fetched beside during a switch.
  expect(homeOmitsChats(complete, workspace)).toBe(true);
  expect(homeOmitsChats({ ...complete, sessions: [] })).toBe(true);
  expect(homeOmitsChats({ ...complete, sessions: [{ ...foreign, parent_id: SESSION_ID_2 }] })).toBe(true);
  expect(homeOmitsChats({ ...home, sessions: Array(240).fill(foreign) })).toBe(true);
});

it('accepts only the missing subset of at most two complete owner batches for open views', async () => {
  const home = remoteBoard().overview;
  const ids = Array.from({ length: 20 }, (_, i) => '10000000-1000-4000-8000-' + String(i + 1).padStart(12, '0'));
  const lookup = vi.fn(async (batch: string[]) => batch.slice(1).map(id => ({ ...row, id })));
  expect(await missingOpenChats(home, new Set(ids), lookup, () => true)).toEqual(new Set([ids[0], ids[10]]));
  expect(lookup.mock.calls).toEqual([[ids.slice(0, 10)], [ids.slice(10)]]);
  lookup.mockClear();
  await missingOpenChats({ ...home, projects: [] }, new Set(ids), lookup, () => true);
  await missingOpenChats(home, new Set([...ids, 'extra']), lookup, () => true);
  await missingOpenChats(home, new Set(['legacy', '00000000-0000-0000-0000-000000000000']), lookup, () => true);
  expect(lookup).not.toHaveBeenCalled();

  let current = true;
  lookup.mockImplementationOnce(async () => { current = false; return []; });
  expect(await missingOpenChats(home, new Set(ids), lookup, () => current)).toBeUndefined();
  expect(lookup).toHaveBeenCalledOnce();
});

it.each(['failed', 'duplicate', 'wrong id', 'unlisted', 'local', 'extra data'])(
  'keeps every unlisted open view on a %s second batch', async kind => {
    const home = remoteBoard().overview;
    const ids = Array.from({ length: 12 }, (_, i) => '10000000-1000-4000-8000-' + String(i + 1).padStart(12, '0'));
    const last = { ...row, id: ids[11] };
    const lookup = vi.fn(async () => {
      if (kind === 'failed') throw Error('Unavailable');
      if (kind === 'duplicate') return [last, last];
      if (kind === 'wrong id') return [row];
      if (kind === 'extra data') return [{ ...last, title: 'Unexpected' }];
      return [{ ...last, workspace_path: kind === 'local' ? home.workspace_path : '/removed' }];
    }).mockResolvedValueOnce([]);
    expect(await missingOpenChats(home, new Set(ids), lookup, () => true)).toBeUndefined();
    expect(lookup).toHaveBeenCalledTimes(2);
  });

it('deduplicates interleaved closed and open IDs before packing the remaining ten', async () => {
  const home = remoteBoard().overview;
  const ids = Array.from({ length: 20 }, (_, i) => '10000000-1000-4000-8000-' + String(i + 1).padStart(12, '0'));
  const sessionIds = ids.filter((_, i) => i % 2 === 0);
  const rest = ids.filter((_, i) => i % 2 === 1);
  let finish!: (rows: unknown[]) => void;
  const rows = new Promise<unknown[]>(resolve => { finish = resolve; });
  const lookup = vi.fn(async (batch: string[]) => batch.slice(1).map(id => ({ ...row, id })));
  const result = missingOpenChats(home, new Set(ids), lookup, () => true, { sessionIds, rows });
  expect(lookup.mock.calls).toEqual([[rest]]);
  finish(sessionIds.slice(1).map(id => ({ ...row, id })));
  expect(await result).toEqual(new Set([ids[0], ids[1]]));
  expect(lookup).toHaveBeenCalledOnce();
});

it('limits a shared absence to open IDs and ignores unrelated pending receipts', async () => {
  const home = remoteBoard().overview;
  const lookup = vi.fn(async () => []);
  const candidates = new Set([chat.id]);
  const pending = { sessionIds: [SESSION_ID_2, chat.id], rows: Promise.resolve([]) };
  expect(await missingOpenChats(home, candidates, lookup, () => true, pending)).toEqual(candidates);
  expect(lookup).not.toHaveBeenCalled();
  const unrelated = { sessionIds: [SESSION_ID_2], rows: new Promise(() => {}) };
  expect(await missingOpenChats(home, candidates, lookup, () => true, unrelated)).toEqual(candidates);
  expect(lookup).toHaveBeenCalledExactlyOnceWith([chat.id]);
});

it.each(['malformed', 'unlisted', 'stale', 'rejected'])(
  'keeps independent views if a shared lookup is %s before pruning', async cause => {
    const lookup = vi.fn(async () => []);
    let current = true;
    let finish!: () => void;
    const rows = new Promise((resolve, reject) => {
      finish = () => {
        if (cause === 'rejected') reject(Error('Host not ready'));
        else if (cause === 'malformed') resolve([row, row]);
        else if (cause === 'unlisted') resolve([{ ...row, workspace_path: '/gone' }]);
        else { current = false; resolve([]); }
      };
    });
    const result = missingOpenChats(remoteBoard().overview, new Set([chat.id, SESSION_ID_2]), lookup,
      () => current, { sessionIds: [chat.id], rows });
    expect(lookup).toHaveBeenCalledExactlyOnceWith([SESSION_ID_2]);
    await Promise.resolve();
    finish();
    expect(await result).toBeUndefined();
  });

it('batches distinct missing chat identities, preserving both views and using no fallback for known sessions', () => {
  const s = remoteBoard();
  const copy = { ...restored, id: id + '~2', restored: { ...receipt, id: id + '~2' } };
  const second = { ...restored, id: 'tab:' + SESSION_ID_2, sessionId: SESSION_ID_2,
    restored: { ...receipt, id: 'tab:' + SESSION_ID_2, sessionId: SESSION_ID_2 } };
  const current = { ...s, closedTabs: [restored, copy, second, live] };
  const batch = missingClosedTabs(current, NOW)!;
  expect(batch.tabs).toEqual([restored, copy, second]);
  expect(batch.sessionIds).toEqual([chat.id, SESSION_ID_2]);
  const closedLookup = resolveClosedLookup(current, batch, [row], NOW);
  const matched = { ...current, closedLookup };
  expect(availableClosedTabs(matched, NOW)).toEqual([restored, copy, live]);
  expect(restoredOwner(matched, copy, NOW)).toEqual(owner);
  expect(restoredOwner(matched, second, NOW)).toBeUndefined();
  expect(closedWorkspacePaths(matched)).toContain(workspace);
  const known = { ...s, overview: { ...s.overview, sessions: [{ ...chat, workspace_path: workspace }] } };
  expect(missingClosedTabs(known, NOW)).toBeUndefined();
  expect(missingClosedTabs({ ...s, board: { ...s.board, sessions: [chat] } }, NOW)).toBeUndefined();
});

it('sends no lookup for expired, hidden, locally open, active, unlisted, or same-launch-only views', () => {
  const s = remoteBoard();
  for (const invalid of [
    { ...s, closedTabs: [] }, { ...s, closedTabs: [live] }, { ...s, closedMetadataReady: false },
    { ...s, closedTabs: [{ ...restored, id: 'tab:' + SESSION_ID_2 }] },
    { ...s, board: { ...s.board, activeSessionId: chat.id } },
    { ...s, overview: null }, { ...s, overview: { ...s.overview, projects: [] } },
    { ...s, overview: { ...s.overview, workspace_path: '/before-move' } },
    { ...s, sessionUi: { hidden: [chat.id], archived: [] } },
    { ...s, sessionUi: { hidden: [], archived: [chat.id] } },
    { ...s, preferences: { openTabs: [live] } },
    { ...s, emptySessionIds: [chat.id] }, { ...s, pendingDelete: { hiddenIds: [chat.id] } },
  ]) expect(missingClosedTabs(invalid, NOW)).toBeUndefined();
  expect(missingClosedTabs(s, NOW + CLOSED_TAB_AGE + 1)).toBeUndefined();
});

it('refuses malformed or unrequested owner data without exposing paths or content in the picker', () => {
  const s = remoteBoard();
  const request = missingClosedTabs(s, NOW)!;
  for (const invalid of [
    null, row, [null], [false], [row, row], [{ ...row, title: 'sensitive title' }],
    [{ ...row, id: SESSION_ID_2 }], [{ ...row, created_at: '1' }], [{ ...row, created_at: -1 }],
    [{ ...row, workspace_path: '/not-listed' }], [{ ...row, workspace_path: '../unsafe' }],
    [{ ...row, workspace_path: s.board.workspacePath }], [{ id: row.id, workspace_path: workspace, updated_at: NOW }],
  ]) expect(resolveClosedLookup(s, request, invalid, NOW)).toBeNull();
  const result = resolveClosedLookup(s, request, [row], NOW);
  const hits = closedSearchRows([], 'project', {
    open: [], closed: availableClosedTabs({ ...s, closedLookup: result }, NOW),
    activeSessionId: null, excluded: new Set(), resolved: new Map([[restored, workspace]]),
  });
  expect(hits).toHaveLength(1);
  expect(hits[0]?.title).toBe('Closed tab');
  expect(hits[0]?.project).toBe('project');
});

it('binds fallback results to live receipts, project visibility, generation, creation time and digest', () => {
  const s = remoteBoard();
  const request = missingClosedTabs(s, NOW)!;
  const closedLookup = resolveClosedLookup(s, request, [row], NOW);
  const changed = resolveClosedLookup(s, request, [{ ...row, created_at: NOW - 1 }], NOW);
  expect(restoredOwner({ ...s, closedLookup }, restored, NOW)).toEqual(owner);
  expect(retainedClosedTabs({ ...s, closedLookup: changed }, NOW)).toEqual([]);
  expect(retainedClosedTabs({ ...s, closedLookup, closedWorkspaceIds: new Map([[workspace, 'a'.repeat(64)]]) }, NOW))
    .toEqual([]);
  for (const stale of [
    { ...s, overview: { ...s.overview, projects: [] } },
    { ...s, overview: { ...s.overview } },
    { ...s, closedTabs: [{ ...restored }] },
    { ...s, board: { ...s.board, activeSessionId: chat.id } },
    { ...s, pendingDelete: { hiddenIds: [chat.id] } },
    { ...s, sessionUi: { hidden: [], archived: [chat.id] } },
    { ...s, board: { ...s.board, sessions: [{ ...chat, parent_id: SESSION_ID_2 }] } },
  ]) {
    expect(resolveClosedLookup(stale, request, [row], NOW)?.owners.size ?? 0).toBe(0);
    expect(availableClosedTabs({ ...stale, closedLookup }, NOW)).toEqual([]);
  }
  expect(resolveClosedLookup(s, request, [row], NOW + CLOSED_TAB_AGE + 1)).toBeNull();
});

it('narrows a new lookup to the same missing views in projects present in both lists', () => {
  const before = remoteBoard();
  const previous = missingClosedTabs(before, NOW)!;
  const projects = before.overview.projects.map(p => ({ ...p, updated_at: NOW + 1 }));
  const after = { ...before, overview: { ...before.overview, projects } };
  const newer = { id: 'tab:' + SESSION_ID_2, sessionId: SESSION_ID_2,
    restored: { ...receipt, id: 'tab:' + SESSION_ID_2, sessionId: SESSION_ID_2 } };
  const current = { ...after, closedTabs: [newer, restored] };
  const retry = retryClosedLookup(current, previous, [row], NOW)!;
  expect(retry.tabs).toEqual([restored]);
  expect(retry.sessionIds).toEqual([chat.id]);
  expect(retry.overview).toBe(current.overview);
  expect(resolveClosedLookup(current, previous, [row], NOW)).toBeNull();
  expect(availableClosedTabs(current, NOW)).toEqual([]);
  expect(retryClosedLookup(before, previous, [row], NOW)).toBeUndefined();
  expect(retryClosedLookup({ ...after, closedTabs: [{ ...restored }] }, previous, [row], NOW)).toBeUndefined();
  expect(retryClosedLookup(after, previous, [row], NOW + CLOSED_TAB_AGE + 1)).toBeUndefined();
  for (const invalid of [[], [row, row], [{ ...row, workspace_path: '/gone' }], [{ ...row, created_at: NOW }]]) {
    expect(retryClosedLookup(current, previous, invalid, NOW)).toBeUndefined();
  }
});

it('keeps verified owners through unchanged project refreshes only, without reading again', () => {
  const before = remoteBoard();
  const closedLookup = resolveClosedLookup(before, missingClosedTabs(before, NOW)!, [row], NOW);
  const origin = { ...before, closedLookup };
  const overview = { ...before.overview };
  const next = { ...before, overview, closedLookup: retainClosedLookup(origin, overview, NOW) };
  expect(availableClosedTabs(next, NOW)).toEqual([restored]);
  expect(missingClosedTabs(next, NOW)).toBeUndefined();
  for (const delta of [{ updated_at: NOW + 1 }, { session_count: 239 }, { path: '/other' }]) {
    const updated = { ...overview, projects: overview.projects.map((p) => ({ ...p, ...delta })) };
    expect(retainClosedLookup(next, updated, NOW)).toBeNull();
  }
  expect(retainClosedLookup(origin, overview, NOW + CLOSED_TAB_AGE + 1)).toBeNull();
  expect(retainClosedLookup({ ...origin, closedTabs: [{ ...restored }] }, overview, NOW)).toBeNull();
});

it('never widens a bounded lookup past ten canonical chat IDs', () => {
  const views = Array.from({ length: 11 }, (_, n) => {
    const sessionId = String(n + 1).padStart(8, '0') + SESSION_ID.slice(8);
    const id = 'tab:' + sessionId;
    return { id, sessionId, restored: { ...receipt, id, sessionId } };
  });
  const s = { ...remoteBoard(), closedTabs: views };
  expect(missingClosedTabs(s, NOW)).toBeUndefined();
  const request = missingClosedTabs({ ...s, closedTabs: views.slice(0, 10) }, NOW)!;
  expect(request.sessionIds).toEqual(views.slice(0, 10).map((tab) => tab.sessionId));
  expect(resolveClosedLookup({ ...s, closedTabs: views.slice(0, 10) }, request,
    [{ ...row, id: views[0]!.sessionId }, { ...row, id: views[0]!.sessionId }], NOW)).toBeNull();
});

it('carries only unchanged pending owners and cannot authorize an unverified workspace', () => {
  const before = { ...remoteBoard(), closedWorkspaceIds: new Map<string, string | null>() };
  const closedLookup = resolveClosedLookup(before, missingClosedTabs(before, NOW)!, [row], NOW);
  const origin = { ...before, closedLookup };
  const overview = { ...before.overview };
  const next = { ...origin, overview, closedLookup: retainClosedLookup(origin, overview, NOW) };
  expect(missingClosedTabs(next, NOW)).toBeUndefined();
  expect(checkingClosedTabs(next, NOW)).toBe(true);
  expect(availableClosedTabs(next, NOW)).toEqual([]);
  expect(restoredOwner(next, restored, NOW)).toBeUndefined();
  expect(retainClosedLookup(next, { ...overview, projects: [] }, NOW)).toBeNull();
  expect(retainClosedLookup(next, overview, NOW + CLOSED_TAB_AGE + 1)).toBeNull();
  for (const value of [null, 'e'.repeat(64)]) {
    const failed = { ...next, closedWorkspaceIds: new Map([[workspace, value]]) };
    expect(checkingClosedTabs(failed, NOW)).toBe(false);
    expect(availableClosedTabs(failed, NOW)).toEqual([]);
    expect(retainClosedLookup(failed, overview, NOW)).toBeNull();
  }
  const verified = { ...next, closedWorkspaceIds: new Map([[workspace, receipt.workspaceId]]) };
  expect(checkingClosedTabs(verified, NOW)).toBe(false);
  expect(availableClosedTabs(verified, NOW)).toEqual([restored]);
});
