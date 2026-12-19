import { expect, it } from 'vitest';
import { composerKey, composerKeyHints } from '../lib/composerKeys';
import {
  applyKeymapChord, checkKeymapChord, effectiveKeymap, keymapResetConflict,
  resolveKeymapAction, sanitizeKeymapOverrides, validateChordForBinding,
} from '../lib/keymap';

it.each([false, true])('limits bare Enter and Shift+Enter to composer bindings (Mac %s)', (mac) => {
  for (const name of ['Enter', 'Shift+Enter', 'Mod+Enter', 'Alt+Enter']) {
    expect(validateChordForBinding(name, mac, 'composerNewline')).toBeNull();
    expect(validateChordForBinding(name, mac, 'newSession')).not.toBeNull();
  }
  expect(checkKeymapChord('Enter', 'composerNewline', 0, {}, mac)).toMatchObject({
    kind: 'conflict', actionId: 'composerSend',
  });
  expect(checkKeymapChord('Mod+K', 'composerSend', 0, {}, mac)).toMatchObject({
    kind: 'conflict', actionId: 'commandPalette',
  });
  const swap = { composerSend: ['Shift+Enter'], composerNewline: ['Enter'], composerSendMod: [] };
  const map = effectiveKeymap(sanitizeKeymapOverrides(swap, mac), mac);
  expect(composerKey({ key: 'Enter' }, map)).toBe('composerNewline');
  expect(composerKey({ key: 'Enter', shiftKey: true }, map)).toBe('composerSend');
  expect(composerKey({ key: 'Enter', ctrlKey: true }, map)).toBe('unboundEnter');
  expect(resolveKeymapAction({ key: 'Enter' }, map)).toBeNull();
  expect(keymapResetConflict(swap, 'composerSend', mac)).toContain('Insert newline');
  expect(keymapResetConflict(swap, 'composerNewline', mac)).toContain('Send prompt');
});

it('leaves queue priority and send in place opt-in and scoped to chat prompts', () => {
  for (const mac of [true, false]) {
    const initial = effectiveKeymap({}, mac);
    expect(initial.bindings.composerQueueFirst).toEqual([]);
    expect(initial.bindings.composerInPlace).toEqual([]);
    expect(checkKeymapChord('Enter', 'composerQueueFirst', null, {}, mac)?.actionId).toBe('composerSend');
    const map = effectiveKeymap({ composerQueueFirst: ['F2'], composerInPlace: ['F3'] }, mac);
    expect(composerKey({ key: 'F2' }, map)).toBe('composerQueueFirst');
    expect(composerKey({ key: 'F3' }, map)).toBe('composerInPlace');
    expect(resolveKeymapAction({ key: 'F2' }, map)).toBeNull();
    expect(resolveKeymapAction({ key: 'F3' }, map)).toBeNull();
    expect(composerKeyHints(map, true).aria).toContain('F2 F3');
    expect(composerKeyHints(map, false).promptBusy).toContain('F2 queues first');
  }
});

it('preserves old global modified Enter overrides and rejects a conflicting new assignment', () => {
  const original = { focusComposer: ['Ctrl+Enter'] };
  const stored = sanitizeKeymapOverrides(original, true);
  expect(stored.focusComposer).toEqual(['Ctrl+Enter']);
  expect(stored.composerSendMod).toEqual(['Mod+Enter', 'Mod+Shift+Enter', 'Ctrl+Shift+Enter']);
  const map = effectiveKeymap(stored, true);
  const event = { key: 'Enter', ctrlKey: true };
  expect(resolveKeymapAction(event, map)).toBe('focusComposer');
  expect(composerKey(event, map)).toBeNull();
  expect(checkKeymapChord('Ctrl+Enter', 'composerSend', 0, stored, true)?.actionId).toBe('focusComposer');
});

it('keeps paste, undo, selection, text navigation and operating-system shortcuts out of prompt actions', () => {
  for (const mac of [false, true]) {
    for (const chord of ['a', 'Shift+F', 'Mod+C', 'Mod+X', 'Mod+Shift+V', 'Mod+Z', 'Mod+A', 'Mod+Y',
      'Alt+X', 'Mod+Backspace', 'Alt+ArrowLeft', 'Ctrl+Alt+Q', 'Alt+Tab', 'Mod+Q', 'Escape', 'Mod+H', 'Ctrl+H']) {
      expect(applyKeymapChord({}, 'composerSend', chord, 0, mac).ok, chord).toBe(false);
      expect(sanitizeKeymapOverrides({ composerSend: [chord] }, mac).composerSend, chord).toBeUndefined();
    }
  }
  expect(validateChordForBinding('Meta+Enter', false, 'composerSend')).not.toBeNull();
  expect(validateChordForBinding('Ctrl+Shift+U', false, 'composerSend')).not.toBeNull();
  expect(validateChordForBinding('Ctrl+D', true, 'composerSend')).not.toBeNull();
});

it('respects text input processing and removes unbound hints without swallowing non-prompt events', () => {
  const map = effectiveKeymap({ composerSend: ['F2'] }, false);
  expect(composerKey({ key: 'F2', isComposing: true }, map)).toBeNull();
  expect(composerKey({ key: 'F2', keyCode: 229 }, map)).toBeNull();
  expect(composerKey({ key: 'Dead', code: 'F2' }, map)).toBeNull();
  expect(composerKey({ key: 'F2', getModifierState: () => true }, map)).toBeNull();
  expect(composerKey({ key: 'Enter', metaKey: true }, map)).toBeNull();
  expect(composerKey({ key: 'a' }, map)).toBeNull();
  expect(composerKey({ key: 'Enter' }, map)).toBe('unboundEnter');
  expect(composerKey({ key: 'F2' }, map)).toBe('composerSend');
  expect(resolveKeymapAction({ key: 'F2' }, map)).toBeNull();
  const none = effectiveKeymap({ composerSend: [], composerNewline: [], composerSendMod: [], composerQueue: [] }, false);
  expect(composerKeyHints(none, true)).toMatchObject({
    promptIdle: '', promptBusy: '', busy: '', aria: undefined, sendAria: undefined, send: 'Send',
  });
});
