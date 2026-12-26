// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { MarkdownFilePreview } from '../components/MarkdownFilePreview';
import type { WorkspaceFileContent } from '../contract';
import { renderMarkdown } from '../lib/markdown';
import { indexMarkdown } from '../lib/markdownFind';
import { selectedMarkdown } from '../lib/markdownQuote';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const contents = [
  '[Docs](https://docs.example.org/page/intro "https://wrong.example.org")',
  '[**Source**](../main.rs#L2-L4 "click here")',
  '[Account](https://docs.example.org/page?access=private "spoof")',
  '[Secret](../.env)', '[Outside](../../outside.txt)', '[Heading](#intro)', '', '# Intro',
].join('\n');
const original: WorkspaceFileContent = {
  dir: 'docs', path: 'docs/notes.md', name: 'notes.md', extension: 'md', language: 'Markdown',
  mtime_ms: 1, binary: false, truncated: false, size: contents.length, content: contents,
};
const clicked = vi.fn();
let ready: boolean;
let container: HTMLDivElement;
let root: Root;
const region = () => container.querySelector<HTMLElement>('[data-markdown-preview]')!;
const tip = () => container.querySelector<HTMLElement>('[role=tooltip]')!;
const links = () => Array.from(region().querySelectorAll('a'));

function box(node: HTMLElement, height: number) {
  const rect = new DOMRect(5, 10, 200, height);
  Object.defineProperty(node, 'getBoundingClientRect', { value: () => rect, configurable: true });
  Object.defineProperty(node, 'getClientRects', { value: () => [rect], configurable: true });
}
beforeEach(() => {
  clicked.mockClear();
  ready = true;
  container = document.createElement('div');
  box(container, 360);
  document.body.append(container);
  root = createRoot(container);
});
afterEach(() => {
  act(() => root.unmount());
  document.getSelection()?.removeAllRanges();
  container.remove();
});

function render(file = original, workspace: string | undefined = '/project', blocked?: string) {
  act(() => root.render(createElement(MarkdownFilePreview, {
    file, text: file.content, mermaid: true, ready: () => ready,
    workspace, revision: String(file.mtime_ms), onClick: clicked, blocked,
  })));
  box(region().parentElement!, 300);
  for (const link of links()) box(link, 16);
}
function point(node: Element) {
  node.dispatchEvent(new MouseEvent('pointerover', { bubbles: true }));
}
async function focus(node: HTMLElement) {
  await act(async () => {
    node.focus();
    await new Promise(resolve => requestAnimationFrame(resolve));
  });
}
function expectClosed() {
  expect(tip().hidden).toBe(true);
  expect(tip().textContent).toBe('');
  expect(region().querySelector('[aria-describedby]')).toBeNull();
}

it('keeps code searchable and quotable, with keyboard hints only from a complete viewer snapshot', async () => {
  const text = 'Use `../src/lib.rs:2:3` and [`main.ts`](a.md) or `secret.json`.\n\n~~~txt\nmain.ts\n~~~';
  const file = { ...original, content: text };
  render(file);
  const [first, second] = links();
  expect(links()).toHaveLength(2);
  expect(first.getAttribute('href')).toBe('../src/lib.rs#L2C3');
  expect(second.getAttribute('href')).toBe('a.md');
  expect(second.querySelector('a')).toBeNull();
  await focus(first);
  expect(tip().textContent).toBe('File · src/lib.rs:2:3');
  expect(first.getAttribute('aria-describedby')).toBe(tip().id);
  expect(indexMarkdown(region().querySelector<HTMLElement>('.md-body')!).lines[0])
    .toBe('Use ../src/lib.rs:2:3 and main.ts or secret.json.');
  document.getSelection()!.selectAllChildren(first);
  expect(selectedMarkdown(region())?.text).toBe('../src/lib.rs:2:3');
  document.getSelection()!.removeAllRanges();
  render(file, '/project', 'Checking file');
  expect(region().querySelector('[data-inline-file]')).toBeNull();
  expectClosed();
  render({ ...file, truncated: true });
  expect(region().querySelector('[data-inline-file]')).toBeNull();
  expect(clicked).not.toHaveBeenCalled();
});

it('bounds generated links across diagram segments without consuming authored links or code text', async () => {
  const group = Array.from({ length: 90 }, (_, n) => '`file-' + n + '.ts`').join(' ');
  render({ ...original, content: group + '\n\n```mermaid\nflowchart LR\nA-->B\n```\n\n' + group + ' [end](end.md)' });
  expect(region().querySelectorAll('[data-md-segment]')).toHaveLength(2);
  expect(region().querySelectorAll('a[data-inline-file]')).toHaveLength(128);
  expect(region().querySelectorAll('[data-md-segment] code')).toHaveLength(180);
  expect(links().at(-1)?.getAttribute('href')).toBe('end.md');
  // The lazy renderer can move focus while measuring SVG in the document.
  await act(async () => { await vi.dynamicImportSettled(); });
});

