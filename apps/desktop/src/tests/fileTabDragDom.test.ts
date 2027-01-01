// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { FileTabsBar } from '../components/FileTabsBar';
import type { FileTabs } from '../lib/fileTabs';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const tabs: FileTabs = {
  workspace: '/work', root: 'chat', active: 'src/main.rs',
  paths: ['src/main.rs', 'tests/main.rs', 'notes.md'], closed: [],
};
const action = vi.fn();
const current = vi.fn();
const originalHit = Object.getOwnPropertyDescriptor(document, 'elementFromPoint');
let container: HTMLDivElement;
let strip: HTMLDivElement;
let origin: HTMLButtonElement;
let root: Root;

function render(owner = tabs, suspended = false) {
  act(() => root.render(createElement(FileTabsBar, {
    tabs: owner, suspended, isMac: false, overrides: {}, shortcutsCurrent: current,
    onAction: action, onNew: vi.fn(),
  })));
}

beforeEach(() => {
  action.mockReset();
  current.mockReset().mockReturnValue(true);
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
  render();
  strip = container.querySelector<HTMLDivElement>('.file-tabs')!;
  origin = strip.querySelector<HTMLButtonElement>('[aria-label="tests/main.rs"]')!;
  Object.defineProperty(document, 'elementFromPoint', { configurable: true, value: () => strip });
  strip.getBoundingClientRect = () => new DOMRect(0, 0, 300, 32);
  Array.from(strip.querySelectorAll<HTMLElement>('.file-tab')).forEach((item, i) => {
    item.getBoundingClientRect = () => new DOMRect(100 * i - strip.scrollLeft, 0, 100, 32);
  });
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  if (originalHit) Object.defineProperty(document, 'elementFromPoint', originalHit);
  else Reflect.deleteProperty(document, 'elementFromPoint');
  vi.restoreAllMocks();
});

function pointer(type: string, x: number, options: PointerEventInit = {}, target = origin) {
  const event = new MouseEvent(type, {
    clientX: x, clientY: 16, button: 0, buttons: type === 'pointerup' ? 0 : 1, bubbles: true, cancelable: true, ...options,
  });
  Object.assign(event, {
    pointerId: options.pointerId ?? 1, pointerType: options.pointerType ?? 'mouse', isPrimary: options.isPrimary ?? true,
  });
  act(() => { target.dispatchEvent(event); });
  return event;
}

function middle(type: string, options: PointerEventInit = {}, target = origin) {
  return pointer(type, 150, {
    detail: 1, button: 1, buttons: type.endsWith('down') || type === 'pointermove' ? 4 : 0, ...options,
  }, target);
}

function hold(options?: PointerEventInit) {
  middle('pointerdown', options);
  expect(middle('mousedown', options).defaultPrevented).toBe(true);
}

function release(options?: PointerEventInit) {
  middle('pointerup', options);
  middle('mouseup', options);
  expect(middle('auxclick', options).defaultPrevented).toBe(true);
}

it('closes only the matching path once on middle release and returns focus if that label had it', () => {
  origin.focus();
  hold();
  expect(action).not.toHaveBeenCalled();
  release();
  expect(action).toHaveBeenCalledExactlyOnceWith({ type: 'close', path: 'tests/main.rs' });
  expect(document.activeElement).toBe(strip.querySelector('[aria-selected="true"]'));
  release();
  expect(action).toHaveBeenCalledOnce();
});

it('retains the Find selection when middle-closing a different tab', () => {
  const field = document.createElement('input');
  strip.after(field);
  field.value = 'needle';
  field.focus();
  field.setSelectionRange(2, 5, 'backward');
  hold();
  release();
  expect(action).toHaveBeenCalledExactlyOnceWith({ type: 'close', path: 'tests/main.rs' });
  expect(document.activeElement).toBe(field);
  expect([field.selectionStart, field.selectionEnd, field.selectionDirection]).toEqual([2, 5, 'backward']);
});

