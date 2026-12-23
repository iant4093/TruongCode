// @vitest-environment jsdom
import { act, createElement, type ComponentProps } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { FileViewer } from '../components/FileViewer';
import { ReviewFindBar, ReviewFindButton, useReviewFind } from '../components/ReviewFindBar';
import type { FileTabControls } from '../components/FileTabsBar';
import type { ReviewFile, WorkspaceFileContent } from '../contract';

vi.mock('../contract', async (original) => ({
  ...await original<typeof import('../contract')>(),
  workspaceFileStat: async () => ({ mtime_ms: 1, size: 30 }),
}));

let host: HTMLDivElement;
let root: Root;
const get = <T extends HTMLElement = HTMLElement>(selector: string) => host.querySelector<T>(selector)!;
const query = () => get<HTMLInputElement>('input.find-input');
const number = () => get<HTMLInputElement>('[aria-label="Go to match number"]');
const confirm = () => get<HTMLButtonElement>('[aria-label="Jump to match"]');
const status = () => get('.find-status[role=status]').textContent;
const selected = () => get('.file-find-highlights .is-current')?.dataset.fileMatch;
const bounds = Object.getOwnPropertyDescriptor(Range.prototype, 'getBoundingClientRect');

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
  Object.defineProperty(Range.prototype, 'getBoundingClientRect', {
    configurable: true,
    value(this: Range) { return new DOMRect(60 + this.startOffset * 8, 16, this.toString().length * 8, 16); },
  });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  if (bounds) Object.defineProperty(Range.prototype, 'getBoundingClientRect', bounds);
  else Reflect.deleteProperty(Range.prototype, 'getBoundingClientRect');
  vi.unstubAllGlobals();
});

const file: WorkspaceFileContent = {
  name: 'a.txt', path: 'a.txt', dir: '', extension: 'txt', language: null, mtime_ms: 1,
  size: 30, content: 'alpha\n\n**alpha**\n\nalpha alpha\n', binary: false, truncated: false,
};
const tabs: FileTabControls = {
  tabs: { workspace: '/project', root: 'chat', active: file.path, paths: [file.path], closed: [] },
  overrides: {}, isMac: false, onNew: vi.fn(), onAction: vi.fn(),
};

function source(props: Partial<ComponentProps<typeof FileViewer>> = {}) {
  act(() => root.render(createElement(FileViewer, {
    path: file.path, file, tabs, loading: false, error: null, editors: [], revealLabel: 'Reveal',
    onClose: vi.fn(), onRetry: vi.fn(), onRefresh: async () => null, onOpenInEditor: vi.fn(),
    onReveal: vi.fn(), onOpenFile: vi.fn(), ...props,
  })));
}

function set(field: HTMLInputElement, text: string) {
  act(() => {
    field.focus();
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(field, text);
    field.dispatchEvent(new Event('input', { bubbles: true }));
  });
}
function key(key: string, init: KeyboardEventInit = {}) {
  const event = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key, ...init });
  act(() => { document.activeElement!.dispatchEvent(event); });
  return event.defaultPrevented;
}
function open(text = 'alpha') {
  act(() => get('button[aria-expanded][aria-label^="Find in"]').click());
  set(query(), text);
}

it('only jumps on a fresh explicit number and preserves query, tab, selection and Escape order', () => {
  source({ fileContext: { matches: () => false, shortcut: '', onAdd: vi.fn() } });
  act(() => get('[aria-label="Select line 3"]').click());
  open();
  expect(status()).toBe('1 of 4');
  for (const bad of ['', '0', '04', '4x', '-1', '1.5', '2e0', '5', '4'.repeat(200)]) {
    set(number(), bad);
    expect(number().getAttribute('aria-invalid')).toBe('true');
    expect(confirm().disabled).toBe(true);
    key('Enter');
    expect(selected()).toBe('0');
  }
  set(number(), '4');
  key('Enter', { repeat: true });
  key('Enter', { isComposing: true });
  key('Enter', { shiftKey: true });
  expect(selected()).toBe('0');
  expect(key('Enter')).toBe(true);
  expect(status()).toBe('4 of 4');
  expect(selected()).toBe('3');
  expect(document.activeElement).toBe(number());
  set(number(), '3');
  expect(key('Escape')).toBe(true);
  expect(document.activeElement).toBe(query());
  key('Escape', { repeat: true });
  expect(query().value).toBe('alpha');
  expect(selected()).toBe('3');
  set(number(), '2');
  act(() => confirm().click());
  expect(selected()).toBe('1');
  set(number(), '1');
  key('g', { ctrlKey: true, code: 'KeyG' });
  expect(document.activeElement).toBe(query());
  expect(selected()).toBe('2');
  expect(get('.file-viewer-line[data-selected]').dataset.line).toBe('3');
  expect(get('.file-tab[data-selected] [role=tab]').getAttribute('aria-label')).toBe('a.txt');
  key('Escape');
  expect(query()).toBeNull();
});

