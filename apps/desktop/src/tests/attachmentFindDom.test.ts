// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { AttachmentContext } from '../components/AttachmentContext';
import { AttachmentFindKeymap } from '../components/AttachmentFind';
import { effectiveKeymap } from '../lib/keymap';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
let el: HTMLDivElement;
let root: Root;
const close = vi.fn();
const input = () => el.querySelector<HTMLInputElement>('.attachment-find input')!;
const trigger = () => el.querySelector<HTMLButtonElement>('[aria-label="Find in attachment"]')!;
const pre = () => el.querySelector('pre')!;
const status = () => el.querySelector('.attachment-find [role="status"]')!.textContent;
const hit = () => pre().querySelector('mark')?.textContent;

beforeEach(() => {
  close.mockReset();
  el = document.createElement('div');
  document.body.appendChild(el);
  root = createRoot(el);
});
afterEach(() => {
  act(() => root.unmount());
  vi.useRealTimers();
  vi.restoreAllMocks();
  el.remove();
});

function render(data: string, id = 'attachment', bindings = ['Mod+F']) {
  const file = { name: 'demo.txt', media_type: 'text/plain' as const, data, size: new TextEncoder().encode(data).length };
  act(() => root.render(createElement(AttachmentFindKeymap, { value: effectiveKeymap({ findInSession: bindings }, false) },
    createElement(AttachmentContext, { id, key: id, file, close }))));
}

function type(query: string) {
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input(), query);
    input().dispatchEvent(new Event('input', { bubbles: true }));
  });
}

function key(key: string, opts: KeyboardEventInit = {}) {
  const event = new KeyboardEvent('keydown', { key, ...opts, bubbles: true, cancelable: true });
  act(() => { document.activeElement!.dispatchEvent(event); });
  return event.defaultPrevented;
}

it.each([0, 8])('keeps original text at UTF-16 boundaries and steps from manual pages without a mark per match (%i ms per slice)', (step) => {
  // This search spans four chunks. Test immediate and cooperative indexing
  // independently of how much CPU the current worker receives.
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
  let now = 0;
  vi.spyOn(performance, 'now').mockImplementation(() => now += step);
  const first = 'x'.repeat(16_383) + '😀';
  const middle = 'y'.repeat(16_383) + '\r\n';
  const last = 'X😀<img src="bad">';
  render(first + middle + last);
  expect(pre().textContent).toBe(first);
  expect(key('f', { ctrlKey: true })).toBe(true);
  expect(document.activeElement).toBe(input());
  type('x😀y');
  if (step) {
    expect(status()).toBe('Searching…');
    expect(hit()).toBeUndefined();
    act(() => vi.runAllTimers());
  }
  expect(hit()).toBe('x😀y');
  expect(pre().textContent).toBe(first + 'y');
  expect(pre().childElementCount).toBe(1);
  expect(status()).toBe('1 of 1');
  type('x😀');
  expect(status()).toBe('1 of 2');
  act(() => el.querySelector<HTMLButtonElement>('[aria-label="Next preview page"]')!.click());
  expect(pre().textContent).toBe(middle);
  expect(status()).toBe('2 matches');
  expect(hit()).toBeUndefined();
  key('F3');
  expect(status()).toBe('2 of 2');
  expect(pre().textContent).toBe(last);
  expect(hit()).toBe('X😀');
  expect(pre().querySelector('img')).toBeNull();
  key('g', { shiftKey: true, ctrlKey: true });
  expect(status()).toBe('1 of 2');
  key('Enter', { shiftKey: true });
  expect(status()).toBe('2 of 2');
  type('not found');
  expect(status()).toBe('No matches');
  expect(pre().textContent).toBe(last);
  expect(el.querySelectorAll('.attachment-find button:disabled')).toHaveLength(2);
  type('x');
  expect(status()).toBe('1 of 16384');
  expect(pre().childElementCount).toBe(1);
  key('Enter', { shiftKey: true });
  expect(status()).toBe('16384 of 16384');
  key('Escape');
  expect(document.activeElement).toBe(pre());
  expect(pre().textContent).toBe(last);
  expect(pre().childElementCount).toBe(0);
  expect(close).not.toHaveBeenCalled();
  key('Escape');
  expect(close).toHaveBeenCalledOnce();
});

