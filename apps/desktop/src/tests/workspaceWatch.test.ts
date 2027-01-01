// T105 workspace filesystem-watch helpers: payload validation, workspace
// matching, open-file matching (exact / rename `from` / ancestor / rescan /
// truncated), kind merging, target selection and the frontend debounce
// scheduler. No DOM/Tauri here — the FileViewer/FilesPanel/QuickOpen DOM suites
// and Playwright mock-IPC QA cover the wiring.
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { WorkspaceFilesChangedEvent } from '../contract';
import {
  FILE_VIEWER_WATCH_DEBOUNCE_MS,
  MAX_WATCH_EVENT_PATHS,
  WORKSPACE_SURFACE_WATCH_DEBOUNCE_MS,
  createWorkspaceWatchScheduler,
  matchWorkspaceChange,
  mergeWorkspaceWatchKinds,
  normalizeRelativeWatchPath,
  normalizeWorkspacePath,
  parseWorkspaceFilesChangedEvent,
  workspacePathMatches,
  workspaceWatchTargets,
  type WorkspaceWatchMatch,
  type WorkspaceWatchSurface,
} from '../lib/workspaceWatch';

const WORKSPACE = '/Users/me/project';

function event(
  paths: WorkspaceFilesChangedEvent['paths'],
  overrides: Partial<WorkspaceFilesChangedEvent> = {},
): WorkspaceFilesChangedEvent {
  return {
    workspace: WORKSPACE,
    paths,
    count: paths.length,
    truncated: false,
    seq: 1,
    ...overrides,
  };
}

