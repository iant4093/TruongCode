import { describe, expect, it } from 'vitest';
import { shortcutGroups, type KeymapOverrides } from '../lib/keymap';
import { filterShortcutGroups, shortcutSearchKey, type ShortcutFilter } from '../lib/keymapSearch';

function lookup(query: ShortcutFilter, mac = true, overrides: KeymapOverrides = {}) {
  const groups = filterShortcutGroups(shortcutGroups(mac, overrides), query, mac);
  expect(groups.every((group) => group.rows.length > 0)).toBe(true);
  return groups.flatMap((group) => group.rows.map((row) => row.kind === 'action' ? row.action.id : row.id));
}

describe('Read-only shortcut lookup', () => {
  it('uses the current binding, named aliases and visible keycaps on each platform', () => {
    const custom = { commandPalette: ['Mod+Shift+Y'], terminalLeader: ['F2'], quickOpen: [] };
    for (const mac of [true, false]) {
      const key = mac ? 'Cmd' : 'Ctrl';
      for (const text of [key + '+Shift+Y', key + ' shift Y', mac ? '⇧⌘Y' : 'Control+Shift+Y']) {
        expect(lookup({ text }, mac, custom)).toEqual(['commandPalette']);
      }
      expect(lookup({ chord: 'Mod+K' }, mac, custom)).toEqual([]);
      expect(lookup({ chord: 'Mod+P' }, mac, custom)).toEqual([]);
      expect(lookup({ chord: 'F2' }, mac, custom)).toEqual(['terminalLeader']);
      expect(lookup({ chord: 'F2' }, mac)).toEqual([]);
      expect(lookup({ text: 'terminal prefix' }, mac)).toEqual(['terminalLeader']);
      expect(lookup({ text: 'custom unbound' }, mac, custom)).toEqual(['quickOpen']);
      expect(lookup({ text: 'tabs unassigned' }, mac, custom)).toEqual([]);
      expect(lookup({ text: 'pALEtte   comm' }, mac, custom)).toContain('commandPalette');
    }
    expect(custom).toEqual({ commandPalette: ['Mod+Shift+Y'], terminalLeader: ['F2'], quickOpen: [] });
  });

  it('matches fixed rows including digit ranges, zoom variants and keys shared across contexts', () => {
    for (const mac of [true, false]) {
      expect(lookup({ chord: 'Mod+6' }, mac)).toContain('tabDigits');
      expect(lookup({ chord: 'Mod+Shift+=' }, mac)).toEqual(['zoom']);
      expect(lookup({ chord: 'Mod+0' }, mac)).toEqual(['zoom']);
      expect(lookup({ chord: 'Shift+2' }, mac)).toEqual(['composerMention']);
      expect(lookup({ chord: '/' }, mac)).toEqual(['composerSlash']);
      expect(lookup({ chord: 'Shift+Enter' }, mac)).toEqual(['findNextPrev', 'composerNewline']);
      expect(lookup({ chord: mac ? 'Ctrl+G' : 'Mod+G' }, mac)).toEqual(['findNext', 'findNextPrev', 'stopTurn']);
      expect(lookup({ chord: 'Mod+Shift+G' }, mac)).toEqual(['findPrevious', 'findNextPrev']);
      expect(lookup({ chord: 'Mod+Shift+G' }, mac, { findPrevious: [] })).toEqual(['findNextPrev']);
      expect(lookup({ chord: mac ? 'Mod+C' : 'Mod+Shift+C' }, mac)).toContain('terminalCopy');
      expect(lookup({ chord: 'Mod+H' }, mac)).toEqual(mac ? [] : ['searchClosedTabs']);
    }
  });

  it('keeps non-search controls, dead keys, screen reader chords and AltGr available', () => {
    for (const event of [
      { key: 'Tab' }, { key: 'Tab', shiftKey: true }, { key: 'F4', altKey: true },
      { key: 's', ctrlKey: true, altKey: true }, { key: 'i', altGraph: true },
      { key: 'k', keyCode: 229 }, { key: 'h', isComposing: true },
      { key: 'Dead' }, { key: 'Insert' }, { key: 'CapsLock' },
    ]) {
      for (const mac of [true, false]) expect(shortcutSearchKey(event, mac)).toEqual({ kind: 'pass' });
    }
    expect(shortcutSearchKey({ key: 'q', metaKey: true }, true)).toEqual({ kind: 'pass' });
    expect(shortcutSearchKey({ key: 'L', metaKey: true }, false)).toEqual({ kind: 'pass' });
    expect(shortcutSearchKey({ key: 'x' }, true)).toEqual({ kind: 'unsupported' });
    expect(shortcutSearchKey({ key: 'x', repeat: true }, true)).toEqual({ kind: 'wait' });
    expect(shortcutSearchKey({ key: '@', code: 'Quote', shiftKey: true }, true)).toEqual({
      kind: 'found', chord: 'Shift+2',
    });
    expect(shortcutSearchKey({ key: 'Tab', ctrlKey: true }, false)).toEqual({
      kind: 'found', chord: 'Mod+Tab',
    });
  });
});
