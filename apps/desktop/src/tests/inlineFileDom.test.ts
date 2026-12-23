// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { MarkdownView } from '../components/MarkdownView';
import { renderMarkdown } from '../lib/markdown';
import { resolveQuoteAnchor } from '../lib/messageQuotesDom';
import { createTranscriptScanner } from '../lib/findDom';

const getRects = Object.getOwnPropertyDescriptor(Range.prototype, 'getClientRects');
const workspace = '/repo';
const tick = String.fromCharCode(96);
const span = (text: string) => tick + text + tick;
const open = vi.fn();
let root: Root;
let host: HTMLElement;

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  host = document.createElement('article');
  host.className = 'turn';
  host.dataset.turnId = 'a';
  host.dataset.quoteRole = 'assistant';
  host.dataset.quoteMessageId = 'answer';
  document.body.append(host);
  root = createRoot(host);
});
afterEach(() => {
  document.getSelection()?.removeAllRanges();
  act(() => root.unmount());
  host.remove();
  open.mockClear();
  vi.unstubAllGlobals();
  if (getRects) Object.defineProperty(Range.prototype, 'getClientRects', getRects);
  else Reflect.deleteProperty(Range.prototype, 'getClientRects');
});

function render(text: string, project = workspace) {
  act(() => root.render(createElement(MarkdownView, { text, navigation: { workspace: project, open } })));
}

it('keeps the displayed text searchable and selectable and opens only on deliberate activation', () => {
  const source = 'Open ' + span('src/main.rs:14:7') + ' here.';
  render(source);
  const code = host.querySelector('code')!;
  expect(code.getAttribute('role')).toBe('link');
  expect(code.tabIndex).toBe(0);
  expect(host.textContent?.trim()).toBe('Open src/main.rs:14:7 here.');
  expect(resolveQuoteAnchor(code)?.messageId).toBe('answer');
  Object.defineProperty(Range.prototype, 'getClientRects', { configurable: true, value: () => [] });
  const result = createTranscriptScanner('Open src/main.rs:14:7 here.')(host, host, 0, true);
  expect(result.total).toBe(1);
  const range = document.createRange();
  range.selectNodeContents(code);
  document.getSelection()?.addRange(range);
  code.click();
  expect(open).not.toHaveBeenCalled();
  document.getSelection()?.removeAllRanges();
  code.dispatchEvent(new MouseEvent('click', { button: 1, bubbles: true }));
  code.dispatchEvent(new MouseEvent('click', { button: 0, bubbles: true, metaKey: true }));
  code.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, key: 'Enter', isComposing: true }));
  expect(open).not.toHaveBeenCalled();
  code.click();
  code.focus();
  code.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, key: 'Enter' }));
  expect(open).toHaveBeenCalledTimes(2);
  expect(open).toHaveBeenCalledWith({ kind: 'file', path: 'src/main.rs', line: 14, column: 7 }, code);
  code.textContent = 'https://example.org';
  code.click();
  render('replacement');
  code.click();
  expect(open).toHaveBeenCalledTimes(2);
});

it('excludes fenced examples, link labels, raw tags, multiline code and non-transcript views', () => {
  const snippet = span('src/main.rs');
  const prose = [
    snippet, '[' + snippet + '](docs/guide.md)', '[' + snippet + '](javascript:alert)',
    '~~~sh\nsrc/main.rs\n~~~', span('src/\nmain.rs'), '<code data-inline-file>src/main.rs</code>',
  ].join('\n\n');
  render(prose);
  expect(host.querySelectorAll('code[role=link]')).toHaveLength(1);
  expect(host.querySelector('button code')?.getAttribute('role')).toBeNull();
  expect(host.querySelector('pre code')?.getAttribute('role')).toBeNull();
  expect(renderMarkdown(prose)).not.toContain('<code data-inline-file');
  expect(renderMarkdown(snippet, { workspace, previewLinks: true })).not.toContain('data-inline-file');
  expect(host.querySelector('script, [onclick]')).toBeNull();
  expect(open).not.toHaveBeenCalled();
});
