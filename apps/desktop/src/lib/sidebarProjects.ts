// Hybrid project/session navigation helpers (T62).
//
// The left rail keeps the project switcher but can show **all projects** at
// once: sessions from the active workspace's full board list (subagent
// children included) are merged with the bounded cross-workspace Home overview
// (`get_home_overview`, top-level sessions, newest first, max 200) into one
// deterministic group per visible project. Everything here is pure (no React,
// DOM or Tauri) so grouping, scope defaults, ordering, overlay filtering and
// cross-project target resolution stay unit-testable.

import type { HomeOverview, HomeSession, ProjectDto, SessionDto } from '../contract';
import { homeSessionToDto } from './home';
import { normalizeProjectPath, sameProjectPath } from './projects';
import { filterVisibleSessions, type SessionUiState } from './sessionState';
import { layoutSessions, type SessionRow } from './sessions';
import { workspaceBasename } from './view';

/** Which sessions the rail lists: every project or only the active workspace. */
export type SidebarScope = 'all' | 'current';

/**
 * User's persisted-in-memory choice. `auto` follows the hybrid default: show
 * all projects when more than one is visible, otherwise the current project.
 * Selecting a project in the scope menu pins `current`; choosing `All
 * projects` pins `all`. No storage is written (default derived per launch).
 */
export type SidebarScopeMode = 'auto' | 'all' | 'current';

/** One project as the rail sees it (normalized, current marked, ordered). */
export interface SidebarProject {
  /** Normalized workspace path (grouping key). */
  path: string;
  /** Display name: host name, else the path's basename. */
  name: string;
  /** True for the active workspace (always first in the list). */
  isCurrent: boolean;
  /** Host top-level session count (all sessions, before the local overlay). */
  sessionCount: number;
  updatedAt: number;
}

/** One rail row inside a project group, carrying its cross-project identity. */
export interface SidebarSessionRow extends SessionRow {
  /** Normalized workspace path this row belongs to (for open/copy/menu). */
  workspacePath: string;
  /** Project display name (row tooltip / accessibility context). */
  projectName: string;
}

/** A project header plus its visible session rows (children nested). */
export interface SidebarProjectGroup {
  path: string;
  name: string;
  isCurrent: boolean;
  /** Visible top-level threads in this group (children excluded). */
  sessionCount: number;
  /** Host top-level count, before archived/hidden filtering and the 200 cap. */
  totalCount: number;
  rows: SidebarSessionRow[];
}

export interface SidebarModel {
  projects: SidebarProject[];
  groups: SidebarProjectGroup[];
}

/** Inputs for `buildSidebarModel` (App state in, rail rows out). */
export interface SidebarModelInput {
  /** Recent projects from `list_projects` (fallback when overview is absent). */
  projects: readonly ProjectDto[];
  /** Cross-workspace overview (projects + recent top-level sessions), or null. */
  overview: Pick<HomeOverview, 'projects' | 'sessions'> | null;
  /** Active workspace path. */
  workspacePath: string;
  /** Full active-workspace board list (children included); overlay-filtered here. */
  sessions: readonly SessionDto[];
  pinnedIds?: readonly string[];
  archivedIds?: readonly string[];
  hiddenIds?: readonly string[];
  pendingDeletedIds?: readonly string[];
  activeSessionId?: string | null;
}

/**
 * Merge `list_projects` and `overview.projects` into one normalized, ordered
 * project list: the active workspace first, then most-recently-used, then path
 * (matching the host order). Duplicate paths are merged; a missing active
 * workspace is synthesized so the rail and scope label never lose it.
 */
