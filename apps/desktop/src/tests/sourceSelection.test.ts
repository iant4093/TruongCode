// @vitest-environment jsdom
import { afterEach, expect, it } from 'vitest';
import { displayedSource, selectSourceText, sourceTextSelection } from '../lib/sourceSelection';

function viewer(rows: string[]) {
  const root = document.createElement('div');
  root.className = 'file-viewer-code';
  const cells = rows.map((value, index) => {
    const row = document.createElement('div');
    row.className = 'file-viewer-line';
    row.dataset.line = String(index + 1);
    const cell = document.createElement('code');
    cell.className = 'file-viewer-text';
    const token = document.createElement(value ? 'span' : 'br');
    token.textContent = value;
    cell.append(token);
    const number = document.createElement('button');
    number.textContent = row.dataset.line;
    row.append(number, cell);
    root.append(row);
    return cell;
  });
  document.body.append(root);
  return { root, cells };
}

afterEach(() => {
  document.getSelection()?.removeAllRanges();
  document.body.replaceChildren();
});

it('resolves both edges of a whole displayed source including empty rows', () => {
  const rows = ['', '  x', 'a🦊', ''];
  const { root, cells } = viewer(rows);
  expect(selectSourceText(root, rows)).toBe(true);
  expect(sourceTextSelection(root, rows)).toEqual({
    first: { line: 1, offset: 0 }, last: { line: 4, offset: 0 }, full: true,
  });
  const selection = document.getSelection()!;
  selection.setBaseAndExtent(cells[2].firstChild!.firstChild!, 3, cells[1].firstChild!.firstChild!, 1);
  expect(sourceTextSelection(root, rows)).toEqual({
    first: { line: 2, offset: 1 }, last: { line: 3, offset: 3 }, full: false,
  });
});

it('checks source identity, original text and line ownership before using the selection', () => {
  const rows = ['first', 'middle', 'last'];
  const one = viewer(rows);
  const two = viewer(rows);
  expect(selectSourceText(two.root, rows)).toBe(true);
  expect(sourceTextSelection(one.root, rows)).toBeNull();
  one.cells[1].textContent = 'different';
  expect(displayedSource(one.root, rows)).toBe(false);
  expect(selectSourceText(one.root, rows)).toBe(false);
  expect(sourceTextSelection(two.root, rows)?.full).toBe(true);
  document.getSelection()!.setBaseAndExtent(one.cells[0], 0, two.cells[2], 1);
  expect(sourceTextSelection(one.root, rows)).toBeNull();
  expect(sourceTextSelection(two.root, rows)).toBeNull();
  two.cells[0].parentElement!.dataset.line = '3';
  expect(selectSourceText(two.root, rows)).toBe(false);
});
