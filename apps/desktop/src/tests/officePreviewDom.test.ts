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

async function show(file: WorkspaceFileContent, owner = 'chat-a', workspace = 'workspace', seq = 0, active = file.path) {
  await act(async () => {
    root.render(createElement(FileViewer, {
      path: file.path, file, loading: false, error: null, editors: [], revealLabel: 'Reveal',
      position: { mode: 'source', top: 0, left: 0 }, onClose: close, onRetry: vi.fn(), onRefresh: refresh,
      onOpenInEditor: external, onReveal: external, onOpenFile: external,
      watchEvent: { seq, kind: 'changed' },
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
  expect(container.querySelector('[data-file-view-mode],.file-find-toggle,.office-navigation')).toBeNull();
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
