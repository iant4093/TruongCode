// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { observeCodeBlocks } from '../lib/codeBlocks';
import { renderMarkdown } from '../lib/markdown';

const stop = new Set<() => void>();
const sizes = new Map<Element, number>();
let shell: HTMLElement;
let resize: (entries?: { target: Element }[]) => void;
let width: number;
let observers: number;
let fonts: EventTarget;
const disconnect = vi.fn();
const unobserve = vi.fn();
const initialFonts = Object.getOwnPropertyDescriptor(document, 'fonts');

function fixture(pixels: number, label = 'plain', text = 'const value = 1;') {
  const root = document.createElement('div');
  root.className = 'transcript-content';
  root.innerHTML = renderMarkdown('~~~' + label + '\n' + text + '\n~~~');
  shell.append(root);
  const card = root.querySelector<HTMLElement>('.md-code')!;
  const pre = card.querySelector('pre')!;
  const code = pre.querySelector('code')!;
  const button = card.querySelector<HTMLButtonElement>('[data-code-wrap]')!;
  sizes.set(code, pixels);
  const release = observeCodeBlocks(root, new Map())!;
  stop.add(release);
  return { card, pre, code, button, release: () => { stop.delete(release); release(); } };
}

beforeEach(() => {
  shell = document.createElement('main');
  shell.className = 'workbench-shell';
  document.body.append(shell);
  width = 350;
  fonts = new EventTarget();
  Object.defineProperty(document, 'fonts', { value: fonts, configurable: true });
  observers = 0;
  unobserve.mockClear();
  disconnect.mockClear();
  vi.stubGlobal('ResizeObserver', class {
    constructor(callback: typeof resize) { resize = callback; observers++; }
    observe() {}
    unobserve = unobserve;
    disconnect = disconnect;
  });
  vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function (this: Element) {
    if (sizes.has(this) && !this.closest('[data-code-wrapped]')) {
      return new DOMRect(-(this.parentElement?.scrollLeft ?? 0), 0, sizes.get(this), 80);
    }
    return new DOMRect(0, 0, width, 80);
  });
});

afterEach(() => {
  for (const release of stop) release();
  stop.clear();
  sizes.clear();
  shell.remove();
  document.documentElement.style.removeProperty('--ui-zoom');
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  if (initialFonts) Object.defineProperty(document, 'fonts', initialFonts);
  else Reflect.deleteProperty(document, 'fonts');
});

it('reads natural widths for an entire chat before exposing any Wrap controls', async () => {
  const rows = Array.from({ length: 70 }, () => fixture(401));
  const last = rows.at(-1)!;
  const reads: number[] = [];
  last.code.getBoundingClientRect = () => {
    reads.push(rows.filter(row => !row.button.hidden).length);
    return new DOMRect(0, 0, 401, 60);
  };
  await Promise.resolve();
  expect(observers).toBe(1);
  expect(reads).toEqual([0]);
  expect(rows.every(row => !row.button.hidden && row.pre.tabIndex === 0 && row.card.hasAttribute('data-code-fade'))).toBe(true);
  width = 500;
  resize(rows.map(row => ({ target: row.pre })));
  expect(reads).toEqual([0, 70]);
  expect(rows.every(row => row.button.hidden && !row.card.hasAttribute('data-code-fade'))).toBe(true);
  // Changing only the block height should not pay for another code measurement.
  resize(rows.map(row => ({ target: row.pre })));
  expect(reads).toEqual([0, 70]);
});

it('does not replace the text or mutate attributes on controls that still fit', async () => {
  const { button, card } = fixture(175);
  const label = button.firstChild;
  const records: MutationRecord[] = [];
  const mutations = new MutationObserver(changes => records.push(...changes));
  mutations.observe(card, { subtree: true, attributes: true, childList: true });
  await Promise.resolve();
  width = 200;
  resize();
  fonts.dispatchEvent(new Event('loadingdone'));
  await Promise.resolve();
  await Promise.resolve();
  expect(button.firstChild).toBe(label);
  expect(records).toHaveLength(0);
  mutations.disconnect();
});

it('handles font changes at a fixed width, retaining keyboard focus and exact selected nodes', async () => {
  const { card, pre, button, code } = fixture(640, 'text', '    keep this selection');
  await Promise.resolve();
  pre.focus();
  const selected = window.getSelection()!;
  const anchor = code.querySelector('.md-code-indent')!.lastChild!;
  selected.setBaseAndExtent(anchor, 7, anchor, 0);
  const text = selected.toString();
  expect(text).toBe('keep th');
  sizes.set(code, 280);
  fonts.dispatchEvent(new Event('loadingdone'));
  await Promise.resolve();
  expect(button.hidden).toBe(true);
  expect(document.activeElement).toBe(pre);
  expect(pre.tabIndex).toBe(-1);
  sizes.set(code, 700);
  fonts.dispatchEvent(new Event('loadingerror'));
  await Promise.resolve();
  expect(document.activeElement).toBe(pre);
  expect(pre.tabIndex).toBe(0);
  button.click();
  for (width of [0, 900, 280]) {
    resize([{ target: pre }]);
    expect(button.hidden).toBe(width === 0 || width === 900);
    expect(card.hasAttribute('data-code-wrapped')).toBe(true);
    expect(selected.anchorNode).toBe(anchor);
    expect(selected.focusNode).toBe(anchor);
    expect(selected.toString()).toBe(text);
  }
});

