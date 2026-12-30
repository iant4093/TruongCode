// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { FileViewer } from '../components/FileViewer';
import { getContextMenuRequest, hideContextMenu, openGenericContextMenu } from '../components/ContextMenu';
import type { WorkspaceFileContent } from '../contract';
import { MAX_FILE_CONTEXT_CHARS, MAX_QUOTE_DETAIL_CHARS, type QuoteDraft } from '../lib/messageQuotes';
import { markdownQuoteDraft, renderedCopy, selectedMarkdown } from '../lib/markdownQuote';
import { effectiveKeymap, resolveKeymapAction } from '../lib/keymap';

const clipboard = vi.hoisted(() => vi.fn(async (_text: string) => true));
vi.mock('../lib/clipboard', async (actual) => ({
  ...await actual<typeof import('../lib/clipboard')>(), copyToClipboard: clipboard,
}));
vi.mock('../contract', async (actual) => ({
  ...await actual<typeof import('../contract')>(), workspaceFileStat: async () => ({ exists: true, size: 60, mtime_ms: 1 }),
}));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const file: WorkspaceFileContent = {
  path: 'guide/readme.md', name: 'readme.md', extension: 'md', dir: 'guide', language: 'Markdown', size: 60,
  binary: false, truncated: false, mtime_ms: 1,
  content: 'Before **bold _words_** and [visible](https://hidden.example "private title") after.\n\n## Next\n\nLast paragraph.',
};
const onAdd = vi.fn<(draft: QuoteDraft) => void>();
const context = {
  onAdd, shortcut: 'F2', ariaShortcut: 'F2',
  matches: (event: KeyboardEvent) => resolveKeymapAction(event,
    effectiveKeymap({ addFileSelection: ['F2'] }, false), false) === 'addFileSelection',
};
let container: HTMLDivElement;
let root: Root;
let refresh: () => Promise<WorkspaceFileContent | null>;
beforeEach(() => {
  onAdd.mockClear();
  clipboard.mockClear();
  refresh = async () => null;
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});
afterEach(() => {
  act(() => root.unmount());
  hideContextMenu();
  document.getSelection()?.removeAllRanges();
  container.remove();
});

const render = (source = file, passive = false, suspended = false) => act(() => {
  root.render(createElement(FileViewer, {
    path: source.path, file: source, suspended, fileContext: passive ? undefined : context,
    loading: false, error: null, editors: [], revealLabel: 'Reveal', onClose: vi.fn(),
    onRetry: vi.fn(), onOpenFile: vi.fn(), onOpenInEditor: vi.fn(), onReveal: vi.fn(),
    onRefresh: () => refresh(),
  }));
});
const preview = () => container.querySelector<HTMLElement>('[data-markdown-preview]')!;
const quote = () => container.querySelector<HTMLButtonElement>('[data-markdown-quote] button')!;
const paragraph = () => preview().querySelector('p')!;
const menuItem = () => getContextMenuRequest()?.sections.flatMap((section) => section.items)
  .find((item) => item.id === 'markdown-quote');
function select(start: Node, from = 0, end = start, to = end.nodeValue?.length ?? end.childNodes.length) {
  const range = document.createRange();
  range.setStart(start, from);
  range.setEnd(end, to);
  act(() => {
    const selection = document.getSelection()!;
    selection.removeAllRanges();
    selection.addRange(range);
    document.dispatchEvent(new Event('selectionchange'));
  });
}
function shortcut(extra: KeyboardEventInit = {}) {
  const event = new KeyboardEvent('keydown', { key: 'F2', code: 'F2', bubbles: true, cancelable: true, ...extra });
  act(() => { window.dispatchEvent(event); });
  return event;
}
function menu() {
  act(() => { paragraph().dispatchEvent(new MouseEvent('contextmenu', {
    clientX: 50, clientY: 60, bubbles: true, cancelable: true,
  })); });
}

it('quotes only the exact visible nested passage with source, no link, title, image or clipboard effects', () => {
  render();
  expect(quote().disabled).toBe(true);
  select(paragraph().querySelector('strong')!.firstChild!, 1, paragraph().querySelector('a')!.firstChild!, 5);
  expect(quote().disabled).toBe(false);
  expect(quote().getAttribute('aria-keyshortcuts')).toBe('F2');
  act(() => quote().click());
  expect(onAdd).toHaveBeenCalledExactlyOnceWith({
    role: 'file', text: 'old words and visib', detail: 'guide/readme.md · Preview', turnId: '', messageId: null,
  });
  expect(clipboard).not.toHaveBeenCalled();
});

