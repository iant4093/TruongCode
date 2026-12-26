// @vitest-environment jsdom
import { act, createElement, type ComponentProps } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { CommandPalette } from '../components/CommandPalette';
import { effectiveKeymap } from '../lib/keymap';
import { session } from './fixtures';
import type { WorktreeList } from '../contract';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const here = 'C:/app';
const target = 'D:/开发/app';
const review = 'aaaaaaaa-1111-4111-8111-111111111111';
function listing(): WorktreeList {
  return { review_id: review, repo_root: here, repo_name: 'app', branches: [], worktrees_dir: 'C:/data',
    worktrees: [here, target, 'D:/elsewhere/app', 'E:/app'].map((path, i) => ({
      path, name: 'app', branch: i === 2 ? null : 'topic' + i, head: String(i).repeat(40),
      is_current: !i, is_main: !i, detached: i === 2, prunable: i === 3, locked: i === 1,
    })) };
}
const projects = [here, 'D:/elsewhere/app'].map((path, i) => ({
  path, name: 'app', isCurrent: !i, sessionCount: 1, updatedAt: 1,
}));
const local = session();
const inventory = {
  board: { workspacePath: here, sessions: [local], activeSession: local }, loading: false, error: false,
  source: { workspace_path: here, sessions: [], projects: projects.map(project => ({
    path: project.path, name: project.name, session_count: 1, updated_at: 1,
  })) },
  hidden: [], archived: [], pending: [],
};
const list = vi.fn(async () => listing());
const open = vi.fn(() => true);
const dismiss = vi.fn();
const forbidden = vi.fn();
const files = vi.fn(async () => []);
let host: HTMLDivElement;
let root: Root;
const input = () => host.querySelector<HTMLInputElement>('.palette-search-input')!;
const rows = () => [...host.querySelectorAll<HTMLElement>('#palette-worktrees [role=option]')];
const active = () => document.getElementById(input().getAttribute('aria-activedescendant') ?? '');
const key = (key: string, init?: KeyboardEventInit) => act(async () => {
  document.activeElement?.dispatchEvent(new KeyboardEvent('keydown', { key, ...init, bubbles: true, cancelable: true }));
});
const click = (selector: string) => act(async () => host.querySelector<HTMLElement>(selector)!.click());
const type = (value: string) => act(async () => {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set?.call(input(), value);
  input().dispatchEvent(new Event('input', { bubbles: true }));
});
const render = (extra?: Partial<ComponentProps<typeof CommandPalette>>) => act(async () => root.render(
  createElement(CommandPalette, {
    projects, sessions: [], commands: [], inventory, workspacePath: here, mode: 'quick',
    pickerKeymap: effectiveKeymap({}, false), checkouts: { owner: 1, list, open },
    onOpenProject: forbidden, onOpenFile: forbidden, onCommand: forbidden, onOpenSession: forbidden,
    onPickProjectChat: forbidden, onDismiss: dismiss, searchFiles: files, ...extra,
  }),
));
const original = HTMLElement.prototype.scrollIntoView;
beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  HTMLElement.prototype.scrollIntoView = vi.fn();
  vi.clearAllMocks();
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  HTMLElement.prototype.scrollIntoView = original;
  expect(forbidden).not.toHaveBeenCalled();
  expect(files).not.toHaveBeenCalled();
});

