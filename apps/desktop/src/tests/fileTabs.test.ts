// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  adoptDraftFiles, changeFileTabs, editDockFileTabs, FILE_TAB_LIMIT, FILE_TABS_KEY, filesForBoard,
  fileTabDropIndex, loadFileTabs, putFileTabs, recentFileMatches, saveFileTabs, type FileTabs,
} from '../lib/fileTabs';
import { fileQueryTarget } from '../lib/files';
import * as keymaps from '../lib/keymap';
import { handleFileTabKey } from '../components/FileTabsBar';
import { session } from './fixtures';

const root = session();
const worker = session({ id: 'worker', parent_id: root.id });
const child = session({ id: 'child', parent_id: worker.id });
const board = { workspacePath: '/work/a', sessions: [root, worker, child], activeSessionId: root.id, activeSession: root };
const empty = filesForBoard([], board);
const open = (tabs: FileTabs, path: string) => changeFileTabs(tabs, { type: 'open', path });
const close = (tabs: FileTabs, path: string) => changeFileTabs(tabs, { type: 'close', path });

afterEach(() => {
  vi.restoreAllMocks();
  localStorage.clear();
});

describe('Workspace file tabs', () => {
  it('shares a root with nested workers and isolates workspaces, chats and new drafts', () => {
    const tabs = open(empty, 'src/name.ts');
    const all = putFileTabs([], tabs);
    expect(filesForBoard(all, { ...board, activeSessionId: child.id, activeSession: child })).toBe(tabs);
    expect(filesForBoard(all, { ...board, workspacePath: '/work/b' }).paths).toEqual([]);
    expect(filesForBoard(all, { ...board, activeSessionId: 'other' }).paths).toEqual([]);
    const draft = filesForBoard(all, { ...board, activeSession: null, activeSessionId: null });
    expect(draft.paths).toEqual([]);
    const draftFiles = putFileTabs(all, open(draft, 'notes.md'));
    expect(adoptDraftFiles(draftFiles, '/work/b', 'created')).toBe(draftFiles);
    const migrated = adoptDraftFiles(draftFiles, board.workspacePath, 'created');
    expect(migrated.find((entry) => entry.root === 'created')?.paths).toEqual(['notes.md']);
    expect(migrated.find((entry) => entry.root === null)).toBeUndefined();
    expect(filesForBoard(migrated, board)).toBe(tabs);
  });

  it('deduplicates, wraps, reorders, closes neighbors and reopens in last-closed order', () => {
    const tabs = ['a', 'b', 'c'].reduce(open, empty);
    expect(open(tabs, 'a').paths).toEqual(['a', 'b', 'c']);
    const first = changeFileTabs(tabs, { type: 'step', delta: 1 });
    expect(first.active).toBe('a');
    expect(changeFileTabs(first, { type: 'step', delta: -1 }).active).toBe('c');
    const moved = changeFileTabs(first, { type: 'move', path: 'a', to: 1 });
    expect(moved.paths).toEqual(['b', 'a', 'c']);
    expect(changeFileTabs(moved, { type: 'move', path: 'a', to: 3 })).toBe(moved);
    const next = close(moved, 'a');
    expect(next.active).toBe('c');
    expect(close(next, 'b').active).toBe('c');
    const previous = close(next, 'c');
    expect(previous.active).toBe('b');
    const none = close(previous, 'b');
    expect(none.active).toBeNull();
    const reopened = changeFileTabs(none, { type: 'reopen' });
    expect(reopened).toMatchObject({ active: 'b', paths: ['b'], closed: ['c', 'a'] });
    expect(open(reopened, 'a').closed).toEqual(['c']);
    expect(changeFileTabs(moved, { type: 'keep', path: 'a' })).toMatchObject({
      active: 'a', paths: ['a'], closed: ['b', 'c'],
    });
  });

  it('limits dock group edits to saved paths and retires only an explicitly removed source', () => {
    const tabs = ['a', 'b', 'c'].reduce(open, empty);
    expect(editDockFileTabs(tabs, 'temp', { type: 'close', path: 'temp' })).toEqual({ next: tabs, retire: true });
    for (const current of ['a', 'b', 'c', 'temp', null]) {
      expect(editDockFileTabs(tabs, current, { type: 'move', path: 'b', to: 0 })).toEqual({
        next: { ...tabs, paths: ['b', 'a', 'c'] }, retire: false,
      });
      expect(editDockFileTabs(tabs, current, { type: 'keep', path: 'b' })).toEqual({
        next: { ...tabs, paths: ['b'], active: 'b', closed: ['a', 'c'] }, retire: current === 'a' || current === 'c',
      });
      expect(editDockFileTabs(tabs, current, { type: 'closeRight', path: 'b' })).toEqual({
        next: { ...tabs, paths: ['a', 'b'], active: 'b', closed: ['c'] }, retire: current === 'c',
      });
    }
    expect(editDockFileTabs(tabs, 'temp', { type: 'move', path: 'temp', to: 0 })).toBeNull();
    expect(editDockFileTabs(tabs, 'temp', { type: 'closeRight', path: 'temp' })).toBeNull();
    expect(editDockFileTabs(tabs, 'temp', { type: 'keep', path: 'temp' })).toBeNull();
    expect(editDockFileTabs(tabs, 'temp', { type: 'open', path: 'temp' })).toBeNull();
    expect(editDockFileTabs(tabs, 'temp', { type: 'step', delta: 1 })).toBeNull();
    expect(editDockFileTabs(tabs, 'temp', { type: 'reopen' })).toBeNull();
    expect(tabs.paths).toEqual(['a', 'b', 'c']);
    expect(tabs.closed).toEqual([]);
  });

  it('drops between variable width tabs without counting the source twice', () => {
    const tabs = [{ left: 15, width: 40 }, { left: 60, width: 120 }, { left: 185, width: 50 }];
    expect(fileTabDropIndex(tabs, 34, 2)).toBe(0);
    expect(fileTabDropIndex(tabs, 35, 2)).toBe(1);
    expect(fileTabDropIndex(tabs, 119, 0)).toBeNull();
    expect(fileTabDropIndex(tabs, 120, 0)).toBe(1);
    expect(fileTabDropIndex(tabs, 205, 1)).toBeNull();
    expect(fileTabDropIndex(tabs, 214, 1)).toBe(2);
    expect(fileTabDropIndex(tabs, Number.NaN, 0)).toBeNull();
    expect(fileTabDropIndex(tabs, 20, 3)).toBeNull();
  });

  it('closes only files on the right, keeps a surviving selection and reopens the closest first', () => {
    const tabs = ['left', 'src/lib.rs', 'test/lib.rs', 'last', 'past'].reduce(open, empty);
    const anchor = close(tabs, 'past');
    const action = { type: 'closeRight', path: 'src/lib.rs' } as const;
    const closed = changeFileTabs(anchor, action);
    expect(closed).toEqual({
      ...anchor, paths: ['left', 'src/lib.rs'], active: 'src/lib.rs', closed: ['test/lib.rs', 'last', 'past'],
    });
    expect(changeFileTabs(closed, { type: 'reopen' })).toEqual({
      ...anchor, paths: ['left', 'src/lib.rs', 'test/lib.rs'], active: 'test/lib.rs', closed: ['last', 'past'],
    });
    expect(changeFileTabs(open(anchor, 'left'), action)).toEqual({ ...closed, active: 'left' });
    expect(changeFileTabs(closed, action)).toBe(closed);
    expect(changeFileTabs(anchor, { ...action, path: '../src/lib.rs' })).toBe(anchor);
    const many = Array.from({ length: FILE_TAB_LIMIT }, (_, i) => String(i)).reduce(open, empty);
    const trimmed = changeFileTabs(many, { type: 'closeRight', path: '0' });
    expect(trimmed.paths).toEqual(['0']);
    expect(trimmed.closed).toEqual(many.paths.slice(1, 13));
    expect(many.paths.length).toBe(FILE_TAB_LIMIT);
  });

  it('bounds tabs and active-first recents without evicting the current file', () => {
    const full = Array.from({ length: FILE_TAB_LIMIT }, (_, i) => 'src/file-' + i).reduce(open, empty);
    const next = open(open(full, 'src/file-0'), 'README.md');
    expect(next.paths).toHaveLength(FILE_TAB_LIMIT);
    expect(next.paths).toContain('src/file-0');
    expect(next.closed).toEqual(['src/file-1']);
    const recent = recentFileMatches(next);
    expect(recent).toHaveLength(5);
    expect(recent.slice(0, 2)).toEqual([
      { path: 'README.md', dir: '', name: 'README.md' },
      { path: 'src/file-0', dir: 'src', name: 'file-0' },
    ]);
  });

  it('rejects corrupt, absolute and traversing stored paths, preserving valid metadata only', () => {
    const bad = ['../out', '/absolute', 'a/../b', './a', 'C:/foo', 'x:\\secret', 'a\\b', '.', '', '\0'];
    for (const path of bad) expect(open(empty, path)).toBe(empty);
    localStorage.setItem(FILE_TABS_KEY, '{');
    expect(loadFileTabs()).toEqual([]);
    localStorage.setItem(FILE_TABS_KEY, JSON.stringify([
      null, { workspace: '', root: 'x', paths: ['bad'] },
      { ...empty, paths: [...bad, 'ok', 'ok'], closed: ['ok', 'next'], active: '../out', bytes: 'sensitive' },
      { ...empty, paths: ['duplicate group'] },
    ]));
    const restored = loadFileTabs();
    expect(restored).toEqual([{ ...empty, active: 'ok', paths: ['ok'], closed: ['next'] }]);
    saveFileTabs(restored);
    expect(localStorage.getItem(FILE_TABS_KEY)).not.toContain('sensitive');
    vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => { throw new Error('full'); });
    expect(() => saveFileTabs(restored)).not.toThrow();
  });

  it('parses actual line suffixes and leaves Windows drive letters and literal names alone', () => {
    expect(fileQueryTarget(' src/foo.rs:24 ')).toEqual({ query: 'src/foo.rs', line: 24 });
    expect(fileQueryTarget('docs/read me.md#L3')).toEqual({ query: 'docs/read me.md', line: 3 });
    expect(fileQueryTarget('C:\\src\\app.ts:0')).toEqual({ query: 'C:\\src\\app.ts', line: 1 });
    for (const query of ['C:\\src\\app.ts', 'README.md#Label', '#L5', ':5', 'name:4x', 'a:4294967296']) {
      expect(fileQueryTarget(query)).toEqual({ query });
    }
  });

  it('reuses the active shortcut map and retires input from a superseded viewer', () => {
    const onAction = vi.fn();
    const onNew = vi.fn();
    const onCloseSessionTab = vi.fn();
    const overrides = { closeTab: ['Mod+Y'], closeSessionTab: ['Mod+Shift+Y'] };
    const keymap = keymaps.effectiveKeymap(overrides, true);
    const build = vi.spyOn(keymaps, 'effectiveKeymap');
    let current = true;
    const controls = {
      isMac: true, tabs: open(empty, 'a'), overrides, keymap, shortcutsCurrent: () => current,
      onAction, onNew, onCloseSessionTab,
    };
    const press = (key: string, init: KeyboardEventInit = {}) => handleFileTabKey(
      new KeyboardEvent('keydown', { key, metaKey: true, cancelable: true, ...init }), controls,
    );
    expect(press('w')).toBe(false);
    expect(press('y', { isComposing: true })).toBe(false);
    expect(press('y', { keyCode: 229 })).toBe(false);
    expect(press('Dead', { code: 'KeyY' })).toBe(false);
    expect(press('y')).toBe(true);
    expect(onAction).toHaveBeenCalledExactlyOnceWith({ type: 'close', path: 'a' });
    expect(press('Y', { shiftKey: true })).toBe(true);
    expect(onCloseSessionTab).toHaveBeenCalledOnce();
    current = false;
    expect(press('y')).toBe(false);
    expect(press('Y', { shiftKey: true })).toBe(false);
    expect(press('t')).toBe(false);
    expect(onAction).toHaveBeenCalledOnce();
    expect(onCloseSessionTab).toHaveBeenCalledOnce();
    expect(onNew).not.toHaveBeenCalled();
    expect(build).not.toHaveBeenCalled();
    current = true;
    controls.isMac = false;
    expect(press('y', { metaKey: false, ctrlKey: true })).toBe(true);
    expect(build).toHaveBeenCalledExactlyOnceWith(overrides, false);
  });

  it('respects Mac and Windows modifiers, rebinds, IME and repeated close', () => {
    const onAction = vi.fn();
    const onNew = vi.fn();
    const controls = { isMac: true, tabs: open(empty, 'a'), onAction, onNew, overrides: { closeTab: ['Mod+Y'] } };
    const press = (key: string, init: KeyboardEventInit = {}) => handleFileTabKey(
      new KeyboardEvent('keydown', { key, cancelable: true, ...init }), controls,
    );
    expect(press('w', { metaKey: true })).toBe(false);
    expect(press('y', { ctrlKey: true })).toBe(false);
    expect(press('y', { metaKey: true, isComposing: true })).toBe(false);
    expect(press('y', { metaKey: true, repeat: true })).toBe(true);
    expect(onAction).not.toHaveBeenCalled();
    expect(press('y', { metaKey: true })).toBe(true);
    expect(onAction).toHaveBeenCalledWith({ type: 'close', path: 'a' });
    expect(press('}', { metaKey: true, shiftKey: true, code: 'BracketRight' })).toBe(true);
    expect(onAction).toHaveBeenCalledWith({ type: 'step', delta: 1 });
    controls.isMac = false;
    expect(press('t', { ctrlKey: true })).toBe(true);
    expect(onNew).toHaveBeenCalledOnce();
  });
});

