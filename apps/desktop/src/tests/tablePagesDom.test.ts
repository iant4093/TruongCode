// @vitest-environment jsdom
import { act, createElement as h, useRef } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { FileViewer } from '../components/FileViewer';
import { ContextMenuHost, getContextMenuRequest } from '../components/ContextMenu';
import { useTableCellMenu } from '../components/TableCellMenu';
import { TablePages, useTablePages } from '../components/TablePages';
import type { WorkspaceFileContent } from '../contract';
import { searchFile } from '../lib/fileSearch';
import { indexTable, tablePosition, type TableFindPosition, type TableFindScope } from '../lib/tableFind';
import { selectTableRows } from '../lib/tableTools';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
// FileViewer already checks metadata once when it mounts a focused file.
// Separate that check from the preview's own actions and IPC assertions.
const stat = vi.hoisted(() => vi.fn());
vi.mock('../contract', async original => ({ ...await original<typeof import('../contract')>(), workspaceFileStat: stat }));
let root: Root;
let host: HTMLElement;
let current: boolean;
const unexpected = vi.fn();
const element = (selector: string) => host.querySelector<HTMLElement>(selector)!;
const click = (selector: string) => act(async () => element(selector).click());
const key = (target: HTMLElement, key: string, init?: KeyboardEventInit) => act(async () => {
  target.focus();
  target.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init }));
});
const fill = (selector: string, value: string) => act(async () => {
  const input = element(selector);
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, value);
  input.dispatchEvent(new Event('input', { bubbles: true }));
});
function csv(content: string): WorkspaceFileContent {
  return { path: 'data/例.csv', name: '例.csv', dir: 'data', extension: 'csv', binary: false, truncated: false,
    language: null, mtime_ms: 12, size: new TextEncoder().encode(content).length, content };
}
const viewer = (file: WorkspaceFileContent, suspended = false) => act(async () => {
  root.render(h(FileViewer, {
    file, path: file.path, editors: [], revealLabel: 'Reveal', onReveal: unexpected, onOpenInEditor: unexpected,
    onClose: unexpected, onRetry: unexpected, onRefresh: unexpected, onOpenFile: unexpected, loading: false,
    error: null, currentFile: () => current, suspended,
  }));
});

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  vi.useFakeTimers();
  stat.mockClear();
  current = true;
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  expect(unexpected).not.toHaveBeenCalled();
  expect(invoke).not.toHaveBeenCalled();
});

it('extends the loaded text explicitly, keeps filtering and resets the limit on a new read of the same file', async () => {
  const file = csv('Name,Score\n' + Array.from({ length: 506 }, (_, i) => 'Item ' + i + ',' + i).join('\n'));
  await viewer(file);
  expect(stat).toHaveBeenCalledExactlyOnceWith(file.path);
  const shape = () => element('[data-table-shape]').textContent;
  expect(shape()).toBe('500 rows × 2 columns');
  await fill('[data-table-filter]', 'Item 504');
  expect(element('[data-table-no-results]')).toBeTruthy();
  current = false;
  await click('[data-table-expand]');
  expect(shape()).toBe('500 rows × 2 columns');
  current = true;
  await click('[data-table-expand]');
  expect(shape()).toBe('507 rows × 2 columns');
  expect(element('tbody td').textContent).toBe('Item 504');
  expect(document.activeElement).toBe(element('[data-table-expand]'));
  await click('[data-file-view-mode="source"]');
  await click('[data-file-view-mode="preview"]');
  expect(shape()).toBe('507 rows × 2 columns');
  expect(element('tbody td').textContent).toBe('Item 504');
  expect(stat).toHaveBeenCalledExactlyOnceWith(file.path);
  await viewer({ ...file, mtime_ms: 13 });
  expect(shape()).toBe('500 rows × 2 columns');
  expect(element('[data-table-no-results]')).toBeTruthy();
});

it('reaches and sorts added columns from the keyboard without a tab stop for every header', async () => {
  const columns = (last: string) => 'x,'.repeat(127) + last;
  const file = csv([columns('Score'), columns('20'), columns('2')].join('\n'));
  await viewer(file, true);
  expect(element('[data-table-expand]').hasAttribute('disabled')).toBe(true);
  await viewer(file);
  await click('[data-table-expand]');
  expect(host.querySelectorAll('[data-table-sort][tabindex="0"]')).toHaveLength(1);
  const first = element('[data-table-sort="0"]');
  const last = element('[data-table-sort="127"]');
  await key(first, 'End');
  expect(document.activeElement).toBe(last);
  await key(last, 'Enter');
  expect(element('tbody tr:first-child td:last-child').textContent).toBe('2');
  await key(last, 'Home');
  expect(document.activeElement).toBe(first);
  await click('[data-table-expand]');
  expect(host.querySelectorAll('th')).toHaveLength(50);
  await click('[data-table-expand]');
  expect(element('tbody tr:first-child td:last-child').textContent).toBe('20');
});

