// @vitest-environment jsdom
import { act, createElement, type ComponentProps } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { FileViewer } from '../components/FileViewer';
import { READER_WIDTH_KEY } from '../lib/readerWidth';
import type { FileTabControls } from '../components/FileTabsBar';
import type { WorkspaceFileContent } from '../contract';

const ipc = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke: ipc }));
const action = vi.fn();
const closed = vi.fn();
let container: HTMLDivElement;
let root: Root;

function source(html = false): WorkspaceFileContent {
  const name = html ? 'report.html' : 'report.md';
  const content = html
    ? '<!DOCTYPE html><title>Hidden</title><h1>Same</h1><h2>Same-1</h2><p>Body</p>' +
      '<h2>Same</h2><h2 hidden>Secret</h2><h3>雪 🌿</h3>'
    : '# Same\n\n## Same-1\n\nBody\n\n## Same\n\n~~~\n## hidden\n~~~\n\n### 雪 🌿';
  return {
    name, path: 'docs/' + name, dir: 'docs', size: new TextEncoder().encode(content).length, content,
    extension: html ? 'html' : 'md', binary: false, language: null, mtime_ms: 1, truncated: false,
  };
}
const md = source();
const html = source(true);

function owner(file: WorkspaceFileContent, session = 'one'): FileTabControls {
  return {
    tabs: { workspace: '/work', root: session, active: file.path, paths: [file.path], closed: [] },
    overrides: {}, isMac: false, onNew: action, onAction: action,
  };
}
function render(file = md, more: Partial<ComponentProps<typeof FileViewer>> = {}) {
  act(() => root.render(createElement(FileViewer, {
    path: file.path, file, loading: false, error: null, tabs: owner(file), expectedWorkspace: '/work',
    editors: [], revealLabel: 'Reveal', onClose: closed, onRetry: action, onRefresh: async () => null,
    onOpenFile: action, onOpenInEditor: action, onReveal: action, currentFile: () => true, ...more,
  })));
}
const get = <T extends HTMLElement = HTMLButtonElement>(selector: string) => container.querySelector<T>(selector)!;
const trigger = () => get('.reader-contents');
const width = () => get('.reader-width');
const region = () => get<HTMLDivElement>('[data-markdown-preview],[data-html-reader]');
const filter = () => get<HTMLInputElement>('.reader-outline input');
const rows = () => Array.from(container.querySelectorAll<HTMLElement>('.reader-outline [role=option]'));
const activate = (target: HTMLElement) => act(() => target.click());
function key(key: string, extras: KeyboardEventInit = {}) {
  const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...extras });
  act(() => { (document.activeElement ?? window).dispatchEvent(event); });
  return event.defaultPrevented;
}
function type(value: string, field = filter()) {
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(field, value);
    field.dispatchEvent(new Event('input', { bubbles: true }));
  });
}

beforeEach(() => {
  localStorage.removeItem(READER_WIDTH_KEY);
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.spyOn(document, 'hasFocus').mockReturnValue(false);
  vi.clearAllMocks();
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
});
afterEach(() => {
  act(() => root.unmount());
  container.remove();
  document.getSelection()?.removeAllRanges();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  localStorage.removeItem(READER_WIDTH_KEY);
});

it.each([md, html])('uses actual heading order in $name, handling duplicate and Unicode headings locally', file => {
  render(file);
  if (file === html) {
    expect(trigger()).toBeNull();
    expect(width()).toBeNull();
    activate(get('[data-file-view-mode=reader]'));
  }
  expect(trigger().getAttribute('aria-expanded')).toBe('false');
  expect(rows()).toHaveLength(0);
  activate(trigger());
  expect(document.activeElement).toBe(filter());
  expect(rows().map(row => row.textContent)).toEqual(['H1Same#1', 'H2Same-1#2', 'H2Same#3', 'H3雪 🌿#4']);
  key('End');
  expect(rows()[3].getAttribute('aria-selected')).toBe('true');
  key('PageUp');
  expect(rows()[0].getAttribute('aria-selected')).toBe('true');
  type('雪');
  expect(rows()).toHaveLength(1);
  type('Same');
  expect(key('ArrowUp')).toBe(true);
  expect(filter().getAttribute('aria-activedescendant')).toBe(rows()[2].id);
  expect(key('Enter', { repeat: true })).toBe(true);
  key('Enter', { isComposing: true });
  key('ArrowUp', { altKey: true });
  expect(document.activeElement).toBe(filter());
  expect(key('Enter')).toBe(true);
  expect(document.activeElement).toBe(region().querySelectorAll('h2')[1]);
  expect(rows()).toHaveLength(0);
  activate(trigger());
  type('#4');
  expect(rows()).toHaveLength(1);
  activate(rows()[0]);
  expect(document.activeElement).toBe(region().querySelector('h3'));
  activate(trigger());
  type('missing heading');
  expect(rows()).toHaveLength(0);
  expect(get('.reader-outline [role=status]').textContent).toBe('No matching headings.');
  expect(key('Escape')).toBe(true);
  expect(document.activeElement).toBe(trigger());
  expect(closed).not.toHaveBeenCalled();
  expect(ipc).not.toHaveBeenCalled();
  expect(action).not.toHaveBeenCalled();
});

