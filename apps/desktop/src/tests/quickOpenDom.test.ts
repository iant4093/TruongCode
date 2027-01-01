// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { getContextMenuRequest, hideContextMenu } from '../components/ContextMenu';
import { QuickOpen } from '../components/QuickOpen';
import type { WorkspaceFileMatch } from '../contract';
import type { FileTabs } from '../lib/fileTabs';
import { effectiveKeymap, type EffectiveKeymap } from '../lib/keymap';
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
const render = (
  initialScope: QuickOpenScope = 'workspace', watchTick = 0, files = tabs, recentFiles: WorkspaceFileMatch[] = [],
  getKeymap?: () => EffectiveKeymap,
  palette?: { owner: string; open: (mode: string) => void },
) =>
  act(async () => root.render(createElement(QuickOpen, {
    initialScope, watchTick, tabs: files, onChoose: choose, onReopen: reopen,
    recentFiles, getKeymap, palette, onInsertPath: insert,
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

it('keeps the latest range across search, open tabs and closed tabs without fetching again', async () => {
  await render();
  await type('app.ts#L2-L4');
  await tick(140);
  expect(search.mock.lastCall?.[0]).toBe('app.ts');
  expect(selected().getAttribute('aria-description')).toBe('Lines 2–4');
  await type('app.ts#L2-L9');
  await key('Enter');
  expect(choose).toHaveBeenLastCalledWith(workspaceRow, 2, undefined, undefined, 9);
  await key('Tab', { ctrlKey: true });
  await key('Enter');
  expect(choose).toHaveBeenLastCalledWith(expect.objectContaining({ path: 'a/app.ts' }), 2, 'open', undefined, 9);
  await key('Tab', { ctrlKey: true });
  await key('Enter');
  expect(choose).toHaveBeenLastCalledWith(expect.objectContaining({ path: 'archive/app.ts' }), 2, 'closed', undefined, 9);
  expect(search).toHaveBeenCalledOnce();
});

it('requires the exact workspace match for a pasted range and gives an exact literal priority', async () => {
  const original = { path: 'a/app.ts', name: 'app.ts', dir: 'a' };
  const literal = { path: 'a/app.ts#L2-L4', name: 'app.ts#L2-L4', dir: 'a' };
  search.mockResolvedValue([workspaceRow, original, literal]);
  await render();
  await type('/sample/a/app.ts#L2-L4');
  await tick(140);
  expect(rows()).toEqual([literal.path]);
  await key('Enter');
  expect(choose).toHaveBeenCalledExactlyOnceWith(literal);
  await type('/sample/a/app.ts#L2-L8');
  expect(rows()).toEqual([original.path]);
  await key('Enter');
  expect(choose).toHaveBeenLastCalledWith(original, 2, undefined, undefined, 8);
  await type('/outside/a/app.ts#L2-L8');
  await tick(140);
  await key('Enter');
  expect(choose).toHaveBeenCalledTimes(2);
  expect(search).toHaveBeenCalledOnce();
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

it.each(['column', 'refresh', 'workspace'])('retires a Quick Open scroll exemption and its action on %s change', async reason => {
  await render();
  await type('workspace.ts:2:5');
  await tick(120);
  const field = input();
  const row = selected();
  const list = row.parentElement!;
  field.getBoundingClientRect = () => new DOMRect(0, 0, 350, 30);
  list.getBoundingClientRect = () => new DOMRect(0, 60, 350, 280);
  row.getBoundingClientRect = () => new DOMRect(0, 76, 350, 34);
  await key('ContextMenu');
  const menu = getContextMenuRequest()!;
  const action = menu.sections.flatMap(section => section.items).find(item => item.id === 'file-open')!;
  expect(menu.sameFilePosition?.(list, field)).toBe(true);
  act(() => { hideContextMenu(); });
  if (reason === 'column') await type('workspace.ts:2:6');
  if (reason === 'refresh') await render('workspace', 1);
  if (reason === 'workspace') {
    await render('workspace', 0, { ...tabs, workspace: '/other' });
    await render();
  }
  await tick(120);
  expect(menu.sameFilePosition?.(list, field)).toBe(false);
  action.onSelect();
  expect(choose).not.toHaveBeenCalled();
});

it.each(['open', 'closed'] as const)('ties a keyboard menu to the exact %s file, leaving pointer scroll dismissal intact', async scope => {
  await render(scope);
  const row = selected();
  const list = row.parentElement!;
  input().getBoundingClientRect = () => new DOMRect(0, 0, 320, 30);
  list.getBoundingClientRect = () => new DOMRect(0, 60, 320, 240);
  row.getBoundingClientRect = () => new DOMRect(0, 90, 320, 34);
  await key('F10', { shiftKey: true });
  const same = getContextMenuRequest()!.sameFilePosition!;
  expect(same(list, input())).toBe(true);
  act(() => { hideContextMenu(); });
  await key('ArrowDown');
  expect(selected()).not.toBe(row);
  expect(same(list, input())).toBe(false);
  act(() => { row.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true })); });
  expect(getContextMenuRequest()?.menuId).toBe('quick-open-context-menu');
  expect(getContextMenuRequest()?.sameFilePosition).toBeUndefined();
  expect(search).not.toHaveBeenCalled();
  expect(choose).not.toHaveBeenCalled();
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

it.each(['resize', 'wheel', 'new scope'] as const)(
  'preserves the Quick Open row only for a list resize: %s', async reason => {
    let update!: () => void;
    vi.stubGlobal('ResizeObserver', class {
      constructor(readonly notify: () => void) {}
      observe(node: Element) { if (node.matches('[role=listbox]')) update = this.notify; }
      disconnect() {}
    });
    await render('open');
    const panel = selected().parentElement!;
    let height = 120;
    Object.defineProperty(panel, 'clientHeight', { get: () => height });
    panel.getBoundingClientRect = () => new DOMRect(0, 90, 320, height);
    const last = panel.lastElementChild as HTMLElement;
    last.getBoundingClientRect = () => new DOMRect(0, 90 + 180 - panel.scrollTop, 320, 30);
    panel.scrollTop = 90;
    await key('ArrowUp');
    expect(selected()).toBe(last);
    const previous = update;
    if (reason === 'new scope') await key('Tab', { ctrlKey: true });
    if (reason === 'wheel') panel.scrollTop = 0;
    height = 90;
    act(() => { previous(); });
    expect(choose).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(input());
    if (reason === 'new scope') {
      expect(scope()).toBe('closed');
      expect(selected().dataset.path).toBe(tabs.closed[0]);
      expect(panel.scrollTop).toBe(90);
    } else {
      await key('Enter');
      if (reason === 'wheel') {
        expect(selected()).toBeNull();
        expect(choose).not.toHaveBeenCalled();
        expect(panel.scrollTop).toBe(0);
      } else {
        expect(panel.scrollTop).toBe(120);
        expect(choose).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ path: tabs.paths.at(-1) }), undefined, 'open');
      }
    }
  },
);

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

it('looks up a copied path using only the relative file, keeps the original text and ignores fuzzy neighbors', async () => {
  const exact = { path: 'src/Case Name 雪.ts', name: 'Case Name 雪.ts', dir: 'src' };
  const full = '/sample/' + exact.path;
  const decoy = { path: 'old/' + exact.path, name: exact.name, dir: 'old/src' };
  search.mockResolvedValue([decoy, exact, workspaceRow]);
  await render();
  await type(full + ':9:4');
  await tick(140);
  expect(search).toHaveBeenCalledExactlyOnceWith(exact.path, 50,
    expect.objectContaining({ expectedWorkspace: tabs.workspace }));
  expect(rows()).toEqual([exact.path]);
  expect(input().value).toBe(full + ':9:4');
  expect(selected().getAttribute('aria-description')).toBe('Line 9, column 4');
  await type(full + '#L10C6');
  await tick(140);
  await key('Enter');
  expect(search).toHaveBeenCalledOnce();
  expect(choose).toHaveBeenCalledExactlyOnceWith(exact, 10, undefined, 6);
  await key('Enter', { shiftKey: true });
  expect(insert).toHaveBeenCalledExactlyOnceWith(exact.path);
  search.mockResolvedValue([decoy]);
  await render('workspace', 1);
  await tick(140);
  expect(rows()).toEqual([]);
  await key('Enter');
  await key('Enter', { shiftKey: true });
  expect(choose).toHaveBeenCalledOnce();
  expect(insert).toHaveBeenCalledOnce();
});

it('blocks invalid roots, traversal, controls and ambiguous separators without querying or showing recents', async () => {
  await render('workspace', 0, tabs, [workspaceRow]);
  for (const text of [
    '/sample-old/workspace.ts', '/sample/', '/sample/../workspace.ts', '/sample//workspace.ts',
    '/sample/./workspace.ts', '/sample/dir\\workspace.ts', '/sample/dir\u202eworkspace.ts', '/sample/dir\tworkspace.ts',
    '\u200b/sample/workspace.ts', '\u200e /sample/workspace.ts',
    '/sample/workspace.ts :2', '/sample/workspace.ts:1:0', 'C:\\outside\\workspace.ts', 'file:///sample/workspace.ts',
  ]) {
    await type(text);
    await tick(170);
    expect(rows(), text).toEqual([]);
    expect(host.querySelector('.quick-open-loading')).toBeNull();
    expect(host.querySelector('[data-reopen-file]')).toBeNull();
    await key('Enter');
    await key('Enter', { shiftKey: true });
  }
  expect(search).not.toHaveBeenCalled();
  expect(choose).not.toHaveBeenCalled();
  expect(insert).not.toHaveBeenCalled();
  await type('work');
  await tick(150);
  expect(rows()).toEqual([workspaceRow.path]);
});

it('honors literal #L names and rejects a stale match after a workspace switch', async () => {
  const guide = { path: 'guide', name: 'guide', dir: '' };
  const literal = { path: 'guide#L7', name: 'guide#L7', dir: '' };
  search.mockResolvedValue([guide, literal]);
  await render();
  await type('/sample/guide');
  await tick(150);
  expect(selected().dataset.path).toBe(guide.path);
  await type('/sample/guide#L7');
  await tick(150);
  expect(rows()).toEqual([literal.path]);
  expect(selected()?.dataset.path).toBe(literal.path);
  expect(selected().getAttribute('aria-description')).toBeNull();
  await key('Enter');
  expect(choose).toHaveBeenCalledExactlyOnceWith(literal);
  search.mockResolvedValue([guide]);
  await render('workspace', 1);
  await tick(150);
  expect(input().getAttribute('aria-activedescendant')).toBeNull();
  await key('Enter');
  expect(choose).toHaveBeenCalledOnce();
  let finish!: (value: WorkspaceFileMatch[]) => void;
  search.mockReturnValueOnce(new Promise<WorkspaceFileMatch[]>((resolve) => { finish = resolve; }));
  await type('/sample/workspace.ts');
  await tick(130);
  await render('workspace', 0, { ...tabs, workspace: '/switched' });
  expect(input().value).toBe('');
  await act(async () => { finish([workspaceRow]); });
  expect(rows()).toEqual([]);
  await key('Enter');
  expect(choose).toHaveBeenCalledOnce();
});

it('never inserts a tab-only path or searches the workspace while resolving a full local path', async () => {
  await render('open');
  await type('/sample/a/app.ts:2');
  expect(rows()).toEqual(['a/app.ts']);
  await key('Enter', { shiftKey: true });
  expect(insert).not.toHaveBeenCalled();
  await key('Enter');
  expect(choose).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ path: 'a/app.ts' }), 2, 'open');
  await key('Tab', { ctrlKey: true });
  expect(rows()).toEqual([]);
  await type('/sample/archive/app.ts#L7C2');
  await key('Enter');
  expect(choose).toHaveBeenLastCalledWith(expect.objectContaining({ path: 'archive/app.ts' }), 7, 'closed', 2);
  expect(search).not.toHaveBeenCalled();
});

