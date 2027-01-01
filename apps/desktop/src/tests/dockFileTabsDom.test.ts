// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { getContextMenuRequest, hideContextMenu } from '../components/ContextMenu';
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

it('keeps the roving dock label usable after zoom and resize without overriding a manual scroll', () => {
  const holder = document.createElement('div');
  const editor = document.createElement('input');
  document.body.append(holder, editor);
  const root = createRoot(holder);
  const paths = ['a.ts', 'b.ts', 'c.ts'];
  const preview = vi.fn(), close = vi.fn();
  const render = (id: string) => act(() => root.render(createElement(DockFileTabs, {
    current: paths[0], compact: false, preview, close,
    tabs: { workspace: '/work', root: id, paths, active: paths[0], closed: [] },
  })));
  const callbacks: Array<() => void> = [];
  const disconnect = vi.fn();
  vi.stubGlobal('ResizeObserver', class {
    constructor(notify: () => void) { callbacks.push(notify); }
    observe() {}
    disconnect = disconnect;
  });
  try {
    render('chat');
    const strip = holder.querySelector<HTMLElement>('.dock-file-strip')!;
    const labels = strip.querySelectorAll<HTMLButtonElement>('.dock-file-label');
    let width = 211;
    const scale = 1.2;
    Object.defineProperty(strip, 'clientWidth', { get: () => width });
    strip.getBoundingClientRect = () => new DOMRect(80, 0, width * scale, 28);
    labels.forEach((label, i) => {
      label.parentElement!.getBoundingClientRect = () =>
        new DOMRect(80 + (i * 100.5 - strip.scrollLeft) * scale, 0, 100.5 * scale, 28);
    });
    const last = labels[2];
    const clipped = () => last.parentElement!.getBoundingClientRect().right - strip.getBoundingClientRect().right;
    function press(key: string) {
      const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true });
      act(() => { document.activeElement!.dispatchEvent(event); });
      expect(event.defaultPrevented).toBe(true);
    }
    act(() => labels[0].focus());
    press('End');
    expect(document.activeElement).toBe(last);
    expect(clipped()).toBeLessThanOrEqual(1);
    press('Enter');
    expect(preview).toHaveBeenCalledExactlyOnceWith('c.ts');

    editor.value = 'keep Find';
    editor.focus();
    editor.setSelectionRange(2, 7, 'backward');
    const notify = callbacks.at(-1)!;
    width = 167;
    notify();
    expect(clipped()).toBeLessThanOrEqual(1);
    // A wheel moves before its scroll event. Neither this resize nor a
    // new wrapper with the same tab identity may take the scroll back.
    strip.scrollLeft = 0;
    width = 151;
    notify();
    strip.dispatchEvent(new Event('scroll'));
    render('chat');
    expect(strip.scrollLeft).toBe(0);
    expect(clipped()).toBeGreaterThan(100);
    expect(document.activeElement).toBe(editor);
    expect([editor.selectionStart, editor.selectionEnd, editor.selectionDirection]).toEqual([2, 7, 'backward']);
    act(() => last.focus());
    expect(clipped()).toBeLessThanOrEqual(1);
    const before = strip.scrollLeft;
    render('other');
    width = 122;
    notify();
    expect(strip.scrollLeft).toBe(before);
    callbacks.at(-1)!();
    expect(clipped()).toBeLessThanOrEqual(1);
    expect(close).not.toHaveBeenCalled();
    expect(preview).toHaveBeenCalledOnce();
  } finally {
    act(() => root.unmount());
    vi.unstubAllGlobals();
    holder.remove();
    editor.remove();
  }
  expect(disconnect).toHaveBeenCalledTimes(callbacks.length);
});

