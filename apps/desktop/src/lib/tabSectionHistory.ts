import { PREFS_STORAGE_KEY } from './preferences';
import { normalizeProjectPath } from './projects';
import { orderedSectionTabs, sameSections, saveTabSections, type SectionTarget, type TabSection } from './tabSections';
import type { OpenTab } from './tabs';

const MAX_STEPS = 20;
const MAX_PROJECTS = 8;

export type SectionDirection = 'undo' | 'redo';
type Identity = Pick<OpenTab, 'id' | 'sessionId'>;
type Position = { sections: TabSection[]; order: Identity[] };
type Step = {
  token: number;
  from: Position;
  to: Position;
  owners: Map<string, number>;
};
type Stacks = Record<SectionDirection, Step[]>;

export interface SectionScope {
  workspace: string;
  sections: TabSection[];
  tabs: OpenTab[];
  owners: ReadonlyMap<string, SectionTarget>;
  versions: ReadonlyMap<string, number>;
}

type Row = { id: string; parent_id: string | null; created_at: number };

/** Only unambiguous, visible primary sessions have a reversible identity. */
export function sectionVersions(
  workspace: string, sessions: readonly Row[], active: Row | null,
  overview: readonly (Row & { workspace_path: string })[], excluded: readonly string[],
): Map<string, number> {
  const blocked = new Set(excluded);
  const known = new Map<string, number>();
  function accept(session: Row, path: string) {
    const { id, parent_id, created_at } = session;
    if (blocked.has(id)) return;
    if (parent_id !== null || normalizeProjectPath(path) !== workspace ||
        !Number.isSafeInteger(created_at) || created_at < 0 ||
        (known.has(id) && known.get(id) !== created_at)) {
      known.delete(id);
      blocked.add(id);
    } else known.set(id, created_at);
  }
  for (const row of overview) accept(row, row.workspace_path);
  for (const row of sessions) accept(row, workspace);
  if (active) accept(active, workspace);
  return known;
}

const local = (sections: TabSection[], workspace: string) => sections.filter((s) => s.workspace === workspace);
const position = (sections: TabSection[], tabs: OpenTab[]): Position => ({
  sections, order: tabs.map(({ id, sessionId }) => ({ id, sessionId })),
});

// Edits can dissolve the origin section while creating or extending another.
// Verify all affected memberships, leaving unrelated sections independent.
function affected(before: TabSection[], after: TabSection[]) {
  const changed = new Set<string>();
  const compare = (a: TabSection[], b: TabSection[]) => {
    const byId = new Map(b.map((s) => [s.id, s]));
    const shared = a.filter((s) => byId.has(s.id));
    for (const section of a) {
      const match = byId.get(section.id);
      if (!match || !sameSections([section], [match], false)) {
        for (const member of section.members) changed.add(member);
      }
    }
    const ids = new Set(shared.map((s) => s.id));
    const retained = b.filter((s) => ids.has(s.id));
    shared.forEach((s, i) => {
      if (s.id !== retained[i]?.id) for (const member of s.members) changed.add(member);
    });
  };
  compare(before, after);
  compare(after, before);
  return changed;
}

function replaceLocal(all: TabSection[], workspace: string, next: TabSection[]) {
  let cursor = 0;
  const merged = all.flatMap((section) => {
    if (section.workspace !== workspace) return [section];
    return cursor < next.length ? [next[cursor++]!] : [];
  });
  return merged.concat(next.slice(cursor));
}

// Only restore the surviving views whose relative order still matches the
// recorded source. Keep newly opened views in place and never recreate a
// closed or snoozed view. A later manual reorder takes priority.
function restoreOrder(scope: SectionScope, from: Position, to: Position) {
  const current = new Map(scope.tabs.map((tab) => [tab.id, tab]));
  if (current.size !== scope.tabs.length) return null;
  const retained = new Set<string>();
  for (const tab of from.order) {
    const live = current.get(tab.id);
    if (!live) continue;
    if (live.sessionId !== tab.sessionId) return null;
    if (scope.owners.get(tab.sessionId)?.workspace === scope.workspace) retained.add(tab.id);
  }
  const live = scope.tabs.filter((tab) => retained.has(tab.id));
  const expected = [...retained];
  if (live.some((tab, index) => tab.id !== expected[index])) return scope.tabs;
  const ranked = to.order.filter((tab) => retained.has(tab.id));
  if (ranked.length !== retained.size || ranked.some((tab) => current.get(tab.id)?.sessionId !== tab.sessionId)) return null;
  if (live.every((tab, i) => tab.id === ranked[i]?.id)) return scope.tabs;
  let cursor = 0;
  return scope.tabs.map((tab) => retained.has(tab.id) ? current.get(ranked[cursor++]!.id)! : tab);
}

export interface SectionReplay {
  workspace: string;
  direction: SectionDirection;
  step: Step;
  sections: TabSection[];
  tabs: OpenTab[];
}

/** Window-local history. No persisted timeline or saved tab payloads. */
export class TabSectionHistory {
  private readonly projects = new Map<string, Stacks>();
  private token = 0;

  private bucket(workspace: string) {
    const stacks = this.projects.get(workspace) ?? { undo: [], redo: [] };
    this.projects.delete(workspace);
    this.projects.set(workspace, stacks);
    if (this.projects.size > MAX_PROJECTS) this.projects.delete(this.projects.keys().next().value!);
    return stacks;
  }