it('rejects missing, duplicate, oversize and mislabeled full-path answers as file authorities', async () => {
  const other = { ...workspaceRow, path: 'src/workspace.ts', dir: 'src' };
  const noise = Array.from({ length: 50 }, (_, i) => ({ ...other, path: i + '/workspace.ts', dir: String(i) }));
  await render();
  await type('/sample/workspace.ts:3');
  for (const [i, answer] of [[], [other], [workspaceRow, workspaceRow], [workspaceRow, ...noise],
    [{ ...workspaceRow, name: 'other.ts' }]].entries()) {
    search.mockResolvedValue(answer);
    await render('workspace', i + 1);
    await tick(135);
    expect(rows()).toEqual([]);
    await key('Enter');
    await key('Enter', { shiftKey: true });
  }
  expect(choose).not.toHaveBeenCalled();
  expect(insert).not.toHaveBeenCalled();
  expect(open).not.toHaveBeenCalled();
  expect(reveal).not.toHaveBeenCalled();
});

it.each([false, true])('keeps a modified F10 binding separate from Quick Open file actions (Mac %s)', async isMac => {
  const keymap = effectiveKeymap({ quickOpen: ['Mod+Shift+F10'] }, isMac);
  await render('open', 0, tabs, [], () => keymap);
  const shortcut = { code: 'F10', shiftKey: true, metaKey: isMac, ctrlKey: !isMac };
  expect(await key('F10', { ...shortcut, repeat: true })).toBe(true);
  expect(dismiss).not.toHaveBeenCalled();
  expect(await key('F10', { ...shortcut, isComposing: true })).toBe(false);
  expect(await key('F10', { shiftKey: true, modifierAltGraph: true })).toBe(false);
  expect(getContextMenuRequest()).toBeNull();
  expect(dismiss).not.toHaveBeenCalled();
  expect(await key('F10', shortcut)).toBe(true);
  expect(dismiss).toHaveBeenCalledOnce();
  expect(choose).not.toHaveBeenCalled();
  expect(getContextMenuRequest()).toBeNull();
});

