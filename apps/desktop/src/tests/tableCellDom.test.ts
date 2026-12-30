// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { ContextMenuHost, getContextMenuRequest, hideContextMenu } from '../components/ContextMenu';
import { FileViewer } from '../components/FileViewer';
import type { WorkspaceFileContent } from '../contract';
import { subscribeToasts } from '../lib/toastBus';

const workspace = 'C:/Local/Work';
const path = 'data/例.csv';
function csv(content = 'Name,Tier,Score\nAda,Alpha,20\nRey,Blue,5\nZoe,Alpha,11'): WorkspaceFileContent {
  return { path, name: '例.csv', dir: 'data', extension: 'csv', binary: false, truncated: false,
    language: null, mtime_ms: 12, size: new TextEncoder().encode(content).length, content };
}
let root: Root;
let host: HTMLElement;
let current: boolean;
let unsubscribe: () => void;
const writeText = vi.fn();
const readText = vi.fn();
const execCommand = vi.fn();
const unexpected = vi.fn();
const notify = vi.fn();
const source = csv();
const element = (selector: string) => document.querySelector<HTMLElement>(selector)!;
const cell = (row = 1, column = 1) => element('tbody tr:nth-child(' + row + ') td:nth-child(' + column + ')');
const table = () => element('.file-preview-table-scroll');
const item = (id = 'copy-table-cell') => element('[data-menu-item="' + id + '"]');
const click = (el: HTMLElement) => act(async () => el.click());
const menu = (el: HTMLElement) => act(async () => {
  el.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, button: 2 }));
});
const key = (el: HTMLElement, key: string, options?: KeyboardEventInit) => act(async () => {
  el.focus();
  el.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key, ...options }));
});
const fill = (target: string, text: string) => act(async () => {
  const input = element(target);
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, text);
  input.dispatchEvent(new Event('input', { bubbles: true }));
});
const viewer = (file = source, options: { suspended?: boolean; expectedWorkspace?: string; root?: string } = {}) =>
  act(async () => {
    root.render(createElement('div', null, createElement(ContextMenuHost, {}), createElement(FileViewer, {
      file, path, editors: [], revealLabel: 'Reveal', onReveal: unexpected, onOpenInEditor: unexpected,
      onClose: unexpected, onRetry: unexpected, onRefresh: unexpected, onOpenFile: unexpected, loading: false,
      error: null, currentFile: () => current, suspended: options.suspended,
      expectedWorkspace: options.expectedWorkspace ?? workspace,
      tabs: { tabs: { workspace, root: options.root ?? 'chat', paths: [path], active: path, closed: [] },
        isMac: false, overrides: {}, onAction: unexpected, onNew: unexpected },
    })));
  });

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.useFakeTimers();
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (this: HTMLElement) {
    return this.matches('.file-preview-table-scroll') ? new DOMRect(10, 10, 400, 240) :
      new DOMRect(30, this.matches('thead, th') ? 10 : 60, 100, 20);
  });
  current = true;
  notify.mockReset();
  unexpected.mockReset();
  unsubscribe = subscribeToasts(notify);
  writeText.mockReset().mockResolvedValue(undefined);
  execCommand.mockReset().mockReturnValue(true);
  readText.mockReset();
  vi.stubGlobal('navigator', Object.create(navigator, { clipboard: { value: { readText, writeText } } }));
  Object.defineProperty(document, 'execCommand', { configurable: true, value: execCommand });
  host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
});

afterEach(() => {
  unsubscribe();
  act(() => { hideContextMenu(); root.unmount(); });
  host.remove();
  document.getSelection()?.removeAllRanges();
  Reflect.deleteProperty(document, 'execCommand');
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  expect(readText).not.toHaveBeenCalled();
  expect(unexpected).not.toHaveBeenCalled();
});

async function selectGrid() {
  await menu(cell());
  await click(item('generic-select-all'));
  expect(document.activeElement).toBe(table());
  expect(table().hasAttribute('data-grid-selected')).toBe(true);
}