it('retires a discarded render before measurement and drops its listeners with the last root', async () => {
  const old = fixture(880);
  const current = fixture(700);
  old.release();
  await Promise.resolve();
  expect(old.button.hidden).toBe(true);
  expect(current.button.hidden).toBe(false);
  expect(unobserve).toHaveBeenCalledWith(old.pre);
  expect(disconnect).not.toHaveBeenCalled();
  current.release();
  expect(disconnect).toHaveBeenCalledOnce();
  width = 1000;
  fonts.dispatchEvent(new Event('loadingdone'));
  resize([{ target: current.pre }]);
  shell.setAttribute('data-wrap-code', '');
  await Promise.resolve();
  await Promise.resolve();
  expect(current.button.hidden).toBe(false);
  expect(current.card.hasAttribute('data-code-wrapped')).toBe(false);
  fixture(520);
  expect(observers).toBe(2);
});

it('recovers from hidden width with the resize fallback and a live wrapping preference', async () => {
  vi.stubGlobal('ResizeObserver', undefined);
  width = 0;
  const row = fixture(610);
  await Promise.resolve();
  expect(row.button.hidden).toBe(true);
  width = 450;
  window.dispatchEvent(new Event('resize'));
  expect(row.button.hidden).toBe(false);
  shell.setAttribute('data-wrap-code', '');
  await Promise.resolve();
  await Promise.resolve();
  expect(row.card.hasAttribute('data-code-wrapped')).toBe(true);
  expect(row.button.textContent).toBe('Unwrap');
  expect(row.card.hasAttribute('data-code-fade')).toBe(false);
  row.release();
  width = 900;
  window.dispatchEvent(new Event('resize'));
  expect(row.button.hidden).toBe(false);
});

it('keeps a wrapped fence wrapped throughout dock animation and remeasures on zoom or font change', async () => {
  const { card, pre, button, code } = fixture(510);
  await Promise.resolve();
  button.click();
  expect(card.hasAttribute('data-code-wrapped')).toBe(true);
  const changes = new MutationObserver(() => {});
  changes.observe(card, { attributes: true, attributeFilter: ['data-code-wrapped'] });
  for (width of [890, 440, 420, 540, 495]) {
    resize([{ target: pre }]);
    expect(button.hidden).toBe(width >= 510);
    expect(card.hasAttribute('data-code-wrapped')).toBe(true);
  }
  expect(changes.takeRecords()).toHaveLength(0);
  sizes.set(code, 480);
  document.documentElement.style.setProperty('--ui-zoom', '0.95');
  resize([{ target: pre }]);
  expect(button.hidden).toBe(true);
  expect(card.hasAttribute('data-code-wrapped')).toBe(true);
  sizes.set(code, 580);
  fonts.dispatchEvent(new Event('loadingdone'));
  await Promise.resolve();
  expect(button.hidden).toBe(false);
  expect(card.hasAttribute('data-code-wrapped')).toBe(true);
  changes.disconnect();
});

it('handles a single unmodified arrow only on focused, overflowing unwrapped code', async () => {
  const { code, pre, button, release } = fixture(640);
  await Promise.resolve();
  Object.defineProperties(pre, {
    scrollWidth: { value: 410 },
    clientWidth: { value: 350 },
  });
  const key = (key: string, init: KeyboardEventInit = {}, target: Element = pre) => {
    const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init });
    target.dispatchEvent(event);
    return event.defaultPrevented;
  };
  expect(pre.getAttribute('aria-keyshortcuts')).toBe('ArrowLeft ArrowRight');
  expect(key('ArrowRight')).toBe(false);
  pre.focus();
  expect(key('ArrowLeft')).toBe(false);
  expect(key('ArrowRight')).toBe(true);
  expect(pre.scrollLeft).toBe(40);
  expect(key('ArrowRight')).toBe(true);
  expect(pre.scrollLeft).toBe(60);
  expect(key('ArrowRight')).toBe(false);
  expect(key('ArrowLeft')).toBe(true);
  expect(pre.scrollLeft).toBe(20);
  expect(key('ArrowLeft')).toBe(true);
  expect(pre.scrollLeft).toBe(0);
  pre.style.direction = 'rtl';
  expect(key('ArrowRight')).toBe(false);
  expect(key('ArrowLeft')).toBe(true);
  expect(pre.scrollLeft).toBe(-40);
  expect(key('ArrowRight')).toBe(true);
  expect(pre.scrollLeft).toBe(0);
  pre.style.direction = '';
  for (const init of [
    { altKey: true }, { ctrlKey: true }, { metaKey: true }, { shiftKey: true },
    { isComposing: true }, { keyCode: 229 },
  ]) expect(key('ArrowRight', init)).toBe(false);
  expect(key('ArrowDown')).toBe(false);
  expect(key('ArrowRight', {}, code)).toBe(false);
  const selection = document.getSelection()!;
  selection.selectAllChildren(code);
  expect(key('ArrowRight')).toBe(false);
  expect(selection.toString()).toBe(code.textContent);
  selection.removeAllRanges();
  button.click();
  expect(pre.hasAttribute('aria-keyshortcuts')).toBe(false);
  expect(key('ArrowRight')).toBe(false);
  expect(pre.scrollLeft).toBe(0);
  button.click();
  shell.setAttribute('inert', '');
  expect(key('ArrowRight')).toBe(false);
  shell.removeAttribute('inert');
  width = 720;
  resize([{ target: pre }]);
  expect(key('ArrowRight')).toBe(false);
  width = 300;
  resize([{ target: pre }]);
  release();
  expect(key('ArrowRight')).toBe(false);
  expect(pre.scrollLeft).toBe(0);
});
