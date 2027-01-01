// @vitest-environment jsdom
import { act, createElement, useRef } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { useFileViewerKeys, type ExpandedVideo } from '../lib/fileViewerKeys';
import { FileTabsBar } from '../components/FileTabsBar';
import type { KeymapOverrides } from '../lib/keymap';
import { registerDiagram } from '../lib/mermaidView';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

it.each([true, false])('keeps numbered file navigation inside the focused, current modal (Mac %s)', isMac => {
  const holder = document.createElement('div');
  const outside = document.createElement('button');
  document.body.append(holder, outside);
  const root = createRoot(holder);
  const action = vi.fn();
  const close = vi.fn();
  let current = true;
  const mod = { metaKey: isMac, ctrlKey: !isMac };
  const paths = Array.from({ length: 11 }, (_, i) => `src/file-${i + 1}.ts`);
  function Viewer({ suspended }: { suspended: boolean }) {
    const panel = useRef<HTMLDivElement>(null);
    const controls = {
      tabs: { workspace: '/work', root: 'chat', paths, active: paths[0], closed: [] },
      isMac, overrides: {}, shortcutsCurrent: () => current, onAction: action, onNew: vi.fn(),
    };
    useFileViewerKeys({ panel, tabs: controls, onClose: close, suspended });
    return createElement('div', { ref: panel, role: 'dialog', 'aria-modal': true },
      createElement(FileTabsBar, { ...controls, suspended }), createElement('textarea'));
  }
  function press(target: HTMLElement, key: string, init: KeyboardEventInit = {}) {
    const event = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key, ...mod, ...init });
    target.dispatchEvent(event);
    return event.defaultPrevented;
  }
  try {
    act(() => root.render(createElement(Viewer, { suspended: false })));
    const tabs = holder.querySelectorAll<HTMLButtonElement>('.file-tab-label');
    const editor = holder.querySelector('textarea')!;
    const prefix = isMac ? 'Meta' : 'Control';
    expect(tabs[7].getAttribute('aria-keyshortcuts')).toContain(prefix + '+8');
    expect(tabs[8].getAttribute('aria-keyshortcuts')).not.toContain(prefix + '+9');
    expect(tabs[10].getAttribute('aria-keyshortcuts')).toContain(prefix + '+9');
    tabs[0].focus();
    for (const key of ['1', '2', '8', '9']) expect(press(tabs[0], key)).toBe(true);
    expect(action.mock.calls).toEqual([1, 7, 10].map(index => [{ type: 'open', path: paths[index] }]));
    action.mockClear();
    expect(press(tabs[0], '2', { repeat: true })).toBe(true);
    for (const init of [{ isComposing: true }, { keyCode: 229 }, { shiftKey: true }, { altKey: true },
      { metaKey: !isMac, ctrlKey: isMac }]) expect(press(tabs[0], '2', init)).toBe(false);
    expect(press(tabs[0], 'Dead', { code: 'Digit2' })).toBe(false);
    editor.focus();
    expect(press(editor, '2')).toBe(false);
    expect(press(tabs[0], '2')).toBe(false);
    outside.focus();
    expect(press(outside, '2')).toBe(false);
    tabs[0].focus();
    outside.setAttribute('aria-modal', 'true');
    expect(press(tabs[0], '2')).toBe(false);
    outside.removeAttribute('aria-modal');
    current = false;
    expect(press(tabs[0], '2')).toBe(false);
    current = true;
    act(() => root.render(createElement(Viewer, { suspended: true })));
    expect(press(tabs[0], '2')).toBe(false);
    expect(action).not.toHaveBeenCalled();
    expect(close).not.toHaveBeenCalled();
  } finally {
    act(() => root.unmount());
    holder.remove();
    outside.remove();
  }
});