it('copies the mounted headers and rows in filter and sort order including ragged blanks', async () => {
  await viewer(csv('Name,Tier,Score\nAda,Alpha,20\nRey,Blue,5\nZoe,Alpha,11\nMeg,Alpha'));
  await click(element('[data-table-sort="0"]'));
  await fill('[data-table-filter]', 'Alpha');
  await selectGrid();
  await key(table(), 'F10', { shiftKey: true });
  expect(item('generic-copy').hasAttribute('disabled')).toBe(false);
  await click(item('generic-copy'));
  expect(writeText).toHaveBeenCalledExactlyOnceWith('Name\tTier\tScore\nAda\tAlpha\t20\nMeg\tAlpha\t\nZoe\tAlpha\t11');
  expect(element('.file-preview-table-copied').textContent).toBe('Selection copied.');
  expect(notify).not.toHaveBeenCalled();
  expect(execCommand).not.toHaveBeenCalled();
  expect(document.activeElement).toBe(table());
  const filter = element('[data-table-filter]') as HTMLInputElement;
  expect(filter.value).toBe('Alpha');
  filter.focus();
  const field = new KeyboardEvent('keydown', { key: 'a', metaKey: true, bubbles: true, cancelable: true });
  filter.dispatchEvent(field);
  expect(field.defaultPrevented).toBe(false);
  expect(document.activeElement).toBe(filter);
});

it('retains a reversed partial grid range, including intervening cells, and declines a new occurrence', async () => {
  await viewer();
  await selectGrid();
  const selection = document.getSelection()!;
  selection.setBaseAndExtent(cell(2, 2).firstChild!, 2, cell().firstChild!, 1);
  document.dispatchEvent(new Event('selectionchange'));
  expect(table().hasAttribute('data-grid-selected')).toBe(false);
  await menu(cell());
  await click(item('generic-copy'));
  expect(writeText).toHaveBeenCalledExactlyOnceWith('da\tAlpha\t20\nRey\tBl');
  expect(selection.anchorNode).toBe(cell(2, 2).firstChild);
  expect([selection.anchorOffset, selection.focusOffset]).toEqual([2, 1]);
  selection.selectAllChildren(cell(1, 2));
  await menu(cell(1, 2));
  selection.selectAllChildren(cell(3, 2));
  await click(item('generic-copy'));
  expect(writeText).toHaveBeenCalledTimes(1);
  expect(execCommand).not.toHaveBeenCalled();
});

it.each(['whole', 'substring', 'multiline'])('requires explicit approval for a %s formula selection', async mode => {
  const risky = mode === 'substring' ? 'Inert=2' : mode === 'multiline' ? 'line\n  ＋2' : ' =2';
  await viewer(csv('Name,Value\nA,"' + risky + '"'));
  const selection = document.getSelection()!;
  if (mode === 'substring') selection.setBaseAndExtent(cell(1, 2).firstChild!, 5, cell(1, 2).firstChild!, 7);
  else await selectGrid();
  await menu(cell());
  await click(item('generic-copy'));
  expect(document.activeElement).toBe(item('cancel'));
  expect(element('#table-selection-confirm').textContent).not.toContain(risky);
  expect(getContextMenuRequest()?.suppressTextActions).toBe(true);
  await key(item('cancel'), 'a', { metaKey: true });
  await key(item('cancel'), 'c', { ctrlKey: true });
  expect(document.activeElement).toBe(item('cancel'));
  await click(item('cancel'));
  expect(writeText).not.toHaveBeenCalled();
  await menu(cell());
  await click(item('generic-copy'));
  const pending = getContextMenuRequest()!.sections[0].items[1];
  await click(item('confirm-copy-selection'));
  await act(async () => pending.onSelect());
  expect(writeText).toHaveBeenCalledExactlyOnceWith(mode === 'substring' ? '=2' : 'Name\tValue\nA\t' + risky);
  expect(element('.file-preview-table-copied').textContent).toBe('Selection copied.');
  expect(notify).not.toHaveBeenCalled();
  expect(execCommand).not.toHaveBeenCalled();
});

it.each(['filter', 'sort', 'owner', 'replacement', 'selection', 'reread', 'closed'])(
  'rejects a pending grid confirmation after %s', async reason => {
    const file = csv('Name,Value\nA,=2\nB,1');
    await viewer(file);
    await selectGrid();
    await menu(cell());
    await click(item('generic-copy'));
    const confirm = item('confirm-copy-selection');
    expect(confirm).not.toBeNull();
    const pending = getContextMenuRequest()!.sections[0].items[1];
    if (reason === 'filter') await fill('[data-table-filter]', 'B');
    if (reason === 'sort') await click(element('[data-table-sort="0"]'));
    if (reason === 'owner') current = false;
    if (reason === 'replacement') cell().replaceWith(cell().cloneNode(true));
    if (reason === 'selection') document.getSelection()!.selectAllChildren(cell());
    if (reason === 'reread') await viewer({ ...file });
    if (reason === 'closed') await key(item('cancel'), 'Escape');
    await click(confirm);
    await act(async () => pending.onSelect());
    expect(writeText).not.toHaveBeenCalled();
    expect(execCommand).not.toHaveBeenCalled();
  },
);

