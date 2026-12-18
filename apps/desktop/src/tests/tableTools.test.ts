// T119 CSV/TSV table tools: pure sort/filter/reconcile rules. The FileViewer
// DOM wiring is covered by tableToolsDom.test.ts, and the real built app by
// Playwright mock-IPC QA (1440×920 Dark + 940×640 Light).
import { describe, expect, it } from 'vitest';
import {
  MAX_TABLE_COLUMNS,
  MAX_TABLE_ROWS,
  parseDelimitedTable,
  tablePreviewModel,
  tableShapeLabel,
} from '../lib/filePreview';
import {
  TABLE_FILTER_PLACEHOLDER,
  compareTableCells,
  emptyTableTools,
  filterTableRowIndices,
  nextTableSort,
  parseTableNumber,
  reconcileTableTools,
  rowMatchesTableFilter,
  selectTableRows,
  sortTableRowIndices,
  tableAriaSort,
  tableColumnCount,
  tableColumnLabel,
  tableFilterTokens,
  tableNoMatchesLabel,
  tableRowCountLabel,
  tableSortButtonLabel,
  tableSortButtonTitle,
} from '../lib/tableTools';
import type { TableToolsState } from '../lib/tableTools';

function sortIndices(rows: string[][], column: number, direction: 'asc' | 'desc'): number[] {
  return sortTableRowIndices(rows, { column, direction });
}

describe('T119 table sort state, labels and indicators', () => {
  it('cycles a column click ascending → descending → original order', () => {
    const first = nextTableSort(null, 1);
    expect(first).toEqual({ column: 1, direction: 'asc' });
    const second = nextTableSort(first, 1);
    expect(second).toEqual({ column: 1, direction: 'desc' });
    expect(nextTableSort(second, 1)).toBeNull();
    // Restored original order: the unsorted index list is the original order.
    const rows = [['b'], ['a'], ['c']];
    expect(sortTableRowIndices(rows, nextTableSort(second, 1))).toEqual([0, 1, 2]);
  });

  it('starts ascending when switching to a different column', () => {
    const onFirst = nextTableSort(null, 0);
    const descFirst = nextTableSort(onFirst, 0);
    expect(nextTableSort(descFirst, 2)).toEqual({ column: 2, direction: 'asc' });
    expect(nextTableSort(null, 0)).toEqual({ column: 0, direction: 'asc' });
  });

  it('ignores non-column indices without changing state', () => {
    const state = { column: 1, direction: 'asc' as const };
    expect(nextTableSort(state, -1)).toBe(state);
    expect(nextTableSort(state, 1.5)).toBe(state);
    expect(nextTableSort(null, Number.NaN)).toBeNull();
  });

  it('exposes aria-sort for only the sorted column', () => {
    expect(tableAriaSort(null, 0)).toBe('none');
    expect(tableAriaSort({ column: 0, direction: 'asc' }, 0)).toBe('ascending');
    expect(tableAriaSort({ column: 0, direction: 'asc' }, 1)).toBe('none');
    expect(tableAriaSort({ column: 1, direction: 'desc' }, 1)).toBe('descending');
    expect(tableAriaSort({ column: 1, direction: 'desc' }, 0)).toBe('none');
  });

  it('labels columns from headers, falling back for blank or missing names', () => {
    expect(tableColumnLabel(['Name', 'Age'], 0)).toBe('Name');
    expect(tableColumnLabel(['  Padded  ', '', '   '], 0)).toBe('Padded');
    expect(tableColumnLabel(['', 'Age'], 0)).toBe('Column 1');
    expect(tableColumnLabel(['', '   '], 1)).toBe('Column 2');
    expect(tableColumnLabel([], 3)).toBe('Column 4');
    expect(tableSortButtonLabel(['Name', ''], 0)).toBe('Sort by Name');
    expect(tableSortButtonLabel(['Name', ''], 1)).toBe('Sort by Column 2');
  });

  it('describes the next header click in the tooltip copy', () => {
    const header = ['Name'];
    expect(tableSortButtonTitle(header, 0, null)).toBe('Sort by Name (ascending)');
    expect(tableSortButtonTitle(header, 0, { column: 0, direction: 'asc' })).toBe(
      'Sort by Name (descending)',
    );
    expect(tableSortButtonTitle(header, 0, { column: 0, direction: 'desc' })).toBe(
      'Restore original row order (Name)',
    );
    expect(tableSortButtonTitle(header, 0, { column: 1, direction: 'asc' })).toBe(
      'Sort by Name (ascending)',
    );
  });

  it('uses an explicit filter placeholder', () => {
    expect(TABLE_FILTER_PLACEHOLDER).toBe('Filter rows…');
  });
});

