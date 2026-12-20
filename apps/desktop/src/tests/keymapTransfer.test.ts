import { describe, expect, it, vi } from 'vitest';
import { effectiveKeymap, keymapResetConflict, type KeymapOverrides } from '../lib/keymap';
import { confirmShortcutMove, previewShortcutMove } from '../lib/keymapTransfer';
import {
  defaultPreferences, loadPreferences, PREFS_STORAGE_KEY, saveShortcutEdit, type PreferenceStorage,
} from '../lib/preferences';

const original = { quickOpen: ['Mod+P', 'F2'], terminalLeader: ['F4'] };
const moved = {
  commandPalette: ['Mod+Shift+P'], quickOpen: ['Mod+K', 'F2'], terminalLeader: ['F4'],
};

describe('One-key transfers', () => {
  it('shows what moves and what remains, retaining alternative bindings and other actions', () => {
    for (const mac of [true, false]) {
      const review = previewShortcutMove(original, 'quickOpen', mac ? 'Cmd+K' : 'Ctrl+K', 0, mac);
      if (!review) throw new Error('Expected transferable navigation shortcut');
      expect(review.source).toBe('commandPalette');
      expect(review.description).toContain('Command palette');
      expect(review.description).toContain('Quick Open');
      expect(review.description).toContain('in place of ' + (mac ? '⌘P' : 'Ctrl+P'));
      expect(review.description).toContain('keeps ' + (mac ? '⇧⌘P' : 'Ctrl+Shift+P'));
      expect(confirmShortcutMove(original, review, mac)).toEqual(moved);
      expect(keymapResetConflict(moved, 'commandPalette', mac)).toContain('Quick Open');
      const before = effectiveKeymap(original, mac).bindings;
      const after = effectiveKeymap(moved, mac).bindings;
      expect(after).toEqual({ ...before, commandPalette: moved.commandPalette, quickOpen: moved.quickOpen });
    }
    expect(original).toEqual({ quickOpen: ['Mod+P', 'F2'], terminalLeader: ['F4'] });
  });

  it('can append a last remaining key only if space is available', () => {
    const review = previewShortcutMove({}, 'commandPalette', 'Mod+P', null, true);
    if (!review) throw new Error('Expected move');
    expect(review.description).toContain('will have no shortcut');
    expect(confirmShortcutMove({}, review, true)).toEqual({
      quickOpen: [], commandPalette: ['Mod+K', 'Mod+Shift+P', 'Mod+P'],
    });
    const full = { commandPalette: ['Mod+K', 'Mod+Shift+P', 'F3', 'F4'] };
    expect(previewShortcutMove(full, 'commandPalette', 'Mod+P', null, true)).toBeNull();
    for (const index of [-1, 4, 1.2]) {
      expect(previewShortcutMove(full, 'commandPalette', 'Mod+P', index, true)).toBeNull();
    }
    expect(previewShortcutMove({}, 'commandPalette', 'Mod+K', 1, true)).toBeNull();
  });

  it('never transfers fixed, editing, OS, permission, shell, or other protected commands', () => {
    for (const mac of [true, false]) {
      for (const key of [
        'Mod+Q', 'Mod+W', 'Mod+C', 'Mod+V', 'Mod+X', 'Mod+Shift+A', 'Mod+Ctrl+F', 'Alt+F4',
        'Meta+L', 'Mod+Shift+N', 'Mod+Shift+W', 'Mod+Shift+V', 'Mod+G', 'Mod+J', 'Mod+1',
        'Ctrl+C', 'Ctrl+D', 'Mod+F', 'Mod+Enter', 'Shift+Enter', 'Enter', 'Escape', 'F5',
      ]) {
        expect(previewShortcutMove({ commandPalette: [key] }, 'quickOpen', key, 0, mac), key).toBeNull();
      }
      for (const action of ['toggleAutoAccept', 'manageMcp', 'manageProviders', 'composerSend',
        'attachFile', 'archiveSession', 'terminalLeader', 'toggleTerminal', 'pickModel', 'togglePromptMode'] as const) {
        const guarded: KeymapOverrides = { [action]: ['F2'] };
        expect(previewShortcutMove(guarded, 'quickOpen', 'F2', 0, mac), action).toBeNull();
        expect(previewShortcutMove(guarded, action, 'Mod+K', 0, mac), action).toBeNull();
      }
      expect(previewShortcutMove({ quickOpen: ['Mod+V'] }, 'quickOpen', 'Mod+K', 0, mac)).toBeNull();
    }
  });

  it('invalidates review on changed bindings, platform or forged destination', () => {
    const review = previewShortcutMove(original, 'quickOpen', 'Mod+K', 0, true);
    if (!review) throw new Error('Expected move');
    expect(confirmShortcutMove({}, review, true)).toBeNull();
    expect(confirmShortcutMove({ ...original, commandPalette: [] }, review, true)).toBeNull();
    expect(confirmShortcutMove({ ...original, toggleHome: ['F9'] }, review, true)).toBeNull();
    expect(confirmShortcutMove(original, review, false)).toBeNull();
    expect(confirmShortcutMove(original, { ...review, target: 'toggleAutoAccept' }, true)).toBeNull();
    expect(confirmShortcutMove(original, { ...review, slot: 1 }, true)).toBeNull();
  });
});

