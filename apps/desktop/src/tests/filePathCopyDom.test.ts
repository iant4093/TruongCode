// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { getContextMenuRequest, hideContextMenu } from '../components/ContextMenu';
import { FilesPanel } from '../components/FilesPanel';
import { QuickOpen } from '../components/QuickOpen';
import { FileViewer } from '../components/FileViewer';
import { listWorkspaceTree, searchWorkspaceFiles, type WorkspaceFileContent } from '../contract';
import { subscribeToasts } from '../lib/toastBus';

vi.mock('../contract', async original => ({
  ...await original<typeof import('../contract')>(),
  listWorkspaceTree: vi.fn(), searchWorkspaceFiles: vi.fn(),
}));
const workspace = 'C:/Local/Work';
const row = { path: 'src/β file.txt', name: 'β file.txt', dir: 'src' };
const full = 'C:\\Local\\Work\\src\\β file.txt';
const tabs = { workspace, root: 'chat', paths: [row.path], active: row.path, closed: ['gone.ts'] };
const source: WorkspaceFileContent = {
  ...row, binary: false, truncated: false, extension: 'txt', language: null, mtime_ms: 12, size: 3, content: 'one',
};
const unexpected = vi.fn();
const shared = { editors: [], revealLabel: 'Reveal', onReveal: unexpected, onOpenInEditor: unexpected };
const notify = vi.fn();
const writeText = vi.fn();
const execCommand = vi.fn();
let root: Root;
let host: HTMLElement;
let current: boolean;
let unsubscribe: () => void;
const scroll = Element.prototype.scrollIntoView;
const clipboard = Object.getOwnPropertyDescriptor(navigator, 'clipboard');
const exec = Object.getOwnPropertyDescriptor(document, 'execCommand');
const element = (selector: string) => host.querySelector<HTMLElement>(selector)!;
const input = () => element('input') as HTMLInputElement;
const advance = () => act(async () => { await vi.advanceTimersByTimeAsync(140); });
const click = (target: HTMLElement) => act(async () => target.click());
const actions = () => getContextMenuRequest()!.sections.flatMap(section => section.items);
const pathAction = (kind = 'full') => actions().find(a => a.id === 'copy-' + kind + '-path')!;
const invoke = async (action = pathAction()) => {
  await act(async () => { hideContextMenu(); await action.onSelect(); });
};
const menuKey = async (el: HTMLElement, init: KeyboardEventInit = { key: 'F10', shiftKey: true }) => {
  const event = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, ...init });
  await act(async () => { el.focus(); el.dispatchEvent(event); });
  return event.defaultPrevented;
};
const menu = (el: HTMLElement) => act(async () => {
  el.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
});
const filter = async (value: string) => {
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input(), value);
    input().dispatchEvent(new Event('input', { bubbles: true }));
  });
  await advance();
};

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.useFakeTimers();
  Element.prototype.scrollIntoView = vi.fn();
  current = true;
  notify.mockReset();
  unexpected.mockReset();
  unsubscribe = subscribeToasts(notify);
  writeText.mockReset().mockResolvedValue(undefined);
  execCommand.mockReset().mockReturnValue(true);
  vi.mocked(listWorkspaceTree).mockReset().mockResolvedValue({ files: [row], limit: 2000, truncated: false });
  vi.mocked(searchWorkspaceFiles).mockReset().mockResolvedValue([row]);
  Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText } });
  Object.defineProperty(document, 'execCommand', { configurable: true, value: execCommand });
  host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
});
afterEach(() => {
  unsubscribe();
  act(() => { hideContextMenu(); root.unmount(); });
  host.remove();
  Element.prototype.scrollIntoView = scroll;
  if (clipboard) Object.defineProperty(navigator, 'clipboard', clipboard);
  else Reflect.deleteProperty(navigator, 'clipboard');
  if (exec) Object.defineProperty(document, 'execCommand', exec);
  else Reflect.deleteProperty(document, 'execCommand');
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  expect(unexpected).not.toHaveBeenCalled();
});

