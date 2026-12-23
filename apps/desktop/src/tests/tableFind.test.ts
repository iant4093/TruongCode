// @vitest-environment jsdom
import { expect, it, vi } from 'vitest';
import { tableLayout } from '../lib/tableFindLayout';
import { parseDelimitedTable } from '../lib/filePreview';
import { searchFile } from '../lib/fileSearch';
import { indexTable, tablePosition } from '../lib/tableFind';
import { selectTableRows, tableColumnCount, type TableSortState } from '../lib/tableTools';

function search(content: string, query: string, filter = '', sort: TableSortState | null = null) {
  const table = parseDelimitedTable(content, ',');
  const selection = selectTableRows(table.rows.slice(1), { filter, sort }, tableColumnCount(table));
  const index = indexTable({ rows: table.rows, selection, partial: false });
  const hits = searchFile(index.lines, query);
  function at(current: number) {
    const hit = hits.at(current);
    const position = tablePosition(index, { hits, current });
    return hit && position && {
      source: index.lines[hit.line - 1].slice(hit.start, hit.end),
      text: index.lines[hit.line - 1], label: position.label, coordinate: position.coordinate,
    };
  }
  return { index, hits, at };
}

it('searches decoded cells in visible order, including the header, missing columns and repeated text', () => {
  const csv = 'Score,Café,Notes\n10,CAFÉ,first\n2,,"cafe\u0301,\r\n""cafe"""\n3';
  const view = search(csv, 'cafe', '', { column: 0, direction: 'asc' });
  expect(view.hits.count).toBe(4);
  expect(view.at(0)).toMatchObject({ label: 'Header, column 2', source: 'Café' });
  expect(view.at(1)).toMatchObject({
    coordinate: 'R1 · C3', label: 'Visible row 1, column 3', text: 'cafe\u0301,\n"cafe"', source: 'cafe\u0301',
  });
  expect(view.at(2)).toMatchObject({ coordinate: 'R1 · C3', source: 'cafe' });
  expect(view.at(3)).toMatchObject({ coordinate: 'R3 · C2', source: 'CAFÉ' });
  expect(view.at(4)).toBeUndefined();
  expect(view.hits.firstOnOrAfter(view.index.firstBody)).toBe(1);
  expect(search(csv, 'café', '2').hits.count).toBe(2);
  expect(search(csv, 'cafe', 'not present').hits.count).toBe(0);
  expect(search(csv, '"cafe"').hits.count).toBe(1);
  expect(search(csv, '10,CAFÉ').hits.count).toBe(0);
  expect(search(csv, 'scorecafe').hits.count).toBe(0);
});

it('indexes only the cells inside both preview caps and reaches the last rendered hit', () => {
  const content = Array.from({ length: 501 }, (_, row) =>
    Array.from({ length: 51 }, (_, column) => row === 500 || column === 50 ? 'hidden' : 'x').join(','),
  ).join('\n');
  const view = search(content, 'x');
  expect(view.hits.count).toBe(25_000);
  expect(view.at(24_999)).toMatchObject({ label: 'Visible row 499, column 50' });
  expect(search(content, 'hidden').hits.count).toBe(0);
});

it('reveals both axes under a sticky header, accounting for zoom without replacing a selected cell', () => {
  const root = document.createElement('div');
  const viewport = document.createElement('div');
  const table = document.createElement('table');
  const header = table.createTHead().insertRow();
  const cell = table.createTBody().insertRow().insertCell();
  cell.textContent = 'cafe\u0301!';
  const original = cell.firstChild;
  root.append(viewport);
  viewport.append(table);
  document.body.append(root);
  const create = document.createRange.bind(document);
  const ranges = vi.spyOn(document, 'createRange').mockImplementation(() => {
    const range = create();
    Object.defineProperty(range, 'getClientRects', { value() {
      expect(range.startContainer).toBe(original);
      expect(range.toString()).toBe('cafe\u0301');
      return [new DOMRect(670 - viewport.scrollLeft * 1.25, 560 - viewport.scrollTop * 1.25, 50, 20)];
    } });
    return range;
  });
  Object.defineProperties(viewport, {
    clientWidth: { value: 200 }, clientHeight: { value: 100 }, currentCSSZoom: { value: 1.25 },
  });
  root.getBoundingClientRect = () => new DOMRect(20, 10, 250, 225);
  viewport.getBoundingClientRect = () => new DOMRect(20, 110, 250, 125);
  header.getBoundingClientRect = () => new DOMRect(20, 110, 250, 25);
  try {
    const { index, hits } = search('Title\ncafe\u0301!', 'cafe');
    const find = tablePosition(index, { hits, current: 0 })!;
    expect(tableLayout(viewport, table, find, true)).toEqual([
      { index: 0, left: 80, top: 132, width: 40, height: 16 },
    ]);
    expect(viewport.scrollLeft).toBe(440);
    expect(viewport.scrollTop).toBe(308);
    expect(viewport.hasAttribute('data-scroll-header')).toBe(false);
    expect(cell.firstChild).toBe(original);
    header.getBoundingClientRect = () => new DOMRect(20, 110, 250, 175);
    expect(tableLayout(viewport, table, find, true)).toHaveLength(1);
    expect(viewport.hasAttribute('data-scroll-header')).toBe(true);
    expect(tableLayout(viewport, table, null, false)).toEqual([]);
    expect(viewport.hasAttribute('data-scroll-header')).toBe(true);
    header.getBoundingClientRect = () => new DOMRect(20, 110, 250, 30);
    expect(tableLayout(viewport, table, null, false)).toEqual([]);
    expect(viewport.hasAttribute('data-scroll-header')).toBe(false);
    cell.textContent = 'stale content';
    expect(tableLayout(viewport, table, find, true)).toHaveLength(0);
    root.remove();
    expect(tableLayout(viewport, table, find, false)).toHaveLength(0);
  } finally {
    ranges.mockRestore();
    root.remove();
  }
});
