import { historyKey } from './historyNamespace';

// T71: remembered sidebar tree collapse state (project groups + Inbox groups).
//
// T62 kept collapse state in component memory (per mount, active groups could
// not collapse), and T66's Inbox groups used local state. The reworked tree is
// DSH-like: any group (including the active project) can be collapsed, state
// survives reloads/session switches, navigation auto-reveals the group holding
// the newly opened session, and Inbox groups (Drafts → Needs attention →
// Working → Pinned → Recent → Archived) remember collapse too.
//
// Stored defensively under `truongcode.ui.sidebarCollapsed.v1`:
//
//   { "version": 1, "projects": ["/work/borealis"], "inbox": ["archived"] }
//
// A bare string array (legacy/hand-written) is read as the project list.
// Non-string/blank/duplicate ids are dropped, each list is capped, and a
// missing/corrupt/blocked storage falls back to the deterministic defaults:
//
//   * Projects: active/current group always expanded; with 3 or fewer visible
//     project groups every group starts expanded; with 4+ groups the other
//     projects start collapsed (so a many-project rail stays a clean tree).
//   * Inbox: Archived starts collapsed (with the existing open-thread peek);
//     every other group starts expanded.
//
// No React/DOM/Tauri here so the rules stay unit-testable.

export interface CollapsedGroups {
  /** Normalized project/workspace paths whose groups are collapsed. */
  projects: string[];
  /** Inbox group ids (`drafts`, `needs`, `working`, `pinned`, `recent`, `archived`). */
  inbox: string[];
}

export type SidebarCollapseKind = 'projects' | 'inbox';

/** Storage key for the remembered tree collapse state. */
export const SIDEBAR_COLLAPSED_STORAGE_KEY = historyKey('truongcode.ui.sidebarCollapsed.v1');

/** Inbox sections in display order; also the valid persisted inbox ids. */
export const INBOX_GROUP_IDS = [
  'drafts',
  'needs',
  'working',
  'pinned',
  'recent',
  'archived',
] as const;
export type InboxGroupKey = (typeof INBOX_GROUP_IDS)[number];

/**
 * More than this many visible project groups → non-current groups start
 * collapsed. Three or fewer projects (the common local setup) keep every group
 * expanded, so the familiar T62 view is unchanged for small rails.
 */
export const SIDEBAR_DEFAULT_COLLAPSED_AFTER = 3;

/** Hard cap per list so a corrupt/hostile value can never grow unbounded. */
export const MAX_COLLAPSED_IDS = 200;

const SCHEMA_VERSION = 1;