describe('T119 numeric-aware cell comparison', () => {
  it('parses only plain decimal numbers as numeric cells', () => {
    for (const [input, expected] of [
      ['42', 42],
      [' -3.5 ', -3.5],
      ['+1.25', 1.25],
      ['.5', 0.5],
      ['5.', 5],
      ['1e3', 1000],
      ['-.5', -0.5],
      ['0', 0],
      ['007', 7],
    ] as const) {
      expect(parseTableNumber(input)).toBe(expected);
    }
    for (const input of [
      '',
      '   ',
      'abc',
      '10%',
      '1,000',
      '$5',
      '0x10',
      '1_000',
      'Infinity',
      '-Infinity',
      'NaN',
      '1e999',
      '+',
      '.',
      '12 34',
    ]) {
      expect(parseTableNumber(input)).toBeNull();
    }
  });

  it('compares numeric cells numerically when both are numbers', () => {
    expect(compareTableCells('2', '10')).toBeLessThan(0);
    expect(compareTableCells('-1.5', '0.25')).toBeLessThan(0);
    expect(compareTableCells('1e3', '999')).toBeGreaterThan(0);
    expect(compareTableCells(' 3.0 ', '3')).toBe(0);
    expect(compareTableCells('-0', '0')).toBe(0);
  });

  it('sorts numbers, negatives and decimals numerically', () => {
    const rows = [['10'], ['2'], ['-1.5'], ['3.25'], ['0'], ['-10']];
    expect(sortIndices(rows, 0, 'asc')).toEqual([5, 2, 4, 1, 3, 0]);
    expect(sortIndices(rows, 0, 'desc')).toEqual([0, 3, 1, 4, 2, 5]);
    expect(rows.map((row) => row[0])).toEqual(['10', '2', '-1.5', '3.25', '0', '-10']);
  });

  it('falls back to case-insensitive, numeric-aware string collation', () => {
    const rows = [['item10'], ['item2'], ['item1']];
    expect(sortIndices(rows, 0, 'asc')).toEqual([2, 1, 0]);
    const names = [['banana'], ['Apple'], ['cherry']];
    expect(sortIndices(names, 0, 'asc')).toEqual([1, 0, 2]);
    const mixed = [['10'], ['N/A'], ['2'], ['beta'], ['apple']];
    // Numeric values have a consistent position relative to text.
    expect(sortIndices(mixed, 0, 'asc')).toEqual([2, 0, 4, 3, 1]);
    expect(sortIndices(mixed, 0, 'desc')).toEqual([1, 3, 4, 0, 2]);
  });

  it('keeps scientific notation and digit-prefixed text in a transitive order', () => {
    const rows = [['2e2'], ['10a'], ['20'], ['10b'], ['']];
    expect(sortIndices(rows, 0, 'asc')).toEqual([2, 0, 1, 3, 4]);
    expect(sortIndices(rows, 0, 'desc')).toEqual([3, 1, 0, 2, 4]);
  });

  it('keeps case-only and numeric ties stable in both directions', () => {
    const rows = [['x', '0'], ['y', '1'], ['x', '2'], ['y', '3']];
    expect(sortIndices(rows, 0, 'asc')).toEqual([0, 2, 1, 3]);
    expect(sortIndices(rows, 0, 'desc')).toEqual([1, 3, 0, 2]);
    const equal = [['Same'], ['same'], ['SAME']];
    expect(sortIndices(equal, 0, 'asc')).toEqual([0, 1, 2]);
    expect(sortIndices(equal, 0, 'desc')).toEqual([0, 1, 2]);
  });

  it('always puts empty, whitespace-only and missing cells last', () => {
    const rows = [['b'], [''], ['a'], ['   '], [], ['A']];
    expect(sortIndices(rows, 0, 'asc')).toEqual([2, 5, 0, 1, 3, 4]);
    expect(sortIndices(rows, 0, 'desc')).toEqual([0, 2, 5, 1, 3, 4]);
    // Missing cells are treated exactly like empty strings.
    const missing = [['2'], ['1'], [], [''], ['10']];
    expect(sortIndices(missing, 0, 'asc')).toEqual([1, 0, 4, 2, 3]);
    expect(sortIndices(missing, 0, 'desc')).toEqual([4, 0, 1, 2, 3]);
  });

  it('handles unicode, accents and non-Latin scripts', () => {
    // Case-insensitive but accent-sensitive collation.
    expect(compareTableCells('café', 'cafe')).toBeGreaterThan(0);
    expect(compareTableCells('CAFÉ', 'café')).toBe(0);
    expect(compareTableCells('α', 'β')).toBeLessThan(0);
    expect(compareTableCells('日本', '日本')).toBe(0);
    const rows = [['Zebra'], ['éclair'], ['apple'], ['Ångström'], ['日本']];
    const sorted = sortIndices(rows, 0, 'asc');
    expect(sorted).toHaveLength(5);
    expect(sorted.slice(0, 4)).toEqual([3, 2, 1, 0]);
    expect(sorted[4]).toBe(4);
    // Every adjacent pair is non-decreasing according to the comparator.
    for (let index = 1; index < sorted.length; index += 1) {
      expect(compareTableCells(rows[sorted[index - 1]!]![0]!, rows[sorted[index]!]![0]!)).toBeLessThanOrEqual(0);
    }
  });

  it('supports ragged rows and a missing column without mutating input', () => {
    const rows = [['b', '2'], ['a', '10'], ['c']];
    const snapshot = rows.map((row) => [...row]);
    expect(sortIndices(rows, 1, 'asc')).toEqual([0, 1, 2]);
    expect(sortIndices(rows, 1, 'desc')).toEqual([1, 0, 2]);
    expect(rows).toEqual(snapshot);
    // Defensive no-ops for out-of-range/negative columns.
    expect(sortTableRowIndices(rows, { column: 9, direction: 'asc' })).toEqual([0, 1, 2]);
    expect(sortTableRowIndices(rows, { column: -1, direction: 'asc' })).toEqual([0, 1, 2]);
    expect(sortTableRowIndices(rows, null)).toEqual([0, 1, 2]);
  });
});