it('moves one Tab stop across the viewer header without taking over native content', () => {
  const holder = document.createElement('div');
  const other = document.createElement('div');
  document.body.append(holder, other);
  const root = createRoot(holder);
  const close = vi.fn();
  function Viewer({ suspended }: { suspended: boolean }) {
    const panel = useRef<HTMLDivElement>(null);
    useFileViewerKeys({ panel, suspended, onClose: close });
    return createElement('div', { ref: panel, role: 'dialog', 'aria-modal': true },
      createElement('div', { className: 'file-tabs-bar' },
        createElement('button', { role: 'tab', tabIndex: -1 }),
        createElement('button', { role: 'tab', tabIndex: 0 }),
        createElement('button', { title: 'new' })),
      createElement('header', { className: 'file-viewer-head' },
        createElement('button', { disabled: true, tabIndex: 0 }),
        createElement('button', { hidden: true }),
        createElement('div', { inert: true }, createElement('button')),
        createElement('button', { style: { visibility: 'hidden' } }),
        createElement('button', { 'aria-hidden': true }),
        createElement('button', { title: 'live' })),
      createElement('pre', { tabIndex: 0 }), createElement('button', { title: 'line' }));
  }
  const press = (flags: KeyboardEventInit = {}, target = document.activeElement!, cancelled = false) => {
    const event = new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true, ...flags });
    if (cancelled) event.preventDefault();
    target.dispatchEvent(event);
    return event.defaultPrevented;
  };
  const layout = vi.spyOn(HTMLElement.prototype, 'offsetParent', 'get').mockReturnValue(holder);
  try {
    act(() => root.render(createElement(Viewer, { suspended: false })));
    const get = (selector: string) => holder.querySelector<HTMLElement>(selector)!;
    const tab = get('[role=tab][tabindex="0"]'), tool = get('[title=new]'), live = get('[title=live]');
    const content = get('pre');
    tab.focus();
    expect(press()).toBe(true);
    expect(document.activeElement).toBe(tool);
    for (const flags of [{ altKey: true }, { metaKey: true }, { ctrlKey: true }, { isComposing: true }, { keyCode: 229 }]) {
      expect(press(flags)).toBe(false);
      expect(document.activeElement).toBe(tool);
    }
    expect(press({}, live)).toBe(false);
    press({}, tool, true);
    expect(document.activeElement).toBe(tool);
    expect(press({ repeat: true })).toBe(true);
    expect(document.activeElement).toBe(live);
    expect(press()).toBe(true);
    expect(document.activeElement).toBe(content);
    expect(press()).toBe(false);
    for (const node of [live, tool, tab]) {
      expect(press({ shiftKey: true })).toBe(true);
      expect(document.activeElement).toBe(node);
    }
    other.setAttribute('aria-modal', 'true');
    expect(press()).toBe(false);
    other.removeAttribute('aria-modal');
    act(() => root.render(createElement(Viewer, { suspended: true })));
    expect(press()).toBe(false);
    expect(document.activeElement).toBe(tab);
    expect(close).not.toHaveBeenCalled();
  } finally {
    layout.mockRestore();
    act(() => root.unmount());
    holder.remove();
    other.remove();
  }
});

it('defers viewer capture only to its own registered, still connected diagram', () => {
  const close = vi.fn();
  const find = vi.fn(() => false);
  function Viewer() {
    const panel = useRef<HTMLDivElement>(null);
    useFileViewerKeys({ panel, onClose: close, handleFind: find });
    return createElement('div', { ref: panel }, createElement('button'));
  }
  const container = document.createElement('div');
  const dialog = document.createElement('div');
  dialog.dataset.mermaidLightbox = '';
  const child = document.createElement('button');
  dialog.appendChild(child);
  document.body.append(container, dialog);
  const root = createRoot(container);
  const escape = (target: Element) => target.dispatchEvent(new KeyboardEvent('keydown', {
    key: 'Escape', bubbles: true, cancelable: true,
  }));
  try {
    act(() => root.render(createElement(Viewer)));
    const origin = container.querySelector('button')!;
    // Ordinary content cannot release the viewer trap by copying an attribute.
    expect(escape(child)).toBe(false);
    const wrong = registerDiagram(dialog, child);
    expect(escape(child)).toBe(false);
    wrong();
    const release = registerDiagram(dialog, origin);
    expect(escape(child)).toBe(true);
    expect(close).toHaveBeenCalledTimes(2);
    expect(find).toHaveBeenCalledTimes(2);
    expect(escape(origin)).toBe(false);
    release();
    expect(escape(child)).toBe(false);
    expect(close).toHaveBeenCalledTimes(4);
    expect(find).toHaveBeenCalledTimes(4);
  } finally {
    act(() => root.unmount());
    container.remove();
    dialog.remove();
  }
});

