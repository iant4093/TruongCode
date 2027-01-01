// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { MarkdownView } from '../components/MarkdownView';
import { copyToClipboard } from '../lib/clipboard';
import { selectedMarkdown } from '../lib/markdownQuote';
import { createTranscriptScanner } from '../lib/findDom';

vi.mock('../lib/clipboard', () => ({ copyToClipboard: vi.fn(async () => true) }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
let host: HTMLDivElement;
let root: Root;
const original = Object.getOwnPropertyDescriptor(Range.prototype, 'getClientRects');
beforeEach(() => {
  host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
  Object.defineProperty(Range.prototype, 'getClientRects', {
    configurable: true, value: () => [new DOMRect(30, 60, 40, 20)],
  });
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.clearAllMocks();
  if (original) Object.defineProperty(Range.prototype, 'getClientRects', original);
  else Reflect.deleteProperty(Range.prototype, 'getClientRects');
});
const fence = (body: string) => '~~~ui\n' + body + '\n~~~';
const sketch = 'screen Projects\n  title Activity\n  kv Pins: {done} 72 · saved\n  toggle {off} Enable\n  button {primary} Remove';
function render(text: string, uiPreviews = true) {
  act(() => root.render(createElement(MarkdownView, { text, uiPreviews, mermaid: 'closed' })));
}
function get<T extends HTMLElement = HTMLElement>(selector: string) {
  const node = host.querySelector<T>(selector);
  if (!node) throw Error('Missing ' + selector);
  return node;
}

it('counts the rendered children, including arrows and labels, for the four-item row boundary', () => {
  const items = '  title One\n  arrow\n  title Two\n  button Three';
  render(fence('row\n' + items + '\nrow Label\n' + items));
  const rows = [...host.querySelectorAll('.ui-row')];
  expect(rows.map(row => row.childElementCount)).toEqual([4, 5]);
  expect(rows.map(row => row.hasAttribute('data-short-row'))).toEqual([true, false]);
});

it('draws an inert, selectable preview and copies the actual source, including blank lines', async () => {
  render('Header\n\n' + fence(sketch + '\n') + '\n\nAfter');
  expect(get('.md-code-lang').textContent).toBe('UI mockup');
  expect(get('.ui-tag-good').textContent).toBe('done');
  expect(get('.ui-switch').textContent).toBe('Off');
  expect(get('.ui-primary').textContent).toBe('Remove');
  const preview = get('.ui-sketch');
  expect(preview.querySelector('input,button,a,textarea,[tabindex],[contenteditable]')).toBeNull();
  const selection = document.createRange();
  selection.selectNodeContents(get('.ui-title .ui-value'));
  window.getSelection()!.removeAllRanges();
  window.getSelection()!.addRange(selection);
  expect(selectedMarkdown(host)?.text).toBe('Activity');
  expect(get('pre').hidden).toBe(true);
  await act(async () => get('[data-code-copy]').click());
  expect(copyToClipboard).toHaveBeenCalledWith(sketch + '\n', expect.any(Function), expect.any(HTMLElement), { exact: true });
  const toggle = get('button.md-ui-toggle');
  toggle.focus();
  toggle.click();
  expect(document.activeElement).toBe(toggle);
  expect(preview.hidden).toBe(true);
  expect(get('pre').hidden).toBe(false);
  expect(get('code').textContent).toBe(sketch + '\n');
  toggle.click();
  expect(preview.hidden).toBe(false);
});

it('exposes only the current representation to Find and resets choices on content change', () => {
  render(fence(sketch) + '\n\n' + fence('box Data'));
  const count = (query: string) => createTranscriptScanner(query)(host, document.body, 0, false).total;
  expect(count('Activity')).toBe(1);
  expect(count('toggle')).toBe(0);
  get('.md-ui-toggle').click();
  expect(count('Activity')).toBe(1);
  expect(count('toggle')).toBe(1);
  expect(host.querySelectorAll('.ui-sketch[hidden]')).toHaveLength(1);
  render(fence('phone Other'));
  expect(get('.ui-sketch').hidden).toBe(false);
  expect(count('Activity')).toBe(0);
});

it('never interprets supplied labels or tones as Markdown, links, raw markup or CSS', () => {
  const raw = '<img onerror="boom" src=x>';
  const id = '@session:10000000-0000-4000-8000-100000000001';
  render(fence('box\n  title ' + raw + '\n  item {x" style="position:fixed} [open](https://example.org)\n  text ' + id));
  const preview = get('.ui-sketch');
  expect(preview.querySelector('img,script,a,style,button,[style],[href],[src]')).toBeNull();
  expect(get('.ui-title').textContent).toBe(raw);
  expect(get('.ui-tag').textContent).toBe('x" style="position:fixed');
  expect(preview.textContent).toContain(id);
});

it.each([
  ['other Markdown surface', fence(sketch), false],
  ['unknown part', fence('box\n  eval script'), true],
  ['unclosed', '~~~ui\n' + sketch, true],
  ['other language', '~~~js\n' + sketch + '\n~~~', true],
  ['info string', '~~~ui extras\n' + sketch + '\n~~~', true],
  ['literal example', '~~~~code\n' + fence(sketch) + '\n~~~~', true],
  ['oversize', fence('text ' + 'A'.repeat(65535)), true],
  ['line budget', fence('row\n' + '  arrow\n'.repeat(120)), true],
] as const)('keeps ordinary source for %s', (_, input, enabled) => {
  render(input, enabled);
  expect(host.querySelector('.md-ui-toggle,.ui-sketch')).toBeNull();
  expect(get('pre').hidden).toBe(false);
});

it('bounds previews per response and keeps the rest intact', () => {
  render(Array.from({ length: 10 }, (_, i) => fence('box Test ' + i)).join('\n\n'));
  expect(host.querySelectorAll('.md-ui')).toHaveLength(8);
  expect(host.querySelectorAll('pre:not([hidden])')).toHaveLength(2);
  expect(host.querySelectorAll('code')).toHaveLength(10);
});
