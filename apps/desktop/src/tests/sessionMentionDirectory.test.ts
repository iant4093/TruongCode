import { expect, it } from 'vitest';
import type { HomeSession } from '../contract';
import {
  MAX_MENTION_SESSIONS, filterMentionSessions, selectMentionSessions, sessionMentionDirectory,
} from '../lib/sessionMentions';
import { session, NOW, SESSION_ID_2 } from './fixtures';

const local = 'C:/work/project';
const other = 'D:/work/project';
const projects = [local, other].map((path) => ({ path, name: 'project', session_count: 4, updated_at: NOW }));
const first = session({ title: 'Open thread' });
const older: HomeSession = { ...session({ id: SESSION_ID_2, title: 'Old title' }), workspace_path: local };
const latest = { ...older, title: 'Latest title', updated_at: NOW };
const remote = { ...older, id: '33333333-3333-4333-8333-333333333333', title: 'Remote', workspace_path: other };
const overview = { workspace_path: local, projects, sessions: [older, remote] };
const board = { workspacePath: local, sessions: [first, latest], activeSession: first };

it('does not scan until the first chip or picker, then shares the inventory and bounds the newest rows', () => {
  let reads = 0;
  const rows = Array.from({ length: 6_400 }, (_, i) => ({
    ...session({ id: '44444444-4444-4444-8444-' + String(i).padStart(12, '0'), updated_at: NOW + i }),
    get title() {
      reads++;
      return 'Row ' + i;
    },
  }));
  let visits = 0;
  const sessions = new Proxy(rows, {
    get(array, key, receiver) {
      if (typeof key === 'string' && /^\d+$/.test(key)) visits++;
      return Reflect.get(array, key, receiver);
    },
  });
  const directory = sessionMentionDirectory({ ...board, sessions }, null, first.id, [], [], []);
  expect(visits).toBe(0);
  const id = rows[0].id;
  expect(directory.get(id)).toEqual({ id, title: 'Row 0', workspacePath: local });
  expect(reads).toBe(1);
  expect(visits).toBe(rows.length);
  expect(directory.owner(id)).toEqual({ workspace: local, createdAt: rows[0].created_at });
  const choices = directory.suggestions();
  expect(choices).toHaveLength(MAX_MENTION_SESSIONS);
  expect(choices[0].title).toBe('Row 6399');
  expect(directory.suggestions()).toBe(choices);
  expect(visits).toBe(rows.length);
  expect(reads).toBe(MAX_MENTION_SESSIONS + 1);
});

it('chooses the newest title per owner, rebuilds on rename, and never lets old metadata win a tie', () => {
  const past = { ...remote, updated_at: NOW - 5_000, title: 'Retired' };
  const old = sessionMentionDirectory(board, { ...overview, sessions: [past, remote, older, older] },
    first.id, [], [], []);
  expect(old.suggestions().map((row) => row.title)).toEqual(['Latest title', 'Remote']);
  expect(old.get(older.id)?.title).toBe('Latest title');
  expect(old.get(remote.id)?.title).toBe('Remote');
  const revised = { ...latest, title: 'Renamed' };
  const current = sessionMentionDirectory({ ...board, sessions: [first, revised] },
    { ...overview, sessions: [latest] }, first.id, [], [], []);
  expect(current.get(older.id)?.title).toBe('Renamed');
  expect(current.suggestions().map((row) => row.title)).toEqual(['Renamed']);
  expect(old.get(older.id)?.title).toBe('Latest title');
  expect(filterMentionSessions([older, latest, older], 'old')).toEqual([]);
  expect(filterMentionSessions([older, latest, older], 'title')).toEqual([latest]);
  expect(selectMentionSessions([older, latest, older], { hidden: [], archived: [] })).toEqual([latest]);
});

