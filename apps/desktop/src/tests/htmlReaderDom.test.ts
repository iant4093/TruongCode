// @vitest-environment jsdom
import { act, createElement, type ComponentProps } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { FileViewer } from '../components/FileViewer';
import { getContextMenuRequest, hideContextMenu } from '../components/ContextMenu';
import type { FileTabControls } from '../components/FileTabsBar';
import type { WorkspaceFileContent } from '../contract';
import { completeFileText } from '../lib/filePathCopy';
import { renderedCopy } from '../lib/markdownQuote';
import type { FilePosition } from '../lib/fileTabs';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));

const source = '<!doctype html>\r\n<html><head><title>ignore</title></head><body>' +
  '<h1>Review</h1><p>Build <em>tools</em> &amp; run</p><section hidden>ignore</section>' +
  '<p><a href="https://invalid.test/ignore">Build tools</a></p>' +
  '<table><tr><th>Job</th><td>Build tools</td></tr></table></body></html>';
const file: WorkspaceFileContent = {
  content: source, name: 'report.html', path: 'docs/report.html', dir: 'docs',
  size: source.length, extension: 'html', language: 'HTML', binary: false, truncated: false, mtime_ms: 1,
};
const tabs: FileTabControls = {
  tabs: { workspace: '/work', root: 'chat', active: file.path, paths: [file.path], closed: [] },
  overrides: {}, isMac: false, onNew: vi.fn(), onAction: vi.fn(),
};
let container: HTMLDivElement;
let root: Root;
const external = vi.fn();
const close = vi.fn();
const get = (selector: string) => container.querySelector<HTMLElement>(selector)!;
const mode = (name: string) => get('[data-file-view-mode="' + name + '"]');
const input = () => get('.file-find-bar input') as HTMLInputElement;
const status = () => get('.file-find-bar [role=status]').textContent;
const article = () => get('[data-html-reader]');
const choose = (name: string) => act(() => mode(name).click());
const position: FilePosition = { mode: 'reader', top: 45, left: 0 };

beforeEach(() => {
  vi.clearAllMocks();
  vi.spyOn(document, 'hasFocus').mockReturnValue(false);
  invoke.mockImplementation(async (method: string) => {
    if (method === 'workspace_file_stat') return { exists: true, size: file.size, mtime_ms: 1 };
    throw new Error('Unexpected IPC');
  });
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});
afterEach(() => {
  act(() => root.unmount());
  document.getSelection()?.removeAllRanges();
  container.remove();
  vi.restoreAllMocks();
});

function render(changes: Partial<ComponentProps<typeof FileViewer>> = {}) {
  act(() => root.render(createElement(FileViewer, {
    path: file.path, file, loading: false, error: null, tabs, expectedWorkspace: '/work',
    editors: [], revealLabel: 'Reveal', onClose: close, onRetry: vi.fn(), onRefresh: async () => null,
    onOpenFile: external, onOpenInEditor: external, onReveal: external, ...changes,
  })));
}
function key(key: string, init: KeyboardEventInit = {}) {
  const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init });
  act(() => { (document.activeElement ?? window).dispatchEvent(event); });
  return event.defaultPrevented;
}
const find = () => key('f', { code: 'KeyF', ctrlKey: true });
function type(value: string) {
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input(), value);
    input().dispatchEvent(new Event('input', { bubbles: true }));
  });
}

function readerMenu() {
  act(() => { article().querySelector('p')!.dispatchEvent(new MouseEvent('contextmenu', {
    bubbles: true, cancelable: true, clientX: 2, clientY: 4,
  })); });
  return getContextMenuRequest()!;
}

it('selects only displayed Reader text and leaves Find and the sandboxed preview independent', async () => {
  render({ position });
  const first = readerMenu();
  expect(first.anchor).toBe(article());
  const items = first.sections.flatMap(s => s.items);
  expect(items.map(item => item.id)).toEqual(['generic-copy', 'generic-select-all']);
  expect(items[0].enabled).toBe(false);
  hideContextMenu();
  await act(async () => items[1].onSelect());
  const visible = 'Review\nBuild tools & run\nBuild tools\nJob\tBuild tools';
  expect(renderedCopy(article())).toBe(visible);
  const second = readerMenu();
  hideContextMenu();
  expect(second.textActions!.nativeCopy()).toBe(visible);
  expect(find()).toBe(true);
  type('Build');
  expect(document.activeElement).toBe(input());
  expect(key('a', { ctrlKey: true })).toBe(false);
  expect(document.activeElement).toBe(input());
  choose('preview');
  expect(get('[data-html-preview]').getAttribute('sandbox')).toBe('');
  expect(external).not.toHaveBeenCalled();
});

