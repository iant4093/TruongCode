// @vitest-environment jsdom
import { act, createElement, type ComponentProps } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { FileSource, type FileSelectionCommand } from '../components/FileSource';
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

const lineButton = '[aria-label="Go to line"]';
const lineField = () => get('.source-line-jump input') as HTMLInputElement;
function enterLine(text: string) {
  const field = lineField();
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(field, text);
    field.dispatchEvent(new Event('input', { bubbles: true }));
  });
}

it('lets the live source jump to a complete line without a reread, a quote or a stale selection', () => {
  const refresh = vi.fn(async () => null);
  render({ fileContext: context, onRefresh: refresh });
  click('[aria-label="Select line 2"]');
  click(lineButton);
  const field = lineField();
  expect(document.activeElement).toBe(field);
  expect(field.getAttribute('aria-description')).toBe('Enter a line from 1 to 3');
  expect([field.selectionStart, field.selectionEnd]).toEqual([0, field.value.length]);
  for (const invalid of ['4', '01', '1.5', '2e0', '-1', '9'.repeat(35)]) {
    enterLine(invalid);
    key('Enter');
    expect(lineField()).toBe(field);
    expect(field.getAttribute('aria-invalid')).toBe('true');
    expect((get('.source-line-jump button') as HTMLButtonElement).disabled).toBe(true);
  }
  enterLine('3');
  for (const init of [{ repeat: true }, { metaKey: true }, { altKey: true }, { shiftKey: true },
      { ctrlKey: true }, { keyCode: 229 }, { isComposing: true }]) {
    key('Enter', init);
    expect(lineField()).toBe(field);
  }
  act(() => { field.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
  key('Enter');
  key('Escape');
  expect(lineField()).toBe(field);
  act(() => { field.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true })); });
  key('Escape', { repeat: true });
  expect(lineField()).toBe(field);
  key('Escape');
  expect(lineField()).toBeNull();
  expect(document.activeElement).toBe(get(lineButton));
  expect(get('[data-selected].file-viewer-line').dataset.line).toBe('2');
  click(lineButton);
  enterLine('3');
  key('Enter');
  expect(lineField()).toBeNull();
  expect(get('[data-jump]').dataset.line).toBe('3');
  expect(document.activeElement).toBe(get('[aria-label="Select line 3"]'));
  expect(get('.file-viewer-line[data-selected]')).toBeNull();
  expect((get('.file-context-bar button') as HTMLButtonElement).disabled).toBe(true);
  key('L', { code: 'KeyL', shiftKey: true, ctrlKey: true });
  expect(onAdd).not.toHaveBeenCalled();
  expect(refresh).not.toHaveBeenCalled();
  expect(close).not.toHaveBeenCalled();
});

it('switches between Find and a local line jump without advancing hidden results or closing the file', () => {
  render();
  find();
  type('Word');
  key('Enter');
  expect(status()).toBe('2 of 3');
  click(lineButton);
  expect(input()).toBeNull();
  enterLine('2');
  expect(key('g', { code: 'KeyG', ctrlKey: true }).defaultPrevented).toBe(true);
  expect(lineField().value).toBe('2');
  expect(find().defaultPrevented).toBe(true);
  expect(lineField()).toBeNull();
  expect(document.activeElement).toBe(input());
  expect(input().value).toBe('');
  key('Escape');
  expect(document.activeElement).toBe(trigger());
  click(lineButton);
  enterLine('2');
  click('.source-line-jump .button');
  expect(document.activeElement).toBe(get('.file-viewer-line[data-line="2"]'));
  expect(get('[data-jump]').dataset.line).toBe('2');
  expect(close).not.toHaveBeenCalled();
});

it('drops a pending number on replacement, suspension and a different tab owner, even for identical bytes', () => {
  render();
  for (const change of [{ file: { ...file } }, { suspended: true },
      { tabs: { ...tabs, tabs: { ...tabs.tabs, root: 'other' } } }]) {
    click(lineButton);
    enterLine('3');
    const field = lineField();
    render(change);
    expect(field.isConnected).toBe(false);
    render();
    key('Enter', {}, field);
    expect(lineField()).toBeNull();
    expect(get('[data-jump]')).toBeNull();
  }
  expect(close).not.toHaveBeenCalled();
});

