// @vitest-environment jsdom
import { act, createElement as h } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { FileViewer } from '../components/FileViewer';
import { ContextMenuHost, getContextMenuRequest, hideContextMenu } from '../components/ContextMenu';
import type { WorkspaceFileContent } from '../contract';
import { subscribeToasts } from '../lib/toastBus';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
const stat = vi.hoisted(() => vi.fn());
vi.mock('../contract', async original => ({ ...await original<typeof import('../contract')>(), workspaceFileStat: stat }));

const workspace = 'C:/Local/Work';
function csv(content: string): WorkspaceFileContent {
  return { path: 'data/例.csv', name: '例.csv', dir: 'data', extension: 'csv', binary: false, truncated: false,
    language: null, mtime_ms: 12, size: new TextEncoder().encode(content).length, content };
}
const file = csv('Name,Formula,Note,Empty\nZoe,=1+2,"a ""quoted"",value\nline",\nAda,@x,blank,\nB,1,2,\nC,2,3,\nD,3,4,');
let root: Root;
let host: HTMLElement;
let current: boolean;
let unsubscribe: () => void;
const writeText = vi.fn();
const exec = vi.fn();
const unexpected = vi.fn();
const notify = vi.fn();
const query = (selector: string) => document.querySelector<HTMLElement>(selector)!;
const area = () => query('.file-preview-table-scroll');
const action = () => query('[data-table-cell-copy]');
const cell = (index = 1) => query('tbody tr:first-child td:nth-child(' + index + ')');
const confirm = () => query('[data-menu-item="confirm-copy-cell"]');

async function viewer(source = file, suspended = false, scope = workspace) {
  await act(async () => root.render(h('div', null, h(ContextMenuHost, {}), h(FileViewer, {
    file: source, path: source.path, editors: [], revealLabel: 'Reveal', onReveal: unexpected, onOpenInEditor: unexpected,
    onClose: unexpected, onRetry: unexpected, onRefresh: unexpected, onOpenFile: unexpected, loading: false,
    error: null, currentFile: () => current, suspended, expectedWorkspace: scope,
    tabs: { tabs: { workspace, root: 'chat', paths: [source.path], active: source.path, closed: [] },
      isMac: false, overrides: {}, onAction: unexpected, onNew: unexpected },
  }))));
  if (area()) Object.defineProperties(area(), {
    clientWidth: { value: 400 }, offsetWidth: { value: 400 }, clientHeight: { value: 145 },
  });
}
const key = (target: HTMLElement, key: string, init?: KeyboardEventInit) => act(async () => {
  target.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init }));
});
const pointer = (el: HTMLElement, event: string, init?: PointerEventInit) => act(async () => {
  el.dispatchEvent(new PointerEvent(event, {
    bubbles: true, cancelable: true, pointerType: 'mouse', isPrimary: true, ...init,
  }));
});
const settle = () => act(async () => vi.advanceTimersByTime(140));
const hover = async (el: HTMLElement, init?: PointerEventInit) => {
  await pointer(el, 'pointerover', init);
  await settle();
};
const release = (el: HTMLElement) => act(async () => {
  el.dispatchEvent(new MouseEvent('click', { cancelable: true, bubbles: true, detail: 1 }));
});
const click = async (el: HTMLElement) => {
  await pointer(el, 'pointerdown');
  await release(el);
};

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.useFakeTimers();
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (this: HTMLElement) {
    if (this.matches('.file-preview-table-scroll')) return new DOMRect(10, 40, 400, 145);
    if (this.matches('.file-preview-table-wrap')) return new DOMRect(10, 10, 400, 175);
    if (this.matches('[data-table-cell-copy]')) {
      return new DOMRect(10 + parseFloat(this.style.left), 10 + parseFloat(this.style.top), 22, 22);
    }
    if (this instanceof HTMLTableCellElement && this.parentElement instanceof HTMLTableRowElement) {
      const row = this.parentElement.rowIndex;
      return new DOMRect(10 + this.cellIndex * 120 - area().scrollLeft, 40 + row * 32 - (row ? area().scrollTop : 0), 120, 32);
    }
    return new DOMRect(10, 40, 400, 32);
  });
  current = true;
  vi.clearAllMocks();
  unsubscribe = subscribeToasts(notify);
  writeText.mockReset().mockResolvedValue(undefined);
  exec.mockReturnValue(true);
  vi.stubGlobal('navigator', Object.create(navigator, { clipboard: { value: { readText: unexpected, writeText } } }));
  Object.defineProperty(document, 'execCommand', { configurable: true, value: exec });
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
  expect(unexpected).not.toHaveBeenCalled();
  expect(invoke).not.toHaveBeenCalled();
});