describe('T119 row filtering', () => {
  const rows = [
    ['Alice', 'Engineering', 'Paris'],
    ['Bob', 'Sales', 'Berlin'],
    ['alice', 'Design', 'Lyon'],
    ['Carol', 'Engineering', 'Berlin'],
  ];
  const query = (filter: string) => selectTableRows(rows, { sort: null, filter }, 3);

  it('splits trimmed, case-insensitive whitespace tokens (AND)', () => {
    expect(tableFilterTokens('  Alice   SMITH ')).toEqual(['alice', 'smith']);
    expect(tableFilterTokens('')).toEqual([]);
    expect(tableFilterTokens('   \t  ')).toEqual([]);
    expect(filterTableRowIndices(rows, '  alice  ')).toEqual([0, 2]);
    expect(filterTableRowIndices(rows, 'ALICE')).toEqual([0, 2]);
    expect(filterTableRowIndices(rows, 'eng')).toEqual([0, 3]);
  });

  it('matches each token across any column, including different columns', () => {
    expect(filterTableRowIndices(rows, 'paris')).toEqual([0]);
    expect(filterTableRowIndices(rows, 'alice paris')).toEqual([0]);
    expect(filterTableRowIndices(rows, 'alice berlin')).toEqual([]);
    expect(filterTableRowIndices(rows, 'sales berlin')).toEqual([1]);
    expect(filterTableRowIndices(rows, 'eng berlin')).toEqual([3]);
    expect(filterTableRowIndices(rows, 'ali des')).toEqual([2]);
    // Repeated tokens are harmless.
    expect(filterTableRowIndices(rows, 'berlin berlin')).toEqual([1, 3]);
  });

  it('treats regex/HTML characters as literal substrings', () => {
    const literal = [
      ['<b>bold</b>', 'a.b'],
      ['plain', 'axb'],
      ['x<script>alert(1)</script>', 'c'],
    ];
    expect(filterTableRowIndices(literal, '<b>')).toEqual([0]);
    expect(filterTableRowIndices(literal, 'a.b')).toEqual([0]);
    expect(filterTableRowIndices(literal, '.*')).toEqual([]);
    expect(filterTableRowIndices(literal, 'script')).toEqual([2]);
    expect(filterTableRowIndices(literal, '<script>')).toEqual([2]);
  });

  it('handles unicode, multiline and missing cells', () => {
    const cells = [
      ['München', 'CAFÉ'],
      ['東京', 'line one\nline two'],
      ['only-one'],
      [],
    ];
    expect(filterTableRowIndices(cells, 'MÜNCHEN')).toEqual([0]);
    expect(filterTableRowIndices(cells, 'café')).toEqual([0]);
    expect(filterTableRowIndices(cells, '日')).toEqual([]);
    expect(filterTableRowIndices(cells, '東京')).toEqual([1]);
    expect(filterTableRowIndices(cells, 'line two')).toEqual([1]);
    expect(filterTableRowIndices(cells, 'one two')).toEqual([1]);
    expect(filterTableRowIndices(cells, 'only')).toEqual([2]);
    expect(filterTableRowIndices(cells, 'missing')).toEqual([]);
    expect(rowMatchesTableFilter([], ['x'])).toBe(false);
    expect(rowMatchesTableFilter([], [])).toBe(true);
  });

  it('returns every row in original order for blank or whitespace-only filters', () => {
    for (const filter of ['', '   ', '\t\n ']) {
      const selection = query(filter);
      expect(selection.indices).toEqual([0, 1, 2, 3]);
      expect(selection.filterActive).toBe(false);
      expect(selection.normalizedFilter).toBe('');
      expect(selection.matchedRows).toBe(4);
      expect(selection.noMatches).toBe(false);
      expect(tableRowCountLabel(selection)).toBe('Showing 4 of 4 rows');
    }
  });

  it('reports counts and the no-match state for a trimmed query', () => {
    const selection = query('  berlin  ');
    expect(selection.indices).toEqual([1, 3]);
    expect(selection.matchedRows).toBe(2);
    expect(selection.totalRows).toBe(4);
    expect(selection.normalizedFilter).toBe('berlin');
    expect(selection.filterActive).toBe(true);
    expect(selection.noMatches).toBe(false);
    expect(tableRowCountLabel(selection)).toBe('Showing 2 of 4 rows');

    const none = query('  zzz  ');
    expect(none.indices).toEqual([]);
    expect(none.matchedRows).toBe(0);
    expect(none.noMatches).toBe(true);
    expect(tableRowCountLabel(none)).toBe('Showing 0 of 4 rows');
    expect(tableNoMatchesLabel(none.normalizedFilter)).toBe('No rows match “zzz”');
    expect(tableNoMatchesLabel('  spaced query  ')).toBe('No rows match “spaced query”');
  });

  it('searches only body rows — the header is never matched', () => {
    const table = parseDelimitedTable('Name,City\nAlice,Paris\nBob,Berlin\n', ',');
    const header = table.rows[0]!;
    const body = table.rows.slice(1);
    const selection = selectTableRows(body, { sort: null, filter: 'name' }, header.length);
    expect(selection.matchedRows).toBe(0);
    expect(selection.noMatches).toBe(true);
    expect(selection.indices).toEqual([]);
    // The header itself is untouched and stays out of the selection.
    expect(header).toEqual(['Name', 'City']);
    const city = selectTableRows(body, { sort: null, filter: 'city' }, header.length);
    expect(city.matchedRows).toBe(0);
  });

  it('handles a header-only table and empty body without crashing', () => {
    const empty = selectTableRows([], { sort: null, filter: '' }, 2);
    expect(empty.indices).toEqual([]);
    expect(empty.totalRows).toBe(0);
    expect(empty.matchedRows).toBe(0);
    expect(empty.noMatches).toBe(false);
    expect(tableRowCountLabel(empty)).toBe('Showing 0 of 0 rows');
    const emptyFiltered = selectTableRows([], { sort: null, filter: 'a' }, 2);
    expect(emptyFiltered.noMatches).toBe(true);
    expect(tableNoMatchesLabel(emptyFiltered.normalizedFilter)).toBe('No rows match “a”');
  });
});