it('refuses a modified press or release, non-mouse pointers and repeated or incomplete gestures', () => {
  for (const options of [{ ctrlKey: true }, { shiftKey: true }, { altKey: true }, { metaKey: true },
    { detail: 2 }, { isPrimary: false }, { pointerType: 'touch' }, { pointerType: 'pen' }]) {
    hold(options);
    release();
    hold();
    release(options);
  }
  hold();
  middle('auxclick');
  hold();
  release({ pointerId: 12 });
  hold();
  middle('pointerup');
  middle('auxclick', { pointerId: 12 });
  hold();
  middle('pointerup');
  middle('auxclick', { shiftKey: true });
  hold();
  middle('pointerup', {}, strip.querySelector<HTMLButtonElement>('[aria-selected="true"]')!);
  middle('auxclick');
  expect(action).not.toHaveBeenCalled();
});

it.each(['innerWidth', 'innerHeight'] as const)('cancels middle release when %s changes before resize', dimension => {
  const original = Object.getOwnPropertyDescriptor(window, dimension)!;
  try {
    hold();
    Object.defineProperty(window, dimension, { configurable: true, value: window[dimension] + 4 });
    release();
    expect(action).not.toHaveBeenCalled();
  } finally {
    Object.defineProperty(window, dimension, original);
  }
});

it('expires an unmatched release before a delayed auxiliary click', () => {
  vi.useFakeTimers();
  try {
    hold();
    middle('pointerup');
    vi.advanceTimersByTime(1);
    middle('auxclick');
    expect(action).not.toHaveBeenCalled();
  } finally {
    vi.useRealTimers();
  }
});

it.each(['switched', 'replaced', 'owner', 'workspace', 'overlay', 'menu', 'stale', 'inert', 'scroll', 'drag',
  'blur', 'pointercancel', 'escape'])('drops a held middle press after %s', kind => {
  hold();
  switch (kind) {
    case 'switched': render({ ...tabs, active: 'notes.md' }); render(); break;
    case 'replaced': render({ ...tabs, paths: ['src/main.rs'] }); render(); break;
    case 'owner': render({ ...tabs, root: 'other' }); render(); break;
    case 'workspace': render({ ...tabs, workspace: '/other' }); render(); break;
    case 'overlay': render(tabs, true); render(); break;
    case 'menu': {
      const menu = document.createElement('div');
      menu.setAttribute('role', 'menu');
      strip.after(menu);
      break;
    }
    case 'stale': current.mockReturnValue(false); break;
    case 'inert': container.setAttribute('inert', ''); break;
    case 'scroll': strip.dispatchEvent(new Event('scroll')); break;
    case 'drag': middle('pointermove', { clientX: 170 }); break;
    case 'escape': window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' })); break;
    case 'pointercancel': middle('pointercancel'); break;
    default: window.dispatchEvent(new Event(kind));
  }
  origin = strip.querySelector<HTMLButtonElement>('[aria-label="tests/main.rs"]')!;
  release();
  expect(action).not.toHaveBeenCalled();
});

function drag() {
  pointer('pointerdown', 150);
  pointer('pointermove', 264);
  expect(origin.dataset.moving).toBe('true');
  expect(strip.querySelector('[data-drop="after"]')?.textContent).toContain('notes.md');
}

it('moves an inactive file using its full path without activating it, then accepts a real click', () => {
  drag();
  pointer('pointerup', 264, { pointerId: 5 });
  expect(action).not.toHaveBeenCalled();
  pointer('pointerup', 264);
  pointer('click', 264, { detail: 1 });
  expect(action).toHaveBeenCalledExactlyOnceWith({ type: 'move', path: 'tests/main.rs', to: 2 });
  expect(strip.querySelector('[data-drop], [data-moving]')).toBeNull();
  pointer('pointerdown', 150);
  pointer('pointerup', 153);
  pointer('click', 153, { detail: 1 });
  expect(action).toHaveBeenLastCalledWith({ type: 'open', path: 'tests/main.rs' });
});

it('keeps scrolling at the edge without new pointer events and cancels the next frame', () => {
  Object.defineProperties(strip, { clientWidth: { value: 300 }, scrollWidth: { value: 700 } });
  const frames: FrameRequestCallback[] = [];
  vi.spyOn(window, 'requestAnimationFrame').mockImplementation((callback) => frames.push(callback));
  const cancel = vi.spyOn(window, 'cancelAnimationFrame');
  pointer('pointerdown', 150);
  pointer('pointermove', 299);
  expect(frames).toHaveLength(1);
  frames[0](0);
  expect(strip.scrollLeft).toBeGreaterThan(0);
  expect(frames).toHaveLength(2);
  pointer('pointercancel', 299);
  expect(cancel).toHaveBeenCalledWith(2);
  expect(action).not.toHaveBeenCalled();
});

