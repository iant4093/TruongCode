// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { DockFileTabs, type DockFileShortcut } from '../components/DockFileTabs';
import { effectiveKeymap, resolveKeymapAction, type KeymapOverrides } from '../lib/keymap';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

it.each([false, true])('keeps middle close on the same saved or temporary dock label (compact %s)', compact => {
  const holder = document.createElement('section');
  holder.id = 'dock-panel-files';
  const editor = document.createElement('input');
  document.body.append(holder, editor);
  const root = createRoot(holder);
  const tabs = { workspace: '/demo', root: 'chat', active: 'a/main.ts',
    paths: ['a/main.ts', 'b/main.ts'], closed: [] };
  const close = vi.fn(), preview = vi.fn();
  const current = compact ? null : 'tmp.ts';
  const label = (index: number) => holder.querySelectorAll<HTMLButtonElement>('.dock-file-label')[index];
  const render = (owner = tabs, path = current, small = compact, available = () => true) =>
    act(() => root.render(createElement(DockFileTabs, { tabs: owner, current: path, compact: small,
      close, preview, available })));
  const target = compact ? 1 : 2;
  const name = compact ? 'b/main.ts' : 'tmp.ts';
  function middle(type: string, init: PointerEventInit = {}, button = label(target)) {
    const event = new PointerEvent(type, { bubbles: true, cancelable: true, pointerType: 'mouse',
      pointerId: 5, button: 1, detail: 1, buttons: type.endsWith('down') || type === 'pointermove' ? 4 : 0,
      clientX: 85, clientY: 18, isPrimary: true, ...init });
    act(() => { button.dispatchEvent(event); });
    return event;
  }
  function down(init?: PointerEventInit) {
    middle('pointerdown', init);
    expect(middle('mousedown', init).defaultPrevented).toBe(true);
  }
  function up(init?: PointerEventInit) {
    middle('pointerup', init);
    middle('mouseup', init);
    expect(middle('auxclick', init).defaultPrevented).toBe(true);
  }
  try {
    render();
    editor.value = 'keep my draft';
    editor.focus();
    editor.setSelectionRange(2, 6, 'backward');
    for (const init of [{ metaKey: true }, { ctrlKey: true }, { altKey: true }, { shiftKey: true },
      { pointerType: 'touch' }, { pointerType: 'pen' }, { isPrimary: false }, { detail: 2 }]) {
      down(init);
      up();
      down();
      up(init);
    }
    expect(close).not.toHaveBeenCalled();
    for (const cancel of [
      () => middle('pointermove', { clientX: 89 }),
      () => middle('pointerup', {}, label(0)),
      () => middle('pointercancel'),
      () => middle('lostpointercapture'),
      () => window.dispatchEvent(new Event('blur')),
      () => window.dispatchEvent(new Event('resize')),
      () => holder.querySelector('.dock-file-strip')!.dispatchEvent(new Event('scroll')),
      () => document.dispatchEvent(new Event('visibilitychange')),
      () => { render({ ...tabs, root: 'other' }); render(); },
      () => { render({ ...tabs, workspace: '/other' }); render(); },
      () => { render(tabs, 'b/main.ts'); render(); },
      () => { render(tabs, current, !compact); render(); },
    ]) {
      down();
      cancel();
      up();
    }
    down();
    up({ pointerId: 15 });
    let live = true;
    render(tabs, current, compact, () => live);
    down();
    live = false;
    render();
    up();
    down();
    const escape = () => window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', cancelable: true }));
    expect(escape()).toBe(false);
    up();
    expect(escape()).toBe(true);
    expect(close).not.toHaveBeenCalled();
    down();
    up();
    up();
    expect(close).toHaveBeenCalledExactlyOnceWith(name);
    expect(document.activeElement).toBe(editor);
    expect([editor.selectionStart, editor.selectionEnd, editor.selectionDirection]).toEqual([2, 6, 'backward']);
    act(() => label(target).focus());
    down();
    up();
    expect(close).toHaveBeenCalledTimes(2);
    expect(document.activeElement).toBe(label(target - 1));
    expect(preview).not.toHaveBeenCalled();
  } finally {
    act(() => root.unmount());
    holder.remove();
    editor.remove();
  }
});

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