it('delegates one hover button, preserving selection and the original sorted decoded value', async () => {
  await viewer();
  expect(area().getAttribute('aria-keyshortcuts')).toBe('Enter');
  expect(query('td button, td [tabindex]')).toBeNull();
  await hover(cell(), { buttons: 1 });
  await hover(cell(), { pointerType: 'touch' });
  await hover(cell(4));
  expect(action()).toBeNull();
  await pointer(cell(), 'pointerover');
  expect(action()).toBeNull();
  await hover(cell(3));
  expect(host.querySelectorAll('[data-table-cell-copy]')).toHaveLength(1);
  expect(action().getAttribute('aria-label')).toBe('Copy cell text, row 1, column 3');
  expect(action().tabIndex).toBe(-1);
  const selection = document.getSelection()!;
  selection.setBaseAndExtent(cell().firstChild!, 3, cell().firstChild!, 1);
  await release(action());
  expect(writeText).not.toHaveBeenCalled();
  await click(action());
  expect(writeText).toHaveBeenCalledExactlyOnceWith('a "quoted",value\nline');
  expect([selection.anchorOffset, selection.focusOffset]).toEqual([3, 1]);
  expect(selection.toString()).toBe('oe');
  expect(document.activeElement).toBe(area());
  await act(async () => query('[data-table-sort="0"]').click());
  expect(action()).toBeNull();
  await hover(cell());
  await click(action());
  expect(writeText).toHaveBeenLastCalledWith('Ada');
  expect(stat).toHaveBeenCalledExactlyOnceWith(file.path, workspace);
});

it('uses one keyboard stop, scrolls within the table and returns focus without changing sort', async () => {
  await viewer();
  area().focus();
  await key(area(), 'Enter', { ctrlKey: true });
  await key(area(), 'Enter', { isComposing: true });
  expect(action()).toBeNull();
  await key(area(), 'Enter');
  expect(document.activeElement).toBe(action());
  expect(cell().hasAttribute('data-table-copy-active')).toBe(true);
  await hover(cell(2));
  await key(action(), 'Enter', { repeat: true });
  await key(action(), 'End');
  expect(action().getAttribute('aria-disabled')).toBe('true');
  expect(area().scrollLeft).toBe(80);
  await key(action(), ' ');
  expect(writeText).not.toHaveBeenCalled();
  await key(action(), 'ArrowUp');
  await key(action(), 'Enter');
  expect(writeText).toHaveBeenCalledExactlyOnceWith('Empty');
  expect(query('th:last-child').getAttribute('aria-sort')).toBe('none');
  await key(action(), 'Home');
  expect(area().scrollLeft).toBe(0);
  for (let i = 0; i < 5; i++) await key(action(), 'ArrowDown');
  expect(area().scrollTop).toBeGreaterThan(0);
  await key(action(), ' ');
  expect(writeText).toHaveBeenLastCalledWith('D');
  await key(action(), 'Escape');
  expect(document.activeElement).toBe(area());
  expect(action()).toBeNull();
  expect(query('[data-table-copy-active]')).toBeNull();
});

it('opens the keyboard cell menu for the actual current coordinate and keeps Select All on this page', async () => {
  await viewer();
  area().focus();
  await key(area(), 'Enter');
  await key(action(), 'ArrowRight');
  await key(action(), 'F10', { shiftKey: true });
  expect(query('[data-menu-item="copy-table-cell"]').textContent).toBe('Copy cell text…');
  expect(getContextMenuRequest()?.anchor).toBe(action());
  await act(async () => query('[data-menu-item="generic-select-all"]').click());
  expect(document.activeElement).toBe(area());
  expect(area().hasAttribute('data-grid-selected')).toBe(true);
  expect(document.getSelection()?.anchorNode).toBe(area());
  expect(document.getSelection()?.focusNode).toBe(area());
  expect(writeText).not.toHaveBeenCalled();
  expect(exec).not.toHaveBeenCalled();
});

