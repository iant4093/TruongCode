// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  TAB_SECTIONS_KEY, defaultSectionName, editTabSections, loadTabSections, orderedSectionTabs, parseTabSections,
  saveTabSections, sectionBlocks, sectionFor, sectionNameError, sectionOwners, selectForSection, ungroupSessions,
  type TabSection,
} from '../lib/tabSections';

const first: TabSection = {
  workspace: '/demo', id: 'a', name: 'Core', folded: false, recentFolded: true, members: ['one', 'two'],
};
const next: TabSection = { ...first, id: 'b', name: 'UI', members: ['three'] };
const other: TabSection = { ...first, id: 'outside', workspace: '/other' };
const sections = [first, other, next];
const owner = (sessionId: string, workspace = '/demo') => ({ sessionId, workspace });
afterEach(() => {
  vi.restoreAllMocks();
  localStorage.clear();
});

describe('private desktop tab sections', () => {
  it('rejects unsafe and duplicate names per workspace, including Unicode equivalents', () => {
    expect(sectionNameError(sections, '/demo', '   ')).toMatch(/Enter/);
    expect(sectionNameError(sections, '/demo', ' CORE ')).toMatch(/already/);
    expect(sectionNameError(sections, '/elsewhere', 'Core')).toBeUndefined();
    expect(sectionNameError(sections, '/demo', 'core', first.id)).toBeUndefined();
    expect(sectionNameError([{ ...first, name: 'Résumé' }], '/demo', 're\u0301sume\u0301')).toMatch(/already/);
    for (const name of ['\n', '\tX', 'A\u202eB', '\u2069Readme', '\u0085']) {
      expect(sectionNameError([], '/demo', name)).toBeTruthy();
    }
    expect(sectionNameError([], '/demo', '👩'.repeat(60))).toBeUndefined();
    expect(sectionNameError([], '/demo', '👩'.repeat(61))).toMatch(/60/);
    expect(defaultSectionName([{ ...first, name: 'new section' }], '/demo')).toBe('New section 2');
  });

  it('parses only bounded, unique owned members and exact booleans', () => {
    const dirty = [
      null, 4, {}, { ...next, id: 'x', name: 'bad\u202e' },
      { ...first, members: ['one', 'one', {}, '\n', 'two'], folded: 1, extra: 123 },
      other, { ...first, members: ['bogus'] }, { ...next, members: ['one', 'three'] },
    ];
    expect(parseTabSections(JSON.stringify(dirty))).toEqual(sections);
    for (const raw of [null, '{}', '[false]', 'oops', ' '.repeat(524289)]) {
      expect(parseTabSections(raw)).toEqual([]);
    }
    const members = Array.from({ length: 2500 }, (_, n) => 'member-' + n);
    expect(parseTabSections(JSON.stringify([{ ...first, members }]))[0]?.members).toHaveLength(2000);
  });

  it('fails safely on stale, quota and truncating writes, preserving previous membership', () => {
    expect(saveTabSections([], sections)).toBe('ok');
    expect(loadTabSections()).toEqual(sections);
    expect(saveTabSections([], [])).toBe('stale');
    expect(saveTabSections(sections, [...sections, { ...next, id: 'x' }])).toBe('full');
    const many = Array.from({ length: 100 }, (_, i) => ({
      ...first, id: 'g-' + i, name: 'Group ' + i, members: [String(i)],
    }));
    expect(saveTabSections(sections, [...many, other])).toBe('full');
    vi.spyOn(Storage.prototype, 'setItem').mockImplementationOnce(() => { throw new Error('quota'); });
    expect(saveTabSections(sections, [other])).toBe('full');
    expect(loadTabSections()).toEqual(sections);
    expect(saveTabSections(sections, [])).toBe('ok');
    expect(localStorage.getItem(TAB_SECTIONS_KEY)).toBeNull();
  });

  it('bounds membership to the authoritative workspace and excludes children and pins', () => {
    const row = (id: string, parent_id: string | null = null) => ({ id, parent_id });
    const owners = sectionOwners('D:\\project\\', [row('one'), row('pin'), row('child', 'one')],
      row('active'), ['one', 'two', 'child'].map((id) => ({ ...row(id), workspace_path: '/other' })), ['pin']);
    expect(owners.get('one')).toEqual(owner('one', 'D:/project'));
    expect(owners.get('active')).toEqual(owner('active', 'D:/project'));
    expect(owners.get('two')).toEqual(owner('two', '/other'));
    expect(owners.has('child')).toBe(false);
    expect(owners.has('pin')).toBe(false);
    expect(owners.has('new')).toBe(false);
    expect(sectionFor(sections, owners.get('one')!)).toBeUndefined();
    expect(sectionFor(sections, owners.get('two')!)).toBe(other);
  });

  it('moves and ungroups exact members, discarding only empty sections in the correct workspace', () => {
    const created = editTabSections(sections, {
      kind: 'create', workspace: '/demo', name: '  Docs  ', ids: ['one', 'one'], before: next.id,
    });
    expect(created.map((s) => s.name)).toEqual(['Core', 'Core', 'Docs', 'UI']);
    expect(created[2]?.members).toEqual(['one']);
    const moved = editTabSections(created, { kind: 'add', section: first.id, workspace: '/demo', ids: ['one', 'two'] });
    expect(moved).toEqual([{ ...first, recentFolded: false, members: ['two', 'one'] }, other, next]);
    expect(editTabSections(moved, { kind: 'add', workspace: '/other', section: first.id, ids: ['one'] })).toBe(moved);
    expect(ungroupSessions(moved, '/demo', ['two', 'one'])).toEqual([other, next]);
    expect(ungroupSessions(moved, '/missing', ['two'])).toBe(moved);
    expect(editTabSections(moved, { kind: 'rename', section: next.id, name: 'Core' })).toBe(moved);
    expect(editTabSections(moved, { kind: 'remove', section: first.id })).toEqual([other, next]);
    expect(sections[0]!.members).toEqual(['one', 'two']);
  });

  it('keeps section slots, workspace positions, child trees and duplicate tab records stable', () => {
    const tabs = ['three', 'other', 'untouched', 'two', 'one', 'one'].map((sessionId, id) => ({ id, sessionId }));
    const owners = new Map(tabs.map(({ sessionId: id }) => [id, owner(id)]));
    owners.set('other', owner('one', '/other'));
    const ordered = orderedSectionTabs(tabs, sections, owners);
    expect(ordered.map((tab) => tab.id)).toEqual([4, 5, 3, 1, 2, 0]);
    expect(orderedSectionTabs(ordered, sections, owners)).toBe(ordered);
    const moved = editTabSections(sections, { kind: 'move', section: first.id, delta: 1 });
    expect(moved).toEqual([next, other, first]);
    const reversed = editTabSections(moved, { kind: 'move', section: first.id, member: 'two', delta: -1 });
    expect(orderedSectionTabs(ordered, reversed, owners).map((tab) => tab.id)).toEqual([0, 1, 2, 3, 4, 5]);
    const recent = ['two', 'worker', 'standalone', 'one'];
    const blocks = sectionBlocks(recent, sections, (id) => owner(id === 'worker' ? 'two' : id));
    expect(blocks.map(({ rows }) => rows)).toEqual([['one', 'two', 'worker'], ['standalone']]);
  });

  it('uses the visible order and a workspace-specific Shift anchor, deduplicating views', () => {
    const visible = ['one', 'one', 'two', 'three'];
    const a = selectForSection(null, owner('three'), 'tabs', visible, 'one', true);
    expect(a?.ids).toEqual(['one', 'two', 'three']);
    const b = selectForSection(a, owner('two'), 'tabs', visible, 'one', false);
    expect(b?.ids).toEqual(['one', 'three']);
    expect(selectForSection(b, owner('three'), 'tabs', visible, null, true)?.ids).toEqual(['two', 'three']);
    expect(selectForSection(b, owner('two'), 'recent', visible, null, true)?.ids).toEqual(['two']);
    expect(selectForSection(b, owner('one', '/other'), 'tabs', ['one'], null, false)?.ids).toEqual(['one']);
    expect(selectForSection(b, owner('hidden'), 'tabs', visible, null, true)).toBe(b);
    expect(selectForSection(b, owner('one'), 'tabs', ['one'], null, false)).toBeNull();
  });
});