describe('T105 payload parsing + validation', () => {
  it('normalizes the workspace root and keeps valid changes', () => {
    const parsed = parseWorkspaceFilesChangedEvent({
      workspace: '/Users/me/project/',
      paths: [
        { path: 'src/app.ts', kind: 'changed' },
        { path: 'src/new.ts', kind: 'renamed', from: 'src/old.ts' },
        { path: 'gone.md', kind: 'removed', from: 'ignored-for-non-rename' },
        { path: 'bin/any.bin', kind: 'any' },
      ],
      count: 4,
      truncated: false,
      seq: 7,
    });
    expect(parsed).not.toBeNull();
    expect(parsed!.workspace).toBe(WORKSPACE);
    expect(parsed!.seq).toBe(7);
    expect(parsed!.count).toBe(4);
    expect(parsed!.truncated).toBe(false);
    expect(parsed!.paths).toEqual([
      { path: 'src/app.ts', kind: 'changed' },
      { path: 'src/new.ts', kind: 'renamed', from: 'src/old.ts' },
      { path: 'gone.md', kind: 'removed' },
      { path: 'bin/any.bin', kind: 'any' },
    ]);
  });

  it('drops malformed entries and rejects events that cannot be trusted', () => {
    expect(parseWorkspaceFilesChangedEvent(null)).toBeNull();
    expect(parseWorkspaceFilesChangedEvent('nope')).toBeNull();
    expect(parseWorkspaceFilesChangedEvent([])).toBeNull();
    expect(parseWorkspaceFilesChangedEvent({ paths: [] })).toBeNull();
    expect(parseWorkspaceFilesChangedEvent({ workspace: '/w' })).toBeNull();
    expect(
      parseWorkspaceFilesChangedEvent({ workspace: '/w', paths: 'src/a.ts' }),
    ).toBeNull();
    // Every entry invalid → treated as malformed (the stat poll reconciles).
    expect(
      parseWorkspaceFilesChangedEvent({
        workspace: '/w',
        paths: [
          { path: '/etc/passwd', kind: 'changed' },
          { path: '../outside.txt', kind: 'changed' },
          { path: 'src/a.ts', kind: 'exploded' },
          { path: '', kind: 'changed' },
          'junk',
        ],
        count: 5,
      }),
    ).toBeNull();
    // Invalid entries are dropped while valid ones survive.
    const mixed = parseWorkspaceFilesChangedEvent({
      workspace: '/w',
      paths: [
        { path: 'src/ok.ts', kind: 'changed' },
        { path: 'C:/Windows/system.ini', kind: 'changed' },
        { path: 'a/../b.ts', kind: 'changed' },
        { path: 'src/also-ok.ts', kind: 'created' },
      ],
      count: 4,
    });
    expect(mixed).not.toBeNull();
    expect(mixed!.paths).toEqual([
      { path: 'src/ok.ts', kind: 'changed' },
      { path: 'src/also-ok.ts', kind: 'created' },
    ]);
    // count never under-reports the parsed entries; truncated reflects the gap.
    expect(mixed!.count).toBe(4);
    expect(mixed!.truncated).toBe(true);
  });

  it('defaults count/truncated/seq and caps a hostile batch at 200 paths', () => {
    const paths = Array.from({ length: MAX_WATCH_EVENT_PATHS + 25 }, (_, index) => ({
      path: `f/${String(index).padStart(3, '0')}.txt`,
      kind: 'changed' as const,
    }));
    const parsed = parseWorkspaceFilesChangedEvent({ workspace: '/w', paths });
    expect(parsed).not.toBeNull();
    expect(parsed!.paths).toHaveLength(MAX_WATCH_EVENT_PATHS);
    expect(parsed!.count).toBe(MAX_WATCH_EVENT_PATHS + 25);
    expect(parsed!.truncated).toBe(true);
    expect(parsed!.seq).toBe(0);
    // An explicit truncated flag also sticks.
    const flagged = parseWorkspaceFilesChangedEvent({
      workspace: '/w',
      paths: [{ path: 'a.txt', kind: 'changed' }],
      count: 999,
      truncated: true,
      seq: 3,
    });
    expect(flagged!.truncated).toBe(true);
    expect(flagged!.count).toBe(999);
  });

  it('normalizes relative paths and rejects anything escaping the workspace', () => {
    expect(normalizeRelativeWatchPath('src/app.ts')).toBe('src/app.ts');
    expect(normalizeRelativeWatchPath('./src//app.ts')).toBe('src/app.ts');
    expect(normalizeRelativeWatchPath('src\\win\\app.ts')).toBe('src/win/app.ts');
    expect(normalizeRelativeWatchPath('.')).toBe('.');
    expect(normalizeRelativeWatchPath('/src/app.ts')).toBeNull();
    expect(normalizeRelativeWatchPath('C:/Windows/a.txt')).toBeNull();
    expect(normalizeRelativeWatchPath('../secret.txt')).toBeNull();
    expect(normalizeRelativeWatchPath('src/../../secret.txt')).toBeNull();
    expect(normalizeRelativeWatchPath('')).toBeNull();
    expect(normalizeRelativeWatchPath(null)).toBeNull();
  });

  it('normalizes workspace roots for comparison', () => {
    expect(normalizeWorkspacePath('/Users/me/project/')).toBe('/Users/me/project');
    expect(normalizeWorkspacePath('C:\\Users\\me\\project\\')).toBe('C:/Users/me/project');
    expect(normalizeWorkspacePath('/')).toBe('/');
    expect(normalizeWorkspacePath('C:/')).toBe('C:/');
    expect(normalizeWorkspacePath('')).toBeNull();
    expect(normalizeWorkspacePath(null)).toBeNull();
    expect(workspacePathMatches('/Users/me/project/', '/Users/me/project')).toBe(true);
    expect(workspacePathMatches('/Users/me/project', '/Users/me/project-2')).toBe(false);
    expect(workspacePathMatches('/Users/me/project', '')).toBe(false);
    expect(workspacePathMatches('/Users/me/project', '/Users/me/project ')).toBe(true);
  });
});