it('requires both plain primary clicks on the same live temporary label before Keep', () => {
  const holder = document.createElement('section');
  document.body.append(holder);
  const root = createRoot(holder);
  const tabs = { workspace: '/demo', root: 'chat', paths: ['kept.ts'], active: 'kept.ts', closed: [] };
  const keep = vi.fn(), close = vi.fn(), preview = vi.fn();
  let live = true;
  const available = () => live;
  const render = (owner = tabs, current = 'tmp.ts', compact = false, ready = true) =>
    act(() => root.render(createElement(DockFileTabs, {
      tabs: owner, current, compact, preview, close, keep: ready ? keep : undefined, available,
    })));
  const label = (i = 1) => holder.querySelectorAll<HTMLButtonElement>('.dock-file-label')[i];
  function click(detail: number, options: MouseEventInit = {}, target = label(), type = 'click') {
    act(() => { target.dispatchEvent(new MouseEvent(type, { bubbles: true, cancelable: true, detail, ...options })); });
  }
  function finish(target = label(), options: MouseEventInit = {}) {
    click(2, options, target);
    click(2, options, target, 'dblclick');
  }
  try {
    render();
    expect(label().getAttribute('aria-description')).toContain('Keep');
    finish();
    click(1);
    click(2, {}, label(), 'dblclick');
    click(1, {}, label(0));
    finish();
    click(1);
    finish(label(0));
    for (const init of [{ ctrlKey: true }, { metaKey: true }, { altKey: true }, { shiftKey: true }, { button: 1 }]) {
      click(1, init);
      finish();
      click(1);
      finish(label(), init);
      click(1);
      click(2);
      click(2, init, label(), 'dblclick');
    }
    for (const change of [
      () => { render({ ...tabs, workspace: '/elsewhere' }); render(); },
      () => { render({ ...tabs, root: 'other' }); render(); },
      () => { render(tabs, 'new.ts'); render(); },
      () => { render(tabs, 'tmp.ts', true); render(); },
      () => { render(tabs, 'tmp.ts', false, false); render(); },
      () => window.dispatchEvent(new Event('blur')),
      () => window.dispatchEvent(new Event('contextmenu')),
      () => document.dispatchEvent(new Event('visibilitychange')),
      () => window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' })),
    ]) {
      click(1);
      change();
      finish();
    }
    click(1);
    live = false;
    finish();
    live = true;
    click(1);
    holder.setAttribute('inert', '');
    finish();
    holder.removeAttribute('inert');
    click(1);
    click(2);
    live = false;
    click(2, {}, label(), 'dblclick');
    live = true;
    expect(keep).not.toHaveBeenCalled();
    preview.mockClear();
    click(1);
    expect(keep).not.toHaveBeenCalled();
    finish();
    finish();
    expect(keep).toHaveBeenCalledOnce();
    expect(preview).toHaveBeenCalledExactlyOnceWith('tmp.ts');
    expect(close).not.toHaveBeenCalled();
  } finally {
    act(() => root.unmount());
    holder.remove();
  }
});

it('returns WebKit pointer Keep to the retained label without taking external focus', () => {
  const holder = document.createElement('section');
  const field = document.createElement('input');
  document.body.append(holder, field);
  const root = createRoot(holder);
  const tabs = { workspace: '/demo', root: 'chat', paths: [], active: null, closed: [] };
  const keep = vi.fn();
  const focused = vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  try {
    act(() => root.render(createElement(DockFileTabs, {
      tabs, current: 'tmp.ts', compact: false, preview: vi.fn(), close: vi.fn(), keep,
    })));
    const button = holder.querySelector<HTMLButtonElement>('.dock-file-keep')!;
    const label = holder.querySelector('.dock-file-label');
    function click() {
      act(() => { button.dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 1 })); });
    }
    field.focus();
    click();
    expect(document.activeElement).toBe(field);
    field.blur();
    focused.mockReturnValue(false);
    click();
    expect(document.activeElement).toBe(document.body);
    focused.mockReturnValue(true);
    click();
    expect(document.activeElement).toBe(label);
    expect(keep).toHaveBeenCalledTimes(3);
  } finally {
    focused.mockRestore();
    act(() => root.unmount());
    holder.remove();
    field.remove();
  }
});

