import { expect, it } from 'vitest';
import { parseDelimitedTable, tablePreviewModel } from '../lib/filePreview';
import { searchFile } from '../lib/fileSearch';
import { tableCellValue } from '../lib/tableCell';
import { indexTable, tablePosition } from '../lib/tableFind';
import { localTableRow, tablePage } from '../lib/tablePages';
import { selectTableRows } from '../lib/tableTools';

it.each([',', '\t'] as const)('keeps default limits and parses at most 1,000 × 128 on request with %j', delimiter => {
  const content = Array.from({ length: 1007 }, (_, row) => {
    const cells = new Array<string>(130).fill('x');
    cells[0] = 'row ' + row;
    cells[127] = row === 999 ? '"café' + delimiter + '""test""\nnext"' : 'field';
    cells[128] = 'omitted column';
    return cells.join(delimiter);
  }).join('\r\n');
  const initial = parseDelimitedTable(content, delimiter);
  expect(initial.rows).toHaveLength(500);
  expect(initial.rows[499]).toHaveLength(50);
  const expanded = tablePreviewModel(content, delimiter === ',' ? 'csv' : 'tsv', false, true);
  expect(expanded.table.rows).toHaveLength(1000);
  expect(expanded.table.rows[999]).toHaveLength(128);
  expect(expanded.table.rows[999][127]).toBe('café' + delimiter + '"test"\nnext');
  expect(expanded.notices).toEqual(['Preview includes the first 1000 of 1007 rows and the first 128 of 130 columns.']);
  const rows = expanded.table.rows;
  const selection = selectTableRows(rows.slice(1), { filter: '', sort: null }, 128);
  const index = indexTable({ rows, selection, partial: true });
  const hits = searchFile(index.lines, 'café');
  expect(tablePosition(index, { hits, current: 0 })?.label).toBe('Page 6, row 999, column 128');
  expect(searchFile(index.lines, 'omitted column').count).toBe(0);
  expect(searchFile(index.lines, 'row 1000').count).toBe(0);
});

it('keeps every page within the visible cell budget, including repeated headers', () => {
  for (const columns of [1, 4, 25, 50, 51, 77, 127, 128]) {
    const first = tablePage(999, columns, -1);
    expect(first.index).toBe(0);
    let next = 0;
    for (let i = 0; i < first.count; i++) {
      const page = tablePage(999, columns, i);
      expect(page.offset).toBe(next);
      expect((page.end - page.offset + 1) * columns).toBeLessThanOrEqual(25000);
      expect(page.end).toBeGreaterThan(page.offset);
      next = page.end;
    }
    expect(next).toBe(999);
    expect(tablePage(999, columns, 1000).index).toBe(first.count - 1);
  }
  expect(tablePage(499, 50, 0).count).toBe(1);
  expect(tablePage(0, 128, 0)).toMatchObject({ count: 1, offset: 0, end: 0 });
});

it('maps only rows on this page and never aliases a prior result to the header', () => {
  expect(localTableRow(0, 194, 194)).toBe(0);
  expect(localTableRow(194, 194, 194)).toBeNull();
  expect(localTableRow(195, 194, 194)).toBe(1);
  expect(localTableRow(388, 194, 194)).toBe(194);
  expect(localTableRow(389, 194, 194)).toBeNull();
  expect(localTableRow(195.5, 194, 194)).toBeNull();
  const rows = [['Name', 'Score'], ...Array.from({ length: 999 }, (_, i) => ['row ' + (i + 1), String(i + 1)])];
  const selection = selectTableRows(rows.slice(1), { filter: 'row', sort: { column: 1, direction: 'desc' } }, 2);
  const view = { rows, selection, partial: false };
  const page = tablePage(selection.indices.length, 128, 1);
  expect(tableCellValue(view, page.offset + 1, 0)).toBe('row 805');
  expect(tableCellValue(view, page.end, 0)).toBe('row 612');
});

it('preserves raw fallback for an unterminated quoted field even after the extended limit', () => {
  const text = 'a,b\n'.repeat(1100) + '"open';
  const model = tablePreviewModel(text, 'csv', true, true);
  expect(model.malformed).toBe(true);
  expect(model.fallbackText).toBe(text);
  expect(model.table.rows).toHaveLength(1000);
});
