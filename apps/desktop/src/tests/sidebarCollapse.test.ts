// T71 remembered sidebar tree collapse: storage codec, deterministic defaults
// (active group expanded; non-current groups collapsed only when many),
// toggling any group including the active one, and navigation auto-reveal.
import { describe, expect, it } from 'vitest';
import {
  INBOX_GROUP_IDS,
  SIDEBAR_COLLAPSED_STORAGE_KEY,
  SIDEBAR_DEFAULT_COLLAPSED_AFTER,
  defaultCollapsedInbox,
  defaultCollapsedProjects,
  emptyCollapsedGroups,
  expandCollapsedId,
  isGroupCollapsed,
  loadCollapsedGroups,
  parseCollapsedGroups,
  resolveCollapsedGroups,
  saveCollapsedGroups,
  toggleCollapsedId,
  withGroupRevealed,
  withGroupToggled,
  type CollapsedGroups,
  type CollapsedGroupsStorage,
} from '../lib/sidebarCollapse';

function storage(initial: Record<string, string> = {}): CollapsedGroupsStorage & {
  data: Record<string, string>;
} {
  const data = { ...initial };
  return {
    data,
    getItem: (key) => (key in data ? (data[key] ?? null) : null),
    setItem: (key, value) => {
      data[key] = value;
    },
  };
}

const A = '/work/aurora';
const B = '/work/borealis';
const C = '/work/cinder';
const D = '/work/delta';
const E = '/work/echo';
const ALL = [A, B, C, D, E];

describe('collapse defaults (DSH-like tree)', () => {
  it('keeps small rails fully expanded (≤3 groups) and collapses non-current groups when many (4+)', () => {
    expect(SIDEBAR_DEFAULT_COLLAPSED_AFTER).toBe(3);
    expect(defaultCollapsedProjects([A], A)).toEqual([]);
    expect(defaultCollapsedProjects([A, B], A)).toEqual([]);
    expect(defaultCollapsedProjects([A, B, C], A)).toEqual([]);
    expect(defaultCollapsedProjects([A, B, C, D], A)).toEqual([B, C, D]);
    expect(defaultCollapsedProjects(ALL, A)).toEqual([B, C, D, E]);
    // The active/current project is never collapsed by default.
    expect(defaultCollapsedProjects(ALL, C)).toEqual([A, B, D, E]);
  });

  it('defaults Inbox to Archived collapsed and every other group expanded', () => {
    expect(defaultCollapsedInbox()).toEqual(['archived']);
    expect(INBOX_GROUP_IDS).toEqual([
      'drafts',
      'needs',
      'working',
      'pinned',
      'recent',
      'archived',
    ]);
  });

  it('resolves stored state verbatim (even an all-expanded choice) and defaults otherwise', () => {
    const stored: CollapsedGroups = { projects: [B], inbox: ['recent'] };
    expect(resolveCollapsedGroups(stored, { projectPaths: ALL, currentProjectPath: A })).toEqual({
      projects: [B],
      inbox: ['recent'],
    });
    expect(resolveCollapsedGroups(null, { projectPaths: ALL, currentProjectPath: A })).toEqual({
      projects: [B, C, D, E],
      inbox: ['archived'],
    });
    // An explicit empty stored list is a real preference: all groups expanded.
    expect(
      resolveCollapsedGroups(emptyCollapsedGroups(), { projectPaths: ALL, currentProjectPath: A }),
    ).toEqual({ projects: [], inbox: [] });
  });
});

