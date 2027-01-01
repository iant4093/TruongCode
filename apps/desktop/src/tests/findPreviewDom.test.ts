// @vitest-environment jsdom
import { act, createElement, createRef } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { FindBar } from '../components/FindBar';
import type { FindPreview } from '../lib/findDom';

let host: HTMLDivElement;
let root: Root;
beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

function field(selector: string) {
  return host.querySelector<HTMLInputElement>(selector)!;
}
const number = () => field('.find-preview-number');
const slider = () => field('.find-preview-range');
const count = () => field('.find-preview-trigger');
const selected = () => Number(field('[role="option"][aria-selected=true]')?.getAttribute('aria-posinset'));
function enterValue(input: HTMLInputElement, value: string) {
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, value);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
}
function press(input: HTMLElement, key: string, init: KeyboardEventInit = {}) {
  const event = new KeyboardEvent('keydown', { key, cancelable: true, bubbles: true, ...init });
  act(() => { input.dispatchEvent(event); });
  return event.defaultPrevented;
}
function wheel(input: HTMLElement, deltaY: number, extras: WheelEventInit = {}) {
  const event = new WheelEvent('wheel', { deltaY, cancelable: true, bubbles: true, ...extras });
  act(() => { input.dispatchEvent(event); });
  return event.defaultPrevented;
}

function setup(total = 1191) {
  const page = (offset: number) => Array.from({ length: Math.min(total, 7) }, (_, n): FindPreview => ({
    index: n + offset, source: 'Prompt', before: 'Match ', match: 'query', after: ' #' + (offset + n + 1),
  }));
  const query = createRef<HTMLInputElement>();
  const pick = vi.fn();
  const other = vi.fn();
  const browse = vi.fn((_owner: FindPreview[], first: number) => page(first));
  const render = (previews = page(0)) => act(() => root.render(createElement(FindBar, {
    query: 'query', current: 0, total, previews, inputRef: query,
    onQueryChange: other, onNext: other, onPrevious: other, onClose: other, onBrowse: browse, onPick: pick,
  })));
  const owner = page(0);
  render(owner);
  act(() => query.current!.focus());
  return { query: query.current!, owner, pick, other, browse, render };
}

it('describes the keyboard route to select a match without confusing it with a pending preview', () => {
  const { query, pick } = setup();
  expect(query.getAttribute('aria-keyshortcuts')).toBe('Shift+F10');
  expect(query.title).toContain('Select match in transcript');
  expect(query.getAttribute('aria-description')).toContain(query.title);
  press(query, 'ArrowDown');
  expect(query.title).toBe('');
  expect(query.getAttribute('aria-description')).not.toContain('Select match in transcript');
  press(query, 'Escape');
  expect(query.title).toContain('Shift+F10');
  act(() => { query.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
  expect(query.dataset.composing).toBe('true');
  act(() => { query.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true })); });
  expect(query.dataset.composing).toBeUndefined();
  expect(pick).not.toHaveBeenCalled();
});

it('keeps the marked text in view on oversized previews at zoom and leaves manual scrolling alone', () => {
  host.className = 'workbench-shell';
  let resize!: () => void;
  vi.stubGlobal('ResizeObserver', class {
    constructor(callback: () => void) { resize = callback; }
    observe() {}
    disconnect() {}
  });
  const { pick, browse } = setup();
  act(() => count().click());
  act(() => number().focus());
  const list = field('[role=listbox]');
  const option = field('[role=option][aria-selected=true]');
  Object.defineProperty(list, 'currentCSSZoom', { value: 1.2 });
  list.getBoundingClientRect = () => new DOMRect(10, 50, 132, 96);
  const box = (top: number, height: number) => new DOMRect(10, 50 + (top - list.scrollTop) * 1.2, 132, height * 1.2);
  const mark = vi.spyOn(option.querySelector('mark')!, 'getBoundingClientRect');
  option.getBoundingClientRect = () => box(10, 30);
  resize();
  expect(mark).not.toHaveBeenCalled();
  option.getBoundingClientRect = () => box(100, 200);
  for (const [top, height, scroll] of [[105.25, 14, 105], [276.5, 17.25, 214], [190, 16, 160], [124, 100, 124]]) {
    list.scrollTop = 0;
    mark.mockImplementation(() => box(top, height));
    resize();
    expect(list.scrollTop).toBe(scroll);
    resize();
    expect(list.scrollTop).toBe(scroll);
  }
  list.scrollTop = 173;
  list.dispatchEvent(new Event('scroll'));
  expect(list.scrollTop).toBe(173);
  expect(document.activeElement).toBe(number());
  expect(pick).not.toHaveBeenCalled();
  expect(browse).not.toHaveBeenCalled();
});