it('rejects an obsolete or obscured line action and keeps it out of rendered previews', () => {
  let current = true;
  render({ currentFile: () => current });
  click(lineButton);
  enterLine('3');
  current = false;
  key('Enter');
  expect(lineField().value).toBe('3');
  current = true;
  const modal = document.createElement('dialog');
  modal.open = true;
  document.body.appendChild(modal);
  try {
    key('Enter');
    expect(lineField().value).toBe('3');
    expect(get('[data-jump]')).toBeNull();
  } finally { modal.remove(); }
  click('[aria-label="Cancel line jump"]');
  expect(document.activeElement).toBe(get(lineButton));
  renderMarkdown();
  expect(get(lineButton)).toBeNull();
  click('[data-file-view-mode="source"]');
  click(lineButton);
  enterLine('3');
  click('[data-file-view-mode="preview"]');
  expect(get(lineButton)).toBeNull();
  expect(lineField()).toBeNull();
  click('[data-file-view-mode="source"]');
  expect(lineField()).toBeNull();
  expect(get('[data-jump]')).toBeNull();
});

it('excludes a truncated fragment and the phantom row after the last newline from source navigation', () => {
  render({ file: { ...file, content: 'one\r\ntwo\nhalf', truncated: true } });
  click(lineButton);
  expect(get('.source-line-jump span').textContent).toBe('of 2');
  enterLine('3');
  key('Enter');
  expect(lineField().getAttribute('aria-invalid')).toBe('true');
  enterLine('2');
  key('Enter');
  expect(get('[data-jump]').dataset.line).toBe('2');
  render({ file: { ...file, content: 'one\r\ntwo\n', truncated: true } });
  click(lineButton);
  expect(get('.source-line-jump span').textContent).toBe('of 2');
  render({ file: { ...file, content: 'unfinished', truncated: true } });
  expect(lineField()).toBeNull();
  expect((get(lineButton) as HTMLButtonElement).disabled).toBe(true);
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

const csv = {
  ...file, path: 'src/table.csv', name: 'table.csv', extension: 'csv',
  content: 'Náme,Score,Team\nAlice,7,A\nBart,6,A\nBert,5,B\nBarry,2,B\n',
};

function showCsv(table = csv, owner = 'chat', scope: Partial<ComponentProps<typeof FileViewer>> = {}) {
  render({ file: table, path: table.path,
    tabs: { ...tabs, tabs: { ...tabs.tabs, root: owner, active: table.path, paths: [table.path] } }, ...scope });
}

function filterRows(value: string) {
  const filter = get('[data-table-filter]');
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(filter, value);
    filter.dispatchEvent(new Event('input', { bubbles: true }));
  });
}

it('searches the rendered table separately from the row filter and follows sort and filter changes', () => {
  showCsv();
  const filter = get('[data-table-filter]') as HTMLInputElement;
  filter.focus();
  expect(find().defaultPrevented).toBe(true);
  type('name');
  expect(status()).toBe('1 of 1, Header, column 1');
  type('bar');
  expect(status()).toBe('1 of 2, Visible row 2, column 1');
  const node = get('tbody tr:nth-child(2) td').firstChild;
  key('Enter', { isComposing: true });
  expect(status()).toBe('1 of 2, Visible row 2, column 1');
  key('Enter', { shiftKey: true });
  expect(status()).toBe('2 of 2, Visible row 4, column 1');
  expect(get('tbody tr:nth-child(2) td').firstChild).toBe(node);
  expect(container.querySelectorAll('tbody tr')).toHaveLength(4);
  click('[data-table-sort="1"]');
  expect(get('tbody tr td').textContent).toBe('Barry');
  expect(status()).toBe('1 of 2, Visible row 1, column 1');
  expect(key('F3').defaultPrevented).toBe(false);
  expect(key('g', { code: 'KeyG', ctrlKey: true }).defaultPrevented).toBe(true);
  expect(status()).toBe('2 of 2, Visible row 3, column 1');
  filterRows('Bert');
  expect(status()).toBe('No matches');
  type('name');
  expect(status()).toBe('1 of 1, Header, column 1');
  filterRows('not present');
  expect(status()).toBe('No matches');
  expect(get('[data-table-preview]')).toBeNull();
  expect(get('.file-find-bar [aria-label="Next match"]')).toHaveProperty('disabled', true);
  filterRows('Ba');
  expect(status()).toBe('1 of 1, Header, column 1');
  type('Bar');
  expect(status()).toBe('1 of 2, Visible row 1, column 1');
  key('Escape');
  expect(document.activeElement).toBe(filter);
  expect(filter.value).toBe('Ba');
  expect(get('[data-table-sort="1"]').parentElement?.getAttribute('aria-sort')).toBe('ascending');
  expect(close).not.toHaveBeenCalled();
  expect(onAdd).not.toHaveBeenCalled();
});

