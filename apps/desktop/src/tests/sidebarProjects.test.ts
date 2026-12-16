// T62 pure helpers behind the hybrid project/session rail: scope defaults,
// project merging, grouped model construction (board + cross-workspace
// overview merge, children, overlay filtering, counts, ordering) and the
// cross-project open/menu target policy. No DOM or Tauri required.
import { describe, expect, it } from 'vitest';
import type { HomeOverview, HomeSession, ProjectDto, SessionDto } from '../contract';
import { homeSessionToDto } from '../lib/home';
import {
  HOME_OVERVIEW_SESSION_LIMIT,
  buildSidebarModel,
  collectSidebarProjects,
  effectiveSidebarScope,
  overviewMayBeTruncated,
  resolveSidebarSessionTarget,
  sidebarScopeLabel,
  type SidebarModelInput,
  type SidebarProject,
} from '../lib/sidebarProjects';

const NOW = 1_800_000_000_000;
const MIN = 60_000;
const AURORA = '/work/aurora';
const BOREALIS = '/work/borealis';
const CINDER = '/work/cinder';

function project(overrides: Partial<ProjectDto> = {}): ProjectDto {
  return {
    path: AURORA,
    name: 'aurora',
    session_count: 0,
    updated_at: NOW,
    ...overrides,
  };
}

function session(overrides: Partial<SessionDto> = {}): SessionDto {
  return {
    id: 's1',
    parent_id: null,
    title: 'Thread',
    mode: 'build',
    model_id: 'muse-ember-1.1',
    created_at: NOW - 10 * MIN,
    updated_at: NOW - MIN,
    ...overrides,
  };
}

function home(workspacePath: string, overrides: Partial<HomeSession> = {}): HomeSession {
  const base = session(overrides);
  return { ...base, workspace_path: workspacePath };
}

function overviewOf(
  projects: ProjectDto[],
  sessions: HomeSession[],
  workspacePath = AURORA,
): HomeOverview {
  return { workspace_path: workspacePath, projects, sessions };
}

function input(overrides: Partial<SidebarModelInput> = {}): SidebarModelInput {
  return {
    projects: [],
    overview: null,
    workspacePath: AURORA,
    sessions: [],
    ...overrides,
  };
}

const names = (model: ReturnType<typeof buildSidebarModel>) =>
  model.groups.map((group) => group.name);
const ids = (rows: readonly { session: SessionDto }[]) => rows.map((row) => row.session.id);

describe('effectiveSidebarScope (T62 defaults)', () => {
  it('auto: All projects when more than one project is visible, else the current one', () => {
    expect(effectiveSidebarScope('auto', 0)).toBe('current');
    expect(effectiveSidebarScope('auto', 1)).toBe('current');
    expect(effectiveSidebarScope('auto', 2)).toBe('all');
    expect(effectiveSidebarScope('auto', 7)).toBe('all');
  });

  it('explicit choices always win over the project count', () => {
    expect(effectiveSidebarScope('all', 1)).toBe('all');
    expect(effectiveSidebarScope('all', 0)).toBe('all');
    expect(effectiveSidebarScope('current', 5)).toBe('current');
  });
});

