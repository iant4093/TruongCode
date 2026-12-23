// @vitest-environment jsdom
import { expect, it } from 'vitest';
import { effectiveKeymap } from '../lib/keymap';
import { pickerAliases, pickerStep } from '../lib/pickerNavigation';

const mac = effectiveKeymap({}, true);
const windows = effectiveKeymap({}, false);
const next = { key: 'n', code: 'KeyN', ctrlKey: true };

it('uses typed Latin keys, physical non-Latin keys and no editing or composition aliases', () => {
  expect(pickerStep(next, { keymap: mac })).toBe('next');
  expect(pickerStep({ ...next, key: 'P' }, { keymap: mac })).toBe('previous');
  expect(pickerStep({ ...next, key: 'т' }, { keymap: mac })).toBe('next');
  expect(pickerStep({ ...next, key: 'π', code: 'KeyP' }, { keymap: mac })).toBe('previous');
  expect(pickerStep({ ...next, key: 'π', code: 'KeyQ' }, { keymap: mac })).toBeNull();
  for (const key of ['n', 'p']) {
    const event = { ...next, key };
    expect(pickerStep(event, { keymap: windows })).toBeNull();
    for (const mods of [
      { shiftKey: true }, { altKey: true }, { metaKey: true }, { ctrlKey: false }, { isComposing: true },
      { keyCode: 229 }, { getModifierState: (name: string) => name === 'AltGraph' }, { defaultPrevented: true },
    ]) expect(pickerStep({ ...event, ...mods }, { keymap: mac })).toBeNull();
  }
  for (const key of ['j', 'ń', 'Dead', 'Compose', 'AltGraph', 'Unidentified', 'Process', ' ']) {
    expect(pickerStep({ ...next, key }, { keymap: mac })).toBeNull();
  }
  expect(pickerAliases(windows)).toBeUndefined();
  expect(pickerAliases(mac)).toBe('Control+N Control+P');
});

it('leaves each custom binding alone including the physical key and Shift on a non-editable grid', () => {
  const keymap = effectiveKeymap({ quickOpen: ['Ctrl+P', 'Ctrl+Shift+N'] }, true);
  expect(pickerStep(next, { keymap })).toBe('next');
  expect(pickerStep({ ...next, key: 'p' }, { keymap })).toBeNull();
  expect(pickerStep({ ...next, code: 'KeyP' }, { keymap })).toBeNull();
  expect(pickerStep({ ...next, key: 'n', code: 'KeyP', shiftKey: true }, { keymap, allowShift: true })).toBeNull();
  expect(pickerStep({ ...next, key: 'p', shiftKey: true, code: 'KeyP' }, { keymap, allowShift: true }))
    .toBe('previous');
  expect(pickerAliases(keymap)).toBe('Control+N');
  expect(pickerAliases(keymap, true)).toBe('Control+N Control+Shift+P');
  expect(pickerAliases(effectiveKeymap({ quickOpen: ['Ctrl+N', 'Ctrl+P'] }, true))).toBeUndefined();
});

it('requires an active focused field and refuses covered, detached, disabled or hidden controls', () => {
  const panel = document.createElement('div');
  panel.setAttribute('aria-modal', 'true');
  const anchor = document.createElement('input');
  panel.append(anchor);
  const overlay = document.createElement('div');
  document.body.append(panel);
  const move = () => pickerStep({ ...next, target: anchor }, { keymap: mac, anchor });
  try {
    expect(move()).toBeNull();
    anchor.focus();
    expect(move()).toBe('next');
    expect(pickerStep({ ...next, target: panel }, { keymap: mac, anchor })).toBeNull();
    for (const attr of ['inert', 'hidden', 'aria-hidden', 'aria-disabled']) {
      panel.setAttribute(attr, 'true');
      expect(move()).toBeNull();
      panel.removeAttribute(attr);
      anchor.focus();
    }
    document.body.append(overlay);
    for (const role of ['menu', 'alertdialog']) {
      overlay.setAttribute('role', role);
      expect(move()).toBeNull();
    }
    overlay.setAttribute('role', 'dialog');
    overlay.setAttribute('aria-modal', 'true');
    expect(move()).toBeNull();
    overlay.remove();
    expect(move()).toBe('next');
    anchor.readOnly = true;
    expect(move()).toBeNull();
    anchor.remove();
    expect(move()).toBeNull();
  } finally {
    panel.remove();
    overlay.remove();
  }
});
