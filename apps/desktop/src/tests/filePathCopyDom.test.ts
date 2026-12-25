// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { ContextMenuHost, getContextMenuRequest, hideContextMenu } from '../components/ContextMenu';
import { FilesPanel } from '../components/FilesPanel';
import { QuickOpen } from '../components/QuickOpen';
import { FileViewer } from '../components/FileViewer';
import { listWorkspaceTree, saveWorkspaceCopy, searchWorkspaceFiles, type WorkspaceFileContent } from '../contract';
import { subscribeToasts } from '../lib/toastBus';

vi.mock('../contract', async original => ({
  ...await original<typeof import('../contract')>(),
  listWorkspaceTree: vi.fn(), searchWorkspaceFiles: vi.fn(), saveWorkspaceCopy: vi.fn(),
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
let menuRoot: Root | undefined;
let menuHost: HTMLElement | undefined;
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
  vi.mocked(saveWorkspaceCopy).mockReset().mockResolvedValue(true);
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
  act(() => { hideContextMenu(); menuRoot?.unmount(); root.unmount(); });
  menuHost?.remove();
  menuHost = menuRoot = undefined;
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
const viewer = (file = source, suspended = false, expectedWorkspace = workspace) => act(async () => {
  root.render(createElement(FileViewer, {
    ...shared, path: file.path, file, suspended, expectedWorkspace, loading: false, error: null,
    currentFile: () => current, onClose: unexpected, onRetry: unexpected,
    onRefresh: unexpected, onOpenFile: unexpected,
    tabs: { tabs: { ...tabs, paths: [file.path], active: file.path }, isMac: false, overrides: {}, onAction: unexpected, onNew: unexpected },
  }));
});

const more = () => element('[data-open-in-menu]');
const contentItem = () => document.querySelector<HTMLElement>('#file-viewer-open-in-menu [data-menu-item=copy-file-contents]');
const contentMenu = async () => {
  if (!menuRoot) {
    menuHost = document.createElement('div');
    document.body.appendChild(menuHost);
    menuRoot = createRoot(menuHost);
    act(() => { menuRoot?.render(createElement(ContextMenuHost, {})); });
  }
  await click(more());
};
const withText = (content: string) => ({ ...source, content, size: new TextEncoder().encode(content).length });

const ticket = '8b99ae5b-05ff-4afa-b8d2-4c65461d1dc2';
const downloadable = { ...source, copy_ticket: ticket };
const saveItem = () => document.querySelector<HTMLElement>('#file-viewer-open-in-menu [data-menu-item=save-file-copy]');

it.each([
  { ...downloadable, binary: true, content: '' },
  { ...downloadable, truncated: true, size: 600000 },
  { ...downloadable, content: '', size: 0 },
  downloadable,
])('saves a local copy via the native ticket only for size $size and binary=$binary', async (file) => {
  await viewer(file);
  await contentMenu();
  const save = saveItem()!;
  expect(save.textContent).toContain('Save a copy');
  expect(await menuKey(document.activeElement as HTMLElement, { key: 'End' })).toBe(true);
  expect(document.activeElement).toBe(save);
  const entry = actions().find(item => item.id === 'save-file-copy')!;
  await click(save);
  await entry.onSelect();
  expect(saveWorkspaceCopy).toHaveBeenCalledExactlyOnceWith(ticket);
  expect(document.activeElement).toBe(more());
  expect(writeText).not.toHaveBeenCalled();
  expect(notify).toHaveBeenCalledExactlyOnceWith('success', 'File copy saved.');
});

it.each([source, { ...downloadable, copy_ticket: 'file-name-as-ticket' }, { ...downloadable, size: NaN }])(
  'does not offer to save a copy with an incomplete snapshot', async (file) => {
    await viewer(file);
    await contentMenu();
    expect(saveItem()).toBeNull();
    expect(saveWorkspaceCopy).not.toHaveBeenCalled();
  },
);

it('rejects an old menu for the same file and suppresses late replies across tab changes', async () => {
  await viewer(downloadable);
  await contentMenu();
  const old = actions().find(item => item.id === 'save-file-copy')!;
  await viewer({ ...downloadable });
  await invoke(old);
  expect(saveWorkspaceCopy).not.toHaveBeenCalled();

  let finish!: (ok: boolean) => void;
  vi.mocked(saveWorkspaceCopy).mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  await contentMenu();
  await click(saveItem()!);
  expect(saveWorkspaceCopy).toHaveBeenCalledExactlyOnceWith(ticket);
  await contentMenu();
  expect(actions().find(item => item.id === 'save-file-copy')?.enabled).toBe(false);
  act(() => hideContextMenu());
  current = false;
  await act(async () => finish(true));
  expect(notify).not.toHaveBeenCalled();
  expect(writeText).not.toHaveBeenCalled();
});

it('keeps cancellation quiet and never exposes paths from native errors', async () => {
  await viewer(downloadable);
  vi.mocked(saveWorkspaceCopy).mockResolvedValueOnce(false).mockRejectedValueOnce(new Error('file /private/path.txt'));
  await contentMenu();
  await click(saveItem()!);
  expect(notify).not.toHaveBeenCalled();
  expect(document.activeElement).toBe(more());
  await contentMenu();
  await click(saveItem()!);
  expect(notify).toHaveBeenCalledExactlyOnceWith('error', 'Could not save a copy. Refresh the file and try again.');
  expect(document.activeElement).toBe(more());
});

it('copies the full loaded text exactly once, preserving a backwards selection and the path actions', async () => {
  const text = 'sample 🌒\r\nsecond line  \r\n';
  await viewer(withText(text));
  const line = element('[data-line="1"] .file-viewer-text').firstChild!;
  const selection = document.getSelection()!;
  selection.setBaseAndExtent(line, 4, line, 1);
  const before = selection.toString();
  expect(before).toBe('amp');
  expect(more().getAttribute('aria-label')).toBe('More file actions');
  await contentMenu();
  expect(contentItem()?.textContent).toContain('Copy file contents');
  expect(document.querySelector('[data-context-menu]')?.textContent).not.toContain('sample');
  expect(pathAction('relative')).toBeDefined();
  expect(pathAction('full')).toBeDefined();
  const saved = actions().find(item => item.id === 'copy-file-contents')!;
  selection.removeAllRanges();
  await click(contentItem()!);
  await invoke(saved);
  expect(writeText).toHaveBeenCalledExactlyOnceWith(text);
  expect(execCommand).not.toHaveBeenCalled();
  expect(notify.mock.calls).toEqual([['success', 'File contents copied.']]);
  expect(document.activeElement).toBe(more());
  expect(selection.toString()).toBe(before);
  expect([selection.anchorOffset, selection.focusOffset]).toEqual([4, 1]);
  expect(listWorkspaceTree).not.toHaveBeenCalled();
  expect(searchWorkspaceFiles).not.toHaveBeenCalled();
});

it('copies raw Markdown source via keyboard from preview mode', async () => {
  const text = '# Hello\n\n**visible** <!-- comment -->\n';
  await viewer({ ...withText(text), path: 'src/readme.md', name: 'readme.md', extension: 'md' });
  await contentMenu();
  expect(contentItem()?.textContent).toContain('Copy source text');
  expect(await menuKey(document.activeElement as HTMLElement, { key: 'End' })).toBe(true);
  expect(document.activeElement).toBe(contentItem());
  // jsdom does not synthesize a button click from Enter.
  await click(contentItem()!);
  expect(writeText).toHaveBeenCalledExactlyOnceWith(text);
  expect(document.activeElement).toBe(more());
});

it.each(['binary', 'truncated', 'size', 'suspended', 'owner', 'workspace', 'empty'])(
  'never offers source from an incomplete or unavailable file (%s)', async mode => {
    const file = mode === 'empty' ? withText('') : {
      ...source, binary: mode === 'binary', truncated: mode === 'truncated', size: mode === 'size' ? 4 : 3,
    };
    if (mode === 'owner') current = false;
    await viewer(file, mode === 'suspended', mode === 'workspace' ? 'D:/else' : workspace);
    if (more()) await contentMenu();
    expect(contentItem()).toBeNull();
    expect(writeText).not.toHaveBeenCalled();
    expect(execCommand).not.toHaveBeenCalled();
  },
);

it('withholds a dismissed menu and a menu for an older text snapshot with the same metadata', async () => {
  await viewer();
  await contentMenu();
  const old = actions().find(item => item.id === 'copy-file-contents')!;
  await menuKey(contentItem()!, { key: 'Escape' });
  await invoke(old);
  await contentMenu();
  const oldItem = contentItem()!;
  await viewer(withText('two'));
  await click(oldItem);
  expect(writeText).not.toHaveBeenCalled();
  expect(execCommand).not.toHaveBeenCalled();
  expect(notify).not.toHaveBeenCalled();
});

it.each(['owner', 'focus', 'refresh'])('cancels a late fallback when the viewer changes (%s)', async mode => {
  let reject!: () => void;
  writeText.mockReturnValueOnce(new Promise((_, fail) => { reject = fail; }));
  await viewer();
  await contentMenu();
  await click(contentItem()!);
  expect(writeText).toHaveBeenCalledExactlyOnceWith('one');
  if (mode === 'owner') current = false;
  if (mode === 'focus') element('.file-viewer-copy').focus();
  if (mode === 'refresh') await viewer(withText('two'));
  const active = document.activeElement;
  await act(async () => { reject(); });
  expect(document.activeElement).toBe(active);
  expect(execCommand).not.toHaveBeenCalled();
  expect(notify).not.toHaveBeenCalled();
});

it('keeps the source and all failure details private if a fallback would rewrite CRLF', async () => {
  const text = 'private text\r\n';
  writeText.mockRejectedValue(new Error('C:/Private/dir/secret'));
  await viewer(withText(text));
  await contentMenu();
  await click(contentItem()!);
  expect(writeText).toHaveBeenCalledExactlyOnceWith(text);
  expect(execCommand).not.toHaveBeenCalled();
  expect(document.activeElement).toBe(more());
  expect(notify.mock.calls).toEqual([['error', 'Could not copy the full file contents.']]);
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
  const reveal = actions().find(item => item.id === 'file-reveal' || item.id === 'reveal');
  expect(reveal).toBeDefined();
  act(() => hideContextMenu());
  if (change === 'hidden') { await files(0, workspace, false); await files(); }
  if (change === 'workspace') { await files(0, '/else'); await files(); }
  if (change === 'watch') await files(1);
  if (change === 'filter') { await filter('other'); await filter('β'); }
  if (change === 'owner') current = false;
  await invoke(action);
  await invoke(reveal!);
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