it('previews an exact distant hit in one bounded page and commits that same row only on fresh Enter', () => {
  const { query, owner, pick, other, browse } = setup(1_000_000);
  act(() => count().click());
  act(() => number().focus());
  expect(number().selectionStart).toBe(0);
  expect(number().selectionEnd).toBe(1);
  enterValue(number(), '502003');
  expect(browse).toHaveBeenCalledExactlyOnceWith(owner, 501999);
  expect(host.querySelectorAll('[role="option"]')).toHaveLength(7);
  expect(selected()).toBe(502003);
  expect(slider().valueAsNumber).toBe(502003);
  expect(count().textContent).toBe('1 of 1000000');
  expect(document.activeElement).toBe(number());
  expect(number().getAttribute('aria-invalid')).toBe('false');
  for (const init of [{ repeat: true }, { isComposing: true }, { keyCode: 229 }, { ctrlKey: true }, { shiftKey: true }]) {
    press(number(), 'Enter', init);
  }
  expect(pick).not.toHaveBeenCalled();
  expect(press(number(), 'Enter')).toBe(true);
  expect(pick).toHaveBeenCalledOnce();
  expect(pick.mock.calls[0]![0]).toBe(browse.mock.results[0]!.value[3]);
  expect(number()).toBeNull();
  expect(document.activeElement).toBe(query);
  press(query, 'Enter', { repeat: true });
  expect(other).not.toHaveBeenCalled();
  press(query, 'Enter');
  expect(other).toHaveBeenCalledOnce();
});

it('keeps native range and editing keys and cancels without activating a result', () => {
  const { query, pick, other, browse } = setup();
  press(query, 'ArrowDown');
  act(() => slider().focus());
  for (const key of ['Home', 'End', 'ArrowLeft', 'ArrowRight', 'PageUp', 'PageDown']) {
    expect(press(slider(), key)).toBe(false);
  }
  enterValue(slider(), '1191');
  expect(browse).toHaveBeenCalledOnce();
  expect(selected()).toBe(1191);
  expect(number().value).toBe('1191');
  expect(document.activeElement).toBe(slider());
  act(() => number().focus());
  expect(press(number(), 'ArrowLeft', { shiftKey: true })).toBe(false);
  expect(press(number(), 'Backspace', { altKey: true })).toBe(false);
  expect(press(number(), 'Escape')).toBe(true);
  expect(document.activeElement).toBe(query);
  expect(slider()).toBeNull();
  expect(pick).not.toHaveBeenCalled();
  expect(other).not.toHaveBeenCalled();
});

it('rejects malformed values and avoids indexing during composition', () => {
  const { browse, pick, other } = setup();
  act(() => count().click());
  act(() => number().focus());
  for (const invalid of ['', '0', '1e2', '1192', '3.5', '90071992547409931234']) {
    enterValue(number(), invalid);
    expect(number().getAttribute('aria-invalid')).toBe('true');
    press(number(), 'Enter');
    expect(selected()).toBe(1);
  }
  act(() => { number().dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
  enterValue(number(), '241');
  press(number(), 'Enter');
  press(number(), 'Escape');
  expect(wheel(count(), 24)).toBe(false);
  expect(browse).not.toHaveBeenCalled();
  expect(pick).not.toHaveBeenCalled();
  expect(other).not.toHaveBeenCalled();
  act(() => { number().dispatchEvent(new CompositionEvent('compositionend', { bubbles: true })); });
  expect(selected()).toBe(241);
  expect(number().getAttribute('aria-invalid')).toBe('false');
  expect(browse).toHaveBeenCalledOnce();
  expect(pick).not.toHaveBeenCalled();
});

it.each(['number', 'range'])('drops a stale %s preview before activation even if its index still exists', mode => {
  const { query, render, pick, other, browse } = setup();
  act(() => count().click());
  const target = mode === 'number' ? number : slider;
  act(() => target().focus());
  enterValue(target(), '78');
  expect(selected()).toBe(78);
  render();
  expect(number().readOnly).toBe(true);
  expect(number().value).toBe('');
  expect(slider().getAttribute('aria-disabled')).toBe('true');
  expect(wheel(count(), 24)).toBe(false);
  expect(press(target(), 'Enter')).toBe(true);
  expect(pick).not.toHaveBeenCalled();
  expect(browse).toHaveBeenCalledOnce();
  expect(other).not.toHaveBeenCalled();
  expect(document.activeElement).toBe(query);
  expect(field('[role="listbox"]')).toBeNull();
});

it('blocks a replaced hover row between press and release, and expires a hidden menu', () => {
  const { render, pick, owner } = setup();
  act(() => { count().dispatchEvent(new MouseEvent('mouseover', { bubbles: true })); });
  const old = field('[aria-posinset="3"]');
  act(() => { old.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, button: 0 })); });
  render();
  const replacement = field('[aria-posinset="3"]');
  expect(replacement).toBe(old);
  act(() => { replacement.dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 1 })); });
  expect(pick).not.toHaveBeenCalled();
  render([]);
  render(owner);
  expect(field('[role="listbox"]')).toBeNull();
});