describe('T119 combined filter + sort', () => {
  const rows = [
    ['Alice', '30'],
    ['Bob', '10'],
    ['Alicia', '2'],
    ['alice', '100'],
    ['Carol', '20'],
  ];

  it('filters first, then sorts the matching rows numerically', () => {
    const asc = selectTableRows(rows, { sort: { column: 1, direction: 'asc' }, filter: 'ali' }, 2);
    expect(asc.indices).toEqual([2, 0, 3]); // 2, 30, 100
    expect(asc.matchedRows).toBe(3);
    expect(asc.totalRows).toBe(5);
    expect(asc.sort).toEqual({ column: 1, direction: 'asc' });
    const desc = selectTableRows(rows, { sort: { column: 1, direction: 'desc' }, filter: 'ali' }, 2);
    expect(desc.indices).toEqual([3, 0, 2]);
    expect(tableRowCountLabel(desc)).toBe('Showing 3 of 5 rows');
    // Only match indices are ever returned for the filter.
    expect(asc.indices.every((index) => [0, 2, 3].includes(index))).toBe(true);
  });

  it('sorts filtered rows case-insensitively and stably on ties', () => {
    const selection = selectTableRows(
      rows,
      { sort: { column: 0, direction: 'asc' }, filter: 'ali' },
      2,
    );
    // Alice and alice compare equal → original order 0 then 3; Alicia after them.
    expect(selection.indices).toEqual([0, 3, 2]);
  });

  it('keeps the no-match state and sort state when nothing matches', () => {
    const selection = selectTableRows(
      rows,
      { sort: { column: 1, direction: 'desc' }, filter: 'nobody' },
      2,
    );
    expect(selection.indices).toEqual([]);
    expect(selection.matchedRows).toBe(0);
    expect(selection.noMatches).toBe(true);
    expect(selection.sort).toEqual({ column: 1, direction: 'desc' });
    expect(tableRowCountLabel(selection)).toBe('Showing 0 of 5 rows');
  });

  it('ignores a sort on a column that does not exist', () => {
    const missing = selectTableRows(rows, { sort: { column: 5, direction: 'asc' }, filter: '' }, 2);
    expect(missing.sort).toBeNull();
    expect(missing.indices).toEqual([0, 1, 2, 3, 4]);
    const negative = selectTableRows(rows, { sort: { column: -1, direction: 'desc' }, filter: '' }, 2);
    expect(negative.sort).toBeNull();
    expect(negative.indices).toEqual([0, 1, 2, 3, 4]);
  });

  it('restores filtered rows to original order when the sort resets', () => {
    const filtered = selectTableRows(rows, { sort: null, filter: 'ali' }, 2);
    expect(filtered.indices).toEqual([0, 2, 3]);
  });

  it('works with empty/missing cells in the sorted column after filtering', () => {
    const ragged = [
      ['keep', '5'],
      ['keep', ''],
      ['drop', '1'],
      ['keep'],
      ['keep', '2'],
    ];
    const selection = selectTableRows(
      ragged,
      { sort: { column: 1, direction: 'asc' }, filter: 'keep' },
      2,
    );
    // Missing/empty cells last, in original order; numbers 2 then 5.
    expect(selection.indices).toEqual([4, 0, 1, 3]);
    const desc = selectTableRows(
      ragged,
      { sort: { column: 1, direction: 'desc' }, filter: 'keep' },
      2,
    );
    expect(desc.indices).toEqual([0, 4, 1, 3]);
  });
});

