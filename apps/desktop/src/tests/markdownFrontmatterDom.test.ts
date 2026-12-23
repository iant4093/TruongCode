// @vitest-environment jsdom
import { act, createElement } from 'react';
import { flushSync } from 'react-dom';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { FileViewer } from '../components/FileViewer';
import type { WorkspaceFileContent } from '../contract';
import { completeFileText } from '../lib/filePathCopy';
import { scrollToMarkdownHeading } from '../lib/markdownHeadings';
import { indexMarkdown } from '../lib/markdownFind';
import { selectedMarkdown } from '../lib/markdownQuote';

let reportedSize = 0;
vi.mock('../contract', async actual => ({
  ...await actual<typeof import('../contract')>(),
  workspaceFileStat: async () => ({ exists: true, size: reportedSize, mtime_ms: 1 }),
}));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const onAdd = vi.fn();
let container: HTMLDivElement;
let root: Root;
beforeEach(() => {
  onAdd.mockClear();
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});
afterEach(() => {
  act(() => root.unmount());
  document.getSelection()?.removeAllRanges();
  container.remove();
});

const get = (selector: string) => container.querySelector<HTMLElement>(selector)!;
const click = (selector: string) => act(() => get(selector).click());
const preview = () => get('[data-markdown-preview]');
const toggle = '.md-file-header button';
const status = () => get('.file-find-bar [role=status]').textContent;
// Commit the disclosure inside act so the Find mutation observer can
// reindex the new rows before we read the status.
const disclose = () => act(async () => {
  flushSync(() => get(toggle).click());
  await Promise.resolve();
});
const find = (value: string) => act(() => {
  const input = get('.file-find-bar input');
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, value);
  input.dispatchEvent(new Event('input', { bubbles: true }));
});
function render(content: string, truncated = false) {
  const file: WorkspaceFileContent = {
    path: 'guide/readme.md', name: 'readme.md', extension: 'md', dir: 'guide', language: 'Markdown',
    content, size: new TextEncoder().encode(content).length, binary: false, truncated, mtime_ms: 1,
  };
  reportedSize = file.size;
  act(() => root.render(createElement(FileViewer, {
    path: file.path, file, loading: false, error: null, editors: [], revealLabel: 'Reveal',
    fileContext: { onAdd, matches: () => false, shortcut: 'F2' },
    onClose: vi.fn(), onRetry: vi.fn(), onOpenFile: vi.fn(), onOpenInEditor: vi.fn(), onReveal: vi.fn(),
    onRefresh: async () => null,
  })));
  return file;
}
function select(first: Node, last: Node) {
  act(() => {
    const range = document.createRange();
    range.setStartBefore(first);
    range.setEndAfter(last);
    document.getSelection()!.removeAllRanges();
    document.getSelection()!.addRange(range);
    document.dispatchEvent(new Event('selectionchange'));
  });
}

it('keeps links, raw markup and Mermaid inside properties inert and gives body headings their real anchors', () => {
  const source = [
    '---', 'link: [Example](https://example.invalid)', 'xml: <img src="local">', 'graph: |',
    '  ~~~mermaid', '  graph TD', '  A-->B', '  ~~~', 'body: title', '---', '',
    '[Jump](#body-title)', '', '# Body title', '', '~~~yaml', '---', 'a: b', '---', '~~~',
  ].join('\r\n');
  const file = render(source);
  const properties = get('[data-markdown-properties]');
  expect(properties.querySelectorAll('dt')).toHaveLength(4);
  expect(properties.querySelector('a, img, [data-code-copy], [data-md-mermaid], code, svg')).toBeNull();
  expect(properties.textContent).toContain('[Example](https://example.invalid)');
  expect(properties.textContent).toContain('~~~mermaid\ngraph TD\nA-->B\n~~~');
  expect(preview().querySelectorAll('a')).toHaveLength(1);
  expect(preview().querySelectorAll('[data-code-copy]')).toHaveLength(1);
  expect(preview().querySelectorAll('h1,h2')).toHaveLength(1);
  expect(scrollToMarkdownHeading(preview(), 'body-title')).toBe(true);
  expect(document.activeElement).toBe(preview().querySelector('h1'));
  expect(completeFileText(file, 'markdown')).toBe(source);
  click('[data-file-view-mode=source]');
  expect(get('[data-line="1"] .file-viewer-text').textContent).toBe('---');
  expect(get('[data-line="2"] .file-viewer-text').textContent).toBe('link: [Example](https://example.invalid)');
  expect(get('[data-line="10"] .file-viewer-text').textContent).toBe('---');
});

