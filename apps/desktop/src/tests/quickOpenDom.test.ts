// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { getContextMenuRequest, hideContextMenu } from '../components/ContextMenu';
import { QuickOpen } from '../components/QuickOpen';
import type { WorkspaceFileMatch } from '../contract';
import type { FileTabs } from '../lib/fileTabs';
import type { QuickOpenScope } from '../lib/quickOpen';

const search = vi.hoisted(() => vi.fn());
vi.mock('../contract', async (original) => ({
  ...await original<typeof import('../contract')>(), searchWorkspaceFiles: search,
}));

const tabs: FileTabs = {
  workspace: '/sample', root: 'root', active: 'a/app.ts',
  paths: ['a/app.ts', 'b/app.ts', 'lib/thing.js', 'test.ts', 'note.txt', 'guide', 'docs/readme.md'],
  closed: ['archive/readme.md', 'archive/app.ts', 'archive/app.test.ts', 'older.md'],
};
const workspaceRow = { path: 'workspace.ts', name: 'workspace.ts', dir: '' };
const choose = vi.fn();
const insert = vi.fn();
const reopen = vi.fn();
const dismiss = vi.fn();
const open = vi.fn();
const reveal = vi.fn();
const oldScroll = Element.prototype.scrollIntoView;
let host: HTMLDivElement;
let root: Root;
const tick = (time = 0) => act(async () => { await vi.advanceTimersByTimeAsync(time); });
const render = (initialScope: QuickOpenScope = 'workspace', watchTick = 0, files = tabs, recentFiles: WorkspaceFileMatch[] = []) =>
  act(async () => root.render(createElement(QuickOpen, {
    initialScope, watchTick, tabs: files, onChoose: choose, onReopen: reopen,
    recentFiles, onInsertPath: insert,
    matchesReopen: (e) => e.ctrlKey && e.shiftKey && e.key === 'T',
    reopenPath: files.closed[0], onDismiss: dismiss, editors: [], revealLabel: 'Reveal',
    onOpenInEditor: open, onReveal: reveal,
  })));
const input = () => host.querySelector<HTMLInputElement>('[role=combobox]')!;
const scope = () => host.querySelector<HTMLElement>('[data-file-scope]')!.dataset.fileScope;
const rows = () => [...host.querySelectorAll<HTMLElement>('[role=option]')].map((row) => row.dataset.path);
const selected = () => host.querySelector<HTMLElement>('[aria-selected=true]')!;
const key = async (key: string, init: KeyboardEventInit = {}) => {
  const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init });
  await act(async () => { (document.activeElement ?? input()).dispatchEvent(event); });
  return event.defaultPrevented;
};
const type = (text: string) => act(async () => {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input(), text);
  input().dispatchEvent(new Event('input', { bubbles: true }));
});

beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  Element.prototype.scrollIntoView = vi.fn();
  vi.clearAllMocks();
  search.mockReset().mockResolvedValue([workspaceRow]);
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});
afterEach(() => {
  act(() => {
    hideContextMenu();
    root.unmount();
  });
  host.remove();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  Element.prototype.scrollIntoView = oldScroll;
});

it('ignores slow workspace results in local scopes, preserves the query and refreshes on return', async () => {
  let receive!: (value: WorkspaceFileMatch[]) => void;
  search.mockReturnValueOnce(new Promise<WorkspaceFileMatch[]>((resolve) => { receive = resolve; }));
  await render();
  await tick();
  const consumer = search.mock.calls[0][2].request.consumer;
  expect(consumer).toMatch(/^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/);
  expect(search).toHaveBeenCalledExactlyOnceWith('', 50, {
    expectedWorkspace: tabs.workspace, request: { consumer, sequence: 1 },
  });
  expect(await key('Tab', { ctrlKey: true })).toBe(true);
  expect(scope()).toBe('open');
  expect(rows()).toEqual(tabs.paths);
  expect(document.activeElement).toBe(input());
  await type('app.ts#L8');
  await key('ArrowDown');
  expect(selected().dataset.path).toBe('b/app.ts');
  expect(input().getAttribute('aria-activedescendant')).toBe(selected().id);
  await act(async () => receive([workspaceRow]));
  await render('workspace', 7);
  await tick(200);
  expect(rows()).toEqual(['a/app.ts', 'b/app.ts']);
  expect(selected().dataset.path).toBe('b/app.ts');
  expect(search).toHaveBeenCalledOnce();
  await key('Tab', { ctrlKey: true });
  expect(scope()).toBe('closed');
  expect(input().value).toBe('app.ts#L8');
  expect(rows()).toEqual(['archive/app.ts']);
  await key('Enter');
  expect(choose).toHaveBeenCalledExactlyOnceWith(
    { path: 'archive/app.ts', name: 'app.ts', dir: 'archive' }, 8, 'closed',
  );
  await key('Tab', { ctrlKey: true });
  expect(scope()).toBe('workspace');
  await key('Enter');
  expect(choose).toHaveBeenCalledOnce();
  await tick(120);
  expect(search).toHaveBeenLastCalledWith('app.ts', 50, {
    expectedWorkspace: tabs.workspace, request: { consumer, sequence: 2 },
  });
  expect(rows()).toEqual(['workspace.ts']);
});

