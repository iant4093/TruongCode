// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { DockSplit } from '../components/DockSplit';
import { splitSpace } from '../lib/dockSplit';

let host: HTMLDivElement;
let root: Root;
const grip = () => host.querySelector<HTMLElement>('[role="separator"]')!;
const value = () => Number(grip().getAttribute('aria-valuenow'));
const render = (height = 630, scale = 1.2, primary: 'files' | 'review' = 'review') =>
  act(() => root.render(createElement(DockSplit, {
    space: splitSpace(1440, height)!, primary, scale, onClose: vi.fn(),
  })));
function key(key: string, extra: KeyboardEventInit = {}) {
  const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...extra });
  act(() => { grip().dispatchEvent(event); });
  return event.defaultPrevented;
}
function pointer(type: string, clientY: number, pointerId = 1, extra: PointerEventInit = {}) {
  const event = new PointerEvent(type, { clientY, pointerId, isPrimary: true, cancelable: true, bubbles: true, ...extra });
  act(() => { (type === 'pointerdown' || type === 'lostpointercapture' ? grip() : window).dispatchEvent(event); });
  return event.defaultPrevented;
}

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  host = document.createElement('div');
  host.className = 'workspace-dock-body';
  document.body.appendChild(host);
  root = createRoot(host);
  render();
});
afterEach(() => {
  act(() => root.unmount());
  expect(host.style.getPropertyValue('--dock-top-height')).toBe('');
  host.remove();
  vi.unstubAllGlobals();
});

it('offers a keyboard separator, bounds, reset and proportional resizing', () => {
  expect(value()).toBe(336);
  expect(grip().getAttribute('aria-controls')).toBe('dock-panel-review');
  expect(grip().getAttribute('aria-orientation')).toBe('horizontal');
  expect(key('ArrowUp')).toBe(false);
  grip().focus();
  expect(key('ArrowDown', { ctrlKey: true })).toBe(false);
  expect(key('End', { isComposing: true })).toBe(false);
  expect(key('Home', { keyCode: 229 })).toBe(false);
  expect(key('ArrowDown', { shiftKey: true })).toBe(true);
  expect(value()).toBe(400);
  expect(grip().getAttribute('aria-valuetext')).toBe('Review 400 pixels, Inspector 200 pixels');
  render(930, 1, 'files');
  expect(value()).toBe(600);
  expect(grip().getAttribute('aria-controls')).toBe('dock-panel-files');
  expect(key('Home')).toBe(true);
  expect(value()).toBe(224);
  expect(key('End')).toBe(true);
  expect(value()).toBe(748);
  expect(key('Enter')).toBe(true);
  expect(value()).toBe(504);
  expect(host.style.getPropertyValue('--dock-top-height')).toBe('504px');
});

it('tracks one primary pointer in zoomed coordinates, commits only release, and resets on double-click', () => {
  expect(pointer('pointerdown', 100, 1, { button: 2 })).toBe(false);
  expect(pointer('pointerdown', 100, 2, { isPrimary: false })).toBe(false);
  expect(pointer('pointerdown', 100, 3, { shiftKey: true })).toBe(false);
  expect(pointer('pointerdown', 100)).toBe(true);
  pointer('pointermove', 124, 2);
  expect(value()).toBe(336);
  pointer('pointermove', 124);
  expect(value()).toBe(356);
  pointer('pointerup', 124, 2);
  pointer('pointermove', 1000);
  expect(value()).toBe(448);
  pointer('pointerup', 1000);
  pointer('pointermove', 80);
  expect(value()).toBe(448);
  expect(grip().dataset.dragging).toBeUndefined();
  act(() => { grip().dispatchEvent(new MouseEvent('dblclick', { bubbles: true })); });
  expect(value()).toBe(336);
});

it.each(['pointercancel', 'lostpointercapture', 'blur', 'Escape', 'overlay', 'inert', 'resize', 'tab', 'zoom'])
  ('abandons an interrupted gesture on %s without committing to a later display', reason => {
    pointer('pointerdown', 100);
    pointer('pointermove', 160);
    expect(value()).toBe(386);
    if (reason === 'Escape') expect(key('Escape')).toBe(true);
    else if (reason === 'blur') act(() => { window.dispatchEvent(new Event('blur')); });
    else if (reason === 'resize') render(730);
    else if (reason === 'tab') render(630, 1.2, 'files');
    else if (reason === 'zoom') render(630, 0.9);
    else if (reason === 'inert') host.setAttribute('inert', '');
    else if (reason === 'overlay') {
      const modal = document.createElement('div');
      modal.setAttribute('aria-modal', 'true');
      host.append(modal);
    } else pointer(reason, 160);
    pointer('pointermove', 200);
    pointer('pointerup', 200);
    expect(value()).toBe(reason === 'resize' ? 392 : 336);
    expect(grip().dataset.dragging).toBeUndefined();
  });