export function collectSidebarProjects(
  projects: readonly ProjectDto[],
  overviewProjects: readonly ProjectDto[] | null | undefined,
  workspacePath: string,
): SidebarProject[] {
  const current = normalizeProjectPath(workspacePath);
  const byPath = new Map<string, SidebarProject>();
  const add = (project: ProjectDto) => {
    const path = normalizeProjectPath(project.path);
    if (path.length === 0) return;
    const hostName = typeof project.name === 'string' ? project.name.trim() : '';
    const name = hostName.length > 0 ? hostName : workspaceBasename(path);
    const sessionCount = Number.isFinite(project.session_count)
      ? Math.max(0, Math.trunc(project.session_count))
      : 0;
    const updatedAt = Number.isFinite(project.updated_at) ? project.updated_at : 0;
    const existing = byPath.get(path);
    if (existing) {
      existing.sessionCount = Math.max(existing.sessionCount, sessionCount);
      existing.updatedAt = Math.max(existing.updatedAt, updatedAt);
      if (hostName.length > 0 && existing.name === workspaceBasename(path)) {
        existing.name = name;
      }
      return;
    }
    byPath.set(path, {
      path,
      name,
      isCurrent: sameProjectPath(path, current),
      sessionCount,
      updatedAt,
    });
  };
  // Home order first (it already pins the active workspace), then any extra
  // projects `list_projects` knows about, then the synthesized active project.
  for (const project of overviewProjects ?? []) add(project);
  for (const project of projects) add(project);
  if (current.length > 0 && !byPath.has(current)) {
    add({ path: current, name: workspaceBasename(current), session_count: 0, updated_at: 0 });
  }
  return [...byPath.values()].sort((left, right) => {
    if (left.isCurrent !== right.isCurrent) return left.isCurrent ? -1 : 1;
    if (left.updatedAt !== right.updatedAt) return right.updatedAt - left.updatedAt;
    return left.path.localeCompare(right.path);
  });
}

/**
 * Effective rail scope. `auto` = All projects when the rail knows more than
 * one project, otherwise the current project (single-project users see the
 * familiar flat list). An explicit `all` / `current` choice always wins.
 */
export function effectiveSidebarScope(
  mode: SidebarScopeMode,
  projectCount: number,
): SidebarScope {
  if (mode === 'all' || mode === 'current') return mode;
  return projectCount > 1 ? 'all' : 'current';
}

/** Scope button label: `All projects` or the active project's display name. */
export function sidebarScopeLabel(
  scope: SidebarScope,
  projects: readonly SidebarProject[],
  workspacePath: string,
): string {
  if (scope === 'all') return 'All projects';
  const current = projects.find((project) => project.isCurrent);
  if (current) return current.name;
  return workspaceBasename(workspacePath);
}

/**
 * Build the grouped rail model for the hybrid sidebar.
 *
 * Sources and precedence:
 * 1. The active workspace's board list is authoritative (full list, newest
 *    first, child sessions kept under their parent, pinned threads first).
 * 2. Cross-workspace rows come from the bounded Home overview. Archived,
 *    hidden and pending-deleted ids are dropped with the same overlay rule as
 *    Home/Search (the active thread stays visible while it is open), and ids
 *    already present from the board are skipped so a session never repeats.
 * 3. Overview sessions for the active workspace that the board does not list
 *    yet (stale snapshot) are merged into the current group; the board wins.
 * 4. A project with no visible rows is omitted unless it is the active
 *    workspace (which keeps its header + empty hint), so "all projects" never
 *    fills the rail with empty buckets. Overview rows from an unknown
 *    workspace are never dropped; they get a synthesized group at the end.
 *
 * Groups follow `collectSidebarProjects` order (active workspace first).
 */
