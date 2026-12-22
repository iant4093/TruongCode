// Pure helpers for the OpenCode-style project switcher and top-bar
// breadcrumb. No Tauri access and no business state: the host returns recent
// projects from session history, this module normalizes them for the menu and
// decides which path is the active one.

import type { ProjectDto } from '../contract';
import { formatRelativeTime } from './format';
import { viewTitle, workspaceBasename, type AppView } from './view';

/** One row of the project menu, normalized from a host `ProjectDto`. */
export interface ProjectMenuEntry {
  /** Normalized workspace path (also the identity used to open the project). */
  path: string;
  /** Display name: fixture-friendly basename when the host sent none. */
  name: string;
  sessionCount: number;
  updatedAt: number;
  /** True for the active workspace; pinned first and marked in the menu. */
  current: boolean;
}

/** Inputs that decide the top-bar breadcrumb. */
export interface ShellBreadcrumbInput {
  view: AppView;
  ready: boolean;
  /** Re-opened onboarding replaces the workbench while the runtime is ready. */
  setupReconfigure?: boolean;
  workspacePath: string;
  sessionTitle: string;
  projectName?: string;
}

/** What the top bar shows on the left: `project / session title` or a view title. */
export interface ShellBreadcrumb {
  /** Project basename for the clickable crumb, or `null` when there is none. */
  project: string | null;
  /** Session title, or the fallback view title when no project is active. */
  title: string;
}

/**
 * Normalize a workspace path for comparison: forward slashes, no trailing
 * slash (except filesystem roots such as `/` and `C:/`). Mirrors the host's
 * `opencode_core::normalize_path` without touching the filesystem.
 */
export function normalizeProjectPath(path: string | null | undefined): string {
  const raw = typeof path === 'string' ? path.trim() : '';
  if (raw.length === 0) {
    return '';
  }
  const slashed = raw.replace(/\\/g, '/');
  if (/^[A-Za-z]:\/*$/.test(slashed)) {
    return `${slashed.slice(0, 2)}/`;
  }
  const trimmed = slashed.replace(/\/+$/, '');
  return trimmed.length === 0 ? '/' : trimmed;
}

/** True when both paths point at the same workspace (and neither is empty). */
export function sameProjectPath(
  left: string | null | undefined,
  right: string | null | undefined,
): boolean {
  const normalizedLeft = normalizeProjectPath(left);
  const normalizedRight = normalizeProjectPath(right);
  return normalizedLeft.length > 0 && normalizedLeft === normalizedRight;
}

/**
 * Turn the host's recent-project list into menu rows for `currentPath`.
 *
 * The current workspace is always present: when the host has not listed it yet
 * (for example right after a switch, before `list_projects` refreshed) a
 * zero-session row is synthesized from the path so the menu never loses the
 * active project. The current row is pinned first (the host does the same,
 * sorted newest-used first, and this repeats the order defensively); remaining
 * rows sort by `updatedAt` descending and then path for a deterministic menu.
 * Duplicate paths are merged so backend and stale response races cannot render
 * the same project twice.
 */
export function projectMenuEntries(
  projects: readonly ProjectDto[],
  currentPath: string,
): ProjectMenuEntry[] {
  const current = normalizeProjectPath(currentPath);
  const byPath = new Map<string, ProjectMenuEntry>();
  for (const project of projects) {
    const path = normalizeProjectPath(project.path);
    if (path.length === 0) {
      continue;
    }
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
      if (existing.name === workspaceBasename(existing.path) && hostName.length > 0) {
        existing.name = name;
      }
    } else {
      byPath.set(path, { path, name, sessionCount, updatedAt, current: false });
    }
  }
  if (current.length > 0) {
    for (const entry of byPath.values()) {
      entry.current = entry.path === current;
    }
    if (!byPath.has(current)) {
      byPath.set(current, {
        path: current,
        name: workspaceBasename(current),
        sessionCount: 0,
        updatedAt: 0,
        current: true,
      });
    }
  }
  const active = current.length > 0 ? byPath.get(current) : undefined;
  const rest = [...byPath.values()]
    .filter((entry) => !entry.current)
    .sort((left, right) => right.updatedAt - left.updatedAt || left.path.localeCompare(right.path));
  return active ? [active, ...rest] : rest;
}

/** `No sessions` / `1 session` / `3 sessions` label for a project row. */
export function projectSessionLabel(count: number): string {
  if (!Number.isFinite(count) || count <= 0) {
    return 'No sessions';
  }
  const whole = Math.trunc(count);
  return whole === 1 ? '1 session' : `${whole} sessions`;
}

/** Menu meta line: session count plus the newest-use time when known. */
export function projectMenuMeta(
  entry: Pick<ProjectMenuEntry, 'sessionCount' | 'updatedAt'>,
  nowMs: number = Date.now(),
): string {
  const count = projectSessionLabel(entry.sessionCount);
  if (!Number.isFinite(entry.updatedAt) || entry.updatedAt <= 0) {
    return count;
  }
  return `${count} · ${formatRelativeTime(entry.updatedAt, nowMs)}`;
}

/**
 * Decide the top-bar breadcrumb: `project / session title` when the workbench
 * is ready for a workspace, otherwise the current view title. Re-opened
 * onboarding reports `Setup`; the Settings view reports `Settings`.
 */
export function shellBreadcrumb(input: ShellBreadcrumbInput): ShellBreadcrumb {
  const fallback = viewTitle(input.view);
  if (input.setupReconfigure) {
    return { project: null, title: 'Setup' };
  }
  if (!input.ready || input.view !== 'workbench') {
    return { project: null, title: fallback };
  }
  const rawPath = typeof input.workspacePath === 'string' ? input.workspacePath.trim() : '';
  if (rawPath.length === 0) {
    return { project: null, title: fallback };
  }
  const project = workspaceBasename(rawPath);
  if (project === 'No workspace') {
    return { project: null, title: fallback };
  }
  const title = input.sessionTitle.trim();
  return { project: input.projectName ?? project, title: title.length > 0 ? title : 'New thread' };
}
