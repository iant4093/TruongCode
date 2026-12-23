import { expect, it } from 'vitest';
import {
  applyKeymapChord, checkKeymapChord, effectiveKeymap, keymapResetConflict, resolveKeymapAction,
  sanitizeKeymapOverrides, validateChordForBinding,
} from '../lib/keymap';
import { parsePreferences } from '../lib/preferences';
import { terminalFocusBindings, terminalLeaderDecision, terminalLeaderHints } from '../lib/terminalLeader';

const ctrlY = { key: 'y', code: 'KeyY', ctrlKey: true };

it('uses regions only on unclaimed F6 chords and keeps shell F6 reachable', () => {
  for (const mac of [false, true]) {
    const plain = terminalFocusBindings(effectiveKeymap({}, mac));
    expect(plain).toMatchObject({ forward: true, reverse: true, shell: true });
    expect(plain?.chords).toEqual(['F6', 'Shift+F6', mac ? 'Ctrl+F6' : 'Mod+F6']);
    expect(plain?.hint).toContain('Ctrl+F6');
    const reserved = terminalFocusBindings(effectiveKeymap({ findInSession: ['Ctrl+F6'] }, mac));
    expect(reserved).toMatchObject({ forward: false, reverse: true, shell: false });
    expect(reserved?.chords).toEqual(['Shift+F6']);
    const map = effectiveKeymap({ terminalLeader: ['F2'] }, mac);
    expect(terminalFocusBindings(map)).toMatchObject({ forward: true, reverse: true, shell: false, chords: ['F2'] });
    for (const shiftKey of [true, false]) {
      const event = { key: 'F6', shiftKey };
      expect(terminalLeaderDecision(event, map, false).kind).toBe('pass');
      expect(terminalLeaderDecision(event, map, true).kind).toBe('region');
      expect(terminalLeaderDecision({ ...event, repeat: true }, map, true).kind).toBe('ignoreRepeat');
    }
    const custom = effectiveKeymap({ terminalLeader: ['F2'], quickOpen: ['F6'] }, mac);
    expect(terminalLeaderDecision({ key: 'F6' }, custom, true)).toEqual({ kind: 'navigate', action: 'quickOpen' });
    expect(terminalLeaderHints(custom, true).map(row => row.label)).not.toContain('Next region');
    expect(terminalLeaderHints(custom, true).map(row => row.label)).toContain('Previous region');
    const direct = effectiveKeymap({ terminalLeader: ['F2'], findInSession: ['F6'] }, mac);
    expect(terminalFocusBindings(direct)?.shell).toBe(mac);
    expect(terminalFocusBindings(direct)?.shellHint).toContain(mac ? 'Ctrl+F6' : 'directly');
  }
});

it('keeps terminal leader off and outside global key handling, and saves one canonical key', () => {
  for (const mac of [false, true]) {
    const defaults = effectiveKeymap({}, mac);
    expect(defaults.bindings.terminalLeader).toEqual([]);
    expect(terminalLeaderDecision(ctrlY, defaults, false)).toEqual({ kind: 'pass' });
    const result = applyKeymapChord({}, 'terminalLeader', 'Ctrl+Y', null, mac);
    expect(result.ok).toBe(true);
    if (!result.ok) throw new Error(result.issue.message);
    expect(parsePreferences({ keymapOverrides: result.overrides }, mac).keymapOverrides).toEqual({
      terminalLeader: [mac ? 'Ctrl+Y' : 'Mod+Y'],
    });
    const map = effectiveKeymap(result.overrides, mac);
    expect(resolveKeymapAction(ctrlY, map)).toBeNull();
    expect(terminalLeaderDecision(ctrlY, map, false)).toEqual({ kind: 'arm' });
    expect(terminalLeaderDecision(ctrlY, map, true)).toEqual({ kind: 'sendKey' });
    expect(checkKeymapChord('F2', 'terminalLeader', null, result.overrides, mac)?.kind).toBe('limit');
  }
});