it('reads visible blocks, breaks and cells but omits controls, generated headers, hidden nodes and diagrams', () => {
  container.innerHTML = '<div><p>first<br>second <span hidden>hidden</span><b>word</b></p>' +
    '<span style="display:none">style</span><span style="visibility:hidden">unseen</span>' +
    '<button>Copy</button><span aria-hidden="true">meta</span><div class="md-code-head">Rust</div>' +
    '<div class="md-mermaid">raw diagram</div><img alt="secret">' +
    '<table><tbody><tr><td>one</td><td>two</td></tr></tbody></table></div>';
  const prose = container.firstElementChild as HTMLElement;
  select(prose);
  expect(selectedMarkdown(prose)?.text).toBe('first\nsecond word\none\ttwo');
  select(prose.querySelector('button')!.firstChild!);
  expect(selectedMarkdown(prose)).toBeNull();
  select(prose.querySelector('[hidden]')!.firstChild!);
  expect(selectedMarkdown(prose)).toBeNull();
  select(prose.querySelector('[style]')!.firstChild!);
  expect(selectedMarkdown(prose)).toBeNull();
});

it('keeps keyboard capture local to one preview and ignores composition, repeats and cross-boundary selections', () => {
  render();
  select(paragraph(), 0, container.querySelector('.file-viewer-notice, [data-markdown-quote]')!, 0);
  expect(quote().disabled).toBe(true);
  shortcut();
  select(paragraph());
  shortcut({ repeat: true });
  shortcut({ isComposing: true });
  expect(onAdd).not.toHaveBeenCalled();
  expect(shortcut().defaultPrevented).toBe(true);
  expect(onAdd.mock.calls[0]?.[0].text).toBe('Before bold words and visible after.');
  expect(clipboard).not.toHaveBeenCalled();
  render(file, true);
  expect(quote()).toBeNull();
  select(paragraph());
  expect(shortcut().defaultPrevented).toBe(false);
  expect(onAdd).toHaveBeenCalledTimes(1);
});

it('bounds Unicode passages and keeps the filename visible for long source paths', () => {
  container.innerHTML = '<p></p>';
  const prose = container.firstElementChild as HTMLParagraphElement;
  prose.textContent = '😀'.repeat(MAX_FILE_CONTEXT_CHARS);
  select(prose);
  const allowed = selectedMarkdown(prose)!;
  expect(allowed.problem).toBeUndefined();
  expect(Array.from(allowed.text)).toHaveLength(MAX_FILE_CONTEXT_CHARS);
  const draft = markdownQuoteDraft('folder/'.repeat(40) + 'α.md', allowed);
  expect(Array.from(draft.detail!)).toHaveLength(MAX_QUOTE_DETAIL_CHARS);
  expect(draft.detail?.endsWith('α.md · Preview')).toBe(true);
  prose.append('x');
  select(prose);
  expect(selectedMarkdown(prose)).toMatchObject({ text: '', problem: 'Select up to 12,000 characters.' });
});

it('adds Quote to the ordinary copy menu, revalidates its range and cleans up on reload or suspension', async () => {
  render();
  select(paragraph());
  menu();
  expect(getContextMenuRequest()?.sections.flatMap((section) => section.items.map((item) => item.label)))
    .toEqual(['Quote selection', 'Copy', 'Select all']);
  const first = menuItem()!;
  expect(first.shortcut).toBe('F2');
  select(preview().querySelector('h2')!);
  await act(async () => first.onSelect());
  expect(onAdd).not.toHaveBeenCalled();
  hideContextMenu();
  select(paragraph());
  menu();
  const stale = menuItem()!;
  render({ ...file });
  expect(getContextMenuRequest()).toBeNull();
  expect(quote().disabled).toBe(true);
  select(paragraph());
  await act(async () => stale.onSelect());
  expect(onAdd).not.toHaveBeenCalled();
  menu();
  const suspended = menuItem()!;
  render(file, false, true);
  expect(getContextMenuRequest()).toBeNull();
  await act(async () => suspended.onSelect());
  expect(onAdd).not.toHaveBeenCalled();
  expect(clipboard).not.toHaveBeenCalled();
});

