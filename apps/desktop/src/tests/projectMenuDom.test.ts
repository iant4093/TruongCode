// @vitest-environment jsdom
// T62 DOM tests: the hybrid project/scope menu — `All projects` radio row at
// the top, checked state for All vs the active project, the active `Current`
// pill, project selection, Open folder…/Worktrees…, keyboard roving focus,
// Escape/Tab restore and locked state.
import { act, createElement, type ComponentProps } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ProjectDto } from '../contract';
import { ProjectMenu, PROJECT_MENU_ID } from '../components/ProjectMenu';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const NOW = 1_800_000_000_000;
const MIN = 60_000;
const AURORA = '/work/aurora';
const BOREALIS = '/work/borealis';
const CINDER = '/work/cinder';

const PROJECTS: ProjectDto[] = [
  { path: AURORA, name: 'aurora', session_count: 3, updated_at: NOW },
  { path: BOREALIS, name: 'borealis', session_count: 2, updated_at: NOW - 10 * MIN },
  { path: CINDER, name: 'cinder', session_count: 1, updated_at: NOW - 20 * MIN },
];

type ProjectMenuProps = ComponentProps<typeof ProjectMenu>;

let container: HTMLDivElement;
let root: Root;
let anchor: HTMLButtonElement;

beforeEach(() => {
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
  anchor = document.createElement('button');
  anchor.type = 'button';
  anchor.textContent = 'All projects';
  document.body.appendChild(anchor);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  anchor.remove();
  vi.restoreAllMocks();
});

function baseProps(overrides: Partial<ProjectMenuProps> = {}): ProjectMenuProps {
  return {
    anchor,
    currentPath: AURORA,
    projects: PROJECTS,
    locked: false,
    scope: 'all',
    onSelect: vi.fn(),
    onSelectAll: vi.fn(),
    onOpenFolder: vi.fn(),
    onOpenWorktrees: vi.fn(),
    onClose: vi.fn(),
    ...overrides,
  };
}

function render(overrides: Partial<ProjectMenuProps> = {}) {
  const props = baseProps(overrides);
  act(() => {
    root.render(createElement(ProjectMenu, props));
  });
  return props;
}

const menu = () => document.getElementById(PROJECT_MENU_ID) as HTMLElement;
const buttons = () => Array.from(menu().querySelectorAll<HTMLButtonElement>('button'));
const allRow = () => menu().querySelector<HTMLButtonElement>('[data-project-scope="all"]');
const projectRow = (path: string) =>
  menu().querySelector<HTMLButtonElement>(`[data-project-path="${path}"]`);
const text = (element: Element | null | undefined) => (element?.textContent ?? '').trim();

function press(key: string, options: KeyboardEventInit = {}) {
  const target = (document.activeElement as HTMLElement | null) ?? menu();
  act(() => {
    target.dispatchEvent(
      new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...options }),
    );
  });
}

