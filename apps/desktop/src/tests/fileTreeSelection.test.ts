// @vitest-environment jsdom
import { act, createElement, createRef, type ComponentProps } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { FileTreeFilter } from '../components/FileTreeFilter';
import { FilesPanel } from '../components/FilesPanel';
import { listWorkspaceTree, searchWorkspaceFiles, type WorkspaceFileMatch } from '../contract';

vi.mock('../contract', async (actual) => ({
  ...await actual<typeof import('../contract')>(), searchWorkspaceFiles: vi.fn(), listWorkspaceTree: vi.fn(),
}));

const field = createRef<HTMLInputElement>();
const open = vi.fn();
const menu = vi.fn();
const insert = vi.fn();
const row = (dir: string, name = 'notes.ts') => ({ dir, name, path: dir + '/' + name });
const first = row('app');
const second = row('shared/雪');
const other = row('test');
const selected = () => host.querySelector<HTMLElement>('[aria-selected=true]')?.dataset.filterPath;
const options = () => [...host.querySelectorAll<HTMLElement>('[role=option]')];
let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.resetAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

async function render(watchTick: number, files: WorkspaceFileMatch[], overrides: Partial<ComponentProps<typeof FileTreeFilter>> = {}) {
  vi.mocked(searchWorkspaceFiles).mockResolvedValueOnce(files);
  await act(async () => root.render(createElement(FileTreeFilter, {
    open: true, workspace: '/project', value: 'notes', activePath: null,
    watchTick, refreshTick: 0, inputRef: field, onChange: vi.fn(), onRefresh: vi.fn(),
    onOpenFile: open, onMenu: menu,
    prepareMention: (_, __, path) => ({ card: host, current: () => true, insert: () => insert(path) }),
    ...overrides,
  })));
  await act(async () => { await vi.advanceTimersByTimeAsync(120); });
  act(() => field.current!.focus());
}

function key(key: string, options: KeyboardEventInit = {}) {
  const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...options });
  act(() => { field.current!.dispatchEvent(event); });
  return event.defaultPrevented;
}

function safe() {
  expect(open).not.toHaveBeenCalled();
  expect(insert).not.toHaveBeenCalled();
  expect(menu).not.toHaveBeenCalled();
}

function actions() {
  key('Enter');
  key('Enter', { shiftKey: true });
  key('F10', { shiftKey: true });
  key('ContextMenu');
}

it('keeps implicit and explicit selections by full path across live reordering', async () => {
  await render(0, [first, second, other]);
  await render(1, [other, first, second]);
  expect(selected()).toBe(first.path);
  key('ArrowDown');
  await render(2, [second, other, first]);
  expect(selected()).toBe(second.path);
  key('F10', { shiftKey: true });
  expect(menu.mock.calls[0][1]).toBe(second);
  expect(menu.mock.calls[0][3]).toBe(options()[0]);
  key('Enter', { shiftKey: true });
  expect(insert).toHaveBeenCalledExactlyOnceWith(second.path);
  expect(open).not.toHaveBeenCalled();
});

it('does not transfer commands on withdrawal or resurrect selection when the old path reappears', async () => {
  await render(0, [first, second]);
  key('ArrowDown');
  await render(1, [other]);
  expect(field.current!.hasAttribute('aria-activedescendant')).toBe(false);
  expect(host.textContent).toContain('Use arrows');
  actions();
  await render(2, [other, second]);
  actions();
  safe();
  key('ArrowDown');
  expect(selected()).toBe(other.path);
  key('Enter');
  expect(open).toHaveBeenCalledExactlyOnceWith(other.path);
  await render(3, [first], { value: 'app' });
  expect(selected()).toBe(first.path);
});

it.each(['resize', 'early key', 'manual', 'hidden', 'replacement'] as const)(
  'keeps only the visible, current filter choice when the viewport shrinks: %s', async reason => {
    const active = new Set<() => void>();
    vi.stubGlobal('ResizeObserver', class {
      constructor(readonly update: () => void) {}
      observe(node: Element) { if (node.matches('.files-filter-results')) active.add(this.update); }
      disconnect() { active.delete(this.update); }
    });
    const files = [first, second, other, row('last')];
    await render(0, files);
    const panel = host.querySelector<HTMLElement>('[role=listbox]')!;
    let height = 90;
    Object.defineProperty(panel, 'clientHeight', { get: () => height });
    panel.getBoundingClientRect = () => new DOMRect(0, 40, 300, height * 1.25);
    options().forEach((item, i) => {
      item.getBoundingClientRect = () => new DOMRect(0, 40 + (i * 30 - panel.scrollTop) * 1.25, 300, 37.5);
    });
    panel.scrollTop = 30;
    key('ArrowUp');
    expect(selected()).toBe(files[3].path);
    expect(active.size).toBe(1);
    const notify = [...active][0];
    if (reason === 'replacement') {
      await render(1, [first, second]);
      expect(active.size).toBe(0);
      expect(selected()).toBeUndefined();
    }
    if (reason === 'manual') panel.scrollTop = 0;
    if (reason === 'hidden') {
      panel.hidden = true;
      act(() => { notify(); });
      panel.hidden = false;
    }
    height = 60;
    if (reason !== 'early key') act(() => { notify(); });
    safe();
    if (reason === 'resize' || reason === 'early key') {
      key('Enter');
      expect(open).toHaveBeenCalledExactlyOnceWith(files[3].path);
      expect(panel.scrollTop).toBe(60);
      expect(selected()).toBe(files[3].path);
      expect(document.activeElement).toBe(field.current);
    } else {
      actions();
      expect(panel.scrollTop).toBe(reason === 'manual' ? 0 : 30);
      expect(selected()).toBeUndefined();
      safe();
    }
  },
);

