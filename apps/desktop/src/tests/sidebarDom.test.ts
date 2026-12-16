// @vitest-environment jsdom
// T62 DOM tests: the hybrid sidebar — All-projects grouped list (project
// headers, current mark, counts, children, pinned/unread/muted/running/active
// flags, cross-project click + menu callbacks), current-project scope,
// collapse/expand, loading/error/empty states, truncation note and scope label.
import { act, createElement, type ComponentProps } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { HomeOverview, HomeSession, ProjectDto, SessionDto } from '../contract';
import { Sidebar } from '../components/Sidebar';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const NOW = 1_800_000_000_000;
const MIN = 60_000;
const AURORA = '/work/aurora';
const BOREALIS = '/work/borealis';
const CINDER = '/work/cinder';

type SidebarProps = ComponentProps<typeof Sidebar>;

const PROJECTS: ProjectDto[] = [
  { path: AURORA, name: 'aurora', session_count: 3, updated_at: NOW },
  { path: BOREALIS, name: 'borealis', session_count: 2, updated_at: NOW - 10 * MIN },
  { path: CINDER, name: 'cinder', session_count: 1, updated_at: NOW - 20 * MIN },
];

function session(overrides: Partial<SessionDto> = {}): SessionDto {
  return {
    id: 'a-1',
    parent_id: null,
    title: 'Aurora one',
    mode: 'build',
    model_id: 'muse-ember-1.1',
    created_at: NOW - 30 * MIN,
    updated_at: NOW - MIN,
    ...overrides,
  };
}

function home(workspacePath: string, overrides: Partial<HomeSession> = {}): HomeSession {
  return { ...session(overrides), workspace_path: workspacePath };
}

const BOARD: SessionDto[] = [
  session({ id: 'a-1', title: 'Aurora one', updated_at: NOW - 1 * MIN }),
  session({ id: 'a-2', title: 'Aurora two', updated_at: NOW - 6 * MIN }),
  session({
    id: 'a-child',
    parent_id: 'a-1',
    title: 'Aurora child',
    mode: 'explore',
    updated_at: NOW - 2 * MIN,
  }),
];

const OVERVIEW: HomeOverview = {
  workspace_path: AURORA,
  projects: PROJECTS,
  sessions: [
    home(AURORA, { id: 'a-1', title: 'Aurora one', updated_at: NOW - 1 * MIN }),
    home(BOREALIS, { id: 'b-1', title: 'Borealis one', updated_at: NOW - 3 * MIN }),
    home(AURORA, { id: 'a-2', title: 'Aurora two', updated_at: NOW - 6 * MIN }),
    home(BOREALIS, { id: 'b-2', title: 'Borealis two', updated_at: NOW - 15 * MIN }),
    home(CINDER, { id: 'c-1', title: 'Cinder one', updated_at: NOW - 25 * MIN }),
  ],
};

let container: HTMLDivElement;
let root: Root;

beforeEach(() => {
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.restoreAllMocks();
});

function baseProps(overrides: Partial<SidebarProps> = {}): SidebarProps {
  return {
    view: 'workbench',
    phase: 'ready',
    sessions: BOARD,
    overview: OVERVIEW,
    overviewLoading: false,
    overviewError: null,
    scope: 'all',
    projects: PROJECTS,
    pinnedIds: [],
    archivedIds: [],
    unreadIds: [],
    mutedIds: [],
    hiddenIds: [],
    pendingDeletedIds: [],
    activeSessionId: 'a-1',
    runningSessionId: null,
    workspacePath: AURORA,
    pendingSessionId: null,
    resyncing: false,
    locked: false,
    projectMenuOpen: false,
    projectDisabled: false,
    onOpenHome: vi.fn(),
    onOpenSearch: vi.fn(),
    onNewSession: vi.fn(),
    onSelectSession: vi.fn(),
    onOpenProjectMenu: vi.fn(),
    onOpenSettings: vi.fn(),
    sessionMenuId: null,
    onOpenSessionMenu: vi.fn(),
    onRetryOverview: vi.fn(),
    ...overrides,
  };
}

function render(overrides: Partial<SidebarProps> = {}) {
  const props = baseProps(overrides);
  act(() => {
    root.render(createElement(Sidebar, props));
  });
  return props;
}

const groups = () =>
  Array.from(container.querySelectorAll<HTMLElement>('[data-testid="sidebar-project-group"]'));
const rowTexts = (buttons: HTMLButtonElement[]) =>
  buttons.map((button) => button.querySelector('.session-row-title')?.textContent ?? '');
const rowById = (id: string) =>
  container.querySelector<HTMLButtonElement>(`.session-row[data-session-id="${id}"]`);
