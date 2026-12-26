import { expect, it } from 'vitest';
import { olderProjectPins, quickMatches, QUICK_TITLE_LIMIT } from '../lib/homeQuick';
import { emptySessionUiState } from '../lib/sessionState';
import { NOW, session } from './fixtures';

const local = '/work/one';
const away = '/work/two';
const rows = Array.from({ length: 15 }, (_, i) => ({
  ...session({ id: String(10000000 + i) + '-1111-4111-8111-111111111111',
    title: i === 0 || i === 8 ? 'Café notes' : 'Note ' + i, updated_at: NOW - i }),
  workspace_path: i === 0 ? local : away,
}));
const names = new Map([[local, 'Studio'], [away, '雪 Café']]);

const oldest = session({ id: 'af111111-2222-4333-8111-111111111111', title: 'Pinned notes', updated_at: NOW - 40_000 });
const board = { workspacePath: local, sessions: [oldest], activeSession: null };
const ui = { ...emptySessionUiState(), pinned: [oldest.id] };
const folderMember = { id: oldest.id, createdAt: oldest.created_at };
const source = {
  workspace_path: local,
  projects: [{ path: local, name: 'one', session_count: 1, updated_at: NOW },
    { path: away, name: 'two', session_count: 200, updated_at: NOW }],
  sessions: Array.from({ length: 200 }, (_, i) => ({
    ...session({ id: String(20000000 + i) + '-1111-4111-8111-111111111111', title: 'Other ' + i }), workspace_path: away,
  })),
};

it('supplements a full recent page only with pinned local primary rows and preserves its original bounds', () => {
  const pinned = { ...oldest, workspace_path: local };
  expect(olderProjectPins(source, board, ui, [])).toEqual([pinned]);
  expect(olderProjectPins(source, { ...board, activeSession: oldest }, {
    ...ui, pinned: [...ui.pinned, rows[1]!.id], pinOrder: [{ workspace: local, ...folderMember }],
  }, [])).toEqual([pinned]);
  expect(source.sessions).toHaveLength(200);
  expect(olderProjectPins({ ...source, sessions: source.sessions.slice(1) }, board, ui, [])).toEqual([]);
  expect(olderProjectPins({ ...source, sessions: [pinned, ...source.sessions.slice(1)] }, board, ui, [])).toEqual([]);
  expect(olderProjectPins({ ...source, projects: source.projects.slice(1) }, board, ui, [])).toEqual([]);
  expect(olderProjectPins({ ...source, projects: [...source.projects, source.projects[0]!] }, board, ui, [])).toEqual([]);
  expect(olderProjectPins({ ...source, workspace_path: away }, board, ui, [])).toEqual([]);
  expect(olderProjectPins({ ...source, projects: [{ ...source.projects[0]!, session_count: 0 }] }, board, ui, [])).toEqual([]);
});

it('rejects stale, hidden, blocked and conflicted pin owners before display', () => {
  expect(olderProjectPins(source, board, ui, [oldest.id])).toEqual([]);
  for (const patch of [
    { hidden: ui.pinned }, { archived: ui.pinned }, { pinned: [] },
    { pinOrder: [{ ...folderMember, workspace: away }] },
    { pinFolders: [{ id: 'group', workspace: local, name: 'Notes', collapsed: true,
      members: [{ ...folderMember, createdAt: 1 }] }] },
  ]) expect(olderProjectPins(source, board, { ...ui, ...patch }, [])).toEqual([]);
  for (const sessions of [[], [oldest, oldest], [oldest, { ...oldest, id: oldest.id.toUpperCase() }],
    [{ ...oldest, parent_id: rows[0]!.id }], [{ ...oldest, created_at: 0 }], [{ ...oldest, updated_at: NaN }]]) {
    expect(olderProjectPins(source, { ...board, sessions }, ui, [])).toEqual([]);
  }
  expect(olderProjectPins(source, { ...board, activeSession: { ...oldest, created_at: 1 } }, ui, [])).toEqual([]);
  const foreign = { ...source.sessions[0]!, id: oldest.id.toUpperCase() };
  expect(olderProjectPins({ ...source, sessions: [foreign, ...source.sessions.slice(1)] }, board, ui, [])).toEqual([]);
});

it('orders titles before project matches, then pins before recency without repeats', () => {
  const pinned = [rows[13]!.id, rows[8]!.id];
  const found = quickMatches(rows, ' CAFÉ ', pinned, names);
  expect(found).toEqual([8, 0, 13, 1, 2, 3, 4, 5].map(i => rows[i]));
  expect(found).toHaveLength(QUICK_TITLE_LIMIT);
  expect(new Set(found).size).toBe(found.length);
  expect(found[0]).toBe(rows[8]);
});

it.each(['雪', '  雪 CAFE ', '雪 Cafe\u0301', '雪 café'])('matches just a visible project with %s', text => {
  expect(quickMatches(rows, text, [], names)).toEqual(rows.slice(1, 9));
});

it('keeps explicit accents, paths, blank names and pasted references distinct', () => {
  const target = rows[1]!;
  expect(quickMatches(rows, '雪 Cafè', [], names)).toEqual([]);
  expect(quickMatches(rows, 'work', [], names)).toEqual([]);
  expect(quickMatches(rows, 'work', [], new Map([[away, away]]))).toEqual([]);
  expect(quickMatches(rows, ' ', [], names)).toEqual([]);
  for (const text of [target.id, '@session:' + target.id]) {
    const spoof = new Map([[local, text], [away, text]]);
    expect(quickMatches(rows, text, [], spoof)).toEqual([target]);
    expect(quickMatches(rows.slice(2), text, [], spoof)).toEqual([]);
  }
});