it('rejects a stale or oversized cell without silently dropping that part of the grid', async () => {
  const file = csv('Name,Value\nA,' + '🦊'.repeat(8193));
  await viewer(file);
  await selectGrid();
  await menu(cell());
  expect(item('generic-copy').hasAttribute('disabled')).toBe(true);
  await key(item(), 'Escape');
  await viewer();
  await selectGrid();
  cell(2, 3).textContent = 'different';
  await menu(cell());
  expect(item('generic-copy').hasAttribute('disabled')).toBe(true);
  expect(writeText).not.toHaveBeenCalled();
  expect(execCommand).not.toHaveBeenCalled();
});

it('keeps a stale table selection out of the generic menu on an unrelated button', async () => {
  await viewer(csv('Title\n=2'));
  await selectGrid();
  const other = element('[data-refresh-file]');
  other.focus();
  // A WebView may leave the grid range in place on focus transfer.
  document.getSelection()!.selectAllChildren(table());
  await menu(other);
  expect(item('generic-copy').hasAttribute('disabled')).toBe(true);
  expect(writeText).not.toHaveBeenCalled();
  expect(execCommand).not.toHaveBeenCalled();
});

it('defers native menu confirmation only while the same selection and owner stay current', async () => {
  await viewer(csv('Title\n=2'));
  for (const transfer of [false, true]) {
    await selectGrid();
    await menu(cell());
    const request = getContextMenuRequest()!;
    await act(async () => {
      hideContextMenu();
      expect(request.textActions!.nativeCopy()).toBeUndefined();
      expect(getContextMenuRequest()).toBeNull();
      if (transfer) current = false;
      await Promise.resolve();
    });
    if (transfer) expect(getContextMenuRequest()).toBeNull();
    else {
      expect(document.activeElement).toBe(item('cancel'));
      await click(item('cancel'));
    }
  }
  expect(writeText).not.toHaveBeenCalled();
  expect(execCommand).not.toHaveBeenCalled();
});

it.each(['switch', 'cell', 'fallback focus'])('guards delayed grid fallback after %s', async change => {
  let reject!: () => void;
  writeText.mockReturnValue(new Promise((_resolve, no) => { reject = () => no(new Error('private')); }));
  await viewer();
  await selectGrid();
  await menu(cell());
  await click(item('generic-copy'));
  expect(writeText).toHaveBeenCalledExactlyOnceWith('Name\tTier\tScore\nAda\tAlpha\t20\nRey\tBlue\t5\nZoe\tAlpha\t11');
  const replace = () => cell().replaceWith(cell().cloneNode(true));
  if (change === 'switch') await viewer(source, { root: 'different' });
  if (change === 'cell') replace();
  if (change === 'fallback focus') document.addEventListener('focusin', replace, { once: true });
  try {
    await act(async () => reject());
    expect(execCommand).not.toHaveBeenCalled();
  } finally {
    document.removeEventListener('focusin', replace);
  }
});

it('copies a visible cell exactly once and retains selection, sorting, filtering and focus', async () => {
  await viewer();
  expect(element('td button, td [tabindex]')).toBeNull();
  await click(element('[data-table-sort="2"]'));
  await fill('[data-table-filter]', 'alpha');
  expect(cell().textContent).toBe('Zoe');
  const selection = document.getSelection()!;
  selection.setBaseAndExtent(cell().firstChild!, 3, cell().firstChild!, 1);
  await menu(cell());
  const saved = getContextMenuRequest()!.sections[0].items[0];
  expect(item().textContent).toBe('Copy cell text');
  expect(item('generic-copy')).not.toBeNull();
  expect(element('[data-context-menu]').textContent).not.toContain('Zoe');
  expect(writeText).not.toHaveBeenCalled();
  selection.removeAllRanges();
  await click(item());
  await act(async () => { await saved.onSelect(); });
  expect(writeText).toHaveBeenCalledExactlyOnceWith('Zoe');
  expect(execCommand).not.toHaveBeenCalled();
  expect(document.activeElement).toBe(table());
  expect(selection.toString()).toBe('oe');
  expect([selection.anchorOffset, selection.focusOffset]).toEqual([3, 1]);
  expect(element('th:last-child').getAttribute('aria-sort')).toBe('ascending');
  expect((element('[data-table-filter]') as HTMLInputElement).value).toBe('alpha');
  expect(notify).not.toHaveBeenCalled();
  expect(element('.file-preview-table-copied').textContent).toBe('Cell copied.');
  await act(async () => vi.advanceTimersByTime(1600));
  expect(element('.file-preview-table-copied').textContent).toBe('');
});