it('confirms a literal formula before writing and invalidates confirmation when the owner changes', async () => {
  await viewer();
  await hover(cell(2));
  expect(action().getAttribute('aria-label')).toContain('Confirm literal copy');
  await click(action());
  expect(confirm()).toBeTruthy();
  expect(writeText).not.toHaveBeenCalled();
  await act(async () => confirm().click());
  expect(writeText).toHaveBeenCalledExactlyOnceWith('=1+2');
  area().focus();
  await key(area(), 'Enter');
  await key(action(), 'ArrowRight');
  await key(action(), 'Enter');
  const saved = getContextMenuRequest()!.sections[0].items[1];
  await viewer({ ...file, mtime_ms: 13 });
  expect(action()).toBeNull();
  expect(confirm()).toBeNull();
  await act(async () => { await saved.onSelect(); });
  expect(writeText).toHaveBeenCalledTimes(1);
});

it('rejects retired cells and cancels delayed hovers, pointer presses and timers on interruption', async () => {
  await viewer();
  await pointer(cell(), 'pointerover');
  await pointer(cell(), 'pointerdown');
  await settle();
  expect(action()).toBeNull();
  await hover(cell());
  await pointer(action(), 'pointerdown', { shiftKey: true });
  await release(action());
  await pointer(action(), 'pointerdown');
  area().scrollTop = 10;
  await release(action());
  await act(async () => { area().dispatchEvent(new Event('scroll')); });
  expect(action()).toBeNull();
  area().scrollTop = 0;
  await hover(cell());
  current = false;
  await click(action());
  current = true;
  await act(async () => { window.dispatchEvent(new Event('blur')); });
  expect(action()).toBeNull();
  await pointer(cell(), 'pointerover');
  await viewer(file, true);
  await settle();
  expect(action()).toBeNull();
  await viewer(file, false, 'C:/Other');
  await hover(cell());
  expect(action()).toBeNull();
  await viewer({ ...file, truncated: true });
  expect(area().hasAttribute('data-table-copy-ready')).toBe(false);
  expect(writeText).not.toHaveBeenCalled();
});

it('releases the keyboard cursor after the user dismisses confirmation outside the menu', async () => {
  await viewer();
  area().focus();
  await key(area(), 'Enter');
  await key(action(), 'ArrowRight');
  await key(action(), 'Enter');
  expect(confirm()).toBeTruthy();
  await pointer(query('[data-table-filter]'), 'pointerdown');
  expect(confirm()).toBeNull();
  expect(action()).toBeNull();
  await hover(cell());
  expect(action().getAttribute('aria-label')).toBe('Copy cell text, row 1, column 1');
  expect(writeText).not.toHaveBeenCalled();
});

it('keeps oversized and direction-changing text inert without exposing its contents in the action', async () => {
  await viewer(csv('Large,Mark\n' + '例'.repeat(12000) + ',untrusted\u202etext'));
  await hover(cell());
  expect(action().getAttribute('aria-label')).toBe('Cell exceeds 32 KiB, row 1, column 1');
  await click(action());
  await hover(cell(2));
  expect(action().getAttribute('aria-label')).toBe('Cannot copy cell, row 1, column 2');
  await click(action());
  expect(writeText).not.toHaveBeenCalled();
  expect(confirm()).toBeNull();
});

it('reports a denied copy and suppresses a stale async fallback after moving to another cell', async () => {
  await viewer();
  area().focus();
  await key(area(), 'Enter');
  writeText.mockRejectedValueOnce(new Error('private'));
  exec.mockReturnValue(false);
  await key(action(), 'Enter');
  expect(exec).toHaveBeenCalledExactlyOnceWith('copy');
  expect(notify).toHaveBeenCalledExactlyOnceWith('error', 'Could not copy the cell.');
  let reject!: (error: Error) => void;
  writeText.mockImplementationOnce(() => new Promise<void>((_, bad) => { reject = bad; }));
  await key(action(), 'Enter');
  await key(action(), 'ArrowRight');
  await key(action(), 'ArrowLeft');
  await act(async () => { reject(new Error('private')); });
  expect(exec).toHaveBeenCalledTimes(1);
  expect(notify).toHaveBeenCalledTimes(1);
  expect(document.activeElement).toBe(action());
});
