// @vitest-environment jsdom
import { act, createElement, StrictMode } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { MarkdownFilePreview } from '../components/MarkdownFilePreview';
import type { WorkspaceFileContent } from '../contract';
import { renderMarkdown } from '../lib/markdown';
import { indexMarkdown } from '../lib/markdownFind';
import { selectedMarkdown } from '../lib/markdownQuote';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));

const source = [
  '# Guide', '', 'Before ![Guide image](../art/preview%20asset.png "spoof") after.',
  '', '[**![Nested](other.png "spoof")**](chapter.md)', '',
  '![remote](https://bad.invalid/private.png) ![data](data:image/png;base64,AAAA) ![svg](icon.svg)',
  '', '![blob](blob:private) ![absolute](/etc/image.jpeg) ![outside](../../x.png)',
  '', '<img src="a.png" onerror=attack()> <span data-md-picture="1"></span>',
  '', '~~~txt', '![code](demo.png)', '~~~', '', '![reference][photo]', '', '[photo]: local.webp',
].join('\n');
const file: WorkspaceFileContent = {
  path: 'docs/guide.md', dir: 'docs', name: 'guide.md', language: 'Markdown', extension: 'md',
  content: source, truncated: false, binary: false, size: source.length, mtime_ms: 1,
};
let container: HTMLDivElement;
let root: Root;
const load = () => container.querySelectorAll<HTMLButtonElement>('.md-picture-action');
const open = vi.fn();
function render(changes: Partial<Parameters<typeof MarkdownFilePreview>[0]> = {}) {
  act(() => root.render(createElement(StrictMode, {}, createElement(MarkdownFilePreview, {
    file, text: file.content, workspace: '/work', revision: '1', mermaid: true,
    ready: () => true, onClick: vi.fn(), onOpenImage: open, ...changes,
  }))));
}
beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
});
afterEach(() => {
  act(() => root.unmount());
  document.getSelection()?.removeAllRanges();
  container.remove();
  vi.unstubAllGlobals();
  expect(open).not.toHaveBeenCalled();
  expect(invoke).not.toHaveBeenCalled();
});

it('creates inert document-only slots without remote or bundled requests, hidden file reads or nested actions', () => {
  render();
  expect(load()).toHaveLength(2);
  const [first, second] = load();
  expect(first.getAttribute('aria-label')).toBe('Load image · art/preview asset.png');
  expect(first.getAttribute('aria-description')).toBe('Guide image');
  expect(second.getAttribute('aria-label')).toBe('Load image · docs/local.webp');
  expect(first.title).toBe('art/preview asset.png');
  expect(container.querySelector('img[src], [onerror], script, [title="spoof"], a button')).toBeNull();
  expect(container.querySelector('a img')?.getAttribute('alt')).toBe('Nested');
  expect(container.querySelector('a')?.getAttribute('href')).toBe('chapter.md');
  expect(container.querySelector('code')?.textContent).toContain('![code](demo.png)');
  expect(container.innerHTML).not.toContain('bad.invalid');
  first.focus();
  expect(document.activeElement).toBe(first);
  expect(first.tabIndex).toBe(0);
  for (const props of [{ repeat: true }, { ctrlKey: true }, { isComposing: true }]) {
    const event = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true, ...props });
    first.dispatchEvent(event);
    expect(event.defaultPrevented).toBe(true);
  }
  first.click();
  first.dispatchEvent(new MouseEvent('auxclick', { bubbles: true, button: 1 }));
  expect(container.querySelector('[aria-busy=true]')).toBeNull();
});

it('keeps labels, paths and controls out of Find and quote text across a revision change', () => {
  render();
  const body = container.querySelector<HTMLElement>('.md-body')!;
  const paragraph = body.querySelector('p')!;
  const index = indexMarkdown(body);
  expect(index.lines.join(' ')).not.toMatch(/Load image|art\/preview|docs\/local|Guide image/);
  document.getSelection()!.selectAllChildren(paragraph);
  expect(selectedMarkdown(body)?.text.replace(/\s+/g, ' ')).toBe('Before after.');
  const old = load()[0];
  render({ revision: '2', blocked: 'Checking file' });
  expect(old.isConnected).toBe(false);
  expect(load()).toHaveLength(0);
  old.click();
  for (const patch of [
    { file: { ...file, truncated: true } }, { workspace: undefined }, { onOpenImage: undefined },
    { file: { ...file, path: '.git/guide.md' } },
  ]) {
    render(patch);
    expect(load()).toHaveLength(0);
    expect(container.querySelector('img[src]')).toBeNull();
  }
});

it('does not introduce a workspace capability for assistant Markdown or raw HTML', () => {
  const add = vi.fn(() => 0);
  const html = renderMarkdown('![alt](a.png) ![bad](javascript:alert(1))', { workspace: '/work', previewImage: add });
  expect(add).not.toHaveBeenCalled();
  expect(html).not.toMatch(/data-md-picture|javascript:/);
  expect(html).toContain('alt="alt"');
  const preview = renderMarkdown('![unknown](image.png) [![nested](a.jpg)](docs.md)', { previewLinks: true });
  expect(preview).toContain('alt="unknown"');
  expect(preview).not.toContain('src=');
});
