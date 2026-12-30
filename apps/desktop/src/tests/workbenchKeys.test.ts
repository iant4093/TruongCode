// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { PREFS_STORAGE_KEY } from '../lib/preferences';
import { model, session, snapshot } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));

it('keeps printable keyboard layout text in the macOS prompt while preserving Option presets', async () => {
  const target = model({ id: 'another-model' });
  const models = [model(), target];
  const modelPresets = [2, 5].map(slot => ({ slot, modelId: target.id, provider: target.provider, effort: null }));
  invoke.mockImplementation(async (command: string) => {
    switch (command) {
      case 'bootstrap': return snapshot({ models });
      case 'set_model': return snapshot({
        models, model_id: target.id, base_model_id: target.id, session: session({ model_id: target.id }),
      });
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'pending_questions': case 'pending_secret_requests': case 'list_projects': case 'list_empty_sessions':
        return [];
      default: throw new Error('Unexpected request ' + command);
    }
  });
  const host = document.body.appendChild(document.createElement('div'));
  const root = createRoot(host);
  const ua = vi.spyOn(navigator, 'userAgent', 'get').mockReturnValue('Macintosh');
  try {
    vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
    vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
    localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ modelPresets }));
    // The workbench chooses its platform when the module loads.
    const { App } = await import('../App');
    await act(async () => root.render(createElement(App)));
    const field = host.querySelector<HTMLTextAreaElement>('.composer-input')!;
    const press = async (key: string, code: string) => {
      const event = new KeyboardEvent('keydown', { key, code, bubbles: true, cancelable: true, altKey: true });
      await act(async () => { field.focus(); field.dispatchEvent(event); });
      return event.defaultPrevented;
    };
    expect(await press('@', 'Digit2')).toBe(false);
    expect(await press('[', 'Digit5')).toBe(false);
    expect(document.activeElement).toBe(field);
    expect(invoke.mock.calls.some(([cmd]) => cmd === 'set_model')).toBe(false);
    expect(await press('™', 'Digit2')).toBe(true);
    expect(invoke.mock.calls.filter(([cmd]) => cmd === 'set_model')).toHaveLength(1);
  } finally {
    act(() => root.unmount());
    host.remove();
    localStorage.clear();
    ua.mockRestore();
    vi.unstubAllGlobals();
  }
});
