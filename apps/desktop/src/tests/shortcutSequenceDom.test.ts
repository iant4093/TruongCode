// @vitest-environment jsdom
import { act, createElement, useEffect } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { useShortcutSequence } from '../components/ShortcutSequence';
import { effectiveKeymap, type EffectiveKeymap } from '../lib/keymap';
import { PREFS_STORAGE_KEY } from '../lib/preferences';

const shortcuts = effectiveKeymap({
  commandPalette: ['Mod+K', 'F2 F8', 'F2 F3 F4 F9'],
  quickOpen: ['F2 Mod+P'], previousSession: ['F2 F1'],
}, false);
const dispatch = vi.fn();
const initial = '/work/a|tab-1|chat:15|draft-1';
let host: HTMLDivElement;
let root: Root;
const editor = () => host.querySelector('textarea')!;
const hint = () => host.querySelector('.shortcut-sequence-hint');
function Page({ owner, map }: { owner: string | null; map: EffectiveKeymap }) {
  const sequence = useShortcutSequence(map, () => owner, dispatch);
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => { sequence.begin(event, map); };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  });
  return createElement('main', null,
    createElement('textarea', { className: 'composer-input', defaultValue: 'Draft' }),
    createElement('button', null, 'Sessions'), sequence.hint);
}

async function render(owner: string | null = initial, map = shortcuts) {
  await act(async () => root.render(createElement(Page, { owner, map })));
}

async function press(key: string, options: KeyboardEventInit = {}) {
  const event = new KeyboardEvent('keydown', { key, code: key, bubbles: true, cancelable: true, ...options });
  await act(async () => { document.activeElement!.dispatchEvent(event); });
  return event.defaultPrevented;
}

beforeEach(async () => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  dispatch.mockReset();
  await render();
  editor().focus();
  editor().setSelectionRange(1, 4);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe('Workbench shortcut sequences', () => {
  it('steps, pops and dispatches once, preserving current focus, text and selection', async () => {
    expect(await press('F2')).toBe(true);
    expect(await press('F2', { repeat: true })).toBe(true);
    expect(hint()?.textContent).toContain('Command palette');
    expect(hint()?.textContent).not.toContain('F1');
    await press('F3');
    expect(hint()?.textContent).toContain('F4');
    await press('Backspace');
    expect(hint()?.textContent).toContain('Command palette');
    await press('Control', { ctrlKey: true });
    await press('Control', { ctrlKey: true });
    const finish = { ctrlKey: true, code: 'KeyP' };
    expect(await press('p', finish)).toBe(true);
    expect(await press('p', { ...finish, repeat: true })).toBe(true);
    expect(hint()).toBeNull();
    expect(dispatch).toHaveBeenCalledTimes(1);
    expect(dispatch.mock.calls[0][1]).toBe('quickOpen');
    expect(document.activeElement).toBe(editor());
    expect(editor().value).toBe('Draft');
    expect([editor().selectionStart, editor().selectionEnd]).toEqual([1, 4]);
    await act(async () => host.querySelector('button')!.focus());
    await press('F2');
    expect(hint()?.textContent).toContain('F1');
    for (const key of ['F3', 'F4', 'F9']) await press(key);
    expect(dispatch.mock.calls[1][1]).toBe('commandPalette');
    expect(dispatch).toHaveBeenCalledTimes(2);
  });

  it('cancels on Escape and lets ordinary input, IME composition, and unrelated shortcuts through', async () => {
    for (const key of ['Escape', 'Backspace']) {
      await press('F2');
      expect(await press(key)).toBe(true);
      expect(hint()).toBeNull();
    }
    for (const key of ['x', 'Tab', 'ArrowDown', 'Delete', 'Dead', 'AltGraph', 'Process']) {
      await press('F2');
      expect(await press(key)).toBe(false);
      expect(hint()).toBeNull();
    }
    for (const options of [{ ctrlKey: true }, { ctrlKey: true, altKey: true }, { altKey: true, code: 'KeyE' }]) {
      await press('F2');
      expect(await press('v', options)).toBe(false);
      expect(hint()).toBeNull();
    }
    await press('F2');
    expect(await press('F8', { isComposing: true })).toBe(false);
    await act(async () => { editor().dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
    expect(await press('F2')).toBe(false);
    await act(async () => { editor().dispatchEvent(new CompositionEvent('compositionend', { bubbles: true })); });
    expect(dispatch).not.toHaveBeenCalled();
  });

  it('invalidates a partial route across chat replacement, tab, workspace, overlay and keymap changes', async () => {
    for (const owner of ['/work/a|tab-1|chat:16|draft-1', '/work/a|tab-2|chat:15|draft-1',
      '/work/b|tab-1|chat:15|draft-1', '/work/a|tab-1|chat:15|draft-2', null]) {
      await press('F2');
      expect(hint()).not.toBeNull();
      await render(owner);
      expect(hint()).toBeNull();
      await render();
      expect(await press('F8')).toBe(false);
    }
    await press('F2');
    await render(initial, effectiveKeymap({ toggleReview: ['F2 F8'] }, false));
    expect(hint()).toBeNull();
    expect(await press('F8')).toBe(false);
    await press('F2');
    await render(initial, effectiveKeymap({}, false));
    expect(hint()).toBeNull();
    expect(dispatch).not.toHaveBeenCalled();
  });

  it('never starts in nested fields, menus, terminal, browser, dialogs or a hidden document', async () => {
    const separate = document.createElement('div');
    document.body.append(separate);
    try {
      for (const html of ['<input>', '<textarea></textarea>', '<div contenteditable="true" tabindex="0"></div>',
        '<div class="terminal-panel"><button></button></div>', '<div class="browser-panel"><button></button></div>',
        '<div role="dialog"><button></button></div>', '<div role="menu"><button></button></div>']) {
        separate.innerHTML = html;
        separate.querySelector<HTMLElement>('input,textarea,button,[tabindex]')!.focus();
        expect(await press('F2'), html).toBe(false);
        expect(hint()).toBeNull();
      }
      separate.replaceChildren();
      editor().focus();
      vi.spyOn(document, 'visibilityState', 'get').mockReturnValue('hidden');
      expect(await press('F2')).toBe(false);
    } finally {
      separate.remove();
    }
  });

  it('disarms after interruptions, including a modal that closes before the next stroke', async () => {
    for (const interrupt of [
      () => window.dispatchEvent(new Event('blur')),
      () => document.dispatchEvent(new Event('visibilitychange')),
      () => editor().dispatchEvent(new MouseEvent('pointerdown', { bubbles: true })),
      () => editor().dispatchEvent(new Event('beforeinput', { bubbles: true })),
      () => editor().dispatchEvent(new Event('paste', { bubbles: true })),
      () => window.dispatchEvent(new StorageEvent('storage', { key: PREFS_STORAGE_KEY })),
      () => { editor().blur(); editor().focus(); },
      () => {
        const dialog = document.createElement('div');
        dialog.setAttribute('aria-modal', 'true');
        document.body.append(dialog);
        dialog.remove();
      },
    ]) {
      expect(await press('F2')).toBe(true);
      await act(async () => { interrupt(); });
      expect(hint()).toBeNull();
      expect(await press('F8')).toBe(false);
    }
    expect(dispatch).not.toHaveBeenCalled();
  });
});
