// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { MarkdownView } from '../components/MarkdownView';
import { StreamingText } from '../components/StreamingText';
import { searchFile } from '../lib/fileSearch';
import { indexMarkdown } from '../lib/markdownFind';
import { selectedMarkdown } from '../lib/markdownQuote';
import { observeMarkdownTables } from '../lib/markdownTables';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const grid = '| Platform | Result |\n|---|---|\n| [macOS](https://example.invalid) | success |';
const text = 'Before\n\n' + grid + '\n\nAfter';
const observe = vi.fn();
const disconnect = vi.fn();
let resize: (entries?: Pick<ResizeObserverEntry, 'target' | 'contentRect'>[]) => void;
let host: HTMLDivElement;
let root: Root;
beforeEach(() => {
  observe.mockClear();
  disconnect.mockClear();
  vi.stubGlobal('ResizeObserver', class {
    observe = observe;
    disconnect = disconnect;
    constructor(notify: () => void) { resize = notify; }
  });
  host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  document.getSelection()?.removeAllRanges();
  host.remove();
  vi.unstubAllGlobals();
});

function render(source = text) {
  act(() => root.render(createElement(MarkdownView, { text: source, mermaid: 'closed' })));
  return host.querySelector('table')!;
}

function dimensions(table: HTMLTableElement, width = 400, content = 1280) {
  const size = { width, content };
  const read = vi.fn(() => size.content);
  Object.defineProperties(table, {
    clientWidth: { get: () => size.width },
    scrollWidth: { get: read },
  });
  return { size, read };
}

function key(target: HTMLElement, key: string, options: KeyboardEventInit = {}) {
  const event = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key, ...options });
  target.dispatchEvent(event);
  return event.defaultPrevented;
}

it('keeps the table and its headings native, making only genuine overflows keyboard stops', () => {
  const table = render(text + '\n\n' + grid);
  const other = host.querySelectorAll('table')[1];
  const { size } = dimensions(table);
  dimensions(other, 400, 401);
  expect(observe).toHaveBeenCalledWith(table.tHead);
  resize();
  expect(table.tabIndex).toBe(0);
  expect(table.getAttribute('aria-keyshortcuts')).toBe('ArrowLeft ArrowRight Home End');
  expect(table.getAttribute('aria-description')).toContain('first and last columns');
  expect(table.hasAttribute('role')).toBe(false);
  expect(table.querySelectorAll('th')).toHaveLength(2);
  expect(other.hasAttribute('tabindex')).toBe(false);
  expect(other.dataset.tableFade).toBeUndefined();
  table.focus();
  size.width = 1280;
  resize();
  expect(document.activeElement).toBe(table);
  expect(table.tabIndex).toBe(-1);
  expect(table.hasAttribute('aria-keyshortcuts')).toBe(false);
  expect(table.dataset.tableFade).toBeUndefined();
  expect(key(table, 'End')).toBe(false);
  table.blur();
  expect(table.hasAttribute('tabindex')).toBe(false);
  size.width = 0;
  resize();
  expect(table.hasAttribute('tabindex')).toBe(false);
  size.width = 320;
  resize();
  expect(table.tabIndex).toBe(0);
  expect(document.activeElement).toBe(document.body);
});

it('keeps directional edges current without rereading dimensions on scroll, and disconnects on replacement', () => {
  const table = render();
  const { read } = dimensions(table);
  resize();
  expect(table.dataset.tableFade).toBe('right');
  table.focus();
  for (const [action, x, edge] of [
    ['ArrowRight', 300, 'both'], ['End', 880, 'left'], ['ArrowLeft', 580, 'both'], ['Home', 0, 'right'],
  ] as const) {
    expect(key(table, action)).toBe(true);
    expect(table.scrollLeft).toBe(x);
    table.dispatchEvent(new Event('scroll'));
    expect(table.dataset.tableFade).toBe(edge);
  }
  table.scrollLeft = 900; // overscroll
  table.dispatchEvent(new Event('scroll'));
  expect(table.dataset.tableFade).toBe('left');
  render('Only prose');
  expect(disconnect).toHaveBeenCalledTimes(1);
  resize();
  expect(read).toHaveBeenCalledTimes(1);
});