it('keeps a stationary pointer inert after wheel scrolling, then selects a visible row and pages', async () => {
  const files = Array.from({ length: 10 }, (_, i) => row('app-' + i));
  await render(0, files);
  const panel = host.querySelector<HTMLElement>('[role=listbox]')!;
  const items = options();
  panel.getBoundingClientRect = () => new DOMRect(0, 40, 300, 90);
  items.forEach((item, i) => {
    Object.defineProperty(item, 'offsetTop', { value: i * 30 });
    item.getBoundingClientRect = () => new DOMRect(0, 40 + i * 30 - panel.scrollTop, 300, 30);
  });
  function hover(i: number, clientX: number) {
    act(() => { items[i].dispatchEvent(new MouseEvent('mousemove', { bubbles: true, clientX, clientY: 60 })); });
  }
  hover(0, 12);
  panel.scrollTop = 120;
  act(() => { panel.dispatchEvent(new Event('scroll')); });
  hover(4, 12);
  expect(selected()).toBeUndefined();
  actions();
  safe();
  key('ArrowDown');
  expect(selected()).toBe(files[4].path);
  key('PageDown');
  expect(selected()).toBe(files[6].path);
  expect(panel.scrollTop).toBe(180);
  key('PageUp');
  expect(selected()).toBe(files[4].path);
  expect(panel.scrollTop).toBe(120);
  hover(5, 15);
  expect(selected()).toBe(files[5].path);
  expect(document.activeElement).toBe(field.current);
  panel.scrollTop = 0;
  actions(); // Even before a scroll event reaches React.
  safe();
  act(() => { items[1].click(); });
  expect(open).toHaveBeenCalledExactlyOnceWith(files[1].path);
});

it('ignores retired input, inactive owners, held keys, composition and modified navigation', async () => {
  let current = false;
  await render(0, [first, second], { current: () => current });
  actions();
  act(() => { options()[0].click(); });
  current = true;
  expect(key('PageDown', { metaKey: true })).toBe(false);
  expect(key('PageUp', { altKey: true })).toBe(false);
  key('Enter', { isComposing: true });
  key('Enter', { repeat: true });
  key('F10', { shiftKey: true, repeat: true });
  field.current!.value = 'another';
  actions();
  safe();
});

it('does not promote a result under a press to a fresh click after a new answer', async () => {
  await render(0, [first, second], { prepareMention: undefined });
  const old = options()[0];
  act(() => { old.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true })); });
  await render(1, [second, first], { prepareMention: undefined });
  expect(options()[1]).toBe(old);
  act(() => { old.dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 1 })); });
  safe();
  act(() => {
    old.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true }));
    old.dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 1 }));
  });
  expect(open).toHaveBeenCalledExactlyOnceWith(first.path);
});

it('rejects ambiguous, mislabeled, nonrelative and oversized result lists', async () => {
  const invalid = [[first, first], [{ ...first, name: 'fake' }], [row('../other')],
    Array.from({ length: 51 }, (_, i) => row('f' + i))];
  for (const [tick, rows] of invalid.entries()) {
    await render(tick, rows);
    expect(options()).toHaveLength(0);
    expect(host.querySelector('[role=alert]')?.textContent).toContain('could not be verified');
    actions();
  }
  safe();
});

it('clears a shared dock filter on a same-project chat change without reissuing the old query', async () => {
  vi.mocked(listWorkspaceTree).mockResolvedValue({ files: [first], limit: 2000, truncated: false });
  vi.mocked(searchWorkspaceFiles).mockResolvedValue([first]);
  const panel = async (statusScope: string) => {
    await act(async () => root.render(createElement(FilesPanel, {
      workspacePath: '/project', statusScope, open: true, activePath: null, editors: [], revealLabel: 'Reveal',
      onOpenFile: open, onClose: vi.fn(), onOpenInEditor: vi.fn(), onReveal: vi.fn(),
    })));
    return host.querySelector<HTMLInputElement>('[aria-label="Filter workspace files"]')!;
  };
  const input = await panel('A');
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, 'notes');
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
  await act(async () => { await vi.advanceTimersByTimeAsync(120); });
  expect(selected()).toBe(first.path);
  expect((await panel('B')).value).toBe('');
  expect((await panel('A')).value).toBe('');
  await act(async () => { await vi.advanceTimersByTimeAsync(300); });
  expect(input.isConnected).toBe(false);
  expect(searchWorkspaceFiles).toHaveBeenCalledTimes(1);
  safe();
});