it('protects the text selection, reads only cell values, and handles partial TSV and host caps', () => {
  const table = { ...csv, extension: 'tsv', path: 'src/table.tsv', name: 'table.tsv', truncated: true,
    content: 'Header\tLast\n"<img onerror=boom>\nquoted ""text"""\t👩‍💻' };
  showCsv(table);
  const node = get('tbody td').firstChild!;
  const selection = document.getSelection()!;
  selection.setBaseAndExtent(node, 4, node, 1);
  expect(selection.toString()).toBe('img');
  find();
  expect(selection.toString()).toBe('img');
  type('img');
  expect(status()).toBe('1 of 1, Visible row 1, column 1 · partial');
  expect(get('.file-preview-table-location').textContent).toBe('R1 · C1');
  type('👩');
  expect(status()).toBe('1 of 1, Visible row 1, column 2 · partial');
  for (const query of ['sort by', 'showing', 'filter rows', 'TSV', '""text""', 'headerlast']) {
    type(query);
    expect(status()).toBe('No matches · partial');
  }
  type('"text"');
  expect(status()).toBe('1 of 1, Visible row 1, column 1 · partial');
  expect(get('td img,th img')).toBeNull();
  expect(get('tbody td').firstChild).toBe(node);
  const down = new MouseEvent('mousedown', { button: 0, bubbles: true, cancelable: true });
  get('.file-find-bar .find-close').dispatchEvent(down);
  expect(down.defaultPrevented).toBe(true);
  click('.file-find-bar .find-close');
  expect(selection.toString()).toBe('img');
  expect(selection.anchorOffset).toBe(4);
  find();
  type('quoted');
  key('Escape');
  expect(selection.toString()).toBe('img');
  expect(selection.anchorOffset).toBe(4);
  selection.removeAllRanges();
  showCsv({ ...csv, content: 'A,B\n' + '1,x\n'.repeat(499) + '2,hidden' });
  find();
  type('hidden');
  expect(status()).toBe('No matches · partial');
  type('x');
  key('Enter', { shiftKey: true });
  expect(status()).toBe('499 of 499, Visible row 499, column 2 · partial');
});

it('retires table queries on another tab, refresh, suspension or switch to source and rejects malformed previews', () => {
  showCsv();
  find();
  type('bar');
  showCsv(csv, 'chat', { tabs: { ...tabs,
    tabs: { ...tabs.tabs, root: 'chat', active: csv.path, paths: ['other.txt', csv.path] } } });
  expect(status()).toBe('1 of 2, Visible row 2, column 1');
  showCsv(csv, 'another');
  expect(input()).toBeNull();
  find();
  expect(input().value).toBe('');
  type('bar');
  showCsv({ ...csv, content: 'Changed\nNext' }, 'another');
  expect(input()).toBeNull();
  find();
  type('next');
  click('[data-file-view-mode="source"]');
  expect(input()).toBeNull();
  click('[data-file-view-mode="preview"]');
  expect(input()).toBeNull();
  showCsv(csv, 'another', { suspended: true });
  expect(trigger()).toBeNull();
  expect(find().defaultPrevented).toBe(false);
  for (const content of ['', '"unterminated']) {
    showCsv({ ...csv, content });
    expect(trigger()).toBeNull();
    expect(find().defaultPrevented).toBe(false);
  }
});

