// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { FileViewer } from '../components/FileViewer';
import type { OfficeBlock, OfficePreview, WorkspaceFileContent } from '../contract';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
let root: Root;
let container: HTMLDivElement;
const close = vi.fn();
const refresh = vi.fn();
const external = vi.fn();

function source(name: string, office?: OfficePreview): WorkspaceFileContent {
  return {
    path: name, name, extension: name.split('.').at(-1)!, language: null, dir: '',
    binary: true, size: 23, mtime_ms: 1, content: '', truncated: false, office,
  };
}

const sheet = (name: string, text: string) => ({
  name, blocks: [{ kind: 'table' as const, rows: [[text, 'Delta'], ['01234']] }],
});
const first = sheet('Spring', 'First value');
const second = sheet('Summer', '=HYPERLINK("https://example.invalid")');
const none = { name: 'No values', blocks: [] };
function book(sections: OfficePreview['sections'], name = 'book.xlsx') {
  return source(name, { kind: 'spreadsheet', sections, truncated: true });
}

async function show(file: WorkspaceFileContent, owner = 'chat-a', workspace = 'workspace', seq = 0,
  active = file.path, state: { suspended?: boolean; currentFile?: () => boolean; loading?: boolean } = {}) {
  await act(async () => {
    root.render(createElement(FileViewer, {
      path: file.path, file, loading: false, error: null, editors: [], revealLabel: 'Reveal',
      position: { mode: 'source', top: 0, left: 0 }, onClose: close, onRetry: vi.fn(), onRefresh: refresh,
      onOpenInEditor: external, onReveal: external, onOpenFile: external,
      watchEvent: { seq, kind: 'changed' }, ...state,
      tabs: {
        isMac: false, overrides: {}, onAction: vi.fn(), onNew: vi.fn(),
        tabs: { workspace, root: owner, paths: [active], active, closed: [] },
      },
    }));
  });
}

beforeEach(() => {
  vi.clearAllMocks();
  // Suppress the independent focus-driven poll except in the refresh test.
  vi.spyOn(document, 'hasFocus').mockReturnValue(false);
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  invoke.mockImplementation(async (cmd: string) => {
    if (cmd === 'workspace_file_stat') return { exists: true, size: 24, mtime_ms: 2 };
    throw new Error('Unexpected IPC ' + cmd);
  });
  refresh.mockResolvedValue(null);
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const body = () => container.querySelector<HTMLElement>('.office-content')!;
const chooser = () => container.querySelector<HTMLSelectElement>('.office-navigation select')!;
const button = (name: string) => container.querySelector<HTMLButtonElement>('button[aria-label="' + name + '"]')!;

function press(node: HTMLElement, key: string, options: KeyboardEventInit = {}) {
  const event = new KeyboardEvent('keydown', { key, ...options, bubbles: true, cancelable: true });
  node.dispatchEvent(event);
  return event.defaultPrevented;
}

const input = () => container.querySelector<HTMLInputElement>('.file-find-bar input')!;
const status = () => container.querySelector<HTMLElement>('.file-find-bar [role=status]')!;
function find() {
  let handled = false;
  act(() => { handled = press(document.body, 'f', { ctrlKey: true, code: 'KeyF' }); });
  return handled;
}
function type(text: string) {
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input(), text);
    input().dispatchEvent(new Event('input', { bubbles: true }));
  });
}
function key(key: string, init: KeyboardEventInit = {}) {
  act(() => { press(input(), key, init); });
}

