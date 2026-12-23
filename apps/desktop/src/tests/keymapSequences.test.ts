import { describe, expect, it } from 'vitest';
import {
  applyKeymapChord, ariaKeyshortcuts, canBindSequence, canonicalSequence, checkKeymapChord,
  defaultBindings, effectiveKeymap, formatChord, keymapResetConflict, removeKeymapChord, resolveKeymapAction,
  sanitizeKeymapOverrides, setKeymapActionChord, shortcutGroups, type KeymapActionId,
} from '../lib/keymap';
import { filterShortcutGroups } from '../lib/keymapSearch';
import { confirmShortcutMove, previewShortcutMove } from '../lib/keymapTransfer';
import { parsePreferences } from '../lib/preferences';
import { indexSequences } from '../lib/shortcutSequence';

describe.each([false, true])('ordered navigation shortcuts (macOS %s)', mac => {
  const mod = mac ? 'Command' : 'Control';
  const route = 'F2 Mod+P F3';
  const map = { quickOpen: ['Mod+P', route, 'F2 F3'] };

  it('normalizes physical aliases, preserves single shortcuts and avoids advertising a sequence as alternatives', () => {
    const raw = 'f2  ' + mod + '+p f3';
    expect(canonicalSequence(raw, mac)).toBe(route);
    expect(formatChord(route, mac)).toBe(mac ? 'F2 ⌘P F3' : 'F2 Ctrl+P F3');
    const parsed = parsePreferences({ keymapOverrides: { quickOpen: ['Mod+P', raw, 'F2 F3'] } }, mac);
    expect(parsed.keymapOverrides).toEqual(map);
    const effective = effectiveKeymap(parsed.keymapOverrides, mac);
    expect(indexSequences(effective).get('F2')?.map(r => r.strokes.join(' '))).toEqual([route, 'F2 F3']);
    expect(ariaKeyshortcuts(effective.bindings.quickOpen, mac)).toBe(mac ? 'Meta+P' : 'Control+P');
    expect(ariaKeyshortcuts([route], mac)).toBeUndefined();
    expect(resolveKeymapAction({ key: 'F2' }, effective)).toBeNull();
    expect(resolveKeymapAction({ key: 'p', ctrlKey: !mac, metaKey: mac }, effective)).toBe('quickOpen');
    expect(indexSequences(effectiveKeymap({}, mac)).size).toBe(0);
  });

  it('matches complete sequences and ordered prefixes including keyboard search and glyph labels', () => {
    const groups = shortcutGroups(mac, map);
    const hasRoute = (text: string) => filterShortcutGroups(groups, { text }, mac)
      .some(group => group.rows.some(row => row.kind === 'action' && row.action.id === 'quickOpen'));
    expect(hasRoute('F2 ' + mod + '+P F3')).toBe(true);
    expect(hasRoute('F2 ' + mod + '+P')).toBe(true);
    expect(hasRoute(formatChord(route, mac))).toBe(true);
    expect(hasRoute('F3 ' + mod + '+P F2')).toBe(false);
    expect(hasRoute('sequence')).toBe(true);
    expect(filterShortcutGroups(groups, { chord: 'F2' }, mac).flatMap(group => group.rows)
      .filter(row => row.kind === 'action').map(row => row.action.id)).toEqual(['quickOpen']);
  });

  it('detects both prefix directions including own slots, aliases, hidden leaders and restoring defaults', () => {
    for (const value of ['F2', 'F2 F3 F4', 'F2 ' + mod + '+P']) {
      expect(checkKeymapChord(value, 'toggleFiles', null, map, mac)?.kind).toBe('conflict');
      expect(checkKeymapChord(value, 'quickOpen', null, map, mac)?.kind).toBe('conflict');
      expect(setKeymapActionChord(map, 'toggleFiles', value, mac).ok).toBe(false);
    }
    expect(checkKeymapChord('F2 F8', 'toggleFiles', null, map, mac)).toBeNull();
    expect(checkKeymapChord('Mod+K F2', 'quickOpen', null, {}, mac)?.actionId).toBe('commandPalette');
    expect(checkKeymapChord('F2 F8', 'quickOpen', null, { terminalLeader: ['F2'] }, mac)?.actionId).toBe('terminalLeader');
    expect(checkKeymapChord('F2', 'terminalLeader', null, map, mac)?.actionId).toBe('quickOpen');
    expect(keymapResetConflict({ commandPalette: [], quickOpen: ['Mod+K F8'] }, 'commandPalette', mac)).toContain('Quick Open');
    const safe = { quickOpen: ['F2'], toggleFiles: ['F2 F3'] };
    const resolved = effectiveKeymap(safe, mac);
    expect(resolved.bindings.quickOpen).toEqual(['F2']);
    expect(resolved.bindings.toggleFiles).toEqual(defaultBindings('toggleFiles', mac));
  });

  it('keeps four alternatives and allows only exact confirmed navigation transfers', () => {
    const appended = applyKeymapChord(map, 'quickOpen', 'F2 F8 F3 F9', null, mac);
    expect(appended.ok).toBe(true);
    if (!appended.ok) return;
    expect(checkKeymapChord('F2 F7', 'quickOpen', null, appended.overrides, mac)?.kind).toBe('limit');
    expect(removeKeymapChord(appended.overrides, 'quickOpen', 3, mac)).toEqual({ ok: true, overrides: map });
    expect(previewShortcutMove(map, 'toggleFiles', 'F2', null, mac)).toBeNull();
    const review = previewShortcutMove(map, 'toggleFiles', 'F2 F3', null, mac);
    if (!review) throw new Error('Expected a navigation sequence transfer');
    const next = confirmShortcutMove(map, review, mac);
    expect(next?.quickOpen).toEqual(['Mod+P', route]);
    expect(next?.toggleFiles).toEqual([...defaultBindings('toggleFiles', mac), 'F2 F3']);
    expect(confirmShortcutMove(appended.overrides, review, mac)).toBeNull();
    expect(previewShortcutMove(map, 'toggleAutoAccept', 'F2 F3', null, mac)).toBeNull();
  });

  it('rejects typing, editing, OS keys, corrupt sequences and privileged destinations', () => {
    for (const value of [
      'f2', 'F2 F3 F4 F8 F9', 'F2 F6', 'F2 F10', 'F2 F12', 'F2 Escape', 'F2 Enter', 'F2 a', 'F2 Shift+X',
      'Alt+A F2', 'F2 Ctrl+Alt+D', 'F2 Mod+C', 'F2 Mod+Shift+V', 'F2 Mod+Shift+U',
      'F2 Mod+Shift+A', 'F2 Mod+W', 'F2 Mod+G', 'F2 Mod+Q', 'F2 Mod+Shift+Q',
      'F2\u202e F3', 'F2\nF3', 'F2 ' + 'F'.repeat(128),
    ]) expect(canonicalSequence(value, mac), value).toBeNull();
    for (const id of [
      'closeTab', 'closeSessionTab', 'newSession', 'toggleAutoAccept', 'archiveSession',
      'composerSend', 'composerQueue', 'attachFile', 'toggleTerminal', 'terminalLeader', 'toggleBrowser',
      'cycleAgent', 'cycleVariant',
    ] as KeymapActionId[]) {
      expect(canBindSequence(id), id).toBe(false);
      expect(applyKeymapChord({}, id, 'F2 F8', null, mac).ok, id).toBe(false);
      expect(sanitizeKeymapOverrides({ [id]: ['F2 F8'] }, mac), id).toEqual({});
    }
    const protectedMap = { toggleAutoAccept: ['F8'] };
    expect(checkKeymapChord('F2 F8', 'quickOpen', null, protectedMap, mac)?.actionId).toBe('toggleAutoAccept');
    expect(sanitizeKeymapOverrides({ ...protectedMap, quickOpen: ['F2 F8'] }, mac)).toEqual(protectedMap);
    expect(sanitizeKeymapOverrides({ quickOpen: ['F2 F8', 'F2 F8 F9'] }, mac)).toEqual({});
  });
});
