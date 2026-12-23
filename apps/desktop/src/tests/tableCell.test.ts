import { expect, it } from 'vitest';
import { cellCopyPolicy, tableCellValue } from '../lib/tableCell';
import { parseDelimitedTable } from '../lib/filePreview';
import { selectTableRows, tableColumnCount } from '../lib/tableTools';

it('maps exactly the visible header and sorted, filtered body back to decoded cells', () => {
  const table = parseDelimitedTable('Name,Rank,Notes\nskip,1,hidden\nkeep,22\nkeep,2,"quoted \r\n""β""  "', ',');
  const selection = selectTableRows(table.rows.slice(1),
    { filter: 'keep', sort: { column: 1, direction: 'asc' } }, tableColumnCount(table));
  const view = { rows: table.rows, selection, partial: false };
  expect(tableCellValue(view, 0, 0)).toBe('Name');
  expect(tableCellValue(view, 1, 2)).toBe('quoted \n"β"  ');
  expect(tableCellValue(view, 2, 1)).toBe('22');
  expect(tableCellValue(view, 2, 2)).toBeNull();
  for (const [r, c] of [[3, 0], [0, -1], [0, 3], [0.1, 1], [-1, 0], [NaN, 1], [0, Infinity]]) {
    expect(tableCellValue(view, r, c)).toBeNull();
  }
  expect(tableCellValue({ ...view, selection: { ...selection, noMatches: true } }, 0, 0)).toBeNull();
});

it('bounds cell copies in UTF-8 bytes and excludes unsafe or empty text', () => {
  expect(cellCopyPolicy('🙂'.repeat(8192))).toBe('copy');
  expect(cellCopyPolicy('x'.repeat(32 * 1024 + 1))).toBe('large');
  expect(cellCopyPolicy('🙂'.repeat(8192) + 'a')).toBe('large');
  for (const text of ['', '\0', '\ud83d', '\u2069', '\u202e', 'bad\rseparator', '\u007f']) {
    expect(cellCopyPolicy(text)).toBe('invalid');
  }
  for (const text of ['Ada', '  βéta  ', 'note@local', 'x=1', 'row\tI/O\nSecond', '<strong>literal</strong>']) {
    expect(cellCopyPolicy(text)).toBe('copy');
  }
});

it('requires confirmation before literal spreadsheet syntax, including a second pasted field', () => {
  for (const text of ['=1', '+12', '-3', '@field', '\t =1', ' \uFEFF＠line', '＋2', '\u200b＝SUM()',
    'name,\n\t=2', 'cell\t"-1', 'ok;@other', 'start\n=2', 'first|－2', '"=1"']) {
    expect(cellCopyPolicy(text)).toBe('confirm');
  }
});