it('rejects reserved keys and collisions in either direction without losing existing app overrides', () => {
  for (const chord of ['x', 'Shift+K', 'Enter', 'Esc', 'Alt+Y', 'Ctrl+Alt+Y', 'Meta+Q',
    'Ctrl+C', 'Ctrl+D', 'Ctrl+Z', 'Ctrl+V', 'Ctrl+Shift+V', 'Ctrl+Shift+C', 'Ctrl+F', 'Ctrl+G', 'F5']) {
    expect(validateChordForBinding(chord, false, 'terminalLeader'), chord).not.toBeNull();
  }
  expect(sanitizeKeymapOverrides({ terminalLeader: ['F2', 'F3'] }, true)).toEqual({});
  expect(sanitizeKeymapOverrides({ terminalLeader: ['Ctrl+Shift+K'] }, false)).toEqual({});
  expect(sanitizeKeymapOverrides({ commandPalette: ['F2'], terminalLeader: ['F2'] }, false))
    .toEqual({ commandPalette: ['F2'] });
  expect(checkKeymapChord('Ctrl+K', 'terminalLeader', null, {}, false)?.actionId).toBe('commandPalette');
  expect(checkKeymapChord('F2', 'quickOpen', 0, { terminalLeader: ['F2'] }, false)?.actionId)
    .toBe('terminalLeader');
  expect(keymapResetConflict({ commandPalette: [], terminalLeader: ['Ctrl+K'] }, 'commandPalette', false))
    .toContain('Terminal leader');
});

it('follows primary and Control shorthand, exact rebinding and effective labels without dispatching unsafe actions', () => {
  for (const isMac of [true, false]) {
    const map = effectiveKeymap({ terminalLeader: ['F2'], quickOpen: ['Mod+Shift+Y'] }, isMac);
    for (const [event, action] of [
      [{ key: 'k' }, 'commandPalette'],
      [{ key: 'K', shiftKey: true }, 'searchCommands'],
      [{ key: 'l' }, 'focusComposer'],
      [{ key: 'f' }, 'findInSession'],
      [{ key: 'Tab', ctrlKey: true }, 'nextTab'],
      [{ key: 'Y', shiftKey: true }, 'quickOpen'],
      [{ key: 'Y', shiftKey: true, ctrlKey: !isMac, metaKey: isMac }, 'quickOpen'],
    ] as const) {
      expect(terminalLeaderDecision(event, map, false)).toEqual({ kind: 'pass' });
      expect(terminalLeaderDecision(event, map, true)).toEqual({ kind: 'navigate', action });
    }
    expect(terminalLeaderHints(map)).toContainEqual({ label: 'Quick Open', key: isMac ? '⇧Y' : 'Shift+Y' });
    for (const event of [{ key: 'p' }, { key: 'w' }, { key: 'A', shiftKey: true },
      { key: 'Enter' }, { key: 's', shiftKey: true }, { key: 'r', ctrlKey: true }]) {
      expect(terminalLeaderDecision(event, map, true)).toEqual({ kind: 'unmatched' });
    }
  }
});

it('leaves IME, AltGr and modifiers alone, consumes repeats and cancels with Esc', () => {
  const map = effectiveKeymap({ terminalLeader: ['F2'] }, false);
  for (const event of [{ key: 'k', isComposing: true }, { key: 'k', keyCode: 229 },
    { key: 'Dead', code: 'KeyK' }, { key: 'k', altGraph: true }, { key: 'k', ctrlKey: true, altKey: true }]) {
    expect(terminalLeaderDecision(event, map, true).kind).toBe('abort');
    expect(terminalLeaderDecision(event, map, false).kind).toBe('pass');
  }
  expect(terminalLeaderDecision({ key: 'Shift' }, map, true).kind).toBe('pass');
  expect(terminalLeaderDecision({ key: 'F2', repeat: true }, map, true).kind).toBe('ignoreRepeat');
  expect(terminalLeaderDecision({ key: 'k', repeat: true }, map, true).kind).toBe('ignoreRepeat');
  expect(terminalLeaderDecision({ key: 'Escape' }, map, true).kind).toBe('cancel');
});