it('offers header, Find match and viewport keyboard menus without applying sort or losing Find', async () => {
  await viewer();
  const header = element('[data-table-sort="2"]');
  await key(header, 'F10', { shiftKey: true });
  await click(item());
  expect(header.closest('th')?.getAttribute('aria-sort')).toBe('none');
  expect(document.activeElement).toBe(header);
  await key(header, 'f', { ctrlKey: true });
  await fill('.file-find-bar input', 'alpha');
  await key(element('.file-find-bar input'), 'Enter');
  const trigger = element('[data-table-cell-actions]');
  expect(trigger.getAttribute('aria-label')).toContain('Visible row 3, column 2');
  await key(trigger, 'ContextMenu');
  await key(item(), 'Escape');
  expect(document.activeElement).toBe(trigger);
  await click(trigger);
  await click(item());
  expect(document.activeElement).toBe(trigger);
  await key(table(), 'F10', { shiftKey: true });
  await click(item());
  expect(writeText.mock.calls).toEqual([['Score'], ['Alpha'], ['Alpha']]);
  expect((element('.file-find-bar input') as HTMLInputElement).value).toBe('alpha');
});

it('requires a separate confirmation for a potentially active formula and defaults to Cancel', async () => {
  const literal = '  ＋1\n=2';
  await viewer(csv('Title\n"' + literal + '"'));
  await menu(cell());
  expect(item().textContent).toBe('Copy cell text…');
  await click(item());
  expect(document.activeElement).toBe(item('cancel'));
  expect(element('#table-cell-confirm').textContent).toContain('Spreadsheet formula risk');
  expect(element('#table-cell-confirm').textContent).not.toContain(literal);
  await click(item('cancel'));
  expect(document.activeElement).toBe(table());
  expect(writeText).not.toHaveBeenCalled();
  await menu(cell());
  await click(item());
  expect(writeText).not.toHaveBeenCalled();
  await click(item('confirm-copy-cell'));
  expect(writeText).toHaveBeenCalledExactlyOnceWith(literal);
});

it.each(['suspended', 'owner', 'workspace', 'new chat', 'reload', 'hidden', 'offscreen', 'edited',
  'filtered', 'sorted', 'replaced', 'dismissed'])('rejects a previously offered copy on %s', async change => {
  await viewer();
  await menu(cell());
  const old = item();
  expect(old).not.toBeNull();
  const saved = getContextMenuRequest()!.sections[0].items[0];
  if (change === 'suspended') await viewer(source, { suspended: true });
  if (change === 'owner') current = false;
  if (change === 'workspace') await viewer(source, { expectedWorkspace: 'D:/other' });
  if (change === 'new chat') await viewer(source, { root: 'other' });
  if (change === 'reload') await viewer(csv(source.content.replace('Ada', 'Rio')));
  if (change === 'hidden') table().hidden = true;
  if (change === 'offscreen') cell().getBoundingClientRect = () => new DOMRect(30, -1000, 100, 20);
  if (change === 'edited') cell().textContent = 'Injected';
  if (change === 'filtered') await fill('[data-table-filter]', 'Blue');
  if (change === 'sorted') await click(element('[data-table-sort="2"]'));
  if (change === 'replaced') cell().replaceWith(cell().cloneNode(true));
  if (change === 'dismissed') await key(old, 'Escape');
  await click(old);
  await act(async () => { hideContextMenu(); await saved.onSelect(); });
  expect(writeText).not.toHaveBeenCalled();
  expect(execCommand).not.toHaveBeenCalled();
  expect(notify).not.toHaveBeenCalled();
});