describe.each([true, false])('file shortcuts (macOS %s)', isMac => {
  const typed = { metaKey: isMac, ctrlKey: !isMac };
  function pane(overrides: keymaps.KeymapOverrides) {
    const onAction = vi.fn();
    const onNew = vi.fn();
    const keymap = keymaps.effectiveKeymap(overrides, isMac);
    const tabs = open(open(empty, 'a'), 'b');
    const press = (key: string, init: KeyboardEventInit = {}) => {
      const event = new KeyboardEvent('keydown', { key, cancelable: true, ...typed, ...init });
      const handled = handleFileTabKey(event, { tabs, overrides, isMac, keymap, onAction, onNew });
      expect(event.defaultPrevented).toBe(handled);
      return handled;
    };
    return { press, onNew, onAction, keymap };
  }
  const left = { code: 'BracketLeft', shiftKey: true };
  const right = { code: 'BracketRight', shiftKey: true };

  it('requires current modal focus for window and document keys and never adopts a foreign target', () => {
    const panel = document.createElement('section');
    panel.setAttribute('aria-modal', 'true');
    const tab = document.createElement('button');
    const other = document.createElement('button');
    const input = document.createElement('input');
    panel.append(tab, input);
    document.body.append(panel, other);
    const onAction = vi.fn();
    const controls = { isMac, tabs: open(open(empty, 'a'), 'b'), overrides: {}, onNew: vi.fn(), onAction };
    const press = (target: EventTarget) => {
      const event = new KeyboardEvent('keydown', { key: '[', ...typed, ...left, cancelable: true });
      target.dispatchEvent(event);
      return handleFileTabKey(event, controls, panel);
    };
    try {
      tab.focus();
      expect(press(window)).toBe(true);
      expect(press(document)).toBe(true);
      expect(press(other)).toBe(false);
      expect(press(input)).toBe(false);
      other.focus();
      expect(press(window)).toBe(false);
      expect(press(tab)).toBe(false);
      input.focus();
      expect(press(document)).toBe(false);
      tab.focus();
      panel.setAttribute('inert', '');
      expect(press(window)).toBe(false);
      expect(onAction.mock.calls).toEqual([[{ type: 'step', delta: -1 }], [{ type: 'step', delta: -1 }]]);
    } finally {
      panel.remove();
      other.remove();
    }
  });

  it('consumes absent positions and held keys without switching away from the file viewer', () => {
    const { press, onAction, onNew } = pane({});
    for (const key of ['2', '3', '8', '9']) expect(press(key)).toBe(true);
    expect(press('1', { repeat: true })).toBe(true);
    expect(onAction).not.toHaveBeenCalled();
    expect(press('1')).toBe(true);
    expect(onAction).toHaveBeenCalledExactlyOnceWith({ type: 'open', path: 'a' });
    expect(onNew).not.toHaveBeenCalled();
  });

  it('moves both ways inside the file viewer and keeps the new-file alias local', () => {
    const { press, onAction, onNew } = pane({});
    expect(press('{', left)).toBe(true);
    expect(press('}', right)).toBe(true);
    expect(press('[', { ...left, repeat: true })).toBe(true);
    expect(press('{', { ...left, isComposing: true })).toBe(false);
    expect(press('Dead', left)).toBe(false);
    expect(press(']', { ...right, ctrlKey: isMac, metaKey: !isMac })).toBe(false);
    expect(press('t')).toBe(true);
    expect(press('n')).toBe(false);
    expect(onAction.mock.calls).toEqual([[{ type: 'step', delta: -1 }], [{ type: 'step', delta: 1 }]]);
    expect(onNew).toHaveBeenCalledOnce();
  });

  it('keeps bracket aliases off after an explicit unbind or a Mac rebind', () => {
    const off = pane({ prevTab: [], nextTab: [] });
    expect(off.press('{', left)).toBe(false);
    expect(off.press('}', right)).toBe(false);
    expect(off.onAction).not.toHaveBeenCalled();
    const rebound = pane({ prevTab: ['F7'], nextTab: ['F8'] });
    expect(rebound.press('{', left)).toBe(!isMac);
    expect(rebound.press('}', right)).toBe(!isMac);
    expect(rebound.press('F7', { metaKey: false, ctrlKey: false })).toBe(true);
    expect(rebound.press('F8', { metaKey: false, ctrlKey: false })).toBe(true);
    expect(rebound.onAction).toHaveBeenCalledTimes(isMac ? 2 : 4);
  });

  it('never lets a pane alias shadow a different shortcut or a sequence stroke', () => {
    const { keymap, press, onNew, onAction } = pane({
      toggleReview: ['Mod+Shift+['], toggleFiles: ['Mod+Shift+]'],
      newSession: ['Mod+N'], toggleSidebar: ['Mod+T'],
    });
    expect(keymap.byChord['Mod+Shift+[']).toBe('toggleReview');
    expect(keymap.byChord['Mod+Shift+]']).toBe('toggleFiles');
    expect(keymap.byChord['Mod+T']).toBe('toggleSidebar');
    expect(press('{', left)).toBe(false);
    expect(press('}', right)).toBe(false);
    expect(press('t')).toBe(false);
    expect(onAction).not.toHaveBeenCalled();
    expect(onNew).not.toHaveBeenCalled();
    for (const chord of ['Mod+T F2', 'F2 Mod+T']) {
      const group = pane({ newSession: [], searchCommands: [chord] });
      expect(group.keymap.byChord[chord]).toBe('searchCommands');
      expect(group.press('t')).toBe(false);
      expect(group.onNew).not.toHaveBeenCalled();
    }
  });

  it('honors explicit navigation before opposite bracket or new-tab aliases', () => {
    const { press, onNew, onAction, keymap } = pane({
      prevTab: ['Mod+Shift+]'], nextTab: ['Mod+Shift+[', 'Mod+T'], newSession: [],
    });
    expect(keymap.bindings.nextTab).toEqual(['Mod+Shift+[', 'Mod+T']);
    expect(press('{', left)).toBe(true);
    expect(press('}', right)).toBe(true);
    expect(press('t')).toBe(true);
    expect(onNew).not.toHaveBeenCalled();
    expect(onAction.mock.calls).toEqual([
      [{ type: 'step', delta: 1 }], [{ type: 'step', delta: -1 }], [{ type: 'step', delta: 1 }],
    ]);
  });
});
