// Local session UI overlay (T20 + T31): pinned, archived, unread, muted and
// hidden ids persisted in localStorage, pinned-first ordering, visibility rules
// (encoded in one overlay state), unread clearing, mute/silence resolution and
// undoable-delete visibility. Pure helpers with an injected storage surface —
// no DOM/Tauri required.
import { describe, expect, it } from 'vitest';
import {
  MAX_SESSION_STATE_IDS,
  SESSION_STATE_STORAGE_KEY,
  emptySessionUiState,
  excludeArchived,
  excludeHidden,
  excludeSessionOverlay,
  filterVisibleSessions,
  forgetSessions,
  isSessionArchived,
  isSessionHidden,
  isSessionMuted,
  isSessionPinned,
  isSessionSilenced,
  isSessionUnread,
  quietSessionOutcome,
  loadSessionState,
  markSessionRead,
  markSessionUnread,
  orderPinnedFirst,
  parseSessionState,
  refreshSessionPreferences,
  saveCompletionMark,
  saveSessionPreference,
  saveSessionState,
  shouldMarkUnreadOnTurnFinish,
  showsUnreadIndicator,
  toggleArchived,
  toggleHidden,
  toggleMuted,
  togglePinned,
  toggleUnread,
  type SessionStateStorage,
  type SessionUiState,
} from '../lib/sessionState';

it('separates explicit worker alerts from background outcomes across partial and conflicting owner lists', () => {
  const chat = { id: 'child', parent_id: null };
  const board = { activeSession: chat, sessions: [chat] };
  const cached = {
    activeSession: { ...chat, parent_id: 'parent' },
    sessions: [chat, { id: 'parent', parent_id: 'child' }, { id: 'parent', parent_id: 'root' }],
  };
  const local = { archived: [] };
  expect(quietSessionOutcome(chat.id, false, local, null, board)).toBe(false);
  expect(quietSessionOutcome(chat.id, false, local, null, board, cached)).toBe(true);
  expect(quietSessionOutcome(chat.id, true, local, null, board, cached)).toBe(false);
  expect(quietSessionOutcome(chat.id, true, local, { archived: ['other'] }, board, cached)).toBe(false);
  expect(quietSessionOutcome(chat.id, true, local, { archived: ['root'] }, board, cached)).toBe(true);
});

