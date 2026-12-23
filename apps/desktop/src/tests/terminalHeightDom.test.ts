// @vitest-environment jsdom
import { act, createElement, useRef } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { TerminalStatus } from '../components/PanelStatus';
import { TERMINAL_HEIGHT_STORAGE_KEY as key } from '../lib/terminal';
import { useTerminalResize } from '../lib/terminalResize';

const originalZoom = document.documentElement.style.getPropertyValue('--ui-zoom');
const firstOwner = { sessionId: 'one' };
let root: Root;
let container: HTMLElement;
let room: number;
function Panel({ owner, shown }: { owner: object; shown: boolean }) {
  const panel = useRef<HTMLElement>(null);
  const resize = useTerminalResize(panel, shown, owner);
  return createElement('section', { ref: panel, style: { height: resize.height } },
    createElement('div', {
      role: 'separator', 'aria-valuenow': resize.height, 'aria-valuemax': resize.max,
      onKeyDown: resize.keyDown, onPointerDown: resize.begin, onDoubleClick: resize.reset,
    }));
}
function render(owner: object = firstOwner, shown = true, status?: 'pending' | 'failed') {
  act(() => root.render(createElement('main', null,
    createElement('div', { className: 'workbench-shell' },
      createElement('div', { className: 'workbench-scroll-wrap' })),
    status ? createElement(TerminalStatus, { failed: status === 'failed', retry: vi.fn(), onClose: vi.fn() })
      : createElement(Panel, { owner, shown }))));
}
const handle = () => container.querySelector<HTMLElement>('[role="separator"]')!;
const height = () => Number.parseFloat(container.querySelector('section')!.style.height);
const resize = () => act(() => { window.dispatchEvent(new Event('resize')); });
const press = (value: string, init?: KeyboardEventInit) => act(() => {
  handle().dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: value, ...init }));
});
function pointer(type: string, clientY: number, pointerId = 1) {
  const event = new MouseEvent(type, { clientY, bubbles: true, cancelable: true });
  Object.defineProperty(event, 'pointerId', { value: pointerId });
  act(() => { handle().dispatchEvent(event); });
}

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('innerHeight', 620);
  room = 428;
  document.documentElement.style.setProperty('--ui-zoom', '1.2');
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
  localStorage.setItem(key, '520');
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function(this: HTMLElement) {
    const size = this.classList.contains('workbench-shell') ? room - height() : height();
    return new DOMRect(0, 0, 640, size * Number(document.documentElement.style.getPropertyValue('--ui-zoom')));
  });
});
afterEach(() => {
  act(() => root.unmount());
  container.remove();
  document.documentElement.style.setProperty('--ui-zoom', originalZoom);
  document.body.style.userSelect = '';
  localStorage.clear();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it('reserves chat space through Find, UI zoom, window resize and hide/show without saving a clamp', async () => {
  const save = vi.spyOn(Storage.prototype, 'setItem');
  render();
  expect(height()).toBe(256);
  expect(handle().getAttribute('aria-valuemax')).toBe('256');
  const bar = document.createElement('div');
  bar.className = 'session-find-bar';
  await act(async () => { container.querySelector('.workbench-scroll-wrap')!.append(bar); });
  expect(height()).toBe(156);
  expect(handle().getAttribute('aria-valuenow')).toBe('156');
  await act(async () => { bar.remove(); });
  expect(height()).toBe(256);
  room = 800;
  resize();
  expect(height()).toBe(310);
  document.documentElement.style.setProperty('--ui-zoom', '1');
  resize();
  expect(height()).toBe(372);
  render(firstOwner, false);
  vi.stubGlobal('innerHeight', 1000);
  resize();
  render();
  expect(height()).toBe(520);
  expect(save).not.toHaveBeenCalled();
});

it('keeps the opening and failed terminal placeholders within the same bounds as the live shell', () => {
  render(firstOwner, true, 'pending');
  expect(height()).toBe(256);
  expect(document.activeElement).toBe(container.querySelector('.terminal-placeholder'));
  room = 410;
  resize();
  render(firstOwner, true, 'failed');
  expect(height()).toBe(238);
  expect(container.querySelector('[role="alert"]')).toBeTruthy();
  render();
  expect(height()).toBe(238);
  expect(localStorage.getItem(key)).toBe('520');
});

it('resizes from the effective height by keyboard and preserves the preference at a blocked limit', () => {
  render();
  press('ArrowUp');
  press('Home', { ctrlKey: true });
  press('ArrowDown', { isComposing: true });
  expect(localStorage.getItem(key)).toBe('520');
  press('ArrowDown');
  expect(height()).toBe(232);
  expect(localStorage.getItem(key)).toBe('232');
  press('Home');
  expect(height()).toBe(140);
  press('End');
  expect(height()).toBe(256);
  act(() => { handle().dispatchEvent(new MouseEvent('dblclick', { bubbles: true })); });
  expect(height()).toBe(256);
  expect(localStorage.getItem(key)).toBe('260');
});

it('scales viewport pointer deltas once and saves only movement by the initiating pointer', () => {
  render();
  pointer('pointerdown', 300);
  pointer('pointermove', 360, 2);
  pointer('pointerup', 360, 2);
  expect(height()).toBe(256);
  pointer('pointermove', 360);
  expect(height()).toBe(206);
  expect(localStorage.getItem(key)).toBe('520');
  pointer('pointerup', 360);
  expect(localStorage.getItem(key)).toBe('206');
  expect(document.body.style.userSelect).toBe('');
});

it.each(['owner', 'hide', 'cancel', 'blur', 'resize', 'unmount'])('cancels a drag on %s without a late preference write', (reason) => {
  document.body.style.userSelect = 'text';
  render();
  pointer('pointerdown', 300);
  pointer('pointermove', 360);
  expect(height()).toBe(206);
  switch (reason) {
    case 'owner': render({ sessionId: 'other' }); break;
    case 'hide': render(firstOwner, false); break;
    case 'cancel': pointer('pointercancel', 360); break;
    case 'blur': act(() => { window.dispatchEvent(new Event('blur')); }); break;
    case 'resize': resize(); break;
    case 'unmount': act(() => root.render(null)); break;
  }
  if (reason !== 'unmount') expect(height()).toBe(256);
  const late = new MouseEvent('pointerup', { clientY: 360 });
  Object.defineProperty(late, 'pointerId', { value: 1 });
  act(() => { window.dispatchEvent(late); });
  expect(document.body.style.userSelect).toBe('text');
  expect(localStorage.getItem(key)).toBe('520');
});