it('discards spoofed anchor and nested image titles only in previews and keeps authored links intact', () => {
  const source = '[**![alt](image.png "inner")**](docs.md "outer") ![normal](else.png "caption")';
  const normal = renderMarkdown(source);
  expect(normal).toContain('title="outer"');
  expect(normal).toContain('title="inner"');
  const file = renderMarkdown(source, { previewLinks: true });
  expect(file).toContain('href="docs.md"');
  expect(file).toContain('alt="alt"');
  expect(file).not.toContain('inner');
  expect(file).not.toContain('outer');
  expect(file).toContain('title="caption"');
  expect(renderMarkdown(source)).toBe(normal);
});

it('describes a hovered destination in a read-only preview without disclosing the source URL or changing focus', () => {
  render();
  const [docs, source, query, secret, outside, heading] = links();
  expect(region().querySelector('[title]')).toBeNull();
  expect(links().map(link => link.getAttribute('tabindex'))).toEqual(['0', '0', '-1', '-1', '-1', '0']);
  region().focus();
  for (const [target, expected] of [
    [docs, 'Website · docs.example.org'], [source.firstElementChild!, 'File · main.rs:2–4'],
    [query, 'Website · docs.example.org'], [secret, 'Workspace link'],
    [outside, 'Link unavailable'], [heading, 'Section · #intro'],
  ] as const) {
    point(target);
    expect(tip().hidden).toBe(false);
    expect(tip().textContent).toBe(expected);
    expect(region().contains(tip())).toBe(false);
    expect(document.activeElement).toBe(region());
    target.dispatchEvent(new MouseEvent('pointerout', { bubbles: true }));
    expectClosed();
  }
  expect(clicked).not.toHaveBeenCalled();
});

it('keeps the accessible name, Find and selection separate and releases the exact description on activation', async () => {
  render();
  const [docs, source] = links();
  await focus(source);
  expect(document.activeElement).toBe(source);
  expect(source.getAttribute('aria-describedby')).toBe(tip().id);
  expect(tip().textContent).toBe('File · main.rs:2–4');
  const index = indexMarkdown(region().querySelector<HTMLElement>('.md-body')!);
  expect(index.lines.join(' ')).not.toContain('main.rs');
  document.getSelection()!.selectAllChildren(source);
  document.dispatchEvent(new Event('selectionchange'));
  expectClosed();
  point(docs);
  expectClosed();
  expect(selectedMarkdown(region())?.text).toBe('Source');
  document.getSelection()!.removeAllRanges();
  await focus(docs);
  expect(tip().textContent).toBe('Website · docs.example.org');
  docs.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
  expectClosed();
  expect(clicked).not.toHaveBeenCalled();
});

it('drops replaced links, hidden content, scroll changes, stale ownership, and retired views', async () => {
  render();
  const [docs, source] = links();
  await focus(docs);
  docs.setAttribute('href', '#other');
  await Promise.resolve();
  expectClosed();
  await focus(source);
  expect(tip().hidden).toBe(false);
  region().style.opacity = '0';
  await Promise.resolve();
  expectClosed();
  point(source);
  expectClosed();
  region().style.removeProperty('opacity');
  point(source);
  const viewport = region().parentElement!;
  viewport.scrollTop = 20;
  viewport.dispatchEvent(new Event('scroll'));
  expectClosed();
  point(source);
  ready = false;
  render();
  expectClosed();
  ready = true;
  render({ ...original, mtime_ms: 2 }, '/project', 'Checking file');
  expect(links().every(link => link.tabIndex < 0)).toBe(true);
  point(links()[0]);
  expectClosed();
  render(original, '');
  region().focus();
  point(links()[1]);
  expect(tip().textContent).toBe('Workspace link');
  const old = links()[1];
  const saved = tip();
  act(() => root.render(null));
  expect(saved.textContent).toBe('');
  point(old);
  expect(saved.hidden).toBe(true);
});

it('keeps the new link description through the keydown that wrapped focus back into the preview', async () => {
  render();
  region().focus();
  const last = links().at(-1)!;
  window.addEventListener('keydown', event => {
    event.preventDefault();
    last.focus();
  }, { capture: true, once: true });
  region().dispatchEvent(new KeyboardEvent('keydown', {
    key: 'Tab', shiftKey: true, bubbles: true, cancelable: true,
  }));
  await new Promise(resolve => requestAnimationFrame(resolve));
  expect(document.activeElement).toBe(last);
  expect(last.getAttribute('aria-describedby')).toBe(tip().id);
  expect(tip().textContent).toBe('Section · #intro');
});