describe('T119 parser caps and table shape stay T59-compatible', () => {
  it('only ever sorts/filters the parsed 500×50 cap', () => {
    const source = Array.from({ length: 505 }, (_, row) =>
      Array.from({ length: 55 }, (_, column) => `r${row}c${column}`).join(','),
    ).join('\n');
    const table = parseDelimitedTable(source, ',');
    expect(table.rows).toHaveLength(MAX_TABLE_ROWS);
    expect(table.rows[0]).toHaveLength(MAX_TABLE_COLUMNS);
    const header = table.rows[0]!;
    const body = table.rows.slice(1);
    expect(header).toHaveLength(50);
    expect(body).toHaveLength(499);
    expect(tableShapeLabel(table)).toBe('500 rows × 50 columns');
    expect(tableColumnCount(table)).toBe(50);

    // The last kept row is r499; r500..r504 and column 50+ were never parsed.
    const kept = selectTableRows(body, { sort: null, filter: 'r499c49' }, tableColumnCount(table));
    expect(kept.matchedRows).toBe(1);
    expect(kept.indices).toEqual([498]);
    expect(
      selectTableRows(body, { sort: null, filter: 'r504' }, tableColumnCount(table)).noMatches,
    ).toBe(true);
    expect(
      selectTableRows(body, { sort: null, filter: 'c54' }, tableColumnCount(table)).noMatches,
    ).toBe(true);

    // Sorting sees 499 body rows and uses the numeric column values within cap.
    const sorted = selectTableRows(
      body,
      { sort: { column: 0, direction: 'asc' }, filter: '' },
      tableColumnCount(table),
    );
    expect(sorted.indices).toHaveLength(499);
    expect(sorted.sort).toEqual({ column: 0, direction: 'asc' });
    expect(body[sorted.indices[0]!]![0]).toBe('r1c0');
    // The header row is kept separate and is never part of the body selection.
    expect(header[0]).toBe('r0c0');
    expect(body[0]![0]).toBe('r1c0');
    expect(sorted.indices).toHaveLength(499);
    expect(Math.max(...sorted.indices)).toBe(498);
  });

  it('leaves malformed/empty table previews parse-equivalent', () => {
    const malformed = tablePreviewModel('a,b\n"oops', 'csv', false);
    expect(malformed.malformed).toBe(true);
    expect(malformed.fallbackText).toBe('a,b\n"oops');
    const empty = tablePreviewModel('', 'csv', false);
    expect(empty.empty).toBe(true);
    const headerOnly = tablePreviewModel('a,b\n', 'csv', false);
    expect(headerOnly.empty).toBe(false);
    expect(headerOnly.table.rows).toEqual([['a', 'b']]);
    expect(headerOnly.table.rows.slice(1)).toHaveLength(0);
  });
});