describe('Worktrees in the project switcher', () => {
  it('restores the selected scope, project, text and backward caret range on Back and Escape', async () => {
    await render();
    await click('#quick-switch-projects');
    await type('app');
    const previous = active()?.id;
    input().setSelectionRange(1, 3, 'backward');
    await key('Enter', { ctrlKey: true, repeat: true });
    await key('Enter', { ctrlKey: true, isComposing: true });
    expect(list).not.toHaveBeenCalled();
    await key('Enter', { ctrlKey: true });
    expect(rows()).toHaveLength(4);
    expect(document.activeElement).toBe(input());
    await type('开发');
    expect(rows()).toHaveLength(1);
    await key('Escape');
    expect(input().value).toBe('app');
    expect([input().selectionStart, input().selectionEnd, input().selectionDirection]).toEqual([1, 3, 'backward']);
    expect(active()?.id).toBe(previous);
    expect(host.querySelector('#quick-switch-projects')?.getAttribute('aria-selected')).toBe('true');
    await click('.palette-worktree-action');
    await key('Tab', { shiftKey: true });
    expect(document.activeElement?.getAttribute('aria-label')).toBe('Back to projects');
    await key('Escape');
    expect(input().value).toBe('app');
    expect(document.activeElement).toBe(input());
    expect(dismiss).not.toHaveBeenCalled();
    expect(open).not.toHaveBeenCalled();
    expect(list).toHaveBeenCalledTimes(2);
  });

  it('does not drill another project or a busy, missing, duplicated or mismatched owner', async () => {
    await render();
    await key('ArrowDown');
    expect(host.querySelector('.palette-worktree-action')).toBeNull();
    await key('Enter', { ctrlKey: true });
    await key('ArrowUp');
    for (const props of [
      { projectBlocked: 'Busy' }, { inventory: { ...inventory, loading: true } },
      { checkouts: undefined }, { projects: [projects[0], projects[0]] }, { workspacePath: 'C:/wrong' },
    ]) {
      await render(props);
      await key('Enter', { ctrlKey: true });
      expect(host.querySelector('.palette-worktree-action')).toBeNull();
    }
    expect(list).not.toHaveBeenCalled();
    expect(open).not.toHaveBeenCalled();
  });

  it('requires explicit selection, skips current or missing paths and rechecks exact facts before Open', async () => {
    await render({ pickerKeymap: effectiveKeymap({}, true) });
    await key('Enter', { metaKey: true });
    await key('Enter');
    expect(open).not.toHaveBeenCalled();
    expect(rows()[0].getAttribute('aria-disabled')).toBe('true');
    expect(rows()[3].getAttribute('aria-disabled')).toBe('true');
    await key('End');
    expect(active()?.textContent).toContain('222222222');
    await key('ArrowDown');
    expect(active()?.textContent).toContain(target);
    expect(active()?.textContent).toContain('Locked');
    await key('Enter', { repeat: true });
    await key('Enter', { isComposing: true });
    await key('Enter', { altKey: true });
    expect(list).toHaveBeenCalledTimes(1);
    await key('Enter');
    expect(list).toHaveBeenCalledTimes(2);
    expect(open).toHaveBeenCalledExactlyOnceWith(target, review);
  });

  it('keeps raw errors private and prevents selecting a stale checkout by pointer or keyboard', async () => {
    list.mockRejectedValueOnce(Error('/a/private/folder'));
    await render();
    await click('.palette-project-row [title^="Browse worktrees"]');
    expect(host.textContent).not.toContain('private');
    await click('[aria-label="Refresh worktrees"]');
    expect(rows()).toHaveLength(4);
    const moved = listing();
    moved.worktrees[1].branch = 'other';
    list.mockResolvedValueOnce(moved);
    await act(async () => rows()[1].click());
    expect(rows()).toHaveLength(0);
    expect(host.textContent).toContain('checkouts changed');
    await key('Enter');
    expect(open).not.toHaveBeenCalled();
    await click('[aria-label="Refresh worktrees"]');
    await act(async () => rows()[2].click());
    expect(open).toHaveBeenCalledExactlyOnceWith('D:/elsewhere/app', review);
  });

  it.each(['back', 'generation', 'chat', 'lost focus', 'blocked', 'backdrop'])('revokes late opens after %s', async reason => {
    let complete!: (list: WorktreeList) => void;
    await render();
    await click('.palette-worktree-action');
    list.mockImplementationOnce(() => new Promise(resolve => { complete = resolve; }));
    await key('ArrowDown');
    await key('Enter');
    await key('Enter');
    expect(list).toHaveBeenCalledTimes(2);
    if (reason === 'back') await key('Backspace');
    if (reason === 'generation') await render({ checkouts: { owner: 2, list, open } });
    if (reason === 'chat') await render({ inventory: { ...inventory, board: { ...inventory.board, activeSession: null } } });
    if (reason === 'blocked') { await render({ projectBlocked: 'Busy' }); await render(); }
    if (reason === 'lost focus') await key('Tab');
    if (reason === 'backdrop') {
      await act(async () => { host.querySelector('.palette-backdrop')!.dispatchEvent(new MouseEvent('mousedown', { bubbles: true })); });
      expect(dismiss).toHaveBeenCalledTimes(1);
    }
    await act(async () => complete(listing()));
    if (reason !== 'backdrop') expect(rows()).toHaveLength(0);
    expect(open).not.toHaveBeenCalled();
  });
});
