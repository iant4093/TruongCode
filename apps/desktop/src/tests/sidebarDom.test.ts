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
  // T71 collapse state + sidebar width persist in localStorage; every test
  // starts from a clean profile (defaults: 3-group rail expanded, width 208).
  window.localStorage.clear();
  document.documentElement.style.removeProperty('--sidebar-width');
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
    onOpenNewThreadDraft: vi.fn(),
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
  it('keeps all projects in one landmark with named, keyboard-accessible collapsed groups', () => {
    render();
    const rail = container.querySelector<HTMLElement>('.session-list')!;
    expect(rail.getAttribute('role')).toBe('region');
    expect(rail.getAttribute('aria-label')).toBe('Sessions across all projects');
    expect(groups().every((group) => group.getAttribute('role') === 'group')).toBe(true);
    expect(groups().map((group) => group.getAttribute('aria-label')))
      .toEqual(['aurora sessions', 'borealis sessions', 'cinder sessions']);
    const toggle = groups()[1]!.querySelector<HTMLButtonElement>('.session-group-toggle')!;
    act(() => { toggle.focus(); toggle.click(); });
    expect(document.activeElement).toBe(toggle);
    expect(toggle.getAttribute('aria-expanded')).toBe('false');
    expect(toggle.tabIndex).toBe(0);
    expect(groups()[1]!.getAttribute('aria-label')).toBe('borealis sessions');
    expect(rail.querySelectorAll('[role="region"]')).toHaveLength(0);
  });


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

  it.each(['click', 'pointercancel', 'replacement'])('keeps the pressed chat in place through a blur rename until %s', async end => {
    vi.spyOn(document, 'hasFocus').mockReturnValue(true);
    const save = vi.fn();
    const props = render({
      scope: 'current', activeSessionId: 'a-2',
      onPrepareSidebarRename: () => ({
        activate: async () => {},
        review: () => ({ title: 'Aurora two', current: () => true, save }),
      }),
    });
    const edited = rowById('a-2')!;
    await act(async () => {
      edited.focus();
      for (const [type, detail] of [['click', 1], ['click', 2], ['dblclick', 2]] as const) {
        edited.dispatchEvent(new MouseEvent(type, { detail, bubbles: true, cancelable: true }));
      }
    });
    const input = container.querySelector<HTMLInputElement>('.session-row-rename')!;
    expect(document.activeElement).toBe(input);
    input.value = 'New title';
    const first = rowById('a-1')!;
    act(() => { first.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true })); });
    act(() => first.focus());
    expect(save).toHaveBeenCalledExactlyOnceWith('New title');
    render({ ...props, sessions: BOARD.map(row => row.id === 'a-2' ? {
      ...row, title: 'New title', updated_at: NOW, created_at: row.created_at + (end === 'replacement' ? 1 : 0),
    } : row) });
    expect(rowById('a-2')!.textContent).toContain('New title');
    const top = () => container.querySelector('.session-row');
    if (end !== 'replacement') {
      expect(top()).toBe(first);
      act(() => { first.dispatchEvent(new MouseEvent(end, { bubbles: true, cancelable: true })); });
    }
    expect(top()).toBe(rowById('a-2'));
    if (end === 'click') expect(props.onSelectSession).toHaveBeenCalledExactlyOnceWith('a-1');
    else expect(props.onSelectSession).not.toHaveBeenCalled();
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

  it('collapses and expands any project group — including the active one — with a quiet active indicator', () => {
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
    // T71: the group holding the active thread can collapse too. The row hides
    // (the user explicitly collapsed it) but the header keeps a quiet active
    // dot, and expanding shows the active row again without touching state.
    act(() => {
      toggle(0).click();
    });
    expect(toggle(0).getAttribute('aria-expanded')).toBe('false');
    expect(groups()[0]!.querySelectorAll('.session-row')).toHaveLength(0);
    expect(groups()[0]!.querySelector('[data-testid="sidebar-group-active-indicator"]')).not.toBeNull();
    expect(groups()[0]!.querySelector('.session-group-name')?.textContent).toBe('aurora');
    act(() => {
      toggle(0).click();
    });
    expect(toggle(0).getAttribute('aria-expanded')).toBe('true');
    expect(groups()[0]!.querySelectorAll('.session-row')).toHaveLength(3);
    expect(groups()[0]!.querySelector('[data-testid="sidebar-group-active-indicator"]')).toBeNull();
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

describe('Sidebar — resizable separator (T71)', () => {
  const resizer = () =>
    container.querySelector<HTMLElement>('[data-testid="sidebar-resizer"]')!;
  const dispatchKey = (key: string, init: KeyboardEventInit = {}) =>
    act(() => {
      resizer().dispatchEvent(
        new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init }),
      );
    });
  const dispatchPointer = (type: string, clientX: number) =>
    act(() => {
      resizer().dispatchEvent(
        new MouseEvent(type, { bubbles: true, cancelable: true, clientX, button: 0 }),
      );
    });
  const storedWidth = () =>
    JSON.parse(window.localStorage.getItem('truongcode.ui.sidebarWidth.v1') ?? 'null');

  it('exposes an accessible vertical separator with ARIA values and default 208px', () => {
    render({ scope: 'current' });
    const handle = resizer();
    expect(handle.getAttribute('role')).toBe('separator');
    expect(handle.getAttribute('aria-orientation')).toBe('vertical');
    expect(handle.getAttribute('aria-label')).toBe('Resize sidebar');
    expect(handle.getAttribute('aria-valuemin')).toBe('180');
    expect(handle.getAttribute('aria-valuemax')).toBe('420');
    expect(handle.getAttribute('aria-valuenow')).toBe('208');
    expect(handle.getAttribute('aria-valuetext')).toBe('208 pixels');
    expect(handle.tabIndex).toBe(0);
    expect(document.documentElement.style.getPropertyValue('--sidebar-width')).toBe('208px');
    expect(window.localStorage.getItem('truongcode.ui.sidebarWidth.v1')).toBeNull();
  });

  it('resizes with ←/→ (Shift = 48px), Home/End, applies the CSS variable and persists', () => {
    render({ scope: 'current' });
    dispatchKey('ArrowRight');
    expect(resizer().getAttribute('aria-valuenow')).toBe('224');
    expect(document.documentElement.style.getPropertyValue('--sidebar-width')).toBe('224px');
    expect(storedWidth()).toEqual({ version: 1, width: 224 });
    dispatchKey('ArrowLeft');
    expect(resizer().getAttribute('aria-valuenow')).toBe('208');
    dispatchKey('ArrowRight', { shiftKey: true });
    expect(resizer().getAttribute('aria-valuenow')).toBe('256');
    // Clamp at the minimum and maximum (jsdom innerWidth 1024 → 420 max).
    dispatchKey('Home');
    expect(resizer().getAttribute('aria-valuenow')).toBe('180');
    dispatchKey('ArrowLeft');
    expect(resizer().getAttribute('aria-valuenow')).toBe('180');
    dispatchKey('End');
    expect(resizer().getAttribute('aria-valuenow')).toBe('420');
    dispatchKey('ArrowRight');
    expect(resizer().getAttribute('aria-valuenow')).toBe('420');
    expect(storedWidth()).toEqual({ version: 1, width: 420 });
    // Unrelated keys are ignored (no persistence change).
    dispatchKey('Enter');
    expect(storedWidth()).toEqual({ version: 1, width: 420 });
  });

  it('drags with pointer events, clamps to [180, 420], and double-click resets to 208', () => {
    render({ scope: 'current' });
    dispatchPointer('pointerdown', 208);
    expect(document.body.classList.contains('sidebar-resizing')).toBe(true);
    dispatchPointer('pointermove', 300);
    expect(resizer().getAttribute('aria-valuenow')).toBe('300');
    expect(document.documentElement.style.getPropertyValue('--sidebar-width')).toBe('300px');
    // Not persisted until the drag ends.
    expect(window.localStorage.getItem('truongcode.ui.sidebarWidth.v1')).toBeNull();
    dispatchPointer('pointermove', 999);
    expect(resizer().getAttribute('aria-valuenow')).toBe('420');
    dispatchPointer('pointermove', 20);
    expect(resizer().getAttribute('aria-valuenow')).toBe('180');
    dispatchPointer('pointermove', 304);
    dispatchPointer('pointerup', 304);
    expect(document.body.classList.contains('sidebar-resizing')).toBe(false);
    expect(storedWidth()).toEqual({ version: 1, width: 304 });
    // A move after pointerup must not resize (drag ended).
    dispatchPointer('pointermove', 380);
    expect(resizer().getAttribute('aria-valuenow')).toBe('304');
    // Double-click resets to the 208px default and persists it.
    act(() => {
      resizer().dispatchEvent(new MouseEvent('dblclick', { bubbles: true, cancelable: true }));
    });
    expect(resizer().getAttribute('aria-valuenow')).toBe('208');
    expect(document.documentElement.style.getPropertyValue('--sidebar-width')).toBe('208px');
    expect(storedWidth()).toEqual({ version: 1, width: 208 });
  });

  it('restores a persisted (or legacy numeric) width on remount and applies it before interaction', () => {
    window.localStorage.setItem(
      'truongcode.ui.sidebarWidth.v1',
      JSON.stringify({ version: 1, width: 296 }),
    );
    render({ scope: 'current' });
    expect(resizer().getAttribute('aria-valuenow')).toBe('296');
    expect(document.documentElement.style.getPropertyValue('--sidebar-width')).toBe('296px');
    // Out-of-range persisted values clamp; corrupt values fall back to 208.
    act(() => root.unmount());
    root = createRoot(container);
    window.localStorage.setItem('truongcode.ui.sidebarWidth.v1', '9999');
    render({ scope: 'current' });
    expect(resizer().getAttribute('aria-valuenow')).toBe('420');
    act(() => root.unmount());
    root = createRoot(container);
    window.localStorage.setItem('truongcode.ui.sidebarWidth.v1', '{not json');
    render({ scope: 'current' });
    expect(resizer().getAttribute('aria-valuenow')).toBe('208');
  });

  it('charges only a side-by-side dock and restores the original width after a constrained mount', () => {
    container.className = 'app-window-frame';
    Object.defineProperty(container, 'currentCSSZoom', { value: 1.2 });
    let width = 1128;
    vi.spyOn(container, 'getBoundingClientRect').mockImplementation(() => new DOMRect(0, 0, width, 660));
    window.localStorage.setItem('truongcode.ui.sidebarWidth.v1', '420');
    render({ reserveDock: true });
    expect(resizer().getAttribute('aria-valuemax')).toBe('260');
    expect(resizer().getAttribute('aria-valuenow')).toBe('260');
    dispatchKey('End');
    dispatchPointer('pointerdown', 309);
    dispatchPointer('pointerup', 309);
    expect(storedWidth()).toBe(420);
    render({ reserveDock: false });
    expect(resizer().getAttribute('aria-valuenow')).toBe('420');
    render({ reserveDock: true });
    expect(resizer().getAttribute('aria-valuenow')).toBe('260');
    width = 1480;
    act(() => { window.dispatchEvent(new Event('resize')); });
    expect(resizer().getAttribute('aria-valuenow')).toBe('420');
    expect(storedWidth()).toBe(420);
  });

  it('tracks the initial grab offset in zoomed pixels and restores cancelled pointer moves', () => {
    container.className = 'app-window-frame';
    Object.defineProperty(container, 'currentCSSZoom', { value: 1.2 });
    render({ scope: 'current' });
    dispatchPointer('pointerdown', 246);
    dispatchPointer('pointermove', 247);
    expect(resizer().getAttribute('aria-valuenow')).toBe('209');
    dispatchPointer('pointermove', 306);
    expect(resizer().getAttribute('aria-valuenow')).toBe('258');
    dispatchPointer('pointercancel', 306);
    expect(resizer().getAttribute('aria-valuenow')).toBe('208');
    expect(storedWidth()).toBeNull();
    dispatchPointer('pointerdown', 253);
    dispatchPointer('pointermove', 313);
    dispatchPointer('pointerup', 313);
    expect(storedWidth()).toEqual({ version: 1, width: 258 });
    expect(document.documentElement.style.getPropertyValue('--sidebar-width')).toBe('258px');
  });

  it('accounts for gutters when the workbench mounts after the sidebar', () => {
    container.className = 'app-window-frame';
    Object.defineProperty(container, 'currentCSSZoom', { value: 1.2 });
    vi.spyOn(container, 'getBoundingClientRect').mockImplementation(() => new DOMRect(0, 0, 1280, 660));
    render({ reserveDock: true });
    const sidebar = container.querySelector<HTMLElement>('.app-sidebar')!;
    vi.spyOn(sidebar, 'getBoundingClientRect').mockImplementation(() => new DOMRect(0, 0, 249.6, 660));
    const column = document.createElement('div');
    column.className = 'workspace-body';
    vi.spyOn(column, 'getBoundingClientRect').mockImplementation(() => new DOMRect(0, 0, 1018.8, 660));
    container.appendChild(column);
    act(() => { window.dispatchEvent(new Event('resize')); });
    expect(resizer().getAttribute('aria-valuemax')).toBe('377');
    expect(resizer().getAttribute('aria-valuenow')).toBe('208');
    expect(storedWidth()).toBeNull();
  });
});

