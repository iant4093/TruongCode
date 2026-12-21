import { describe, expect, it } from 'vitest';
import type { PinFolder, PinMember, PinOwner } from '../lib/pinFolders';
import { movePin, pinLayout, readPinOrder, samePinOrder, samePinTarget, type PinTarget } from '../lib/pinOrder';
import {
  adoptPinLayout, forgetSessions, parseSessionState, samePinLayout, saveSessionUpdate, toggleArchived, toggleHidden,
  toggleMuted, togglePinned, withPinOrder,
} from '../lib/sessionState';
import { layoutSessions } from '../lib/sessions';
import { session } from './fixtures';

const workspace = '/a';
const pinned = ['a', 'b', 'c', 'd', 'e', 'f'];
const member = (id: string): PinMember => ({ id, createdAt: pinned.indexOf(id) });
const owner = (id: string): PinOwner => ({ ...member(id), workspace });
const order = (ids: string) => Array.from(ids, owner);
const lane = (ids: string, index = 0): PinTarget => ({
  siblings: Array.from(ids, member), workspace, index, folder: null, custom: true,
});
const owners = new Map(pinned.map((id) => [id, member(id).createdAt]));
const records = pinned.map((id, i) => session({ id, created_at: i, updated_at: 20 - i }));
const rows = layoutSessions([...records, session({ id: 'worker', parent_id: 'b' }),
  session({ id: 'leaf', parent_id: 'worker' }), session({ id: 'unmarked' }),
], pinned).map((row) => ({ ...row, workspacePath: workspace, projectName: 'A' }));
const group: PinFolder = {
  id: 'one', name: 'Group', workspace, members: [member('c'), member('f')], collapsed: false,
};
const sequence = (plan: ReturnType<typeof pinLayout>) =>
  plan.blocks.map((block) => block.rows.map((row) => row.session.id));
const remote = { ...owner('e'), workspace: '/b' };

describe('sorting sidebar pins', () => {
  it('preserves untouched positions, including new pins, and moves descendants with the exact root', () => {
    const before = pinLayout(rows, workspace, owners, [], []);
    expect(sequence(before)).toEqual([['a', 'b', 'worker', 'leaf', 'c', 'd', 'e', 'f', 'unmarked']]);
    expect(before.targets.get('b')).toEqual({ ...lane('abcdef', 1), custom: false });
    expect(before.targets.has('worker')).toBe(false);
    expect(before.targets.has('unmarked')).toBe(false);
    const plan = pinLayout(rows, workspace, owners, [], order('dba'));
    expect(sequence(plan)).toEqual([['d', 'b', 'worker', 'leaf', 'c', 'a', 'e', 'f', 'unmarked']]);
    expect(plan.targets.get('a')).toEqual(lane('dbcaef', 3));
    expect(movePin(order('dba'), plan.targets.get('a')!, 0)).toEqual(order('adbcef'));
    expect(sequence(before)[0]?.[0]).toBe('a');
  });

  it('does not cross folder headers, collapsed or partially unavailable folders or disputed roots', () => {
    const plan = pinLayout(rows, workspace, owners, [group], order('fedcba'));
    expect(sequence(plan)).toEqual([['b', 'worker', 'leaf', 'a'], ['f', 'c'], ['e', 'd', 'unmarked']]);
    expect(plan.targets.get('b')).toEqual(lane('ba'));
    expect(plan.targets.get('f')).toEqual({ ...lane('fc'), folder: group.id });
    expect(plan.targets.get('d')).toEqual(lane('ed', 1));
    expect(movePin(order('fedcba'), plan.targets.get('f')!, 1)).toEqual(order('cedfba'));
    const collapsed = pinLayout(rows, workspace, owners, [{ ...group, collapsed: true }], order('fedcba'));
    expect(collapsed.targets.has('f')).toBe(false);
    expect(collapsed.targets.has('c')).toBe(false);
    const partial = pinLayout(rows, workspace, owners, [{ ...group, members: [...group.members,
      { id: 'unloaded', createdAt: 1 }] }], order('fedcba'));
    expect(partial.targets.has('c')).toBe(false);
    const disputed = pinLayout(rows, workspace, new Map(owners).set('c', 55), [], order('fedcba'));
    expect(disputed.targets.has('c')).toBe(false);
    expect(disputed.targets.get('a')?.siblings.map((m) => m.id)).toEqual(['b', 'a']);
    expect(disputed.targets.get('f')?.siblings.map((m) => m.id)).toEqual(['f', 'e', 'd']);
    expect(pinLayout(rows, '/b', owners, [], order('fedcba')).targets.size).toBe(0);
  });

  it('treats replaced or repeated owners as a fixed boundary and keeps hidden ranks untouched', () => {
    const prior = [owner('d'), { ...owner('c'), createdAt: 55 }, owner('a')];
    const stale = pinLayout(rows, workspace, owners, [], prior);
    expect(stale.targets.has('c')).toBe(false);
    expect(stale.targets.get('a')?.siblings.map((entry) => entry.id)).toEqual(['a', 'b']);
    expect(movePin(prior, stale.targets.get('a')!, 1)).toEqual([prior[0], prior[1], owner('b'), owner('a')]);
    const duplicate = pinLayout([...rows, rows[0]!], workspace, owners, [], order('ba'));
    expect(duplicate.targets.has('a')).toBe(false);
    expect(duplicate.targets.get('b')?.siblings.map((entry) => entry.id)).not.toContain('a');
    expect(sequence(duplicate)[0]?.filter((id) => id === 'a')).toHaveLength(2);
  });

  it('keeps hidden slots and exact foreign identities while rewriting only a selected run', () => {
    const previous = [owner('a'), remote, owner('b'), owner('c'), owner('f')];
    expect(movePin(previous, lane('acd'), 2)).toEqual([owner('c'), remote, owner('b'), owner('d'), owner('f'), owner('a')]);
    expect(movePin(previous, lane('ac'), 'newest')).toEqual([remote, owner('b'), owner('f')]);
    expect(previous).toEqual([owner('a'), remote, owner('b'), owner('c'), owner('f')]);
    expect(samePinOrder(order('abc'), order('acb'))).toBe(false);
    expect(samePinOrder([remote], [owner('e')])).toBe(false);
  });

  it('refuses duplicate, stale and invalid positions and detects a changed sibling incarnation', () => {
    expect(movePin([], lane('aa'), 1)).toBeUndefined();
    expect(movePin([], lane('ab', 2), 0)).toBeUndefined();
    for (const position of [-1, 0, 0.5, 2, Number.NaN, Infinity]) {
      expect(movePin([], lane('ab'), position)).toBeUndefined();
    }
    expect(movePin([{ ...owner('a'), createdAt: 999 }], lane('ab'), 1)).toBeUndefined();
    expect(movePin([], { ...lane('ab'), custom: false }, 'newest')).toBeUndefined();
    expect(samePinTarget(lane('ab'), lane('ab'))).toBe(true);
    for (const target of [undefined, lane('ba'), lane('a'), lane('ab', 1), { ...lane('ab'), workspace: '/b' },
      { ...lane('ab'), folder: 'other' }, { ...lane('ab'), siblings: [member('a'), { ...member('b'), createdAt: 12 }] }]) {
      expect(samePinTarget(lane('ab'), target)).toBe(false);
    }
  });
});

