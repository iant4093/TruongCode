import { describe, expect, it, vi } from 'vitest';
import { adjacentTabDrop, applyTabMove, dragEdge, dragScroll, planTabMove } from '../lib/tabDrag';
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

describe('edge scrolling for tabs and pins', () => {
  const bounds = { left: 20, right: 220, top: 20, bottom: 120 } as DOMRectReadOnly;

  it('varies speed with distance, stays near the list and respects both ends of the movable group', () => {
    const horizontal = (x: number, y = 60) => dragEdge(bounds, 'x', x, y, -20, 250);
    expect(horizontal(176)).toBeUndefined();
    expect(horizontal(208)).toEqual({ rate: 270, room: 30 });
    expect(horizontal(220)).toEqual({ rate: 540, room: 30 });
    expect(horizontal(260)).toEqual({ rate: 810, room: 30 });
    expect(horizontal(269)).toBeUndefined();
    expect(horizontal(8)).toEqual({ rate: -810, room: 40 });
    expect(horizontal(8, -29)).toBeUndefined();
    expect(dragEdge(bounds, 'x', 8, 30, 20, 500)).toBeUndefined();
    expect(dragEdge(bounds, 'y', 130, 12, -70, 110)?.rate).toBe(-720);
    expect(dragEdge(bounds, 'y', 130, 122, -70, 110)).toBeUndefined();
    expect(dragEdge(bounds, 'y', 269, 132, -70, 200)).toBeUndefined();
  });

  it.each([30, 60, 120, 144])('matches elapsed time at %i Hz despite rounded offsets and dense pointer events', hz => {
    const frames = new Map<number, FrameRequestCallback>();
    let index = 0;
    vi.stubGlobal('window', {
      requestAnimationFrame(cb: FrameRequestCallback) { frames.set(++index, cb); return index; },
      cancelAnimationFrame(id: number) { frames.delete(id); },
    });
    try {
      let pixels = 0;
      const node = {
        currentCSSZoom: 1.2, get scrollLeft() { return pixels; },
        set scrollLeft(value: number) { pixels = Math.round(value); },
      } as HTMLElement;
      const edge = { rate: 540, room: 500 };
      const driver = dragScroll(node, 'scrollLeft', time => driver.update(edge, time));
      function tick(time: number) {
        expect(frames.size).toBe(1);
        const next = [...frames.values()][0];
        frames.clear();
        next(time);
      }
      for (let i = 0; i <= hz / 2; i++) {
        driver.update(edge);
        driver.update(edge);
        tick(i * 1000 / hz);
      }
      expect(pixels).toBe(Math.round(540 * (0.5 + 1 / 120) / 1.2));
      const before = pixels;
      tick(2_000);
      expect(pixels - before).toBeLessThanOrEqual(Math.ceil(540 * 0.05 / 1.2));
      driver.update(undefined);
      expect(frames.size).toBe(0);
    } finally {
      vi.unstubAllGlobals();
    }
  });
});