describe('Shortcut storage', () => {
  const current = { ...defaultPreferences(), keymapOverrides: original };
  const raw = JSON.stringify({ zoom: 110, experimental: 'keep', keymapOverrides: { ...original, future: ['F1'] } });

  it('writes both changed rows once without losing concurrent unrelated preferences', () => {
    let body = raw;
    const storage = {
      getItem: (key: string) => key === PREFS_STORAGE_KEY ? body : null,
      setItem: vi.fn((_key: string, value: string) => { body = value; }),
    };
    expect(saveShortcutEdit(current, original, moved, storage, true)).toEqual(moved);
    expect(storage.setItem).toHaveBeenCalledOnce();
    expect(JSON.parse(body)).toEqual({
      zoom: 110, experimental: 'keep', keymapOverrides: { ...moved, future: ['F1'] },
    });
    expect(loadPreferences(storage, true).keymapOverrides).toEqual(moved);
  });

  it('refuses stale, malformed or changing records and never writes an interim unbinding', () => {
    const setItem = vi.fn();
    const replace = (body: string | null): PreferenceStorage => ({ getItem: () => body, setItem });
    const changed = JSON.stringify({ ...current, keymapOverrides: moved });
    expect(saveShortcutEdit(current, original, moved, replace(changed), true)).toBe('stale');
    expect(saveShortcutEdit(current, original, moved, replace(null), true)).toBe('stale');
    expect(saveShortcutEdit(current, {}, moved, replace(raw), true)).toBe('stale');
    expect(saveShortcutEdit(current, original, moved, replace('{'), true)).toBe('failed');
    expect(saveShortcutEdit(current, original, moved, replace('null'), true)).toBe('failed');
    const getItem = vi.fn().mockReturnValueOnce(raw).mockReturnValue(changed);
    expect(saveShortcutEdit(current, original, moved, { getItem, setItem }, true)).toBe('stale');
    expect(saveShortcutEdit(current, original, { quickOpen: ['Escape'] }, replace(raw), true)).toBe('failed');
    expect(setItem).not.toHaveBeenCalled();
    expect(current.keymapOverrides).toEqual(original);
  });

  it('does not apply proposals when storage is missing, read-only or full', () => {
    const fail = () => { throw new Error('storage failure'); };
    expect(saveShortcutEdit(current, original, moved, null, true)).toBe('failed');
    expect(saveShortcutEdit(current, original, moved, { getItem: fail, setItem: fail }, true)).toBe('failed');
    const write = vi.fn(fail);
    expect(saveShortcutEdit(current, original, moved, { getItem: () => raw, setItem: write }, true)).toBe('failed');
    expect(write).toHaveBeenCalledOnce();
    expect(current.keymapOverrides).toEqual(original);
  });
});