it('retires the original Reader menu and selection even on byte-identical owner changes', async () => {
  render({ position });
  document.getSelection()!.selectAllChildren(article().querySelector('p')!);
  const previous = readerMenu();
  expect(previous.sections.flatMap(s => s.items)[0].enabled).toBe(true);
  render({ position, tabs: { ...tabs, tabs: { ...tabs.tabs, root: 'replacement' } } });
  expect(document.getSelection()?.isCollapsed).toBe(true);
  expect(getContextMenuRequest()).toBeNull();
  document.getSelection()!.selectAllChildren(article().querySelector('p')!);
  expect(previous.textActions!.nativeCopy()).toBeUndefined();
  for (const item of previous.sections.flatMap(s => s.items)) await act(async () => item.onSelect());
  expect(document.getSelection()?.toString()).toBe('Build tools & run');
  expect(external).not.toHaveBeenCalled();
});

it('keeps the opaque HTML Preview intact and switches explicitly between decoded Find and original Source', () => {
  render();
  expect(mode('preview').getAttribute('aria-pressed')).toBe('true');
  expect(get('[data-html-preview]').getAttribute('sandbox')).toBe('');
  expect(get('[data-html-preview]').getAttribute('srcdoc')).toBe(source);
  expect(article()).toBeNull();
  expect(get('.file-find-toggle')).toBeNull();
  choose('reader');
  expect(get('[data-html-preview]')).toBeNull();
  expect(mode('reader').getAttribute('aria-pressed')).toBe('true');
  expect(mode('preview').getAttribute('aria-pressed')).toBe('false');
  expect(get('.html-reader-notice').textContent).toContain('hidden by CSS');
  expect(article().querySelector('h1')?.textContent).toBe('Review');
  expect(article().querySelector('td')?.textContent).toBe('Build tools');
  expect(completeFileText(file, 'html')).toBe(source);
  expect(find()).toBe(true);
  type('tools & run');
  expect(status()).toBe('1 of 1');
  for (const query of ['&amp;', '<em>', 'ignore', 'https:', 'JobBuild', 'hidden by CSS']) {
    type(query);
    expect(status(), query).toBe('No matches');
  }
  choose('source');
  expect(article()).toBeNull();
  expect(input()).toBeNull();
  expect(find()).toBe(true);
  type('&amp;');
  expect(status()).toBe('1 of 1');
  choose('preview');
  expect(input()).toBeNull();
  expect(get('[data-html-preview]').getAttribute('sandbox')).toBe('');
  expect(get('[data-html-preview]').getAttribute('referrerpolicy')).toBe('no-referrer');
  expect(external).not.toHaveBeenCalled();
});

it('navigates in both directions without replacing selected text and restores keyboard focus on Escape', () => {
  render({ position });
  const anchor = article();
  const p = get('[data-html-reader] p');
  anchor.focus();
  document.getSelection()!.setBaseAndExtent(p.firstChild!, 11, p.firstChild!, 0);
  expect(find()).toBe(true);
  expect(document.activeElement).toBe(input());
  type('build tools');
  expect(status()).toBe('1 of 3');
  key('Enter', { shiftKey: true });
  expect(status()).toBe('3 of 3');
  key('Enter');
  expect(status()).toBe('1 of 3');
  expect(get('[data-html-reader] p')).toBe(p);
  expect(p.querySelector('mark')).toBeNull();
  expect(key('Escape')).toBe(true);
  expect(document.activeElement).toBe(anchor);
  expect(document.getSelection()!.toString()).toBe('Build tools');
  expect(close).not.toHaveBeenCalled();
});

it('only renders trusted element kinds and never adopts source attributes or alternate content', () => {
  const content = '<script>ignored</script><link rel="stylesheet" href="ignored">' +
    '<svg><text>ignored</text></svg><div id="ignored" class="injected" onfocus="ignored">' +
    '<img alt="ignored" src="ignored"><input value="ignored"><iframe src="ignored"></iframe>' +
    '<style>@import "ignored"</style><textarea>ignored</textarea><a href="ignored">Read</a> ' +
    '&lt;img src="literal"&gt;</div>';
  render({ position, file: { ...file, content } });
  expect(article().textContent).toBe('Read <img src="literal">');
  expect(article().querySelector('a,style,link,script,svg,iframe,input,img,textarea,[id],[onfocus],.injected')).toBeNull();
  expect(get('iframe')).toBeNull();
  expect(invoke).not.toHaveBeenCalled();
});