describe('Sidebar — remembered DSH-like tree (T71)', () => {
  const toggle = (index: number) =>
    groups()[index]!.querySelector<HTMLButtonElement>('.session-group-toggle')!;

  it('remembers a collapsed project group across remounts and auto-expands it on navigation', () => {
    render({ activeSessionId: 'a-1' });
    act(() => toggle(1).click());
    expect(toggle(1).getAttribute('aria-expanded')).toBe('false');
    expect(groups()[1]!.querySelectorAll('.session-row')).toHaveLength(0);
    // The full effective state is persisted (Inbox default Archived remains).
    expect(JSON.parse(window.localStorage.getItem('truongcode.ui.sidebarCollapsed.v1') ?? '{}')).toEqual({
      version: 1,
      projects: [BOREALIS],
      inbox: ['archived'],
    });

    // Remount (reload): the collapsed group stays collapsed.
    act(() => root.unmount());
    root = createRoot(container);
    render({ activeSessionId: 'a-1' });
    expect(groups()[1]!.querySelector('.session-group-toggle')?.getAttribute('aria-expanded')).toBe(
      'false',
    );
    expect(groups()[1]!.querySelectorAll('.session-row')).toHaveLength(0);

    // Navigating to a session in the collapsed group reveals it and persists
    // the expanded state (the row is visible + active).
    const selected = vi.fn();
    render({ activeSessionId: 'b-1', onSelectSession: selected });
    expect(groups()[1]!.querySelector('.session-group-toggle')?.getAttribute('aria-expanded')).toBe(
      'true',
    );
    expect(rowById('b-1')?.classList.contains('is-active')).toBe(true);
    expect(JSON.parse(window.localStorage.getItem('truongcode.ui.sidebarCollapsed.v1') ?? '{}')).toEqual({
      version: 1,
      projects: [],
      inbox: ['archived'],
    });
  });

  it('allows collapsing the active group and keeps it collapsed across re-renders until navigation', () => {
    const props = render({ activeSessionId: 'a-1' });
    act(() => toggle(0).click());
    expect(toggle(0).getAttribute('aria-expanded')).toBe('false');
    expect(groups()[0]!.querySelectorAll('.session-row')).toHaveLength(0);
    expect(groups()[0]!.querySelector('[data-testid="sidebar-group-active-indicator"]')).not.toBeNull();
    // Re-rendering with the same active session does not auto-expand it.
    render({ activeSessionId: 'a-1' });
    expect(groups()[0]!.querySelector('.session-group-toggle')?.getAttribute('aria-expanded')).toBe(
      'false',
    );
    expect(props.onSelectSession).not.toHaveBeenCalled();
    // Navigating to another session re-reveals the group.
    render({ activeSessionId: 'a-2' });
    expect(groups()[0]!.querySelector('.session-group-toggle')?.getAttribute('aria-expanded')).toBe(
      'true',
    );
    expect(rowById('a-2')?.classList.contains('is-active')).toBe(true);
  });

  it('defaults to all expanded on small rails and collapses non-current groups on a 4+ project rail', () => {
    const delta = '/work/delta';
    const extraProjects: ProjectDto[] = [
      ...PROJECTS,
      { path: delta, name: 'delta', session_count: 1, updated_at: NOW - 30 * MIN },
    ];
    const sessions = [
      home(AURORA, { id: 'a-1', title: 'Aurora one' }),
      home(BOREALIS, { id: 'b-1', title: 'Borealis one' }),
      home(CINDER, { id: 'c-1', title: 'Cinder one' }),
      home(delta, { id: 'd-1', title: 'Delta one' }),
    ];
    render({
      projects: extraProjects,
      overview: { workspace_path: AURORA, projects: extraProjects, sessions },
      sessions: [session({ id: 'a-1', title: 'Aurora one' })],
      activeSessionId: 'a-1',
    });
    const sections = groups();
    expect(sections).toHaveLength(4);
    expect(
      sections.map((section) =>
        section.querySelector('.session-group-toggle')?.getAttribute('aria-expanded'),
      ),
    ).toEqual(['true', 'false', 'false', 'false']);
    expect(sections[0]!.querySelectorAll('.session-row')).toHaveLength(1);
    expect(sections[1]!.querySelectorAll('.session-row')).toHaveLength(0);
    // The current group is expanded; expanding a collapsed one persists the
    // now-explicit state and keeps it across a remount.
    act(() => sections[1]!.querySelector<HTMLButtonElement>('.session-group-toggle')!.click());
    expect(groups()[1]!.querySelectorAll('.session-row')).toHaveLength(1);
    act(() => root.unmount());
    root = createRoot(container);
    render({
      projects: extraProjects,
      overview: { workspace_path: AURORA, projects: extraProjects, sessions },
      sessions: [session({ id: 'a-1', title: 'Aurora one' })],
      activeSessionId: 'a-1',
    });
    expect(groups()[1]!.querySelector('.session-group-toggle')?.getAttribute('aria-expanded')).toBe(
      'true',
    );
    expect(groups()[2]!.querySelector('.session-group-toggle')?.getAttribute('aria-expanded')).toBe(
      'false',
    );
  });
});

