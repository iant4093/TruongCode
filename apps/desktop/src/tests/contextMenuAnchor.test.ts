// @vitest-environment jsdom
import { act, createElement, StrictMode } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import {
  ContextMenuHost, getContextMenuRequest, hideContextMenu, showContextMenu, updateContextMenu,
} from '../components/ContextMenu';

let root: Root;
let scroller: HTMLElement;
let anchor: HTMLElement;
let host: HTMLElement;
let box: DOMRect;

function open(trigger = anchor, applicationMenu = false) {
  act(() => {
    showContextMenu({
      anchor: trigger, label: 'Message actions', applicationMenu, x: 25, y: 70,
      sections: [{ id: 'actions', items: [{ id: 'quote', label: 'Quote message', onSelect: vi.fn() }] }],
    });
  });
  const menu = document.querySelector('[role=menu]');
  expect(menu?.contains(document.activeElement)).toBe(true);
  return getContextMenuRequest()!.id;
}

function scroll(target: Element = scroller) {
  act(() => { target.dispatchEvent(new Event('scroll')); });
}

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  host = document.createElement('div');
  scroller = document.createElement('main');
  scroller.className = 'workbench-scroll';
  scroller.scrollTop = 72;
  anchor = document.createElement('article');
  anchor.dataset.turnId = 'first';
  box = new DOMRect(8, 38, 202, 110);
  anchor.getBoundingClientRect = () => box;
  scroller.append(anchor);
  document.body.append(scroller, host);
  root = createRoot(host);
  act(() => root.render(createElement(StrictMode, {}, createElement(ContextMenuHost))));
});

afterEach(() => {
  act(() => { hideContextMenu(); root.unmount(); });
  host.remove();
  scroller.remove();
  vi.unstubAllGlobals();
});

it('ignores a queued scroll delivered after targeting an already stationary request', () => {
  const id = open();
  const focused = document.activeElement;
  scroll();
  expect(getContextMenuRequest()?.id).toBe(id);
  expect(document.activeElement).toBe(focused);
  act(() => updateContextMenu(id, (entry) => ({ ...entry, label: 'Updated' })));
  scroll();
  expect(getContextMenuRequest()?.label).toBe('Updated');
  scroll(document.querySelector('[role=menu]')!);
  expect(getContextMenuRequest()?.id).toBe(id);
  act(() => { scroller.dispatchEvent(new WheelEvent('wheel', { deltaY: 1 })); });
  expect(getContextMenuRequest()).toBeNull();
});

it.each(['offset', 'horizontal', 'move', 'resize', 'detached', 'stale', 'hidden', 'inert', 'aria-hidden', 'css', 'modal'])(
  'dismisses a message menu when an owning scroll sees %s', (change) => {
    open();
    if (change === 'offset') scroller.scrollTop += 8;
    if (change === 'horizontal') scroller.scrollLeft += 1;
    if (change === 'move') box.y += 3;
    if (change === 'resize') box.width -= 0.5;
    if (change === 'detached') anchor.remove();
    if (change === 'stale') anchor.dataset.turnId = 'other';
    if (change === 'hidden') scroller.hidden = true;
    if (change === 'inert') scroller.setAttribute('inert', '');
    if (change === 'aria-hidden') scroller.setAttribute('aria-hidden', 'true');
    if (change === 'css') anchor.style.visibility = 'hidden';
    if (change === 'modal') host.append(Object.assign(document.createElement('dialog'), { open: true }));
    scroll();
    expect(getContextMenuRequest()).toBeNull();
  },
);

it('does not adopt a new element for the same menu, even at the same coordinates', () => {
  const id = open();
  const next = anchor.cloneNode(true) as HTMLElement;
  next.getBoundingClientRect = () => box;
  anchor.replaceWith(next);
  act(() => updateContextMenu(id, (entry) => ({ ...entry, anchor: next })));
  scroll();
  expect(getContextMenuRequest()).toBeNull();
  const fresh = open(next);
  expect(fresh).not.toBe(id);
  scroll();
  expect(getContextMenuRequest()?.id).toBe(fresh);
});

it('uses only the new position after a reopen and never transfers the exception to the app menu', () => {
  const first = open();
  scroller.scrollTop += 12;
  const second = open();
  scroll();
  expect(getContextMenuRequest()?.id).toBe(second);
  expect(second).not.toBe(first);
  scroller.scrollTop -= 12;
  scroll();
  expect(getContextMenuRequest()).toBeNull();
  open(anchor, true);
  scroll();
  expect(getContextMenuRequest()).toBeNull();
});

it('does not dismiss a normal application menu when a different transcript follows the response', () => {
  const button = document.createElement('button');
  host.append(button);
  const id = open(button, true);
  scroller.scrollTop += 50;
  scroll();
  expect(getContextMenuRequest()?.id).toBe(id);
  act(() => { scroller.dispatchEvent(new WheelEvent('wheel')); });
  expect(getContextMenuRequest()).toBeNull();
});