it.each([true, false])('guards dock tab actions across owner, focus and shortcut changes (Mac %s)', isMac => {
  const holder = document.createElement('div');
  document.body.append(holder);
  const root = createRoot(holder);
  const tabs = { workspace: '/demo', root: 'chat', paths: ['a.ts', 'b.ts'], active: 'a.ts', closed: [] };
  const keymap = effectiveKeymap({}, isMac);
  const edit = vi.fn(), preview = vi.fn(), close = vi.fn(), search = vi.fn();
  let live = true;
  const available = () => live;
  const render = (owner = tabs, keys = keymap) => act(() => root.render(createElement(DockFileTabs, {
    tabs: owner, current: 'tmp.ts', compact: false, preview, close, edit, search, available, keymap: keys,
  })));
  const label = (i = 0) => holder.querySelectorAll<HTMLButtonElement>('.dock-file-label')[i];
  const press = (key: string, init: KeyboardEventInit = {}, target = label()) => {
    const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init });
    act(() => { target.dispatchEvent(event); });
    return event.defaultPrevented;
  };
  try {
    render();
    const first = label();
    act(() => first.focus());
    expect(first.getAttribute('aria-keyshortcuts')).toContain('Alt+ArrowRight');
    expect(first.getAttribute('aria-keyshortcuts')).toContain('Shift+F10');
    expect(first.getAttribute('aria-keyshortcuts')).not.toContain('Alt+ArrowLeft');
    expect(label(2).hasAttribute('aria-haspopup')).toBe(false);
    for (const init of [{ repeat: true }, { isComposing: true }, { keyCode: 229 }, { ctrlKey: true },
      { shiftKey: true }, { metaKey: true }]) press('ArrowRight', { ...init, altKey: true });
    press('ArrowLeft', { altKey: true });
    press('ArrowRight', { altKey: true }, label(1));
    expect(edit).not.toHaveBeenCalled();
    expect(press('ArrowRight', { altKey: true })).toBe(true);
    expect(edit).toHaveBeenCalledExactlyOnceWith({ type: 'move', path: 'a.ts', to: 1 }, first);
    edit.mockClear();
    render(tabs, { ...keymap, byChord: { ...keymap.byChord, 'Alt+ArrowRight': 'toggleFiles',
      'Mod+K Shift+F10': 'commandPalette' } });
    expect(first.getAttribute('aria-keyshortcuts')).toBe('Delete');
    expect(press('ArrowRight', { altKey: true })).toBe(false);
    expect(press('F10', { shiftKey: true })).toBe(false);
    expect(getContextMenuRequest()).toBeNull();
    render();
    expect(press('ContextMenu')).toBe(true);
    const request = getContextMenuRequest()!;
    expect(request.anchor).toBe(first);
    const items = request.sections.flatMap(section => section.items);
    expect(items.map(x => x.id)).toEqual([
      'open-list', 'closed-list', 'left', 'right', 'close', 'others', 'close-right', 'reopen',
    ]);
    expect(items.filter(x => x.enabled === false).map(x => x.id)).toEqual(['closed-list', 'left', 'reopen']);
    render({ ...tabs, root: 'elsewhere' });
    render();
    expect(getContextMenuRequest()).toBeNull();
    for (const item of items) act(() => { void item.onSelect(); });
    expect(edit).not.toHaveBeenCalled();
    expect(search).not.toHaveBeenCalled();
    expect(close).not.toHaveBeenCalled();
    live = false;
    press('F10', { shiftKey: true });
    press('ArrowRight', { altKey: true });
    expect(getContextMenuRequest()).toBeNull();
    live = true;
    act(() => label(2).focus());
    press('ArrowLeft', { altKey: true }, label(2));
    press('F10', { shiftKey: true }, label(2));
    expect(getContextMenuRequest()).toBeNull();
    render({ ...tabs, paths: ['a.ts', '../invalid.ts', 'b.ts'] });
    act(() => label().focus());
    press('ArrowRight', { altKey: true });
    expect(label().hasAttribute('aria-haspopup')).toBe(false);
    expect(edit).not.toHaveBeenCalled();
    expect(preview).not.toHaveBeenCalled();
  } finally {
    act(() => { hideContextMenu(); root.unmount(); });
    holder.remove();
  }
});