const many = ['---', 'a: **visible**', 'b: |', '  A  B', '  C', 'c: 3', 'd: 4', 'e: 5',
  'f: 6', 'g: 7', 'h: 8', 'i: Hidden', '---', '', 'Text here.'].join('\n');

it('updates live Find when properties expand, resets disclosure on refresh, and never indexes controls', async () => {
  render(many);
  expect(preview().querySelectorAll('dt')).toHaveLength(6);
  expect(get(toggle).textContent).toBe('Show all 9 properties');
  click('.file-find-toggle');
  find('**visible**');
  expect(status()).toBe('1 of 1');
  find('A  B');
  expect(status()).toBe('1 of 1');
  for (const text of ['a**visible**', 'Show all 9', 'Hidden']) {
    find(text);
    expect(status()).toBe('No matches');
  }
  get(toggle).focus();
  await disclose();
  expect(document.activeElement).toBe(get(toggle));
  expect(get(toggle).getAttribute('aria-expanded')).toBe('true');
  expect(indexMarkdown(get('[data-markdown-preview] > .md-body')).lines).toContain('Hidden');
  expect((get('.file-find-bar input') as HTMLInputElement).value).toBe('Hidden');
  await vi.waitFor(() => expect(status()).toBe('1 of 1'));
  await disclose();
  await vi.waitFor(() => expect(status()).toBe('No matches'));
  await disclose();
  render(many.replace('Hidden', 'Updated'));
  expect(get(toggle).getAttribute('aria-expanded')).toBe('false');
  expect(preview().textContent).not.toContain('Updated');
  render(many.replace('i: Hidden\n', ''));
  expect(get(toggle)).toBeNull();
  expect(preview().querySelectorAll('dt')).toHaveLength(8);
});

it('quotes the selected visible keys, values and body with boundaries but no hidden rows or buttons', () => {
  render(many);
  select(get('[data-markdown-properties] dt'), preview().querySelector('p')!);
  click('[data-markdown-quote] button');
  expect(onAdd).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
    role: 'file', text: 'a\t**visible**\nb\tA  B\nC\nc\t3\nd\t4\ne\t5\nf\t6\nText here.',
  }));
  click(toggle);
  select(get('dd:last-child pre'), get('dd:last-child pre'));
  expect(selectedMarkdown(preview())?.text).toBe('Hidden');
  click(toggle);
  click('[data-markdown-quote] button');
  expect(onAdd).toHaveBeenCalledTimes(1);
});

it('shows malformed and partial headers verbatim without compiling their fenced content', () => {
  const header = 'bad: "unterminated\n~~~mermaid\ngraph TD; A-->B;\n~~~\n[link](https://example.test)';
  render('---\n' + header + '\n---\n# Heading');
  const raw = get('[data-markdown-yaml]');
  expect(raw.textContent).toBe(header);
  expect(raw.querySelector('a, [data-md-mermaid], button')).toBeNull();
  expect(preview().querySelector('h1')?.textContent).toBe('Heading');
  select(raw, raw);
  expect(selectedMarkdown(preview())?.text).toBe(header);
  render('---\n' + header, true);
  expect(get('[data-markdown-yaml]').textContent).toBe('---\n' + header);
  expect(get('[data-markdown-quote] button').hasAttribute('disabled')).toBe(true);
});

it('bounds nodes for oversized headers without truncation or breaking Find and quote limits', () => {
  const huge = 'x'.repeat(8191) + '👩🏻‍💻' + '𐐷'.repeat(128 * 1024) + 'end';
  render('---\n' + huge + '\n---\n# Body');
  const raw = get('[data-markdown-yaml]');
  expect(raw.textContent).toBe(huge);
  expect(raw.childNodes.length).toBeLessThan(128);
  expect(raw.firstChild?.textContent?.endsWith('👩🏻‍💻')).toBe(true);
  const index = indexMarkdown(get('[data-markdown-preview] > .md-body'));
  expect(index.lines).toEqual([huge, 'Body']);
  expect(index.range({ line: 1, start: huge.length - 3, end: huge.length })?.toString()).toBe('end');
  select(raw, raw);
  expect(selectedMarkdown(preview())?.problem).toMatch(/12,000/);
});