describe('collectSidebarProjects', () => {
  it('merges overview + list_projects, normalizes paths and dedupes by path', () => {
    const list = collectSidebarProjects(
      [
        project({ path: `${AURORA}/`, name: '', session_count: 2, updated_at: NOW - 50 * MIN }),
        project({ path: BOREALIS, name: 'borealis', session_count: 4, updated_at: NOW - 20 * MIN }),
        project({ path: BOREALIS, name: 'Borealis', session_count: 6, updated_at: NOW - 10 * MIN }),
        project({ path: '', name: 'empty' }),
      ],
      [
        project({ path: AURORA, name: 'aurora', session_count: 3, updated_at: NOW - MIN }),
        project({ path: CINDER, name: 'cinder', session_count: 1, updated_at: NOW - 30 * MIN }),
      ],
      AURORA,
    );
    expect(list.map((entry) => entry.path)).toEqual([AURORA, BOREALIS, CINDER]);
    expect(list.map((entry) => entry.isCurrent)).toEqual([true, false, false]);
    expect(list[0]).toMatchObject({
      name: 'aurora',
      sessionCount: 3,
      updatedAt: NOW - MIN,
      isCurrent: true,
    });
    // Duplicate BOREALIS rows merge: newer timestamp + higher count + host name.
    expect(list[1]).toMatchObject({
      name: 'Borealis',
      sessionCount: 6,
      updatedAt: NOW - 10 * MIN,
      isCurrent: false,
    });
  });

  it('orders current first, then newest-used, then path', () => {
    const list = collectSidebarProjects(
      [
        project({ path: '/work/old', name: 'old', updated_at: NOW - 90 * MIN }),
        project({ path: '/work/zeta', updated_at: NOW - 5 * MIN, name: 'zeta' }),
        project({ path: '/work/alpha', updated_at: NOW - 5 * MIN, name: 'alpha' }),
        project({ path: AURORA, updated_at: NOW - 60 * MIN, name: 'aurora' }),
      ],
      [],
      AURORA,
    );
    expect(list.map((entry) => entry.name)).toEqual(['aurora', 'alpha', 'zeta', 'old']);
  });

  it('synthesizes the current workspace when neither source lists it yet', () => {
    const list = collectSidebarProjects(
      [project({ path: BOREALIS, name: 'borealis', updated_at: NOW - MIN })],
      [],
      AURORA,
    );
    expect(list[0]).toEqual({
      path: AURORA,
      name: 'aurora',
      isCurrent: true,
      sessionCount: 0,
      updatedAt: 0,
    });
    expect(list[1]?.path).toBe(BOREALIS);
  });

  it('returns no projects when there is no workspace path and no project rows', () => {
    expect(collectSidebarProjects([], [], '')).toEqual([]);
    expect(collectSidebarProjects([], [], '   ')).toEqual([]);
  });
});

describe('sidebarScopeLabel', () => {
  const projects: SidebarProject[] = [
    { path: AURORA, name: 'aurora', isCurrent: true, sessionCount: 2, updatedAt: NOW },
    { path: BOREALIS, name: 'borealis', isCurrent: false, sessionCount: 1, updatedAt: NOW - MIN },
  ];

  it('All projects wins for the grouped scope; otherwise the active project name', () => {
    expect(sidebarScopeLabel('all', projects, AURORA)).toBe('All projects');
    expect(sidebarScopeLabel('all', [], AURORA)).toBe('All projects');
    expect(sidebarScopeLabel('current', projects, AURORA)).toBe('aurora');
  });

  it('falls back to the workspace basename when projects are not loaded yet', () => {
    expect(sidebarScopeLabel('current', [], '/work/deep/project/')).toBe('project');
    expect(sidebarScopeLabel('current', [], '')).toBe('No workspace');
  });
});

