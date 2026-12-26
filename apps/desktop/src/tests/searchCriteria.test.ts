import { expect, it } from 'vitest';
import { checkedSearchPage, searchFilterKey } from '../lib/search';
import { defaultSearchFields, readSearchCriteria } from '../lib/searchCriteria';

it('accepts inclusive UTC days without locale parsing, implicit timestamps or rollover', () => {
  for (const day of ['0000-02-29', '0001-01-01', '1970-01-01', '2000-02-29', '2024-02-29', '9999-12-31']) {
    const fields = { ...defaultSearchFields, since: day, until: day };
    expect(readSearchCriteria(fields)).toEqual({ criteria: fields });
  }
  for (const since of [
    '2024-02', '24-02-29', ' 2024-02-29', '2024-02-29 ', '2024-02-29T00:00:00Z', '2024-2-29',
    '2024-00-01', '2024-01-00', '2024-13-01', '1900-02-29', '2024-04-31', '２０２４-02-29',
  ]) {
    const result = readSearchCriteria({ ...defaultSearchFields, since });
    expect(result.error?.field, since).toBe('since');
    expect(result.criteria).toBeUndefined();
  }
  expect(readSearchCriteria({ ...defaultSearchFields, since: '2026-01-01', until: '2025-12-31' }).error?.field)
    .toBe('until');
});

it('omits the default request key and distinguishes every nondefault date and order policy', () => {
  const options = { archivedIds: [], showArchived: false };
  const defaults = readSearchCriteria(defaultSearchFields);
  expect(defaults).toEqual({});
  const original = searchFilterKey(options, [], [])!;
  expect(searchFilterKey(options, [], [], defaults.criteria)).toBe(original);
  expect(JSON.parse(original)).not.toHaveProperty('criteria');
  const keys = new Set([original]);
  for (const change of [{ since: '2026-01-01' }, { until: '2026-01-01' }, { sort: 'updated' }] as const) {
    const { criteria } = readSearchCriteria({ ...defaultSearchFields, ...change });
    const key = searchFilterKey(options, [], [], criteria)!;
    const visibility = JSON.parse(key);
    expect(visibility.criteria).toEqual({ since: null, until: null, sort: 'relevance', ...change });
    expect(() => checkedSearchPage([], visibility)).toThrow(/filters/);
    keys.add(key);
  }
  expect(keys.size).toBe(4);
  expect(checkedSearchPage([], JSON.parse(original))).toEqual({ hits: [], counts: null });
});
