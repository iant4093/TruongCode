// Pure helpers behind the OpenCode-style project switcher and top-bar
// breadcrumb. No DOM or Tauri required.
import { describe, expect, it } from 'vitest';
import type { ProjectDto } from '../contract';
import {
  normalizeProjectPath,
  projectMenuEntries,
  projectMenuMeta,
  projectSessionLabel,
  sameProjectPath,
  shellBreadcrumb,
} from '../lib/projects';

const NOW = 1_800_000_000_000;

function project(overrides: Partial<ProjectDto> = {}): ProjectDto {
  return {
    path: '/work/aurora',
    name: 'aurora',
    session_count: 3,
    updated_at: NOW - 5 * 60_000,
    ...overrides,
  };
}

describe('normalizeProjectPath', () => {
  it('strips trailing slashes and converts Windows separators', () => {
    expect(normalizeProjectPath('/work/tc-work/')).toBe('/work/tc-work');
    expect(normalizeProjectPath('/work/tc-work')).toBe('/work/tc-work');
    expect(normalizeProjectPath('C:\\work\\demo\\')).toBe('C:/work/demo');
    expect(normalizeProjectPath('  /work/demo/  ')).toBe('/work/demo');
  });

  it('keeps filesystem roots intact', () => {
    expect(normalizeProjectPath('/')).toBe('/');
    expect(normalizeProjectPath('///')).toBe('/');
    expect(normalizeProjectPath('C:\\')).toBe('C:/');
    expect(normalizeProjectPath('C:')).toBe('C:/');
    expect(normalizeProjectPath('c:/')).toBe('c:/');
  });

  it('handles empty and missing values', () => {
    expect(normalizeProjectPath('')).toBe('');
    expect(normalizeProjectPath('   ')).toBe('');
    expect(normalizeProjectPath(null)).toBe('');
    expect(normalizeProjectPath(undefined)).toBe('');
  });

  it('normalizes UNC-style paths without inventing a basename', () => {
    expect(normalizeProjectPath('\\\\server\\share\\')).toBe('//server/share');
  });
});

describe('sameProjectPath', () => {
  it('matches paths that differ only by trailing separator or slash style', () => {
    expect(sameProjectPath('/work/demo/', '/work/demo')).toBe(true);
    expect(sameProjectPath('C:\\work\\demo', 'C:/work/demo/')).toBe(true);
    expect(sameProjectPath('/', '/')).toBe(true);
  });

  it('rejects different paths and empty values', () => {
    expect(sameProjectPath('/work/demo', '/work/other')).toBe(false);
    expect(sameProjectPath('', '')).toBe(false);
    expect(sameProjectPath(null, '/work/demo')).toBe(false);
  });
});

describe('projectMenuEntries', () => {
  it('pins the current project first even when the host ordered another first', () => {
    const entries = projectMenuEntries(
      [
        project({ path: '/work/recent', name: 'recent', session_count: 4, updated_at: NOW - 60_000 }),
        project({ path: '/work/aurora', name: 'aurora', session_count: 1, updated_at: NOW - 3_600_000 }),
      ],
      '/work/aurora',
    );
    expect(entries.map((entry) => entry.path)).toEqual(['/work/aurora', '/work/recent']);
    expect(entries.map((entry) => entry.current)).toEqual([true, false]);
  });

  it('marks the current row when paths differ only by a trailing slash', () => {
    const entries = projectMenuEntries([project({ path: '/work/aurora', name: 'aurora' })], '/work/aurora/');
    expect(entries).toHaveLength(1);
    expect(entries[0]?.current).toBe(true);
    expect(entries[0]?.name).toBe('aurora');
  });

  it('synthesizes the current project when the host list has not caught up', () => {
    const entries = projectMenuEntries(
      [project({ path: '/work/recent', name: 'recent', session_count: 2, updated_at: NOW - 30_000 })],
      '/work/tc-work',
    );
    expect(entries).toHaveLength(2);
    expect(entries[0]).toEqual({
      path: '/work/tc-work',
      name: 'tc-work',
      sessionCount: 0,
      updatedAt: 0,
      current: true,
    });
    expect(entries[1]?.path).toBe('/work/recent');
  });

  it('sorts non-current projects by most recently used, then path', () => {
    const entries = projectMenuEntries(
      [
        project({ path: '/work/old', name: 'old', session_count: 1, updated_at: NOW - 90_000_000 }),
        project({ path: '/work/zeta', name: 'zeta', session_count: 2, updated_at: NOW - 10_000 }),
        project({ path: '/work/alpha', name: 'alpha', session_count: 2, updated_at: NOW - 10_000 }),
        project({ path: '/work/newest', name: 'newest', session_count: 1, updated_at: NOW - 1_000 }),
      ],
      '/work/current',
    );
    expect(entries.map((entry) => entry.name)).toEqual([
      'current',
      'newest',
      'alpha',
      'zeta',
      'old',
    ]);
  });

  it('drops empty paths and merges duplicate rows instead of rendering them twice', () => {
    const entries = projectMenuEntries(
      [
        project({ path: '', name: '' }),
        project({ path: '/work/aurora', name: '', session_count: 1, updated_at: NOW - 20_000 }),
        project({ path: '/work/aurora/', name: 'Aurora', session_count: 3, updated_at: NOW - 10_000 }),
      ],
      '/work/aurora',
    );
    expect(entries).toHaveLength(1);
    expect(entries[0]).toMatchObject({
      path: '/work/aurora',
      name: 'Aurora',
      sessionCount: 3,
      updatedAt: NOW - 10_000,
      current: true,
    });
  });

  it('falls back to the path basename when the host sends no name', () => {
    const entries = projectMenuEntries([project({ path: '/work/aurora/', name: '  ' })], '');
    expect(entries[0]?.name).toBe('aurora');
    expect(entries[0]?.current).toBe(false);
  });

  it('sorts every row by recency when there is no current workspace', () => {
    const entries = projectMenuEntries(
      [
        project({ path: '/work/one', session_count: 1, updated_at: 10 }),
        project({ path: '/work/two', session_count: 1, updated_at: 20 }),
      ],
      '',
    );
    expect(entries.map((entry) => entry.path)).toEqual(['/work/two', '/work/one']);
    expect(entries.every((entry) => !entry.current)).toBe(true);
  });

  it('coerces invalid counts and timestamps without throwing', () => {
    const entries = projectMenuEntries(
      [
        project({
          path: '/work/weird',
          name: 'weird',
          session_count: Number.NaN,
          updated_at: Number.NaN,
        }),
      ],
      '/work/feature',
    );
    expect(entries[1]).toMatchObject({ sessionCount: 0, updatedAt: 0, current: false });
    const [current] = entries;
    expect(current?.sessionCount).toBe(0);
    expect(current?.updatedAt).toBe(0);
  });
});

