// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { MarkdownView } from '../components/MarkdownView';
import { StreamingText } from '../components/StreamingText';
import { searchFile } from '../lib/fileSearch';
import { renderMarkdown } from '../lib/markdown';
import { indexMarkdown } from '../lib/markdownFind';
import { selectedMarkdown } from '../lib/markdownQuote';
import { observeMarkdownTables } from '../lib/markdownTables';

let host: HTMLDivElement;
let dispose: (() => void) | undefined;
beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('ResizeObserver', class { observe() {} disconnect() {} });
  host = document.createElement('div');
  document.body.append(host);
});
afterEach(() => {
  dispose?.();
  dispose = undefined;
  document.getSelection()?.removeAllRanges();
  host.remove();
  vi.unstubAllGlobals();
});

const row = (values: string[]) => '| ' + values.join(' | ') + ' |';
const cells = (values: string[][], header = values[0].map((_, i) => 'Column ' + i), alignment = header.map(() => '---')) =>
  [row(header), row(alignment), ...values.map(row)].join('\n');
function table(source: string) {
  host.innerHTML = renderMarkdown(source);
  dispose = observeMarkdownTables(host);
  return host.querySelector('table')!;
}
const numeric = (cell: HTMLTableCellElement) => cell.hasAttribute('data-table-numeric');
const compact = (cell: HTMLTableCellElement) => cell.hasAttribute('data-table-compact');
const columns = (el: HTMLTableElement) => Array.from(el.rows[0].cells, numeric);

it('respects explicit left, center and right on every row and aligns only the unnamed numeric column', () => {
  const result = table(cells([['442', '2.0 ms', 'left', '–', 'x'], ['9', '6 MiB', 'right', '08', 'y']],
    ['First', 'Second', 'Third', 'Auto', 'Name'], [':---', ':---:', '---:', '---', '---']));
  for (const item of result.rows) {
    expect(Array.from(item.cells, c => c.getAttribute('align'))).toEqual(['left', 'center', 'right', null, null]);
    expect(Array.from(item.cells, numeric)).toEqual([false, false, false, true, false]);
  }
});

it('uses a 65% threshold, ignores blanks and requires at least one true measure', () => {
  const result = table(cells(Array.from({ length: 20 }, (_, i) => [
    i < 13 ? '3 ms' : 'detail', i < 12 ? '4 px' : 'detail',
    i < 12 ? '1.25' : i === 12 ? 'N/A' : 'detail', i ? '—' : 'none',
    i ? '' : '$5', i ? '3' : 'this long description goes past the cutoff',
  ])));
  expect(columns(result)).toEqual([true, false, true, false, true, false]);
});

it('recognizes compact ranges, signed values, units and secondary measures, without classifying dates or prose', () => {
  const measures = ['4,221', '~2,074 (2.0k)', '1,807–1,853 px', '255 (35%)', '5.09–6.85 ms', '-64%',
    '$1.84', '2.06×', '≤ 1_024 KiB', '3 -> 4', '0.02 µs', '+€8', '1.7 s', '**104 MB**'];
  const plain = ['1. Clone repo', '3 days ago', '2026-12-08', '-O2', '--port 8080', 'abc123', 'deadbeef',
    'v1.2', '1.2.3', '3.4.', '7,,300', '2 2', '90 mm', '0x10'];
  const result = table(cells([[...measures, ...plain]]));
  expect(columns(result)).toEqual([...measures.map(() => true), ...plain.map(() => false)]);
});

it('keeps short plain headers and measures together without changing code, links or arbitrary markup', () => {
  const code = String.fromCharCode(96);
  const result = table(cells([
    ['1.0 s', '1 s', '224 MB', code + '231 MB' + code, '[70 KB](chart.csv)', '<b>42 MB</b>'],
  ], ['Avg work', '**Avg time**', 'A much longer column', code + 'Exact header' + code, '[See here](chart.csv)', 'Text']));
  expect(Array.from(result.rows[0].cells, compact)).toEqual([true, true, false, false, false, false]);
  expect(Array.from(result.rows[1].cells, compact)).toEqual([true, false, true, false, false, false]);
  expect(columns(result)).toEqual([true, true, true, false, false, false]);
  expect(result.querySelector('a')?.getAttribute('href')).toBe('chart.csv');
  expect(result.querySelector('td code')?.textContent).toBe('231 MB');
  expect(result.querySelector('td b')).toBeNull();
  expect(result.textContent).toContain('<b>42 MB</b>');
});

