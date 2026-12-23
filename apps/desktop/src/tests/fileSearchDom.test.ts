// @vitest-environment jsdom
import { act, createElement, type ComponentProps } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { FileViewer } from '../components/FileViewer';
import type { FileTabControls } from '../components/FileTabsBar';
import type { WorkspaceFileContent } from '../contract';

vi.mock('../contract', async (importOriginal) => ({
  ...await importOriginal<typeof import('../contract')>(),
  workspaceFileStat: async () => ({ mtime_ms: 1, size: 44 }),
}));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const original = Object.getOwnPropertyDescriptor(Range.prototype, 'getBoundingClientRect');
const file: WorkspaceFileContent = {
  path: 'src/notes.txt', name: 'notes.txt', dir: 'src', extension: 'txt', language: null,
  size: 44, mtime_ms: 1, truncated: false, binary: false, content: 'Word one\r\nother\r\nword two Word',
};
const close = vi.fn();
const onAdd = vi.fn();
const context = {
  onAdd, shortcut: 'Ctrl+Shift+L',
  matches: (event: KeyboardEvent) => event.ctrlKey && event.shiftKey && event.key === 'L',
};
const tabs: FileTabControls = {
  tabs: { workspace: '/work', root: 'chat', active: file.path, paths: [file.path], closed: [] },
  overrides: {}, isMac: false, onNew: vi.fn(), onAction: vi.fn(),
};
let container: HTMLDivElement;
let root: Root;
const get = (selector: string) => container.querySelector<HTMLElement>(selector)!;
const trigger = () => get('.file-find-toggle');
const input = () => get('.file-find-bar input') as HTMLInputElement;
const status = () => get('.file-find-bar [role=status]').textContent;
const current = () => get('.file-find-highlights .is-current')?.dataset.fileMatch;

beforeEach(() => {
  vi.clearAllMocks();
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
  Object.defineProperty(Range.prototype, 'getBoundingClientRect', {
    configurable: true,
    value(this: Range) {
      const line = this.startContainer.parentElement?.closest<HTMLElement>('[data-line]');
      return new DOMRect(60 + this.startOffset * 8, (Number(line?.dataset.line) - 1) * 20, this.toString().length * 8, 16);
    },
  });
});
afterEach(() => {
  act(() => root.unmount());
  container.remove();
  if (original) Object.defineProperty(Range.prototype, 'getBoundingClientRect', original);
  else Reflect.deleteProperty(Range.prototype, 'getBoundingClientRect');
});

function render(overrides: Partial<ComponentProps<typeof FileViewer>> = {}) {
  act(() => root.render(createElement(FileViewer, {
    path: file.path, file, tabs, loading: false, error: null,
    editors: [], revealLabel: 'Reveal', onClose: close, onRetry: vi.fn(), onRefresh: async () => null,
    onOpenInEditor: vi.fn(), onReveal: vi.fn(), onOpenFile: vi.fn(), ...overrides,
  })));
}
function key(key: string, init: KeyboardEventInit = {}, target: EventTarget = document.activeElement ?? window) {
  const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init });
  act(() => { target.dispatchEvent(event); });
  return event;
}
const find = () => key('f', { code: 'KeyF', ctrlKey: true });
const click = (selector: string) => act(() => get(selector).click());
function type(text: string) {
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input(), text);
    input().dispatchEvent(new Event('input', { bubbles: true }));
  });
}