it.each([md, html])('keeps a manually chosen duplicate on its own $name heading through query changes', file => {
  render(file);
  if (file === html) activate(get('[data-file-view-mode=reader]'));
  activate(trigger());
  key('ArrowDown');
  key('ArrowDown');
  expect(rows()[2].getAttribute('aria-selected')).toBe('true');
  type('#3');
  expect(rows()[0].textContent).toBe('H2Same#3');
  type('Same');
  expect(rows()[2].getAttribute('aria-selected')).toBe('true');
  expect(filter().getAttribute('aria-activedescendant')).toBe(rows()[2].id);
  expect(key('End')).toBe(false);
  expect(key('Home')).toBe(false);
  type('');
  expect(rows()[2].getAttribute('aria-selected')).toBe('true');
  expect(key('Enter')).toBe(true);
  expect(document.activeElement).toBe(region().querySelectorAll('h2')[1]);
  expect(ipc).not.toHaveBeenCalled();
  expect(action).not.toHaveBeenCalled();
});

it('does not retain a filtered choice when a duplicate heading is replaced under the same label', async () => {
  render();
  activate(trigger());
  key('ArrowDown');
  key('ArrowDown');
  type('Same');
  expect(rows()[2].getAttribute('aria-selected')).toBe('true');
  const original = region().querySelectorAll('h2')[1];
  await act(async () => {
    original.replaceWith(original.cloneNode(true));
    await Promise.resolve();
    await new Promise<void>(resolve => requestAnimationFrame(() => resolve()));
  });
  expect(filter().hasAttribute('aria-activedescendant')).toBe(false);
  key('Enter');
  expect(document.activeElement).toBe(filter());
  expect(ipc).not.toHaveBeenCalled();
  expect(action).not.toHaveBeenCalled();
});

it('retires hidden headings on scroll and blur, and supports explicit keyboard recovery in the same list', () => {
  render();
  activate(trigger());
  const list = get('.reader-outline [role=listbox]');
  const panel = get('.reader-outline');
  for (const element of [list, panel]) element.getBoundingClientRect = () => new DOMRect(0, 100, 300, 40);
  rows().forEach((row, i) => { row.getBoundingClientRect = () => new DOMRect(0, 60 + i * 20, 300, 20); });
  act(() => { list.dispatchEvent(new Event('scroll')); });
  expect(filter().hasAttribute('aria-activedescendant')).toBe(false);
  key('Enter');
  expect(document.activeElement).toBe(filter());
  key('ArrowDown');
  expect(filter().getAttribute('aria-activedescendant')).toBe(rows()[2].id);
  act(() => { filter().blur(); filter().focus(); });
  expect(filter().hasAttribute('aria-activedescendant')).toBe(false);
  key('Enter');
  expect(document.activeElement).toBe(filter());
  key('PageUp');
  expect(filter().getAttribute('aria-activedescendant')).toBe(rows()[3].id);
  key('Enter');
  expect(document.activeElement).toBe(region().querySelector('h3'));
  expect(ipc).not.toHaveBeenCalled();
});

it('pins selection only to an unchanged rendered heading at its reviewed position', async () => {
  render();
  activate(trigger());
  key('ArrowDown');
  key('ArrowDown');
  const selected = rows()[2].id;
  const replace = async (heading: string, text: string) => {
    await act(async () => {
      region().querySelector(heading)!.textContent = text;
      await Promise.resolve();
      await new Promise<void>(resolve => requestAnimationFrame(() => resolve()));
    });
  };
  await replace('h3', 'Updated tail');
  expect(filter().getAttribute('aria-activedescendant')).toBe(selected);
  await replace('h1', '');
  expect(rows()).toHaveLength(3);
  expect(rows()[2].textContent).toContain('Updated tail');
  expect(filter().hasAttribute('aria-activedescendant')).toBe(false);
  key('Enter');
  expect(document.activeElement).toBe(filter());
  key('End');
  key('Enter');
  expect(document.activeElement).toBe(region().querySelector('h3'));
  expect(ipc).not.toHaveBeenCalled();
});