describe('buildSidebarModel — all projects grouped (T62)', () => {
  const projects = [
    project({ path: AURORA, name: 'aurora', session_count: 2, updated_at: NOW }),
    project({ path: BOREALIS, name: 'borealis', session_count: 4, updated_at: NOW - 10 * MIN }),
    project({ path: CINDER, name: 'cinder', session_count: 1, updated_at: NOW - 30 * MIN }),
  ];
  const auroraTop = session({
    id: 'a-top',
    title: 'Aurora top',
    updated_at: NOW - MIN,
    created_at: NOW - 20 * MIN,
  });
  const auroraOld = session({
    id: 'a-old',
    title: 'Aurora old',
    updated_at: NOW - 8 * MIN,
    created_at: NOW - 30 * MIN,
  });
  const auroraChild = session({
    id: 'a-child',
    parent_id: 'a-top',
    title: 'Aurora child',
    mode: 'explore',
    updated_at: NOW - 2 * MIN,
  });
  const bNew = home(BOREALIS, {
    id: 'b-new',
    title: 'Borealis new',
    updated_at: NOW - 3 * MIN,
    created_at: NOW - 40 * MIN,
  });
  const bOld = home(BOREALIS, {
    id: 'b-old',
    title: 'Borealis old',
    updated_at: NOW - 40 * MIN,
    created_at: NOW - 70 * MIN,
  });
  const cOnly = home(CINDER, {
    id: 'c-only',
    title: 'Cinder only',
    updated_at: NOW - 50 * MIN,
    created_at: NOW - 80 * MIN,
  });
  const overview = overviewOf(
    projects,
    [
      // Overview also returns active-workspace top-level rows: they must merge
      // with the board list without duplicates (board wins).
      { ...auroraTop, workspace_path: AURORA },
      bNew,
      bOld,
      cOnly,
      { ...auroraOld, workspace_path: AURORA },
    ],
    AURORA,
  );

  function model(overrides: Partial<SidebarModelInput> = {}) {
    return buildSidebarModel(
      input({
        projects,
        overview,
        sessions: [auroraTop, auroraOld, auroraChild],
        ...overrides,
      }),
    );
  }

  it('groups every visible project in project order with the active one marked and first', () => {
    const built = model();
    expect(names(built)).toEqual(['aurora', 'borealis', 'cinder']);
    expect(built.groups.map((group) => group.isCurrent)).toEqual([true, false, false]);
    expect(built.groups.map((group) => group.path)).toEqual([AURORA, BOREALIS, CINDER]);
    expect(built.groups.map((group) => group.sessionCount)).toEqual([2, 2, 1]);
    expect(built.groups.map((group) => group.totalCount)).toEqual([2, 4, 1]);
  });

  it('merges board + overview deterministically with no duplicate rows', () => {
    const built = model();
    expect(ids(built.groups[0]!.rows)).toEqual(['a-top', 'a-child', 'a-old']);
    expect(ids(built.groups[1]!.rows)).toEqual(['b-new', 'b-old']);
    expect(ids(built.groups[2]!.rows)).toEqual(['c-only']);
    const allIds = built.groups.flatMap((group) => ids(group.rows));
    expect(new Set(allIds).size).toBe(allIds.length);
    expect(allIds).toHaveLength(6);
    // Repeated calls are stable.
    expect(model()).toEqual(built);
  });

  it('keeps children nested under their parent with the project identity attached', () => {
    const built = model();
    const rows = built.groups[0]!.rows;
    expect(rows.map((row) => [row.session.id, row.depth, row.isChild])).toEqual([
      ['a-top', 0, false],
      ['a-child', 1, true],
      ['a-old', 0, false],
    ]);
    expect(rows.every((row) => row.workspacePath === AURORA && row.projectName === 'aurora')).toBe(
      true,
    );
    expect(built.groups[1]!.rows.every((row) => row.workspacePath === BOREALIS)).toBe(true);
    // sessionCount counts top-level threads only (children excluded).
    expect(built.groups[0]!.sessionCount).toBe(2);
  });

  it('applies pinned-first ordering inside each project group (children follow their parent)', () => {
    const built = model({ pinnedIds: ['a-old', 'b-old'] });
    expect(ids(built.groups[0]!.rows)).toEqual(['a-old', 'a-top', 'a-child']);
    expect(ids(built.groups[1]!.rows)).toEqual(['b-old', 'b-new']);
    // Pinning a child does not promote it or hide the parent.
    const childPinned = model({ pinnedIds: ['a-child'] });
    expect(ids(childPinned.groups[0]!.rows)).toEqual(['a-top', 'a-child', 'a-old']);
  });

  it('dedupes a session that appears in both the board and a wrong project overview row', () => {
    const built = model({
      overview: overviewOf(
        projects,
        [{ ...auroraTop, workspace_path: BOREALIS }, bNew, bOld, cOnly],
        AURORA,
      ),
    });
    // Board wins: a-top stays in aurora and is not repeated under borealis.
    expect(ids(built.groups[0]!.rows)).toEqual(['a-top', 'a-child', 'a-old']);
    expect(ids(built.groups[1]!.rows)).toEqual(['b-new', 'b-old']);
  });

  it('omits empty non-current project groups but keeps the active project header', () => {
    const built = buildSidebarModel(
      input({
        projects: [
          project({ path: AURORA, name: 'aurora', session_count: 0, updated_at: NOW }),
          project({ path: BOREALIS, name: 'borealis', session_count: 2, updated_at: NOW - MIN }),
          project({ path: CINDER, name: 'cinder', session_count: 0, updated_at: NOW - 2 * MIN }),
        ],
        overview: overviewOf(
          [
            project({ path: AURORA, name: 'aurora', session_count: 0, updated_at: NOW }),
            project({ path: BOREALIS, name: 'borealis', session_count: 2, updated_at: NOW - MIN }),
            project({ path: CINDER, name: 'cinder', session_count: 0, updated_at: NOW - 2 * MIN }),
          ],
          [bNew, bOld],
        ),
        workspacePath: AURORA,
        sessions: [],
      }),
    );
    expect(names(built)).toEqual(['aurora', 'borealis']);
    expect(built.groups[0]!.rows).toEqual([]);
    expect(built.groups[0]!.isCurrent).toBe(true);
    expect(built.groups[0]!.sessionCount).toBe(0);
  });

  it('keeps the single active project as an empty group when nothing exists yet', () => {
    const built = buildSidebarModel(
      input({
        projects: [project({ path: AURORA, name: 'aurora', session_count: 0 })],
        workspacePath: AURORA,
        sessions: [],
      }),
    );
    expect(names(built)).toEqual(['aurora']);
    expect(built.groups[0]!.rows).toEqual([]);
  });

  it('returns no groups for a workspace-less, project-less, session-less state', () => {
    expect(buildSidebarModel(input({ workspacePath: '', sessions: [] }))).toEqual({
      projects: [],
      groups: [],
    });
  });

  it('synthesizes a group for overview rows from a workspace missing in the project list', () => {
    const built = buildSidebarModel(
      input({
        projects: [project({ path: AURORA, name: 'aurora', session_count: 1 })],
        overview: overviewOf(
          [project({ path: AURORA, name: 'aurora', session_count: 1 })],
          [
            home('/work/missing', { id: 'm-1', updated_at: NOW - 2 * MIN }),
            home('/work/missing', { id: 'm-2', updated_at: NOW - 20 * MIN }),
            home('/work/other', { id: 'o-1', updated_at: NOW - 5 * MIN }),
          ],
        ),
        workspacePath: AURORA,
        sessions: [],
      }),
    );
    expect(names(built)).toEqual(['aurora', 'missing', 'other']);
    expect(ids(built.groups[1]!.rows)).toEqual(['m-1', 'm-2']);
    expect(ids(built.groups[2]!.rows)).toEqual(['o-1']);
    expect(built.groups[1]!.isCurrent).toBe(false);
    expect(built.groups[1]!.totalCount).toBe(2);
  });

  it('works with overview still loading (projects loaded, no overview sessions yet)', () => {
    const built = buildSidebarModel(
      input({
        projects: [
          project({ path: AURORA, name: 'aurora', session_count: 1 }),
          project({ path: BOREALIS, name: 'borealis', session_count: 2 }),
        ],
        overview: null,
        workspacePath: AURORA,
        sessions: [auroraTop],
      }),
    );
    expect(names(built)).toEqual(['aurora']);
    expect(ids(built.groups[0]!.rows)).toEqual(['a-top']);
  });

  it('keeps board sessions in the current group when no project list has loaded at all', () => {
    const built = buildSidebarModel(
      input({ projects: [], overview: null, workspacePath: AURORA, sessions: [auroraTop] }),
    );
    expect(names(built)).toEqual(['aurora']);
    expect(ids(built.groups[0]!.rows)).toEqual(['a-top']);
  });

  it('merges an overview-only active-workspace row the board snapshot is missing', () => {
    const built = buildSidebarModel(
      input({
        projects,
        overview: overviewOf(projects, [
          { ...auroraTop, workspace_path: AURORA },
          home(AURORA, { id: 'a-extra', title: 'Aurora extra', updated_at: NOW - 30 * MIN }),
          bNew,
        ]),
        workspacePath: AURORA,
        sessions: [auroraTop],
      }),
    );
    expect(ids(built.groups[0]!.rows)).toEqual(['a-top', 'a-extra']);
    expect(ids(built.groups[1]!.rows)).toEqual(['b-new']);
  });
});

