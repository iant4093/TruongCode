// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { DockFileTabs, type DockFileShortcut } from '../components/DockFileTabs';
import { effectiveKeymap, resolveKeymapAction, type KeymapOverrides } from '../lib/keymap';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

it.each([true, false])('targets displayed dock paths and retires stale file shortcuts (Mac %s)', isMac => {
  const holder = document.createElement('section');
  holder.id = 'dock-panel-files';
  holder.dataset.sourceSnapshot = '';
  const away = document.createElement('button');
  document.body.append(holder, away);
  const root = createRoot(holder);
  const shortcut = { current: null as DockFileShortcut | null };
  const preview = vi.fn();
  const close = vi.fn();
  const shell = vi.fn();
  const mod = { metaKey: isMac, ctrlKey: !isMac };
  const paths = ['a.ts', '../ignored', 'b.ts', 'c.ts'];
  let keymap = effectiveKeymap({}, isMac);
  function render(current: string | null, listed = paths, overrides: KeymapOverrides = {}) {
    keymap = effectiveKeymap(overrides, isMac);
    act(() => root.render(createElement('div', {},
      createElement(DockFileTabs, {
        current, compact: false, preview, close, keymap, shortcut,
        tabs: { workspace: '/demo', root: 'chat', active: 'a.ts', paths: listed, closed: [] },
      }), createElement('input'), createElement('button', { id: 'code' }))));
  }
  function route(event: KeyboardEvent) {
    if (!shortcut.current?.(event, resolveKeymapAction(event, keymap))) shell();
  }
  function press(target: HTMLElement, key: string, init: KeyboardEventInit = mod) {
    const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init });
    act(() => { target.dispatchEvent(event); });
    return event.defaultPrevented;
  }
  window.addEventListener('keydown', route);
  try {
    render('tmp.ts');
    const labels = holder.querySelectorAll<HTMLButtonElement>('.dock-file-label');
    const first = labels[0];
    const code = holder.querySelector<HTMLButtonElement>('#code')!;
    expect(Array.from(labels, node => node.textContent)).toEqual(['a.ts', 'b.ts', 'c.ts', 'tmp.ts']);
    expect(labels[3].getAttribute('aria-keyshortcuts')).toBe(isMac
      ? 'Delete Meta+4 Meta+9' : 'Delete Control+4 Control+9');
    act(() => first.focus());
    expect(press(first, '2')).toBe(true);
    expect(press(first, '8')).toBe(true);
    expect(press(first, '9')).toBe(true);
    expect(press(first, '3', { ...mod, repeat: true })).toBe(true);
    expect(press(first, 'Tab', { ctrlKey: true })).toBe(true);
    expect(press(first, 'Tab', { ctrlKey: true, shiftKey: true })).toBe(true);
    expect(preview.mock.calls).toEqual([['b.ts'], ['a.ts'], ['c.ts']]);
    preview.mockClear();
    render('a.ts');
    code.focus();
    expect(press(code, '9')).toBe(true);
    expect(press(code, '}', { ...mod, code: 'BracketRight', shiftKey: true })).toBe(true);
    expect(press(code, '{', { ...mod, code: 'BracketLeft', shiftKey: true })).toBe(true);
    expect(preview.mock.calls).toEqual([['c.ts'], ['b.ts'], ['c.ts']]);
    preview.mockClear();
    const editor = holder.querySelector('input')!;
    editor.focus();
    expect(press(editor, '3')).toBe(false);
    expect(press(first, '3')).toBe(false);
    code.focus();
    holder.setAttribute('inert', '');
    expect(press(code, '2')).toBe(false);
    holder.removeAttribute('inert');
    away.setAttribute('aria-modal', 'true');
    expect(press(code, '2')).toBe(false);
    away.removeAttribute('aria-modal');
    expect(shell).not.toHaveBeenCalled();
    for (const init of [{ isComposing: true }, { keyCode: 229 }, { shiftKey: true },
      { metaKey: !isMac, ctrlKey: isMac }]) expect(press(code, '2', { ...mod, ...init })).toBe(false);
    expect(preview).not.toHaveBeenCalled();
    const stale = shortcut.current!;
    render('a.ts', ['a.ts', 'new.ts'], { nextTab: ['Mod+Y'], toggleFiles: ['Mod+Shift+]'] });
    const key = new KeyboardEvent('keydown', { key: '2', ...mod });
    code.dispatchEvent(key);
    stale(key, null);
    expect(preview).not.toHaveBeenCalled();
    expect(press(code, '}', { ...mod, code: 'BracketRight', shiftKey: true })).toBe(false);
    expect(press(code, 'Tab', { ctrlKey: true })).toBe(false);
    expect(press(code, 'y')).toBe(true);
    expect(preview).toHaveBeenCalledExactlyOnceWith('new.ts');
    shell.mockClear();
    away.focus();
    expect(press(away, '2')).toBe(false);
    expect(shell).toHaveBeenCalledOnce();
    expect(close).not.toHaveBeenCalled();
    render(null, []);
    expect(shortcut.current).toBeNull();
  } finally {
    window.removeEventListener('keydown', route);
    act(() => root.unmount());
    holder.remove();
    away.remove();
  }
});

it.each([true, false])('reveals an offscreen path first and rejects a stale close owner (Mac %s)', isMac => {
  const holder = document.createElement('section');
  holder.id = 'dock-panel-files';
  document.body.append(holder);
  const root = createRoot(holder);
  const shortcut = { current: null as DockFileShortcut | null };
  const keymap = effectiveKeymap({}, isMac);
  const close = vi.fn();
  const preview = vi.fn();
  let live = true;
  const render = () => act(() => root.render(createElement(DockFileTabs, {
    current: null, compact: false, preview, close, keymap, shortcut, available: () => live,
    tabs: { workspace: '/demo', root: 'chat', active: 'a.ts', paths: ['a.ts', '../ignored', 'b.ts'], closed: [] },
  })));
  try {
    render();
    const labels = holder.querySelectorAll<HTMLButtonElement>('.dock-file-label');
    const button = labels[1];
    const cell = button.parentElement!;
    const strip = cell.parentElement!;
    const reveal = vi.fn();
    cell.scrollIntoView = reveal;
    strip.getBoundingClientRect = () => new DOMRect(80, 0, 180, 24);
    cell.getBoundingClientRect = () => new DOMRect(230, 0, 110, 24);
    act(() => button.focus());
    function press(route = shortcut.current!) {
      const event = new KeyboardEvent('keydown', { key: 'w', code: 'KeyW', metaKey: isMac, ctrlKey: !isMac,
        bubbles: true, cancelable: true });
      button.dispatchEvent(event);
      act(() => { expect(route(event, resolveKeymapAction(event, keymap))).toBe(true); });
      expect(event.defaultPrevented).toBe(true);
    }
    const stale = shortcut.current!;
    render();
    press(stale);
    live = false;
    press();
    live = true;
    holder.setAttribute('inert', '');
    press();
    holder.removeAttribute('inert');
    expect(reveal).not.toHaveBeenCalled();
    press();
    expect(reveal).toHaveBeenCalledExactlyOnceWith({ block: 'nearest', inline: 'nearest' });
    expect(close).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(button);
    cell.getBoundingClientRect = () => new DOMRect(150, 0, 110, 24);
    press();
    expect(close).toHaveBeenCalledExactlyOnceWith('b.ts');
    expect(document.activeElement).toBe(labels[0]);
    expect(preview).not.toHaveBeenCalled();
  } finally {
    act(() => root.unmount());
    holder.remove();
  }
});