it('focuses Find in file, wraps in both directions, resets on close and restores the original focus', () => {
  render();
  const anchor = document.activeElement;
  expect(trigger().getAttribute('aria-keyshortcuts')).toBe('Control+F');
  expect(find().defaultPrevented).toBe(true);
  expect(document.activeElement === input()).toBe(true);
  expect(status()).toBe('Type to search');
  type('word');
  expect(status()).toBe('1 of 3');
  expect(container.querySelectorAll('[data-file-match]')).toHaveLength(3);
  expect(current()).toBe('0');
  key('Enter', { shiftKey: true });
  expect(status()).toBe('3 of 3');
  expect(current()).toBe('2');
  key('Enter');
  expect(status()).toBe('1 of 3');
  key('g', { code: 'KeyG', ctrlKey: true });
  expect(current()).toBe('1');
  key('G', { code: 'KeyG', ctrlKey: true, shiftKey: true });
  expect(current()).toBe('0');
  find();
  expect([input().selectionStart, input().selectionEnd]).toEqual([0, 4]);
  click('.file-find-bar [aria-label="Previous match"]');
  expect(status()).toBe('3 of 3');
  click('.file-find-bar [aria-label="Next match"]');
  expect(status()).toBe('1 of 3');
  expect(key('Escape').defaultPrevented).toBe(true);
  expect(input()).toBeNull();
  expect(get('.file-find-highlights')).toBeNull();
  expect(document.activeElement === anchor).toBe(true);
  expect(close).not.toHaveBeenCalled();
  find();
  expect(input().value).toBe('');
  click('.file-find-bar [aria-label="Close file search"]');
  key('Escape');
  expect(close).toHaveBeenCalledOnce();
});

it('matches source text only and leaves line selection and chat context untouched', () => {
  render({ fileContext: context, initialLine: 2 });
  click('[aria-label="Select line 2"]');
  find();
  type('2');
  expect(status()).toBe('No matches');
  expect((get('[aria-label="Next match"]') as HTMLButtonElement).disabled).toBe(true);
  type('Word');
  key('Enter');
  expect(status()).toBe('2 of 3');
  expect(get('.file-tab[data-selected] [role=tab]').getAttribute('aria-label')).toBe(file.path);
  expect(container.querySelectorAll('.file-viewer-line[data-selected]')).toHaveLength(1);
  expect(get('.file-viewer-line[data-selected]').dataset.line).toBe('2');
  expect(get('.file-context-bar [role=status]').textContent).toBe('Line 2');
  key('L', { code: 'KeyL', shiftKey: true, ctrlKey: true });
  expect(onAdd).not.toHaveBeenCalled();
  key('Escape');
  expect(document.activeElement?.getAttribute('aria-label')).toBe('Select line 2');
  key('L', { code: 'KeyL', shiftKey: true, ctrlKey: true });
  expect(onAdd).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ detail: 'src/notes.txt:2', text: 'other' }));
});

it('keeps the query on refresh, clears stale selection and hits and forgets it on a tab switch', () => {
  render({ fileContext: context });
  click('[aria-label="Select line 2"]');
  click('.file-find-toggle');
  type('word');
  key('Enter');
  expect(status()).toBe('2 of 3');
  render({ fileContext: context, file: { ...file, content: 'word word' } });
  expect(input().value).toBe('word');
  expect(status()).toBe('1 of 2');
  expect(current()).toBe('0');
  expect(get('.file-tab[data-selected] [role=tab]').getAttribute('aria-label')).toBe(file.path);
  expect(get('.file-viewer-line[data-selected]')).toBeNull();
  render({ fileContext: context, file: { ...file, content: 'absent' } });
  expect(status()).toBe('No matches');
  expect(get('.file-find-highlights')).toBeNull();
  const path = 'src/other.txt';
  render({ path, file: { ...file, path } });
  expect(input()).toBeNull();
  find();
  expect(input().value).toBe('');
});

it('respects remapped and unbound Find, native composition, suspended overlays and file-tab keys', () => {
  const remapped = { ...tabs, overrides: { findInSession: ['Mod+Shift+Y'] } };
  render({ tabs: remapped });
  expect(find().defaultPrevented).toBe(false);
  expect(input()).toBeNull();
  key('Y', { code: 'KeyY', ctrlKey: true, shiftKey: true });
  type('word');
  key('Enter', { isComposing: true });
  expect(status()).toBe('1 of 3');
  expect(key('Escape', { isComposing: true }).defaultPrevented).toBe(false);
  render({ tabs: remapped, suspended: true });
  expect(key('Escape').defaultPrevented).toBe(false);
  expect(status()).toBe('1 of 3');
  render({ tabs: remapped });
  key('t', { code: 'KeyT', ctrlKey: true });
  expect(tabs.onNew).toHaveBeenCalledOnce();
  key('Escape');
  render({ tabs: { ...tabs, overrides: { findInSession: [] } } });
  expect(trigger().hasAttribute('aria-keyshortcuts')).toBe(false);
  expect(find().defaultPrevented).toBe(false);
  click('.file-find-toggle');
  expect(input()).toBeTruthy();
  expect(close).not.toHaveBeenCalled();
});