it('previews with the count wheel without taking focus and honors a short hover grace period', () => {
  vi.useFakeTimers();
  const { query, pick, other } = setup();
  const outside = document.createElement('button');
  host.before(outside);
  try {
    act(() => outside.focus());
    expect(wheel(count(), 24)).toBe(false);
    act(() => { count().dispatchEvent(new MouseEvent('mouseover', { bubbles: true })); });
    expect(wheel(count(), -10)).toBe(true);
    expect(selected()).toBe(1);
    expect(wheel(count(), -14)).toBe(true);
    expect(selected()).toBe(1191);
    expect(document.activeElement).toBe(outside);
    for (const target of [field('[role="listbox"]'), number(), query, outside]) expect(wheel(target, 24)).toBe(false);
    expect(wheel(count(), 24, { ctrlKey: true })).toBe(false);
    expect(wheel(slider(), 24, { deltaX: -32 })).toBe(false);
    expect(wheel(slider(), 120)).toBe(true);
    expect(selected()).toBe(4);
    act(() => { count().dispatchEvent(new MouseEvent('mouseout', { bubbles: true })); });
    act(() => vi.advanceTimersByTime(120));
    expect(selected()).toBe(4);
    act(() => vi.advanceTimersByTime(40));
    expect(field('[role="listbox"]')).toBeNull();
    expect(pick).not.toHaveBeenCalled();
    expect(other).not.toHaveBeenCalled();
  } finally {
    outside.remove();
  }
});

it('omits jump fields for a single page but keeps wheel navigation and explicit row picks', () => {
  const { pick, browse, other } = setup(5);
  act(() => count().click());
  expect(number()).toBeNull();
  expect(slider()).toBeNull();
  expect(wheel(count(), 1, { deltaMode: 1 })).toBe(true);
  expect(selected()).toBe(2);
  act(() => field('[aria-posinset="2"]').click());
  expect(pick).toHaveBeenCalledOnce();
  expect(pick.mock.calls[0]![0].index).toBe(1);
  expect(browse).not.toHaveBeenCalled();
  expect(other).not.toHaveBeenCalled();
});

it('keeps prompt labels as isolated text inside options and drops stale context before picking', () => {
  const { owner, render, pick, query } = setup(2);
  const show = owner.map((row): FindPreview => ({
    ...row, source: 'Reply', prompt: row.index ? 'تحقق' : '<button>Prompt</button>',
  }));
  render(show);
  press(query, 'ArrowDown');
  const option = field('[aria-posinset="1"]');
  expect(option.querySelector('bdi')?.textContent).toBe('<button>Prompt</button>');
  expect(option.querySelector('button')).toBeNull();
  expect(option.querySelector('mark')?.textContent).toBe('query');
  expect(option.getAttribute('tabindex')).toBe('-1');
  expect(document.activeElement).toBe(query);
  act(() => { option.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, button: 0 })); });
  render();
  expect(host.querySelector('.find-preview-prompt')).toBeNull();
  act(() => { option.dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 1 })); });
  expect(pick).not.toHaveBeenCalled();
  press(query, 'Escape');
  render(show);
  press(query, 'ArrowDown');
  const index = selected() - 1;
  press(query, 'Enter');
  expect(pick).toHaveBeenCalledExactlyOnceWith(show[index]);
  expect(document.activeElement).toBe(query);
});