it('updates the point without another search and carries the chosen tab scope', async () => {
  await render();
  await type('app.ts:12:5');
  await tick(120);
  expect(search.mock.lastCall?.[0]).toBe('app.ts');
  expect(selected().getAttribute('aria-description')).toBe('Line 12, column 5');
  await type('app.ts#L12C6');
  await tick(120);
  expect(search).toHaveBeenCalledOnce();
  await key('Enter');
  expect(choose).toHaveBeenLastCalledWith(workspaceRow, 12, undefined, 6);
  await key('Tab', { ctrlKey: true });
  await key('Enter');
  expect(choose).toHaveBeenLastCalledWith(expect.objectContaining({ path: 'a/app.ts' }), 12, 'open', 6);
  await key('Tab', { ctrlKey: true });
  await key('Enter');
  expect(choose).toHaveBeenLastCalledWith(expect.objectContaining({ path: 'archive/app.ts' }), 12, 'closed', 6);
  expect(search).toHaveBeenCalledOnce();
});

it('keeps an exact literal open file addressable, with or without a following line number', async () => {
  await render('open', 0, { ...tabs, paths: [...tabs.paths, 'a/app.ts:2:3', 'a/app.ts#L2C3'] });
  for (const path of ['a/app.ts:2:3', 'a/app.ts#L2C3']) {
    await type(path);
    expect(rows()).toEqual([path]);
    expect(selected().getAttribute('aria-description')).toBeNull();
    await key('Enter');
    expect(choose).toHaveBeenLastCalledWith(expect.objectContaining({ path }), undefined, 'open');
    await type(path + '#L4');
    await key('Enter');
    expect(choose).toHaveBeenLastCalledWith(expect.objectContaining({ path }), 4, 'open');
  }
  expect(search).not.toHaveBeenCalled();
});

it('keeps the selected scope available during native failure and handles wrap, IME, reopen and Escape', async () => {
  search.mockRejectedValueOnce(new Error('Unavailable'));
  await render();
  await tick();
  expect(host.querySelector('[role=alert]')).toBeTruthy();
  expect(await key('Tab', { ctrlKey: true, isComposing: true })).toBe(false);
  await key('Tab', { ctrlKey: true, repeat: true });
  expect(scope()).toBe('workspace');
  await key('Tab', { ctrlKey: true, shiftKey: true });
  expect(scope()).toBe('closed');
  expect(host.querySelector('[role=alert]')).toBeNull();
  await key('ArrowUp');
  expect(selected().dataset.path).toBe('older.md');
  await key('T', { ctrlKey: true, shiftKey: true });
  expect(reopen).toHaveBeenCalledOnce();
  expect(choose).not.toHaveBeenCalled();
  await key('Escape');
  expect(dismiss).toHaveBeenCalledOnce();
});

it('does not search the workspace for empty lists and keeps feedback and clear actions local', async () => {
  await render('closed', 0, { ...tabs, closed: [] });
  expect(host.textContent).toContain('No recently closed files in this chat.');
  await type('private draft');
  expect(rows()).toEqual([]);
  expect(input().hasAttribute('aria-activedescendant')).toBe(false);
  await key('Enter');
  expect(choose).not.toHaveBeenCalled();
  await act(async () => host.querySelector<HTMLButtonElement>('.quick-open-clear')!.click());
  expect(input().value).toBe('');
  expect(document.activeElement).toBe(input());
  await act(async () => host.querySelectorAll<HTMLButtonElement>('.quick-open-scopes button')[1].click());
  expect(rows()).toHaveLength(7);
  expect(host.querySelector('.quick-open-scopes [aria-pressed=true]')!.textContent).toBe('Open files (7)');
  await tick(300);
  expect(search).not.toHaveBeenCalled();
});