/** Build a full overlay state from a partial (T20-style literal + T31 defaults). */
function ui(patch: Partial<SessionUiState> = {}): SessionUiState {
  return { ...emptySessionUiState(), ...patch };
}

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
        unread: ['u1', 'u1', ' u2 '],
        muted: ['m1', 42],
        hidden: ['h1', 'h1', ''],
        other: ['ignored'],
      }),
    ).toEqual({
      pinned: ['a', 'b'],
      archived: ['c'],
      unread: ['u1', 'u2'],
      muted: ['m1'],
      hidden: ['h1'],
    });
  });

  it('backward-compatibly parses a T20 payload (pinned/archived only)', () => {
    const legacy = parseSessionState({ pinned: ['p1'], archived: ['a1'] });
    expect(legacy).toEqual({
      pinned: ['p1'],
      archived: ['a1'],
      unread: [],
      muted: [],
      hidden: [],
    });
    // Stored T20 JSON under the same v1 key still loads.
    const storage = memoryStorage({
      [SESSION_STATE_STORAGE_KEY]: JSON.stringify({ pinned: ['p1'], archived: ['a1'] }),
    });
    expect(loadSessionState(storage)).toEqual(legacy);
  });

  it('falls back per field to the empty state for non-object/corrupt shapes', () => {
    const empty = emptySessionUiState();
    expect(parseSessionState(null)).toEqual(empty);
    expect(parseSessionState([])).toEqual(empty);
    expect(parseSessionState('pinned')).toEqual(empty);
    expect(parseSessionState({ pinned: 'a', archived: 42 })).toEqual(empty);
    expect(parseSessionState({ pinned: 'a', unread: 'u', muted: {}, hidden: null })).toEqual(empty);
    // One bad list never discards the valid lists beside it.
    expect(parseSessionState({ unread: ['u1'], muted: 'm1', hidden: ['h1'] })).toEqual(
      ui({ unread: ['u1'], hidden: ['h1'] }),
    );
    expect(emptySessionUiState()).not.toBe(emptySessionUiState());
  });

  it('caps every id list so a hostile value cannot grow unbounded', () => {
    const many = Array.from({ length: MAX_SESSION_STATE_IDS + 25 }, (_, index) => `id-${index}`);
    const parsed = parseSessionState({
      pinned: many,
      archived: many,
      unread: many,
      muted: many,
      hidden: many,
    });
    for (const list of [parsed.pinned, parsed.archived, parsed.unread, parsed.muted, parsed.hidden]) {
      expect(list).toHaveLength(MAX_SESSION_STATE_IDS);
      expect(list[0]).toBe('id-0');
      expect(list[list.length - 1]).toBe(`id-${MAX_SESSION_STATE_IDS - 1}`);
    }
  });

  it('round-trips through the injected storage under the documented key', () => {
    const storage = memoryStorage();
    const state: SessionUiState = {
      pinned: ['p1'],
      archived: ['a1', 'a2'],
      unread: ['u1'],
      muted: ['m1'],
      hidden: ['h1'],
    };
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

describe('togglePinned / toggleArchived / toggleUnread / toggleMuted / toggleHidden', () => {
  it('adds then removes an id without mutating the previous state', () => {
    const base = ui({ pinned: ['a'] });
    const pinned = togglePinned(base, 'b');
    expect(pinned).toEqual(ui({ pinned: ['a', 'b'] }));
    expect(base).toEqual(ui({ pinned: ['a'] }));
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
    expect(toggleUnread(base, '  ').unread).toEqual([]);
    expect(toggleMuted(base, '').muted).toEqual([]);
    expect(toggleHidden(base, '').hidden).toEqual([]);
  });

  it('toggles unread, mute and hide independently of each other and pin/archive', () => {
    let state = emptySessionUiState();
    state = toggleUnread(state, 's1');
    expect(isSessionUnread(state, 's1')).toBe(true);
    expect(isSessionMuted(state, 's1')).toBe(false);
    expect(isSessionHidden(state, 's1')).toBe(false);
    state = toggleMuted(state, 's1');
    state = toggleHidden(state, 's1');
    state = togglePinned(state, 's1');
    state = toggleArchived(state, 's1');
    expect(state).toEqual(ui({ pinned: ['s1'], archived: ['s1'], unread: ['s1'], muted: ['s1'], hidden: ['s1'] }));
    // Removing one leaves the others untouched.
    expect(toggleUnread(state, 's1')).toEqual(
      ui({ pinned: ['s1'], archived: ['s1'], muted: ['s1'], hidden: ['s1'] }),
    );
    expect(toggleMuted(state, 's1').muted).toEqual([]);
    expect(toggleHidden(state, 's1').hidden).toEqual([]);
    expect(isSessionMuted(toggleMuted(state, 's1'), 's1')).toBe(false);
    expect(isSessionHidden(toggleHidden(state, 's1'), 's1')).toBe(false);
  });

  it('caps the id list when toggling more ids than the limit', () => {
    let state = emptySessionUiState();
    for (let index = 0; index < MAX_SESSION_STATE_IDS + 5; index += 1) {
      state = togglePinned(state, `id-${index}`);
    }
    expect(state.pinned).toHaveLength(MAX_SESSION_STATE_IDS);
    expect(state.pinned[0]).toBe('id-5');
    expect(state.pinned[state.pinned.length - 1]).toBe(`id-${MAX_SESSION_STATE_IDS + 4}`);
    let unread = emptySessionUiState();
    for (let index = 0; index < MAX_SESSION_STATE_IDS + 5; index += 1) {
      unread = toggleUnread(unread, `u-${index}`);
    }
    expect(unread.unread).toHaveLength(MAX_SESSION_STATE_IDS);
    expect(unread.unread[0]).toBe('u-5');
  });

  it('keeps pin and archive lists independent', () => {
    let state = togglePinned(emptySessionUiState(), 's1');
    state = toggleArchived(state, 's1');
    expect(isSessionPinned(state, 's1')).toBe(true);
    expect(isSessionArchived(state, 's1')).toBe(true);
    expect(togglePinned(state, 's1')).toEqual(ui({ archived: ['s1'] }));
  });
});

describe('markSessionRead / markSessionUnread', () => {
  it('adds a manual unread mark once and keeps the same state when already marked', () => {
    const base = emptySessionUiState();
    const marked = markSessionUnread(base, ' a ');
    expect(marked.unread).toEqual(['a']);
    expect(base.unread).toEqual([]);
    expect(markSessionUnread(marked, 'a')).toBe(marked);
    expect(markSessionUnread(base, '')).toBe(base);
    expect(markSessionUnread(base, '   ')).toBe(base);
  });

  it('clears the unread mark once and returns the same state when not marked', () => {
    const marked = ui({ unread: ['a', 'b'] });
    const read = markSessionRead(marked, 'a');
    expect(read.unread).toEqual(['b']);
    expect(marked.unread).toEqual(['a', 'b']);
    expect(markSessionRead(read, 'a')).toBe(read);
    expect(markSessionRead(read, '')).toBe(read);
    expect(markSessionRead(emptySessionUiState(), 'a').unread).toEqual([]);
  });

  it('caps manual marks at MAX_SESSION_STATE_IDS, dropping the oldest', () => {
    let state = emptySessionUiState();
    for (let index = 0; index < MAX_SESSION_STATE_IDS + 2; index += 1) {
      state = markSessionUnread(state, `u-${index}`);
    }
    expect(state.unread).toHaveLength(MAX_SESSION_STATE_IDS);
    expect(state.unread[0]).toBe('u-2');
    expect(state.unread[state.unread.length - 1]).toBe(`u-${MAX_SESSION_STATE_IDS + 1}`);
  });
});

describe('showsUnreadIndicator / isSessionSilenced', () => {
  it('hides the unread dot while muted but keeps the mark', () => {
    const marked = ui({ unread: ['s1'] });
    expect(showsUnreadIndicator(marked, 's1')).toBe(true);
    const muted = toggleMuted(marked, 's1');
    expect(isSessionUnread(muted, 's1')).toBe(true);
    expect(showsUnreadIndicator(muted, 's1')).toBe(false);
    // Unmuting reveals the still-present mark (OpenCode's recent-status map).
    expect(showsUnreadIndicator(toggleMuted(muted, 's1'), 's1')).toBe(true);
    expect(showsUnreadIndicator(emptySessionUiState(), 's1')).toBe(false);
  });

  it('silences a muted session directly or through any ancestor', () => {
    const sessions = [
      { id: 'root', parent_id: null },
      { id: 'child', parent_id: 'root' },
      { id: 'grandchild', parent_id: 'child' },
      { id: 'other', parent_id: null },
    ];
    const mutedRoot = ui({ muted: ['root'] });
    expect(isSessionSilenced(mutedRoot, 'root', sessions)).toBe(true);
    expect(isSessionSilenced(mutedRoot, 'child', sessions)).toBe(true);
    expect(isSessionSilenced(mutedRoot, 'grandchild', sessions)).toBe(true);
    expect(isSessionSilenced(mutedRoot, 'other', sessions)).toBe(false);
    expect(isSessionSilenced(ui({ muted: ['child'] }), 'grandchild', sessions)).toBe(true);
    expect(isSessionSilenced(ui({ muted: ['grandchild'] }), 'root', sessions)).toBe(false);
    expect(isSessionSilenced(mutedRoot, null, sessions)).toBe(false);
    expect(isSessionSilenced(mutedRoot, '', sessions)).toBe(false);
    // Unknown ids never loop forever or match unrelated mutes.
    expect(isSessionSilenced(ui({ muted: ['missing'] }), 'missing', sessions)).toBe(true);
    expect(isSessionSilenced(ui({ muted: ['other'] }), 'unknown', sessions)).toBe(false);
    // Cycles in hostile data terminate.
    const cyclic = [
      { id: 'a', parent_id: 'b' },
      { id: 'b', parent_id: 'a' },
    ];
    expect(isSessionSilenced(ui({ muted: ['zzz'] }), 'a', cyclic)).toBe(false);
  });

  it('uses board parents first, then the displayed chat and the first matching recent row', () => {
    const mute = ui({ muted: ['muted'] });
    const active = { id: 'child', parent_id: 'muted' };
    const recent = [
      { id: 'child', parent_id: 'other' },
      { id: 'parent', parent_id: 'muted' },
      { id: 'parent', parent_id: 'other' },
    ];
    const rows = [{ id: 'child', parent_id: null as string | null }];
    expect(isSessionSilenced(mute, 'child', rows, active, recent)).toBe(false);
    expect(isSessionSilenced(mute, 'child', [], active, recent)).toBe(true);
    expect(isSessionSilenced(mute, 'child', [], null, recent)).toBe(false);
    rows[0]!.parent_id = 'parent';
    expect(isSessionSilenced(mute, 'child', rows, null, recent)).toBe(true);
    // Reparenting, cycles across sources and updated mutes take effect on
    // the next event, even if the inventory objects themselves are reused.
    recent[1]!.parent_id = 'child';
    expect(isSessionSilenced(mute, 'child', rows, null, recent)).toBe(false);
    mute.muted.push('parent');
    expect(isSessionSilenced(mute, 'child', rows, null, recent)).toBe(true);
    expect(isSessionSilenced(mute, 'child', [...rows, { id: 'child' }], active, recent)).toBe(false);
  });

  it('skips ancestry when possible and processes overlapping inventories in a single pass', () => {
    let reads = 0;
    const make = (offset: number, length: number) => Array.from({ length }, (_, i) => ({
      get id() { reads++; return String(offset + i); },
      parent_id: String(offset + i + 1),
    }));
    const rows = make(0, 1600);
    const recent = make(1500, 200);
    expect(isSessionSilenced(ui({ muted: [] }), '0', rows, null, recent)).toBe(false);
    expect(isSessionSilenced(ui({ muted: ['0'] }), '0', rows, null, recent)).toBe(true);
    expect(reads).toBe(0);
    expect(isSessionSilenced(ui({ muted: ['1700'] }), '0', rows, null, recent)).toBe(true);
    expect(reads).toBeLessThanOrEqual((rows.length + recent.length) * 2);
  });
});

describe('per-session preferences shared by desktop windows', () => {
  const key = SESSION_STATE_STORAGE_KEY;
  const fields = ['muted', 'hidden', 'unread'] as const;

  it.each(fields)('writes only one %s mark against the latest list and never resurrects a stale entry', field => {
    const adjacent = { pinned: ['a'], pinFolders: [{ future: 3 }], archived: ['elsewhere'], extra: { held: 1 } };
    const latest = { ...adjacent, [field]: ['from-peer'] };
    const storage = memoryStorage({ [key]: JSON.stringify(latest) });
    const stale = ui({ [field]: ['removed'] });
    const mark = saveSessionPreference(stale, field, 'current', storage);
    expect(mark).toEqual(ui({ [field]: ['from-peer', 'current'] }));
    expect(JSON.parse(storage.data[key]!)).toEqual({ ...latest, [field]: ['from-peer', 'current'] });
    expect(saveSessionPreference(stale, field, 'current', storage)).toBe('stale');
    const newer = { ...adjacent, [field]: ['current', 'new-peer'] };
    storage.data[key] = JSON.stringify(newer);
    expect(saveSessionPreference(ui({ [field]: ['from-peer', 'current'] }), field, 'current', storage))
      .toEqual(ui({ [field]: ['new-peer'] }));
    expect(JSON.parse(storage.data[key]!)).toEqual({ ...adjacent, [field]: ['new-peer'] });
  });

  it.each(fields)('refuses to evict a %s entry at capacity while allowing an explicit removal', field => {
    const entries = Array.from({ length: MAX_SESSION_STATE_IDS }, (_, i) => 'chat-' + i);
    const raw = JSON.stringify({ [field]: entries });
    const storage = memoryStorage({ [key]: raw });
    expect(saveSessionPreference(ui(), field, 'new', storage)).toBe('full');
    expect(storage.data[key]).toBe(raw);
    expect(saveSessionPreference(ui({ [field]: entries }), field, entries[0]!, storage))
      .toEqual(ui({ [field]: entries.slice(1) }));
  });

  it('keeps local archive and pin authority, reusing references for unchanged fields', () => {
    const before = ui({ pinned: ['pin'], archived: ['archive'], unread: ['unread'], hidden: ['previous'] });
    const storage = memoryStorage({ [key]: JSON.stringify({
      pinned: ['other'], archived: ['untrusted'], unread: ['unread'], muted: ['peer'], hidden: ['hidden'],
    }) });
    const fresh = refreshSessionPreferences(before, storage);
    expect(fresh).toEqual({ ...before, muted: ['peer'], hidden: ['hidden'] });
    expect(fresh.unread).toBe(before.unread);
    expect(refreshSessionPreferences(fresh, storage)).toBe(fresh);
    delete storage.data[key];
    expect(refreshSessionPreferences(fresh, storage)).toEqual(ui({ pinned: ['pin'], archived: ['archive'] }));
  });

  it('adopts only verified changes and keeps an unsaved completion until that field changes', () => {
    const before = ui({ unread: ['local'] });
    const newValue = JSON.stringify({ hidden: ['peer'] });
    const storage = memoryStorage({ [key]: newValue });
    const next = refreshSessionPreferences(before, storage, { oldValue: null, newValue });
    expect(next.hidden).toEqual(['peer']);
    expect(next.unread).toBe(before.unread);
    expect(refreshSessionPreferences(before, storage, { oldValue: null, newValue: null })).toBe(before);
    expect(refreshSessionPreferences(next, storage, { oldValue: newValue, newValue: '{}' })).toBe(next);
    const cleared = refreshSessionPreferences(next, memoryStorage(), { oldValue: newValue, newValue: null });
    expect(cleared).toEqual(before);
  });

  it('declines malformed data, concurrent replacement, hidden or archived targets and failed writes', () => {
    const before = ui({ muted: ['keep'] });
    for (const raw of ['{', 'null', '{"hidden":null}', '{"muted":["a","a"]}', '{"unread":[" a"]}',
      JSON.stringify({ hidden: Array.from({ length: MAX_SESSION_STATE_IDS + 1 }, (_, i) => String(i)) })]) {
      const storage = memoryStorage({ [key]: raw });
      expect(saveSessionPreference(before, 'muted', 'chat', storage)).toBe('failed');
      expect(refreshSessionPreferences(before, storage)).toBe(before);
      expect(storage.data[key]).toBe(raw);
    }
    for (const raw of ['{"hidden":["chat"]}', '{"archived":["chat"]}']) {
      const storage = memoryStorage({ [key]: raw });
      expect(saveSessionPreference(before, 'unread', 'chat', storage)).toBe('stale');
      expect(storage.data[key]).toBe(raw);
    }
    let writes = 0;
    let reads = 0;
    expect(saveSessionPreference(before, 'unread', 'chat', {
      getItem: () => reads++ === 0 ? '{}' : '{"unread":["newer"]}', setItem: () => { writes++; },
    })).toBe('stale');
    expect(writes).toBe(0);
    expect(saveSessionPreference(before, 'unread', 'chat', null)).toBe('failed');
    expect(saveSessionPreference(before, 'muted', 'chat', {
      getItem: () => '{}', setItem: () => { throw new Error('quota'); },
    })).toBe('failed');
  });
});

describe('automatic completion marks', () => {
  const key = SESSION_STATE_STORAGE_KEY;

  it('adds to current storage, preserving unrelated marks, mute, pin and unknown fields', () => {
    const other = { muted: ['current'], pinned: ['a'], future: true, unread: ['other'] };
    const storage = memoryStorage({ [key]: JSON.stringify(other) });
    const marked = saveCompletionMark(ui(), 'current', 'finish', storage)!;
    expect(marked.unread).toEqual(['other', 'current']);
    expect(JSON.parse(storage.data[key]!)).toEqual({ ...other, unread: marked.unread });
    expect(saveCompletionMark(marked, 'current', 'view', storage)?.unread).toEqual(['other']);
    expect(JSON.parse(storage.data[key]!)).toEqual(other);
  });

  it('cannot claim a prior manual mark or erase an intervening concurrent edit', () => {
    const before = ui({ unread: ['manually'] });
    const storage = memoryStorage({ [key]: JSON.stringify(before) });
    expect(saveCompletionMark(before, 'manually', 'finish', storage)).toBeNull();
    expect(saveCompletionMark(ui(), 'manually', 'finish', storage)).toBeNull();
    const marked = saveCompletionMark(before, 'target', 'finish', storage)!;
    const changed = JSON.stringify({ unread: ['manually', 'target', 'other'] });
    storage.data[key] = changed;
    expect(saveCompletionMark(marked, 'target', 'view', storage)).toBeNull();
    expect(storage.data[key]).toBe(changed);
    expect(saveCompletionMark(ui(), 'target', 'view', storage)).toBeNull();
    expect(saveCompletionMark(ui({ unread: ['local'] }), 'new', 'finish', storage)).toBeNull();
    expect(storage.data[key]).toBe(changed);
  });

  it('declines malformed or unavailable state and rechecks before writing', () => {
    for (const raw of ['{', 'null', '{"unread":null}', '{"unread":["a","a"]}', '{"unread":[" a"]}']) {
      const storage = memoryStorage({ [key]: raw });
      expect(saveCompletionMark(ui(), 'target', 'finish', storage)).toBeNull();
      expect(storage.data[key]).toBe(raw);
    }
    expect(saveCompletionMark(ui(), 'target', 'finish', null)).toBeNull();
    let reads = 0, writes = 0;
    expect(saveCompletionMark(ui(), 'target', 'finish', {
      getItem: () => reads++ ? '{"unread":["other"]}' : null,
      setItem: () => { ++writes; },
    })).toBeNull();
    expect(writes).toBe(0);
    expect(saveCompletionMark(ui({ unread: ['target'] }), 'target', 'view', {
      getItem: () => '{"unread":["target"]}',
      setItem: () => { throw new Error('Quota'); },
    })).toBeNull();
  });
});

describe('shouldMarkUnreadOnTurnFinish', () => {
  it('keeps covered replies unread until the transcript is actually visible', () => {
    const route = { view: 'workbench', documentHidden: false, windowFocused: true, transcriptCovered: true };
    for (const reason of ['completed', 'error', 'max_steps']) {
      expect(shouldMarkUnreadOnTurnFinish({ ...route, reason })).toBe(true);
      expect(shouldMarkUnreadOnTurnFinish({ ...route, reason, transcriptCovered: false })).toBe(false);
    }
    expect(shouldMarkUnreadOnTurnFinish({ ...route, reason: 'cancelled' })).toBe(false);
  });

  it('treats a visible window behind another app as inactive, except on cancellation', () => {
    const route = { view: 'workbench', documentHidden: false, windowFocused: false };
    expect(shouldMarkUnreadOnTurnFinish({ ...route, reason: 'error' })).toBe(true);
    expect(shouldMarkUnreadOnTurnFinish({ ...route, reason: 'completed' })).toBe(true);
    expect(shouldMarkUnreadOnTurnFinish({ ...route, reason: 'cancelled' })).toBe(false);
    expect(shouldMarkUnreadOnTurnFinish({ ...route, windowFocused: true, reason: 'completed' })).toBe(false);
  });
  it('marks a non-cancelled turn unread only when the thread is not being viewed', () => {
    expect(shouldMarkUnreadOnTurnFinish({ reason: 'completed', view: 'home', documentHidden: false })).toBe(true);
    expect(shouldMarkUnreadOnTurnFinish({ reason: 'completed', view: 'search', documentHidden: false })).toBe(true);
    expect(shouldMarkUnreadOnTurnFinish({ reason: 'completed', view: 'settings', documentHidden: false })).toBe(true);
    expect(shouldMarkUnreadOnTurnFinish({ reason: 'completed', view: 'workbench', documentHidden: true })).toBe(true);
    expect(shouldMarkUnreadOnTurnFinish({ reason: 'error', view: 'home', documentHidden: false })).toBe(true);
    expect(shouldMarkUnreadOnTurnFinish({ reason: 'max_steps', view: 'home', documentHidden: false })).toBe(true);
    // Viewing the workbench with a visible window means the user saw it.
    expect(shouldMarkUnreadOnTurnFinish({ reason: 'completed', view: 'workbench', documentHidden: false })).toBe(false);
    expect(shouldMarkUnreadOnTurnFinish({ reason: 'error', view: 'workbench', documentHidden: false })).toBe(false);
    // A turn the user cancelled stays read.
    expect(shouldMarkUnreadOnTurnFinish({ reason: 'cancelled', view: 'home', documentHidden: true })).toBe(false);
    expect(shouldMarkUnreadOnTurnFinish({ reason: 'cancelled', view: 'workbench', documentHidden: false })).toBe(false);
  });
});

describe('forgetSessions', () => {
  it('removes deleted ids from every overlay list and keeps the rest', () => {
    const state = ui({
      pinned: ['a', 'b'],
      archived: ['b', 'c'],
      unread: ['a', 'c'],
      muted: ['b'],
      hidden: ['a', 'c'],
    });
    expect(forgetSessions(state, ['a', 'zzz'])).toEqual(
      ui({
        pinned: ['b'],
        archived: ['b', 'c'],
        unread: ['c'],
        muted: ['b'],
        hidden: ['c'],
      }),
    );
    // State is never mutated and no-match/empty inputs keep the same reference.
    expect(state.pinned).toEqual(['a', 'b']);
    expect(forgetSessions(state, ['nope'])).toBe(state);
    expect(forgetSessions(state, [])).toBe(state);
    expect(forgetSessions(state, ['  ', ''])).toBe(state);
    // A full cleanup empties every list.
    expect(forgetSessions(state, ['a', 'b', 'c'])).toEqual(emptySessionUiState());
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

describe('excludeArchived / excludeHidden / excludeSessionOverlay', () => {
  it('drops archived ids and leaves other sessions in order', () => {
    const sessions = [{ id: 'a' }, { id: 'b' }, { id: 'c' }];
    expect(excludeArchived(sessions, ['b']).map((session) => session.id)).toEqual(['a', 'c']);
    expect(excludeArchived(sessions, ['zzz']).map((session) => session.id)).toEqual(['a', 'b', 'c']);
    expect(excludeArchived(sessions, [])).not.toBe(sessions);
  });

  it('drops hidden ids and leaves other sessions in order', () => {
    const sessions = [{ id: 'a' }, { id: 'b' }, { id: 'c' }];
    expect(excludeHidden(sessions, ['b']).map((session) => session.id)).toEqual(['a', 'c']);
    expect(excludeHidden(sessions, ['zzz']).map((session) => session.id)).toEqual(['a', 'b', 'c']);
    expect(excludeHidden(sessions, [])).not.toBe(sessions);
  });

  it('drops archived + hidden + pending-deleted ids together (palette/Home)', () => {
    const sessions = [{ id: 'a' }, { id: 'b' }, { id: 'c' }, { id: 'd' }, { id: 'e' }];
    const state = ui({ archived: ['b'], hidden: ['c'] });
    expect(excludeSessionOverlay(sessions, state, ['d']).map((session) => session.id)).toEqual([
      'a',
      'e',
    ]);
    expect(excludeSessionOverlay(sessions, state).map((session) => session.id)).toEqual([
      'a',
      'd',
      'e',
    ]);
    expect(excludeSessionOverlay(sessions, emptySessionUiState(), ['a', 'e']).map((session) => session.id)).toEqual([
      'b',
      'c',
      'd',
    ]);
    expect(excludeSessionOverlay(sessions, emptySessionUiState())).toEqual(sessions);
    expect(excludeSessionOverlay(sessions, emptySessionUiState())).not.toBe(sessions);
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
    const state = ui({ archived: ['parent-a'] });
    expect(filterVisibleSessions(sessions, state).map((session) => session.id)).toEqual([
      'parent-b',
      'parent-c',
    ]);
    expect(filterVisibleSessions(sessions, ui({ archived: ['child-a1'] })).map((s) => s.id)).toEqual([
      'parent-a',
      'parent-b',
      'parent-c',
    ]);
    expect(filterVisibleSessions(sessions, emptySessionUiState())).toEqual(sessions);
  });

  it('hides hidden threads and children of hidden parents (T31)', () => {
    const state = ui({ hidden: ['parent-a'] });
    expect(filterVisibleSessions(sessions, state).map((session) => session.id)).toEqual([
      'parent-b',
      'parent-c',
    ]);
    expect(filterVisibleSessions(sessions, ui({ hidden: ['child-a1'] })).map((s) => s.id)).toEqual([
      'parent-a',
      'parent-b',
      'parent-c',
    ]);
    // Mute/unread never hide a row.
    expect(
      filterVisibleSessions(sessions, ui({ muted: ['parent-b'], unread: ['parent-c'] })).map(
        (s) => s.id,
      ),
    ).toEqual(['parent-a', 'child-a1', 'parent-b', 'parent-c']);
  });

  it('keeps the active archived/hidden session visible until the user leaves it', () => {
    const state = ui({ archived: ['parent-b'] });
    expect(
      filterVisibleSessions(sessions, state, 'parent-b').map((session) => session.id),
    ).toEqual(['parent-a', 'child-a1', 'parent-b', 'parent-c']);
    // An archived child of an active archived parent also stays reachable.
    const childArchived = ui({ archived: ['parent-a', 'child-a1'] });
    expect(
      filterVisibleSessions(sessions, childArchived, 'child-a1').map((session) => session.id),
    ).toEqual(['child-a1', 'parent-b', 'parent-c']);
    // With no keepId a child of an archived parent is hidden even if active is unknown.
    expect(
      filterVisibleSessions(sessions, childArchived, null).map((session) => session.id),
    ).toEqual(['parent-b', 'parent-c']);
    // Hidden behaves like archived for the active row.
    const hiddenState = ui({ hidden: ['parent-b'] });
    expect(
      filterVisibleSessions(sessions, hiddenState, 'parent-b').map((session) => session.id),
    ).toEqual(['parent-a', 'child-a1', 'parent-b', 'parent-c']);
    expect(
      filterVisibleSessions(sessions, hiddenState, null).map((session) => session.id),
    ).toEqual(['parent-a', 'child-a1', 'parent-c']);
  });

  it('never keeps a pending-deleted thread (or its children) visible (T31)', () => {
    // Even the active thread is removed from the rail during its undo window.
    expect(
      filterVisibleSessions(sessions, emptySessionUiState(), 'parent-a', ['parent-a', 'child-a1']).map(
        (session) => session.id,
      ),
    ).toEqual(['parent-b', 'parent-c']);
    // Pending deletion of a parent hides its children too.
    expect(
      filterVisibleSessions(sessions, emptySessionUiState(), null, ['parent-a']).map(
        (session) => session.id,
      ),
    ).toEqual(['parent-b', 'parent-c']);
    // A pending child leaves the parent visible.
    expect(
      filterVisibleSessions(sessions, emptySessionUiState(), null, ['child-a1']).map(
        (session) => session.id,
      ),
    ).toEqual(['parent-a', 'parent-b', 'parent-c']);
    // Combined overlay + pending: keepId still only protects active non-pending rows.
    const state = ui({ archived: ['parent-b'], hidden: ['parent-c'] });
    expect(
      filterVisibleSessions(sessions, state, 'parent-b', ['parent-a']).map((session) => session.id),
    ).toEqual(['parent-b']);
  });
});
