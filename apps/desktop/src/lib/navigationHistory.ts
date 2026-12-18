// The desktop has a single unpersisted draft per workspace. Stored session
// visits use their tab identity so traversing history never creates a tab.
import type { SettingsTabId } from './settings';
import type { OpenTab } from './tabs';

export type Place =
  | { kind: 'home' }
  | { kind: 'search' }
  | { kind: 'settings'; tab: SettingsTabId }
  | { kind: 'draft'; workspace: string }
  | { kind: 'session'; sessionId: string; tabId: string };
export type Direction = 'back' | 'forward';
export interface NavigationHistory {
  readonly back: readonly Place[];
  readonly current: Place | null;
  readonly forward: readonly Place[];
}

const LIMIT = 100;
export const initialNavigation: NavigationHistory = {
  back: [], current: { kind: 'home' }, forward: [],
};

function same(a: Place | null | undefined, b: Place): boolean {
  if (!a || a.kind !== b.kind) return false;
  if (a.kind === 'session') {
    return b.kind === 'session' && a.sessionId === b.sessionId && a.tabId === b.tabId;
  }
  return a.kind !== 'draft' || (b.kind === 'draft' && a.workspace === b.workspace);
}

export function visit(history: NavigationHistory, destination: Place): NavigationHistory {
  const current = history.current;
  if (same(current, destination)) {
    // Moving between Settings pages replaces that one visit.
    return current?.kind === 'settings' && destination.kind === 'settings' &&
      destination.tab !== current.tab ? { ...history, current: destination } : history;
  }
  const back = current ? [...history.back, current].slice(1 - LIMIT) : history.back;
  return { back, current: destination, forward: [] };
}

export function destination(history: NavigationHistory, direction: Direction): Place | null {
  return history[direction].at(-1) ?? null;
}

/** Commit only after the backend has confirmed the requested session. */
export function traverse(history: NavigationHistory, direction: Direction): NavigationHistory {
  const next = destination(history, direction);
  if (!next || !history.current) return history;
  const opposite = direction === 'back' ? 'forward' : 'back';
  return {
    ...history,
    [direction]: history[direction].slice(0, -1),
    current: next,
    [opposite]: [...history[opposite], history.current],
  };
}

/** Remove closed/evicted tabs, deleted sessions, and drafts from an old
 * workspace. If removal joins two visits to the same place, skip the repeat. */
export function pruneNavigation(
  history: NavigationHistory,
  tabs: readonly OpenTab[],
  workspace: string,
  deleted?: ReadonlySet<string>,
): NavigationHistory {
  const keep = (entry: Place) => {
    if (entry.kind === 'draft') return entry.workspace === workspace;
    if (entry.kind !== 'session') return true;
    return !deleted?.has(entry.sessionId) &&
      tabs.some((tab) => tab.id === entry.tabId && tab.sessionId === entry.sessionId);
  };
  const current = history.current && keep(history.current) ? history.current : null;
  function prune(entries: readonly Place[]) {
    const next: Place[] = [];
    for (const entry of entries) {
      if (keep(entry) && !same(next.at(-1), entry)) next.push(entry);
    }
    if (current && same(next.at(-1), current)) next.pop();
    return next.length === entries.length ? entries : next;
  }
  const back = prune(history.back);
  const forward = prune(history.forward);
  return current === history.current && back === history.back && forward === history.forward
    ? history : { current, back, forward };
}
