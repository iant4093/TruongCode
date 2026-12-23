// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { App } from '../App';
import { setFieldValue } from '../lib/fieldEdit';
import { loadPreferences, PREFS_STORAGE_KEY } from '../lib/preferences';
import { snapshot } from './fixtures';

const host = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

async function withShortcuts(check: (controls: {
  get: (selector: string) => HTMLElement;
  key: (target: EventTarget, key: string, ctrlKey?: boolean) => PromiseLike<void>;
  type: (selector: string, text: string) => PromiseLike<void>;
  viaPalette: () => Promise<void>;
}) => Promise<void>, beforeReveal?: () => void) {
  const displayed = snapshot();
  const beforeScroll = Element.prototype.scrollIntoView;
  const container = document.createElement('div');
  document.body.appendChild(container);
  const root = createRoot(container);
  Element.prototype.scrollIntoView = vi.fn();
  vi.stubGlobal('matchMedia', () => ({
    matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn(),
  }));
  host.invoke.mockImplementation(async (name: string) => {
    switch (name) {
      case 'bootstrap': return displayed;
      case 'get_home_overview': return { workspace_path: displayed.workspace_path, projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_empty_sessions':
      case 'list_projects':
      case 'pending_questions':
      case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected native request ' + name);
    }
  });
  const get = (selector: string) => container.querySelector<HTMLElement>(selector)!;
  const key = (target: EventTarget, key: string, ctrlKey = false) => act(async () => {
    target.dispatchEvent(new KeyboardEvent('keydown', { key, ctrlKey, bubbles: true, cancelable: true }));
  });
  const type = (selector: string, text: string) => act(async () => {
    const input = get(selector) as HTMLInputElement;
    input.focus();
    setFieldValue(input, text, text.length);
  });
  const viaPalette = async () => {
    await key(window, 'o', true);
    await type('.palette-search-input', 'terminal leader');
    await act(async () => get('.palette-setting-row[aria-label="Terminal leader"]').click());
    await act(async () => { await vi.dynamicImportSettled(); });
  };
  try {
    await act(async () => root.render(createElement(App)));
    beforeReveal?.();
    await viaPalette();
    expect(get('#settings-tab-shortcuts').getAttribute('aria-selected')).toBe('true');
    await check({ get, key, type, viaPalette });
  } finally {
    act(() => root.unmount());
    container.remove();
    Element.prototype.scrollIntoView = beforeScroll;
    localStorage.clear();
    vi.unstubAllGlobals();
  }
}

it('reveals filtered shortcuts from Settings and the switcher and never launches a looked-up action', async () => {
  await withShortcuts(async ({ get, key, type, viaPalette }) => {
    const filter = '[aria-label="Filter keyboard shortcuts"]';
    const leader = '[data-shortcut-row="terminalLeader"]';
    await act(async () => get('[aria-label="Find by key"]').click());
    await key(get(filter), 'k', true);
    await act(async () => {
      get(filter).dispatchEvent(new KeyboardEvent('keydown', {
        key: 'k', ctrlKey: true, repeat: true, bubbles: true, cancelable: true,
      }));
    });
    expect(get('.palette-search-input')).toBeNull();
    expect(get('[data-shortcut-row="commandPalette"]')).not.toBeNull();
    expect(get(leader)).toBeNull();
    for (const via of ['header', 'palette']) {
      await type(filter, 'no-such-shortcut');
      expect(get(leader)).toBeNull();
      if (via === 'header') {
        await type('#settings-search-input', 'terminal leader');
        await key(get('#settings-search-input'), 'Enter');
      } else {
        await viaPalette();
      }
      await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
      expect((get(filter) as HTMLInputElement).value).toBe('');
      expect(get(leader)?.classList.contains('settings-search-highlight')).toBe(true);
    }
    expect(loadPreferences().keymapOverrides).toEqual({});
    expect(host.invoke.mock.calls.some(([command]) =>
      ['send_prompt', 'terminal_open', 'reply_permission', 'terminal_write'].includes(command))).toBe(false);
  });
});

it.each(['before key', 'before repeat'])('keeps shortcut capture when the search frame arrives %s', async (timing) => {
  const frames = new Map<number, FrameRequestCallback>();
  let serial = 0;
  await withShortcuts(async ({ get, key }) => {
    const input = get('[aria-label="Filter keyboard shortcuts"]');
    await act(async () => get('[aria-label="Find by key"]').click());
    expect(document.activeElement).toBe(input);
    if (timing === 'before repeat') await key(input, 'k', true);
    expect(frames.size).toBeGreaterThan(0);
    await act(async () => {
      for (const [id, frame] of [...frames]) {
        if (frames.delete(id)) frame(performance.now());
      }
    });
    expect(document.activeElement).toBe(input);
    await act(async () => {
      input.dispatchEvent(new KeyboardEvent('keydown', {
        key: 'k', ctrlKey: true, repeat: timing === 'before repeat', bubbles: true, cancelable: true,
      }));
    });
    expect(get('.palette-search-input')).toBeNull();
    expect(get('[data-shortcut-row="commandPalette"]')).not.toBeNull();
    expect(get('[data-shortcut-row="terminalLeader"]')).toBeNull();
  }, () => {
    vi.stubGlobal('requestAnimationFrame', (fn: FrameRequestCallback) => {
      frames.set(++serial, fn);
      return serial;
    });
    vi.stubGlobal('cancelAnimationFrame', (id: number) => frames.delete(id));
  });
});

it('records ordered keys only after Save, searches prefixes and resets one alternative at a time', async () => {
  await withShortcuts(async ({ get, key, type }) => {
    const click = (selector: string) => act(async () => get(selector).click());
    const begin = '[data-shortcut-sequence="quickOpen"]';
    const save = '[data-sequence-save="quickOpen"]';
    const captured = '[data-sequence-strokes="quickOpen"]';
    for (const id of ['toggleAutoAccept', 'archiveSession', 'toggleBrowser', 'composerSend', 'terminalLeader']) {
      expect(get('[data-shortcut-sequence="' + id + '"]')).toBeNull();
    }
    await click(begin);
    await key(window, 'F2');
    expect(get(save).hasAttribute('disabled')).toBe(true);
    await key(window, 'F3');
    await key(window, 'F4');
    await key(window, 'Backspace');
    expect(get(captured).textContent).toBe('F2F3');
    expect(loadPreferences().keymapOverrides).toEqual({});
    await key(window, 'Enter');
    expect(loadPreferences().keymapOverrides).toEqual({ quickOpen: ['Mod+P', 'F2 F3'] });
    expect(get('[data-shortcut-keycap="quickOpen:1"]').textContent).toBe('F2 F3');
    const filter = '[aria-label="Filter keyboard shortcuts"]';
    await type(filter, 'F2 F3');
    expect(get(begin)).not.toBeNull();
    expect(get('[data-shortcut-row="commandPalette"]')).toBeNull();
    await type(filter, '');
    await click('[aria-label="Find by key"]');
    await key(get(filter), 'F2');
    expect(get(begin)).not.toBeNull();
    expect(get('[aria-label="Find by key"]').getAttribute('aria-pressed')).toBe('true');
    await key(get(filter), 'F3');
    expect((get(filter) as HTMLInputElement).value).toBe('F2 F3');
    expect(get('[aria-label="Find by key"]').getAttribute('aria-pressed')).toBe('false');
    expect(get(begin)).not.toBeNull();
    await key(get(filter), 'Escape');
    await click('[data-shortcut-keycap="quickOpen:1"]');
    await key(window, 'F4');
    await key(window, 'F8');
    await key(window, 'Escape');
    expect(loadPreferences().keymapOverrides.quickOpen).toEqual(['Mod+P', 'F2 F3']);
    await click('[data-shortcut-keycap="quickOpen:1"]');
    await key(window, 'F3');
    await key(window, 'F8');
    await click(save);
    expect(loadPreferences().keymapOverrides.quickOpen).toEqual(['Mod+P', 'F3 F8']);
    await click('[data-shortcut-remove="quickOpen:1"]');
    expect(loadPreferences().keymapOverrides).toEqual({});
    await click(begin);
    await key(window, 'F2');
    await key(window, 'F8');
    await click(save);
    await click('[data-shortcut-reset="quickOpen"]');
    expect(loadPreferences().keymapOverrides).toEqual({});
  });
});

it('requires a deliberate transfer for exact matches and never offers one for an ambiguous prefix', async () => {
  await withShortcuts(async ({ get, key }) => {
    const click = (selector: string) => act(async () => get(selector).click());
    const move = '[data-shortcut-move="toggleFiles"]';
    await click('[data-shortcut-sequence="quickOpen"]');
    await key(window, 'F2');
    await key(window, 'F8');
    await key(window, 'Enter');
    const before = loadPreferences().keymapOverrides;
    await click('[data-shortcut-sequence="toggleFiles"]');
    await key(window, 'F2');
    await key(window, 'F8');
    await key(window, 'F3');
    await key(window, 'Enter');
    expect(get(move)).toBeNull();
    expect(get('[data-shortcut-error="toggleFiles"]').textContent).toContain('Quick Open');
    await key(window, 'Backspace');
    await key(window, 'Enter');
    await key(window, 'Enter');
    expect(loadPreferences().keymapOverrides).toEqual(before);
    await click(move);
    expect(loadPreferences().keymapOverrides.quickOpen).toBeUndefined();
    expect(loadPreferences().keymapOverrides.toggleFiles?.at(-1)).toBe('F2 F8');
    await click('[data-shortcut-reset-all]');
    expect(loadPreferences().keymapOverrides).toEqual({});
  });
});

it('disarms sequence recording on composition, blur and focus changes and refuses stale changes', async () => {
  await withShortcuts(async ({ get, key }) => {
    const begin = '[data-shortcut-sequence="quickOpen"]';
    for (const stop of [
      () => window.dispatchEvent(new Event('blur')),
      () => window.dispatchEvent(new CompositionEvent('compositionstart')),
      () => get('#settings-search-input').focus(),
    ]) {
      await act(async () => { get(begin).focus(); get(begin).click(); });
      await key(window, 'F3');
      await act(async () => { stop(); });
      expect(get(begin)).not.toBeNull();
      expect(loadPreferences().keymapOverrides).toEqual({});
    }
    await act(async () => get(begin).click());
    await key(window, 'c', true);
    expect(get('[data-shortcut-error="quickOpen"]').textContent).toContain('editing');
    await key(window, 'F2');
    await key(window, 'F3');
    const newer = { ...loadPreferences(), keymapOverrides: { commandPalette: [] } };
    localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify(newer));
    await key(window, 'Enter');
    expect(get('[data-shortcut-error="quickOpen"]').textContent).toContain('Shortcuts changed');
    expect(loadPreferences()).toEqual(newer);
  });
});