it('retires an old point when only the column changes in a keyboard menu', async () => {
  await render('open');
  await type('a/app.ts:2:5');
  await key('ContextMenu');
  const action = getContextMenuRequest()?.sections.flatMap(section => section.items).find(item => item.id === 'file-open');
  expect(action).toBeDefined();
  act(() => { hideContextMenu(); });
  await type('a/app.ts:2:6');
  action!.onSelect();
  expect(choose).not.toHaveBeenCalled();
  await key('Enter');
  expect(choose).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ path: 'a/app.ts' }), 2, 'open', 6);
});

it('rejects detached context actions even when the same path still appears for a different line', async () => {
  await render('open');
  await type('a/app.ts:4');
  await act(async () => {
    selected().dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
  });
  const actions = getContextMenuRequest()!.sections.flatMap((section) => section.items);
  expect(actions.map((item) => item.id)).toEqual(expect.arrayContaining(['file-open', 'file-open-editor', 'file-reveal']));
  expect(await key('Escape')).toBe(false);
  expect(dismiss).not.toHaveBeenCalled();
  await act(async () => { hideContextMenu(); });
  await type('a/app.ts:12');
  for (const action of actions) action.onSelect();
  expect(choose).not.toHaveBeenCalled();
  expect(open).not.toHaveBeenCalled();
  expect(reveal).not.toHaveBeenCalled();
  await key('Enter');
  expect(choose).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ path: 'a/app.ts' }), 12, 'open');
});

const match = (dir: string) => ({ dir, name: 'main.ts', path: dir + '/main.ts' });

it('offers Shift+Enter on a live workspace path and preserves normal line and column navigation', async () => {
  const row = match('shared/雪 day');
  search.mockResolvedValueOnce([match('other'), row]);
  await render();
  await type('main.ts:12:2');
  await tick(120);
  await key('ArrowDown');
  expect(selected().dataset.path).toBe(row.path);
  expect(input().getAttribute('aria-keyshortcuts')).toBe('Shift+Enter Shift+F10');
  expect(host.querySelector('.quick-open-footer')?.textContent).toContain('Shift+Enter');
  for (const init of [{ repeat: true }, { ctrlKey: true }, { metaKey: true }, { altKey: true },
    { keyCode: 229 }, { isComposing: true }]) await key('Enter', { shiftKey: true, ...init });
  await act(async () => { input().dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
  await key('Enter', { shiftKey: true });
  await act(async () => { input().dispatchEvent(new CompositionEvent('compositionend', { bubbles: true })); });
  expect(insert).not.toHaveBeenCalled();
  expect(await key('Enter', { shiftKey: true })).toBe(true);
  expect(insert).toHaveBeenCalledExactlyOnceWith(row.path);
  expect(choose).not.toHaveBeenCalled();
  expect(search).toHaveBeenCalledTimes(1);
  await key('Enter');
  expect(choose).toHaveBeenCalledExactlyOnceWith(row, 12, undefined, 2);
});

it('never inserts an unlisted recent name, stale response, hidden row or tab-only suggestion', async () => {
  const row = match('src');
  await render('workspace', 0, tabs, [row]);
  await tick();
  expect(selected().dataset.path).toBe(row.path);
  expect(input().getAttribute('aria-keyshortcuts')).toBe('Shift+F10');
  await key('Enter', { shiftKey: true });
  await key('ArrowDown');
  const item = selected();
  item.hidden = true;
  await key('Enter', { shiftKey: true });
  item.hidden = false;
  item.dataset.path = 'mismatch';
  await key('Enter', { shiftKey: true });
  item.dataset.path = workspaceRow.path;
  await render('workspace', 1);
  await key('Enter', { shiftKey: true });
  for (const local of ['open', 'closed']) {
    await key('Tab', { ctrlKey: true });
    expect(scope()).toBe(local);
    expect(input().getAttribute('aria-keyshortcuts')).toBe('Shift+F10');
    await key('Enter', { shiftKey: true });
  }
  expect(insert).not.toHaveBeenCalled();
  expect(choose).not.toHaveBeenCalled();
  expect(search).toHaveBeenCalledTimes(1);
});

it('keeps the selected result through a watcher reorder and a line-only edit, then retires a missing path', async () => {
  const a = match('a');
  const b = match('shared/雪');
  const c = match('lib');
  search.mockResolvedValueOnce([a, b, c]).mockResolvedValueOnce([c, a, b])
    .mockResolvedValueOnce([c, a]).mockResolvedValueOnce([c, a, b]);
  await render();
  await type('main.ts:3:4');
  await tick(120);
  await key('ArrowDown');
  expect(selected().dataset.path).toBe(b.path);
  await render('workspace', 1);
  expect(rows()).toEqual([]);
  await key('Enter');
  expect(choose).not.toHaveBeenCalled();
  await tick(120);
  expect(selected().dataset.path).toBe(b.path);
  await type('main.ts:7:5');
  expect(selected().dataset.path).toBe(b.path);
  expect(selected().getAttribute('aria-description')).toBe('Line 7, column 5');
  expect(search).toHaveBeenCalledTimes(2);
  await key('Enter', { repeat: true });
  expect(choose).not.toHaveBeenCalled();
  await key('Enter');
  expect(choose).toHaveBeenCalledExactlyOnceWith(b, 7, undefined, 5);
  choose.mockClear();
  for (const tickId of [2, 3]) {
    await render('workspace', tickId);
    await tick(120);
    expect(host.textContent).toContain('Use arrows to select a file');
    expect(input().hasAttribute('aria-activedescendant')).toBe(false);
    await key('Enter');
    await key('F10', { shiftKey: true });
    expect(choose).not.toHaveBeenCalled();
    expect(getContextMenuRequest()).toBeNull();
  }
  await key('ArrowDown');
  await key('Enter');
  expect(choose).toHaveBeenCalledExactlyOnceWith(c, 7, undefined, 5);
});

it('retires even an implicitly selected result on a removed local tab until a fresh gesture', async () => {
  await render('open');
  const updated = { ...tabs, active: 'b/app.ts', paths: tabs.paths.slice(1) };
  await render('open', 1, updated);
  expect(selected()).toBeNull();
  await key('Enter');
  expect(choose).not.toHaveBeenCalled();
  await key('PageUp');
  expect(selected().dataset.path).toBe('b/app.ts');
  await key('PageDown');
  expect(selected().dataset.path).toBe(tabs.paths.at(-1));
  await key('Enter');
  expect(choose).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ path: tabs.paths.at(-1) }), undefined, 'open');
  expect(search).not.toHaveBeenCalled();
});