describe('buildSidebarModel — overlay filtering across projects', () => {
  const projects = [
    project({ path: AURORA, name: 'aurora', session_count: 3, updated_at: NOW }),
    project({ path: BOREALIS, name: 'borealis', session_count: 3, updated_at: NOW - MIN }),
  ];
  const boardA = session({ id: 'a-1', title: 'A1', updated_at: NOW - MIN });
  const boardAOld = session({ id: 'a-2', title: 'A2', updated_at: NOW - 4 * MIN });
  const childA = session({ id: 'a-child', parent_id: 'a-1', title: 'A child' });
  const b1 = home(BOREALIS, { id: 'b-1', updated_at: NOW - 2 * MIN });
  const b2 = home(BOREALIS, { id: 'b-2', updated_at: NOW - 3 * MIN });
  const b3 = home(BOREALIS, { id: 'b-3', updated_at: NOW - 5 * MIN });

  function model(overrides: Partial<SidebarModelInput> = {}) {
    return buildSidebarModel(
      input({
        projects,
        overview: overviewOf(projects, [b1, b2, b3, { ...boardA, workspace_path: AURORA }]),
        sessions: [boardA, boardAOld, childA],
        ...overrides,
      }),
    );
  }

  it('drops archived/hidden/pending-deleted cross-project rows and keeps other rows', () => {
    const built = model({
      archivedIds: ['b-1', 'a-2'],
      hiddenIds: ['b-2'],
      pendingDeletedIds: ['b-3'],
    });
    expect(ids(built.groups[0]!.rows)).toEqual(['a-1', 'a-child']);
    expect(built.groups[1]).toBeUndefined();
    expect(built.groups[0]!.sessionCount).toBe(1);
    expect(built.groups[0]!.totalCount).toBe(3);
  });

  it('drops the children of an archived/hidden parent in the active project', () => {
    const built = model({ archivedIds: ['a-1'] });
    expect(ids(built.groups[0]!.rows)).toEqual(['a-2']);
  });

  it('keeps the active thread visible even when archived/hidden (children still follow the parent rule)', () => {
    const built = model({ archivedIds: ['a-1'], activeSessionId: 'a-1' });
    // `filterVisibleSessions` keeps the open thread itself; its child stays
    // hidden while the parent is archived (same rule as the pre-T62 rail).
    expect(ids(built.groups[0]!.rows)).toEqual(['a-1', 'a-2']);
  });

  it('never resurrects an archived active-workspace row from the overview', () => {
    const built = buildSidebarModel(
      input({
        projects,
        overview: overviewOf(projects, [
          home(AURORA, { id: 'a-archived', updated_at: NOW - MIN }),
          b1,
        ]),
        workspacePath: AURORA,
        sessions: [],
        archivedIds: ['a-archived'],
      }),
    );
    expect(ids(built.groups[0]!.rows)).toEqual([]);
    expect(ids(built.groups[1]!.rows)).toEqual(['b-1']);
  });

  it('never resurrects filtered-out rows through a pin, and drops a group once all its rows are hidden', () => {
    const built = model({
      pinnedIds: ['b-2', 'a-1'],
      archivedIds: ['b-1', 'b-2', 'b-3'],
    });
    expect(ids(built.groups[0]!.rows)).toEqual(['a-1', 'a-child', 'a-2']);
    expect(built.groups[1]).toBeUndefined();
  });
});

