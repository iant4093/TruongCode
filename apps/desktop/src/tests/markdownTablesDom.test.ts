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
const unobserve = vi.fn();
const disconnect = vi.fn();
let resize: (entries?: Pick<ResizeObserverEntry, 'target' | 'contentRect'>[]) => void;
let host: HTMLDivElement;
let root: Root;
beforeEach(() => {
  observe.mockClear();
  unobserve.mockClear();
  disconnect.mockClear();
  vi.stubGlobal('ResizeObserver', class {
    observe = observe;
    unobserve = unobserve;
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

async function workbenchStyles() {
  const { readFileSync } = await import('node:fs' as string) as { readFileSync(path: string, encoding: 'utf8'): string };
  const { resolve } = await import('node:path' as string) as { resolve(...parts: string[]): string };
  return readFileSync(resolve(expect.getState().testPath!, '../../styles/workbench.css'), 'utf8');
}

it('narrows only readable prose and fitted tables, keeping code blocks and embedded previews independent', async () => {
  const css = await workbenchStyles();
  const start = css.indexOf('.workbench-shell[data-high-readability] {');
  const style = document.createElement('style');
  const markdown = css.indexOf('.md-streaming {');
  style.textContent = css.slice(markdown, css.indexOf('.md-code {', markdown)) +
    css.slice(start, css.indexOf('.workbench-shell .workbench-scroll {', start));
  document.head.append(style);
  try {
    host.className = 'workbench-shell';
    const body = '<p>Words</p><table></table><pre class="md-code"><code>sample</code></pre>';
    host.innerHTML = '<div class="turn-feed"><div class="md-body">' + body +
      '<div class="md-segment">' + body + '</div><blockquote><table></table></blockquote></div>' +
      '<div class="md-streaming">Working</div></div><div class="file-preview-markdown"><div class="md-body">' +
      body + '</div></div>';
    const sizes = (selector: string) => [...host.querySelectorAll(selector)].map(el => getComputedStyle(el).fontSize);
    const plain = sizes('p');
    const code = sizes('.md-code code');
    const tables = sizes('table');
    expect(plain).toEqual(['13.5px', '13.5px', '13.5px']);
    expect(tables).toEqual(['12px', '12px', '12px', '12px']);
    host.dataset.highReadability = 'true';
    expect(sizes('p')).toEqual(['14.5px', '14.5px', plain[2]]);
    expect(sizes('.md-streaming')).toEqual(['14.5px']);
    expect(sizes('table')).toEqual(['13.5px', '13.5px', tables[2], tables[3]]);
    expect(sizes('.md-code code')).toEqual(code);
    expect(getComputedStyle(host).getPropertyValue('--prose-limit')).toBe('560px');
    const inset = (table: Element) => getComputedStyle(table).getPropertyValue('--table-inset');
    expect(inset(host.querySelector('table')!)).toBeTruthy();
    expect(inset(host.querySelector('blockquote table')!)).toBe('');
    delete host.dataset.highReadability;
    expect(sizes('p')).toEqual(plain);
    expect(sizes('table')).toEqual(tables);
  } finally {
    style.remove();
  }
});

it('shares only the extra reply width between its gutters and limits expansion to direct tables', async () => {
  const css = await workbenchStyles();
  const start = css.indexOf('@supports (width: 1cqi)', css.indexOf('.md-body table {'));
  const style = document.createElement('style');
  style.textContent = css.slice(start, css.indexOf('.md-body table:focus-visible', start));
  document.head.append(style);
  try {
    // jsdom parses container units but has no layout. Check the actual rule
    // and selector scopes against the same DOM used by the resize observer.
    const group = style.sheet!.cssRules[0] as CSSSupportsRule;
    const rules = Array.from(group.cssRules) as CSSStyleRule[];
    const centered = rules.find(rule => rule.style.getPropertyValue('--table-space'))!;
    const rescue = rules.find(rule => rule.style.getPropertyValue('--table-limit'))!;
    const grid = (cols: number) => '<table><thead><tr>' + '<th>Metric</th>'.repeat(cols) + '</tr></thead></table>';
    host.className = 'workbench-shell';
    host.innerHTML = '<div class="turn-feed"><div class="md-body">' + grid(3) + grid(11) +
      '<div class="md-segment">' + grid(12) + '</div>' + grid(20) + '<blockquote>' + grid(20) +
      '</blockquote></div></div><div class="file-preview-markdown"><div class="md-body">' + grid(20) + '</div></div>';
    const matches = (rule: CSSStyleRule) =>
      [...host.querySelectorAll('table')].map(table => table.matches(rule.selectorText));
    for (const direction of ['ltr', 'rtl']) {
      host.dir = direction;
      expect(matches(centered)).toEqual([true, true, true, true, false, false]);
      expect(matches(rescue)).toEqual([false, false, true, true, false, false]);
    }
    expect(centered.style.getPropertyValue('min-width')).toBe('100%');
    expect(centered.style.getPropertyValue('margin-inline')).toContain('(100% - var(--table-width, 100%)) / 2');
    expect(centered.style.getPropertyValue('--table-space')).toContain('var(--table-limit, 1120px)');
    expect(rescue.style.getPropertyValue('--table-limit')).toBe('1440px');
  } finally {
    style.remove();
  }
});

it('allows genuinely wide cells extra space once, without widening nested tables or chasing reflow', () => {
  host.className = 'workbench-shell';
  const markup = '<table><thead><tr><th>Rate</th></tr></thead><tbody><tr><td>123.45 ms</td></tr></tbody></table>';
  host.innerHTML = '<div class="turn-feed"><div class="md-body">' + markup +
    '<div class="md-segment">' + markup + '</div><blockquote>' + markup + '</blockquote></div></div>';
  const body = host.querySelector<HTMLElement>('.md-body')!;
  const tables = [...body.querySelectorAll('table')];
  const [plain, segment, nested] = tables;
  const a = dimensions(plain, 1120, 1363);
  const b = dimensions(segment, 1120, 1121);
  const c = dimensions(nested, 500, 1400);
  const widened = () => tables.map(t => t.hasAttribute('data-table-wide'));
  const entry = (target: Element) => ({ target, contentRect: new DOMRect(0, 0, 1950, 800) });
  const pending: FrameRequestCallback[] = [];
  vi.stubGlobal('requestAnimationFrame', (cb: FrameRequestCallback) => pending.push(cb));
  const cancel = vi.fn();
  vi.stubGlobal('cancelAnimationFrame', cancel);
  const done = observeMarkdownTables(body)!;
  try {
    resize([entry(host)]);
    expect(widened()).toEqual([true, false, false]);
    expect(plain.tabIndex).toBe(0);
    a.size.width = 1363;
    resize([entry(plain), entry(plain.tHead!)]);
    expect(widened()).toEqual([true, false, false]);
    expect(plain.hasAttribute('tabindex')).toBe(false);
    expect(plain.style.getPropertyValue('--table-width')).toBe('1363px');
    expect(pending).toHaveLength(0);
    // A font can change the intrinsic width several times in one frame.
    b.size.content = 1200;
    resize([entry(segment.tHead!)]);
    resize([entry(segment)]);
    expect(pending).toHaveLength(1);
    expect(widened()).toEqual([true, false, false]);
    b.size.content = 1120;
    resize([entry(segment.tHead!)]);
    pending[0](1);
    expect(widened()).toEqual([true, false, false]);
    b.size.content = 1250;
    resize([entry(segment.tHead!)]);
    pending[1](2);
    expect(widened()).toEqual([true, true, false]);
    expect([a, b, c].map(item => item.read.mock.calls.length)).toEqual([2, 5, 1]);
  } finally {
    done();
  }
  expect(widened()).toEqual([false, false, false]);
  const dispose = observeMarkdownTables(body)!;
  resize([entry(segment)]);
  expect(pending).toHaveLength(3);
  dispose();
  expect(cancel).toHaveBeenCalledWith(3);
  pending[2](3);
  expect(widened()).toEqual([false, false, false]);
});

it.each(['ltr', 'rtl'])('recognizes the fractional %s scroll stop and both ends of small spans', dir => {
  const table = render();
  table.style.direction = dir;
  const { size, read } = dimensions(table, 400, 947);
  const sign = dir === 'rtl' ? -1 : 1;
  const scroll = (amount: number) => {
    table.scrollLeft = sign * amount;
    table.dispatchEvent(new Event('scroll'));
    return table.dataset.tableFade;
  };
  resize();
  expect(scroll(540)).toBe('both');
  expect(scroll(545.8333)).toBe(dir === 'rtl' ? 'right' : 'left');
  size.content = 402;
  resize();
  expect(scroll(0)).toBe(dir === 'rtl' ? 'left' : 'right');
  expect(scroll(2)).toBe(dir === 'rtl' ? 'right' : 'left');
  expect(read).toHaveBeenCalledTimes(2);
});

it('refreshes direction on focus and while panning without a resize or more dimension reads', () => {
  const table = render();
  table.style.direction = 'ltr';
  const { read } = dimensions(table);
  resize();
  expect(table.dataset.tableFade).toBe('right');
  table.style.direction = 'rtl';
  table.focus();
  expect(table.dataset.tableFade).toBe('left');
  expect(key(table, 'End')).toBe(true);
  expect(table.scrollLeft).toBe(-880);
  table.dispatchEvent(new Event('scroll'));
  expect(table.dataset.tableFade).toBe('right');
  table.style.direction = 'ltr';
  expect(key(table, 'Home')).toBe(true);
  expect(key(table, 'End')).toBe(true);
  expect(table.scrollLeft).toBe(880);
  table.dispatchEvent(new Event('scroll'));
  expect(table.dataset.tableFade).toBe('left');
  expect(read).toHaveBeenCalledTimes(1);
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

function reply(shell: HTMLElement = host) {
  shell.className = 'workbench-shell';
  const feed = shell.ownerDocument.createElement('div');
  feed.className = 'turn-feed';
  feed.innerHTML = '<div class="md-body"><table><thead><tr><th>Runtime</th></tr></thead>' +
    '<tbody><tr><td>15 ms</td></tr></tbody></table></div>';
  shell.append(feed);
  const table = feed.querySelector('table')!;
  const bounds = dimensions(table, 390, 730);
  const done = observeMarkdownTables(feed.querySelector<HTMLElement>('.md-body')!)!;
  return { table, done, ...bounds };
}

const box = (target: Element, width = 710) => ({ target, contentRect: new DOMRect(0, 0, width, 800) });

it('measures all affected replies before the first write, sharing only the shell and its width', () => {
  const a = reply();
  const notify = resize;
  const b = reply();
  const c = reply();
  const firstWrite = vi.spyOn(a.table.style, 'setProperty');
  const tab = vi.spyOn(a.table, 'tabIndex', 'set');
  const selection = document.getSelection()!;
  selection.selectAllChildren(host);
  const selected = selection.toString();
  try {
    expect(resize).toBe(notify);
    expect(observe.mock.calls.filter(([target]) => target === host)).toHaveLength(1);
    notify([box(host), box(a.table), box(a.table.tHead!), box(b.table)]);
    const counts = () => [a, b, c].map(item => item.read.mock.calls.length);
    expect(counts()).toEqual([1, 1, 1]);
    expect(c.read.mock.invocationCallOrder[0]).toBeLessThan(firstWrite.mock.invocationCallOrder[0]);
    expect(c.read.mock.invocationCallOrder[0]).toBeLessThan(tab.mock.invocationCallOrder[0]);
    expect(selection.toString()).toBe(selected);
    b.size.width = 760;
    notify([box(b.table.tHead!), box(b.table)]);
    expect(counts()).toEqual([1, 2, 1]);
    expect(b.table.hasAttribute('tabindex')).toBe(false);
    expect(a.table.tabIndex).toBe(0);
    a.done();
    expect(unobserve).toHaveBeenCalledWith(a.table.tHead);
    expect(unobserve).toHaveBeenCalledWith(a.table);
    expect(unobserve).not.toHaveBeenCalledWith(host);
    expect(disconnect).not.toHaveBeenCalled();
    notify([box(host, 695), box(a.table)]);
    expect(counts()).toEqual([1, 2, 1]);
    expect(a.table.style.getPropertyValue('--table-frame')).toBe('');
    expect(c.table.style.getPropertyValue('--table-frame')).toBe('695px');
  } finally {
    a.done();
    b.done();
    c.done();
  }
  expect(unobserve).toHaveBeenCalledWith(host);
  expect(disconnect).toHaveBeenCalledTimes(1);
  const next = reply();
  try {
    expect(resize).not.toBe(notify);
    notify([box(host), box(next.table)]);
    expect(next.read).not.toHaveBeenCalled();
    resize([box(host)]);
    expect(next.read).toHaveBeenCalledOnce();
  } finally {
    next.done();
  }
});

it('drops a scheduled write if its reply closed between the last read and the first write', () => {
  const a = reply();
  const b = reply();
  b.read.mockImplementationOnce(() => { a.done(); return 620; });
  try {
    resize([box(host)]);
    expect(a.read).toHaveBeenCalledOnce();
    expect(a.table.hasAttribute('tabindex')).toBe(false);
    expect(a.table.style.getPropertyValue('--table-width')).toBe('');
    expect(b.table.tabIndex).toBe(0);
  } finally {
    a.done();
    b.done();
  }
});

it('keeps observers independent across documents and ignores old callbacks after cleanup', () => {
  const a = reply();
  const first = resize;
  const other = document.implementation.createHTMLDocument().body;
  const b = reply(other);
  const second = resize;
  b.size.content = 390;
  try {
    expect(second).not.toBe(first);
    first([box(host), box(b.table)]);
    expect(a.read).toHaveBeenCalledOnce();
    expect(b.read).not.toHaveBeenCalled();
    a.done();
    first();
    second([box(other, 800)]);
    expect(a.read).toHaveBeenCalledOnce();
    expect(b.read).toHaveBeenCalledOnce();
    expect(b.table.style.getPropertyValue('--table-frame')).toBe('800px');
  } finally {
    a.done();
    b.done();
  }
  expect(disconnect).toHaveBeenCalledTimes(2);
});

it('measures synchronously without an observer and removes only the disposed resize listener', () => {
  vi.stubGlobal('ResizeObserver', undefined);
  const a = reply();
  const b = reply();
  try {
    expect(a.table.tabIndex).toBe(0);
    expect(b.read).toHaveBeenCalledOnce();
    a.done();
    b.size.content = 1350;
    window.dispatchEvent(new Event('resize'));
    expect(a.read).toHaveBeenCalledOnce();
    expect(b.read).toHaveBeenCalledTimes(2);
    expect(b.table.hasAttribute('data-table-wide')).toBe(true);
    b.table.focus();
    expect(key(b.table, 'End')).toBe(true);
    expect(b.table.scrollLeft).toBe(960);
  } finally {
    a.done();
    b.done();
  }
  window.dispatchEvent(new Event('resize'));
  expect(b.read).toHaveBeenCalledTimes(2);
});