describe('Sidebar — new-thread draft row (T71)', () => {
  const draftRow = () =>
    container.querySelector<HTMLButtonElement>('[data-testid="sidebar-new-thread-draft-row"]');
  const draftText = (text: string, extra: Partial<NonNullable<SidebarProps['newThreadDraft']>> = {}) => ({
    text,
    imageCount: 0,
    quoteCount: 0,
    flags: [],
    active: false,
    projectName: 'aurora',
    ...extra,
  });

  it('shows no row for an untouched new thread', () => {
    render({ activeSessionId: null, newThreadDraft: null, scope: 'current' });
    expect(draftRow()).toBeNull();
    expect(container.querySelector('[data-testid="sidebar-new-thread-draft"]')).toBeNull();
  });

  it('renders one draft row with snippet + Draft tag and opens the draft on click', () => {
    const props = render({
      activeSessionId: 'a-1',
      scope: 'all',
      newThreadDraft: draftText('Fix the sidebar\nand collapse tree'),
    });
    const row = draftRow()!;
    expect(row.querySelector('.session-row-title')?.textContent).toBe('Fix the sidebar');
    expect(row.querySelector('.session-row-draft-tag')?.textContent).toBe('Draft');
    expect(row.getAttribute('title')).toContain('New thread draft');
    expect(row.getAttribute('title')).toContain('aurora');
    expect(row.classList.contains('is-active')).toBe(false);
    expect(container.querySelectorAll('[data-testid="sidebar-new-thread-draft"]')).toHaveLength(1);
    act(() => row.click());
    expect(props.onOpenNewThreadDraft).toHaveBeenCalledTimes(1);
  });

  it('shows the New thread draft fallback for a choice/image-only draft, active + flagged', () => {
    render({
      activeSessionId: null,
      view: 'workbench',
      newThreadDraft: draftText('', {
        imageCount: 2,
        quoteCount: 1,
        flags: ['Accept edits', 'Agent: coach'],
        active: true,
      }),
      scope: 'current',
    });
    const row = draftRow()!;
    expect(row.querySelector('.session-row-title')?.textContent).toBe('New thread draft');
    expect(row.classList.contains('is-active')).toBe(true);
    expect(row.getAttribute('aria-current')).toBe('true');
    expect(row.getAttribute('title')).toContain('2 images');
    expect(row.getAttribute('title')).toContain('Accept edits');
    expect(row.getAttribute('title')).toContain('Agent: coach');
  });

  it('announces each staged count and distinct draft flag once, including the fallback title', () => {
    const props = render({
      activeSessionId: null,
      newThreadDraft: draftText('', {
        imageCount: 2,
        quoteCount: 1,
        flags: ['Agent: coach', 'Model: Example', '', 'Accept edits', 'Model: Example', '2 images'],
        active: true,
      }),
    });
    const row = draftRow()!;
    const label = 'New thread draft · 2 images · 1 quote · Agent: coach · Model: Example · Accept edits · aurora';
    expect(row.title).toBe(`${label} · click to open the draft`);
    expect(row.getAttribute('aria-label')).toBe(label);
    expect(row.getAttribute('aria-description')).toBe('Open the draft');
    expect(row.getAttribute('aria-current')).toBe('true');
    expect(row.querySelector('.session-row-title')?.textContent).toBe('New thread draft');
    expect(row.querySelector('.session-row-draft-tag')?.textContent).toBe('Draft');
    act(() => row.click());
    expect(props.onOpenNewThreadDraft).toHaveBeenCalledTimes(1);
  });

  it('preserves the plain draft title without flags or a workspace', () => {
    render({ newThreadDraft: draftText('Fix the parser', { projectName: 'No workspace' }) });
    const row = draftRow()!;
    expect(row.title).toBe('Fix the parser — New thread draft · click to open the draft');
    expect(row.getAttribute('aria-label')).toBe('Fix the parser — New thread draft');
    expect(row.getAttribute('aria-description')).toBe('Open the draft');
    expect(row.hasAttribute('aria-current')).toBe(false);
  });

  it('follows a project rename on a staged draft and keeps the selected workspace', () => {
    const props = render({
      newThreadDraft: draftText('Review', { imageCount: 1, fileCount: 1, quoteCount: 2 }),
      projectNames: new Map([[AURORA, 'Design']]),
    });
    const text = 'Review · 1 image · 1 file · 2 quotes — New thread draft · ';
    expect(draftRow()?.getAttribute('aria-label')).toBe(text + 'Design');
    render({ ...props, projectNames: new Map([[AURORA, 'Tools']]) });
    expect(draftRow()?.title).toBe(text + 'Tools · click to open the draft');
    render({ ...props, projectNames: new Map() });
    expect(draftRow()?.getAttribute('aria-label')).toBe(text + 'aurora');
    act(() => draftRow()!.click());
    expect(props.onOpenNewThreadDraft).toHaveBeenCalledTimes(1);
  });

  it('scopes retained attachment details to the matching local root', () => {
    const tray = { created: BOARD[0].created_at, workspace: AURORA, fileCount: 1, imageCount: 0, quoteCount: 1 };
    const props = render({ sessionAttachments: new Map([['a-1', tray], ['b-1', tray], ['a-child', tray]]) });
    expect(rowById('a-1')?.title).toContain('Draft · 1 file · 1 quote');
    expect(rowById('a-child')?.title).not.toContain('1 file');
    expect(rowById('b-1')?.title).not.toContain('1 file');
    render({ ...props, sessionAttachments: new Map([['a-1', { ...tray, created: tray.created + 1 }]]) });
    expect(rowById('a-1')?.title).not.toContain('1 file');
  });

  it('keeps the T66 fallback: a saved `new` draft shows while no session is open', () => {
    const props = render({
      activeSessionId: null,
      drafts: { new: 'typed while no session was open' },
      newThreadDraft: undefined,
    });
    expect(draftRow()?.querySelector('.session-row-title')?.textContent).toBe(
      'typed while no session was open',
    );
    act(() => draftRow()!.click());
    expect(props.onOpenNewThreadDraft).toHaveBeenCalledTimes(1);
    // With a session open the legacy fallback never invents a row.
    render({ activeSessionId: 'a-1', drafts: { new: 'typed while no session was open' }, newThreadDraft: undefined });
    expect(draftRow()).toBeNull();
  });
});

