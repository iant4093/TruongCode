// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeAll, beforeEach, expect, it, vi } from 'vitest';
import type { WorkspaceFileContent } from '../contract';
import { FileSource } from '../components/FileSource';
import { DiffView } from '../components/DiffView';
import { ReviewDiff } from '../components/ReviewDiff';
import { ensureHighlighter } from '../lib/highlight';
import { searchFile } from '../lib/fileSearch';
import { APPEARANCE_CHANGE_EVENT } from '../lib/preferences';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const source = 'fn run() {\r\n    let value = "<script>alert(1)</script>";\r\n\r\n    use_value(value);\r\n}';
const file: WorkspaceFileContent = {
  path: 'src/main.rs', name: 'main.rs', dir: 'src', extension: 'rs', language: 'Rust',
  size: source.length, mtime_ms: 1, binary: false, truncated: false, content: source,
};
const add = vi.fn();
const context = { onAdd: add, shortcut: 'Ctrl+Shift+L', matches: () => false };
let root: Root;
let node: HTMLDivElement;
beforeAll(async () => { expect(await ensureHighlighter()).toBe(true); });
beforeEach(() => {
  node = document.createElement('div');
  document.body.appendChild(node);
  root = createRoot(node);
  add.mockClear();
});
afterEach(() => {
  document.getSelection()?.removeAllRanges();
  act(() => root.unmount());
  node.remove();
  delete document.documentElement.dataset.resolvedScheme;
});
const render = (overrides: Partial<WorkspaceFileContent> = {}) =>
  act(() => root.render(createElement(FileSource, { file: { ...file, ...overrides }, context })));
const allText = () => Array.from(node.querySelectorAll('code'), (line) => line.textContent);

it('preserves whitespace and markup as text and recolors a source file when the theme changes', () => {
  render();
  const colors = () => Array.from(node.querySelectorAll<HTMLElement>('.diff-token'), (span) => span.style.color);
  const dark = colors();
  expect(new Set(dark).size).toBeGreaterThan(1);
  expect(node.querySelector('script')).toBeNull();
  expect(allText()).toEqual(source.split('\r\n'));
  document.documentElement.dataset.resolvedScheme = 'light';
  act(() => { window.dispatchEvent(new Event(APPEARANCE_CHANGE_EVENT)); });
  expect(colors()).not.toEqual(dark);
  expect(allText()).toEqual(source.split('\r\n'));
});

it('measures one occurrence across syntax spans without rebuilding the tokens or changing the selection', () => {
  render();
  const tokens = Array.from(node.querySelectorAll('.diff-token'));
  expect(tokens.length).toBeGreaterThan(2);
  const range = document.createRange();
  range.selectNodeContents(node.querySelector('[data-line="2"] code')!);
  document.getSelection()!.addRange(range);
  const selection = document.getSelection()!.toString();
  const original = Object.getOwnPropertyDescriptor(Range.prototype, 'getBoundingClientRect');
  const seen = new Set<string>();
  Object.defineProperty(Range.prototype, 'getBoundingClientRect', {
    configurable: true,
    value(this: Range) {
      seen.add(this.toString());
      return new DOMRect(60, 2, 48, 12);
    },
  });
  try {
    const hits = searchFile(source.split('\r\n'), 'fn run(');
    act(() => root.render(createElement(FileSource, { file, context, find: { hits, current: 0 } })));
    expect(seen.has('fn run(')).toBe(true);
    expect(node.querySelector('.is-current[data-file-match="0"]')).toBeTruthy();
    expect(allText()).toEqual(source.split('\r\n'));
    expect(tokens.every((token) => token.isConnected)).toBe(true);
    expect(document.getSelection()!.toString()).toBe(selection);
  } finally {
    if (original) Object.defineProperty(Range.prototype, 'getBoundingClientRect', original);
    else Reflect.deleteProperty(Range.prototype, 'getBoundingClientRect');
  }
});

it('keeps the last source line if a selection ends at the start of a later syntax token', () => {
  render();
  const start = node.querySelector('[data-line="1"] code span')!.firstChild!;
  const end = node.querySelector('[data-line="2"] code span:last-child')!.firstChild!;
  const range = document.createRange();
  range.setStart(start, 0);
  range.setEnd(end, 0);
  act(() => {
    document.getSelection()!.addRange(range);
    document.dispatchEvent(new Event('selectionchange'));
  });
  act(() => node.querySelector<HTMLButtonElement>('.file-context-bar button')!.click());
  expect(add).toHaveBeenCalledWith(expect.objectContaining({
    text: source.split('\r\n').slice(0, 2).join('\n'), detail: 'src/main.rs:1-2',
  }));
});

it('falls back to plain, unmodified source for unrecognized, minified and large input', () => {
  for (const overrides of [
    { path: 'unknown.bin', content: '<script>' },
    { content: 'a'.repeat(2001) },
    { content: 'x\n'.repeat(2001) + 'end' },
    { content: ('x'.repeat(1000) + '\n').repeat(100) + 'end' },
  ]) {
    render(overrides);
    expect(node.querySelector('.diff-token')).toBeNull();
    expect(allText().join('\n')).toBe(overrides.content);
  }
});

it('shows the function name once in both review and transcript hunk headings', () => {
  const header = '@@ -1 +1 @@ fn read()';
  const diff = ['--- a/src/main.rs', '+++ b/src/main.rs', header, '-old', '+new'].join('\n');
  for (const view of [
    createElement(DiffView, { diff }),
    createElement(ReviewDiff, { path: file.path, diff, threads: [], showComments: false, onCommentClick: vi.fn() }),
  ]) {
    act(() => root.render(view));
    expect(node.querySelector('.diff-hunk-head')!.textContent).toBe(header);
    expect(node.querySelector('.diff-lines')!.getAttribute('aria-label')).toBe(header);
  }
});
