import { describe, expect, it, vi } from 'vitest';
import {
  currentPreferences, defaultPreferences, LEGACY_PREFS_STORAGE_KEY, loadPreferences,
  parsePreferences, PREFS_STORAGE_KEY, refreshModelPreferences, savePreferenceEdit,
  savePreferences, saveShortcutEdit, type PreferenceStorage,
} from '../lib/preferences';

function store(record?: unknown) {
  let value = record === undefined ? null : JSON.stringify(record);
  const setItem = vi.fn((_: string, body: string) => { value = body; });
  const storage: PreferenceStorage = {
    getItem: key => key === PREFS_STORAGE_KEY ? value : null, setItem,
  };
  return { storage, setItem, read: () => JSON.parse(value ?? 'null') };
}

describe('Concurrent local preference edits', () => {
  it('shares only changed model preferences and preserves local access, tabs and object identity', () => {
    const before = parsePreferences({
      hiddenModels: ['local'], favouriteModels: ['p/m'], zoom: 110,
      openTabs: [{ id: 'a', sessionId: 'a' }],
      modelPresets: [{ slot: 1, modelId: 'p/m', provider: 'p', effort: 'high' }],
    });
    const other = parsePreferences({
      ...before, autoAcceptPermissions: true, openTabs: [], zoom: 130, activeTabId: null,
    });
    expect(refreshModelPreferences(before, other)).toBe(before);
    expect(refreshModelPreferences(before, null)).toBe(before);
    const saved = { ...other, favouriteModels: ['q/n'], modelPresets: [] };
    const next = refreshModelPreferences(before, saved);
    expect(next).toEqual({ ...before, favouriteModels: ['q/n'], modelPresets: [] });
    expect(next.hiddenModels).toBe(before.hiddenModels);
    expect(next.openTabs).toBe(before.openTabs);
    expect(refreshModelPreferences(next, defaultPreferences())).toEqual({
      ...before, hiddenModels: [], favouriteModels: [], modelPresets: [],
    });
    expect(refreshModelPreferences(next, saved)).toBe(next);
  });

  it('writes the Inbox preference alone and rejects a stale acknowledgement', () => {
    const before = parsePreferences({ interfaceLayout: 'inbox' });
    const latest = { interfaceLayout: 'inbox', openTabs: [{ id: 'a', sessionId: 'other' }], future: 3 };
    const { storage, read, setItem } = store(latest);
    const next = { ...before, inboxNeedsAttentionOnly: true };
    expect(savePreferenceEdit(before, next, storage)).toEqual(next);
    expect(read()).toEqual({ ...latest, inboxNeedsAttentionOnly: true });
    expect(savePreferenceEdit(before, before, storage, { inboxNeedsAttentionOnly: false })).toBe('stale');
    expect(setItem).toHaveBeenCalledOnce();
  });

  it('edits only zoom while preserving a newer Ask, shortcuts, private tabs and unknown fields', () => {
    const before = parsePreferences({ autoAcceptPermissions: true, zoom: 90 });
    const latest = {
      zoom: 90, autoAcceptPermissions: false,
      keymapOverrides: { commandPalette: [], newerAction: ['F8'] },
      activeTabId: 'two', openTabs: [{ id: 'two', sessionId: 'other', extra: 5 }],
      favouriteModels: ['model'], future: { view: 'two' },
    };
    const { storage, read, setItem } = store(latest);
    const next = { ...before, zoom: 110 as const };
    expect(savePreferenceEdit(before, next, storage)).toEqual({ ...next, autoAcceptPermissions: false });
    expect(setItem).toHaveBeenCalledTimes(1);
    expect(read()).toEqual({ ...latest, zoom: 110 });
    expect(before.autoAcceptPermissions).toBe(true);
  });

  it('keeps an external grant out of this window even while saving unrelated edits', () => {
    const before = defaultPreferences();
    const latest = { autoAcceptPermissions: true, keymapOverrides: { commandPalette: [] } };
    const { storage, read } = store(latest);
    const next = { ...before, wrapCodeBlocks: true };
    expect(savePreferenceEdit(before, next, storage)).toEqual(next);
    expect(read()).toEqual({ ...latest, wrapCodeBlocks: true });
    expect(savePreferences({ ...next, autoAcceptPermissions: true }, storage, next)).toBe(true);
  });

  it('never overwrites a newer record that appeared during migration or grants on a failed migration', () => {
    const legacy = JSON.stringify({ autoAcceptPermissions: true, zoom: 90 });
    const current = JSON.stringify({ autoAcceptPermissions: false, zoom: 120 });
    const race = vi.fn().mockReturnValueOnce(null).mockReturnValueOnce(legacy).mockReturnValueOnce(current);
    const setItem = vi.fn();
    expect(loadPreferences({ getItem: race, setItem })).toMatchObject({ autoAcceptPermissions: false, zoom: 120 });
    expect(setItem).not.toHaveBeenCalled();
    const readOnly = {
      getItem: (key: string) => key === LEGACY_PREFS_STORAGE_KEY ? legacy : null,
      setItem: () => { throw new Error('Storage unavailable'); },
    };
    expect(loadPreferences(readOnly)).toMatchObject({ autoAcceptPermissions: false, zoom: 90 });
  });

  it('migrates a first-run choice but does not revive an older grant while recovering damaged settings', () => {
    for (const existing of [null, '{broken']) {
      const legacy = JSON.stringify({ autoAcceptPermissions: true, zoom: 90 });
      let current = existing;
      const storage = {
        getItem: (key: string) => key === LEGACY_PREFS_STORAGE_KEY ? legacy : current,
        setItem: (_: string, value: string) => { current = value; },
      };
      const expected = { autoAcceptPermissions: existing === null, zoom: 90 };
      expect(loadPreferences(storage)).toMatchObject(expected);
      expect(currentPreferences(storage)).toMatchObject(expected);
    }
  });

  it('drops private receipt data even if an old caller passes a return after snoozing was switched off', () => {
    const before = defaultPreferences();
    const { storage, read } = store({ snoozeTabs: false });
    const closedAt = Date.now();
    const sessionId = '21212121-2121-4121-8121-212121212121';
    const receipt = {
      id: 'tab:' + sessionId, sessionId, workspaceId: '1'.repeat(64), index: 0,
      createdAt: closedAt - 1, closedAt, wakeAt: closedAt + 60_000, title: 'private',
    };
    expect(savePreferenceEdit(before, { ...before, snoozedTabs: [receipt] }, storage)).toEqual(before);
    expect(read()).toEqual({ snoozeTabs: false, snoozedTabs: [] });
  });

  it('rejects a partial preset edit if one selected value only looks unchanged in the old view', () => {
    const before = defaultPreferences();
    const latest = { zoom: 110 };
    const { storage, setItem, read } = store(latest);
    const patch = { zoom: 100 as const, wrapCodeBlocks: true };
    expect(savePreferenceEdit(before, { ...before, ...patch }, storage, patch)).toBe('stale');
    expect(setItem).not.toHaveBeenCalled();
    expect(read()).toEqual(latest);
  });

  it('rejects a stale selection as one edit and accepts a fresh retry', () => {
    const before = defaultPreferences();
    const latest = { zoom: 110, unknown: 4 };
    const { storage, read, setItem } = store(latest);
    const next = { ...before, zoom: 120 as const, spellcheck: false };
    expect(savePreferenceEdit(before, next, storage)).toBe('stale');
    expect(setItem).not.toHaveBeenCalled();
    expect(read()).toEqual(latest);
    expect(savePreferences(next, storage, currentPreferences(storage)!)).toBe(true);
    expect(read()).toEqual({ zoom: 120, spellcheck: false, unknown: 4 });
  });

  it('merges individual chimes and retains legacy mute choices, new events and unrelated settings', () => {
    const before = defaultPreferences();
    const latest = {
      soundErrors: false, soundByEvent: { questions: 'none', future: 'custom' },
      hiddenModels: ['new'],
    };
    const { storage, read } = store(latest);
    const next = { ...before, soundByEvent: { ...before.soundByEvent, agent: 'crisp' as const } };
    expect(savePreferences(next, storage, before)).toBe(true);
    expect(read()).toEqual({ ...latest, soundByEvent: { ...latest.soundByEvent, agent: 'crisp' } });
    expect(currentPreferences(storage)?.soundByEvent).toMatchObject({ agent: 'crisp', questions: 'none', errors: 'none' });
    expect(savePreferenceEdit(before,
      { ...before, soundByEvent: { ...next.soundByEvent, agent: 'soft' } }, storage)).toBe('stale');
  });

  it('checks tab owners and recency together before changing the active tab or collection', () => {
    const tab = { sessionId: 'a', id: 'first', lastUsedAt: 7 };
    const next = { id: 'second', sessionId: 'b' };
    const before = parsePreferences({ openTabs: [tab, next], activeTabId: tab.id });
    for (const patch of [{ lastUsedAt: 8 }, { sessionId: 'reused' }]) {
      const { storage, setItem } = store({ ...before, openTabs: [{ ...tab, ...patch }, next] });
      expect(savePreferences({ ...before, activeTabId: 'second' }, storage, before)).toBe(false);
      expect(savePreferences({ ...before, openTabs: [tab] }, storage, before)).toBe(false);
      expect(setItem).not.toHaveBeenCalled();
    }
    const { storage, read } = store({ ...before, openTabs: [tab, next] });
    expect(savePreferences({ ...before, activeTabId: 'second' }, storage, before)).toBe(true);
    expect(read().activeTabId).toBe('second');
  });

  it('never restores cached grants after a clear, including through the shortcut editor', () => {
    const before = parsePreferences({ autoAcceptPermissions: true, colour: 'private', hiddenModels: ['old'] });
    for (const shortcuts of [true, false]) {
      const { storage, read } = store();
      if (shortcuts) {
        const keys = { commandPalette: [] };
        expect(saveShortcutEdit(before, {}, keys, storage)).toEqual(keys);
        expect(read()).toEqual({ keymapOverrides: keys });
      } else {
        expect(savePreferenceEdit(before, { ...before, zoom: 120 }, storage)).toMatchObject({
          autoAcceptPermissions: false, zoom: 120,
        });
        expect(read()).toEqual({ zoom: 120 });
      }
      expect(currentPreferences(storage)?.autoAcceptPermissions).toBe(false);
    }
  });

  it('refuses unavailable or malformed stores, and checks again immediately before writing', () => {
    const before = defaultPreferences();
    const next = { ...before, zoom: 110 as const };
    const setItem = vi.fn();
    const race = vi.fn().mockReturnValueOnce('{}').mockReturnValueOnce('{"zoom":90}');
    expect(savePreferenceEdit(before, next, { getItem: race, setItem })).toBe('stale');
    const fail = () => { throw new Error('Storage failure'); };
    for (const storage of [null, { getItem: fail, setItem }, { getItem: () => '[{}]', setItem },
      { getItem: () => '{', setItem }, { getItem: () => '{}', setItem: fail }]) {
      expect(savePreferenceEdit(before, next, storage)).toBe('failed');
    }
    expect(setItem).not.toHaveBeenCalled();
  });
});