it.each(['mouse', 'pen'])('reorders only a live saved dock label by %s without preview or focus changes', pointerType => {
  const holder = document.createElement('section');
  const field = document.createElement('input');
  document.body.append(holder, field);
  const root = createRoot(holder);
  const paths = ['a/main.ts', 'b/main.ts', 'last.ts'];
  const tabs = { workspace: '/demo', root: 'chat', active: paths[0], paths, closed: ['older.ts'] };
  const preview = vi.fn(), edit = vi.fn(), keep = vi.fn(), close = vi.fn();
  let live = true;
  const available = () => live;
  const render = (owner = tabs, current = 'tmp.ts', compact = false) => act(() =>
    root.render(createElement(DockFileTabs, { tabs: owner, current, compact, available, edit, preview, close, keep })));
  const label = (i: number) => holder.querySelectorAll<HTMLButtonElement>('.dock-file-label')[i];
  const hit = Object.getOwnPropertyDescriptor(document, 'elementFromPoint');
  try {
    render();
    let width = 400;
    const strip = holder.querySelector<HTMLElement>('.dock-file-strip')!;
    strip.getBoundingClientRect = () => new DOMRect(0, 0, width, 30);
    for (let i = 0; i < 4; i++) {
      label(i).parentElement!.getBoundingClientRect = () => new DOMRect(100 * i, 0, 100, 30);
    }
    Object.defineProperty(document, 'elementFromPoint', { configurable: true,
      value: (x: number) => label(Math.floor(x / 100)) });
    function pointer(type: string, x: number, init: PointerEventInit = {}, target = label(1)) {
      const event = new PointerEvent(type, {
        // jsdom recognizes pointer 1 as the active pointer for capture.
        pointerId: 1, pointerType, isPrimary: true, button: 0,
        buttons: type.endsWith('down') || type === 'pointermove' ? 1 : 0,
        clientX: x, clientY: 12, detail: 1, bubbles: true, cancelable: true, ...init,
      });
      act(() => { target.dispatchEvent(event); });
      return event;
    }
    const start = () => {
      pointer('pointerdown', 145);
      expect(pointer('mousedown', 145).defaultPrevented).toBe(true);
      pointer('pointermove', 270);
      expect(label(1).dataset.moving).toBe('true');
      expect(label(2).parentElement!.dataset.drop).toBe('after');
    };
    const finish = (x = 270, init = {}) => {
      pointer('pointerup', x, init);
      pointer('click', x);
      expect(strip.querySelector('[data-drop],[data-moving]')).toBeNull();
    };
    field.value = 'filter';
    field.focus();
    field.setSelectionRange(1, 4, 'backward');
    start();
    finish();
    expect(edit).toHaveBeenCalledExactlyOnceWith({ type: 'move', path: paths[1], to: 2 }, label(1));
    edit.mockClear();
    for (const cancel of [
      () => { render({ ...tabs, root: 'other' }); render(); },
      () => { render({ ...tabs, workspace: '/alternate' }); render(); },
      () => { render(tabs, 'tmp.ts', true); render(); },
      () => { render(tabs, 'new.ts'); render(); },
      () => window.dispatchEvent(new Event('blur')),
      () => window.dispatchEvent(new Event('resize')),
      () => document.dispatchEvent(new Event('visibilitychange')),
      () => pointer('lostpointercapture', 270),
      () => pointer('pointercancel', 270),
      () => window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', cancelable: true })),
      () => { live = false; },
      () => { width = 330; },
    ]) {
      start();
      cancel();
      finish();
      live = true;
      width = 400;
    }
    const alt = vi.fn();
    window.addEventListener('keydown', alt);
    try {
      const tap = () => new KeyboardEvent('keydown', { key: 'Alt', code: 'AltLeft', bubbles: true, cancelable: true });
      start();
      expect(field.dispatchEvent(tap())).toBe(true);
      finish();
      expect(alt).not.toHaveBeenCalled();
      expect(field.dispatchEvent(tap())).toBe(true);
      expect(alt).toHaveBeenCalledOnce();
    } finally {
      window.removeEventListener('keydown', alt);
    }
    start();
    finish(350); // The temporary preview is outside the saved strip.
    start();
    finish(270, { shiftKey: true });
    start();
    finish(270, { buttons: 1 });
    for (const init of [{ pointerType: 'touch' }, { altKey: true }, { ctrlKey: true }, { isPrimary: false }]) {
      pointer('pointerdown', 145, init);
      pointer('pointermove', 270, init);
      pointer('pointerup', 270, init);
    }
    pointer('pointerdown', 350, {}, label(3));
    pointer('pointermove', 120, {}, label(3));
    pointer('pointerup', 120, {}, label(3));
    expect(edit).not.toHaveBeenCalled();
    expect(preview).not.toHaveBeenCalled();
    expect(close).not.toHaveBeenCalled();
    expect(keep).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(field);
    expect([field.selectionStart, field.selectionEnd, field.selectionDirection]).toEqual([1, 4, 'backward']);
    pointer('pointerdown', 145);
    pointer('pointerup', 146);
    pointer('click', 146);
    expect(preview).toHaveBeenCalledExactlyOnceWith(paths[1]);
    expect(document.activeElement).toBe(label(1));
  } finally {
    act(() => root.unmount());
    holder.remove();
    field.remove();
    if (hit) Object.defineProperty(document, 'elementFromPoint', hit);
    else Reflect.deleteProperty(document, 'elementFromPoint');
  }
});