describe('overviewMayBeTruncated', () => {
  it('is true only at/above the host 200-row cap', () => {
    expect(HOME_OVERVIEW_SESSION_LIMIT).toBe(200);
    expect(overviewMayBeTruncated(null)).toBe(false);
    expect(overviewMayBeTruncated({ sessions: [] })).toBe(false);
    expect(
      overviewMayBeTruncated({
        sessions: Array.from({ length: HOME_OVERVIEW_SESSION_LIMIT - 1 }, (_, index) =>
          home(AURORA, { id: `s-${index}` }),
        ),
      }),
    ).toBe(false);
    expect(
      overviewMayBeTruncated({
        sessions: Array.from({ length: HOME_OVERVIEW_SESSION_LIMIT }, (_, index) =>
          home(AURORA, { id: `s-${index}` }),
        ),
      }),
    ).toBe(true);
  });
});

describe('homeSessionToDto', () => {
  it('drops workspace_path and keeps the board SessionDto fields', () => {
    const row = home(BOREALIS, { id: 'x-1', title: 'Cross project', parent_id: null });
    const dto = homeSessionToDto(row);
    expect(dto).toEqual({
      id: 'x-1',
      parent_id: null,
      title: 'Cross project',
      mode: 'build',
      model_id: 'muse-ember-1.1',
      created_at: row.created_at,
      updated_at: row.updated_at,
    });
    expect('workspace_path' in dto).toBe(false);
  });
});

