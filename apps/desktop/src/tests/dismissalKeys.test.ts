// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it } from 'vitest';
import { bindDismissalKeys } from '../lib/dismissalKeys';
import { effectiveKeymap } from '../lib/keymap';

let cleanup: () => void;
let owner: number;
let editor: HTMLTextAreaElement;
let source: HTMLButtonElement;
let panel: HTMLElement;
let keys = effectiveKeymap({}, false);

beforeEach(() => {
  owner = 1;
  keys = effectiveKeymap({}, false);
  editor = document.createElement('textarea');
  editor.className = 'composer-input';
  panel = document.createElement('div');
  panel.setAttribute('role', 'menu');
  source = document.createElement('button');
  panel.append(source);
  document.body.append(editor, panel);
  source.focus();
  cleanup = bindDismissalKeys(() => owner, () => keys);
});
afterEach(() => { cleanup(); document.body.replaceChildren(); });

function press(target: Element, key: string, init: KeyboardEventInit = {}) {
  const event = new KeyboardEvent('keydown', { key, ...init, bubbles: true, cancelable: true });
  target.dispatchEvent(event);
  return event.defaultPrevented;
}

function dismiss(init: KeyboardEventInit = {}, consumed = true, removed = true) {
  source.addEventListener('keydown', event => {
    if (consumed) event.preventDefault();
    event.stopPropagation();
    if (removed) panel.remove();
    editor.focus();
  }, { once: true });
  press(source, 'Escape', init);
}

function openCompletion() {
  const wrap = document.createElement('div');
  wrap.className = 'composer-wrap';
  document.body.append(wrap);
  wrap.append(panel, editor);
  panel.className = 'composer-popup';
  panel.setAttribute('role', 'listbox');
  panel.id = 'options';
  editor.setAttribute('aria-controls', panel.id);
  editor.setAttribute('aria-expanded', 'true');
  editor.focus();
}

it.each(['current', 'other list', 'another editor', 'hidden', 'unconsumed', 'no popup',
  'switched', 'replaced', 'reopened', 'IME', 'changed input'])('claims only the exact dismissed completion (%s)', state => {
  openCompletion();
  if (state === 'other list') editor.setAttribute('aria-controls', 'other');
  if (state === 'another editor') document.body.append(panel);
  if (state === 'hidden') panel.hidden = true;
  if (state === 'no popup') panel.remove();
  editor.addEventListener('keydown', event => {
    if (state !== 'unconsumed') event.preventDefault();
    panel.remove();
    editor.setAttribute('aria-expanded', 'false');
    editor.removeAttribute('aria-controls');
  }, { once: true });
  press(editor, 'Escape', { isComposing: state === 'IME' });
  if (state === 'switched') owner++;
  if (state === 'changed input') editor.dispatchEvent(new Event('input', { bubbles: true }));
  if (state === 'reopened') {
    editor.before(panel.cloneNode());
    editor.setAttribute('aria-expanded', 'true');
    editor.setAttribute('aria-controls', panel.id);
  }
  if (state === 'replaced') {
    const next = editor.cloneNode() as HTMLTextAreaElement;
    editor.replaceWith(next);
    editor = next;
    editor.focus();
  }
  expect(press(editor, 'Enter')).toBe(state === 'current');
});

it('holds only submit keys between a consumed menu Escape and its release', () => {
  dismiss();
  expect(press(editor, 'Enter')).toBe(true);
  expect(press(editor, 'Escape', { repeat: true })).toBe(false);
  expect(press(editor, 'Enter', { repeat: true })).toBe(true);
  editor.dispatchEvent(new KeyboardEvent('keyup', { key: 'Enter', bubbles: true }));
  expect(press(editor, 'Enter')).toBe(true);
  editor.dispatchEvent(new KeyboardEvent('keyup', { key: 'Escape', bubbles: true }));
  expect(press(editor, 'Enter')).toBe(false);
});

it.each(['unconsumed', 'still open', 'other control', 'inactive', 'composing', '229', 'repeat'])(
  'does not claim a dismissal from an %s Escape', kind => {
    if (kind === 'other control') panel.removeAttribute('role');
    if (kind === 'inactive') editor.focus();
    dismiss({ isComposing: kind === 'composing', keyCode: kind === '229' ? 229 : 27, repeat: kind === 'repeat' },
      kind !== 'unconsumed', kind !== 'still open');
    expect(press(editor, 'Enter')).toBe(false);
  },
);

it.each(['pointerdown', 'blur', 'visibilitychange', 'compositionstart', 'input', 'focus', 'typing',
  'owner', 'remount', 'teardown'])('retires a held dismissal on %s', kind => {
  dismiss();
  if (kind === 'owner') owner++;
  else if (kind === 'remount') {
    const next = editor.cloneNode() as HTMLTextAreaElement;
    editor.replaceWith(next);
    editor = next;
    editor.focus();
  } else if (kind === 'teardown') cleanup();
  else if (kind === 'focus') {
    document.body.append(source);
    source.focus();
    editor.focus();
  } else if (kind === 'typing') expect(press(editor, 'x')).toBe(false);
  else if (kind === 'blur') window.dispatchEvent(new Event(kind));
  else if (kind === 'visibilitychange') document.dispatchEvent(new Event(kind));
  else editor.dispatchEvent(new Event(kind, { bubbles: true }));
  expect(press(editor, 'Enter')).toBe(false);
});

it.each([{ shiftKey: true }, { isComposing: true }, { keyCode: 229 }])(
  'preserves a newline or IME Enter %o', init => {
    dismiss();
    expect(press(editor, 'Enter', init)).toBe(false);
  },
);

it.each([
  { mods: ['Alt'], chord: { altKey: true }, mac: false },
  { mods: ['Control', 'Shift'], chord: { ctrlKey: true, shiftKey: true }, mac: false },
  { mods: ['Shift', 'Alt'], chord: { shiftKey: true, altKey: true }, mac: true },
  { mods: ['Meta'], chord: { metaKey: true }, mac: true },
])('protects the held Escape across physical $mods keydowns', ({ mods, chord, mac }) => {
  keys = effectiveKeymap({}, mac);
  dismiss();
  for (const key of mods) expect(press(editor, key)).toBe(false);
  expect(press(editor, 'Enter', chord)).toBe(true);
  editor.dispatchEvent(new KeyboardEvent('keyup', { key: 'Escape', bubbles: true }));
  expect(press(editor, 'Enter', chord)).toBe(false);
});

it('leaves Shift+Enter available and retires the hold on a real edit', () => {
  dismiss();
  expect(press(editor, 'Shift')).toBe(false);
  expect(press(editor, 'Enter', { shiftKey: true })).toBe(false);
  editor.dispatchEvent(new Event('input', { bubbles: true }));
  expect(press(editor, 'Enter')).toBe(false);
});

it('honors a custom Enter newline binding and a non-Enter send shortcut', () => {
  keys = effectiveKeymap({ composerSend: ['F2'], composerNewline: ['Enter'] }, false);
  dismiss();
  expect(press(editor, 'Enter')).toBe(false);
  expect(press(editor, 'F2')).toBe(false);
});
