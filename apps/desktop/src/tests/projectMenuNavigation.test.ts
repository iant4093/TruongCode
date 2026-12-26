// @vitest-environment jsdom
import { act, createElement, type ComponentProps } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { ProjectMenu } from '../components/ProjectMenu';
import { WorktreeMenu } from '../components/WorktreeMenu';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const projects = ['Alpha', 'Bravo', 'Birch', 'Oak', 'Bedrock', 'River'].map((name, i) => ({
  name, path: 'C:/work/' + name, updated_at: 100 - i, session_count: 1,
}));
const list = {
  repo_root: projects[0].path, repo_name: 'Alpha', worktrees_dir: 'C:/work', branches: ['main', 'other'],
  worktrees: projects.map(({ name, path }, i) => ({
    name, path, branch: name, head: null, is_main: !i, is_current: !i, detached: false, locked: false, prunable: i === 1,
  })),
};
let container: HTMLDivElement;
let root: Root;
let anchor: HTMLButtonElement;
const select = vi.fn();

beforeEach(() => {
  container = document.createElement('div');
  anchor = document.createElement('button');
  document.body.append(container, anchor);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  anchor.remove();
  vi.restoreAllMocks();
  select.mockReset();
});

function menu(overrides: Partial<ComponentProps<typeof ProjectMenu>> = {}) {
  act(() => root.render(createElement(ProjectMenu, {
    anchor, projects, currentPath: projects[0].path, locked: false, onSelect: select, onClose: vi.fn(),
    onOpenFolder: vi.fn(), onOpenWorktrees: vi.fn(), onSelectAll: vi.fn(), scope: 'all',
    projectNames: new Map([[projects[5].path, 'École']]), ...overrides,
  })));
  return document.querySelector<HTMLElement>('#project-menu')!;
}

function checkouts(overrides: Partial<ComponentProps<typeof WorktreeMenu>> = {}) {
  act(() => root.render(createElement(WorktreeMenu, {
    anchor, list, loading: false, error: null, busy: null, createError: null, switchLocked: false,
    createLocked: false, startupConfigured: false, target: 'location', onRefresh: vi.fn(),
    onOpen: select, onCreate: vi.fn(), onClose: vi.fn(), ...overrides,
  })));
  return document.querySelector<HTMLElement>('.worktree-menu-list')!;
}

function key(key: string, opts: KeyboardEventInit = {}) {
  const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...opts });
  const item = document.activeElement!;
  act(() => {
    item.dispatchEvent(event);
    if (!event.defaultPrevented && key === 'Enter' && item instanceof HTMLButtonElement) item.click();
  });
  return event.defaultPrevented;
}

function focusPath() {
  const data = (document.activeElement as HTMLElement).dataset;
  return data.projectPath ?? data.worktreePath;
}

function viewport(panel: Element, top = 20, height = 120) {
  const rect = (y: number, size: number) => new DOMRect(0, y, 350, size);
  vi.spyOn(panel, 'getBoundingClientRect').mockReturnValue(rect(top, height));
  const buttons = Array.from(panel.querySelectorAll<HTMLButtonElement>('button'));
  buttons.forEach((button, i) => {
    vi.spyOn(button, 'getBoundingClientRect').mockImplementation(() => rect(top + i * 40 - panel.scrollTop, 40));
    Object.defineProperty(button, 'scrollIntoView', { value: vi.fn(() => { panel.scrollTop = i * 40; }) });
  });
  return buttons;
}

it('pages by visible height, clamps to actions at the ends and requires an explicit selection', () => {
  const panel = menu();
  const buttons = viewport(panel);
  expect(key('PageDown')).toBe(true);
  expect(document.activeElement).toBe(buttons[2]);
  expect(panel.scrollTop).toBe(80);
  key('PageDown');
  expect(document.activeElement).toBe(buttons[4]);
  key('PageUp');
  expect(document.activeElement).toBe(buttons[2]);
  key('PageUp');
  key('PageUp');
  expect(document.activeElement).toBe(buttons[0]);
  key('End');
  key('PageDown');
  expect(document.activeElement).toBe(buttons.at(-1));
  expect(select).not.toHaveBeenCalled();
  key('ArrowUp');
  key('ArrowUp');
  key('Enter');
  expect(select).toHaveBeenCalledExactlyOnceWith(projects[5].path);
});