  invalidate(before: TabSection[], after: TabSection[]) {
    for (const workspace of this.projects.keys()) {
      if (!sameSections(local(before, workspace), local(after, workspace))) this.projects.delete(workspace);
    }
  }

  latest(workspace: string, direction: SectionDirection) {
    return this.projects.get(workspace)?.[direction].at(-1)?.token;
  }

  record(scope: SectionScope, sections: TabSection[], tabs: OpenTab[]) {
    const { workspace } = scope;
    const prior = local(scope.sections, workspace);
    const next = local(sections, workspace);
    if (!workspace || sameSections(prior, next)) return;
    const stacks = this.bucket(workspace);
    stacks.redo = [];
    // Folding is presentation only. It invalidates a pending redo.
    if (sameSections(prior, next, false)) return;
    const owners = new Map<string, number>();
    for (const id of affected(prior, next)) {
      const version = scope.versions.get(id);
      if (version === undefined || scope.owners.get(id)?.workspace !== workspace) {
        this.projects.delete(workspace);
        return;
      }
      owners.set(id, version);
    }
    const token = ++this.token;
    stacks.undo.push({ token, owners, from: position(next, tabs), to: position(prior, scope.tabs) });
    if (stacks.undo.length > MAX_STEPS) stacks.undo.shift();
    return token;
  }

  plan(scope: SectionScope, direction: SectionDirection): SectionReplay | null {
    const { workspace } = scope;
    const step = this.projects.get(workspace)?.[direction].at(-1);
    if (!step) return null;
    const live = local(scope.sections, workspace);
    if (!sameSections(live, step.from.sections, false)) return null;
    for (const [id, version] of step.owners) {
      if (scope.versions.get(id) !== version || scope.owners.get(id)?.workspace !== workspace) return null;
    }
    const order = restoreOrder(scope, step.from, step.to);
    if (!order) return null;
    const target = step.to.sections.map((section) => {
      const index = live.findIndex((s) => s.id === section.id);
      if (index < 0) return section;
      const current = live[index]!;
      const expected = step.from.sections[index]!;
      return {
        ...section,
        folded: current.folded !== expected.folded ? current.folded : section.folded,
        recentFolded: current.recentFolded !== expected.recentFolded ? current.recentFolded : section.recentFolded,
      };
    });
    const sections = replaceLocal(scope.sections, workspace, target);
    if (new Set(sections.map((s) => s.id)).size !== sections.length) return null;
    const tabs = orderedSectionTabs(order, sections, scope.owners);
    return { workspace, direction, step, sections, tabs };
  }

  /** Advance only after both the document and tab order committed. */
  accept(scope: SectionScope, replay: SectionReplay) {
    const { workspace, step, direction } = replay;
    const stacks = this.projects.get(workspace);
    if (!stacks || stacks[direction].at(-1) !== step) return;
    stacks[direction].pop();
    const opposite = stacks[direction === 'undo' ? 'redo' : 'undo'];
    opposite.push({
      token: ++this.token, owners: step.owners,
      from: position(local(replay.sections, workspace), replay.tabs),
      to: position(local(scope.sections, workspace), scope.tabs),
    });
    if (opposite.length > MAX_STEPS) opposite.shift();
  }
}

/** Write only the order field on a reorder, preserving every other setting
 * (including pending snoozes). Compensate a failed section write only when
 * this window's exact preference update is still current. */
export function saveSectionLayout(
  scope: SectionScope, next: TabSection[], tabs: OpenTab[], activeTabId: string | null,
): 'ok' | 'stale' | 'full' | 'tabs-changed' {
  if (tabs.every((tab, i) => tab === scope.tabs[i]) && tabs.length === scope.tabs.length) {
    return saveTabSections(scope.sections, next);
  }
  try {
    const raw = localStorage.getItem(PREFS_STORAGE_KEY);
    if (!raw) return 'tabs-changed';
    const prefs = JSON.parse(raw);
    const open: OpenTab[] = prefs?.openTabs;
    if (!Array.isArray(open) || open.length !== scope.tabs.length || tabs.length !== open.length ||
        (prefs.activeTabId ?? null) !== activeTabId ||
        open.some((tab, i) => tab?.id !== scope.tabs[i]?.id || tab?.sessionId !== scope.tabs[i]?.sessionId)) {
      return 'tabs-changed';
    }
    const views = new Map(open.map((tab) => [tab.id, tab]));
    if (new Set(tabs.map((t) => t.id)).size !== open.length ||
        tabs.some((tab) => views.get(tab.id)?.sessionId !== tab.sessionId)) return 'tabs-changed';
    const body = JSON.stringify({ ...prefs, openTabs: tabs.map((tab) => views.get(tab.id)) });
    if (localStorage.getItem(PREFS_STORAGE_KEY) !== raw) return 'tabs-changed';
    localStorage.setItem(PREFS_STORAGE_KEY, body);
    const status = saveTabSections(scope.sections, next);
    if (status !== 'ok' && localStorage.getItem(PREFS_STORAGE_KEY) === body) {
      localStorage.setItem(PREFS_STORAGE_KEY, raw);
    }
    return status;
  } catch {
    return 'full';
  }
}