it('reports reply widths once per resize and keeps nested tables, selections and Find ranges local', () => {
  host.className = 'workbench-shell';
  const feed = document.createElement('div');
  feed.className = 'turn-feed';
  const body = document.createElement('div');
  body.className = 'md-body';
  const sample = '<table><thead><tr><th>Build time</th></tr></thead><tbody><tr><td>1.0 s</td></tr></tbody></table>';
  body.innerHTML = sample + '<div class="md-segment">' + sample + '</div><blockquote>' + sample + '</blockquote>';
  feed.append(body);
  host.append(feed);
  const [plain, segment, nested] = body.querySelectorAll('table');
  const { size, read } = dimensions(plain, 576, 576);
  dimensions(segment, 741, 741);
  dimensions(nested, 350, 700);
  const index = indexMarkdown(body);
  const hit = searchFile(index.lines, 'Build time').at(0)!;
  const selection = document.getSelection()!;
  selection.selectAllChildren(body);
  const original = selection.toString();
  const width = (table: HTMLTableElement) => table.style.getPropertyValue('--table-width');
  const dispose = observeMarkdownTables(body)!;
  try {
    expect(observe).toHaveBeenCalledWith(host);
    resize([{ target: host, contentRect: new DOMRect(0, 0, 682.25, 740) }]);
    expect([plain, segment, nested].map(width)).toEqual(['576px', '741px', '']);
    expect(plain.style.getPropertyValue('--table-frame')).toBe('682.25px');
    expect(nested.style.getPropertyValue('--table-frame')).toBe('');
    expect(plain.hasAttribute('tabindex')).toBe(false);
    expect(nested.tabIndex).toBe(0);
    size.width = 300;
    resize();
    expect(width(plain)).toBe('300px');
    expect(plain.tabIndex).toBe(0);
    plain.dispatchEvent(new Event('scroll'));
    expect(read).toHaveBeenCalledTimes(2);
    expect(index.range(hit)?.toString()).toBe('Build time');
    expect(selection.toString()).toBe(original);
  } finally {
    dispose();
  }
  resize();
  expect([plain, segment, nested].map(width)).toEqual(['', '', '']);
  expect(plain.style.getPropertyValue('--table-frame')).toBe('');
  expect(read).toHaveBeenCalledTimes(2);
});

it('only remeasures changed tables when a header, frame or sibling resizes', () => {
  host.className = 'workbench-shell';
  const markup = '<table><thead><tr><th>Owner</th></tr></thead><tbody><tr><td>Me</td></tr></tbody></table>';
  host.innerHTML = '<div class="turn-feed"><div class="md-body">' + markup +
    '<div class="md-segment">' + markup + '</div><blockquote>' + markup + '</blockquote></div></div>';
  const body = host.querySelector<HTMLElement>('.md-body')!;
  const [first, second, nested] = body.querySelectorAll('table');
  const a = dimensions(first, 600, 600);
  const b = dimensions(second, 400, 500);
  const c = dimensions(nested);
  const calls = () => [a, b, c].map(cell => cell.read.mock.calls.length);
  const entry = (target: Element, width = 671) => ({ target, contentRect: new DOMRect(0, 0, width, 800) });
  const done = observeMarkdownTables(body)!;
  try {
    resize([entry(host)]);
    expect(calls()).toEqual([1, 1, 1]);
    const styles = vi.spyOn(first.style, 'setProperty');
    b.size.content = 400;
    resize([entry(second), entry(second.tHead!), entry(host)]);
    expect(second.hasAttribute('tabindex')).toBe(false);
    expect(styles).not.toHaveBeenCalled();
    expect(calls()).toEqual([1, 2, 1]);
    a.size.content = 902;
    resize([entry(first.tHead!)]);
    expect(first.tabIndex).toBe(0);
    expect(calls()).toEqual([2, 2, 1]);
    resize([entry(host, 760.25)]);
    expect(second.style.getPropertyValue('--table-frame')).toBe('760.25px');
    expect(nested.style.getPropertyValue('--table-frame')).toBe('');
    expect(calls()).toEqual([2, 2, 1]);
    // A wide reply picks up its actual width from the subsequent table
    // observation after the browser applies the new frame constraint.
    a.size.width = 690;
    resize([entry(first)]);
    expect(first.style.getPropertyValue('--table-width')).toBe('690px');
    expect(calls()).toEqual([3, 2, 1]);
    resize([entry(nested.tHead!)]);
    expect(calls()).toEqual([3, 2, 2]);
  } finally {
    done();
  }
  resize([entry(first), entry(host)]);
  expect(first.style.getPropertyValue('--table-frame')).toBe('');
  expect(calls()).toEqual([3, 2, 2]);
});

