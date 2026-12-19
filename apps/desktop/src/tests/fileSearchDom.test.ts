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