it('shows literal paragraphs, headings, bullets and tables without loading or activating anything', async () => {
  const literal = '<img onerror="alert(1)" src="https://never.invalid/"> [Click](file:///secret)';
  const blocks: OfficeBlock[] = [
    { kind: 'heading', level: 2, text: 'Field notes' },
    { kind: 'text', text: literal, level: 0 },
    { kind: 'bullet', text: 'One', level: 0 },
    { kind: 'bullet', text: 'Two', level: 1 },
    { kind: 'table', rows: [['True', '<script>1</script>']] },
  ];
  await show(source('notes.DOCX', {
    kind: 'document', truncated: false, sections: [{ name: 'Document', blocks }],
  }));
  expect(body().querySelector('h2')?.textContent).toBe('Field notes');
  expect(body().querySelector('p')?.textContent).toBe(literal);
  expect(body().querySelectorAll('ul li')).toHaveLength(2);
  expect(body().querySelectorAll('td')[1]?.textContent).toBe('<script>1</script>');
  expect(body().querySelector('img,iframe,object,script,a,svg,th')).toBeNull();
  expect(container.querySelector('[data-file-view-mode],.office-navigation')).toBeNull();
  expect(button('Find in file').getAttribute('aria-keyshortcuts')).toBe('Control+F');
  body().focus();
  expect(find()).toBe(true);
  expect(document.activeElement).toBe(input());
  type('secret');
  expect(status().textContent).toBe('1 of 1, Document, block 2');
  type('<script>');
  expect(status().textContent).toBe('1 of 1, Document, row 1, column 2');
  expect(body().querySelector('img,iframe,object,script,a,svg,th,mark')).toBeNull();
  type('text preview only');
  expect(status().textContent).toBe('No matches');
  key('Escape');
  expect(document.activeElement).toBe(body());
  const table = body().querySelector<HTMLElement>('.office-table-scroll')!;
  expect(table.tabIndex).toBe(0);
  Object.defineProperty(table, 'scrollWidth', { value: 1000 });
  expect(press(table, 'ArrowRight')).toBe(true);
  expect(table.scrollLeft).toBeGreaterThan(0);
  expect(press(table, 'ArrowLeft', { shiftKey: true })).toBe(false);
  expect(press(table, 'ArrowLeft', { altKey: true })).toBe(false);
  expect(press(table, 'ArrowLeft')).toBe(true);
  expect(table.scrollLeft).toBe(0);
  expect(invoke).not.toHaveBeenCalled();
  expect(external).not.toHaveBeenCalled();
});

it('navigates saved values by sheet and announces limits, empty sheets and coordinates', async () => {
  await show(book([first, second, none]));
  expect(chooser().getAttribute('aria-label')).toBe('Sheet');
  expect(button('Previous sheet').disabled).toBe(true);
  expect(container.textContent).toContain('Partial preview');
  expect(body().querySelector('thead')?.textContent).toBe('AB');
  expect(body().querySelector('tbody')?.textContent).toBe('1First valueDelta201234');
  expect(body().textContent).not.toContain('HYPERLINK');
  await act(async () => button('Next sheet').click());
  expect(body().querySelector('td')?.textContent).toBe(second.blocks[0]!.rows[0]![0]);
  expect(body().querySelector('a')).toBeNull();
  await act(async () => {
    chooser().value = '2';
    chooser().dispatchEvent(new Event('change', { bubbles: true }));
  });
  expect(button('Next sheet').disabled).toBe(true);
  expect(body().querySelector('table')).toBeNull();
  expect(body().textContent).toContain('No saved values');
  await act(async () => button('Previous sheet').click());
  expect(body().textContent).toContain('HYPERLINK');
  expect(external).not.toHaveBeenCalled();
});

it('refreshes on a changed stat, follows a reordered sheet and drops a removed choice permanently', async () => {
  const original = book([first, second]);
  vi.mocked(document.hasFocus).mockReturnValue(true);
  invoke.mockResolvedValueOnce({ exists: true, size: original.size, mtime_ms: original.mtime_ms });
  await show(original);
  expect(invoke).toHaveBeenCalledWith('workspace_file_stat', { path: 'book.xlsx' });
  expect(refresh).not.toHaveBeenCalled();
  await act(async () => button('Next sheet').click());
  const reordered = book([sheet('Summer', 'Updated value'), first]);
  refresh.mockResolvedValue(reordered);
  await show(original, 'chat-a', 'workspace', 1);
  expect(invoke).toHaveBeenCalledWith('workspace_file_stat', { path: 'book.xlsx' });
  expect(invoke).toHaveBeenCalledTimes(2);
  expect(refresh).toHaveBeenCalledOnce();
  await show(reordered, 'chat-a', 'workspace', 1);
  expect(chooser().value).toBe('0');
  expect(body().textContent).toContain('Updated value');
  await show(book([first]), 'chat-a', 'workspace', 1);
  await show(original, 'chat-a', 'workspace', 1);
  expect(body().textContent).toContain('First value');
});