export function buildSidebarModel(input: SidebarModelInput): SidebarModel {
  const workspacePath = normalizeProjectPath(input.workspacePath);
  const projects = collectSidebarProjects(
    input.projects,
    input.overview?.projects ?? [],
    workspacePath,
  );
  const pinnedIds = input.pinnedIds ?? [];
  const archivedIds = input.archivedIds ?? [];
  const hiddenIds = input.hiddenIds ?? [];
  const pendingDeletedIds = input.pendingDeletedIds ?? [];
  const activeSessionId = input.activeSessionId ?? null;
  const ui: SessionUiState = {
    pinned: [...pinnedIds],
    archived: [...archivedIds],
    unread: [],
    muted: [],
    hidden: [...hiddenIds],
  };

  // Per-project session buckets, filled deterministically: board first, then
  // overview rows not already seen. `seen` is global so no id can appear in
  // two groups even if stale payloads disagree about the workspace path.
  const buckets = new Map<string, SessionDto[]>();
  const seen = new Set<string>();
  const push = (path: string, session: SessionDto) => {
    if (path.length === 0 || seen.has(session.id)) return;
    seen.add(session.id);
    const list = buckets.get(path) ?? [];
    list.push(session);
    buckets.set(path, list);
  };

  const boardSessions = filterVisibleSessions(
    input.sessions,
    ui,
    activeSessionId,
    pendingDeletedIds,
  );
  for (const session of boardSessions) push(workspacePath, session);

  // Only the active workspace's full board is authoritative for worker
  // ancestry. Never attach a cached child to a project by matching ids.
  const overviewSessions = filterVisibleSessions(
    (input.overview?.sessions ?? []).filter((row) => row.parent_id === null),
    ui,
    activeSessionId,
    pendingDeletedIds,
  );
  for (const session of overviewSessions) {
    const path = normalizeProjectPath(session.workspace_path);
    push(path, homeSessionToDto(session));
  }

  // Synthesize project metadata for overview rows whose workspace is not in
  // the project list (stale `list_projects` / overview race): keep the rows.
  const known = new Map(projects.map((project) => [project.path, project]));
  const extras: SidebarProject[] = [];
  for (const [path, sessions] of buckets) {
    if (path.length === 0 || known.has(path)) continue;
    const updatedAt = sessions.reduce((max, session) => Math.max(max, session.updated_at), 0);
    const project: SidebarProject = {
      path,
      name: workspaceBasename(path),
      isCurrent: sameProjectPath(path, workspacePath),
      sessionCount: sessions.filter((session) => session.parent_id === null).length,
      updatedAt,
    };
    known.set(path, project);
    extras.push(project);
  }
  extras.sort(
    (left, right) => right.updatedAt - left.updatedAt || left.path.localeCompare(right.path),
  );
  const orderedProjects = [...projects, ...extras];

  const groups: SidebarProjectGroup[] = [];
  for (const project of orderedProjects) {
    const list = buckets.get(project.path) ?? [];
    const rows = layoutSessions(list, pinnedIds).map((row) => ({
      ...row,
      workspacePath: project.path,
      projectName: project.name,
    }));
    const sessionCount = rows.reduce((count, row) => count + (row.isChild ? 0 : 1), 0);
    // Non-current project groups only make sense with something to show; the
    // active project keeps its header so the rail can explain an empty list.
    if (!project.isCurrent && rows.length === 0) continue;
    groups.push({
      path: project.path,
      name: project.name,
      isCurrent: project.isCurrent,
      sessionCount,
      totalCount: project.sessionCount,
      rows,
    });
  }
  return { projects: orderedProjects, groups };
}

/** Host `HOME_SESSION_LIMIT`: the overview's recent-session cap. */
export const HOME_OVERVIEW_SESSION_LIMIT = 200;

/**
 * True when the overview may be truncated by the host's 200-session cap, so
 * the rail can show a quiet "recent sessions only" note (the active project's
 * full list and a selected project's scope remain complete).
 */
export function overviewMayBeTruncated(
  overview: Pick<HomeOverview, 'sessions'> | null | undefined,
): boolean {
  return (overview?.sessions.length ?? 0) >= HOME_OVERVIEW_SESSION_LIMIT;
}

/**
 * Where a sidebar session row should open (T62 cross-project policy).
 *
 * - `inBoard`: the id is in the active workspace's board / active thread, so
 *   the existing `load_session` path (`onSelectSession`) is safe and keeps
 *   T56 hidden-running-view behavior.
 * - Otherwise the id belongs to the cross-workspace overview: opening must go
 *   through `open_session_anywhere` (`handleOpenSession`) without pre-switching
 *   the project. The overview row also supplies the session DTO + workspace
 *   path for the row action menu, so rename/fork/export/delete can open the
 *   right project first instead of targeting the active workspace.
 *
 * Unknown ids are still routed to `open_session_anywhere` (the host resolves
 * them globally); the menu falls back to no override until the row resolves.
 */
export interface SidebarSessionTarget {
  inBoard: boolean;
  /** DTO from the overview row when the session is not in the active board. */
  session: SessionDto | null;
  /** Normalized workspace path of that overview row, else null. */
  workspacePath: string | null;
}

export function resolveSidebarSessionTarget(
  sessionId: string,
  input: {
    boardSessions: readonly Pick<SessionDto, 'id'>[];
    activeSessionId: string | null;
    overviewSessions?: readonly HomeSession[] | null;
  },
): SidebarSessionTarget {
  if (
    input.activeSessionId === sessionId ||
    input.boardSessions.some((session) => session.id === sessionId)
  ) {
    return { inBoard: true, session: null, workspacePath: null };
  }
  const row = input.overviewSessions?.find((session) => session.id === sessionId);
  if (!row) return { inBoard: false, session: null, workspacePath: null };
  return {
    inBoard: false,
    session: homeSessionToDto(row),
    workspacePath: normalizeProjectPath(row.workspace_path),
  };
}