it('dispatches a reviewed workbench sequence once and leaves interruption keys with the composer', async () => {
  await withShortcuts(async ({ get, key, type }) => {
    await act(async () => get('[data-shortcut-sequence="commandPalette"]').click());
    const row = get('[data-shortcut-row="commandPalette"]');
    expect(document.activeElement).toBe(row);
    await act(async () => { await new Promise(requestAnimationFrame); });
    expect(document.activeElement).toBe(row);
    await key(row, 'F3');
    await key(row, 'F9');
    expect(get('[data-sequence-strokes="commandPalette"]').textContent).toBe('F3F9');
    await key(row, 'Enter');
    const saved = loadPreferences();
    expect(saved.keymapOverrides.commandPalette?.at(-1)).toBe('F3 F9');
    await act(async () => get('.settings-back-link').click());
    await type('.composer-input', 'An unsent prompt');
    const field = get('.composer-input') as HTMLTextAreaElement;
    field.setSelectionRange(3, 8);
    await key(field, 'F3');
    expect(get('.shortcut-sequence-hint')?.textContent).toContain('Command palette');
    await key(field, 'Escape');
    expect(get('.shortcut-sequence-hint')).toBeNull();
    expect([field.selectionStart, field.selectionEnd]).toEqual([3, 8]);
    await key(field, 'F3');
    const printable = new KeyboardEvent('keydown', { key: 'k', bubbles: true, cancelable: true });
    await act(async () => { field.dispatchEvent(printable); });
    expect(printable.defaultPrevented).toBe(false);
    await key(field, 'F9');
    expect(get('.palette-search-input')).toBeNull();
    await key(field, 'F3');
    await key(field, 'F9');
    expect(get('.palette-search-input')).not.toBeNull();
    expect(get('.shortcut-sequence-hint')).toBeNull();
    await key(get('.palette-search-input'), 'Escape');
    expect(field.value).toBe('An unsent prompt');
    expect(loadPreferences()).toEqual(saved);
    expect(host.invoke.mock.calls.some(([name]) => [
      'reply_permission', 'set_permission', 'send_prompt', 'cancel_turn', 'run_session_shell',
    ].includes(name))).toBe(false);
  });
});