describe('Sidebar — T78 background Stop pending state', () => {
  it('marks only the targeted running row as Stopping… while other running rows stay Running', () => {
    render({ runningSessionIds: ['a-1', 'b-1'], stoppingSessionIds: ['a-1'] });
    const targeted = rowById('a-1')!;
    expect(targeted.getAttribute('data-running')).toBe('true');
    expect(targeted.getAttribute('data-stopping')).toBe('true');
    expect(targeted.classList.contains('is-stopping')).toBe(true);
    expect(targeted.querySelector('[data-testid="session-stopping-a-1"]')?.textContent).toBe(
      'Stopping…',
    );
    expect(targeted.getAttribute('title')).toContain('Stopping…');
    expect(targeted.querySelector('.session-row-running')?.getAttribute('title')).toBe(
      'Stopping…',
    );
    const other = rowById('b-1')!;
    expect(other.getAttribute('data-running')).toBe('true');
    expect(other.getAttribute('data-stopping')).toBeNull();
    expect(other.getAttribute('title')).toContain('Running');
    expect(other.getAttribute('title')).not.toContain('Stopping');
    expect(other.querySelector('[data-testid="session-stopping-b-1"]')).toBeNull();
  });

  it('ignores stale stopping ids for idle sessions', () => {
    render({ runningSessionIds: ['a-1'], stoppingSessionIds: ['a-2'] });
    const idle = rowById('a-2')!;
    expect(idle.getAttribute('data-stopping')).toBeNull();
    expect(idle.getAttribute('title')).not.toContain('Stopping');
    expect(container.querySelector('[data-testid^="session-stopping-"]')).toBeNull();
  });
});
