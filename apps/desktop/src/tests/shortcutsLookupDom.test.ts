// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { App } from '../App';
import { setFieldValue } from '../lib/fieldEdit';
import { loadPreferences } from '../lib/preferences';
import { snapshot } from './fixtures';

const host = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

it('reveals filtered shortcuts from Settings and the switcher and never launches a looked-up action', async () => {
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
  };
  const filter = '[aria-label="Filter keyboard shortcuts"]';
  const leader = '[data-shortcut-row="terminalLeader"]';
  try {
    await act(async () => root.render(createElement(App)));
    await viaPalette();
    expect(get('#settings-tab-shortcuts').getAttribute('aria-selected')).toBe('true');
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
  } finally {
    act(() => root.unmount());
    container.remove();
    Element.prototype.scrollIntoView = beforeScroll;
    localStorage.clear();
    vi.unstubAllGlobals();
  }
});