it('copies visible code literally and omits folded details, controls and link destinations', () => {
  const article = container.appendChild(document.createElement('div'));
  article.innerHTML = '<p><a href="https://hidden.example">Read</a> this</p>' +
    '<span class="md-code-head">Copy</span><button>Reveal</button><span aria-hidden="true">ignore</span>' +
    '<details><summary>More</summary>hidden<span>folded</span></details><span style="opacity:0">secret</span>' +
    '<pre><code>   leading  \n\n  end\t\n</code></pre>';
  select(article);
  expect(renderedCopy(article)).toBe('Read this\nMore\n   leading  \n\n  end\t\n');
  select(article.querySelector('details span')!.firstChild!);
  expect(renderedCopy(article)).toBeUndefined();
  article.querySelector('details')!.open = true;
  expect(renderedCopy(article)).toBe('folded');
});

it('keeps the quote limit separate from the complete 512 KiB rendered copy limit', () => {
  const article = container.appendChild(document.createElement('div'));
  const text = '🦊'.repeat(128 * 1024);
  article.textContent = text;
  select(article);
  expect(selectedMarkdown(article)?.problem).toBe('Select up to 12,000 characters.');
  expect(renderedCopy(article)).toBe(text);
  article.append('x');
  select(article);
  expect(renderedCopy(article)).toBeUndefined();
});

it('scopes a passive preview menu to rendered text, without enabling Quote or touching a separate selection', async () => {
  render(file, true);
  const foreign = container.appendChild(document.createElement('p'));
  foreign.textContent = 'Other pane';
  select(foreign);
  menu();
  const request = getContextMenuRequest()!;
  const items = request.sections.flatMap(section => section.items);
  expect(items.map(item => item.id)).toEqual(['generic-copy', 'generic-select-all']);
  expect(items[0].enabled).toBe(false);
  hideContextMenu();
  expect(request.textActions?.nativeCopy()).toBeUndefined();
  expect(document.getSelection()?.toString()).toBe('Other pane');
  await act(async () => items[1].onSelect());
  expect(document.activeElement).toBe(preview());
  expect(renderedCopy(preview())).toBe('Before bold words and visible after.\nNext\nLast paragraph.');
  menu();
  const selected = getContextMenuRequest()!;
  hideContextMenu();
  expect(selected.textActions!.nativeCopy()).toBe('Before bold words and visible after.\nNext\nLast paragraph.');
  expect(clipboard).not.toHaveBeenCalled();
  expect(onAdd).not.toHaveBeenCalled();
});

it('does not transfer copy or select-all intent to a new range or to a byte-identical reread', async () => {
  render();
  select(paragraph());
  menu();
  const request = getContextMenuRequest()!;
  const copy = request.sections.flatMap(s => s.items).find(item => item.id === 'generic-copy')!;
  hideContextMenu();
  select(preview().querySelector('h2')!);
  await act(async () => copy.onSelect());
  expect(request.textActions!.nativeCopy()).toBeUndefined();
  menu();
  const opened = getContextMenuRequest()!;
  render({ ...file });
  expect(getContextMenuRequest()).toBeNull();
  expect(document.getSelection()?.isCollapsed).toBe(true);
  select(preview().querySelector('h2')!);
  for (const item of opened.sections.flatMap(s => s.items)) await act(async () => item.onSelect());
  expect(opened.textActions!.nativeCopy()).toBeUndefined();
  expect(document.getSelection()?.toString()).toBe('Next');
  expect(clipboard).not.toHaveBeenCalled();
  expect(onAdd).not.toHaveBeenCalled();
});

it('supports the keyboard context trigger and discards a quote menu after changing to raw source', async () => {
  render();
  select(paragraph());
  const trigger = new KeyboardEvent('keydown', { key: 'F10', shiftKey: true, bubbles: true, cancelable: true });
  act(() => { preview().dispatchEvent(trigger); });
  expect(trigger.defaultPrevented).toBe(true);
  const old = menuItem()!;
  expect(old.label).toBe('Quote selection');
  act(() => container.querySelector<HTMLButtonElement>('[data-file-view-mode="source"]')!.click());
  expect(getContextMenuRequest()).toBeNull();
  await act(async () => old.onSelect());
  expect(onAdd).not.toHaveBeenCalled();
  expect(clipboard).not.toHaveBeenCalled();
});

