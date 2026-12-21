// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { MarkdownView } from '../components/MarkdownView';
import { MarkdownFilePreview } from '../components/MarkdownFilePreview';
import type { WorkspaceFileContent } from '../contract';
import { APPEARANCE_CHANGE_EVENT } from '../lib/preferences';
import { renderMarkdown } from '../lib/markdown';

const copy = vi.hoisted(() => vi.fn(async (_text: string) => true));
vi.mock('../lib/clipboard', async (original) => ({
  ...await original<typeof import('../lib/clipboard')>(), copyToClipboard: copy,
}));
const highlighter = vi.hoisted(() => ({ enabled: false }));
vi.mock('../lib/highlight', async (original) => ({
  ...await original<typeof import('../lib/highlight')>(),
  isHighlighterReady: () => true,
  highlightCode: (code: string) => {
    if (!highlighter.enabled) return null;
    const text = document.createElement('span');
    text.textContent = code;
    return '<pre class="shiki"><code><span class="line">' + text.innerHTML + '</span></code></pre>';
  },
}));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const source = '\tconst variable = "' + 'a'.repeat(100) + '";  \n\n  // More   tabs\tand spaces  ';
const fence = (code: string, lang = 'text') => '~~~' + lang + '\n' + code + '\n~~~';
let shell: HTMLDivElement;
let container: HTMLDivElement;
let root: Root;
let resize: () => void;
let width: number;
const card = (index = 0) => container.querySelectorAll<HTMLElement>('.md-code')[index]!;
const pre = (index = 0) => card(index).querySelector('pre')!;
const wrap = (index = 0) => card(index).querySelector<HTMLButtonElement>('[data-code-wrap]')!;
const wrapped = (index = 0) => card(index).hasAttribute('data-code-wrapped');
const click = (button: HTMLButtonElement) => act(async () => button.click());
const render = (text: string) => act(async () => root.render(createElement(MarkdownView, { text })));

beforeEach(() => {
  highlighter.enabled = false;
  copy.mockClear();
  shell = document.createElement('div');
  shell.className = 'workbench-shell';
  container = document.createElement('div');
  container.className = 'transcript-content';
  shell.append(container);
  document.body.append(shell);
  root = createRoot(container);
  width = 126;
  vi.spyOn(Element.prototype, 'clientWidth', 'get').mockImplementation(() => width);
  vi.spyOn(Element.prototype, 'scrollWidth', 'get').mockImplementation(function (this: Element) {
    if (this.closest('[data-code-wrapped]')) return width;
    return Math.max(width, (this.textContent ?? '').length * 7);
  });
  vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function (this: Element) {
    if (this.tagName === 'CODE' && !this.closest('[data-code-wrapped]')) {
      return new DOMRect(-(this.parentElement?.scrollLeft ?? 0), 0, (this.textContent ?? '').length * 7, 80);
    }
    return new DOMRect(0, 0, width, 80);
  });
  vi.stubGlobal('ResizeObserver', class {
    constructor(callback: () => void) { resize = callback; }
    observe() {}
    disconnect() {}
  });
});