it('limits source search to readable text and does not disrupt Markdown preview', () => {
  for (const options of [{ loading: true }, { error: 'Missing' }, { file: { ...file, binary: true } }]) {
    render(options);
    expect(trigger()).toBeNull();
    expect(find().defaultPrevented).toBe(false);
  }
  const markdown = { ...file, path: 'notes.md', name: 'notes.md', extension: 'md' };
  render({ file: markdown, path: markdown.path });
  expect(trigger()).toBeNull();
  click('[data-file-view-mode="source"]');
  find();
  expect(input()).toBeTruthy();
  click('[data-file-view-mode="preview"]');
  expect(trigger()).toBeNull();
  expect(input()).toBeNull();
  click('[data-file-view-mode="source"]');
  expect(input()).toBeNull();
});

it('navigates beyond the bounded highlight window in a truncated source, even without chat actions', () => {
  render({ file: { ...file, truncated: true, content: 'A'.repeat(4000) }, tabs: { ...tabs, isMac: true } });
  expect(trigger().getAttribute('aria-keyshortcuts')).toBe('Meta+F');
  key('f', { code: 'KeyF', metaKey: true });
  type('a');
  expect(status()).toBe('1 of 4000');
  key('G', { code: 'KeyG', metaKey: true, shiftKey: true });
  expect(status()).toBe('4000 of 4000');
  expect(current()).toBe('3999');
  expect(container.querySelectorAll('[data-file-match]').length).toBeLessThan(1000);
  expect(get('.file-context-bar')).toBeNull();
});

const notes = {
  ...file, path: 'src/notes.md', name: 'notes.md', extension: 'md',
  content: '# Guide\n\nRésumé **across** [formats](#guide)\n\nResume across *formats*.\n\n' +
    '~~~text\nvisible code\n~~~\n\n| Field | Value |\n|---|---|\n| One | Two |',
};
const previewTabs = { ...tabs, tabs: { ...tabs.tabs, active: notes.path, paths: [notes.path] } };

function renderMarkdown(overrides: Partial<ComponentProps<typeof FileViewer>> = {}) {
  Object.defineProperty(Range.prototype, 'getBoundingClientRect', {
    configurable: true,
    value(this: Range) { return new DOMRect(10 + this.startOffset * 8, 12, this.toString().length * 8, 16); },
  });
  render({ path: notes.path, tabs: previewTabs, file: notes, fileContext: context, onWrapLinesChange: vi.fn(), ...overrides });
}

it('finds through inline emphasis, links and folded accents while skipping controls, syntax and block boundaries', () => {
  renderMarkdown();
  const start = document.activeElement;
  expect(trigger().getAttribute('aria-keyshortcuts')).toBe('Control+F');
  expect(get('.file-wrap-toggle')).toBeNull();
  expect(find().defaultPrevented).toBe(true);
  expect(document.activeElement).toBe(input());
  type('resume across formats');
  expect(status()).toBe('1 of 2');
  expect(current()).toBe('0');
  key('Enter', { isComposing: true });
  expect(current()).toBe('0');
  key('Enter');
  expect(current()).toBe('1');
  click('[aria-label="Next match"]');
  expect(current()).toBe('0');
  key('G', { code: 'KeyG', ctrlKey: true, shiftKey: true });
  expect(current()).toBe('1');
  type('résumé');
  expect(status()).toBe('1 of 1');
  for (const label of ['**across**', '#guide', 'Copy', 'OneTwo', 'One Two', 'formatsResume']) {
    type(label);
    expect(status(), label).toBe('No matches');
  }
  for (const label of ['visible code', 'Field', 'Two']) {
    type(label);
    expect(status(), label).toBe('1 of 1');
  }
  expect(key('Escape').defaultPrevented).toBe(true);
  expect(input()).toBeNull();
  expect(document.activeElement).toBe(start);
  expect(close).not.toHaveBeenCalled();
});