it('measures matches across soft breaks in long table cells without splitting a grapheme', () => {
  const needle = 'a👩‍💻b';
  const value = 'x'.repeat(4094) + needle + 'ß'.repeat(5000);
  showCsv({ ...csv, content: 'Heading\n' + value });
  const cell = get('tbody td');
  expect(cell.textContent).toBe(value);
  expect(cell.querySelectorAll('wbr')).toHaveLength(2);
  expect(cell.querySelector('wbr')?.nextSibling?.nodeValue?.startsWith('👩‍💻')).toBe(true);
  const viewport = get('.file-preview-table-scroll');
  Object.defineProperties(viewport, { clientWidth: { value: 200 }, clientHeight: { value: 180 } });
  const create = document.createRange.bind(document);
  const ranges = vi.spyOn(document, 'createRange').mockImplementation(() => {
    const range = create();
    Object.defineProperty(range, 'getClientRects', { value() {
      expect(range.toString()).toBe(needle);
      expect(range.startContainer).not.toBe(range.endContainer);
      return [new DOMRect(10, 10, 40, 12), new DOMRect(20, 22, 24, 12)];
    } });
    return range;
  });
  try {
    find();
    type(needle);
    expect(status()).toBe('1 of 1, Visible row 1, column 1');
    expect(container.querySelectorAll('.file-find-highlights .is-current')).toHaveLength(2);
    expect(cell.textContent).toBe(value);
  } finally {
    ranges.mockRestore();
  }
});

it('keeps gutter selection through a tab reorder without renewing delayed selection commands', () => {
  const issued: FileSelectionCommand[] = [];
  const commands = { shortcut: 'F2', matches: (e: KeyboardEvent) => e.key === 'F2', current: () => true };
  let live = 0;
  const show = (order: number) => act(() => root.render(createElement('div', { className: 'file-viewer-panel' },
    createElement(FileSource, {
      file, context: { ...context, commands }, currentSource: () => live === order,
      sameReadAfterMove: () => live > order, onSelectionCommands: (command) => { if (command) issued.push(command); },
    }))));
  show(live);
  click('[aria-label="Select line 2"]');
  expect(key('F2').defaultPrevented).toBe(true);
  expect(issued[0].current()).toBe(true);
  show(++live);
  expect(get('.file-viewer-line[data-selected]').dataset.line).toBe('2');
  expect(issued[0].current()).toBe(false);
  issued[0].add();
  expect(onAdd).not.toHaveBeenCalled();
  expect(key('F2').defaultPrevented).toBe(true);
  expect(issued).toHaveLength(2);
  expect(issued[1].current()).toBe(true);
  issued[1].add();
  expect(onAdd).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ detail: 'src/notes.txt:2', text: 'other' }));
});

it.each(['file', 'ticket', 'suspension', 'root', 'workspace', 'replacement'])(
  'rejects same-byte source range transfer across %s changes', reason => {
    const other = 'other.txt';
    const order = [file.path, other];
    let live = 0;
    const original = { ...file, copy_ticket: 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa' };
    const next = reason === 'file' ? { ...original } : reason === 'ticket'
      ? { ...original, copy_ticket: 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb' } : original;
    const before = {
      file: original, fileContext: context, tabs: { ...tabs, tabs: { ...tabs.tabs, paths: order } },
      currentFile: () => live === 0, sameReadAfterMove: () => ['file', 'ticket', 'suspension'].includes(reason),
    };
    render(before);
    const code = get('.file-viewer-code');
    const line = get('.file-viewer-text').firstChild!;
    const native = document.getSelection()!;
    act(() => {
      code.focus();
      native.setBaseAndExtent(line, 3, line, 1);
      document.dispatchEvent(new Event('selectionchange'));
    });
    expect(native.toString()).toBe('or');
    expect(get('.file-viewer-line[data-selected]').dataset.line).toBe('1');
    if (reason === 'suspension') render({ ...before, suspended: true });
    live = 1;
    render({
      ...before, file: next, currentFile: () => live === 1,
      tabs: { ...tabs, tabs: { ...tabs.tabs,
        root: reason === 'root' ? 'another' : tabs.tabs.root,
        workspace: reason === 'workspace' ? '/other' : tabs.tabs.workspace,
        paths: [...order].reverse(),
      } },
    });
    expect(native.isCollapsed).toBe(true);
    expect(get('.file-viewer-line[data-selected]')).toBeNull();
    expect((get('.file-context-bar > button') as HTMLButtonElement).disabled).toBe(true);
    key('L', { ctrlKey: true, shiftKey: true, code: 'KeyL' });
    expect(onAdd).not.toHaveBeenCalled();
  },
);