it('lets ordinary reply headings wrap and narrows only inferred numeric columns', async () => {
  const { readFileSync } = await import('node:fs' as string) as { readFileSync(path: string, encoding: 'utf8'): string };
  const { resolve } = await import('node:path' as string) as { resolve(...parts: string[]): string };
  const css = readFileSync(resolve(expect.getState().testPath!, '../../styles/workbench.css'), 'utf8');
  const style = document.createElement('style');
  style.textContent = css.slice(css.indexOf('.md-body table {'), css.indexOf('.md-body hr {'));
  document.head.append(style);
  try {
    host.className = 'workbench-shell';
    const header = ['Build time', 'Input tokens', 'Output tokens', 'Cached tokens',
      'Request count', 'Cache hit rate', 'Nodes built', 'Total cost', 'Description', 'My label'];
    const source = cells([['2.0 ms', '24', '8', '4', '5', '20%', '3', '$0.17', 'Release', '9']],
      header, header.map((_, index) => index === 9 ? ':---' : '---'));
    host.innerHTML = '<div class="turn-feed"><div class="md-body">' + renderMarkdown(source) + '</div></div>';
    const body = host.querySelector<HTMLElement>('.md-body')!;
    dispose = observeMarkdownTables(body);
    const grid = body.querySelector('table')!;
    // CSSOM reports resolved px even though the floors are font-relative.
    const ruler = document.createElement('th');
    grid.rows[0].append(ruler);
    ruler.style.minWidth = '8ch';
    const metricWidth = getComputedStyle(ruler).minWidth;
    ruler.style.minWidth = '10ch';
    const proseWidth = getComputedStyle(ruler).minWidth;
    ruler.remove();
    for (const cell of Array.from(grid.rows[0].cells).slice(0, 8)) {
      expect(getComputedStyle(cell).minWidth).toBe(metricWidth);
      expect(getComputedStyle(cell).whiteSpace).toBe('normal');
      expect(getComputedStyle(cell).textAlign).toBe('right');
    }
    expect(getComputedStyle(grid.rows[1].cells[0]).whiteSpace).toBe('nowrap');
    expect(getComputedStyle(grid.rows[0].cells[8]).minWidth).toBe(proseWidth);
    expect(getComputedStyle(grid.rows[0].cells[9]).textAlign).toBe('left');
    expect(getComputedStyle(grid.rows[0].cells[9]).whiteSpace).toBe('nowrap');
    const quote = document.createElement('blockquote');
    body.append(quote);
    quote.append(grid);
    expect(getComputedStyle(grid.rows[0].cells[0]).whiteSpace).toBe('nowrap');
  } finally {
    style.remove();
  }
});

it('preserves the original text nodes, Find ranges, selection and quoted tab boundaries', () => {
  const source = cells([['Build A', '224 MB'], ['Build B', '189 MB']], ['Build name', 'Peak memory']);
  host.innerHTML = renderMarkdown(source);
  const selection = document.getSelection()!;
  selection.selectAllChildren(host);
  const text = selection.toString();
  const original = host.innerHTML;
  const index = indexMarkdown(host);
  const hit = searchFile(index.lines, '224 MB').at(0)!;
  const node = index.range(hit)?.startContainer;
  const quote = selectedMarkdown(host)?.text;
  dispose = observeMarkdownTables(host);
  expect(host.querySelectorAll('[data-table-numeric]')).toHaveLength(3);
  expect(selection.toString()).toBe(text);
  expect(index.range(hit)?.startContainer).toBe(node);
  expect(index.range(hit)?.toString()).toBe('224 MB');
  expect(selectedMarkdown(host)?.text).toBe(quote);
  expect(quote).toContain('Build A\t224 MB');
  dispose?.();
  dispose = undefined;
  expect(host.innerHTML).toBe(original);
});

it('bounds work on wide tables and still honors authored alignment', () => {
  const row = Array.from({ length: 65 }, () => '2 ms');
  const result = table(cells([row], row, row.map((_, i) => i ? '---' : '---:')));
  expect(result.querySelector('[data-table-compact],[data-table-numeric]')).toBeNull();
  expect(result.rows[1].cells[0].getAttribute('align')).toBe('right');
});

it('waits for a complete render, clears stale inference, and leaves explicit alignment on incomplete previews', () => {
  const text = cells([['22 ms', '6']], ['Time elapsed', 'Runs'], ['---', ':---:']);
  const root = createRoot(host);
  const render = (completeTables: boolean) =>
    act(() => root.render(createElement(MarkdownView, { text, completeTables })));
  try {
    act(() => root.render(createElement(StreamingText, { streaming: true, text })));
    expect(host.querySelector('[data-table-numeric]')).toBeNull();
    render(false);
    expect(host.querySelector('td[align=center]')).not.toBeNull();
    expect(host.querySelector('[data-table-compact],[data-table-numeric]')).toBeNull();
    render(true);
    expect(host.querySelectorAll('[data-table-numeric]')).toHaveLength(2);
    expect(host.querySelectorAll('[data-table-compact]')).toHaveLength(2);
    render(false);
    expect(host.querySelector('[data-table-compact],[data-table-numeric]')).toBeNull();
    expect(host.querySelector('td[align=center]')).not.toBeNull();
  } finally {
    act(() => root.unmount());
  }
});
