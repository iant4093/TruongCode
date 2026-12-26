import { expect, it } from 'vitest';
import type { SessionSearchVisibility } from '../contract';
import { checkedSearchPage, SEARCH_EXPANDED_LIMIT, SEARCH_RESULT_LIMIT } from '../lib/search';
import { expandedResults } from '../lib/searchMore';
import { session } from './fixtures';

const workspace = '/work/雪';
const filters: SessionSearchVisibility = {
  hidden: [], pinned: [], omitted: [], archived: [], showHidden: false, showArchived: false,
};
const hits = Array.from({ length: SEARCH_EXPANDED_LIMIT }, (_, i) => ({
  ...session({ id: '70000000-1111-4111-8111-' + String(i + 1).padStart(12, '0') }),
  workspace_path: workspace, archived: false,
  score: 1, title_matches: 1, match_count: 1, message_matches: 0, tool_matches: 0, snippets: [],
}));
const first = hits.slice(0, SEARCH_RESULT_LIMIT);
const page = { hits, hidden_count: 2, archived_count: 1 };

it('accepts the bounded complete second ranking only on explicit expansion', () => {
  expect(() => checkedSearchPage(page, filters)).toThrow();
  expect(expandedResults(first, page, filters, workspace)).toEqual({
    hits, counts: { hidden: 2, archived: 1, archivedRows: [] }, expanded: true, changed: false,
  });
  const ranking = [...hits].reverse();
  expect(expandedResults(first, { ...page, hits: ranking }, filters, workspace)).toMatchObject({
    hits: ranking, expanded: true, changed: true,
  });
  expect(expandedResults(first, { ...page, hits: [] }, filters, workspace)).toMatchObject({
    hits: [], expanded: true, changed: true,
  });
  expect(first[0]).toBe(hits[0]);
});

it('rejects legacy, incomplete, mixed-scope and overfull expansions and changed owners', () => {
  expect(() => expandedResults(first.slice(1), page, filters, workspace)).toThrow();
  expect(() => expandedResults(first, hits, filters, workspace)).toThrow();
  const row = hits[0]!;
  const extra = { ...row, id: '90000000-1111-4111-8111-000000000001' };
  for (const invalid of [
    [...hits, extra], [...hits.slice(1), hits[1]!],
    [{ ...row, created_at: row.created_at + 1 }], [{ ...row, workspace_path: '/work/other' }],
    [{ ...extra, workspace_path: 'untrusted' }], [{ ...extra, parent_id: row.id }],
    [{ ...extra, created_at: 0 }], [{ ...extra, archived: true }],
  ]) expect(() => expandedResults(first, { ...page, hits: invalid }, filters, '')).toThrow();
  expect(() => expandedResults(first, { ...page, hits: [{ ...extra, workspace_path: '/work/other' }] },
    filters, workspace)).toThrow();
  for (const key of ['archived', 'omitted', 'hidden']) {
    expect(() => expandedResults(first, page, { ...filters, [key]: [hits.at(-1)!.id] }, workspace)).toThrow();
  }
});
