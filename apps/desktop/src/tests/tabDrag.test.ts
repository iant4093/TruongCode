import { describe, expect, it } from 'vitest';
import { adjacentTabDrop, applyTabMove, planTabMove } from '../lib/tabDrag';
import { sectionOwners, type TabSection, type TabSelection } from '../lib/tabSections';

const project = '/work/demo';
const rows = ['a', 'b', 'c', 'd', 'e', 'f'].map((id) => ({ id, parent_id: null }));
const tabs = rows.map(({ id }, i) => ({ id, sessionId: id === 'e' ? 'b' : id, lastUsedAt: 101 - i }));
const owners = sectionOwners(project, rows, null, [], []);
const picked = (...ids: string[]): TabSelection => ({
  workspace: project, surface: 'tabs', anchor: ids[0]!, ids,
});
const ids = (list: readonly { id: string }[]) => list.map((row) => row.id).join('');

describe('tab movement', () => {
  it('preserves exact records and LRU order while moving only the grabbed duplicate', () => {
    const move = planTabMove(tabs, owners, [], null, 'e')!;
    expect(move.moving).toEqual(['e']);
    const result = applyTabMove(tabs, move, { id: 'b', side: 'before' });
    expect(ids(result)).toBe('aebcdf');
    expect(ids(tabs)).toBe('abcdef');
    for (const tab of result) expect(tab).toBe(tabs.find((row) => row.id === tab.id));
    expect(applyTabMove(tabs, move, { id: 'd', side: 'after' })).toBe(tabs);
    expect(applyTabMove(tabs, move, { id: 'e', side: 'after' })).toBe(tabs);
    expect(applyTabMove(tabs, move, { id: 'unknown', side: 'after' })).toBe(tabs);
    expect(applyTabMove(result, move, { id: 'a', side: 'before' })).toBe(result);
    expect(planTabMove([...tabs, tabs[0]!], owners, [], null, 'a')).toBeNull();
    expect(planTabMove(tabs, owners, [], null, 'unknown')).toBeNull();
  });

  it('gathers visibly selected views in strip order, ignoring a Recent or unrelated selection', () => {
    const selection = picked('d', 'b');
    const move = planTabMove(tabs, owners, [], selection, 'e')!;
    expect(move.moving).toEqual(['b', 'd', 'e']);
    expect(ids(applyTabMove(tabs, move, adjacentTabDrop(move, -1)!))).toBe('bdeacf');
    expect(ids(applyTabMove(tabs, move, adjacentTabDrop(move, 1)!))).toBe('acfbde');
    expect(planTabMove(tabs, owners, [], selection, 'c')?.moving).toEqual(['c']);
    expect(planTabMove(tabs, owners, [], { ...selection, surface: 'recent' }, 'b')?.moving).toEqual(['b']);
    expect(planTabMove(tabs, owners, [], picked('b', 'missing'), 'b')).toBeNull();
    const edges = planTabMove(tabs, owners, [], picked('a', 'f'), 'a')!;
    expect(ids(applyTabMove(tabs, edges, adjacentTabDrop(edges, -1)!))).toBe('afbcde');
    expect(ids(applyTabMove(tabs, edges, adjacentTabDrop(edges, 1)!))).toBe('bcdeaf');
  });

  it.each(['pinned', 'missing', 'child', 'project', 'section', 'folded'])(
    'never drags through a %s boundary, including a selected duplicate on the far side', (kind) => {
      const sessions = kind === 'child' ? rows.map((row) => row.id === 'c' ? { ...row, parent_id: 'a' } : row)
        : ['missing', 'project'].includes(kind) ? rows.filter((row) => row.id !== 'c') : rows;
      const map = sectionOwners(project, sessions, null,
        kind === 'project' ? [{ id: 'c', parent_id: null, workspace_path: '/work/other' }] : [],
        kind === 'pinned' ? ['c'] : []);
      const sections: TabSection[] = ['section', 'folded'].includes(kind) ? [{
        id: 'group', workspace: project, members: ['c'], name: 'Group',
        folded: kind === 'folded', recentFolded: false,
      }] : [];
      const move = planTabMove(tabs, map, sections, null, 'a')!;
      expect(move.lane).toEqual(['a', 'b']);
      expect(planTabMove(tabs, map, sections, null, 'c')).toBeNull();
      expect(planTabMove(tabs, map, sections, picked('b', 'a'), 'b')).toBeNull();
      expect(planTabMove(tabs, map, sections, picked('a', 'd'), 'a')).toBeNull();
      expect(applyTabMove(tabs, move, { id: 'd', side: 'before' })).toBe(tabs);
      expect(adjacentTabDrop(move, -1)).toBeNull();
      expect(ids(applyTabMove(tabs, move, adjacentTabDrop(move, 1)!))).toBe('bacdef');
    });
});
