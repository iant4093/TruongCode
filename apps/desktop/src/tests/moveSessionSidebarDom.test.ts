// @vitest-environment jsdom
// T89 DOM tests: after a move the sidebar auto-expands the target project
// group (even if the user had collapsed it, or it only just appeared from the
// refreshed overview) and scrolls the moved row into view; the one-shot reveal
// never fights a later manual collapse.
import { act, createElement, type ComponentProps } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { HomeOverview, HomeSession, ProjectDto, SessionDto } from '../contract';
import { Sidebar } from '../components/Sidebar';
import {
  SIDEBAR_COLLAPSED_STORAGE_KEY,
  saveCollapsedGroups,
} from '../lib/sidebarCollapse';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const NOW = 1_800_000_000_000;
const MIN = 60_000;
const A = '/work/aurora';
const B = '/work/borealis';

const A_SESSION: SessionDto = {
  id: 'a-1',
  parent_id: null,
  title: 'Aurora thread',
  mode: 'build',
  model_id: 'muse-ember-1.1',
  created_at: NOW - 60 * MIN,
  updated_at: NOW - MIN,
};

const B_SESSION: SessionDto = {
  id: 'b-1',
  parent_id: null,
  title: 'Moved thread',
  mode: 'build',
  model_id: 'muse-ember-1.1',
  created_at: NOW - 30 * MIN,
  updated_at: NOW - 2 * MIN,
};

const PROJECTS: ProjectDto[] = [
  { path: A, name: 'aurora', session_count: 1, updated_at: NOW - MIN },
  { path: B, name: 'borealis', session_count: 1, updated_at: NOW - 2 * MIN },
];

function overviewWith(projects: ProjectDto[], sessions: HomeSession[]): HomeOverview {
  return { workspace_path: A, projects, sessions };
}

const MOVED_ROW: HomeSession = { ...B_SESSION, workspace_path: B };
const AURORA_ROW: HomeSession = { ...A_SESSION, workspace_path: A };

type SidebarProps = ComponentProps<typeof Sidebar>;

let container: HTMLDivElement;
let root: Root;
let scrollSpy: ReturnType<typeof vi.fn>;
let rafSpy: ReturnType<typeof vi.spyOn>;

beforeEach(() => {
  window.localStorage.clear();
  document.documentElement.style.removeProperty('--sidebar-width');
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
  scrollSpy = vi.fn();
  Object.defineProperty(HTMLElement.prototype, 'scrollIntoView', {
    configurable: true,
    writable: true,
    value: scrollSpy,
  });
  rafSpy = vi.spyOn(window, 'requestAnimationFrame').mockImplementation((callback) => {
    callback(0);
    return 1;
  });
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  rafSpy.mockRestore();
  vi.restoreAllMocks();
  window.localStorage.clear();
});

