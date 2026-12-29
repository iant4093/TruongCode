// @vitest-environment jsdom
import { act, createElement, useRef } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { useFileViewerKeys, type ExpandedVideo } from '../lib/fileViewerKeys';
import { FileTabsBar } from '../components/FileTabsBar';
import type { KeymapOverrides } from '../lib/keymap';
import { registerDiagram } from '../lib/mermaidView';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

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
