// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { App } from '../App';
import { saveWorkspaceDrafts } from '../lib/workspaceDrafts';
import { model, snapshot } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));

it.each([true, false])('refreshes the sidebar draft title after only the catalog changes, active=%s', async (active) => {
  const id = 'google/gemma-4-31b-it:free';
  const free = model({ id, provider: 'openrouter', input_cost_per_mtok: 0, output_cost_per_mtok: 0,
    pricing_unknown: false });
  const base = model();
  let data = snapshot({ models: [base, free],
    ...(active && { model_id: id, base_model_id: id, session: null, sessions: [] }) });
  const workspace = data.workspace_path;
  const choice = { agent: 'build', modelId: id, baselineModelId: base.id };
  saveWorkspaceDrafts({ entries: [{ workspace, text: 'Retain this draft', choice }] });
  invoke.mockReset().mockImplementation(async (command) => {
    switch (command) {
      case 'bootstrap': case 'restore_new_thread_selection': return data;
      case 'get_home_overview': return { workspace_path: workspace, projects: [], sessions: data.sessions };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'pending_questions': case 'pending_secret_requests': case 'list_projects': case 'list_empty_sessions':
        return [];
      default: throw new Error('Unexpected request ' + command);
    }
  });
  const host = document.body.appendChild(document.createElement('div'));
  const root = createRoot(host);
  const oldScroll = Element.prototype.scrollIntoView;
  const row = () => host.querySelector<HTMLButtonElement>('[data-testid="sidebar-new-thread-draft-row"]')!;
  const title = () => row().title;
  const expectModelOnce = (name: string) => {
    const label = `Retain this draft · Model: ${name} — New thread draft · demo`;
    expect(title()).toBe(`${label} · click to open the draft`);
    expect(row().getAttribute('aria-label')).toBe(label);
    expect(row().getAttribute('aria-description')).toBe('Open the draft');
    expect(row().getAttribute('aria-current')).toBe(active ? 'true' : null);
  };
  const now = vi.spyOn(Date, 'now');
  const refresh = async (models: typeof data.models) => {
    // Keep every other snapshot field, including the agent list, identical.
    data = { ...data, models };
    now.mockReturnValue(Date.now() + 2_000);
    await act(async () => { window.dispatchEvent(new Event('focus')); });
  };
  try {
    vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
    vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
    Element.prototype.scrollIntoView = vi.fn();
    await act(async () => root.render(createElement(App)));
    expect(title()).toContain('Model: Gemma 4 31B (free)');
    expectModelOnce('Gemma 4 31B (free)');
    await refresh([base, { ...free, output_cost_per_mtok: 3 }]);
    expect(title()).toContain('Model: Gemma 4 31B');
    expect(title()).not.toContain('(free)');
    expectModelOnce('Gemma 4 31B');
    await refresh([base, { ...free, release: { name: 'Chosen name', released: '2026-01-02' } }]);
    expect(title()).toContain('Model: Chosen name');
    expectModelOnce('Chosen name');
    await refresh([base]);
    expect(title()).toContain('Model: ' + id);
    expect(title()).toContain('Retain this draft');
    expectModelOnce(id);
    expect(invoke.mock.calls.some(([command]) => command === 'set_model' || command === 'send_prompt')).toBe(false);
  } finally {
    act(() => root.unmount());
    host.remove();
    now.mockRestore();
    localStorage.clear();
    Element.prototype.scrollIntoView = oldScroll;
    vi.unstubAllGlobals();
  }
});