describe('projectSessionLabel', () => {
  it('pluralizes top-level session counts', () => {
    expect(projectSessionLabel(0)).toBe('No sessions');
    expect(projectSessionLabel(-2)).toBe('No sessions');
    expect(projectSessionLabel(1)).toBe('1 session');
    expect(projectSessionLabel(2)).toBe('2 sessions');
    expect(projectSessionLabel(12)).toBe('12 sessions');
  });
});

describe('projectMenuMeta', () => {
  it('shows just the count when the project has never been used', () => {
    expect(projectMenuMeta({ sessionCount: 0, updatedAt: 0 }, NOW)).toBe('No sessions');
    expect(projectMenuMeta({ sessionCount: 4, updatedAt: 0 }, NOW)).toBe('4 sessions');
  });

  it('appends the relative last-used time', () => {
    expect(projectMenuMeta({ sessionCount: 3, updatedAt: NOW - 5 * 60_000 }, NOW)).toBe(
      '3 sessions · 5m ago',
    );
    expect(projectMenuMeta({ sessionCount: 1, updatedAt: NOW - 2 * 3_600_000 }, NOW)).toBe(
      '1 session · 2h ago',
    );
  });
});

describe('shellBreadcrumb', () => {
  it('shows project / session title when the workbench is ready', () => {
    expect(
      shellBreadcrumb({
        view: 'workbench',
        ready: true,
        workspacePath: '/Users/ian/projects/tc-work',
        sessionTitle: 'Add stats module',
      }),
    ).toEqual({ project: 'tc-work', title: 'Add stats module' });
  });

  it('keeps a root workspace as the project crumb', () => {
    expect(
      shellBreadcrumb({
        view: 'workbench',
        ready: true,
        workspacePath: '/',
        sessionTitle: 'New thread',
      }),
    ).toEqual({ project: '/', title: 'New thread' });
  });

  it('falls back to New thread when there is a workspace but no session title', () => {
    expect(
      shellBreadcrumb({
        view: 'workbench',
        ready: true,
        workspacePath: '/work/aurora',
        sessionTitle: '   ',
      }),
    ).toEqual({ project: 'aurora', title: 'New thread' });
  });

  it('falls back to the view title when there is no workspace', () => {
    expect(
      shellBreadcrumb({
        view: 'workbench',
        ready: true,
        workspacePath: '',
        sessionTitle: 'Orphan title',
      }),
    ).toEqual({ project: null, title: 'Workbench' });
  });

  it('uses the view title for Home and Search sessions', () => {
    expect(
      shellBreadcrumb({
        view: 'home',
        ready: true,
        workspacePath: '/work/aurora',
        sessionTitle: 'Harden the AgentRunner step counter',
      }),
    ).toEqual({ project: null, title: 'Home' });
    expect(
      shellBreadcrumb({
        view: 'search',
        ready: true,
        workspacePath: '/work/aurora',
        sessionTitle: 'Harden the AgentRunner step counter',
      }),
    ).toEqual({ project: null, title: 'Search sessions' });
  });

  it('falls back to the view title while loading, in setup and in Settings', () => {
    expect(
      shellBreadcrumb({
        view: 'workbench',
        ready: false,
        workspacePath: '/work/aurora',
        sessionTitle: 'Title',
      }),
    ).toEqual({ project: null, title: 'Workbench' });
    expect(
      shellBreadcrumb({
        view: 'settings',
        ready: true,
        workspacePath: '/work/aurora',
        sessionTitle: 'Title',
      }),
    ).toEqual({ project: null, title: 'Settings' });
    expect(
      shellBreadcrumb({
        view: 'workbench',
        ready: true,
        setupReconfigure: true,
        workspacePath: '/work/aurora',
        sessionTitle: 'Title',
      }),
    ).toEqual({ project: null, title: 'Setup' });
  });
});