describe('collapse toggles + auto-reveal', () => {
  it('toggles any id, including the current project group, without mutating input', () => {
    const base: CollapsedGroups = { projects: [], inbox: [] };
    const collapsed = withGroupToggled(base, 'projects', A);
    expect(collapsed).toEqual({ projects: [A], inbox: [] });
    expect(base).toEqual({ projects: [], inbox: [] });
    // Active group can collapse and stays collapsed until the user expands it.
    expect(isGroupCollapsed(collapsed, 'projects', A)).toBe(true);
    expect(withGroupToggled(collapsed, 'projects', A)).toEqual({ projects: [], inbox: [] });
    expect(toggleCollapsedId([A, B], A)).toEqual([B]);
    expect(toggleCollapsedId([], '  ')).toEqual([]);
  });

  it('toggles Inbox groups independently from project groups', () => {
    const next = withGroupToggled({ projects: [B], inbox: [] }, 'inbox', 'recent');
    expect(next).toEqual({ projects: [B], inbox: ['recent'] });
    expect(isGroupCollapsed(next, 'inbox', 'recent')).toBe(true);
    expect(isGroupCollapsed(next, 'projects', 'recent')).toBe(false);
    expect(withGroupToggled(next, 'inbox', 'recent')).toEqual({ projects: [B], inbox: [] });
  });

  it('auto-reveals (expands) the group holding a navigated session; unchanged when already open', () => {
    const state: CollapsedGroups = { projects: [B, C], inbox: ['recent'] };
    expect(withGroupRevealed(state, 'projects', B)).toEqual({ projects: [C], inbox: ['recent'] });
    expect(withGroupRevealed(state, 'inbox', 'recent')).toEqual({ projects: [B, C], inbox: [] });
    // Already open → same object (no needless persist/re-render).
    expect(withGroupRevealed(state, 'projects', A)).toBe(state);
    expect(withGroupRevealed(state, 'inbox', 'needs')).toBe(state);
    expect(expandCollapsedId([A, B], 'nope')).toEqual([A, B]);
  });
});

describe('collapse persistence (truongcode.ui.sidebarCollapsed.v1)', () => {
  it('parses the versioned shape, legacy bare arrays, and drops garbage', () => {
    expect(
      parseCollapsedGroups({ version: 1, projects: [A, ' ', A, 42], inbox: ['recent', 'bogus', 'recent'] }),
    ).toEqual({ projects: [A], inbox: ['recent'] });
    expect(parseCollapsedGroups([A, B])).toEqual({ projects: [A, B], inbox: [] });
    expect(parseCollapsedGroups({ version: 2, projects: [A], inbox: [] })).toEqual({
      projects: [],
      inbox: [],
    });
    expect(parseCollapsedGroups('nope')).toEqual({ projects: [], inbox: [] });
  });

  it('loads null when nothing usable is stored, and round-trips a saved state', () => {
    expect(loadCollapsedGroups(null)).toBeNull();
    expect(loadCollapsedGroups(storage())).toBeNull();
    expect(loadCollapsedGroups(storage({ [SIDEBAR_COLLAPSED_STORAGE_KEY]: '{bad' }))).toBeNull();
    expect(loadCollapsedGroups(storage({ [SIDEBAR_COLLAPSED_STORAGE_KEY]: '[]' }))).toBeNull();
    const store = storage();
    expect(saveCollapsedGroups({ projects: [A, B], inbox: ['archived', 'recent'] }, store)).toBe(true);
    expect(JSON.parse(store.data[SIDEBAR_COLLAPSED_STORAGE_KEY] ?? '{}')).toEqual({
      version: 1,
      projects: [A, B],
      inbox: ['archived', 'recent'],
    });
    expect(loadCollapsedGroups(store)).toEqual({
      projects: [A, B],
      inbox: ['archived', 'recent'],
    });
  });

  it('accepts a legacy bare string array as the project list', () => {
    const store = storage({ [SIDEBAR_COLLAPSED_STORAGE_KEY]: JSON.stringify([A, B]) });
    expect(loadCollapsedGroups(store)).toEqual({ projects: [A, B], inbox: [] });
  });

  it('never throws on blocked storage', () => {
    const throwing: CollapsedGroupsStorage = {
      getItem: () => {
        throw new Error('blocked');
      },
      setItem: () => {
        throw new Error('blocked');
      },
    };
    expect(loadCollapsedGroups(throwing)).toBeNull();
    expect(saveCollapsedGroups({ projects: [A], inbox: [] }, throwing)).toBe(false);
  });
});