it('pans RTL columns in visual order and leaves composition, link activation and app shortcuts alone', () => {
  const table = render();
  table.style.direction = 'rtl';
  dimensions(table);
  resize();
  expect(table.dataset.tableFade).toBe('left');
  expect(key(table, 'End')).toBe(false);
  table.focus();
  for (const options of [{ altKey: true }, { ctrlKey: true }, { metaKey: true }, { shiftKey: true },
    { keyCode: 229 }, { isComposing: true }]) {
    expect(key(table, 'ArrowLeft', options)).toBe(false);
  }
  expect(key(table, 'Tab')).toBe(false);
  expect(key(table, 'ArrowDown')).toBe(false);
  expect(key(table, 'ArrowLeft')).toBe(true);
  expect(table.scrollLeft).toBe(-300);
  expect(key(table, 'End')).toBe(true);
  expect(table.scrollLeft).toBe(-880);
  table.dispatchEvent(new Event('scroll'));
  expect(table.dataset.tableFade).toBe('right');
  const link = table.querySelector('a')!;
  link.focus();
  expect(key(link, 'Home')).toBe(false);
  expect(table.scrollLeft).toBe(-880);
});

it('preserves selections across blocks, exact Find ranges and quotes without injected control text', () => {
  const table = render();
  const { size } = dimensions(table);
  resize();
  table.focus();
  const index = indexMarkdown(host);
  const hit = searchFile(index.lines, 'success').at(0)!;
  const selection = document.getSelection()!;
  selection.selectAllChildren(host);
  const before = selection.toString();
  expect(key(table, 'ArrowRight')).toBe(false);
  expect(key(table, 'F10', { shiftKey: true })).toBe(false);
  expect(key(table, 'c', { ctrlKey: true })).toBe(false);
  size.width = 300;
  resize();
  expect(table.scrollLeft).toBe(0);
  expect(index.range(hit)?.toString()).toBe('success');
  expect(selection.toString()).toBe(before);
  expect(selectedMarkdown(host)?.text).toBe('Before\nPlatform\tResult\nmacOS\tsuccess\nAfter');
});

it('defers all table observation during streaming and until the reader releases a retained selection', () => {
  render('Plain prose | no grid');
  const stream = (body: string, streaming: boolean) =>
    act(() => root.render(createElement(StreamingText, { text: body, streaming })));
  for (let n = 1; n <= text.length; n++) stream(text.slice(0, n), true);
  const selection = document.getSelection()!;
  selection.selectAllChildren(host.querySelector('.md-streaming')!);
  stream(text, false);
  expect(selection.toString()).toContain('success');
  expect(host.querySelector('table')).toBeNull();
  expect(observe).not.toHaveBeenCalled();
  act(() => {
    selection.removeAllRanges();
    document.dispatchEvent(new Event('selectionchange'));
  });
  const table = host.querySelector('table')!;
  expect(observe).toHaveBeenCalledWith(table);
  expect(observe).toHaveBeenCalledTimes(2);
  stream(text, false);
  expect(observe).toHaveBeenCalledTimes(2);
});