describe('T119 reconciliation: reset and refresh-retention rules', () => {
  const path = 'data/report.csv';
  const valid = { path, malformed: false, empty: false, columnCount: 3 };
  const filteredSorted: TableToolsState = {
    path,
    sort: { column: 1, direction: 'desc' },
    filter: 'berlin',
  };

  it('retains sort and filter on a same-path valid refresh (same reference)', () => {
    const kept = reconcileTableTools(filteredSorted, valid);
    expect(kept).toBe(filteredSorted);
    expect(kept.sort).toEqual({ column: 1, direction: 'desc' });
    expect(kept.filter).toBe('berlin');
    // Bigger tables and a different header shape keep both too.
    expect(reconcileTableTools(filteredSorted, { ...valid, columnCount: 50 })).toBe(filteredSorted);
    expect(reconcileTableTools(filteredSorted, { ...valid, columnCount: 2 })).toBe(filteredSorted);
  });

  it('keeps a filter even when the refresh makes it match nothing', () => {
    const filterOnly: TableToolsState = { path, sort: null, filter: 'no longer here' };
    expect(reconcileTableTools(filterOnly, valid)).toBe(filterOnly);
    expect(reconcileTableTools(filterOnly, { ...valid, columnCount: 1 })).toBe(filterOnly);
  });

  it('keeps a sort whose column index still exists (including the last column)', () => {
    const lastColumn: TableToolsState = { path, sort: { column: 2, direction: 'asc' }, filter: '' };
    expect(reconcileTableTools(lastColumn, valid)).toBe(lastColumn);
    // Column 1 still exists with two columns; with one column it is gone.
    expect(reconcileTableTools(filteredSorted, { ...valid, columnCount: 2 })).toBe(filteredSorted);
    const shrunk = reconcileTableTools(filteredSorted, { ...valid, columnCount: 1 });
    expect(shrunk).not.toBe(filteredSorted);
    expect(shrunk.sort).toBeNull();
    expect(shrunk.filter).toBe('berlin');
    expect(shrunk.path).toBe(path);
  });

  it('clears a sort whose column disappeared, keeping the filter', () => {
    const kept = reconcileTableTools(filteredSorted, { ...valid, columnCount: 1 });
    expect(kept).toEqual({ path, sort: null, filter: 'berlin' });
    // A valid refresh later does not resurrect the cleared sort.
    expect(reconcileTableTools(kept, valid)).toBe(kept);
  });

  it('resets everything for malformed or empty snapshots', () => {
    for (const snapshot of [
      { ...valid, malformed: true },
      { ...valid, empty: true },
      { path, malformed: true, empty: false, columnCount: 3 },
      { path, malformed: false, empty: true, columnCount: 0 },
    ]) {
      const reset = reconcileTableTools(filteredSorted, snapshot);
      expect(reset).toEqual({ path, sort: null, filter: '' });
    }
    // Empty state for the same path stays reference-equal (no React loop).
    const alreadyEmpty = emptyTableTools(path);
    expect(reconcileTableTools(alreadyEmpty, { ...valid, malformed: true })).toBe(alreadyEmpty);
    expect(reconcileTableTools(alreadyEmpty, { ...valid, empty: true })).toBe(alreadyEmpty);
  });

  it('resets both when the path changes, including both directions', () => {
    const reset = reconcileTableTools(filteredSorted, { ...valid, path: 'other.csv' });
    expect(reset).toEqual({ path: 'other.csv', sort: null, filter: '' });
    const back = reconcileTableTools(reset, valid);
    expect(back).toEqual({ path, sort: null, filter: '' });
    // A fresh state for a new path is already reset.
    const fresh = emptyTableTools('new.csv');
    expect(reconcileTableTools(fresh, { ...valid, path: 'new.csv' })).toBe(fresh);
  });

  it('clears the filter but keeps the state shape when only the filter changed', () => {
    const filterOnly: TableToolsState = { path, sort: null, filter: 'x' };
    expect(reconcileTableTools(filterOnly, { ...valid, empty: true })).toEqual({
      path,
      sort: null,
      filter: '',
    });
  });
});