describe('resolveSidebarSessionTarget (T62 cross-project routing/action policy)', () => {
  const boardSessions = [session({ id: 'board-1' }), session({ id: 'board-2' })];
  const overviewSessions = [
    home(BOREALIS, { id: 'cross-1', title: 'Borealis thread' }),
    home(`${AURORA}/`, { id: 'stale-current', title: 'Stale current' }),
    home(BOREALIS, { id: 'board-1', title: 'Duplicate board row' }),
  ];

  it('routes active-workspace board rows through the board path', () => {
    expect(
      resolveSidebarSessionTarget('board-1', {
        boardSessions,
        activeSessionId: 'board-2',
        overviewSessions,
      }),
    ).toEqual({ inBoard: true, session: null, workspacePath: null });
    // The active thread is in-board even if a stale board list omitted it.
    expect(
      resolveSidebarSessionTarget('active-only', {
        boardSessions: [],
        activeSessionId: 'active-only',
        overviewSessions,
      }).inBoard,
    ).toBe(true);
  });

  it('gives cross-project rows their DTO + normalized workspace path for open-first menus', () => {
    const target = resolveSidebarSessionTarget('cross-1', {
      boardSessions,
      activeSessionId: 'board-1',
      overviewSessions,
    });
    expect(target.inBoard).toBe(false);
    expect(target.workspacePath).toBe(BOREALIS);
    expect(target.session).toEqual({
      id: 'cross-1',
      parent_id: null,
      title: 'Borealis thread',
      mode: 'build',
      model_id: 'muse-ember-1.1',
      created_at: overviewSessions[0]!.created_at,
      updated_at: overviewSessions[0]!.updated_at,
    });
  });

  it('board wins when the same id appears in the board and the overview', () => {
    expect(
      resolveSidebarSessionTarget('board-1', {
        boardSessions,
        activeSessionId: null,
        overviewSessions,
      }),
    ).toEqual({ inBoard: true, session: null, workspacePath: null });
  });

  it('normalizes a current-workspace overview row the board has not loaded yet', () => {
    const target = resolveSidebarSessionTarget('stale-current', {
      boardSessions,
      activeSessionId: null,
      overviewSessions,
    });
    expect(target.inBoard).toBe(false);
    expect(target.workspacePath).toBe(AURORA);
    expect(target.session?.id).toBe('stale-current');
  });

  it('unknown ids fall back to the global host open path with no menu override', () => {
    expect(
      resolveSidebarSessionTarget('missing', {
        boardSessions,
        activeSessionId: null,
        overviewSessions,
      }),
    ).toEqual({ inBoard: false, session: null, workspacePath: null });
    expect(
      resolveSidebarSessionTarget('missing', {
        boardSessions: [],
        activeSessionId: null,
        overviewSessions: null,
      }),
    ).toEqual({ inBoard: false, session: null, workspacePath: null });
  });
});