it('traps only the registered video in this viewer and preserves image or prompt priority', () => {
  const container = document.createElement('div');
  const external = document.createElement('div');
  external.dataset.videoFullscreen = '';
  const image = document.createElement('div');
  image.dataset.imageFullscreen = '';
  document.body.append(container, external, image);
  const root = createRoot(container);
  const close = vi.fn();
  const collapse = vi.fn();
  const closeImage = vi.fn();
  const find = vi.fn(() => false);
  const expandedVideo: { current: ExpandedVideo | null } = { current: null };
  function Viewer({ fullscreen, suspended }: { fullscreen: boolean; suspended: boolean }) {
    const panel = useRef<HTMLDivElement>(null);
    useFileViewerKeys({
      panel, onClose: close, handleFind: find, expandedVideo,
      fullscreen, exitFullscreen: closeImage, suspended,
    });
    return createElement('div', { ref: panel }, createElement('button'), createElement('figure'));
  }
  function render(fullscreen = false, suspended = false) {
    act(() => root.render(createElement(Viewer, { fullscreen, suspended })));
  }
  function controls(scope: HTMLElement) {
    const first = document.createElement('button');
    const last = document.createElement('button');
    for (const node of [first, last]) {
      scope.append(node);
      Object.defineProperty(node, 'offsetParent', { value: scope });
    }
    return { first, last };
  }
  function press(key: string, extra: KeyboardEventInit = {}) {
    const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...extra });
    document.activeElement!.dispatchEvent(event);
    return event.defaultPrevented;
  }
  try {
    render();
    const surface = container.querySelector('figure')!;
    const video = controls(surface);
    const overlay = controls(image);
    expandedVideo.current = { surface: external, close: collapse };
    expect(press('Escape')).toBe(true);
    expect(close).toHaveBeenCalledTimes(1);
    expect(collapse).not.toHaveBeenCalled();
    find.mockClear();
    expandedVideo.current = { surface, close: collapse };
    video.last.focus();
    expect(press('Tab')).toBe(true);
    expect(document.activeElement).toBe(video.first);
    expect(press('Tab', { shiftKey: true })).toBe(true);
    expect(document.activeElement).toBe(video.last);
    expect(press('Escape', { repeat: true })).toBe(true);
    expect(collapse).not.toHaveBeenCalled();
    expect(press('Escape')).toBe(true);
    expect(collapse).toHaveBeenCalledTimes(1);
    expect(find).not.toHaveBeenCalled();
    render(false, true);
    expect(press('Escape')).toBe(false);
    expect(collapse).toHaveBeenCalledTimes(1);
    expandedVideo.current = null;
    render(true);
    overlay.last.focus();
    expect(press('Tab')).toBe(true);
    expect(document.activeElement).toBe(overlay.first);
    expect(press('Escape')).toBe(true);
    expect(closeImage).toHaveBeenCalledTimes(1);
    expect(close).toHaveBeenCalledTimes(1);
  } finally {
    act(() => root.unmount());
    container.remove();
    external.remove();
    image.remove();
  }
});

it('cancels one pending location read before closing the viewer on a second fresh Escape', () => {
  const host = document.body.appendChild(document.createElement('div'));
  const root = createRoot(host);
  const close = vi.fn();
  const cancel = vi.fn().mockReturnValueOnce(true).mockReturnValue(false);
  function Viewer() {
    const panel = useRef<HTMLDivElement>(null);
    useFileViewerKeys({ panel, cancelSourceStep: cancel, onClose: close });
    return createElement('div', { ref: panel }, createElement('button'));
  }
  try {
    act(() => root.render(createElement(Viewer)));
    const target = host.querySelector('button')!;
    target.focus();
    const escape = (extra: KeyboardEventInit = {}) => target.dispatchEvent(new KeyboardEvent('keydown', {
      key: 'Escape', bubbles: true, cancelable: true, ...extra,
    }));
    expect(escape({ isComposing: true })).toBe(true);
    expect(escape({ repeat: true })).toBe(false);
    expect(cancel).not.toHaveBeenCalled();
    expect(escape()).toBe(false);
    expect(close).not.toHaveBeenCalled();
    expect(escape({ repeat: true })).toBe(false);
    expect(cancel).toHaveBeenCalledOnce();
    expect(document.activeElement).toBe(target);
    expect(escape()).toBe(false);
    expect(close).toHaveBeenCalledOnce();
  } finally {
    act(() => root.unmount());
    host.remove();
  }
});