it('respects disabled and rebound keys, IME, text editing, inert ancestors and focus restoration', () => {
  render('note Note', 'demo', []);
  expect(key('f', { ctrlKey: true })).toBe(false);
  expect(trigger().getAttribute('aria-keyshortcuts')).toBeNull();
  expect(input()).toBeNull();
  render('note Note', 'demo', ['F7']);
  el.setAttribute('inert', '');
  expect(key('F7')).toBe(false);
  el.removeAttribute('inert');
  expect(key('F7', { isComposing: true })).toBe(false);
  expect(key('F7', { keyCode: 229 })).toBe(false);
  expect(input()).toBeNull();
  trigger().focus();
  expect(key('F7')).toBe(true);
  type('note');
  expect(key('F7')).toBe(true);
  expect([input().selectionStart, input().selectionEnd]).toEqual([0, 4]);
  expect(key('a', { ctrlKey: true })).toBe(false);
  expect(key('Enter', { isComposing: true })).toBe(false);
  expect(key('Escape', { isComposing: true })).toBe(false);
  expect(status()).toBe('1 of 2');
  expect(key('g', { ctrlKey: true })).toBe(true);
  expect(status()).toBe('2 of 2');
  act(() => el.querySelector<HTMLButtonElement>('[aria-label="Close attachment find"]')!.click());
  expect(document.activeElement).toBe(trigger());
  expect(close).not.toHaveBeenCalled();
});

it('retires pending Unicode work on an owner or accent change without stealing focus', () => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
  let now = 0;
  vi.spyOn(performance, 'now').mockImplementation(() => now += 8);
  const big = 'é'.repeat(32_768) + 'e';
  render(big);
  act(() => trigger().click());
  type('e');
  expect(status()).toBe('Searching…');
  type('é');
  expect(status()).toBe('Searching…');
  pre().focus();
  act(() => vi.runAllTimers());
  expect(status()).toBe('1 of 32768');
  expect(document.activeElement).toBe(pre());
  type('e');
  expect(status()).toBe('Searching…');
  render('fresh', 'new');
  act(() => vi.runAllTimers());
  expect(input()).toBeNull();
  expect(hit()).toBeUndefined();
  expect(pre().textContent).toBe('fresh');
  act(() => trigger().click());
  expect(input().value).toBe('');
});

it('keeps a pathological combining sequence bounded without cutting a surrogate in the search field', () => {
  const grapheme = 'e' + '\u0301'.repeat(40_000);
  render(grapheme);
  act(() => trigger().click());
  type('e');
  expect(status()).toBe('1 of 1');
  expect(pre().childElementCount).toBe(1);
  expect(pre().textContent).toBe(grapheme.slice(0, 32_768));
  type('x'.repeat(255) + '😀');
  expect(input().value).toBe('x'.repeat(255));
});

it('discards a scheduled sparse search on close and uses the latest query after reopening', () => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
  let now = 0;
  vi.spyOn(performance, 'now').mockImplementation(() => now += 8);
  const first = 'q'.repeat(32_767);
  render(first + 'ßAB' + first);
  trigger().focus();
  act(() => trigger().click());
  type('a');
  expect(status()).toBe('Searching…');
  expect(key('Escape')).toBe(true);
  expect(document.activeElement).toBe(trigger());
  act(() => vi.runAllTimers());
  expect(input()).toBeNull();
  expect(hit()).toBeUndefined();
  act(() => trigger().click());
  type('q');
  type('qssab');
  expect(status()).toBe('Searching…');
  act(() => vi.runAllTimers());
  expect(status()).toBe('1 of 1');
  expect(hit()).toBe('qßAB');
  expect(document.activeElement).toBe(input());
});