it.each([false, true])('dismisses with the live Quick Open shortcut only in the focused picker (Mac %s)', async isMac => {
  let current = effectiveKeymap({}, isMac);
  await render('closed', 0, tabs, [], () => current);
  await type('archive');
  const mod = { code: 'KeyP', ctrlKey: !isMac, metaKey: isMac };
  expect(await key('p', { ...mod, repeat: true })).toBe(true);
  expect(await key('Escape', { repeat: true })).toBe(true);
  expect(await key('p', { ...mod, isComposing: true })).toBe(false);
  expect(await key('p', { ...mod, ctrlKey: isMac, metaKey: !isMac })).toBe(false);
  expect(await key('Dead', mod)).toBe(false);
  await act(async () => { input().dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
  expect(await key('p', mod)).toBe(false);
  await act(async () => { input().dispatchEvent(new CompositionEvent('compositionend', { bubbles: true })); });
  await key('ContextMenu');
  expect(getContextMenuRequest()).not.toBeNull();
  expect(await key('p', mod)).toBe(false);
  act(() => { hideContextMenu(); });
  const foreign = document.createElement('div');
  foreign.setAttribute('aria-modal', 'true');
  host.append(foreign);
  expect(await key('p', mod)).toBe(false);
  foreign.remove();
  host.setAttribute('inert', '');
  expect(await key('p', mod)).toBe(false);
  host.removeAttribute('inert');
  const stale = new KeyboardEvent('keydown', { key: 'p', ...mod, cancelable: true, bubbles: true });
  await act(async () => { selected().dispatchEvent(stale); });
  expect(stale.defaultPrevented).toBe(false);
  expect(dismiss).not.toHaveBeenCalled();
  expect(await key('p', mod)).toBe(true);
  expect(dismiss).toHaveBeenCalledOnce();
  current = effectiveKeymap({ quickOpen: [] }, isMac);
  expect(await key('p', mod)).toBe(false);
  current = effectiveKeymap({ quickOpen: ['F2', 'F8'] }, isMac);
  expect(await key('p', mod)).toBe(false);
  expect(await key('F2', { repeat: true })).toBe(true);
  expect(dismiss).toHaveBeenCalledOnce();
  expect(await key('F8')).toBe(true);
  expect(dismiss).toHaveBeenCalledTimes(2);
  expect(input().value).toBe('archive');
  expect(scope()).toBe('closed');
  expect(choose).not.toHaveBeenCalled();
  expect(reopen).not.toHaveBeenCalled();
  expect(search).not.toHaveBeenCalled();
});

it('limits sequence continuations to the original Quick Open field, query, scope, workspace and bindings', async () => {
  const map = effectiveKeymap({ quickOpen: ['F2 F3 F4'], commandPalette: ['F2 F8', 'F7 F9'] }, false);
  let current = map;
  const mount = (watch = 0, files = tabs) => render('open', watch, files, [], () => current);
  const hint = () => host.querySelector('.shortcut-sequence-hint');
  await mount();
  await type('app');
  input().setSelectionRange(0, 2, 'backward');
  expect(await key('F7')).toBe(false);
  expect(hint()).toBeNull();
  expect(await key('F2')).toBe(true);
  expect(await key('F2', { repeat: true })).toBe(true);
  expect(hint()?.textContent).toContain('F3');
  expect(hint()?.textContent).not.toContain('F8');
  expect(await key('F8')).toBe(false);
  expect(hint()).toBeNull();
  for (const cancel of [
    () => key('Escape'),
    () => key('F3', { isComposing: true }),
    () => key('Tab', { ctrlKey: true }),
    () => type('app.ts'),
    () => mount(1),
    () => mount(1, { ...tabs, workspace: '/next' }),
    () => mount(1, { ...tabs, workspace: '/next', root: 'second' }),
    () => act(async () => { input().blur(); }),
    () => { current = effectiveKeymap({ quickOpen: [] }, false); },
  ]) {
    await act(async () => { input().focus(); });
    expect(await key('F2')).toBe(true);
    expect(hint()).not.toBeNull();
    await cancel();
    expect(await key('F3')).toBe(false);
    expect(await key('F4')).toBe(false);
    expect(hint()).toBeNull();
    expect(dismiss).not.toHaveBeenCalled();
  }
  current = map;
  await mount();
  expect(input().value).toBe('');
  await type('app.ts');
  input().setSelectionRange(0, 2, 'backward');
  expect(await key('F2')).toBe(true);
  expect(hint()?.textContent).toContain('F3');
  expect(await key('Escape')).toBe(true);
  expect(hint()).toBeNull();
  expect(dismiss).not.toHaveBeenCalled();
  for (const stroke of ['F2', 'F3', 'Backspace', 'F3', 'F4']) expect(await key(stroke), stroke).toBe(true);
  expect(hint()).toBeNull();
  expect(dismiss).toHaveBeenCalledOnce();
  expect([input().value, input().selectionStart, input().selectionEnd, input().selectionDirection])
    .toEqual(['app.ts', 0, 2, 'backward']);
  expect(choose).not.toHaveBeenCalled();
  expect(reopen).not.toHaveBeenCalled();
});

it.each([false, true])('offers search switching only in a focused standalone workspace picker (Mac %s)', async mac => {
  const change = vi.fn();
  const palette = { owner: 'chat', open: change };
  let current = effectiveKeymap({}, mac);
  await render('workspace', 0, tabs, [], () => current, palette);
  await type('app');
  input().setSelectionRange(0, 2, 'backward');
  const mod = { ctrlKey: !mac, metaKey: mac, code: 'KeyK' };
  const hint = mac ? 'Meta+K' : 'Control+K';
  expect(input().getAttribute('aria-keyshortcuts')).toContain(hint);
  expect(await key('k', { ...mod, repeat: true })).toBe(true);
  for (const extra of [{ isComposing: true }, { keyCode: 229 }, { modifierAltGraph: true }]) {
    expect(await key('k', { ...mod, ...extra })).toBe(false);
  }
  expect(await key('f', { ...mod, shiftKey: true, code: 'KeyF' })).toBe(false);
  const competing = document.createElement('div');
  competing.setAttribute('aria-modal', 'true');
  host.append(competing);
  expect(await key('k', mod)).toBe(false);
  competing.remove();
  const stale = current;
  current = effectiveKeymap({ commandPalette: ['F1'] }, mac);
  expect(await key('k', mod)).toBe(false);
  expect(await key('F1')).toBe(false);
  current = stale;
  await key('Tab');
  expect(document.activeElement).not.toBe(input());
  expect(await key('k', mod)).toBe(false);
  act(() => input().focus());
  for (const destination of ['open', 'closed']) {
    expect(await key('Tab', { ctrlKey: true })).toBe(true);
    expect(scope()).toBe(destination);
    expect(input().getAttribute('aria-keyshortcuts') || '').not.toContain(hint);
    expect(await key('k', mod)).toBe(false);
  }
  await key('Tab', { ctrlKey: true });
  expect(scope()).toBe('workspace');
  expect(change).not.toHaveBeenCalled();
  for (const [letter, shiftKey, to] of [
    ['k', false, 'all'], ['p', true, 'all'], ['k', true, 'commands'], ['o', false, 'quick'], ['o', true, 'projects'],
  ] as const) {
    expect(await key(letter, { ...mod, shiftKey, code: 'Key' + letter.toUpperCase() })).toBe(true);
    expect(change).toHaveBeenLastCalledWith(to);
  }
  expect(change).toHaveBeenCalledTimes(5);
  expect(dismiss).not.toHaveBeenCalled();
  expect(choose).not.toHaveBeenCalled();
  expect(reopen).not.toHaveBeenCalled();
});

it.each(['open', 'closed'] as const)('does not promote a %s file history picker into a global search', async origin => {
  const change = vi.fn();
  const map = effectiveKeymap({ searchCommands: ['F2 F4'] }, false);
  await render(origin, 0, tabs, [], () => map, { owner: 'chat', open: change });
  for (let i = 0; i < 3 && scope() !== 'workspace'; i++) await key('Tab', { ctrlKey: true });
  expect(scope()).toBe('workspace');
  expect(await key('k', { ctrlKey: true, code: 'KeyK' })).toBe(false);
  expect(await key('F2')).toBe(false);
  expect(host.querySelector('.shortcut-sequence-hint')).toBeNull();
  expect(change).not.toHaveBeenCalled();
  expect(document.activeElement).toBe(input());
});

it('keeps local dismissal prefixes exclusive and cancels a pending palette transfer on ownership change', async () => {
  const map = effectiveKeymap({
    quickOpen: ['F2 F3'], commandPalette: ['F2 F4', 'F7 F8'], searchCommands: ['F1'],
  }, false);
  const transfer = vi.fn();
  const show = (owner: string) => render('workspace', 0, tabs, [], () => map, { owner, open: transfer });
  const hint = () => host.querySelector('.shortcut-sequence-hint');
  await show('chat');
  expect(await key('F2')).toBe(true);
  expect(hint()?.textContent).toContain('F3');
  expect(hint()?.textContent).not.toContain('F4');
  expect(await key('F4')).toBe(false);
  expect(await key('F7')).toBe(true);
  expect(hint()?.textContent).toContain('F8');
  await show('another');
  expect(hint()).toBeNull();
  expect(await key('F8')).toBe(false);
  expect(await key('F7')).toBe(true);
  await type('other');
  expect(await key('F8')).toBe(false);
  expect(await key('F7')).toBe(true);
  expect(await key('Escape')).toBe(true);
  expect(hint()).toBeNull();
  expect(transfer).not.toHaveBeenCalled();
  expect(dismiss).not.toHaveBeenCalled();
  expect(await key('F7')).toBe(true);
  expect(await key('F8')).toBe(true);
  expect(await key('F1')).toBe(true);
  expect(transfer.mock.calls).toEqual([['all'], ['commands']]);
  expect(await key('F2')).toBe(true);
  expect(await key('F3')).toBe(true);
  expect(dismiss).toHaveBeenCalledOnce();
  expect(choose).not.toHaveBeenCalled();
});

const retryButton = () => host.querySelector<HTMLButtonElement>('.quick-open-error button')!;
async function failLookup() {
  search.mockRejectedValueOnce(new Error('Unavailable'));
  await render();
  await type('workspace.ts:12:5');
  await tick(120);
  input().setSelectionRange(1, 9, 'backward');
  expect(retryButton()?.textContent).toBe('Retry');
}

it.each(['Enter', ' ', 'pointer'])('returns to the exact search selection when retrying with %s', async trigger => {
  await failLookup();
  const button = retryButton();
  if (trigger !== 'pointer') {
    expect(await key('Tab', { shiftKey: true })).toBe(true);
    expect(document.activeElement).toBe(button);
    expect(await key(trigger)).toBe(false);
  } else {
    act(() => { button.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true })); });
  }
  act(() => {
    button.dispatchEvent(new MouseEvent('click', { bubbles: true, detail: trigger === 'pointer' ? 1 : 0 }));
  });
  expect(button.isConnected).toBe(false);
  expect(document.activeElement).toBe(input());
  expect([input().value, input().selectionStart, input().selectionEnd, input().selectionDirection])
    .toEqual(['workspace.ts:12:5', 1, 9, 'backward']);
  expect(await key('Enter')).toBe(true);
  expect(choose).not.toHaveBeenCalled();
  await tick(120);
  expect(search.mock.calls.map(([query, limit]) => [query, limit])).toEqual([['workspace.ts', 50], ['workspace.ts', 50]]);
  expect(input().getAttribute('aria-activedescendant')).toBe(selected().id);
  expect(selected().getAttribute('aria-description')).toBe('Line 12, column 5');
  expect(await key('Enter', { repeat: true })).toBe(true);
  expect(choose).not.toHaveBeenCalled();
  expect(await key('Enter')).toBe(true);
  expect(choose).toHaveBeenCalledExactlyOnceWith(workspaceRow, 12, undefined, 5);
});