describe('ProjectMenu — All projects scope row (T62)', () => {
  it('renders All projects first with a checked radio while the rail shows all projects', () => {
    render({ scope: 'all' });
    const all = allRow()!;
    expect(all).not.toBeNull();
    expect(all.getAttribute('role')).toBe('menuitemradio');
    expect(all.getAttribute('aria-checked')).toBe('true');
    expect(all.classList.contains('is-current')).toBe(true);
    expect(text(all.querySelector('.project-menu-name'))).toBe('All projects');
    expect(text(all.querySelector('.project-menu-current'))).toBe('Showing');
    expect(text(all.querySelector('.project-menu-path'))).toBe('Grouped sessions from every project');
    // First menu item, right before the recent-projects label.
    expect(buttons()[0]).toBe(all);
    expect(text(menu().querySelector('.project-menu-label'))).toBe('Recent projects');

    // The active workspace stays marked Current but its radio is not checked
    // while the scope is All projects.
    const current = projectRow(AURORA)!;
    expect(current.getAttribute('aria-checked')).toBe('false');
    expect(text(current.querySelector('.project-menu-current'))).toBe('Current');
    expect(current.classList.contains('is-current')).toBe(true);
    expect(projectRow(BOREALIS)!.getAttribute('aria-checked')).toBe('false');
    expect(projectRow(BOREALIS)!.querySelector('.project-menu-current')).toBeNull();
    // All three recent-project rows remain (plus All + Open folder + Worktrees).
    expect(buttons()).toHaveLength(6);
    expect(buttons().map((button) => text(button.querySelector('.project-menu-name')))).toEqual([
      'All projects',
      'aurora',
      'borealis',
      'cinder',
      'Open folder…',
      'Worktrees…',
    ]);
  });

  it('checks the active project radio when scope is the current project', () => {
    render({ scope: 'current' });
    expect(allRow()!.getAttribute('aria-checked')).toBe('false');
    expect(allRow()!.classList.contains('is-current')).toBe(false);
    expect(allRow()!.querySelector('.project-menu-current')).toBeNull();
    expect(projectRow(AURORA)!.getAttribute('aria-checked')).toBe('true');
    expect(projectRow(BOREALIS)!.getAttribute('aria-checked')).toBe('false');
    // Opening focuses the checked row (the active project), not the All row.
    expect(document.activeElement).toBe(projectRow(AURORA));
  });

  it('focuses the All projects row first when scope is all', () => {
    render({ scope: 'all' });
    expect(document.activeElement).toBe(allRow());
  });

  it('selects All projects without calling project selection, and selects a project row', () => {
    const props = render({ scope: 'current' });
    act(() => {
      allRow()!.click();
    });
    expect(props.onSelectAll).toHaveBeenCalledTimes(1);
    expect(props.onSelect).not.toHaveBeenCalled();
    act(() => {
      projectRow(BOREALIS)!.click();
    });
    expect(props.onSelect).toHaveBeenCalledWith(BOREALIS);
    // All row still present after selecting a project row (single menu model).
    expect(allRow()).not.toBeNull();
  });

  it('keeps Open folder… and Worktrees… actions wired', () => {
    const props = render({ scope: 'all' });
    const byName = (name: string) =>
      buttons().find((button) => text(button.querySelector('.project-menu-name')) === name)!;
    act(() => {
      byName('Open folder…').click();
      byName('Worktrees…').click();
    });
    expect(props.onOpenFolder).toHaveBeenCalledTimes(1);
    expect(props.onOpenWorktrees).toHaveBeenCalledTimes(1);
  });

  it('omits the All projects row when no onSelectAll handler is provided (back-compat)', () => {
    render({ scope: undefined, onSelectAll: undefined });
    expect(allRow()).toBeNull();
    expect(buttons().map((button) => text(button.querySelector('.project-menu-name')))).toEqual([
      'aurora',
      'borealis',
      'cinder',
      'Open folder…',
      'Worktrees…',
    ]);
    expect(projectRow(AURORA)!.getAttribute('aria-checked')).toBe('true');
    expect(document.activeElement).toBe(projectRow(AURORA));
  });

  it('disables every row while locked (All projects cannot change scope)', () => {
    const props = render({ scope: 'all', locked: true });
    expect(buttons().every((button) => button.disabled)).toBe(true);
    act(() => {
      allRow()!.click();
      projectRow(BOREALIS)!.click();
    });
    expect(props.onSelectAll).not.toHaveBeenCalled();
    expect(props.onSelect).not.toHaveBeenCalled();
    expect(props.onOpenFolder).not.toHaveBeenCalled();
  });
});

describe('ProjectMenu — keyboard navigation with the All projects row', () => {
  it('cycles through All, projects and actions with ArrowUp/Down, Home and End', () => {
    render({ scope: 'all' });
    expect(document.activeElement).toBe(allRow());
    press('ArrowDown');
    expect(document.activeElement).toBe(projectRow(AURORA));
    press('ArrowDown');
    expect(document.activeElement).toBe(projectRow(BOREALIS));
    press('ArrowDown');
    expect(document.activeElement).toBe(projectRow(CINDER));
    press('ArrowDown');
    expect(text(document.activeElement?.querySelector('.project-menu-name'))).toBe('Open folder…');
    press('ArrowDown');
    expect(text(document.activeElement?.querySelector('.project-menu-name'))).toBe('Worktrees…');
    press('ArrowDown');
    expect(document.activeElement).toBe(allRow());
    press('ArrowUp');
    expect(text(document.activeElement?.querySelector('.project-menu-name'))).toBe('Worktrees…');
    press('Home');
    expect(document.activeElement).toBe(allRow());
    press('End');
    expect(text(document.activeElement?.querySelector('.project-menu-name'))).toBe('Worktrees…');
  });

  it('Escape and Tab close the menu and restore focus to the trigger', () => {
    const props = render({ scope: 'all' });
    press('Escape');
    expect(props.onClose).toHaveBeenCalledTimes(1);
    expect(document.activeElement).toBe(anchor);
    // The portal menu is still mounted in this harness until App unmounts it;
    // Tab on a fresh render closes + restores focus too.
    act(() => {
      root.render(createElement(ProjectMenu, baseProps({ scope: 'all' })));
    });
    press('Tab');
    expect(document.activeElement).toBe(anchor);
  });
});
