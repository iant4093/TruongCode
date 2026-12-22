// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { FilesPanel } from '../components/FilesPanel';
import { getContextMenuRequest, hideContextMenu } from '../components/ContextMenu';
import { listWorkspaceTree, searchWorkspaceFiles, type WorkspaceTreeListing } from '../contract';
import { treeGitStatus } from '../lib/fileTreeGit';

vi.mock('../contract', async (original) => ({
  ...await original<typeof import('../contract')>(), listWorkspaceTree: vi.fn(), searchWorkspaceFiles: vi.fn(),
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const ticket = '11111111-1111-4111-8111-111111111111';
const replaced = '22222222-2222-4222-8222-222222222222';
const workspace = 'C:/Work/App';
const file = (path: string) => ({
  path, name: path.slice(path.lastIndexOf('/') + 1),
  dir: path.includes('/') ? path.slice(0, path.lastIndexOf('/')) : '',
});
const listing: WorkspaceTreeListing = {
  files: ['added.txt', 'conflict.txt', 'src/changed.ts', 'untracked'].map(file),
  limit: 2000, truncated: false, git_ticket: ticket,
};
const result: WorkspaceTreeListing = {
  ...listing, git_status: { changes: [[0, 'A '], [1, 'UU'], [2, 'MM'], [3, '??']], partial: false },
};
const list = vi.mocked(listWorkspaceTree);
const openFile = vi.fn();
const reviewFile = vi.fn();
let root: Root;
let node: HTMLDivElement;

beforeEach(() => {
  vi.useFakeTimers();
  Element.prototype.scrollIntoView = vi.fn();
  list.mockReset().mockImplementation(async (_limit, _root, token) => token ? result : listing);
  vi.mocked(searchWorkspaceFiles).mockReset();
  node = document.createElement('div');
  document.body.append(node);
  root = createRoot(node);
});
afterEach(() => {
  hideContextMenu();
  act(() => root.unmount());
  node.remove();
  vi.clearAllMocks();
  vi.useRealTimers();
});

async function render(scope = 'thread/build', tick = 0, open = true, path = workspace) {
  await act(async () => {
    root.render(createElement(FilesPanel, {
      open, workspacePath: path, watchTick: tick, statusScope: scope, activePath: null,
      editors: [], revealLabel: 'Reveal', onClose: vi.fn(), onOpenFile: openFile, onReviewFile: reviewFile,
      onOpenInEditor: vi.fn(), onReveal: vi.fn(),
    }));
  });
}
const toggle = () => node.querySelector<HTMLButtonElement>('[aria-label="Show Git status"]')!;
const click = async (el = toggle()) => { await act(async () => { el.click(); }); };
const row = (path: string) => node.querySelector<HTMLElement>('[data-tree-path="' + path + '"]')!;
const summary = () => node.querySelector('.files-git-summary')?.textContent;
function hold() {
  let resolve!: (v: WorkspaceTreeListing) => void;
  list.mockReturnValueOnce(new Promise<WorkspaceTreeListing>(done => { resolve = done; }));
  return async () => { await act(async () => { resolve(result); }); };
}

it('opts in only with the visible listing ticket and labels changed folders and filtered paths', async () => {
  await render();
  expect(list).toHaveBeenLastCalledWith(2000, workspace, undefined);
  expect(toggle().getAttribute('aria-pressed')).toBe('false');
  expect(node.querySelector('.files-git-mark')).toBeNull();
  await click();
  expect(toggle().getAttribute('aria-pressed')).toBe('true');
  expect(list).toHaveBeenLastCalledWith(2000, workspace, ticket);
  expect(summary()).toContain('4 changed files');
  expect(row('added.txt').getAttribute('aria-label')).toBe('added.txt, Added, staged');
  expect(row('conflict.txt').querySelector('.files-git-mark')?.textContent).toBe('!');
  expect(row('untracked').getAttribute('aria-label')).toBe('untracked, Untracked');
  expect(row('src').getAttribute('aria-label')).toBe('src, Contains Git changes');
  await act(async () => { row('src').click(); });
  expect(row('src/changed.ts').getAttribute('aria-label')).toBe('src/changed.ts, Modified, staged and unstaged');
  expect(row('src/changed.ts').querySelector('.files-git-mark')?.getAttribute('aria-hidden')).toBe('true');
  vi.mocked(searchWorkspaceFiles).mockResolvedValue([file('src/changed.ts'), file('other/changed.ts')]);
  const input = node.querySelector('input')!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, 'changed');
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
  await act(async () => { await vi.advanceTimersByTimeAsync(200); });
  const results = node.querySelectorAll('[role="option"]');
  expect(results[0]!.getAttribute('aria-label')).toBe('src/changed.ts, Modified, staged and unstaged');
  expect(results[1]!.getAttribute('aria-label')).toBe('other/changed.ts');
  expect(results[1]!.querySelector('.files-git-mark')).toBeNull();
  await click();
  expect(node.querySelector('.files-git-mark')).toBeNull();
  expect(openFile).not.toHaveBeenCalled();
  expect(list).toHaveBeenCalledTimes(3);
});

it('coalesces watcher refreshes and never schedules a second status call after the pane hides', async () => {
  await render();
  const finish = hold();
  await click();
  await render(undefined, 1);
  await render(undefined, 2);
  expect(list).toHaveBeenCalledTimes(2);
  expect(summary()).toContain('Checking');
  await finish();
  expect(list).toHaveBeenCalledTimes(3);
  expect(summary()).toContain('4 changed files');
  const late = hold();
  await render(undefined, 3);
  expect(node.querySelector('.files-git-mark')).toBeNull();
  await render(undefined, 4);
  await render(undefined, 5, false);
  await late();
  expect(list).toHaveBeenCalledTimes(4);
  expect(node.querySelector('.files-git-mark')).toBeNull();
  expect(summary()).toBeUndefined();
});

it('discards old results on disable, chat, agent, workspace and A to B to A changes', async () => {
  await render();
  for (const change of [
    async () => click(),
    async () => render('other/build'),
    async () => render('thread/plan'),
    async () => render(undefined, 0, true, '/other'),
  ]) {
    const finish = hold();
    await click();
    expect(list).toHaveBeenLastCalledWith(2000, workspace, ticket);
    await change();
    await render();
    await finish();
    expect(toggle().getAttribute('aria-pressed')).toBe('false');
    expect(node.querySelector('.files-git-mark')).toBeNull();
    expect(summary()).toBeUndefined();
  }
  await click();
  expect(node.querySelector('.files-git-mark')).not.toBeNull();
  await render('thread/plan');
  expect(node.querySelector('.files-git-mark')).toBeNull();
});

it('distinguishes partial, unavailable and empty results without switching to a newly returned owner', async () => {
  await render();
  list.mockResolvedValueOnce({ ...result, truncated: true });
  await click();
  expect(summary()).toContain('Partial Git status');
  list.mockResolvedValueOnce({ ...result, git_status: { changes: [], partial: true } });
  await render(undefined, 1);
  expect(summary()).toContain('Partial Git status');
  list.mockResolvedValueOnce({ ...result, git_status: { changes: [], partial: false } });
  await render(undefined, 2);
  expect(summary()).toBe('No Git changes in listed files');
  list.mockResolvedValueOnce({ ...result, git_ticket: replaced });
  await render(undefined, 3);
  expect(summary()).toContain('unavailable');
  expect(node.querySelector('.files-git-mark')).toBeNull();
  await render(undefined, 4);
  await render(undefined, 5);
  expect(list.mock.calls.slice(-2).map(args => args[2])).toEqual([undefined, undefined]);
  expect(summary()).toContain('unavailable');
  await click();
  await click();
  expect(list).toHaveBeenLastCalledWith(2000, workspace, ticket);
  expect(summary()).toContain('4 changed files');
  list.mockRejectedValueOnce(new Error('PRIVATE Git stderr'));
  await render(undefined, 6);
  expect(node.textContent).not.toContain('PRIVATE');
  expect(node.querySelector('.files-git-mark')).toBeNull();
  expect(node.querySelector('[role="alert"]')).not.toBeNull();
});

it('rejects malformed badges and associates status only with exact visible entries', () => {
  for (const changes of [
    [[-1, ' M']], [[4, ' M']], [[0, '??'], [0, 'UU']], [[1.5, ' M']],
    [[0, 'R ']], [[0, 'fake']], [[0, '??', 'extra']], [null], 'bad',
  ]) {
    const malformed = { ...listing, git_status: { changes, partial: false } } as unknown as WorkspaceTreeListing;
    expect(treeGitStatus(malformed, ticket)).toBeNull();
  }
  const duplicates = { ...result, files: [...listing.files, listing.files[0]!] };
  expect(treeGitStatus(duplicates, ticket)).toBeNull();
  expect(treeGitStatus(result, 'bad')).toBeNull();
  expect(treeGitStatus(result, replaced)).toBeNull();
  expect(treeGitStatus(result)).toBeNull();
  for (const path of ['.hidden', '../outside', '/private', 'C:/other', 'src/.private/file']) {
    expect(treeGitStatus({ ...result, files: [file(path), ...listing.files.slice(1)] }, ticket)).toBeNull();
  }
});

it('discloses shared Git metadata before the single status action and preserves it for ordinary refresh', async () => {
  list.mockImplementation(async (_limit, _root, token) => ({
    ...(token ? result : listing), git_scope: 'managed',
  }));
  await render();
  expect(toggle().getAttribute('aria-describedby')).toBe('files-git-scope');
  expect(summary()).toContain('shared Git metadata');
  expect(toggle().title).toContain('shared project');
  expect(list.mock.calls.map(args => args[2])).toEqual([undefined]);
  await click();
  expect(summary()).toContain('4 changed files');
  await render(undefined, 1);
  expect(list.mock.calls.map(args => args[2])).toEqual([undefined, ticket, ticket]);
  expect(summary()).toContain('4 changed files');
  await render('different/build');
  expect(toggle().getAttribute('aria-pressed')).toBe('false');
  expect(summary()).toContain('shared Git metadata');
  expect(list).toHaveBeenLastCalledWith(2000, workspace, undefined);
});

it('never accepts a broader, malformed or undisclosed shared status reply', async () => {
  await render();
  list.mockResolvedValueOnce({ ...result, git_scope: 'managed' });
  await click();
  expect(node.querySelector('.files-git-mark')).toBeNull();
  expect(summary()).toContain('unavailable');
  await render(undefined, 1);
  expect(list).toHaveBeenLastCalledWith(2000, workspace, undefined);
  list.mockResolvedValueOnce({ ...listing, git_scope: 'untrusted' } as unknown as WorkspaceTreeListing);
  await click();
  await click();
  expect(list).toHaveBeenLastCalledWith(2000, workspace, undefined);
  expect(node.querySelector('.files-git-mark')).toBeNull();
});

it('gives a neutral refresh instruction for an unverified linked checkout and retires the ticket', async () => {
  await render();
  list.mockResolvedValueOnce({ ...result, git_scope: 'refresh' });
  await click();
  expect(summary()).toContain('Refresh Worktrees');
  expect(node.querySelector('.files-git-mark')).toBeNull();
  list.mockResolvedValueOnce({ ...listing, git_scope: 'managed' });
  await render(undefined, 1);
  expect(list).toHaveBeenLastCalledWith(2000, workspace, undefined);
  expect(node.querySelector('.files-git-mark')).toBeNull();
  expect(summary()).toContain('unavailable');
});


function reviewMenu(target: HTMLElement) {
  const key = new KeyboardEvent('keydown', { key: 'F10', shiftKey: true, bubbles: true, cancelable: true });
  act(() => { target.dispatchEvent(key); });
  return getContextMenuRequest()?.sections.flatMap(s => s.items).find(i => i.id === 'file-review');
}

it('offers review only for a changed file and drops actions from a retired listing', async () => {
  await render();
  expect(reviewMenu(row('added.txt'))).toBeUndefined();
  await click();
  expect(reviewMenu(row('src'))).toBeUndefined();
  const selected = row('added.txt');
  expect(selected.getAttribute('aria-keyshortcuts')).toContain('Shift+F10');
  const item = reviewMenu(selected);
  expect(item?.label).toBe('Review uncommitted change');
  hideContextMenu();
  await render(undefined, 1);
  await item?.onSelect();
  expect(reviewFile).not.toHaveBeenCalled();
  act(() => { selected.querySelector<HTMLElement>('[data-files-review]')!.click(); });
  expect(reviewFile).toHaveBeenCalledWith({
    expectedWorkspace: workspace, statusTicket: ticket, path: 'added.txt',
  }, selected);
  expect(openFile).not.toHaveBeenCalled();
  await act(async () => { selected.click(); });
  expect(openFile).toHaveBeenCalledWith('added.txt');
  expect(reviewFile).toHaveBeenCalledTimes(1);
  const stale = reviewMenu(selected);
  hideContextMenu();
  await render('next/build');
  await stale?.onSelect();
  expect(reviewFile).toHaveBeenCalledTimes(1);
});

it('keeps plain Enter and IME independent from the menu key on status rows', async () => {
  await render();
  await click();
  const selected = row('added.txt');
  act(() => { selected.focus(); });
  for (const init of [{ isComposing: true }, { keyCode: 229 }, { repeat: true }, { ctrlKey: true }]) {
    act(() => { selected.dispatchEvent(new KeyboardEvent('keydown', {
      key: 'F10', shiftKey: true, ...init, bubbles: true, cancelable: true,
    })); });
    expect(getContextMenuRequest()).toBeNull();
  }
  act(() => { selected.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })); });
  expect(openFile).toHaveBeenCalledWith('added.txt');
  expect(reviewFile).not.toHaveBeenCalled();
});