const files = (watchTick = 0, workspacePath = workspace, open = true) => act(async () => {
  root.render(createElement(FilesPanel, {
    ...shared, open, workspacePath, watchTick, activePath: null, onClose: unexpected,
    onOpenFile: unexpected, canCopyPath: () => current,
  }));
});
const quick = (watchTick = 0, workspacePath = workspace) => act(async () => {
  root.render(createElement(QuickOpen, {
    ...shared, watchTick, tabs: { ...tabs, workspace: workspacePath }, onDismiss: unexpected,
    recentFiles: [{ path: 'stale', name: 'stale', dir: '' }], onChoose: unexpected, canCopyPath: () => current,
  }));
});
const viewer = (file = source, suspended = false) => act(async () => {
  root.render(createElement(FileViewer, {
    ...shared, path: row.path, file, suspended, loading: false, error: null,
    currentFile: () => current, onClose: unexpected, onRetry: unexpected,
    onRefresh: unexpected, onOpenFile: unexpected,
    tabs: { tabs, isMac: false, overrides: {}, onAction: unexpected, onNew: unexpected },
  }));
});

it('offers both actions on directories, real rows and filtered files with no extra listing or read', async () => {
  await files();
  const folder = element('[data-tree-kind=directory]');
  expect(folder.getAttribute('aria-keyshortcuts')).toContain('Shift+F10');
  await menuKey(folder, { key: 'F10', shiftKey: true, isComposing: true });
  await menuKey(folder, { key: 'ContextMenu', repeat: true });
  expect(getContextMenuRequest()).toBeNull();
  expect(await menuKey(folder)).toBe(true);
  await invoke();
  expect(writeText).toHaveBeenLastCalledWith('C:\\Local\\Work\\src');
  expect(document.activeElement).toBe(folder);
  await click(folder);
  const leaf = element('[data-tree-kind=file]');
  await menu(leaf);
  expect(pathAction().label).toBe('Copy full path');
  await invoke(pathAction('relative'));
  expect(document.activeElement).toBe(leaf);
  expect(writeText).toHaveBeenLastCalledWith(row.path);
  await filter('β');
  expect(await menuKey(input(), { key: 'ContextMenu' })).toBe(true);
  await invoke();
  expect(writeText).toHaveBeenLastCalledWith(full);
  expect(document.activeElement).toBe(input());
  expect(input().value).toBe('β');
  expect(listWorkspaceTree).toHaveBeenCalledOnce();
  expect(searchWorkspaceFiles).toHaveBeenCalledExactlyOnceWith('β', 50, {
    expectedWorkspace: workspace, request: { consumer: expect.any(String), sequence: 1 },
  });
  expect(notify.mock.calls).toEqual(Array(3).fill(['success', 'Path copied.']));
});

it.each(['hidden', 'workspace', 'watch', 'filter', 'owner'])('ignores a stale Files menu after %s', async change => {
  await files();
  if (change === 'filter') await filter('β');
  await menu(element(change === 'filter' ? '[role=option]' : '[role=treeitem]'));
  const action = pathAction();
  act(() => hideContextMenu());
  if (change === 'hidden') { await files(0, workspace, false); await files(); }
  if (change === 'workspace') { await files(0, '/else'); await files(); }
  if (change === 'watch') await files(1);
  if (change === 'filter') { await filter('other'); await filter('β'); }
  if (change === 'owner') current = false;
  await invoke(action);
  expect(writeText).not.toHaveBeenCalled();
  expect(notify).not.toHaveBeenCalled();
});

it('keeps Quick Open on the chosen file and line and excludes stale suggestions and switched roots', async () => {
  await quick();
  await advance();
  await menuKey(input());
  expect(pathAction()).toBeUndefined();
  act(() => hideContextMenu());
  await filter('β:24');
  await menuKey(input());
  await invoke();
  expect(writeText).toHaveBeenCalledExactlyOnceWith(full);
  expect(input().value).toBe('β:24');
  expect(document.activeElement).toBe(input());
  await menu(element('[role=option]'));
  const stale = pathAction();
  act(() => hideContextMenu());
  await quick(0, '/different');
  await advance();
  await invoke(stale);
  expect(writeText).toHaveBeenCalledOnce();
  await menuKey(input(), { key: 'Tab', ctrlKey: true });
  await menuKey(input());
  expect(pathAction()).toBeUndefined();
});