function baseProps(overrides: Partial<SidebarProps> = {}): SidebarProps {
  return {
    view: 'workbench',
    phase: 'ready',
    sessions: [A_SESSION],
    overview: overviewWith(PROJECTS, [AURORA_ROW, MOVED_ROW]),
    overviewLoading: false,
    overviewError: null,
    projects: PROJECTS,
    scope: 'all',
    pinnedIds: [],
    archivedIds: [],
    unreadIds: [],
    mutedIds: [],
    hiddenIds: [],
    pendingDeletedIds: [],
    activeSessionId: A_SESSION.id,
    runningSessionId: null,
    runningSessionIds: [],
    stoppingSessionIds: [],
    workspacePath: A,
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

const group = (path: string) =>
  document.querySelector<HTMLElement>(
    `[data-testid="sidebar-project-group"][data-project-path="${path}"]`,
  );
const toggle = (path: string) =>
  document.querySelector<HTMLButtonElement>(`[data-testid="sidebar-group-toggle-${path}"]`);
const row = (sessionId: string) =>
  document.querySelector<HTMLElement>(`.session-row[data-session-id="${sessionId}"]`);

function storedCollapsedProjects(): string[] {
  const raw = window.localStorage.getItem(SIDEBAR_COLLAPSED_STORAGE_KEY);
  if (raw === null) return [];
  const parsed = JSON.parse(raw) as { projects?: string[] };
  return parsed.projects ?? [];
}

describe('Sidebar — T89 reveal after moving a session', () => {
  it('expands a collapsed target project group and scrolls the moved row into view', () => {
    saveCollapsedGroups({ projects: [B], inbox: ['archived'] });
    render({ reveal: null });
    expect(toggle(B)?.getAttribute('aria-expanded')).toBe('false');
    expect(group(B)?.classList.contains('is-collapsed')).toBe(true);
    expect(row('b-1')).toBeNull();

    const reveal = { path: B, sessionId: 'b-1', nonce: 1 };
    act(() => {
      root.render(createElement(Sidebar, baseProps({ reveal })));
    });
    expect(toggle(B)?.getAttribute('aria-expanded')).toBe('true');
    expect(group(B)?.classList.contains('is-collapsed')).toBe(false);
    expect(row('b-1')).not.toBeNull();
    expect(scrollSpy).toHaveBeenCalled();
    // The collapse preference is persisted without B; Inbox state is kept.
    expect(storedCollapsedProjects()).not.toContain(B);
    const raw = JSON.parse(window.localStorage.getItem(SIDEBAR_COLLAPSED_STORAGE_KEY) ?? '{}');
    expect(raw.inbox).toEqual(['archived']);
  });

  it('waits for a target project that only appears after the overview refresh', () => {
    // Initially the target project is not in the overview at all (stale lists).
    const withoutB = PROJECTS.filter((project) => project.path !== B);
    const props = baseProps({
      overview: overviewWith(withoutB, [AURORA_ROW]),
      projects: withoutB,
    });
    const reveal = { path: B, sessionId: 'b-1', nonce: 1 };
    act(() => {
      root.render(createElement(Sidebar, { ...props, reveal }));
    });
    expect(group(B)).toBeNull();
    expect(row('b-1')).toBeNull();

    // Refreshed overview now includes borealis + the moved session: the pending
    // reveal expands the new group and scrolls its row into view.
    act(() => {
      root.render(
        createElement(Sidebar, {
          ...baseProps({ reveal }),
          overview: overviewWith(PROJECTS, [AURORA_ROW, MOVED_ROW]),
        }),
      );
    });
    expect(group(B)).not.toBeNull();
    expect(row('b-1')).not.toBeNull();
    expect(scrollSpy).toHaveBeenCalled();
  });

  it('does not re-expand the group after the user collapses it again (one-shot reveal)', () => {
    saveCollapsedGroups({ projects: [B], inbox: ['archived'] });
    const reveal = { path: B, sessionId: 'b-1', nonce: 1 };
    render({ reveal });
    expect(row('b-1')).not.toBeNull();

    // The user collapses the target group again after the move.
    act(() => {
      toggle(B)?.click();
    });
    expect(toggle(B)?.getAttribute('aria-expanded')).toBe('false');
    expect(row('b-1')).toBeNull();

    // Re-rendering with the same reveal request (e.g. session list refresh)
    // must not fight the user's manual collapse.
    act(() => {
      root.render(
        createElement(Sidebar, {
          ...baseProps({ reveal }),
          overview: overviewWith(PROJECTS, [AURORA_ROW, MOVED_ROW]),
        }),
      );
    });
    expect(toggle(B)?.getAttribute('aria-expanded')).toBe('false');
    expect(row('b-1')).toBeNull();

    // A genuinely new move (new nonce) reveals again.
    act(() => {
      root.render(
        createElement(Sidebar, {
          ...baseProps({ reveal: { ...reveal, nonce: 2 } }),
        }),
      );
    });
    expect(toggle(B)?.getAttribute('aria-expanded')).toBe('true');
    expect(row('b-1')).not.toBeNull();
  });
});