it('reveals a wheel-hidden row before Enter and rechecks the click when Space is released', () => {
  const panel = menu();
  const buttons = viewport(panel);
  key('ArrowDown');
  key('ArrowDown');
  panel.scrollTop = 260;
  expect(key('Enter')).toBe(true);
  expect(panel.scrollTop).toBe(80);
  expect(key('Enter', { repeat: true })).toBe(true);
  expect(key(' ')).toBe(false);
  panel.scrollTop = 140;
  act(() => buttons[2].click()); // Browser dispatches a detail-zero click on keyup.
  expect(panel.scrollTop).toBe(80);
  expect(select).not.toHaveBeenCalled();
  key('Enter');
  expect(select).toHaveBeenCalledExactlyOnceWith(projects[1].path);
});

it('types an alias, a Windows path or a repeated initial without switching scope or opening a project', () => {
  const panel = menu();
  key('é');
  expect(focusPath()).toBe(projects[5].path);
  key('Home');
  for (const c of 'C:\\work\\Ri') key(c);
  expect(focusPath()).toBe(projects[5].path);
  key('Home');
  key('b');
  expect(focusPath()).toBe(projects[1].path);
  key('b');
  expect(focusPath()).toBe(projects[2].path);
  key('e');
  expect(focusPath()).toBe(projects[4].path);
  expect(panel.querySelector('[aria-checked=true]')?.getAttribute('data-project-scope')).toBe('all');
  expect(select).not.toHaveBeenCalled();
});

it('continues a matching name across a space without accidentally activating a shorter name', () => {
  menu({ projectNames: new Map([[projects[1].path, 'River'], [projects[5].path, 'River Docs']]) });
  for (const c of 'River') key(c);
  expect(focusPath()).toBe(projects[1].path);
  expect(key(' ')).toBe(true);
  for (const c of 'Docs') key(c);
  expect(focusPath()).toBe(projects[5].path);
  expect(select).not.toHaveBeenCalled();
  expect(key(' ')).toBe(false);
});

it('expires prefixes, ignores modifiers, held keys and IME, and skips locked projects', () => {
  const clock = vi.spyOn(performance, 'now').mockReturnValue(1500);
  menu();
  key('b');
  clock.mockReturnValue(2900);
  key('o');
  expect(focusPath()).toBe(projects[3].path);
  expect(key('PageDown', { ctrlKey: true })).toBe(false);
  expect(key('ArrowUp', { altKey: true })).toBe(false);
  expect(key('a', { metaKey: true })).toBe(false);
  expect(key('a', { isComposing: true })).toBe(false);
  expect(key('Escape', { isComposing: true })).toBe(false);
  key('b', { repeat: true });
  expect(focusPath()).toBe(projects[3].path);
  const panel = menu({ locked: true });
  act(() => panel.focus());
  key('PageDown');
  key('é');
  key('Enter');
  expect(document.activeElement).toBe(panel);
  expect(select).not.toHaveBeenCalled();
});

it('checks both checkout clips, skips missing checkouts and leaves withdrawn focus neutral', () => {
  const panel = checkouts();
  const outer = document.getElementById('worktree-menu')!;
  const buttons = viewport(panel, 40, 160);
  const clip = vi.spyOn(outer, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 20, 370, 220));
  expect(document.activeElement).toBe(panel);
  key('Enter', { repeat: true });
  key('ArrowDown');
  expect(document.activeElement).toBe(buttons[2]);
  key('PageDown');
  expect(document.activeElement).toBe(buttons[5]);
  clip.mockReturnValue(new DOMRect(0, 0, 370, 46));
  expect(key('Enter')).toBe(true);
  clip.mockReturnValue(new DOMRect(0, 140, 370, 220));
  expect(key('Enter')).toBe(true);
  expect(select).not.toHaveBeenCalled();
  checkouts({ list: { ...list, worktrees: list.worktrees.slice(0, -1) } });
  expect(document.activeElement).toBe(panel);
  key('Enter');
  expect(select).not.toHaveBeenCalled();
});

it('preserves the focused path through reranking and leaves the create form to its own keys', () => {
  const panel = checkouts();
  key('r');
  expect(focusPath()).toBe(projects[5].path);
  checkouts({ list: { ...list, worktrees: [...list.worktrees].reverse() } });
  expect(focusPath()).toBe(projects[5].path);
  const input = document.querySelector<HTMLInputElement>('input[name=worktree-name]')!;
  act(() => input.focus());
  expect(key('PageDown')).toBe(false);
  expect(key('o')).toBe(false);
  expect(key('ArrowUp')).toBe(false);
  checkouts({ list });
  expect(document.activeElement).toBe(input);
  expect(input.closest('.worktree-menu-list')).not.toBe(panel);
  expect(select).not.toHaveBeenCalled();
});
