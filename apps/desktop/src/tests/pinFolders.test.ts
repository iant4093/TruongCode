import { describe, expect, it, vi } from 'vitest';
import {
  editPinFolders, folderFor, folderNameIssue, parsePinFolders, pinBlocks, type PinFolder,
} from '../lib/pinFolders';
import { sessionMenuSections, type SessionMenuOptions } from '../lib/sessionActions';
import {
  adoptPinLayout, forgetSessions, parseSessionState, samePinLayout, saveSessionUpdate,
  toggleMuted, togglePinned, withPinFolders,
} from '../lib/sessionState';
import { layoutSessions } from '../lib/sessions';
import { session } from './fixtures';

const workspace = '/projects/main';
const one = { id: 'a', createdAt: 710 };
const two = { id: 'b', createdAt: 711 };
const folder: PinFolder = { id: 'alpha', name: 'Alpha', workspace, collapsed: true, members: [one, two] };
const remote = { ...folder, id: 'remote', workspace: '/other', members: [{ ...two, id: 'c' }] };
const pinned = ['b', 'c', 'a', 'd'];
const state = parseSessionState({ pinned, pinFolders: [folder, remote] });
const owner = { ...one, workspace };

describe('pin folder persistence', () => {
  it('reads older session marks unchanged and persists only sanitized folder fields', () => {
    expect(parseSessionState({ pinned })).toEqual({ pinned, muted: [], hidden: [], archived: [], unread: [] });
    const raw = [{ ...folder, name: '  Alpha ', extra: 1,
      members: [{ ...one, prompt: 'hidden' }, two, one, { id: 'gone', createdAt: 10 }] }, remote];
    expect(parseSessionState({ pinFolders: raw, pinned })).toEqual(state);
    expect(samePinLayout({ ...state, pinFolders: [folder, remote] }, state)).toBe(true);
    expect(parsePinFolders(raw, [])).toEqual([]);
    expect(parsePinFolders(undefined, pinned)).toEqual([]);
  });

  it('rejects invalid workspace, owner, scope, duplicate and unsafe labels with bounded counts', () => {
    const bogus = [null, false, 42, { ...folder, workspace: '/noncanonical/' },
      { ...folder, name: 'control\u0000' }, { ...folder, name: 'spoof\u202e' },
      { ...folder, name: '\u200e\u2069' }, { ...folder, name: '  ' }, { ...folder, name: '🧭'.repeat(61) },
      { ...folder, members: [{ id: 'a' }, { ...one, createdAt: -1 }, { ...two, createdAt: 0.8 }] }];
    expect(parsePinFolders([...bogus, folder, { ...folder, name: 'Other' }, remote,
      { ...folder, id: 'new', name: 'Duplicate owner' },
      { ...folder, id: 'dupe', name: ' ALPHA ', members: [{ ...one, id: 'd' }] }], pinned)).toEqual([folder, remote]);
    expect(folderNameIssue([], workspace, '🧭'.repeat(60))).toBeUndefined();
    expect(folderNameIssue([{ ...folder, name: 'Résumé' }], workspace, ' Re\u0301sume\u0301 ')).toContain('already');
    const ids = Array.from({ length: 520 }, (_, i) => 'p' + i);
    const members = ids.map((id) => ({ id, createdAt: 1 }));
    expect(parsePinFolders([{ ...folder, members }], ids)[0]?.members).toHaveLength(500);
    expect(parsePinFolders(ids.map((id, i) => ({ ...folder, name: id, id, members: [members[i]] })), ids))
      .toHaveLength(100);
  });

  it('keeps unloaded projects and surviving members, pruning empty groups only on unpin or deletion', () => {
    const previous = togglePinned(state, 'a');
    expect(previous.pinFolders).toEqual([{ ...folder, members: [two] }, remote]);
    const noLocal = forgetSessions(previous, ['b']);
    expect(noLocal.pinFolders).toEqual([remote]);
    expect(forgetSessions(noLocal, ['z'])).toBe(noLocal);
    expect(togglePinned(noLocal, 'c')).not.toHaveProperty('pinFolders');
    expect(togglePinned(previous, 'a').pinFolders).toEqual(previous.pinFolders);
    expect(state.pinned).toEqual(pinned);
    expect(state.pinFolders).toEqual([folder, remote]);
  });

  it('preserves independent marks, rejects stale edits and never writes an invalid replacement', () => {
    let raw = JSON.stringify({ ...state, unread: ['b'], version: 12 });
    const setItem = vi.fn((_key: string, value: string) => { raw = value; });
    const storage = { getItem: () => raw, setItem };
    const unpin = togglePinned(state, 'a');
    expect(saveSessionUpdate(state, unpin, storage)).toBe('ok');
    expect(JSON.parse(raw)).toMatchObject({ ...unpin, unread: ['b'], version: 12 });
    expect(saveSessionUpdate(state, togglePinned(state, 'b'), storage)).toBe('stale');
    expect(saveSessionUpdate(unpin, withPinFolders(unpin, [folder]), storage)).toBe('failed');
    expect(setItem).toHaveBeenCalledTimes(1);
    const muted = toggleMuted(state, 'b');
    expect(saveSessionUpdate(state, muted, storage)).toBe('ok');
    expect(JSON.parse(raw)).toMatchObject({ ...unpin, muted: ['b'], unread: ['b'] });
    expect(adoptPinLayout(muted, unpin)).toEqual({ ...unpin, muted: ['b'] });
    expect(adoptPinLayout(state, muted)).toBe(state);
  });

  it('refuses intervening writes, malformed stores and failed persistence', () => {
    const setItem = vi.fn();
    const change = togglePinned(state, 'c');
    const getItem = vi.fn().mockReturnValueOnce(JSON.stringify(state)).mockReturnValueOnce('null');
    expect(saveSessionUpdate(state, change, { getItem, setItem })).toBe('stale');
    for (const raw of ['null', '[', '["a"]']) {
      expect(saveSessionUpdate(state, change, { getItem: () => raw, setItem })).toBe('failed');
    }
    expect(saveSessionUpdate(state, change, null)).toBe('failed');
    expect(setItem).not.toHaveBeenCalled();
    expect(saveSessionUpdate(state, change, {
      getItem: () => JSON.stringify(state), setItem: () => { throw new Error('quota'); },
    })).toBe('failed');
  });
});