function Paging({ view, match }: { view: TableFindScope; match: TableFindPosition | null }) {
  const { indices, page, active, choose } = useTablePages(view, 128, match);
  return h('section', { 'data-first': indices[0], 'data-active': active?.coordinate },
    h(TablePages, { page, onPage: choose, filtered: true, columns: 128 }));
}

it('follows new Find commands, respects manual paging and leaves other pages without an active cell', async () => {
  const rows = [new Array<string>(128).fill('field'),
    ...Array.from({ length: 999 }, (_, i) => ['row ' + i, i % 194 === 0 ? 'pick' : 'value'])];
  const selection = selectTableRows(rows.slice(1), { filter: 'row', sort: null }, 128);
  const view = { rows, selection, partial: false };
  const index = indexTable(view);
  const hits = searchFile(index.lines, 'pick');
  const render = (match: TableFindPosition | null) => act(async () => root.render(h(Paging, { view, match })));
  const first = () => element('section').dataset.first;
  const active = () => element('section').dataset.active;
  await render(tablePosition(index, { hits, current: 1 }));
  expect(first()).toBe('194');
  expect(active()).toBe('R195 · C2');
  const next = element('[aria-label="Next table page"]');
  await key(next, 'End');
  expect(first()).toBe('970');
  expect(active()).toBeUndefined();
  expect(element('[data-table-count]').textContent).toBe('Rows 971–999 of 999 matches');
  await key(next, 'Home', { shiftKey: true });
  expect(first()).toBe('970');
  await key(next, 'ArrowLeft');
  expect(first()).toBe('776');
  await render(tablePosition(index, { hits, current: 2 }));
  expect(first()).toBe('388');
  expect(active()).toBe('R389 · C2');
  await render(null);
  expect(first()).toBe('388');
  expect(active()).toBeUndefined();
  await act(async () => root.render(h(Paging, { view: { ...view }, match: null })));
  expect(first()).toBe('0');
});

function WindowedCells({ view, file, offset }: {
  view: TableFindScope; file: WorkspaceFileContent; offset: number;
}) {
  const viewport = useRef<HTMLDivElement>(null);
  const menu = useTableCellMenu({ viewport, view, file, offset, source: file, match: null,
    current: () => current, selection: () => undefined });
  return h('div', null, h(ContextMenuHost, {}), h('div', {
    tabIndex: 0, ref: viewport, className: 'region', onContextMenu: menu.onContextMenu,
  }, h('table', null, h('thead', null, h('tr', null, h('th', null, view.rows[0][0]))),
    h('tbody', null, view.selection.indices.slice(offset, offset + 2).map(source =>
      h('tr', { key: source }, h('td', null, view.rows[source + 1][0])))))));
}

it('copies the original sorted cell on a later page and rejects a stale menu after moving pages', async () => {
  const file = csv('Name\nA\nB\nC\nD');
  const rows = file.content.split('\n').map(name => [name]);
  const selection = selectTableRows(rows.slice(1), { filter: '', sort: { column: 0, direction: 'desc' } }, 1);
  const view = { rows, selection, partial: false };
  const render = (offset: number) => act(async () => root.render(h(WindowedCells, { offset, file, view })));
  const writeText = vi.fn().mockResolvedValue(undefined);
  vi.stubGlobal('navigator', Object.create(navigator, { clipboard: { value: { writeText } } }));
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (this: HTMLElement) {
    return this.matches('.region') ? new DOMRect(10, 10, 400, 240) :
      new DOMRect(30, this.matches('thead, th') ? 10 : 60, 100, 20);
  });
  const menu = () => act(async () => {
    element('td').dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, button: 2 }));
  });
  await render(2);
  expect(element('td').textContent).toBe('B');
  await menu();
  await act(async () => document.querySelector<HTMLElement>('[data-menu-item="copy-table-cell"]')!.click());
  expect(writeText).toHaveBeenCalledExactlyOnceWith('B');
  await menu();
  const pending = getContextMenuRequest()!.sections[0].items[0];
  await render(0);
  expect(element('td').textContent).toBe('D');
  expect(getContextMenuRequest()).toBeNull();
  await act(async () => { await pending.onSelect(); });
  expect(writeText).toHaveBeenCalledExactlyOnceWith('B');
});