it('uses a small scroll step for fine placement and accelerates near the edge', () => {
  Object.defineProperties(strip, { clientWidth: { value: 300 }, scrollWidth: { value: 700 } });
  const frames: FrameRequestCallback[] = [];
  vi.spyOn(window, 'requestAnimationFrame').mockImplementation((callback) => frames.push(callback));
  vi.spyOn(window, 'cancelAnimationFrame').mockImplementation(() => {});
  pointer('pointerdown', 150);
  pointer('pointermove', 276);
  frames[0](0);
  const first = strip.scrollLeft;
  expect(first).toBeGreaterThan(0);
  pointer('pointermove', 298);
  frames.at(-1)!(16);
  expect(strip.scrollLeft - first).toBeGreaterThan(first);
  pointer('pointercancel', 298);
});

it('cancels cleanly if the pointer ends before capture', () => {
  const capture = vi.spyOn(origin, 'setPointerCapture').mockImplementation(() => {
    throw new DOMException('Pointer released', 'NotFoundError');
  });
  pointer('pointerdown', 150);
  pointer('pointermove', 260);
  pointer('pointerup', 260);
  pointer('click', 260, { detail: 1 });
  expect(capture).toHaveBeenCalledExactlyOnceWith(1);
  expect(action).not.toHaveBeenCalled();
  expect(strip.querySelector('[data-drop], [data-moving]')).toBeNull();
});

it('leaves touch, modified clicks and other buttons alone', () => {
  for (const options of [{ pointerType: 'touch' }, { button: 1 }, { button: 2 }, { ctrlKey: true },
    { altKey: true }, { shiftKey: true }, { metaKey: true }, { isPrimary: false }]) {
    expect(pointer('pointerdown', 150, options).defaultPrevented).toBe(false);
    expect(pointer('pointermove', 25, options).defaultPrevented).toBe(false);
    expect(pointer('pointerup', 25, options).defaultPrevented).toBe(false);
    expect(strip.querySelector('[data-drop], [data-moving]')).toBeNull();
  }
  expect(action).not.toHaveBeenCalled();
});