describe('T105 open-file matching', () => {
  it('matches exact paths with the coarse kind', () => {
    expect(matchWorkspaceChange(event([{ path: 'src/app.ts', kind: 'created' }]), 'src/app.ts')).toBe('changed');
    expect(matchWorkspaceChange(event([{ path: 'src/app.ts', kind: 'changed' }]), 'src/app.ts')).toBe('changed');
    expect(matchWorkspaceChange(event([{ path: 'src/app.ts', kind: 'removed' }]), 'src/app.ts')).toBe('removed');
    expect(matchWorkspaceChange(event([{ path: 'src/app.ts', kind: 'renamed' }]), 'src/app.ts')).toBe('renamed');
    expect(matchWorkspaceChange(event([{ path: 'src/app.ts', kind: 'any' }]), 'src/app.ts')).toBe('any');
    expect(matchWorkspaceChange(event([{ path: 'src/other.ts', kind: 'removed' }]), 'src/app.ts')).toBeNull();
    expect(matchWorkspaceChange(event([]), 'src/app.ts')).toBeNull();
    expect(matchWorkspaceChange(event([{ path: 'src/app.ts', kind: 'changed' }]), '')).toBeNull();
    expect(matchWorkspaceChange(event([{ path: 'src/app.ts', kind: 'changed' }]), '/abs/src/app.ts')).toBeNull();
  });

  it('treats case-only file reports as hints and preserves both original names', () => {
    const batch = parseWorkspaceFilesChangedEvent({
      workspace: WORKSPACE,
      paths: [{ path: 'Docs\\aGeNts.Md', kind: 'removed' }],
    });
    expect(batch?.paths).toEqual([{ path: 'Docs/aGeNts.Md', kind: 'removed' }]);
    if (!batch) throw new Error('Missing workspace event');
    expect(matchWorkspaceChange(batch, 'Docs/AGENTS.md')).toBe('any');
    expect(matchWorkspaceChange(batch, 'docs\\AGENTS.md')).toBe('any');
    // These two files can coexist on a case-sensitive volume.
    expect(matchWorkspaceChange(batch, 'Docs/aGeNts.Md')).toBe('removed');
    expect(batch.paths[0].path).toBe('Docs/aGeNts.Md');
    expect(matchWorkspaceChange(event([{ path: 'École/Claude.MD', kind: 'created' }]), 'école/CLAUDE.md'))
      .toBe('any');
  });

  it('checks both rename endpoints and complete ancestor segments without guessing identity', () => {
    const move = event([{ path: 'New/Agents.md', from: 'Old/Agents.md', kind: 'renamed' }]);
    expect(matchWorkspaceChange(move, 'new/AGENTS.md')).toBe('any');
    expect(matchWorkspaceChange(move, 'old/AGENTS.md')).toBe('any');
    const folder = event([{ path: 'New', from: 'Old', kind: 'renamed' }]);
    expect(matchWorkspaceChange(folder, 'new/AGENTS.md')).toBe('any');
    expect(matchWorkspaceChange(folder, 'old/AGENTS.md')).toBe('any');
    expect(matchWorkspaceChange(folder, 'newer/AGENTS.md')).toBeNull();
    expect(matchWorkspaceChange(folder, 'old-copy/AGENTS.md')).toBeNull();
    for (const path of ['other/agents.md', 'docs/.agents.md', 'docs/agents.md.bak', 'docs/agents.md/x']) {
      expect(matchWorkspaceChange(event([{ path, kind: 'changed' }]), 'Docs/AGENTS.md')).toBeNull();
    }
  });

  it('keeps exact and ancestor decisions ahead of possible aliases in either order', () => {
    const alias = { path: 'docs/agents.md', kind: 'removed' } as const;
    const exact = { path: 'Docs/AGENTS.md', kind: 'changed' } as const;
    const parent = { path: 'Docs', kind: 'removed' } as const;
    for (const paths of [[alias, exact], [exact, alias]]) {
      expect(matchWorkspaceChange(event(paths), exact.path)).toBe('changed');
      expect(matchWorkspaceChange(event(paths), alias.path)).toBe('removed');
    }
    for (const paths of [[alias, parent], [parent, alias]]) {
      expect(matchWorkspaceChange(event(paths), exact.path)).toBe('removed');
    }
    const renamed = event([{ path: alias.path, from: exact.path, kind: 'renamed' }]);
    expect(matchWorkspaceChange(renamed, exact.path)).toBe('removed');
    expect(matchWorkspaceChange(renamed, alias.path)).toBe('renamed');
  });

  it('maps paired and unpaired renames for the open path', () => {
    // Renamed away: the old side is the open file → treated as removed.
    const away = event([
      { path: 'src/new-name.ts', from: 'src/app.ts', kind: 'renamed' },
    ]);
    expect(matchWorkspaceChange(away, 'src/app.ts')).toBe('removed');
    // Renamed onto the open path → probe/refresh.
    expect(matchWorkspaceChange(away, 'src/new-name.ts')).toBe('renamed');
    // macOS FSEvents: unpaired rename on the open path → probe decides.
    const unpaired = event([{ path: 'src/app.ts', kind: 'renamed' }]);
    expect(matchWorkspaceChange(unpaired, 'src/app.ts')).toBe('renamed');
    // Moving a file into an ignored dir reports the watched old path as removed.
    const intoIgnored = event([{ path: 'src/app.ts', kind: 'removed' }]);
    expect(matchWorkspaceChange(intoIgnored, 'src/app.ts')).toBe('removed');
  });

  it('matches ancestor directory events and the rescan wildcard', () => {
    expect(
      matchWorkspaceChange(event([{ path: 'src', kind: 'removed' }]), 'src/app.ts'),
    ).toBe('removed');
    // An ancestor metadata/creation event is only a hint: probe the file.
    expect(
      matchWorkspaceChange(event([{ path: 'src', kind: 'changed' }]), 'src/app.ts'),
    ).toBe('any');
    expect(
      matchWorkspaceChange(event([{ path: 'src', kind: 'created' }]), 'src/app.ts'),
    ).toBe('any');
    // Renaming an ancestor directory away takes the open file with it.
    expect(
      matchWorkspaceChange(
        event([{ path: 'renamed-src', from: 'src', kind: 'renamed' }]),
        'src/app.ts',
      ),
    ).toBe('removed');
    expect(
      matchWorkspaceChange(event([{ path: 'src', kind: 'renamed' }]), 'src/app.ts'),
    ).toBe('renamed');
    // Sibling prefix is not an ancestor.
    expect(
      matchWorkspaceChange(event([{ path: 'src-extra', kind: 'removed' }]), 'src/app.ts'),
    ).toBeNull();
    // Root rescan wildcard (`.` from notify Flag::Rescan / EventKind::Any).
    expect(
      matchWorkspaceChange(event([{ path: '.', kind: 'any' }]), 'deep/nested/file.md'),
    ).toBe('any');
  });

  it('requires a probe for truncated batches that may omit the open path', () => {
    const partial = event([{ path: 'aaa.txt', kind: 'changed' }], {
      count: 500,
      truncated: true,
    });
    expect(matchWorkspaceChange(partial, 'zzz/open.ts')).toBe('any');
    // If the open path is present in the capped slice, its exact kind wins.
    expect(matchWorkspaceChange(partial, 'aaa.txt')).toBe('changed');
    const removedSlice = event(
      [
        { path: 'aaa.txt', kind: 'changed' },
        { path: 'zzz/open.ts', kind: 'removed' },
      ],
      { count: 500, truncated: true },
    );
    expect(matchWorkspaceChange(removedSlice, 'zzz/open.ts')).toBe('removed');
  });

  it('merges kinds inside one debounce window with removed sticky', () => {
    const cases: Array<[WorkspaceWatchMatch | null, WorkspaceWatchMatch | null, WorkspaceWatchMatch | null]> = [
      [null, 'changed', 'changed'],
      ['changed', null, 'changed'],
      ['changed', 'any', 'any'],
      ['any', 'renamed', 'renamed'],
      ['renamed', 'removed', 'removed'],
      ['removed', 'changed', 'removed'],
      ['removed', 'renamed', 'removed'],
      [null, null, null],
    ];
    for (const [previous, next, expected] of cases) {
      expect(mergeWorkspaceWatchKinds(previous, next)).toBe(expected);
      expect(mergeWorkspaceWatchKinds(next, previous)).toBe(expected);
    }
  });
});

