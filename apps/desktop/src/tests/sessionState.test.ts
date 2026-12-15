// Local session UI overlay (T20): pinned + archived ids persisted in
// localStorage, pinned-first ordering and archived visibility rules. Pure
// helpers with an injected storage surface — no DOM/Tauri required.
import { describe, expect, it } from 'vitest';
import {
  MAX_SESSION_STATE_IDS,
  SESSION_STATE_STORAGE_KEY,
  emptySessionUiState,
  excludeArchived,
  filterVisibleSessions,
  isSessionArchived,
  isSessionPinned,
  loadSessionState,
  orderPinnedFirst,
  parseSessionState,
  saveSessionState,
  toggleArchived,
  togglePinned,
  type SessionStateStorage,
  type SessionUiState,
} from '../lib/sessionState';

function memoryStorage(seed: Record<string, string> = {}): SessionStateStorage & {
  data: Record<string, string>;
} {
  const data = { ...seed };
  return {
    data,
    getItem: (key) => (key in data ? (data[key] as string) : null),
    setItem: (key, value) => {
      data[key] = value;
    },
  };
}

describe('parseSessionState / storage', () => {
  it('keeps unique non-empty ids in order and ignores unknown keys', () => {
    expect(
      parseSessionState({
        pinned: [' a ', 'b', 'a', '', 7, null, '  '],
        archived: ['c', 'c'],
        other: ['ignored'],
      }),
    ).toEqual({ pinned: ['a', 'b'], archived: ['c'] });
  });

  it('falls back to the empty state for non-object/corrupt shapes', () => {
    const empty = { pinned: [], archived: [] };
    expect(parseSessionState(null)).toEqual(empty);
    expect(parseSessionState([])).toEqual(empty);
    expect(parseSessionState('pinned')).toEqual(empty);
    expect(parseSessionState({ pinned: 'a', archived: 42 })).toEqual(empty);
    expect(emptySessionUiState()).not.toBe(emptySessionUiState());
  });

  it('caps each id list so a hostile value cannot grow unbounded', () => {
    const many = Array.from({ length: MAX_SESSION_STATE_IDS + 25 }, (_, index) => `id-${index}`);
    const parsed = parseSessionState({ pinned: many, archived: many });
    expect(parsed.pinned).toHaveLength(MAX_SESSION_STATE_IDS);
    expect(parsed.archived).toHaveLength(MAX_SESSION_STATE_IDS);
    expect(parsed.pinned[0]).toBe('id-0');
    expect(parsed.pinned[parsed.pinned.length - 1]).toBe(`id-${MAX_SESSION_STATE_IDS - 1}`);
  });

  it('round-trips through the injected storage under the documented key', () => {
    const storage = memoryStorage();
    const state: SessionUiState = { pinned: ['p1'], archived: ['a1', 'a2'] };
    expect(saveSessionState(state, storage)).toBe(true);
    expect(JSON.parse(storage.data[SESSION_STATE_STORAGE_KEY] as string)).toEqual(state);
    expect(loadSessionState(storage)).toEqual(state);
    expect(SESSION_STATE_STORAGE_KEY).toBe('truongcode.sessions.v1');
  });

  it('treats missing/corrupt stored JSON and throwing storage as empty', () => {
    expect(loadSessionState(memoryStorage())).toEqual(emptySessionUiState());
    expect(loadSessionState(memoryStorage({ [SESSION_STATE_STORAGE_KEY]: '{oops' }))).toEqual(
      emptySessionUiState(),
    );
    expect(loadSessionState(memoryStorage({ [SESSION_STATE_STORAGE_KEY]: '   ' }))).toEqual(
      emptySessionUiState(),
    );
    expect(loadSessionState(memoryStorage({ [SESSION_STATE_STORAGE_KEY]: '{"pinned":"x"}' }))).toEqual(
      emptySessionUiState(),
    );
    expect(loadSessionState(null)).toEqual(emptySessionUiState());
    expect(saveSessionState(emptySessionUiState(), null)).toBe(false);
    const failing: SessionStateStorage = {
      getItem: () => {
        throw new Error('denied');
      },
      setItem: () => {
        throw new Error('quota');
      },
    };
    expect(loadSessionState(failing)).toEqual(emptySessionUiState());
    expect(saveSessionState(emptySessionUiState(), failing)).toBe(false);
  });
});