it('rejects a pointer release after a row moved, even while it remains visible', () => {
  render();
  activate(trigger());
  const target = rows()[1];
  for (const element of [get('.reader-outline'), get('.reader-outline [role=listbox]')]) {
    element.getBoundingClientRect = () => new DOMRect(0, 0, 240, 200);
  }
  const dispatch = (type: string) => act(() => {
    target.dispatchEvent(new MouseEvent(type, { detail: 1, bubbles: true, clientX: 60, clientY: 46 }));
  });
  target.getBoundingClientRect = () => new DOMRect(0, 30, 240, 30);
  dispatch('pointerdown');
  target.getBoundingClientRect = () => new DOMRect(0, 40, 240, 30);
  dispatch('click');
  expect(document.activeElement).toBe(filter());
  dispatch('pointerdown');
  dispatch('click');
  expect(document.activeElement).toBe(region().querySelector('h2'));
  expect(ipc).not.toHaveBeenCalled();
});

it('hides reader actions when the preview is empty or incomplete', () => {
  for (const file of [{ ...md, content: '', size: 0 }, { ...md, truncated: true }]) {
    render(file);
    expect(trigger()).toBeNull();
    expect(width()).toBeNull();
  }
  expect(ipc).not.toHaveBeenCalled();
});

it('remembers only the deliberate width across Markdown and HTML without choosing a preview or writing on mount', () => {
  const writes = vi.spyOn(Storage.prototype, 'setItem');
  render();
  expect(width().getAttribute('aria-pressed')).toBe('false');
  expect(writes).not.toHaveBeenCalled();
  activate(width());
  expect(writes.mock.calls).toEqual([[READER_WIDTH_KEY, 'full']]);
  act(() => root.render(null));
  render(html);
  expect(width()).toBeNull();
  expect(region()).toBeNull();
  expect(get('[data-reader-wide]')).toBeNull();
  expect(get('iframe[data-html-preview]')).toBeTruthy();
  activate(get('[data-file-view-mode=reader]'));
  expect(width().getAttribute('aria-pressed')).toBe('true');
  expect(region().closest('[data-reader-wide]')).toBeTruthy();
  activate(get('[data-file-view-mode=source]'));
  expect(get('[data-reader-wide]')).toBeNull();
  activate(get('[data-file-view-mode=reader]'));
  expect(writes).toHaveBeenCalledTimes(1);
  activate(width());
  act(() => root.render(null));
  render();
  expect(width().getAttribute('aria-pressed')).toBe('false');
  expect(writes.mock.calls).toEqual([[READER_WIDTH_KEY, 'full'], [READER_WIDTH_KEY, 'column']]);
  expect(ipc).not.toHaveBeenCalled();
  expect(action).not.toHaveBeenCalled();
});

it('ignores a malformed width without rewriting it or letting it affect an incomplete preview', () => {
  localStorage.setItem(READER_WIDTH_KEY, '{"full":true,"path":"private.md"}');
  const writes = vi.spyOn(Storage.prototype, 'setItem');
  render();
  expect(width().getAttribute('aria-pressed')).toBe('false');
  expect(container.textContent).not.toContain('private.md');
  expect(writes).not.toHaveBeenCalled();
  activate(width());
  expect(writes.mock.calls).toEqual([[READER_WIDTH_KEY, 'full']]);
  render({ ...md, truncated: true });
  expect(width()).toBeNull();
  expect(get('[data-reader-wide]')).toBeNull();
  expect(writes).toHaveBeenCalledTimes(1);
  expect(ipc).not.toHaveBeenCalled();
});

it('still reflows the current reader when width storage is unavailable', () => {
  const getItem = Storage.prototype.getItem;
  const setItem = Storage.prototype.setItem;
  vi.spyOn(Storage.prototype, 'getItem').mockImplementation(function (this: Storage, key: string) {
    if (key === READER_WIDTH_KEY) throw new Error('private storage failure');
    return getItem.call(this, key);
  });
  vi.spyOn(Storage.prototype, 'setItem').mockImplementation(function (this: Storage, key: string, value: string) {
    if (key === READER_WIDTH_KEY) throw new Error('private storage failure');
    setItem.call(this, key, value);
  });
  render();
  const first = region();
  expect(width().getAttribute('aria-pressed')).toBe('false');
  activate(width());
  expect(region()).toBe(first);
  expect(width().getAttribute('aria-pressed')).toBe('true');
  expect(container.textContent).not.toContain('private storage failure');
  expect(ipc).not.toHaveBeenCalled();
});