it('keeps preview Find across sibling tab edits but clears it when a different owner takes over', () => {
  const first = previewTabs.tabs;
  const show = (paths: string[], root = first.root) =>
    renderMarkdown({ tabs: { ...previewTabs, tabs: { ...first, paths, root } } });
  show([notes.path, 'src/app.rs']);
  find();
  type('across');
  key('Enter');
  expect(status()).toBe('2 of 2');
  const focused = input();
  for (const paths of [['src/app.rs', notes.path], [notes.path]]) {
    show(paths);
    expect(document.activeElement).toBe(focused);
    expect(input().value).toBe('across');
    expect(status()).toBe('2 of 2');
  }
  show([notes.path], 'another');
  expect(input()).toBeNull();
  find();
  expect(input().value).toBe('');
});

it('keeps Markdown nodes, links, user selection and quote text intact during preview search', () => {
  renderMarkdown();
  const target = get('[data-markdown-preview] strong');
  const anchor = get('[data-markdown-preview] a');
  const range = document.createRange();
  range.selectNodeContents(target);
  const selection = document.getSelection()!;
  act(() => {
    selection.removeAllRanges();
    selection.addRange(range);
    document.dispatchEvent(new Event('selectionchange'));
  });
  find();
  type('across');
  expect(status()).toBe('1 of 2');
  expect(get('[data-markdown-preview] strong')).toBe(target);
  expect(get('[data-markdown-preview] a')).toBe(anchor);
  expect(get('[data-markdown-preview] .md-body .find-match')).toBeNull();
  expect(selection.toString()).toBe('across');
  click('[data-markdown-quote] button');
  expect(onAdd).toHaveBeenCalledTimes(1);
  expect(JSON.stringify(onAdd.mock.calls)).toContain('across');
  click('[data-markdown-preview] a');
  expect(document.activeElement).toBe(get('[data-markdown-preview] h1'));
  expect(status()).toBe('1 of 2');
});

it('drops rendered queries and overlays on owner changes, refresh, modal priority and mode changes', () => {
  for (const change of [
    { file: { ...notes } },
    { tabs: { ...previewTabs, tabs: { ...previewTabs.tabs, root: 'other' } } },
    { tabs }, { suspended: true }, { loading: true }, { error: 'unavailable' },
  ]) {
    renderMarkdown();
    find();
    type('formats');
    expect(status()).toBe('1 of 2');
    renderMarkdown(change);
    expect(input()).toBeNull();
    expect(current()).toBeUndefined();
  }
  renderMarkdown();
  find();
  type('across');
  click('[data-file-view-mode="source"]');
  expect(input()).toBeNull();
  expect(get('.file-wrap-toggle')).not.toBeNull();
  find();
  type('**across**');
  expect(status()).toBe('1 of 1');
  click('[data-file-view-mode="preview"]');
  expect(input()).toBeNull();
  expect(current()).toBeUndefined();
  find();
  expect(input().value).toBe('');
});

it('retargets syntax replacements without losing the active occurrence or using old text', async () => {
  renderMarkdown();
  find();
  type('across');
  key('Enter');
  expect(current()).toBe('1');
  const bold = get('[data-markdown-preview] strong');
  await act(async () => { bold.replaceChildren(document.createTextNode('across')); });
  expect(current()).toBe('1');
  await act(async () => { bold.replaceChildren(document.createTextNode('elsewhere')); });
  expect(status()).toBe('1 of 1');
  expect(current()).toBe('0');
  await act(async () => { get('[data-markdown-preview] em').closest('p')!.hidden = true; });
  expect(status()).toBe('No matches');
});

it('bounds preview highlights and still reaches the last occurrence with a Mac shortcut', () => {
  renderMarkdown({ file: { ...notes, content: 'A'.repeat(4000) }, tabs: { ...previewTabs, isMac: true } });
  expect(trigger().getAttribute('aria-keyshortcuts')).toBe('Meta+F');
  key('f', { code: 'KeyF', metaKey: true });
  type('a');
  expect(status()).toBe('1 of 4000');
  key('G', { code: 'KeyG', metaKey: true, shiftKey: true });
  expect(status()).toBe('4000 of 4000');
  expect(current()).toBe('3999');
  expect(container.querySelectorAll('[data-file-match]').length).toBeLessThanOrEqual(512);
});