it('clears a prior project query, menu and action on A → B → A without leaking the old filter', async () => {
  await render();
  await type('private');
  await tick(120);
  await key('ContextMenu');
  const action = getContextMenuRequest()?.sections.flatMap(section => section.items).find(item => item.id === 'file-open');
  expect(action).toBeDefined();
  act(() => { hideContextMenu(); });
  for (const project of [{ ...tabs, workspace: '/other' }, tabs]) {
    await render('workspace', 0, project);
    expect(input().value).toBe('');
    await tick();
    expect(search.mock.lastCall?.[0]).toBe('');
    expect(search.mock.lastCall?.[2].expectedWorkspace).toBe(project.workspace);
  }
  action!.onSelect();
  expect(choose).not.toHaveBeenCalled();
});

it('blocks a wheel-hidden target before scroll delivery and preserves pointer selection', async () => {
  await render('open');
  const first = selected();
  const list = first.parentElement!;
  list.getBoundingClientRect = () => new DOMRect(0, 100, 320, 180);
  first.getBoundingClientRect = () => new DOMRect(0, 0, 320, 32);
  await key('Enter');
  expect(selected()).toBeNull();
  expect(choose).not.toHaveBeenCalled();
  await key('ContextMenu');
  expect(getContextMenuRequest()).toBeNull();
  const other = host.querySelector<HTMLElement>('[data-path="b/app.ts"]')!;
  await act(async () => other.click());
  expect(choose).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ path: 'b/app.ts' }), undefined, 'open');
});

it('rejects invalid search results and ignores navigation behind another focused control', async () => {
  search.mockResolvedValueOnce([{ ...workspaceRow, name: 'unrelated' }]);
  await render();
  await tick();
  expect(host.querySelector('[role=alert]')?.textContent).toContain('could not be verified');
  expect(rows()).toEqual([]);
  await key('Enter');
  await key('Tab', { ctrlKey: true });
  expect(scope()).toBe('open');
  const overlay = document.createElement('input');
  host.append(overlay);
  overlay.focus();
  expect(await key('ArrowUp')).toBe(false);
  expect(await key('Enter')).toBe(false);
  expect(await key('Escape')).toBe(false);
  expect(choose).not.toHaveBeenCalled();
  expect(dismiss).not.toHaveBeenCalled();
  expect(document.activeElement).toBe(overlay);
});