afterEach(() => {
  act(() => root.unmount());
  shell.remove();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

it('wraps only the selected overflowing fence and preserves source selection and copy including whitespace', async () => {
  await render([fence(source), fence(source, 'ts'), fence('fits')].join('\n\n'));
  const code = pre().querySelector('code')!;
  expect(code.textContent).toBe(source);
  const range = document.createRange();
  range.selectNodeContents(code);
  const selection = window.getSelection()!;
  selection.removeAllRanges();
  selection.addRange(range);
  expect(wrap().hidden).toBe(false);
  expect(wrap(2).hidden).toBe(true);
  expect(pre().tabIndex).toBe(0);
  expect(card().hasAttribute('data-code-fade')).toBe(true);
  pre().scrollLeft = pre().scrollWidth - pre().clientWidth;
  pre().dispatchEvent(new Event('scroll'));
  expect(card().hasAttribute('data-code-fade')).toBe(false);
  await click(wrap());
  expect(wrap().getAttribute('aria-pressed')).toBe('true');
  expect(wrapped()).toBe(true);
  expect(wrapped(1)).toBe(false);
  expect(pre().hasAttribute('tabindex')).toBe(false);
  expect(pre().querySelector('code')).toBe(code);
  expect(selection.toString()).toBe(source);
  await click(card().querySelector('[data-code-copy]')!);
  expect(copy).toHaveBeenCalledExactlyOnceWith(source);
});

it('applies chat defaults to both plain and highlighted blocks, with reversible overrides and no stale rows', async () => {
  const text = [fence(source), fence(source, 'ts')].join('\n\n');
  await render(text);
  await act(async () => { shell.setAttribute('data-wrap-code', 'true'); });
  expect([wrapped(), wrapped(1)]).toEqual([true, true]);
  await click(wrap(1));
  highlighter.enabled = true;
  await act(async () => { window.dispatchEvent(new Event(APPEARANCE_CHANGE_EVENT)); });
  expect(card().querySelector('.md-code-plain')).not.toBeNull();
  expect(card(1).querySelector('.md-code-shiki')).not.toBeNull();
  expect([wrapped(), wrapped(1)]).toEqual([true, false]);
  await click(card(1).querySelector('[data-code-copy]')!);
  expect(copy).toHaveBeenCalledExactlyOnceWith(source);
  await click(wrap(1));
  await act(async () => { shell.removeAttribute('data-wrap-code'); });
  expect([wrapped(), wrapped(1)]).toEqual([false, false]);
  await click(wrap(1));
  await render('Another message\n\n' + text);
  expect([wrapped(), wrapped(1)]).toEqual([false, false]);
});

it('remeasures unwrapped content as a nested or initially hidden block gains and loses width', async () => {
  width = 0;
  await render('> ' + fence(source).replaceAll('\n', '\n> '));
  expect(wrap().hidden).toBe(true);
  width = 170;
  resize();
  expect(wrap().hidden).toBe(false);
  await click(wrap());
  width = 2000;
  resize();
  expect(wrap().hidden).toBe(true);
  expect(card().hasAttribute('data-code-fade')).toBe(false);
  width = 160;
  resize();
  expect(wrap().hidden).toBe(false);
  expect(wrapped()).toBe(true);
});

it('separates same-content Markdown previews by path and never inherits transcript wrapping', async () => {
  shell.setAttribute('data-wrap-code', 'true');
  container.className = 'file-preview-markdown';
  const text = fence(source);
  async function preview(path: string) {
    const file: WorkspaceFileContent = {
      path, name: path, extension: 'md', dir: '', language: 'Markdown', size: text.length,
      binary: false, truncated: false, mtime_ms: 1, content: text,
    };
    await act(async () => root.render(createElement(MarkdownFilePreview, {
      file, text, revision: path, mermaid: false, ready: () => true, onClick: vi.fn(),
    })));
  }
  await preview('first.md');
  expect(wrapped()).toBe(false);
  await click(wrap());
  expect(wrapped()).toBe(true);
  await preview('second.md');
  expect(wrapped()).toBe(false);
});

it('offers a wrap action only after a matching fence closes and keeps inline code separate', () => {
  const backticks = String.fromCharCode(96).repeat(3);
  for (const delimiter of ['~~~', backticks]) {
    for (const tail of ['', '\n' + delimiter.slice(1), '\n' + delimiter + ' not closed']) {
      const partial = renderMarkdown(delimiter + 'ts\n' + source + tail);
      expect(partial).toContain('data-code-copy');
      expect(partial).not.toContain('data-code-wrap');
    }
    const closed = renderMarkdown(delimiter + 'ts\n' + source + '\n  ' + delimiter + delimiter[0] + '  \n');
    expect(closed).toContain('data-code-wrap');
  }
  expect(renderMarkdown('    ' + source)).toContain('data-code-wrap');
  const tick = String.fromCharCode(96);
  const inline = renderMarkdown(tick + 'a   b' + tick);
  expect(inline).toContain('<code>a   b</code>');
  expect(inline).not.toContain('data-code-wrap');
});

it('keeps wrap controls attached when the link callback changes without replacing the Markdown', async () => {
  const rerender = () => act(async () => root.render(createElement(MarkdownView, {
    text: fence(source), navigation: { workspace: '/work/demo', open: vi.fn() },
  })));
  await rerender();
  await click(wrap());
  expect(wrapped()).toBe(true);
  await rerender();
  expect(wrap().hidden).toBe(false);
  expect(wrapped()).toBe(true);
  await click(wrap());
  expect(wrapped()).toBe(false);
});

it('uses fractional card insets even when the browser rounds scroll width up', async () => {
  width = 140.5;
  vi.spyOn(Element.prototype, 'scrollWidth', 'get').mockReturnValue(141);
  vi.spyOn(Element.prototype, 'clientWidth', 'get').mockReturnValue(140);
  await render(fence('x'.repeat(20)));
  expect(pre().scrollWidth).toBeGreaterThan(pre().clientWidth);
  expect(wrap().hidden).toBe(true);
  expect(card().hasAttribute('data-code-fade')).toBe(false);
  width = 139.5;
  resize();
  expect(wrap().hidden).toBe(false);
});