describe('organizing pins', () => {
  it('supports creation, moves, rename, collapse and ungroup without changing the pin order', () => {
    const before = state.pinFolders!;
    const created = editPinFolders(before, { kind: 'create', owner, name: '  New  ' });
    expect(created).toEqual([{ ...folder, members: [two] }, remote,
      { ...folder, id: 'pins-1', name: 'New', collapsed: false, members: [one] }]);
    const moved = editPinFolders(created, { kind: 'assign', owner: { ...two, workspace }, folder: created[2]! });
    expect(moved).toEqual([remote, { ...created[2], members: [one, two] }]);
    const hidden = editPinFolders(moved, { kind: 'collapse', folder: moved[1]! });
    const renamed = editPinFolders(hidden, { kind: 'rename', folder: hidden[1]!, name: ' Updated ' });
    expect(renamed[1]).toMatchObject({ name: 'Updated', collapsed: true });
    const loose = editPinFolders(renamed, { kind: 'assign', owner, folder: null });
    expect(loose[1]!.members).toEqual([two]);
    expect(editPinFolders(loose, { kind: 'dissolve', folder: loose[1]! })).toEqual([remote]);
    expect(state.pinFolders).toEqual([folder, remote]);
    expect(withPinFolders(state, renamed).pinned).toEqual(pinned);
  });

  it('will not act on a clone, stale creation time, duplicate name or wrong project', () => {
    const before = state.pinFolders!;
    expect(folderFor(before, { ...owner, createdAt: 715 })).toBeUndefined();
    expect(folderFor(before, { ...owner, workspace: '/other' })).toBeUndefined();
    expect(editPinFolders(before, { kind: 'assign', owner, folder: before[1]! })).toBe(before);
    expect(editPinFolders(before, { kind: 'assign', owner: { ...owner, createdAt: 6 }, folder: null })).toBe(before);
    expect(editPinFolders(before, { kind: 'dissolve', folder })).toBe(before);
    expect(editPinFolders(before, { kind: 'create', owner, name: 'ALPHA' })).toBe(before);
    expect(editPinFolders(before, { kind: 'rename', folder: before[0]!, name: 'Bad\nname' })).toBe(before);
  });

  it('groups verified families at their first live pin, keeping loose, worker and unpinned order', () => {
    const rows = layoutSessions([
      session({ id: 'a', updated_at: 7, created_at: one.createdAt }),
      session({ id: 'c', updated_at: 9 }), session({ id: 'd', updated_at: 6 }),
      session({ id: 'b', updated_at: 10, created_at: two.createdAt }),
      session({ id: 'child', parent_id: 'a' }), session({ id: 'leaf', parent_id: 'child' }),
      session({ id: 'plain', updated_at: 12 }),
    ], pinned).map((row) => ({ ...row, projectName: 'Main', workspacePath: workspace }));
    const owners = new Map([['a', one.createdAt], ['b', two.createdAt], ['c', two.createdAt]]);
    const blocks = pinBlocks(rows, workspace, state.pinFolders!, owners);
    expect(blocks?.map((group) => [group.folder?.id, group.rows.map((r) => r.session.id)])).toEqual([
      ['alpha', ['b', 'a', 'child', 'leaf']], [undefined, ['c', 'd', 'plain']],
    ]);
    expect(pinBlocks(rows, '/other', [remote], owners)).toBeNull();
    expect(pinBlocks(rows, workspace, [folder], new Map([['b', 0]]))).toBeNull();
    const partial = pinBlocks(rows, workspace, [folder], new Map([['a', one.createdAt]]));
    expect(partial?.find((block) => block.folder)?.rows.map((r) => r.session.id)).toEqual(['a', 'child', 'leaf']);
    expect(rows.map((r) => r.session.id)).toEqual(['b', 'c', 'a', 'child', 'leaf', 'd', 'plain']);
  });

  it('offers organization only for opted-in visible, pinned, local primary sessions', () => {
    const enabled = (options: Partial<SessionMenuOptions>) => sessionMenuSections({
      pinned: true, archived: false, unread: false, muted: false, hidden: false, isChild: false, pinFolder: true, ...options,
    }).flatMap((section) => section.items).some((item) => item.id === 'pin-folder');
    expect(enabled({})).toBe(true);
    for (const options of [{ pinned: false }, { pinFolder: false }, { crossProject: true },
      { isChild: true }, { hidden: true }, { archived: true }]) expect(enabled(options)).toBe(false);
    expect(enabled({ running: true })).toBe(true);
  });
});