it('keeps the input through pointer dismissal and never restores a stale Reader selection', async () => {
  const currentFile = vi.fn(() => true);
  render({ position, currentFile });
  for (const action of ['close', 'replace', 'stale', 'interaction']) {
    currentFile.mockReturnValue(true);
    article().focus();
    const text = get('[data-html-reader] p').firstChild!;
    const selection = document.getSelection()!;
    selection.setBaseAndExtent(text, 11, text, 0);
    find();
    type('build');
    selection.removeAllRanges();
    const button = get('.file-find-bar .find-close');
    const event = new MouseEvent('mousedown', { button: 0, bubbles: true, cancelable: true });
    button.dispatchEvent(event);
    expect(event.defaultPrevented).toBe(true);
    if (action === 'replace') {
      await act(async () => {
        text.nodeValue = 'Altered log';
        await Promise.resolve();
      });
    } else if (action === 'stale') currentFile.mockReturnValue(false);
    else if (action === 'interaction') article().dispatchEvent(new Event('pointerdown'));
    act(() => button.click());
    if (action === 'close') {
      expect(selection.toString()).toBe('Build tools');
      expect([selection.anchorOffset, selection.focusOffset]).toEqual([11, 0]);
    } else expect(selection.isCollapsed).toBe(true);
  }
});

it('keeps extreme tokens searchable in keyboard-accessible scroll panes', () => {
  const text = 'm'.repeat(65_536) + ' tail';
  const content = '<p>' + text + '</p><table><tr><td>' + text + '</td></tr></table>' +
    '<ol><li>First</li><li>Second</li></ol><ul><li>Third</li></ul>';
  render({ position, file: { ...file, content } });
  expect(get('[data-html-reader] pre[tabindex="0"]').textContent).toBe(text);
  expect(get('[data-html-reader] table[tabindex="0"] td.html-reader-wide').textContent).toBe(text);
  expect(article().querySelectorAll('ol li')).toHaveLength(2);
  expect(article().querySelectorAll('ul li')).toHaveLength(1);
  find();
  type('tail');
  expect(status()).toBe('1 of 2');
  key('Enter');
  expect(status()).toBe('2 of 2');
});

it('remembers only mode and scroll in memory and defers to an explicit line jump', () => {
  const onRemember = vi.fn();
  render({ position, onRemember });
  expect(get('iframe')).toBeNull();
  expect(get('.file-preview-scroll').scrollTop).toBe(position.top);
  get('.file-preview-scroll').scrollTop = 59;
  act(() => root.render(null));
  expect(onRemember).toHaveBeenCalledExactlyOnceWith({ mode: 'reader', top: 59, left: 0 });
  render({ position, initialLine: 2 });
  expect(mode('source').getAttribute('aria-pressed')).toBe('true');
  expect(article()).toBeNull();
  expect(get('iframe')).toBeNull();
});

it('retires active Find on refresh, owner, workspace and modal transitions without falling back to a frame', () => {
  for (const change of [
    { file: { ...file } }, { file: { ...file, truncated: true } }, { suspended: true }, { loading: true },
    { error: 'unavailable' }, { tabs: { ...tabs, tabs: { ...tabs.tabs, root: 'another' } } },
    { tabs: { ...tabs, tabs: { ...tabs.tabs, active: 'other.html' } } },
    { tabs: { ...tabs, tabs: { ...tabs.tabs, workspace: '/moved' } } },
  ]) {
    render({ position });
    expect(find()).toBe(true);
    type('Review');
    expect(status()).toBe('1 of 1');
    render({ position, ...change });
    expect(input()).toBeNull();
    expect(get('.file-find-highlights')).toBeNull();
    expect(get('iframe')).toBeNull();
  }
  render({ position, currentFile: () => false });
  find();
  expect(input()).toBeNull();
  render({ position, file: { ...file, truncated: true } });
  expect(get('.file-find-toggle')).toBeNull();
  expect(get('.file-preview-html-reader').textContent).toContain('part of this file');
  render({ file: { ...file, name: 'report.txt', extension: 'txt' } });
  expect(mode('reader')).toBeNull();
});