it('retries another failure only after a new activation and honors a later focus change', async () => {
  await failLookup();
  search.mockRejectedValueOnce(new Error('Still unavailable'));
  act(() => { retryButton().focus(); });
  for (const init of [{ repeat: true }, { isComposing: true }, { keyCode: 229 }, { ctrlKey: true },
    { altKey: true }, { metaKey: true }, { shiftKey: true }]) {
    for (const stroke of ['Enter', ' ']) expect(await key(stroke, init)).toBe(true);
  }
  await tick(150);
  expect(search).toHaveBeenCalledOnce();
  act(() => { retryButton().click(); });
  await tick(120);
  expect(document.activeElement).toBe(input());
  expect(host.querySelector('[role=alert]')?.textContent).toContain('Still unavailable');
  expect(await key('Enter', { repeat: true })).toBe(true);
  expect(search).toHaveBeenCalledTimes(2);
  act(() => { retryButton().click(); });
  const clear = host.querySelector<HTMLButtonElement>('.quick-open-clear')!;
  act(() => { clear.focus(); });
  await tick(120);
  expect(document.activeElement).toBe(clear);
  expect(search).toHaveBeenCalledTimes(3);
  expect(rows()).toEqual(['workspace.ts']);
  expect(choose).not.toHaveBeenCalled();
});