export interface CollapsedGroupsStorage {
  getItem: (key: string) => string | null;
  setItem: (key: string, value: string) => void;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function defaultStorage(): CollapsedGroupsStorage | null {
  try {
    if (typeof window === 'undefined' || window.localStorage === undefined) return null;
    return window.localStorage;
  } catch {
    return null;
  }
}

function normalizeIds(value: unknown, cap = MAX_COLLAPSED_IDS): string[] {
  if (!Array.isArray(value)) return [];
  const seen = new Set<string>();
  const result: string[] = [];
  for (const entry of value) {
    if (typeof entry !== 'string') continue;
    const id = entry.trim();
    if (id.length === 0 || seen.has(id)) continue;
    seen.add(id);
    result.push(id);
    if (result.length >= cap) break;
  }
  return result;
}

function normalizeInboxIds(value: unknown): string[] {
  const valid: ReadonlySet<string> = new Set(INBOX_GROUP_IDS);
  return normalizeIds(value).filter((id) => valid.has(id));
}

/** Empty collapse state (fresh arrays every call). */
export function emptyCollapsedGroups(): CollapsedGroups {
  return { projects: [], inbox: [] };
}

/**
 * Validate arbitrary parsed JSON into a collapse state. Accepts the versioned
 * `{version:1, projects:[], inbox:[]}` object and a bare string array (read as
 * the project list). Unknown keys/ids are dropped individually.
 */
export function parseCollapsedGroups(raw: unknown): CollapsedGroups {
  if (Array.isArray(raw)) {
    return { projects: normalizeIds(raw), inbox: [] };
  }
  if (!isRecord(raw) || raw.version !== SCHEMA_VERSION) return emptyCollapsedGroups();
  return {
    projects: normalizeIds(raw.projects),
    inbox: normalizeInboxIds(raw.inbox),
  };
}

/**
 * Load validated collapse state, or `null` when nothing usable is stored (so
 * callers can tell "no preference yet" from "the user expanded everything" and
 * apply the deterministic defaults exactly once).
 */
export function loadCollapsedGroups(
  storage: CollapsedGroupsStorage | null = defaultStorage(),
): CollapsedGroups | null {
  if (storage === null) return null;
  try {
    const raw = storage.getItem(SIDEBAR_COLLAPSED_STORAGE_KEY);
    if (raw === null || raw.trim().length === 0) return null;
    const parsed = JSON.parse(raw) as unknown;
    if (Array.isArray(parsed)) {
      return parsed.length === 0 && raw.trim() === '[]' ? null : parseCollapsedGroups(parsed);
    }
    if (!isRecord(parsed) || parsed.version !== SCHEMA_VERSION) return null;
    return parseCollapsedGroups(parsed);
  } catch {
    return null;
  }
}

/** Persist collapse state; returns false when storage is unavailable/throws. */
export function saveCollapsedGroups(
  state: CollapsedGroups,
  storage: CollapsedGroupsStorage | null = defaultStorage(),
): boolean {
  if (storage === null) return false;
  try {
    storage.setItem(
      SIDEBAR_COLLAPSED_STORAGE_KEY,
      JSON.stringify({
        version: SCHEMA_VERSION,
        projects: normalizeIds(state.projects),
        inbox: normalizeInboxIds(state.inbox),
      }),
    );
    return true;
  } catch {
    return false;
  }
}

/**
 * Toggle one id in a collapsed list; returns a new array (input untouched).
 * Blank ids are ignored. Order is stable (new ids append).
 */
export function toggleCollapsedId(ids: readonly string[], id: string): string[] {
  const key = typeof id === 'string' ? id.trim() : '';
  if (key.length === 0) return [...ids];
  return ids.includes(key) ? ids.filter((entry) => entry !== key) : [...ids, key].slice(-MAX_COLLAPSED_IDS);
}

/** Remove one id from a collapsed list (auto-reveal). Same array when absent. */
export function expandCollapsedId(ids: readonly string[], id: string): string[] {
  const key = typeof id === 'string' ? id.trim() : '';
  if (key.length === 0 || !ids.includes(key)) return ids as string[];
  return ids.filter((entry) => entry !== key);
}

/**
 * Deterministic default project collapse: all expanded for ≤3 visible groups;
 * with 4+ groups every non-current group starts collapsed (the current group
 * stays expanded). The current path is never included.
 */
export function defaultCollapsedProjects(
  groupPaths: readonly string[],
  currentPath: string,
  threshold: number = SIDEBAR_DEFAULT_COLLAPSED_AFTER,
): string[] {
  if (groupPaths.length <= threshold) return [];
  return groupPaths.filter((path) => path.length > 0 && path !== currentPath);
}

/** Deterministic default Inbox collapse: Archived collapsed, everything else open. */
export function defaultCollapsedInbox(): string[] {
  return ['archived'];
}

/**
 * Effective collapse state: the stored lists when present, otherwise the
 * deterministic defaults for the current groups. Stored state wins even when
 * it expands everything (so "all expanded" is remembered).
 */
export function resolveCollapsedGroups(
  stored: CollapsedGroups | null,
  input: { projectPaths: readonly string[]; currentProjectPath: string },
): CollapsedGroups {
  if (stored !== null) {
    return { projects: [...stored.projects], inbox: [...stored.inbox] };
  }
  return {
    projects: defaultCollapsedProjects(input.projectPaths, input.currentProjectPath),
    inbox: defaultCollapsedInbox(),
  };
}

/**
 * The collapse state after a user toggle: applied on top of `effective` and
 * returned in full (projects + inbox) so the caller can persist it verbatim.
 */
export function withGroupToggled(
  effective: CollapsedGroups,
  kind: SidebarCollapseKind,
  id: string,
): CollapsedGroups {
  if (kind === 'projects') {
    return { projects: toggleCollapsedId(effective.projects, id), inbox: [...effective.inbox] };
  }
  return { projects: [...effective.projects], inbox: toggleCollapsedId(effective.inbox, id) };
}

/**
 * The collapse state after navigation auto-reveals `id` (removes it from the
 * collapsed list); returns `effective` unchanged when the group was open.
 */
export function withGroupRevealed(
  effective: CollapsedGroups,
  kind: SidebarCollapseKind,
  id: string,
): CollapsedGroups {
  if (kind === 'projects') {
    const projects = expandCollapsedId(effective.projects, id);
    return projects === effective.projects
      ? effective
      : { projects, inbox: [...effective.inbox] };
  }
  const inbox = expandCollapsedId(effective.inbox, id);
  return inbox === effective.inbox ? effective : { projects: [...effective.projects], inbox };
}

/** True when the group id is collapsed in the effective state. */
export function isGroupCollapsed(
  effective: CollapsedGroups,
  kind: SidebarCollapseKind,
  id: string,
): boolean {
  return kind === 'projects' ? effective.projects.includes(id) : effective.inbox.includes(id);
}

/** Total collapsed entries (for diagnostics/tests). */
export function collapsedCount(state: CollapsedGroups): number {
  return state.projects.length + state.inbox.length;
}

export { SCHEMA_VERSION as SIDEBAR_COLLAPSE_SCHEMA_VERSION };
