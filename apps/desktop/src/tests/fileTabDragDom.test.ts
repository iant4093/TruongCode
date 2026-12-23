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

function pointer(type: string, x: number, options: Partial<PointerEventInit> = {}) {
  const event = new MouseEvent(type, {
    clientX: x, clientY: 16, button: 0, buttons: type === 'pointerup' ? 0 : 1, bubbles: true, cancelable: true, ...options,
  });
  Object.assign(event, {
    pointerId: options.pointerId ?? 1, pointerType: options.pointerType ?? 'mouse', isPrimary: options.isPrimary ?? true,
  });
  act(() => { origin.dispatchEvent(event); });
  return event;
}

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
