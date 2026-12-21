import { afterEach, describe, expect, it, vi } from 'vitest';
import { PREFS_STORAGE_KEY } from '../lib/preferences';
import {
  TabSectionHistory, saveSectionLayout, sectionVersions, type SectionDirection, type SectionScope,
} from '../lib/tabSectionHistory';
import {
  TAB_SECTIONS_KEY, editTabSections, orderedSectionTabs, type SectionEdit, type TabSection,
} from '../lib/tabSections';

const workspace = '/demo';
const tab = (id: string, sessionId = id) => ({ id, sessionId, lastUsedAt: 7 });
const views = (...ids: string[]) => ids.map((id) => tab(id));
const ids = (scope: SectionScope) => scope.tabs.map((view) => view.id);
const section: TabSection = {
  workspace, id: 'first', name: 'Build', members: ['a', 'c'], folded: false, recentFolded: false,
};
const fixture = (sections: TabSection[] = [], root = workspace): SectionScope => {
  const tabs = views('a', 'b', 'c', 'd', 'e');
  const owners = new Map(tabs.map(({ sessionId }) => [sessionId, { sessionId, workspace: root }]));
  const versions = new Map(tabs.map(({ sessionId }) => [sessionId, 111]));
  return { workspace: root, sections, tabs: orderedSectionTabs(tabs, sections, owners), owners, versions };
};
function change(history: TabSectionHistory, prior: SectionScope, edit: SectionEdit) {
  const sections = editTabSections(prior.sections, edit);
  const tabs = orderedSectionTabs(prior.tabs, sections, prior.owners);
  history.record(prior, sections, tabs);
  return { ...prior, sections, tabs };
}
function step(history: TabSectionHistory, prior: SectionScope, direction: SectionDirection = 'undo') {
  const plan = history.plan(prior, direction)!;
  expect(plan).toBeTruthy();
  history.accept(prior, plan);
  return { ...prior, sections: plan.sections, tabs: plan.tabs };
}
const create: SectionEdit = { kind: 'create', ids: ['a', 'c'], workspace, name: 'Group' };

describe('tab section history', () => {
  it('restores only surviving views, preserving duplicate identities, snoozes, newer tabs and recency', () => {
    const history = new TabSectionHistory();
    const initial = fixture();
    initial.tabs.push(tab('again', 'c'));
    const grouped = change(history, initial, create);
    expect(ids(grouped)).toEqual(['a', 'c', 'again', 'b', 'd', 'e']);
    const current = { ...grouped, tabs: grouped.tabs.filter((v) => v.id !== 'd') };
    const fresh = tab('new', 'b');
    const touched = { ...current.tabs[1]!, lastUsedAt: 333 };
    current.tabs[1] = touched;
    current.tabs.splice(3, 0, fresh);
    const previous = step(history, current);
    expect(ids(previous)).toEqual(['a', 'b', 'c', 'new', 'e', 'again']);
    expect(previous.tabs[2]).toBe(touched);
    expect(previous.tabs[3]).toBe(fresh);
    expect(previous.sections).toEqual([]);
    const again = step(history, previous, 'redo');
    expect(again.tabs).toEqual(current.tabs);
    expect(again.sections).toEqual(grouped.sections);
  });

  it('keeps a subsequent manual reorder and never recycles a reassigned tab ID', () => {
    const history = new TabSectionHistory();
    const grouped = change(history, fixture(), create);
    expect(history.plan({ ...grouped, tabs: [tab('c', 'e')] }, 'undo')).toBeNull();
    const manual = views('d', 'a', 'c', 'b', 'e');
    expect(step(history, { ...grouped, tabs: manual }).tabs).toBe(manual);
  });

  it('round-trips member changes, independent project edits, section order and dissolution', () => {
    const history = new TabSectionHistory();
    const other = { ...section, id: 'other', name: 'Server', members: ['d', 'e'] };
    const foreign = { ...section, workspace: '/other', id: 'foreign' };
    const initial = fixture([section, foreign, other]);
    const swapped = change(history, initial, { kind: 'move', section: 'first', delta: 1 });
    const added = change(history, swapped, { kind: 'add', section: 'other', workspace, ids: ['a', 'c'] });
    const ungrouped = change(history, added, { kind: 'ungroup', workspace, ids: ['a'] });
    const renamed = change(history, ungrouped, { kind: 'rename', section: 'other', name: 'Backend' });
    const latest = change(history, renamed, { kind: 'remove', section: 'other' });
    const otherRoot = change(history, fixture(latest.sections, '/other'),
      { kind: 'rename', section: 'foreign', name: 'Keep me' });
    let current = { ...latest, sections: otherRoot.sections };
    for (const expected of [renamed, ungrouped, added, swapped, initial]) {
      current = step(history, current);
      expect(current.sections.filter((s) => s.workspace === workspace))
        .toEqual(expected.sections.filter((s) => s.workspace === workspace));
      expect(current.sections.find((s) => s.workspace === '/other')?.name).toBe('Keep me');
      expect(current.tabs).toEqual(expected.tabs);
    }
    expect(history.plan(current, 'undo')).toBeNull();
    expect(history.latest('/other', 'undo')).toBeDefined();
    for (const expected of [swapped, added, ungrouped, renamed, latest]) {
      current = step(history, current, 'redo');
      expect(current.sections.filter((s) => s.workspace === workspace))
        .toEqual(expected.sections.filter((s) => s.workspace === workspace));
    }
  });

  it('caps each stack at twenty, keeps fold state and clears redo when the branch changes', () => {
    const history = new TabSectionHistory();
    let cur = fixture([section]);
    for (let n = 1; n <= 25; n++) {
      cur = change(history, cur, { kind: 'rename', section: 'first', name: 'Step ' + n });
    }
    for (let n = 0; n < 20; n++) cur = step(history, cur);
    expect(cur.sections[0]?.name).toBe('Step 5');
    expect(history.plan(cur, 'undo')).toBeNull();
    cur = step(history, cur, 'redo');
    cur = change(history, cur, { kind: 'fold', section: 'first', surface: 'recent' });
    expect(history.plan(cur, 'redo')).toBeNull();
    cur = step(history, cur);
    expect(cur.sections[0]).toMatchObject({ name: 'Step 5', recentFolded: true });
    cur = change(history, cur, { kind: 'rename', section: 'first', name: 'Different' });
    expect(history.plan(cur, 'redo')).toBeNull();
  });

  it('rejects missing, reassigned, pinned, ambiguous, externally changed and conflicting records', () => {
    const history = new TabSectionHistory();
    const removed = change(history, fixture([section]), { kind: 'remove', section: 'first' });
    const check = (options: Partial<SectionScope>) => history.plan({ ...removed, ...options }, 'undo');
    expect(check({ workspace: '/another' })).toBeNull();
    expect(check({ versions: new Map([['a', 111]]) })).toBeNull();
    expect(check({ versions: new Map(removed.versions).set('a', 112) })).toBeNull();
    expect(check({ owners: new Map() })).toBeNull();
    expect(check({ owners: new Map(removed.owners).set('a', { workspace: '/other', sessionId: 'a' }) })).toBeNull();
    expect(check({ sections: [{ ...section, workspace: '/other' }] })).toBeNull();
    expect(check({ sections: [{ ...section, name: 'Concurrent' }] })).toBeNull();
    expect(check({})).toBeTruthy();
    history.invalidate(removed.sections, [section]);
    expect(check({})).toBeNull();
  });

  it('rejects hidden, archived, worker, stale and cross-project metadata even with a cached duplicate', () => {
    const rows = ['a', 'b', 'c', 'd', 'e', 'f'].map((id) => ({ id, parent_id: null, created_at: 1 }));
    const versions = sectionVersions(workspace, rows, rows[1]!, [
      { ...rows[0]!, workspace_path: '/other' },
      { ...rows[1]!, workspace_path: workspace, created_at: 2 },
      { ...rows[2]!, workspace_path: workspace, parent_id: 'a' },
      { ...rows[5]!, workspace_path: workspace + '/' },
    ], ['d', 'e']);
    expect([...versions]).toEqual([['f', 1]]);
  });
});