it('resets the reader between tabs, chats and workspaces and rejects inactive or malformed output', async () => {
  const original = book([first, second]);
  await show(original);
  for (const [file, session, workspace] of [
    [book([first, second], 'other.xlsx'), 'chat-a', 'workspace'],
    [original, 'chat-a', 'workspace'],
    [original, 'chat-b', 'workspace'],
    [original, 'chat-b', 'elsewhere'],
  ] as const) {
    await act(async () => button('Next sheet').click());
    expect(chooser().value).toBe('1');
    await show(file, session, workspace);
    expect(chooser().value).toBe('0');
  }
  await show(original, 'chat-b', 'elsewhere', 0, 'different.xlsx');
  expect(body()).toBeNull();
  for (const file of [source('other.xlsx'), source('other.docx', original.office), book([])]) {
    await show(file);
    expect(body()).toBeNull();
    expect(container.querySelector('[data-file-binary]')).not.toBeNull();
    expect(button('Find in file')).toBeNull();
    expect(find()).toBe(false);
  }
  expect(invoke).not.toHaveBeenCalled();
});

it('navigates slides, resets pan on change, and hands Escape back to the viewer', async () => {
  const slides = ['Welcome', 'Farewell'].map((text, i) => ({
    name: 'Slide ' + (i + 1), blocks: [{ kind: 'heading' as const, level: 1, text }],
  }));
  await show(source('brief.pptx', { kind: 'presentation', sections: slides, truncated: false }));
  expect(body().textContent).toBe('Welcome');
  Object.defineProperty(body(), 'scrollHeight', { value: 1500 });
  expect(press(body(), 'PageDown')).toBe(true);
  expect(body().scrollTop).toBeGreaterThan(0);
  await act(async () => button('Next slide').click());
  expect(document.activeElement).toBe(chooser());
  expect(body().textContent).toBe('Farewell');
  expect(body().scrollTop).toBe(0);
  expect(press(chooser(), 'Escape')).toBe(true);
  expect(close).toHaveBeenCalledOnce();
});

it('searches across sheets with wrapping, restores focus, and yields to manual navigation', async () => {
  await show(book([first, none, second]));
  body().focus();
  expect(find()).toBe(true);
  for (const text of ['Summer', 'AB', 'valueDelta', 'Delta01234', 'Partial preview', 'saved values only']) {
    type(text);
    expect(status().textContent).toBe('No matches · partial');
    expect(button('Next match').disabled).toBe(true);
  }
  const cell = body().querySelector('td');
  type('DELTA');
  expect(status().textContent).toBe('1 of 2, Sheet 1, B1 · partial');
  expect(body().querySelector('td')).toBe(cell);
  key('Enter', { isComposing: true });
  expect(chooser().value).toBe('0');
  key('Enter', { shiftKey: true });
  expect(chooser().value).toBe('2');
  expect(status().textContent).toBe('2 of 2, Sheet 3, B1 · partial');
  expect(document.activeElement).toBe(input());
  key('g', { ctrlKey: true, code: 'KeyG' });
  expect(chooser().value).toBe('0');
  act(() => button('Previous match').click());
  expect(chooser().value).toBe('2');
  expect(find()).toBe(true);
  expect([input().selectionStart, input().selectionEnd]).toEqual([0, 5]);
  key('Escape');
  expect(input()).toBeNull();
  expect(document.activeElement).toBe(body());
  expect(chooser().value).toBe('2');
  expect(close).not.toHaveBeenCalled();
  act(() => button('Find in file').click());
  expect(input().value).toBe('');
  type('HYPERLINK');
  expect(status().title).toBe('Sheet 3, A1');
  act(() => button('Previous sheet').click());
  expect(chooser().value).toBe('1');
  expect(input()).toBeNull();
  expect(container.querySelector('.file-find-highlights')).toBeNull();
  expect(body().textContent).toContain('No saved values');
  expect(invoke).not.toHaveBeenCalled();
  expect(external).not.toHaveBeenCalled();
});

it('jumps from an empty slide, preserves the new slide, and clears matches across owner changes', async () => {
  const slides = source('brief.pptx', { kind: 'presentation', truncated: false, sections: [
    { name: 'Slide 1', blocks: [] },
    { name: 'Slide 2', blocks: [{ kind: 'bullet', level: 1, text: 'offline' }] },
  ] });
  await show(slides);
  expect(find()).toBe(true);
  type('Slide');
  expect(status().textContent).toBe('No matches');
  type('offline');
  expect(status().title).toBe('Slide 2, block 1');
  expect(body().textContent).toBe('offline');
  type('');
  expect(body().textContent).toBe('offline');
  type('offline');
  await show(slides, 'chat-b');
  expect(input()).toBeNull();
  expect(chooser().value).toBe('0');
  expect(find()).toBe(true);
  expect(input().value).toBe('');
  type('offline');
  await show(slides, 'chat-b', 'elsewhere');
  expect(input()).toBeNull();
  expect(chooser().value).toBe('0');
});