it('keeps explicit copy independent and never closes a newer unrelated menu', async () => {
  render();
  select(paragraph());
  menu();
  const request = getContextMenuRequest()!;
  const item = menuItem()!;
  hideContextMenu();
  await act(async () => item.onSelect());
  expect(onAdd).toHaveBeenCalledOnce();
  expect(clipboard).not.toHaveBeenCalled();
  const copy = request.sections.flatMap((section) => section.items).find((row) => row.label === 'Copy')!;
  await act(async () => copy.onSelect());
  expect(clipboard).toHaveBeenCalledExactlyOnceWith('Before bold words and visible after.',
    expect.any(Function), preview(), { exact: true });
  menu();
  const mine = menuItem()!;
  const next = openGenericContextMenu({ x: 2, y: 3 }, document.body);
  render({ ...file, path: 'another.md' });
  expect(getContextMenuRequest()?.id).toBe(next);
  await act(async () => mine.onSelect());
  expect(onAdd).toHaveBeenCalledOnce();
});

it('blocks truncated files and an in-flight manual refresh, including a prior menu callback', async () => {
  render({ ...file, truncated: true });
  select(paragraph());
  expect(quote().disabled).toBe(true);
  shortcut();
  render();
  select(paragraph());
  menu();
  const stale = menuItem()!;
  hideContextMenu();
  let complete!: (value: WorkspaceFileContent) => void;
  refresh = () => new Promise((resolve) => { complete = resolve; });
  act(() => container.querySelector<HTMLButtonElement>('[aria-label="Refresh file"]')!.click());
  expect(quote().disabled).toBe(true);
  await act(async () => stale.onSelect());
  await act(async () => complete({ ...file }));
  expect(quote().disabled).toBe(true);
  expect(onAdd).not.toHaveBeenCalled();
});

it('retains the exact backwards preview selection through WebKit menu focus and rechecks it after dismissal', async () => {
  render();
  const selection = document.getSelection()!;
  const from = paragraph().querySelector('strong')!.firstChild!;
  const to = paragraph().querySelector('a')!.firstChild!;
  selection.setBaseAndExtent(to, 5, from, 1);
  menu();
  const request = getContextMenuRequest()!;
  const action = menuItem()!;
  expect(request.anchor).toBe(preview());
  for (let i = 0; i < 2; i++) {
    const item = document.createElement('button');
    container.append(item);
    item.addEventListener('focus', () => selection.removeAllRanges());
    act(() => request.focusItem!(item, { preventScroll: true }));
    expect(document.activeElement).toBe(item);
    expect(selection.anchorNode).toBe(to);
    expect(selection.anchorOffset).toBe(5);
    expect(selection.focusNode).toBe(from);
    expect(selection.focusOffset).toBe(1);
  }
  hideContextMenu();
  await act(async () => action.onSelect());
  expect(onAdd).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ text: 'old words and visib' }));
});

it.each(['before', 'outside', 'new range', 'changed text', 'replaced', 'hidden', 'closed', 'new menu', 'after'])(
  'never revives a preview selection after a change during menu focus (%s)', async (reason) => {
    render();
    select(paragraph());
    menu();
    const request = getContextMenuRequest()!;
    const action = menuItem()!;
    const item = document.createElement('button');
    item.textContent = 'Outside the preview';
    container.append(item);
    const selection = document.getSelection()!;
    if (reason === 'before') selection.removeAllRanges();
    if (reason === 'outside') selection.selectAllChildren(item);
    item.addEventListener('focus', () => {
      selection.removeAllRanges();
      if (reason === 'new range') selection.selectAllChildren(preview().querySelector('h2')!);
      if (reason === 'changed text') paragraph().firstChild!.nodeValue = 'Revised';
      if (reason === 'replaced') paragraph().replaceWith(paragraph().cloneNode(true));
      if (reason === 'hidden') preview().hidden = true;
      if (reason === 'closed') hideContextMenu();
      if (reason === 'new menu') openGenericContextMenu({ x: 5, y: 7 }, document.body);
    });
    act(() => request.focusItem!(item));
    if (reason === 'after') selection.removeAllRanges();
    expect(selection.toString()).toBe(reason === 'new range' ? 'Next' : '');
    hideContextMenu();
    await act(async () => action.onSelect());
    expect(onAdd).not.toHaveBeenCalled();
  },
);