describe('section order persistence', () => {
  afterEach(() => vi.unstubAllGlobals());
  const setup = () => {
    const scope = fixture();
    const next = [section];
    const tabs = orderedSectionTabs(scope.tabs, next, scope.owners);
    const prefs = { openTabs: scope.tabs, activeTabId: 'a', theme: 'custom', snoozedTabs: [{ id: 'parked' }] };
    const storage = new Map([[PREFS_STORAGE_KEY, JSON.stringify(prefs)]]);
    const setItem = vi.fn((k: string, v: string) => { storage.set(k, v); });
    vi.stubGlobal('localStorage', { getItem: (k: string) => storage.get(k) ?? null, setItem });
    return { prefs, storage, setItem, save: () => saveSectionLayout(scope, next, tabs, 'a') };
  };

  it('persists order alone and leaves newer settings and snooze receipts intact', () => {
    const { storage, prefs, save } = setup();
    expect(save()).toBe('ok');
    expect(JSON.parse(storage.get(PREFS_STORAGE_KEY)!)).toEqual({ ...prefs, openTabs: views('a', 'c', 'b', 'd', 'e') });
    expect(JSON.parse(storage.get(TAB_SECTIONS_KEY)!)).toEqual([section]);
  });

  it('refuses corrupt or partial stored sections and leaves both keys intact', () => {
    const { storage, prefs, save } = setup();
    for (const raw of ['{', '[null]', JSON.stringify([{ ...section, members: ['a', 'a'] }])]) {
      storage.set(TAB_SECTIONS_KEY, raw);
      expect(save()).toBe('full');
      expect(storage.get(TAB_SECTIONS_KEY)).toBe(raw);
      expect(storage.get(PREFS_STORAGE_KEY)).toBe(JSON.stringify(prefs));
    }
  });

  it('rolls back a failed section write and refuses stale tab order or focus', () => {
    const { storage, prefs, setItem, save } = setup();
    setItem.mockImplementation((k, v) => {
      if (k === TAB_SECTIONS_KEY) throw new Error('quota');
      storage.set(k, v);
    });
    expect(save()).toBe('full');
    expect(storage.get(PREFS_STORAGE_KEY)).toBe(JSON.stringify(prefs));
    for (const patch of [{ activeTabId: 'b' }, { openTabs: views('a', 'c', 'b', 'd', 'e') }]) {
      const current = JSON.stringify({ ...prefs, ...patch });
      storage.set(PREFS_STORAGE_KEY, current);
      expect(save()).toBe('tabs-changed');
      expect(storage.get(PREFS_STORAGE_KEY)).toBe(current);
      expect(storage.has(TAB_SECTIONS_KEY)).toBe(false);
    }
  });
});