it('refuses no-text projections and never dispatches shortcuts to a background, inactive or stale file', async () => {
  const file = book([first, second]);
  for (const view of [book([{ name: 'No text', blocks: [{ kind: 'table', rows: [['', ' ']] }] }]),
    source('slides.pptx', { kind: 'presentation', truncated: false, sections: [none] })]) {
    await show(view);
    expect(button('Find in file')).toBeNull();
    expect(find()).toBe(false);
  }
  await show(file, 'chat-a', 'workspace', 0, 'inactive.xlsx');
  expect(button('Find in file')).toBeNull();
  expect(find()).toBe(false);
  for (const state of [{ suspended: true }, { loading: true }]) {
    await show(file, 'chat-a', 'workspace', 0, file.path, state);
    expect(find()).toBe(false);
    expect(input()).toBeNull();
  }
  let current = true;
  await show(file, 'chat-a', 'workspace', 0, file.path, { currentFile: () => current });
  container.hidden = true;
  expect(find()).toBe(false);
  container.hidden = false;
  expect(find()).toBe(true);
  type('Delta');
  current = false;
  key('Enter');
  key('g', { ctrlKey: true, code: 'KeyG' });
  type('HYPERLINK');
  expect(chooser().value).toBe('0');
  expect(find()).toBe(false);
  await show(file, 'chat-a', 'workspace', 0, file.path, { suspended: true });
  expect(input()).toBeNull();
  expect(container.querySelector('.file-find-highlights')).toBeNull();
  expect(find()).toBe(false);
  expect(invoke).not.toHaveBeenCalled();
});

it('drops search on a replacement snapshot, retaining only the selected sheet name', async () => {
  await show(book([first, second]));
  expect(find()).toBe(true);
  type('HYPERLINK');
  expect(chooser().value).toBe('1');
  await show(book([sheet('Summer', 'Replaced'), first]));
  expect(input()).toBeNull();
  expect(container.querySelector('.file-find-highlights')).toBeNull();
  expect(chooser().value).toBe('0');
  expect(body().textContent).toContain('Replaced');
  expect(find()).toBe(true);
  type('HYPERLINK');
  expect(status().textContent).toBe('No matches · partial');
});

it('reveals the exact original text at zoom under pinned headers without replacing cells', async () => {
  await show(book([first]));
  const viewport = body();
  const root = viewport.parentElement!;
  const cell = viewport.querySelector('tbody td')!;
  const corner = viewport.querySelector('thead th')!;
  const original = cell.firstChild!;
  Object.defineProperties(viewport, {
    clientWidth: { value: 220 }, clientHeight: { value: 100 }, currentCSSZoom: { value: 1.2 },
  });
  vi.spyOn(root, 'getBoundingClientRect').mockReturnValue(new DOMRect(20, 10, 264, 220));
  vi.spyOn(viewport, 'getBoundingClientRect').mockReturnValue(new DOMRect(20, 110, 264, 120));
  vi.spyOn(corner, 'getBoundingClientRect').mockReturnValue(new DOMRect(20, 110, 48, 30));
  const create = document.createRange.bind(document);
  vi.spyOn(document, 'createRange').mockImplementation(() => {
    const range = create();
    Object.defineProperty(range, 'getClientRects', { value() {
      expect(range.startContainer).toBe(original);
      expect(range.toString()).toBe('value');
      const x = 620 - viewport.scrollLeft * 1.2;
      const y = 470 - viewport.scrollTop * 1.2;
      return [new DOMRect(x, y, 48, 18)];
    } });
    return range;
  });
  expect(find()).toBe(true);
  type('value');
  const highlight = root.querySelector<HTMLElement>('.file-find-highlights .is-current')!;
  expect(highlight.dataset.fileMatch).toBe('0');
  expect(viewport.scrollLeft).toBeCloseTo(390);
  expect(viewport.scrollTop).toBeCloseTo(245);
  expect(parseFloat(highlight.style.left)).toBeCloseTo(110);
  expect(parseFloat(highlight.style.top)).toBeCloseTo(138.3333);
  expect(parseFloat(highlight.style.width)).toBeCloseTo(40);
  expect(parseFloat(highlight.style.height)).toBeCloseTo(15);
  expect(cell.firstChild).toBe(original);
  expect(cell.textContent).toBe('First value');
  expect(document.activeElement).toBe(input());
});