it('rejects multi-line input and a number replaced in the middle of a click', () => {
  source();
  open();
  set(number(), '4');
  const paste = new Event('paste', { bubbles: true, cancelable: true });
  Object.defineProperty(paste, 'clipboardData', { value: { getData: () => '4\n' } });
  act(() => { number().dispatchEvent(paste); });
  expect(paste.defaultPrevented).toBe(true);
  expect(number().value).toBe('');
  expect(confirm().disabled).toBe(true);
  set(number(), '4');
  act(() => { confirm().dispatchEvent(new Event('pointerdown', { bubbles: true })); });
  set(number(), '2');
  act(() => { confirm().dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 1 })); });
  expect(selected()).toBe('0');
  key('Enter');
  expect(selected()).toBe('1');
});

it('rejects stale viewer identity, same-content reload, changed owner and detached clicks', () => {
  let current = true;
  source({ currentFile: () => current });
  open();
  set(number(), '4');
  current = false;
  key('Enter');
  expect(selected()).toBe('0');
  current = true;
  const old = confirm();
  const replacement = { ...file };
  source({ file: replacement });
  expect(old.isConnected).toBe(false);
  expect(number().readOnly).toBe(true);
  act(() => old.click());
  key('Enter');
  expect(selected()).toBe('0');
  key('Escape');
  set(number(), '4');
  source({ file: replacement, tabs: { ...tabs, tabs: { ...tabs.tabs, root: 'elsewhere' } } });
  key('Enter');
  expect(selected()).toBe('0');
  key('Escape');
  set(number(), '2');
  act(() => query().focus());
  expect(number().value).toBe('1');
  set(query(), 'missing');
  expect(status()).toBe('No matches');
  expect(number()).toBeNull();
});

it('rejects a rendered replacement even before its mutation observer is delivered', async () => {
  const md = { ...file, extension: 'md', name: 'a.md', path: 'a.md' };
  source({ file: md, path: md.path, tabs: { ...tabs, tabs: { ...tabs.tabs, paths: [md.path], active: md.path } } });
  open();
  set(number(), '3');
  const highlight = get('[data-markdown-preview] strong');
  await act(async () => {
    highlight.textContent = 'alpha';
    confirm().click();
  });
  expect(status()).toBe('1 of 4');
  expect(number().readOnly).toBe(true);
  key('Escape');
  set(number(), '3');
  key('Enter');
  expect(selected()).toBe('2');
  expect(get('[data-markdown-preview] strong')).toBe(highlight);
});

function Review({ files, split }: { files: ReviewFile[] | null; split: boolean }) {
  const find = useReviewFind(files, split);
  const marks = Array.from(find.position?.marks.values() ?? []).flat();
  return createElement('div', { className: 'review-panel', onKeyDown: find.handleKey,
    'data-offset': find.position?.start, 'data-marks': marks.length },
  createElement(ReviewFindButton, { find }), createElement(ReviewFindBar, { find }));
}
function review(files: ReviewFile[] | null, split = false) {
  act(() => root.render(createElement(Review, { files, split })));
}
function entry(path: string, count: number): ReviewFile {
  return { path, additions: 1, deletions: 1, status: 'modified', truncated: false, binary: false,
    diff: '@@ -1 +1 @@\n-old\n+' + 'a'.repeat(count) + '\n' };
}

it('addresses a large repeated Review row by exact offset and keeps nearby marks bounded', () => {
  const files = [entry('one.ts', 100000), entry('two.ts', 200000)];
  review(files);
  open('a');
  set(number(), '274005');
  expect(status()).toBe('1 of 300000, one.ts · After line 1');
  key('Enter');
  expect(status()).toBe('274005 of 300000, two.ts · After line 1');
  expect(get('.review-panel').dataset.offset).toBe('174004');
  expect(Number(get('.review-panel').dataset.marks)).toBeLessThanOrEqual(769);
  set(number(), '300000');
  act(() => confirm().click());
  expect(get('.review-panel').dataset.offset).toBe('199999');
  key('F3');
  expect(status()).toBe('1 of 300000, one.ts · After line 1');
  expect(document.activeElement).toBe(query());
});

it('drops an unfinished Review jump across layout changes, a replaced result or an editor opening', () => {
  const files = [entry('one.ts', 2), entry('two.ts', 2)];
  review(files);
  open('a');
  set(number(), '4');
  act(() => { number().dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
  key('Enter');
  expect(status()).toBe('1 of 4, one.ts · After line 1');
  review(files, true);
  act(() => { number().dispatchEvent(new CompositionEvent('compositionend', { bubbles: true })); });
  key('Enter');
  expect(status()).toBe('1 of 4, one.ts · After line 1');
  key('Escape');
  set(number(), '4');
  key('Enter');
  expect(status()).toBe('4 of 4, two.ts · After line 1');
  set(number(), '1');
  const old = confirm();
  review([...files], true);
  act(() => old.click());
  expect(query()).toBeNull();
  review(files);
  open('a');
  set(number(), '4');
  review(null);
  expect(number()).toBeNull();
});