describe('T105 surface targeting', () => {
  const base = {
    eventWorkspace: WORKSPACE,
    currentWorkspace: WORKSPACE,
    viewerOpen: true,
    viewerPath: 'src/app.ts',
    filesTabOpen: true,
    quickOpenOpen: true,
    paletteOpen: true,
  };

  it('targets every open surface for the displayed workspace', () => {
    expect(
      workspaceWatchTargets({
        ...base,
        event: event([{ path: 'src/app.ts', kind: 'changed' }]),
      }),
    ).toEqual({ viewer: 'changed', tree: true, quickOpen: true, palette: true });
  });

  it('limits a case-only hint to the open viewer in the exact workspace', () => {
    const options = {
      ...base,
      viewerPath: 'Src/App.ts',
      event: event([{ path: 'src/app.ts', kind: 'changed' }]),
    };
    expect(workspaceWatchTargets(options).viewer).toBe('any');
    expect(options.viewerPath).toBe('Src/App.ts');
    expect(workspaceWatchTargets({ ...options, viewerOpen: false }).viewer).toBeNull();
    expect(workspaceWatchTargets({ ...options, viewerPath: '../Src/App.ts' }).viewer).toBeNull();
    expect(workspaceWatchTargets({ ...options, currentWorkspace: WORKSPACE.toUpperCase() }))
      .toEqual({ viewer: null, tree: false, quickOpen: false, palette: false });
  });

  it('ignores other workspaces completely', () => {
    expect(
      workspaceWatchTargets({
        ...base,
        eventWorkspace: '/Users/me/other-project',
        event: event([{ path: 'src/app.ts', kind: 'changed' }]),
      }),
    ).toEqual({ viewer: null, tree: false, quickOpen: false, palette: false });
    expect(
      workspaceWatchTargets({
        ...base,
        currentWorkspace: '/Users/me/other-project',
        event: event([{ path: 'src/app.ts', kind: 'changed' }]),
      }),
    ).toEqual({ viewer: null, tree: false, quickOpen: false, palette: false });
  });

  it('ignores closed surfaces and unrelated paths', () => {
    expect(
      workspaceWatchTargets({
        ...base,
        viewerOpen: false,
        filesTabOpen: false,
        quickOpenOpen: false,
        paletteOpen: false,
        event: event([{ path: 'src/app.ts', kind: 'removed' }]),
      }),
    ).toEqual({ viewer: null, tree: false, quickOpen: false, palette: false });
    // The tree/quick-open/palette still refresh for a batch that misses the open file.
    expect(
      workspaceWatchTargets({
        ...base,
        event: event([{ path: 'docs/other.md', kind: 'created' }]),
      }),
    ).toEqual({ viewer: null, tree: true, quickOpen: true, palette: true });
    // A malformed parsed event never targets anything.
    expect(workspaceWatchTargets({ ...base, event: null })).toEqual({
      viewer: null,
      tree: false,
      quickOpen: false,
      palette: false,
    });
  });
});

