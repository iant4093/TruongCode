import { expect, it } from 'vitest';
import type { HomeSession } from '../contract';
import { closedSearchRows, sameClosedHit, type ClosedSearch } from '../lib/closedTabs';
import { firstSelectableIndex, paletteEntryKey, paletteResults } from '../lib/palette';
import { MAX_CLOSED_TABS } from '../lib/tabs';
import { session } from './fixtures';

const chat = (id: string, updated_at = 1, workspace_path = '/home/current'): HomeSession =>
  ({ ...session({ id, title: 'Chat ' + id, updated_at }), workspace_path });
const tab = (id: string, sessionId = id) => ({ id, sessionId });
const empty: ClosedSearch = { open: [], closed: [], excluded: new Set(), activeSessionId: null };

it('searches closed duplicates newest first, then fills ten rows with recent non-open chats', () => {
  const scope: ClosedSearch = {
    ...empty, open: [tab('x'), tab('first', 'a')],
    closed: [tab('a'), tab('first', 'a'), tab('a'), tab('copy', 'a')],
  };
  const rows = [
    chat('a', 1, '/work/別のプロジェクト'), chat('x', 100),
    ...Array.from({ length: 30 }, (_, n) => chat(String(n), n)),
  ];
  const hits = closedSearchRows(rows, '', scope);
  expect(hits).toHaveLength(MAX_CLOSED_TABS);
  expect(hits.map((hit) => hit.sessionId)).toEqual(['a', 'a', '29', '28', '27', '26', '25', '24', '23', '22']);
  expect(hits[0]?.tab).toBe(scope.closed[3]);
  expect(hits[1]?.tab).toBe(scope.closed[2]);
  expect(closedSearchRows(rows, '別の', scope)).toEqual(hits.slice(0, 2));
  expect(closedSearchRows(rows, '  CHAT 7  ', scope).map((hit) => hit.sessionId)).toEqual(['7']);
  expect(closedSearchRows(rows, '/home', scope)).toEqual([]);
});

it('never displays hidden, worker, deleted, archived, empty or ambiguously located chat metadata', () => {
  const omitted = ['hidden', 'archived', 'deleting', 'empty'];
  const sessions = [
    ...omitted.map((id) => chat(id)), { ...chat('child'), parent_id: 'owner' },
    chat('moved'), chat('moved', 3, '/other'), chat('visible'),
  ];
  const results = closedSearchRows(sessions, '', {
    ...empty, excluded: new Set(omitted),
    closed: [...omitted.map((id) => tab(id)), tab('child'), tab('moved'), { ...tab('old-child'), worker: true }],
  });
  expect(results.map((item) => item.sessionId)).toEqual(['visible']);
});

it('holds unknown records without revealing paths and rejects stale identities, moved chats or blocked picks', () => {
  const original = tab('id', 'missing');
  const scope: ClosedSearch = { ...empty, closed: [original] };
  const at = (rows: HomeSession[], spec = scope) => closedSearchRows(rows, '', spec)[0]!;
  const unknown = at([]);
  expect(unknown.title).toBe('Closed tab');
  expect(unknown.project).toBe('');
  const rows = [chat('missing')];
  const current = at(rows);
  expect(sameClosedHit(unknown, current)).toBe(false);
  expect(sameClosedHit(current, at([chat('missing', 3, '/other')]))).toBe(false);
  expect(sameClosedHit(current, at(rows, { ...scope, closed: [{ ...original }] }))).toBe(false);
  expect(sameClosedHit(current, at(rows, { ...scope, blocked: 'Busy' }))).toBe(false);
  expect(sameClosedHit(current, at(rows))).toBe(true);
});

it('uses stable section keys, skips unavailable switches and never mixes files or open tabs into history', () => {
  const closedSearch: ClosedSearch = {
    ...empty, open: [tab('main')], closed: [tab('second', 'main'), tab('other')],
    activeSessionId: 'main', switchBlocked: 'Finish adding files',
  };
  const results = paletteResults([], [chat('main'), chat('other'), chat('extra')], '', [],
    [{ path: 'secret.rs', name: 'secret.rs', dir: '' }], { mode: 'closed', closedSearch });
  expect(results.entries.map(paletteEntryKey)).toEqual(['closed:other', 'closed:second', 'recent:extra']);
  expect(firstSelectableIndex(results.entries)).toBe(1);
  expect(results.files).toEqual([]);
});