describe('persistent pin order', () => {
  it('reads only bounded, canonical entries of pinned chats and retains legacy lists', () => {
    const raw = [null, false, { ...owner('a'), id: 'not-pinned' }, { ...owner('a'), workspace: '/a/' },
      { ...owner('c'), createdAt: -1 }, { ...owner('c'), createdAt: 1.5 }, { ...owner('d'), workspace: '/a\u202e' },
      { ...owner('e'), title: 'private', messages: ['hidden'] }, owner('e'), remote, owner('a')];
    const state = parseSessionState({ pinned, pinOrder: raw });
    expect(state.pinOrder).toEqual([owner('e'), remote, owner('a')]);
    expect(state.pinned).toEqual(pinned);
    expect(parseSessionState({ pinned })).not.toHaveProperty('pinOrder');
    expect(readPinOrder(order('abcd'), pinned, 2)).toEqual(order('ab'));
  });

  it('keeps archive, hidden and muted order, pruning only explicit unpins and committed deletes', () => {
    const state = parseSessionState({ pinned, pinOrder: order('bfdac'), pinFolders: [group] });
    const changed = toggleMuted(toggleArchived(toggleHidden(state, 'f'), 'b'), 'a');
    expect(samePinLayout(changed, state)).toBe(true);
    const unpinned = togglePinned(changed, 'f');
    expect(unpinned.pinOrder).toEqual(order('bdac'));
    expect(unpinned.pinFolders?.[0]?.members).toEqual([member('c')]);
    expect(togglePinned(unpinned, 'f').pinOrder).toEqual(order('bdac'));
    expect(forgetSessions(unpinned, ['a', 'c']).pinOrder).toEqual(order('bd'));
    expect(forgetSessions(unpinned, pinned)).not.toHaveProperty('pinOrder');
    expect(state.pinOrder).toEqual(order('bfdac'));
  });

  it('guards concurrent order changes, adoption and partial writes without reverting other overlays', () => {
    const before = parseSessionState({ pinned, pinFolders: [group], pinOrder: order('ba') });
    const next = withPinOrder(before, order('ab'));
    let raw = JSON.stringify({ ...before, unread: ['c'] });
    const storage = { getItem: () => raw, setItem: (_: string, value: string) => { raw = value; } };
    expect(saveSessionUpdate(before, next, storage)).toBe('ok');
    expect(JSON.parse(raw)).toEqual({ ...next, unread: ['c'] });
    expect(saveSessionUpdate(before, togglePinned(before, 'f'), storage)).toBe('stale');
    expect(saveSessionUpdate(before, toggleMuted(before, 'a'), storage)).toBe('ok');
    expect(JSON.parse(raw)).toEqual({ ...next, muted: ['a'], unread: ['c'] });
    expect(adoptPinLayout(toggleMuted(before, 'b'), next)).toEqual({ ...next, muted: ['b'] });
    expect(saveSessionUpdate(next, withPinOrder(next, order('aa')), storage)).toBe('failed');
    expect(saveSessionUpdate(next, withPinOrder(next, []), storage)).toBe('ok');
    expect(JSON.parse(raw)).not.toHaveProperty('pinOrder');
  });
});
