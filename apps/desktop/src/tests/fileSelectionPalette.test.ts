// @vitest-environment jsdom
import { act, createElement, type ComponentProps } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import type { WorkspaceFileContent } from '../contract';
import { FileViewer } from '../components/FileViewer';
import type { FileTabControls } from '../components/FileTabsBar';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const originalScroll = Element.prototype.scrollIntoView;
const file: WorkspaceFileContent = {
  path: 'src/lines.txt', name: 'lines.txt', dir: 'src', extension: 'txt', language: null,
  size: 44, mtime_ms: 1, truncated: false, binary: false, content: 'outside\r\n  αlpha\r\n\r\n\tbravo',
};
const tabs: FileTabControls = {
  tabs: { workspace: '/work', root: 'chat', active: file.path, paths: [file.path], closed: [] },
  overrides: {}, isMac: false, onNew: vi.fn(), onAction: vi.fn(),
};
const onClose = vi.fn();
const onAdd = vi.fn();
const current = vi.fn(() => true);
const fileContext = {
  onAdd, shortcut: 'F4', matches: (event: KeyboardEvent) => event.key === 'F4',
  commands: { shortcut: 'F2', current, matches: (event: KeyboardEvent) => event.key === 'F2' },
};
let container: HTMLDivElement;
let root: Root;
const get = (selector: string) => container.querySelector<HTMLElement>(selector)!;
const input = () => get('.palette-search-input');
const line = (n: number) => get('[data-line="' + n + '"] button');

beforeEach(() => {
  vi.clearAllMocks();
  current.mockReturnValue(true);
  Element.prototype.scrollIntoView = vi.fn();
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});
afterEach(() => {
  act(() => root.unmount());
  container.remove();
  Element.prototype.scrollIntoView = originalScroll;
});

function render(overrides: Partial<ComponentProps<typeof FileViewer>> = {}) {
  act(() => root.render(createElement(FileViewer, {
    path: file.path, file, tabs, fileContext, loading: false, error: null,
    editors: [], revealLabel: 'Reveal', onClose, onRetry: vi.fn(), onRefresh: async () => null,
    onOpenInEditor: vi.fn(), onReveal: vi.fn(), onOpenFile: vi.fn(), ...overrides,
  })));
}
function key(key: string, init: KeyboardEventInit = {}) {
  const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init });
  act(() => { document.activeElement!.dispatchEvent(event); });
  return event;
}
function select(n = 2) {
  act(() => { line(n).focus(); line(n).click(); });
}

it('keeps viewer controls behind the selection commands and restores focus and native selection', () => {
  render();
  const code = get('.file-viewer-code');
  const selection = document.getSelection()!;
  const first = get('[data-line="2"] code').firstChild!;
  const last = get('[data-line="4"] code').firstChild!;
  act(() => {
    code.focus();
    selection.setBaseAndExtent(last, 2, first, 3);
    document.dispatchEvent(new Event('selectionchange'));
  });
  expect(key('F2').defaultPrevented).toBe(true);
  expect(get('.file-viewer-layer[inert]')).not.toBeNull();
  expect(document.activeElement).toBe(input());
  expect(container.querySelectorAll('.palette-row')).toHaveLength(1);
  expect(get('.palette-row').textContent).toContain('Add selection to chat');
  expect(get('.palette-row').getAttribute('title')).toContain('lines 2–4');
  expect(get('.palette-row').textContent).not.toContain('αlpha');
  selection.removeAllRanges();
  key('F4');
  key('Enter', { isComposing: true });
  key('Enter', { repeat: true });
  key('Tab', { shiftKey: true });
  expect(document.activeElement).toBe(input());
  expect(onAdd).not.toHaveBeenCalled();
  key('Escape');
  expect(onClose).not.toHaveBeenCalled();
  expect(input()).toBeNull();
  expect(document.activeElement).toBe(code);
  expect(selection.anchorNode).toBe(last);
  expect(selection.anchorOffset).toBe(2);
  expect(selection.focusNode).toBe(first);
  expect(selection.focusOffset).toBe(3);
  key('F2');
  key('F2');
  expect(input()).toBeNull();
  key('F2');
  const choice = get('.palette-row');
  act(() => { choice.click(); choice.click(); });
  expect(onAdd).toHaveBeenCalledExactlyOnceWith({
    role: 'file', detail: 'src/lines.txt:2-4', text: '  αlpha\n\n\tbravo', turnId: '', messageId: null,
  });
});

it('requires a real complete selection and keeps other controls, text and IME out of scope', () => {
  render({ file: { ...file, truncated: true } });
  key('F2');
  expect(input()).toBeNull();
  select(4);
  key('F2');
  expect(input()).toBeNull();
  select(3);
  key('F2');
  expect(input()).toBeNull();
  select();
  key('F2', { isComposing: true });
  key('F2', { repeat: true });
  key('F2', { keyCode: 229 });
  expect(input()).toBeNull();
  document.getSelection()!.selectAllChildren(get('.file-viewer-name'));
  key('F2');
  expect(input()).toBeNull();
  document.getSelection()!.removeAllRanges();
  key('f', { ctrlKey: true, code: 'KeyF' });
  expect(document.activeElement).toBe(get('.file-find-bar input'));
  key('F2');
  expect(input()).toBeNull();
  key('Escape');
  select();
  key('F4');
  expect(onAdd).toHaveBeenCalledOnce();
});

it.each(['file', 'tab', 'selection', 'modal', 'owner', 'context'])('drops a pending choice on a changed %s', (reason) => {
  render();
  select();
  key('F2');
  const old = get('.palette-row');
  expect(old).not.toBeNull();
  if (reason === 'selection') select(4);
  else if (reason === 'tab') render({ tabs: { ...tabs, tabs: { ...tabs.tabs, active: 'other.rs' } } });
  else if (reason === 'file') render({ file: { ...file, content: 'outside\nnew text' } });
  else if (reason === 'context') render({ fileContext: undefined });
  else if (reason === 'modal') render({ suspended: true });
  else {
    current.mockReturnValue(false);
    key('Enter');
  }
  expect(input()).toBeNull();
  act(() => old.click());
  expect(onAdd).not.toHaveBeenCalled();
  expect(onClose).not.toHaveBeenCalled();
});