it.each(['owner', 'workspace', 'overlay', 'inert', 'stale', 'lostpointercapture', 'pointercancel', 'blur',
  'resize', 'outside', 'escape', 'modified drop'])('cancels a drag on %s without falling through to a click', (kind) => {
  drag();
  switch (kind) {
    case 'owner': render({ ...tabs, root: 'other' }); break;
    case 'workspace': render({ ...tabs, workspace: '/other' }); break;
    case 'overlay': render(tabs, true); break;
    case 'inert': container.setAttribute('inert', ''); break;
    case 'stale': current.mockReturnValue(false); break;
    case 'lostpointercapture':
    case 'pointercancel': pointer(kind, 260); break;
    case 'escape': {
      const key = new KeyboardEvent('keydown', { key: 'Escape', cancelable: true });
      act(() => { window.dispatchEvent(key); });
      expect(key.defaultPrevented).toBe(true);
      break;
    }
    case 'outside': pointer('pointerup', 320); break;
    case 'modified drop': pointer('pointerup', 260, { altKey: true }); break;
    default: window.dispatchEvent(new Event(kind));
  }
  pointer('pointerup', 260);
  pointer('click', 260, { detail: 1 });
  expect(action).not.toHaveBeenCalled();
  expect(strip.querySelector('[data-drop], [data-moving]')).toBeNull();
  expect(window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', cancelable: true }))).toBe(true);
});

it('reveals the selected viewer tab locally on shrink and respects Find, drag, suspension and manual scroll', () => {
  const field = document.createElement('input');
  strip.after(field);
  field.value = 'needle';
  field.focus();
  field.setSelectionRange(1, 5, 'backward');
  let width = 237;
  Object.defineProperty(strip, 'clientWidth', { get: () => width });
  strip.getBoundingClientRect = () => new DOMRect(0, 0, width, 32);
  const cell = strip.children[2] as HTMLElement;
  const scrollPage = vi.fn();
  cell.scrollIntoView = scrollPage;
  const callbacks: Array<() => void> = [];
  vi.stubGlobal('ResizeObserver', class {
    constructor(notify: () => void) { callbacks.push(notify); }
    observe() {}
    disconnect() {}
  });
  try {
    const owner = { ...tabs, active: 'notes.md' };
    render(owner);
    const notify = callbacks.at(-1)!;
    const clipped = () => cell.getBoundingClientRect().right - width;
    expect(clipped()).toBeLessThanOrEqual(1);
    const initial = strip.scrollLeft;
    render(owner, true);
    width = 181;
    notify();
    expect(strip.scrollLeft).toBe(initial);
    render(owner);
    expect(clipped()).toBeLessThanOrEqual(1);
    origin.dataset.moving = 'true';
    const left = strip.scrollLeft;
    width = 141;
    notify();
    expect(strip.scrollLeft).toBe(left);
    delete origin.dataset.moving;
    container.setAttribute('inert', '');
    notify();
    expect(strip.scrollLeft).toBe(left);
    container.removeAttribute('inert');
    notify();
    expect(clipped()).toBeLessThanOrEqual(1);
    strip.scrollLeft = 20;
    strip.dispatchEvent(new Event('scroll'));
    width = 113;
    notify();
    expect(strip.scrollLeft).toBe(20);
    expect(document.activeElement).toBe(field);
    expect([field.selectionStart, field.selectionEnd, field.selectionDirection]).toEqual([1, 5, 'backward']);
    expect(scrollPage).not.toHaveBeenCalled();
    expect(action).not.toHaveBeenCalled();
  } finally {
    vi.unstubAllGlobals();
  }
});

it('retires an edge frame before a changed strip or a fresh drag can receive it', () => {
  Object.defineProperties(strip, { clientWidth: { value: 300 }, scrollWidth: { value: 700 } });
  const frames: FrameRequestCallback[] = [];
  vi.spyOn(window, 'requestAnimationFrame').mockImplementation(callback => frames.push(callback));
  vi.spyOn(window, 'cancelAnimationFrame').mockImplementation(() => {});
  pointer('pointerdown', 150);
  pointer('pointermove', 298);
  expect(frames).toHaveLength(1);
  strip.getBoundingClientRect = () => new DOMRect(0, 0, 285, 32);
  pointer('pointerup', 275);
  pointer('click', 275, { detail: 1 });
  expect(action).not.toHaveBeenCalled();
  expect(strip.querySelector('[data-drop], [data-moving]')).toBeNull();
  pointer('pointerdown', 150);
  pointer('pointermove', 23);
  expect(strip.querySelector('[data-drop="before"]')).toBe(strip.children[0]);
  frames[0](0);
  expect(strip.scrollLeft).toBe(0);
  expect(strip.querySelector('[data-drop="before"]')).toBe(strip.children[0]);
  pointer('pointerup', 23);
  expect(action).toHaveBeenCalledExactlyOnceWith({ type: 'move', path: 'tests/main.rs', to: 0 });
});

function deleteLabel(init: KeyboardEventInit = {}) {
  const event = new KeyboardEvent('keydown', {
    key: 'Delete', code: 'Delete', bubbles: true, cancelable: true, ...init,
  });
  act(() => { origin.dispatchEvent(event); });
  return event.defaultPrevented;
}

function clipActive() {
  Object.defineProperty(strip, 'clientWidth', { value: 200 });
  strip.getBoundingClientRect = () => new DOMRect(0, 0, 200, 32);
  strip.scrollLeft = 100;
  strip.dispatchEvent(new Event('scroll'));
  const active = strip.querySelector<HTMLButtonElement>('[aria-selected=true]')!;
  const cell = active.parentElement!;
  cell.scrollIntoView = vi.fn();
  expect(cell.getBoundingClientRect().right).toBe(0);
  return { active, cell };
}

it.each(['middle', 'Delete'])('reveals only the retained label when %s removes the focused tab', route => {
  origin.focus();
  const { active, cell } = clipActive();
  if (route === 'middle') {
    hold();
    expect(document.activeElement).toBe(origin);
    release();
  } else {
    expect(deleteLabel({ repeat: true })).toBe(true);
    expect(action).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(origin);
    expect(strip.scrollLeft).toBe(100);
    expect(deleteLabel()).toBe(true);
  }
  expect(action).toHaveBeenCalledExactlyOnceWith({ type: 'close', path: 'tests/main.rs' });
  expect(document.activeElement).toBe(active);
  expect(cell.getBoundingClientRect().left).toBeGreaterThanOrEqual(-1);
  expect(cell.getBoundingClientRect().right).toBeLessThanOrEqual(201);
  expect(cell.scrollIntoView).not.toHaveBeenCalled();
});

it.each(['middle', 'Delete', 'unowned'])('keeps a newer Find focus and manual position on %s close', route => {
  const field = document.createElement('input');
  strip.after(field);
  field.value = 'sought';
  origin.focus();
  const { cell } = clipActive();
  const edit = () => {
    field.focus();
    field.setSelectionRange(1, 4, 'backward');
  };
  if (route === 'unowned') {
    edit();
    expect(deleteLabel()).toBe(true);
    expect(action).not.toHaveBeenCalled();
    hold();
    release();
  } else {
    action.mockImplementationOnce(edit);
    if (route === 'middle') { hold(); release(); }
    else expect(deleteLabel()).toBe(true);
  }
  expect(action).toHaveBeenCalledExactlyOnceWith({ type: 'close', path: 'tests/main.rs' });
  expect(document.activeElement).toBe(field);
  expect([field.value, field.selectionStart, field.selectionEnd, field.selectionDirection])
    .toEqual(['sought', 1, 4, 'backward']);
  expect(strip.scrollLeft).toBe(100);
  expect(cell.scrollIntoView).not.toHaveBeenCalled();
});

it('rejects a stale, covered or composing Delete without closing or scrolling the active path', () => {
  origin.focus();
  const { cell } = clipActive();
  deleteLabel({ isComposing: true });
  deleteLabel({ keyCode: 229 });
  current.mockReturnValue(false);
  deleteLabel();
  current.mockReturnValue(true);
  const dialog = document.createElement('div');
  dialog.setAttribute('aria-modal', 'true');
  strip.after(dialog);
  deleteLabel();
  dialog.remove();
  render(tabs, true);
  deleteLabel();
  expect(action).not.toHaveBeenCalled();
  expect(document.activeElement).toBe(origin);
  expect(strip.scrollLeft).toBe(100);
  expect(cell.scrollIntoView).not.toHaveBeenCalled();
});

it.each(['field', 'tab', 'visible'])('preserves manual scrolling on earlier middle close with %s', source => {
  const field = document.createElement('input');
  strip.after(field);
  const previous = { ...tabs, active: 'notes.md' };
  Object.defineProperty(strip, 'clientWidth', { value: 150 });
  strip.getBoundingClientRect = () => new DOMRect(0, 0, 150, 32);
  for (const cell of strip.querySelectorAll<HTMLElement>('.file-tab')) {
    cell.getBoundingClientRect = () => new DOMRect(100 * [...strip.children].indexOf(cell) - strip.scrollLeft, 0, 100, 32);
  }
  render(previous);
  expect(strip.scrollLeft).toBeGreaterThan(140);
  const active = strip.querySelector<HTMLButtonElement>('[aria-selected=true]')!;
  if (source === 'tab') origin.focus();
  else {
    field.focus();
    field.value = 'needle';
    field.setSelectionRange(1, 4, 'backward');
  }
  strip.scrollLeft = source === 'visible' ? 150 : 0;
  strip.dispatchEvent(new Event('scroll'));
  expect(strip.scrollLeft).toBe(source === 'visible' ? 150 : 0);
  hold();
  release();
  expect(action).toHaveBeenCalledExactlyOnceWith({ type: 'close', path: 'tests/main.rs' });
  render({ ...previous, paths: [tabs.paths[0], tabs.paths[2]], closed: [tabs.paths[1]] });
  expect(document.activeElement).toBe(source === 'tab' ? active : field);
  if (source === 'field') {
    expect(strip.scrollLeft).toBe(0);
    expect(active.parentElement!.getBoundingClientRect().right).toBeGreaterThan(150);
    expect([field.selectionStart, field.selectionEnd, field.selectionDirection]).toEqual([1, 4, 'backward']);
  } else {
    const tab = active.parentElement!.getBoundingClientRect();
    expect(tab.left).toBeGreaterThanOrEqual(-1);
    expect(tab.right).toBeLessThanOrEqual(151);
  }
});