it('distinguishes unknown, child, removed, hidden, archived, pending, moved and re-created IDs', () => {
  const current = sessionMentionDirectory(board, overview, first.id, [], [], []);
  expect(current.owner('44444444-4444-4444-8444-444444444444')).toBeUndefined();
  expect(current.owner(remote.id)).toEqual({ workspace: other, createdAt: remote.created_at });
  expect(current.get(first.id)?.title).toBe(first.title);
  for (const bad of [
    { ...latest, created_at: latest.created_at + 1 }, { ...latest, workspace_path: other },
    { ...latest, parent_id: first.id }, { ...latest, workspace_path: '../private' },
  ]) {
    const d = sessionMentionDirectory(board, { ...overview, sessions: [bad, latest] }, first.id, [], [], []);
    expect(d.get(latest.id)).toBeUndefined();
    expect(d.owner(latest.id)).toBeNull();
    expect(d.suggestions()).toEqual([]);
  }
  for (const [hidden, archived, pending] of [[[remote.id], [], []], [[], [remote.id], []], [[], [], [remote.id]]]) {
    const d = sessionMentionDirectory(board, overview, first.id, hidden, archived, pending);
    expect(d.get(remote.id)).toBeUndefined();
    expect(d.owner(remote.id)).toBeNull();
    expect(d.suggestions()).toEqual([latest]);
  }
  const removed = sessionMentionDirectory({ ...board, sessions: [first] },
    { ...overview, projects: [projects[0]] }, first.id, [], [], []);
  expect(removed.owner(latest.id)).toBeNull();
  expect(removed.owner(remote.id)).toBeNull();
  expect(removed.suggestions()).toEqual([]);
  const conflicting = [{ ...remote, workspace_path: local }, remote, remote];
  expect(filterMentionSessions(conflicting, 'remote')).toEqual([]);
  expect(selectMentionSessions(conflicting, { hidden: [], archived: [] })).toEqual([]);
});

it('requires an unambiguous sibling of the active visible workspace root', () => {
  const directory = sessionMentionDirectory(board, overview, first.id, [], [], []);
  const peer = (d = directory) => d.sibling(latest.id, first.id, local);
  expect(peer()).toBe(latest.created_at);
  expect(directory.sibling(first.id, first.id, local)).toBeUndefined();
  expect(directory.sibling(remote.id, first.id, local)).toBeUndefined();
  expect(directory.sibling(latest.id, first.id, other)).toBeUndefined();
  expect(directory.sibling(latest.id, remote.id, local)).toBeUndefined();
  expect(peer(sessionMentionDirectory({ ...board, activeSession: null }, overview, first.id, [], [], []))).toBeUndefined();
  for (const id of [first.id, latest.id]) {
    for (const [hidden, archived, pending] of [[[id], [], []], [[], [id], []], [[], [], [id]]]) {
      expect(peer(sessionMentionDirectory(board, overview, first.id, hidden, archived, pending))).toBeUndefined();
    }
  }
  for (const sessions of [[first], [first, latest, latest], [first, first, latest],
    [first, { ...latest, parent_id: first.id }], [first, { ...latest, created_at: latest.created_at + 1 }]]) {
    expect(peer(sessionMentionDirectory({ ...board, sessions }, overview, first.id, [], [], []))).toBeUndefined();
  }
});

it('limits additional hover metadata to safe, loaded siblings of the visible current chat', () => {
  const read = (record = board, hidden: string[] = [], archived: string[] = [], pending: string[] = []) =>
    sessionMentionDirectory(record, overview, first.id, hidden, archived, pending);
  expect(read().preview(latest.id)).toEqual({
    hint: 'Open session: Latest title · project', title: latest.title, updated: NOW,
  });
  for (const id of [first.id, remote.id, 'unavailable']) expect(read().preview(id)).toBeUndefined();
  for (const id of [first.id, latest.id]) {
    expect(read(board, [id]).preview(latest.id)).toBeUndefined();
    expect(read(board, [], [id]).preview(latest.id)).toBeUndefined();
    expect(read(board, [], [], [id]).preview(latest.id)).toBeUndefined();
  }
  for (const title of ['not\na name', 'Bidi\u202e title', 'A'.repeat(65) + first.id]) {
    expect(read({ ...board, sessions: [first, { ...latest, title }] }).preview(latest.id)).toBeUndefined();
  }
  expect(read({ ...board, sessions: [first, latest, latest] }).preview(latest.id)).toBeUndefined();
});

it('ranks exact IDs and titles before prefixes, choosing newest ties without reordering caller data', () => {
  const rows = Array.from({ length: 300 }, (_, i) => ({
    ...remote,
    id: '88888888-8888-4888-8888-' + String(i).padStart(12, '0'),
    title: i === 0 ? 'Chat' : 'Chat in project',
    updated_at: NOW + i,
  }));
  const before = [...rows];
  expect(filterMentionSessions(rows, 'chat', 3)).toEqual([rows[0], rows[299], rows[298]]);
  expect(filterMentionSessions(rows, '@session:' + rows[10].id)).toEqual([rows[10]]);
  expect(filterMentionSessions(rows, '', 2)).toEqual([rows[299], rows[298]]);
  expect(rows).toEqual(before);
});