const switcher = () =>
  container.querySelector<HTMLButtonElement>('.sidebar-project-switcher')!;

describe('Sidebar — All projects grouped scope (T62)', () => {
  it('renders one header per visible project in order with the active project marked and counted', () => {
    render();
    const sections = groups();
    expect(sections).toHaveLength(3);
    expect(sections.map((section) => section.getAttribute('data-project-path'))).toEqual([
      AURORA,
      BOREALIS,
      CINDER,
    ]);
    expect(
      sections.map((section) => section.querySelector('.session-group-name')?.textContent),
    ).toEqual(['aurora', 'borealis', 'cinder']);
    expect(sections.map((section) => section.classList.contains('is-current'))).toEqual([
      true,
      false,
      false,
    ]);
    expect(sections[0]!.querySelector('.session-group-current')?.textContent).toBe('Current');
    expect(sections[1]!.querySelector('.session-group-current')).toBeNull();
    expect(
      sections.map((section) => section.querySelector('.session-group-count')?.textContent),
    ).toEqual(['2', '2', '1']);
    expect(container.querySelector('.app-sidebar')?.getAttribute('data-project-scope')).toBe('all');
  });

  it('lists sessions across projects, nests children and keeps active/pinned/unread/muted/running flags', () => {
    render({
      activeSessionId: 'a-1',
      pinnedIds: ['b-2'],
      unreadIds: ['c-1', 'a-2'],
      mutedIds: ['a-2'],
      runningSessionId: 'b-1',
    });
    const sections = groups();
    expect(
      rowTexts(Array.from(sections[0]!.querySelectorAll<HTMLButtonElement>('.session-row'))),
    ).toEqual(['Aurora one', 'Aurora child', 'Aurora two']);
    expect(
      rowTexts(Array.from(sections[1]!.querySelectorAll<HTMLButtonElement>('.session-row'))),
    ).toEqual(['Borealis two', 'Borealis one']);
    expect(
      rowTexts(Array.from(sections[2]!.querySelectorAll<HTMLButtonElement>('.session-row'))),
    ).toEqual(['Cinder one']);

    // Subagent child is indented under its parent (never promoted by a pin).
    const child = rowById('a-child')!;
    expect(child.classList.contains('is-child')).toBe(true);
    expect(child.closest('.session-row-wrap')?.getAttribute('data-project-path')).toBe(AURORA);
    // Active row only in the workbench view.
    const active = rowById('a-1')!;
    expect(active.classList.contains('is-active')).toBe(true);
    expect(active.getAttribute('aria-current')).toBe('true');
    // Pinned cross-project row sorts first in its own group and shows the pin.
    const borealisRows = Array.from(
      sections[1]!.querySelectorAll<HTMLButtonElement>('.session-row'),
    );
    expect(borealisRows[0]?.getAttribute('data-session-id')).toBe('b-2');
    expect(borealisRows[0]?.querySelector('.session-row-pin')).not.toBeNull();
    // Running spinner shows in the owning project group.
    expect(rowById('b-1')?.getAttribute('data-running')).toBe('true');
    expect(
      sections[1]!.querySelector('[data-testid="session-running-b-1"]'),
    ).not.toBeNull();
    // Unread dot on c-1; muted row keeps its BellOff marker and suppresses the dot.
    expect(rowById('c-1')?.getAttribute('data-unread')).toBe('true');
    expect(sections[2]!.querySelector('[data-testid="session-unread-dot-c-1"]')).not.toBeNull();
    expect(rowById('a-2')?.getAttribute('data-muted')).toBe('true');
    expect(rowById('a-2')?.getAttribute('data-unread')).toBeNull();
    expect(container.querySelector('[data-testid="session-unread-dot-a-2"]')).toBeNull();
    expect(container.querySelector('[data-testid="session-muted-icon-a-2"]')).not.toBeNull();
    // Row tooltip carries the project context in the All-projects view.
    expect(rowById('b-1')?.getAttribute('title')).toContain('borealis');
  });

  it('marks the pending row as loading and disables interaction while opening', () => {
    render({ pendingSessionId: 'b-1' });
    const pendingRow = rowById('b-1')!;
    expect(pendingRow.classList.contains('is-loading')).toBe(true);
    expect(pendingRow.getAttribute('title')).toContain('Opening…');
    expect(pendingRow.disabled).toBe(true);
    expect(rowById('a-1')?.disabled).toBe(true);
  });

  it('opens cross-project rows by id through the selection callback and menu callbacks', () => {
    const props = render();
    const cross = rowById('b-1')!;
    act(() => {
      cross.click();
    });
    expect(props.onSelectSession).toHaveBeenCalledWith('b-1');
    const crossWrap = cross.closest<HTMLElement>('.session-row-wrap')!;
    const kebab = crossWrap.querySelector<HTMLButtonElement>('.session-row-actions')!;
    act(() => {
      kebab.click();
    });
    expect(props.onOpenSessionMenu).toHaveBeenCalledWith('b-1', kebab);
    // Right-click opens the same per-row menu at the pointer.
    act(() => {
      crossWrap.dispatchEvent(
        new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: 120, clientY: 90 }),
      );
    });
    expect(props.onOpenSessionMenu).toHaveBeenLastCalledWith(
      'b-1',
      cross,
      { x: 120, y: 90 },
    );
  });

  it('collapses and expands a project group, while a group holding the active row stays open', () => {
    render({ activeSessionId: 'a-1' });
    const toggle = (index: number) =>
      groups()[index]!.querySelector<HTMLButtonElement>('.session-group-toggle')!;
    expect(toggle(1).getAttribute('aria-expanded')).toBe('true');
    expect(groups()[1]!.querySelectorAll('.session-row')).toHaveLength(2);
    act(() => {
      toggle(1).click();
    });
    expect(toggle(1).getAttribute('aria-expanded')).toBe('false');
    expect(groups()[1]!.querySelectorAll('.session-row')).toHaveLength(0);
    // Header + count remain visible; other groups are untouched.
    expect(groups()[1]!.querySelector('.session-group-name')?.textContent).toBe('borealis');
    expect(groups()[1]!.querySelector('.session-group-count')?.textContent).toBe('2');
    expect(groups()[0]!.querySelectorAll('.session-row')).toHaveLength(3);
    act(() => {
      toggle(1).click();
    });
    expect(groups()[1]!.querySelectorAll('.session-row')).toHaveLength(2);
    // Collapsing the group that contains the active thread is ignored so the
    // open session can never disappear from the rail.
    act(() => {
      toggle(0).click();
    });
    expect(toggle(0).getAttribute('aria-expanded')).toBe('true');
    expect(groups()[0]!.querySelectorAll('.session-row')).toHaveLength(3);
  });

  it('labels the scope switcher All projects and keeps the active project in its accessible name', () => {
    const props = render();
    expect(container.querySelector('[data-testid="project-scope-label"]')?.textContent).toBe(
      'All projects',
    );
    expect(switcher().getAttribute('aria-label')).toBe(
      'Switch project. Showing all projects. Current project: aurora',
    );
    expect(switcher().getAttribute('title')).toContain('Showing sessions from every project');
    expect(switcher().getAttribute('title')).toContain(AURORA);
    expect(
      container.querySelector('.new-session-item')?.getAttribute('title'),
    ).toContain('creates in aurora');
    act(() => {
      switcher().click();
    });
    expect(props.onOpenProjectMenu).toHaveBeenCalledWith(switcher());
  });

  it('shows every empty-state / loading / error / truncation message in All scope', () => {
    // Loading with an existing project list: current board rows stay visible,
    // plus a quiet loading status.
    render({
      overview: null,
      overviewLoading: true,
      projects: PROJECTS.slice(0, 2),
      sessions: BOARD.slice(0, 1),
    });
    expect(groups()).toHaveLength(1);
    expect(groups()[0]!.getAttribute('data-project-path')).toBe(AURORA);
    expect(container.querySelector('[role="status"]')?.textContent).toContain('Loading projects…');
    expect(container.querySelector('[role="alert"]')).toBeNull();

    // Error: the last good rows stay visible, an alert + Retry appears.
    const retry = vi.fn();
    act(() => {
      root.render(
        createElement(
          Sidebar,
          baseProps({
            overview: OVERVIEW,
            overviewError: 'overview failed',
            onRetryOverview: retry,
          }),
        ),
      );
    });
    expect(groups()).toHaveLength(3);
    expect(container.querySelector('[role="alert"]')?.textContent).toContain(
      'Couldn’t load other projects.',
    );
    const retryButton = container.querySelector<HTMLButtonElement>('.sidebar-overview-retry')!;
    act(() => {
      retryButton.click();
    });
    expect(retry).toHaveBeenCalledTimes(1);

    // Truncation note at the host 200-row cap.
    act(() => {
      root.render(
        createElement(
          Sidebar,
          baseProps({
            overview: {
              ...OVERVIEW,
              sessions: Array.from({ length: 200 }, (_, index) =>
                home(AURORA, { id: `cap-${index}`, updated_at: NOW - index * 1000 }),
              ),
            },
            sessions: [],
          }),
        ),
      );
    });
    expect(container.querySelector('.sidebar-overview-note')?.textContent).toContain(
      'Showing the 200 most recent sessions across projects.',
    );

    // Truly empty: no projects, no overview, no board sessions.
    act(() => {
      root.render(
        createElement(
          Sidebar,
          baseProps({
            overview: null,
            projects: [],
            sessions: [],
            workspacePath: '',
            onRetryOverview: undefined,
          }),
        ),
      );
    });
    expect(groups()).toHaveLength(0);
    expect(container.querySelector('.sidebar-empty')?.textContent).toBe('No sessions yet.');
  });

  it('keeps the active project header (with an empty hint) and omits empty non-current projects', () => {
    const projects: ProjectDto[] = [
      { path: AURORA, name: 'aurora', session_count: 0, updated_at: NOW },
      { path: BOREALIS, name: 'borealis', session_count: 1, updated_at: NOW - MIN },
      { path: CINDER, name: 'cinder', session_count: 0, updated_at: NOW - 2 * MIN },
    ];
    render({
      projects,
      overview: { workspace_path: AURORA, projects, sessions: [home(BOREALIS, { id: 'b-1' })] },
      sessions: [],
    });
    expect(groups().map((group) => group.getAttribute('data-project-path'))).toEqual([
      AURORA,
      BOREALIS,
    ]);
    expect(groups()[0]!.querySelector('.sidebar-group-empty')?.textContent).toBe(
      'No sessions yet.',
    );
    expect(groups()[1]!.querySelectorAll('.session-row')).toHaveLength(1);
  });
});