describe('togglePinned / toggleArchived / predicates', () => {
  it('adds then removes an id without mutating the previous state', () => {
    const base: SessionUiState = { pinned: ['a'], archived: [] };
    const pinned = togglePinned(base, 'b');
    expect(pinned).toEqual({ pinned: ['a', 'b'], archived: [] });
    expect(base).toEqual({ pinned: ['a'], archived: [] });
    expect(isSessionPinned(pinned, 'b')).toBe(true);
    const unpinned = togglePinned(pinned, 'a');
    expect(unpinned.pinned).toEqual(['b']);
    expect(isSessionPinned(unpinned, 'a')).toBe(false);
  });

  it('does the same for archiving and ignores empty ids', () => {
    const base = emptySessionUiState();
    const archived = toggleArchived(base, 'a1');
    expect(archived.archived).toEqual(['a1']);
    expect(isSessionArchived(archived, 'a1')).toBe(true);
    expect(toggleArchived(archived, '   ').archived).toEqual(['a1']);
    expect(togglePinned(base, '').pinned).toEqual([]);
    expect(toggleArchived(archived, 'a1').archived).toEqual([]);
  });

  it('caps the id list when toggling more ids than the limit', () => {
    let state = emptySessionUiState();
    for (let index = 0; index < MAX_SESSION_STATE_IDS + 5; index += 1) {
      state = togglePinned(state, `id-${index}`);
    }
    expect(state.pinned).toHaveLength(MAX_SESSION_STATE_IDS);
    expect(state.pinned[0]).toBe('id-5');
    expect(state.pinned[state.pinned.length - 1]).toBe(`id-${MAX_SESSION_STATE_IDS + 4}`);
  });

  it('keeps pin and archive lists independent', () => {
    let state = togglePinned(emptySessionUiState(), 's1');
    state = toggleArchived(state, 's1');
    expect(isSessionPinned(state, 's1')).toBe(true);
    expect(isSessionArchived(state, 's1')).toBe(true);
    expect(togglePinned(state, 's1')).toEqual({ pinned: [], archived: ['s1'] });
  });
});

describe('orderPinnedFirst', () => {
  it('stable-sorts pinned ids first without mutating the input', () => {
    const sessions = [{ id: 'a' }, { id: 'b' }, { id: 'c' }, { id: 'd' }];
    const ordered = orderPinnedFirst(sessions, ['c', 'a', 'unknown']);
    expect(ordered.map((session) => session.id)).toEqual(['a', 'c', 'b', 'd']);
    expect(sessions.map((session) => session.id)).toEqual(['a', 'b', 'c', 'd']);
    expect(orderPinnedFirst(sessions, [])).toEqual(sessions);
    expect(orderPinnedFirst(sessions, [])).not.toBe(sessions);
  });
});

describe('excludeArchived', () => {
  it('drops archived ids and leaves other sessions in order', () => {
    const sessions = [{ id: 'a' }, { id: 'b' }, { id: 'c' }];
    expect(excludeArchived(sessions, ['b']).map((session) => session.id)).toEqual(['a', 'c']);
    expect(excludeArchived(sessions, ['zzz']).map((session) => session.id)).toEqual(['a', 'b', 'c']);
    expect(excludeArchived(sessions, [])).not.toBe(sessions);
  });
});

describe('filterVisibleSessions (sidebar)', () => {
  const sessions = [
    { id: 'parent-a', parent_id: null },
    { id: 'child-a1', parent_id: 'parent-a' },
    { id: 'parent-b', parent_id: null },
    { id: 'parent-c', parent_id: null },
  ];

  it('hides archived threads and children of archived parents', () => {
    const state: SessionUiState = { pinned: [], archived: ['parent-a'] };
    expect(filterVisibleSessions(sessions, state).map((session) => session.id)).toEqual([
      'parent-b',
      'parent-c',
    ]);
    expect(filterVisibleSessions(sessions, { pinned: [], archived: ['child-a1'] }).map((s) => s.id)).toEqual([
      'parent-a',
      'parent-b',
      'parent-c',
    ]);
    expect(filterVisibleSessions(sessions, emptySessionUiState())).toEqual(sessions);
  });

  it('keeps the active archived session visible until the user leaves it', () => {
    const state: SessionUiState = { pinned: [], archived: ['parent-b'] };
    expect(
      filterVisibleSessions(sessions, state, 'parent-b').map((session) => session.id),
    ).toEqual(['parent-a', 'child-a1', 'parent-b', 'parent-c']);
    // An archived child of an active archived parent also stays reachable.
    const childArchived: SessionUiState = { pinned: [], archived: ['parent-a', 'child-a1'] };
    expect(
      filterVisibleSessions(sessions, childArchived, 'child-a1').map((session) => session.id),
    ).toEqual(['child-a1', 'parent-b', 'parent-c']);
    // With no keepId a child of an archived parent is hidden even if active is unknown.
    expect(
      filterVisibleSessions(sessions, childArchived, null).map((session) => session.id),
    ).toEqual(['parent-b', 'parent-c']);
  });
});