it.each(['saved', 'full', 'changed'])('persists an entire shortcut move only when safe (%s)', async (scenario) => {
  await withShortcuts(async ({ get, key }) => {
    await act(async () => get('[data-shortcut-edit="quickOpen"]').click());
    await key(window, 'k', true);
    expect(get('[data-shortcut-move="quickOpen"]')).not.toBeNull();
    expect(loadPreferences().keymapOverrides).toEqual({});
    const current = JSON.parse(localStorage.getItem(PREFS_STORAGE_KEY) ?? '{}');
    const overrides = scenario === 'changed' ? { commandPalette: ['F8'] } : {};
    localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ ...current, zoom: 110, keymapOverrides: overrides }));
    const original = Storage.prototype.setItem;
    const writes = vi.spyOn(Storage.prototype, 'setItem').mockImplementation(function (
      this: Storage, name: string, value: string,
    ) {
      if (scenario === 'full' && name === PREFS_STORAGE_KEY) throw new Error('storage-error-private');
      original.call(this, name, value);
    });
    try {
      await act(async () => get('[data-shortcut-move="quickOpen"]').click());
      const saved = loadPreferences();
      expect(saved.zoom).toBe(110);
      const moves = writes.mock.calls.filter(([name]) => name === PREFS_STORAGE_KEY);
      expect(moves).toHaveLength(scenario === 'changed' ? 0 : 1);
      if (scenario === 'saved') {
        expect(saved.keymapOverrides).toEqual({ commandPalette: ['Mod+Shift+P'], quickOpen: ['Mod+K'] });
        expect(get('[data-shortcut-keycap="quickOpen:0"]').textContent).toBe('Ctrl+K');
        expect(get('[data-shortcut-keycap="commandPalette:0"]').textContent).toBe('Ctrl+Shift+P');
      } else {
        expect(saved.keymapOverrides).toEqual(overrides);
        expect(get('[data-shortcut-keycap="quickOpen:0"]').textContent).toBe('Ctrl+P');
        expect(get('[data-shortcut-keycap="commandPalette:0"]').textContent).toBe('Ctrl+K');
        expect(get('[data-shortcut-error="quickOpen"]').textContent).toContain(
          scenario === 'changed' ? 'Shortcuts changed' : 'Could not save shortcuts');
        expect(document.body.textContent).not.toContain('storage-error-private');
      }
    } finally {
      writes.mockRestore();
    }
  });
});