it('ignores retired retry presses even when a line or scope returns to its original value', async () => {
  await failLookup();
  const button = retryButton();
  const press = () => act(() => { button.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true })); });
  const release = () => act(() => { button.dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 1 })); });
  press();
  await type('workspace.ts:7:2');
  await type('workspace.ts:12:5');
  expect(retryButton()).toBe(button);
  release();
  expect(retryButton()).toBe(button);
  press();
  const clear = host.querySelector<HTMLButtonElement>('.quick-open-clear')!;
  act(() => { clear.focus(); });
  release();
  expect(document.activeElement).toBe(clear);
  act(() => { input().focus(); });
  for (const attribute of ['inert', 'hidden', 'aria-hidden']) {
    button.setAttribute(attribute, 'true');
    act(() => button.click());
    button.removeAttribute(attribute);
  }
  const modal = document.createElement('div');
  modal.setAttribute('aria-modal', 'true');
  host.append(modal);
  act(() => button.click());
  modal.remove();
  input().readOnly = true;
  act(() => button.click());
  input().readOnly = false;
  await tick(160);
  expect(search).toHaveBeenCalledOnce();
  press();
  search.mockRejectedValueOnce(new Error('Another failure'));
  await key('Tab', { ctrlKey: true });
  await key('Tab', { ctrlKey: true, shiftKey: true });
  await tick(120);
  expect(button.isConnected).toBe(false);
  release();
  await tick(120);
  expect(search).toHaveBeenCalledTimes(2);
  expect(retryButton()).not.toBe(button);
  expect(choose).not.toHaveBeenCalled();
});

it('ignores a late retry after a query change or an owner change', async () => {
  await failLookup();
  let finish!: (rows: WorkspaceFileMatch[]) => void;
  const pause = () => search.mockReturnValueOnce(new Promise<WorkspaceFileMatch[]>(resolve => { finish = resolve; }));
  pause();
  act(() => { retryButton().click(); });
  await tick(120);
  expect(document.activeElement).toBe(input());
  search.mockRejectedValueOnce(new Error('New failure'));
  await type('another');
  await tick(120);
  await act(async () => finish([workspaceRow]));
  expect(rows()).toEqual([]);
  expect(host.querySelector('[role=alert]')?.textContent).toContain('New failure');
  pause();
  act(() => { retryButton().click(); });
  await tick(120);
  search.mockResolvedValueOnce([{ path: 'next.ts', name: 'next.ts', dir: '' }]);
  await render('workspace', 0, { ...tabs, workspace: '/new', root: 'next' });
  await tick();
  await act(async () => finish([workspaceRow]));
  expect(input().value).toBe('');
  expect(rows()).toEqual(['next.ts']);
  expect(choose).not.toHaveBeenCalled();
});