describe('T105 frontend debounce scheduler', () => {
  afterEach(() => {
    vi.useRealTimers();
  });

  function setup() {
    vi.useFakeTimers();
    const viewerCalls: Array<{ kind: WorkspaceWatchMatch; workspace: string }> = [];
    const surfaceCalls: Array<{ surface: WorkspaceWatchSurface; workspace: string }> = [];
    const scheduler = createWorkspaceWatchScheduler({
      onViewerMatch: (kind, workspace) => viewerCalls.push({ kind, workspace }),
      onSurfaceRefresh: (surface, workspace) => surfaceCalls.push({ surface, workspace }),
    });
    return { scheduler, viewerCalls, surfaceCalls };
  }

  it('debounces the FileViewer for 80 ms and merges kinds in the window', () => {
    const { scheduler, viewerCalls } = setup();
    scheduler.viewer('changed', WORKSPACE);
    vi.advanceTimersByTime(FILE_VIEWER_WATCH_DEBOUNCE_MS - 1);
    expect(viewerCalls).toHaveLength(0);
    scheduler.viewer('removed', WORKSPACE);
    vi.advanceTimersByTime(1);
    // A trailing window opened by the first match; the later match merged in.
    expect(viewerCalls).toEqual([{ kind: 'removed', workspace: WORKSPACE }]);
    // After the flush a new match opens a fresh window.
    scheduler.viewer('changed', WORKSPACE);
    vi.advanceTimersByTime(FILE_VIEWER_WATCH_DEBOUNCE_MS);
    expect(viewerCalls).toEqual([
      { kind: 'removed', workspace: WORKSPACE },
      { kind: 'changed', workspace: WORKSPACE },
    ]);
    expect(FILE_VIEWER_WATCH_DEBOUNCE_MS).toBeGreaterThanOrEqual(50);
    expect(FILE_VIEWER_WATCH_DEBOUNCE_MS).toBeLessThanOrEqual(100);
  });

  it('drops only the previous tab’s pending watch batch on switch', () => {
    const { scheduler, viewerCalls, surfaceCalls } = setup();
    scheduler.viewer('removed', WORKSPACE);
    scheduler.surface('tree', WORKSPACE);
    scheduler.cancelViewer();
    scheduler.viewer('changed', WORKSPACE);
    vi.advanceTimersByTime(WORKSPACE_SURFACE_WATCH_DEBOUNCE_MS);
    expect(viewerCalls).toEqual([{ kind: 'changed', workspace: WORKSPACE }]);
    expect(surfaceCalls).toEqual([{ surface: 'tree', workspace: WORKSPACE }]);
  });

  it('coalesces tree/Quick Open/palette bursts to one refresh each per 150 ms', () => {
    const { scheduler, surfaceCalls } = setup();
    scheduler.surface('tree', WORKSPACE);
    vi.advanceTimersByTime(60);
    scheduler.surface('tree', WORKSPACE);
    scheduler.surface('quickOpen', WORKSPACE);
    scheduler.surface('tree', '/Users/me/other');
    vi.advanceTimersByTime(WORKSPACE_SURFACE_WATCH_DEBOUNCE_MS - 61);
    expect(surfaceCalls).toHaveLength(0);
    vi.advanceTimersByTime(1);
    // tree was queued at t=0 → flushes at 150; quickOpen was queued at t=60 →
    // its 150 ms window ends at 210.
    expect(surfaceCalls).toEqual([{ surface: 'tree', workspace: WORKSPACE }]);
    vi.advanceTimersByTime(60);
    expect(surfaceCalls).toEqual([
      { surface: 'tree', workspace: WORKSPACE },
      { surface: 'quickOpen', workspace: WORKSPACE },
    ]);
    // Each surface re-arms independently after its flush.
    scheduler.surface('palette', WORKSPACE);
    vi.advanceTimersByTime(WORKSPACE_SURFACE_WATCH_DEBOUNCE_MS);
    expect(surfaceCalls.at(-1)).toEqual({ surface: 'palette', workspace: WORKSPACE });
    expect(surfaceCalls).toHaveLength(3);
  });

  it('cancel clears every pending callback (unmount)', () => {
    const { scheduler, viewerCalls, surfaceCalls } = setup();
    scheduler.viewer('removed', WORKSPACE);
    scheduler.surface('tree', WORKSPACE);
    scheduler.surface('quickOpen', WORKSPACE);
    scheduler.cancel();
    vi.advanceTimersByTime(1000);
    expect(viewerCalls).toHaveLength(0);
    expect(surfaceCalls).toHaveLength(0);
    // The scheduler is reusable after a cancel (no stale kind leaks in).
    scheduler.viewer('changed', WORKSPACE);
    vi.advanceTimersByTime(FILE_VIEWER_WATCH_DEBOUNCE_MS);
    expect(viewerCalls).toEqual([{ kind: 'changed', workspace: WORKSPACE }]);
  });
});