it.each(['replacement', 'owner', 'stale', 'interrupted', 'cancelled', 'hidden', 'keyboard'])(
  'rejects a reader width press across %s without changing storage', cause => {
    render();
    const press = (name: string) => act(() => {
      width().dispatchEvent(new MouseEvent(name, { bubbles: true, cancelable: true, detail: 1 }));
    });
    if (cause === 'keyboard') {
      act(() => width().focus());
      key(' ');
    } else press('pointerdown');
    if (cause === 'replacement') render({ ...md, content: '# Updated' });
    if (cause === 'stale') render(md, { currentFile: () => false });
    if (cause === 'owner' || cause === 'keyboard') {
      render(md, { tabs: owner(md, 'two') });
      render();
    }
    if (cause === 'cancelled') press('pointercancel');
    if (cause === 'interrupted') {
      render(md, { suspended: true });
      render();
    }
    if (cause === 'hidden') {
      const hidden = vi.spyOn(document, 'hidden', 'get');
      for (const state of [true, false]) {
        hidden.mockReturnValue(state);
        act(() => document.dispatchEvent(new Event('visibilitychange')));
      }
    }
    if (cause === 'keyboard') activate(width());
    else press('click');
    expect(width().getAttribute('aria-pressed')).toBe('false');
    expect(localStorage.getItem(READER_WIDTH_KEY)).toBeNull();
    expect(ipc).not.toHaveBeenCalled();
    expect(action).not.toHaveBeenCalled();
    render();
    press('pointerdown');
    press('click');
    expect(localStorage.getItem(READER_WIDTH_KEY)).toBe('full');
  });

it('changes width without remounting, dropping the backwards selection or resetting Find', () => {
  render();
  const first = region();
  const node = first.querySelector('p')!.firstChild!;
  const selection = document.getSelection()!;
  selection.setBaseAndExtent(node, 3, node, 1);
  activate(width());
  expect(region()).toBe(first);
  expect(width().getAttribute('aria-pressed')).toBe('true');
  expect(first.closest('[data-reader-wide]')).not.toBeNull();
  expect([selection.anchorOffset, selection.focusOffset]).toEqual([3, 1]);
  selection.removeAllRanges();
  activate(trigger());
  expect(key('f', { ctrlKey: true, code: 'KeyF' })).toBe(true);
  const find = get<HTMLInputElement>('.file-find-bar .find-input');
  expect(document.activeElement).toBe(find);
  expect(trigger().disabled).toBe(true);
  expect(rows()).toHaveLength(0);
  type('Body', find);
  activate(width());
  expect(width().getAttribute('aria-pressed')).toBe('false');
  expect(find.value).toBe('Body');
  expect(get('.file-find-bar [role=status]').textContent).toBe('1 of 1');
  expect(first.closest('[data-reader-wide]')).toBeNull();
  expect(region()).toBe(first);
  expect(ipc).not.toHaveBeenCalled();
  expect(action).not.toHaveBeenCalled();
});

it.each(['watch', 'replacement', 'suspended', 'owner', 'stale', 'mode', 'hidden'])(
  'never keeps or follows prior headings after %s', async cause => {
    render();
    activate(trigger());
    const previous = rows()[1];
    expect(previous.isConnected).toBe(true);
    if (cause === 'watch') {
      ipc.mockResolvedValueOnce({ exists: true, size: md.size, mtime_ms: md.mtime_ms });
      await act(async () => { render(md, { watchEvent: { seq: 1, kind: 'changed' } }); });
      expect(ipc).toHaveBeenCalledExactlyOnceWith('workspace_file_stat', { path: md.path, expectedWorkspace: '/work' });
    }
    if (cause === 'replacement') render({ ...md, content: '# Later' });
    if (cause === 'suspended') render(md, { suspended: true });
    if (cause === 'owner') render(md, { tabs: owner(md, 'other') });
    if (cause === 'stale') render(md, { currentFile: () => false });
    if (cause === 'mode') activate(get('[data-file-view-mode=source]'));
    if (cause === 'hidden') {
      vi.spyOn(document, 'hidden', 'get').mockReturnValue(true);
      act(() => document.dispatchEvent(new Event('visibilitychange')));
    }
    expect(previous.isConnected).toBe(false);
    activate(previous);
    expect(rows()).toHaveLength(0);
    expect(document.activeElement?.tagName).not.toMatch(/^H[1-6]$/);
    expect(action).not.toHaveBeenCalled();
    expect(closed).not.toHaveBeenCalled();
  });

it('rechecks live row identity when markup or the filter changes during a press', () => {
  render();
  activate(trigger());
  const first = rows()[0];
  const press = (name: string) => act(() => {
    first.dispatchEvent(new MouseEvent(name, { bubbles: true, detail: 1 }));
  });
  press('pointerdown');
  type('雪');
  press('click');
  expect(document.activeElement).toBe(filter());
  const current = region().querySelector('h3')!;
  current.replaceWith(current.cloneNode(true));
  activate(rows()[0]);
  expect(document.activeElement).toBe(trigger());
  expect(rows()).toHaveLength(0);
  expect(action).not.toHaveBeenCalled();
  expect(ipc).not.toHaveBeenCalled();
});
