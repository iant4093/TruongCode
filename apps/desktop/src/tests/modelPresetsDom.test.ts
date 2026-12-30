// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { App } from '../App';
import { PREFS_STORAGE_KEY } from '../lib/preferences';
import { model, session, snapshot } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));

it('uses the confirmed catalog for the preset toast, current title and next picker visit', async () => {
  const id = 'google/gemma-4-31b-it:free';
  const provider = 'openrouter';
  const free = model({ id, provider, input_cost_per_mtok: 0, output_cost_per_mtok: 0, pricing_unknown: false });
  const paid = { ...free, output_cost_per_mtok: 3 };
  const initial = snapshot({ models: [model(), free] });
  const accepted = snapshot({ models: [model(), paid], model_id: id, base_model_id: id, session: session({ model_id: id }) });
  const presets = [
    { slot: 1, modelId: id, provider, effort: null },
    { slot: 2, modelId: 'openrouter/free', provider, effort: null },
  ];
  invoke.mockImplementation(async (command) => {
    switch (command) {
      case 'bootstrap': return initial;
      case 'set_model': return accepted;
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'pending_questions': case 'pending_secret_requests': case 'list_projects': case 'list_empty_sessions':
        return [];
      default: throw new Error('Unexpected request ' + command);
    }
  });
  const oldScroll = Element.prototype.scrollIntoView;
  const host = document.body.appendChild(document.createElement('div'));
  const root = createRoot(host);
  const get = (selector: string) => host.querySelector<HTMLButtonElement>(selector)!;
  const click = (selector: string) => act(async () => get(selector).click());
  const open = async () => {
    await click('.composer-model-trigger');
    await click('.model-picker-action');
  };
  const slot = '[data-preset-slot="1"] .preset-use';
  const missing = '[data-preset-slot="2"] .preset-use';
  try {
    vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
    vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
    Element.prototype.scrollIntoView = vi.fn();
    localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ modelPresets: presets }));
    await act(async () => root.render(createElement(App)));
    await open();
    expect(get(slot).getAttribute('aria-label')).toBe('Use preset 1 · Gemma 4 31B (free) · default');
    expect(get(missing).disabled).toBe(true);
    expect(get(missing).getAttribute('aria-label')).toBe('Use preset 2 · openrouter/free · default');
    await click(slot);
    const confirmed = 'Gemma 4 31B · ' + id + ' · default';
    expect(get('.toast-stack').textContent).toContain('Preset 1 · ' + confirmed);
    await open();
    expect(get('.preset-current').title).toBe('OpenRouter / ' + confirmed);
    expect(get(slot).getAttribute('aria-label')).toBe('Use preset 1 · ' + confirmed);
    expect(get(slot).title).toBe(id);
    expect(invoke.mock.calls.filter(([command]) => command === 'set_model')).toHaveLength(1);
  } finally {
    act(() => root.unmount());
    host.remove();
    localStorage.clear();
    Element.prototype.scrollIntoView = oldScroll;
    vi.unstubAllGlobals();
  }
});