it('never offers a copy from a clipped file, no matching owner, blank or missing cell', async () => {
  await viewer({ ...source, truncated: true });
  await menu(cell());
  expect(item()).toBeNull();
  await viewer({ ...source, size: 3 });
  await menu(cell());
  expect(item()).toBeNull();
  await viewer(csv('Title,Name,Rank\nAda,'));
  for (const i of [2, 3]) {
    await menu(cell(1, i));
    expect(item()).toBeNull();
  }
  current = false;
  await menu(cell());
  expect(item()).toBeNull();
  expect(writeText).not.toHaveBeenCalled();
});

it('disables the action on oversized values and never copies the clipped prefix', async () => {
  await viewer(csv('Title\n' + '界'.repeat(12000)));
  await menu(cell());
  expect(item().textContent).toContain('32 KiB');
  expect(item().hasAttribute('disabled')).toBe(true);
  await click(item());
  expect(writeText).not.toHaveBeenCalled();
});

it('falls back using the literal decoded text, restoring focus and keeping errors private', async () => {
  const secret = 'private error message';
  writeText.mockRejectedValue(new Error(secret));
  const literal = 'e\u0301,\n"quoted"  ';
  await viewer(csv('Title\n"e\u0301,\r\n""quoted""  "'));
  let fallback: Element | null = null;
  execCommand.mockImplementation(() => {
    fallback = document.activeElement;
    return false;
  });
  await menu(cell());
  await click(item());
  expect(writeText).toHaveBeenCalledExactlyOnceWith(literal);
  expect(execCommand).toHaveBeenCalledExactlyOnceWith('copy');
  expect(fallback).toBeInstanceOf(HTMLTextAreaElement);
  expect(fallback).toHaveProperty('value', literal);
  expect(notify.mock.calls).toEqual([['error', 'Could not copy the cell.']]);
  expect(document.activeElement).toBe(table());
});

it.each(['owner', 'reload', 'focus', 'hide'])('rejects a delayed fallback after %s change', async change => {
  let reject!: () => void;
  writeText.mockReturnValue(new Promise((_resolve, no) => { reject = () => no(new Error('private')); }));
  await viewer();
  await menu(cell());
  await click(item());
  expect(writeText).toHaveBeenCalledExactlyOnceWith('Ada');
  if (change === 'owner') current = false;
  if (change === 'reload') await viewer(csv(source.content.replace('Ada', 'Rio')));
  if (change === 'focus') {
    element('[data-table-filter]').focus();
    table().focus();
  }
  if (change === 'hide') table().hidden = true;
  await act(async () => reject());
  expect(execCommand).not.toHaveBeenCalled();
  expect(notify.mock.calls.flat()).not.toContain('private');
});

const scroll = (target = table()) => act(async () => {
  target.dispatchEvent(new Event('scroll'));
});

it('retains both menu stages during the original delayed Find scroll only', async () => {
  await viewer(csv('Title\n=1'));
  await key(table(), 'f', { ctrlKey: true });
  await fill('.file-find-bar input', '=1');
  table().scrollTop = 48;
  const trigger = element('[data-table-cell-actions]');
  await key(trigger, 'F10', { shiftKey: true });
  await scroll();
  expect(document.activeElement).toBe(item());
  await click(item());
  await scroll();
  expect(document.activeElement).toBe(item('cancel'));
  table().scrollTop++;
  await scroll();
  expect(getContextMenuRequest()).toBeNull();
  expect(writeText).not.toHaveBeenCalled();
});

it.each(['owner', 'content', 'cell', 'anchor', 'horizontal', 'wheel', 'other element', 'other menu'])(
  'dismisses stale or unrelated menus on scroll (%s)', async cause => {
    await viewer();
    if (cause === 'other menu') await click(element('[data-open-in-menu]'));
    else await menu(cell());
    expect(getContextMenuRequest()).not.toBeNull();
    if (cause === 'owner') current = false;
    if (cause === 'content') cell().textContent = 'changed';
    if (cause === 'cell') cell().getBoundingClientRect = () => new DOMRect(30, 61, 100, 20);
    if (cause === 'anchor') table().getBoundingClientRect = () => new DOMRect(10, 11, 400, 240);
    if (cause === 'horizontal') table().scrollLeft++;
    if (cause === 'wheel') {
      await act(async () => { table().dispatchEvent(new WheelEvent('wheel', { deltaY: 5 })); });
    } else await scroll(cause === 'other element' ? element('[data-table-filter]') : table());
    expect(getContextMenuRequest()).toBeNull();
    expect(writeText).not.toHaveBeenCalled();
  },
);