it('offers a fresh Escape to the live source only after Find, comments, fullscreen and video', () => {
  const host = document.body.appendChild(document.createElement('div'));
  const root = createRoot(host);
  const close = vi.fn();
  const collapse = vi.fn();
  const cancel = vi.fn();
  const clear = vi.fn((event: KeyboardEvent) => { event.preventDefault(); return true; });
  const sourceEscape = { current: clear };
  const video: { current: ExpandedVideo | null } = { current: null };
  const find = vi.fn(() => false);
  function Viewer({ mode }: { mode: string }) {
    const panel = useRef<HTMLDivElement>(null);
    useFileViewerKeys({
      panel, onClose: close, sourceEscape, expandedVideo: video, handleFind: find, suspended: mode === 'suspended',
      fullscreen: mode === 'fullscreen', exitFullscreen: collapse,
    });
    return createElement('div', { ref: panel }, mode === 'comment'
      ? createElement('button', { 'data-source-cancel': true, onClick: cancel }) : null);
  }
  const render = (mode: string) => act(() => root.render(createElement(Viewer, { mode })));
  const press = (extra: KeyboardEventInit = {}) => {
    const event = new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true, ...extra });
    host.firstElementChild!.dispatchEvent(event);
    return event.defaultPrevented;
  };
  try {
    render('suspended');
    expect(press()).toBe(false);
    render('comment');
    expect(press()).toBe(true);
    expect(cancel).toHaveBeenCalledOnce();
    render('fullscreen');
    expect(press()).toBe(true);
    render('source');
    video.current = { surface: host.firstElementChild as HTMLElement, close: collapse };
    expect(press()).toBe(true);
    expect(collapse).toHaveBeenCalledTimes(2);
    video.current = null;
    find.mockReturnValueOnce(true);
    press();
    expect(press({ repeat: true })).toBe(true);
    expect(press({ isComposing: true })).toBe(false);
    expect(press({ keyCode: 229 })).toBe(false);
    expect(clear).not.toHaveBeenCalled();
    expect(press()).toBe(true);
    expect(clear).toHaveBeenCalledOnce();
    expect(close).not.toHaveBeenCalled();
    clear.mockReturnValueOnce(false);
    expect(press()).toBe(true);
    expect(close).toHaveBeenCalledOnce();
  } finally {
    act(() => root.unmount());
    host.remove();
  }
});

it.each([false, true])('shows only an available single key to open another file (Mac %s)', isMac => {
  const holder = document.createElement('div');
  document.body.append(holder);
  const root = createRoot(holder);
  function render(overrides: KeymapOverrides, suspended = false) {
    act(() => root.render(createElement(FileTabsBar, {
      isMac, overrides, suspended, onAction: vi.fn(), onNew: vi.fn(),
      tabs: { workspace: '/work', root: null, paths: ['a'], active: 'a', closed: [] },
    })));
    const button = holder.querySelector<HTMLButtonElement>('[aria-label="Open another file"]')!;
    return [button.title, button.getAttribute('aria-keyshortcuts')];
  }
  const taken = { newSession: [], toggleFiles: ['Mod+T'] };
  const plain = ['Open another file', null];
  try {
    expect(render({})).toEqual(isMac ? ['Open another file ⌘T', 'Meta+T'] : ['Open another file Ctrl+T', 'Control+T']);
    expect(render(taken)).toEqual(isMac ? ['Open another file ⌘P', 'Meta+P'] : ['Open another file Ctrl+P', 'Control+P']);
    expect(render({ ...taken, quickOpen: ['F2 F3', 'F7'] })).toEqual(['Open another file F7', 'F7']);
    expect(render({ ...taken, quickOpen: ['F2 F3'] })).toEqual(plain);
    expect(render({ ...taken, quickOpen: [] })).toEqual(plain);
    expect(render({}, true)).toEqual(plain);
  } finally {
    act(() => root.unmount());
    holder.remove();
  }
});