describe('Sidebar — current-project scope (T62)', () => {
  it('shows only the active workspace rows (with children) and the project name as label', () => {
    render({ scope: 'current', activeSessionId: 'a-1' });
    expect(groups()).toHaveLength(0);
    expect(container.querySelector('.app-sidebar')?.getAttribute('data-project-scope')).toBe(
      'current',
    );
    expect(
      container.querySelector('.session-list')?.getAttribute('aria-label'),
    ).toBe('Current project sessions');
    const rows = Array.from(container.querySelectorAll<HTMLButtonElement>('.session-row'));
    expect(rowTexts(rows)).toEqual(['Aurora one', 'Aurora child', 'Aurora two']);
    expect(rows.every((row) => row.getAttribute('data-project-path') === AURORA)).toBe(true);
    expect(rows[0]?.classList.contains('is-active')).toBe(true);
    expect(container.querySelector('[data-testid="project-scope-label"]')?.textContent).toBe(
      'aurora',
    );
    expect(switcher().getAttribute('aria-label')).toBe(
      'Switch project. Current project: aurora',
    );
    expect(container.querySelector('.session-group-toggle')).toBeNull();
    expect(container.querySelector('.sidebar-overview-note')).toBeNull();
    expect(container.querySelector('[role="alert"]')).toBeNull();
  });

  it('defaults to the current scope when no scope prop is passed (back-compat)', () => {
    render({ scope: undefined });
    expect(groups()).toHaveLength(0);
    expect(container.querySelectorAll('.session-row')).toHaveLength(3);
    expect(container.querySelector('[data-testid="project-scope-label"]')?.textContent).toBe(
      'aurora',
    );
  });

  it('opens the project switcher, Home, Search, New session and Settings callbacks', () => {
    const props = render({ scope: 'current' });
    const byLabel = (label: string) =>
      container.querySelector<HTMLButtonElement>(`button[aria-label="${label}"]`);
    act(() => {
      switcher().click();
      container.querySelector<HTMLButtonElement>('.sidebar-primary-nav .nav-item')?.click();
    });
    expect(props.onOpenProjectMenu).toHaveBeenCalledTimes(1);
    expect(props.onOpenHome).toHaveBeenCalledTimes(1);
    act(() => {
      byLabel('Settings')!.click();
      container.querySelector<HTMLButtonElement>('.new-session-item')!.click();
    });
    expect(props.onOpenSettings).toHaveBeenCalledTimes(1);
    expect(props.onNewSession).toHaveBeenCalledTimes(1);
  });
});

describe('Sidebar — no Open-tabs section (T73)', () => {
  it('never renders an Open tabs section in the sidebar (tabs live in the workbench strip / Top tabs)', () => {
    render({ scope: 'all', activeSessionId: 'a-1' });
    expect(container.querySelector('.sidebar-tabs')).toBeNull();
    expect(container.querySelector('.sidebar-tabs-list')).toBeNull();
    expect(container.querySelector('.sidebar-tab-row')).toBeNull();
    expect(container.querySelector('[aria-label="Open tabs"]')).toBeNull();
    // The session list is the first thing after the primary nav — no tab list
    // pushing sessions down.
    const sidebar = container.querySelector('.app-sidebar');
    expect(sidebar?.textContent).not.toContain('Open tabs');
    // Sessions still render normally.
    expect(container.querySelectorAll('.session-row').length).toBeGreaterThan(0);
  });
});
