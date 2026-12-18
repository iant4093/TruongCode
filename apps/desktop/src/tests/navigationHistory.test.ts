import { describe, expect, it } from 'vitest';
import {
  destination, initialNavigation, pruneNavigation, traverse, visit,
  type NavigationHistory, type Place,
} from '../lib/navigationHistory';

const a = { kind: 'session', tabId: 'tab:a', sessionId: 'a' } as const;
const a2 = { ...a, tabId: 'tab:a~2' };
const b = { kind: 'session', tabId: 'tab:b', sessionId: 'b' } as const;
const tabs = [a, a2, b].map(({ tabId, sessionId }) => ({ id: tabId, sessionId }));
const draft = { kind: 'draft', workspace: '/home/example' } as const;
const search = { kind: 'search' } as const;
const settings = { kind: 'settings', tab: 'mcp' } as const;

function history(...places: Place[]): NavigationHistory {
  return places.reduce(visit, initialNavigation);
}

describe('Desktop navigation history', () => {
  it('seeds Home, deduplicates visits, preserves duplicate tabs and drops a forward branch on new visits', () => {
    const start = history(a, a, a2, b);
    expect(start.back).toEqual([{ kind: 'home' }, a, a2]);
    expect(visit(start, b)).toBe(start);
    const previous = traverse(start, 'back');
    expect(previous.current).toEqual(a2);
    expect(destination(previous, 'forward')).toEqual(b);
    expect(traverse(previous, 'forward')).toEqual(start);
    expect(visit(previous, search).forward).toEqual([]);
    expect(traverse(start, 'forward')).toBe(start);
    expect(traverse(initialNavigation, 'back')).toBe(initialNavigation);
  });

  it('records Settings once with the last page visited and keeps local draft navigation workspace-bound', () => {
    const start = history(a, draft, { kind: 'settings', tab: 'models' }, settings, search);
    expect(start.back).toEqual([{ kind: 'home' }, a, draft, settings]);
    expect(pruneNavigation(start, tabs, draft.workspace)).toBe(start);
    expect(pruneNavigation(start, tabs, '/other').back).toEqual([{ kind: 'home' }, a, settings]);
  });

  it('drops evicted or reused IDs and removes all visits to deleted sessions on both sides', () => {
    const start = traverse(history(a, b, a2, search, a), 'back');
    const deleted = pruneNavigation(start, tabs, '', new Set(['a']));
    expect(deleted.back).toEqual([{ kind: 'home' }, b]);
    expect(deleted.current).toEqual(search);
    expect(deleted.forward).toEqual([]);
    const swapped = [{ id: a.tabId, sessionId: 'different' }, tabs[1]!];
    expect(pruneNavigation(start, swapped, '').back).toEqual([{ kind: 'home' }, a2]);
  });

  it('skips a repeated current place when a tab in between is closed and caps history at 100', () => {
    const filtered = pruneNavigation(history(a, b, a), [tabs[0]!], '');
    expect(filtered.back).toEqual([{ kind: 'home' }]);
    let many = initialNavigation;
    for (let i = 0; i < 250; i += 1) many = visit(many, i % 2 ? a : b);
    expect(many.back).toHaveLength(99);
    expect(traverse(many, 'back').current).toEqual(b);
  });
});