it('rejects a stale clipboard fallback and preserves the new workspace focus', async () => {
  let reject!: () => void;
  writeText.mockReturnValueOnce(new Promise((_, fail) => { reject = fail; }));
  await quick();
  await advance();
  await menu(element('[data-path="src/β file.txt"]'));
  const old = pathAction();
  act(() => hideContextMenu());
  const pending = old.onSelect();
  expect(writeText).toHaveBeenCalledExactlyOnceWith(full);
  await quick(1);
  await advance();
  const target = element('.quick-open-scopes button');
  target.focus();
  reject();
  await pending;
  expect(execCommand).not.toHaveBeenCalled();
  expect(notify).not.toHaveBeenCalled();
  expect(document.activeElement).toBe(target);
});

it('preserves the viewer relative button, restores fallback focus, and guards the full path menu', async () => {
  await viewer();
  writeText.mockRejectedValueOnce(new Error('synthetic'));
  // jsdom sets selection offsets without focusing the fallback textarea.
  const select = HTMLTextAreaElement.prototype.select;
  vi.spyOn(HTMLTextAreaElement.prototype, 'select').mockImplementationOnce(function (this: HTMLTextAreaElement) {
    this.focus();
    select.call(this);
  });
  execCommand.mockImplementationOnce(() => {
    const active = document.activeElement as HTMLTextAreaElement;
    expect(active.value).toBe(row.path);
    expect(active.value.slice(active.selectionStart, active.selectionEnd)).toBe(row.path);
    return true;
  });
  const button = element('.file-viewer-copy');
  await click(button);
  expect(execCommand).toHaveBeenCalledExactlyOnceWith('copy');
  expect(writeText).toHaveBeenCalledExactlyOnceWith(row.path);
  expect(button.textContent).toBe('Copied');
  expect(document.activeElement).toBe(button);
  await click(element('[data-open-in-menu]'));
  await invoke();
  expect(writeText).toHaveBeenLastCalledWith(full);
  expect(writeText).toHaveBeenCalledTimes(2);
  await click(element('[data-open-in-menu]'));
  const old = pathAction();
  await viewer({ ...source, content: 'new' });
  await invoke(old);
  expect(writeText).toHaveBeenCalledTimes(2);
  expect(button.textContent).toBe('Copy path');
  await viewer({ ...source, name: 'elsewhere' });
  expect(button.hasAttribute('disabled')).toBe(true);
});

it('keeps raw clipboard failures private and never falls back after the viewer loses ownership', async () => {
  await viewer();
  writeText.mockRejectedValue(new Error('C:/Private/dir/secret'));
  execCommand.mockReturnValue(false);
  await click(element('.file-viewer-copy'));
  expect(notify).toHaveBeenCalledExactlyOnceWith('error', 'Could not copy the path.');
  current = false;
  await click(element('.file-viewer-copy'));
  expect(writeText).toHaveBeenCalledOnce();
  expect(execCommand).toHaveBeenCalledOnce();
});

it('allows only the new menu to finish after a later copy supersedes a slow clipboard reply', async () => {
  let reject!: () => void;
  writeText.mockReturnValueOnce(new Promise((_, fail) => { reject = fail; }));
  await files();
  const folder = element('[data-tree-kind=directory]');
  await menuKey(folder);
  const old = pathAction();
  act(() => hideContextMenu());
  const pending = old.onSelect();
  await menuKey(folder);
  await invoke(pathAction('relative'));
  await invoke(old);
  reject();
  await pending;
  expect(writeText).toHaveBeenCalledTimes(2);
  expect(writeText).toHaveBeenLastCalledWith('src');
  expect(execCommand).not.toHaveBeenCalled();
  expect(notify).toHaveBeenCalledExactlyOnceWith('success', 'Path copied.');
});

it('omits actions on normalized or mislabeled entries even if the tree displays them', async () => {
  vi.mocked(listWorkspaceTree).mockResolvedValue({
    files: [{ path: './src//root', name: 'root', dir: 'src' }, { ...row, name: 'decoy' }],
    limit: 2000, truncated: false,
  });
  await files();
  const folder = element('[data-tree-kind=directory]');
  await menu(folder);
  expect(pathAction()).toBeUndefined();
  act(() => hideContextMenu());
  await click(folder);
  await menu(element('[data-tree-kind=file]'));
  expect(pathAction()).toBeUndefined();
  expect(writeText).not.toHaveBeenCalled();
});
