// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { SettingsOverview, WorkspaceSnapshot } from '../contract';
import { paletteSettings, searchSettings, settingsTarget } from '../lib/settingsSearch';
import { session, snapshot, SESSION_ID_2 } from './fixtures';

const host = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const overview: SettingsOverview = {
  config_path: 'config.toml', title_model: null, subagent_model: null, general_model: null,
  anthropic_thinking_titles: false, thinking_titles_blocked: false, mcp_app_views: false, mcp_app_views_blocked: false,
  auto_resume: true, local_artifacts: false, openai_decisions: false, decisions_blocked: false,
  format_on_edit: false, session_control: false, session_control_blocked: false,
  custom_agents: [], custom_agent_notices: [], custom_agent_rows: [], custom_commands: [],
  custom_command_notices: [], custom_skill_rows: [], custom_skill_notices: [],
  websearch_provider: 'auto', tavily_key_set: false, exa_key_set: false,
  permissions: [], mcp_servers: [],
};
let root: Root;
let container: HTMLElement;
let settings: SettingsOverview;
const originalScroll = Element.prototype.scrollIntoView;
const save = vi.fn();
const titles = 'Anthropic thinking titles';
const apps = 'MCP App previews';
const toggle = (label: string) =>
  container.querySelector<HTMLButtonElement>('button[aria-label="' + label + '"]')!;
const checked = (label: string) => toggle(label).getAttribute('aria-checked');
const note = (label: string) => document.getElementById(toggle(label).getAttribute('aria-describedby')!)!.textContent!;
const open = () => act(async () => {
  window.dispatchEvent(new KeyboardEvent('keydown', { key: ',', ctrlKey: true, cancelable: true }));
});
const click = (label: string) => act(async () => toggle(label).click());

beforeEach(() => {
  localStorage.clear();
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
  settings = { ...overview };
  save.mockReset();
  host.invoke.mockReset();
});

async function mount(overrides: Partial<WorkspaceSnapshot> = {}) {
  const displayed = snapshot(overrides);
  host.invoke.mockImplementation(async (name: string, args?: { enabled: boolean }) => {
    switch (name) {
      case 'bootstrap': return displayed;
      case 'get_settings_overview': return settings;
      case 'set_local_feature': return save(args);
      case 'get_home_overview': return { workspace_path: displayed.workspace_path, projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_empty_sessions':
      case 'list_projects':
      case 'pending_questions':
      case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected native request');
    }
  });
  await act(async () => root.render(createElement(App)));
  await open();
  await act(async () => { await vi.dynamicImportSettled(); });
}

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  Element.prototype.scrollIntoView = originalScroll;
  localStorage.clear();
  vi.unstubAllGlobals();
  expect(host.invoke.mock.calls.some(([name]) =>
    ['new_session', 'load_session', 'send_prompt', 'steer_prompt', 'cancel_turn', 'reply_permission',
      'set_openai_decisions', 'set_session_control', 'set_format_on_edit', 'set_local_artifacts', 'reload_workspace'].includes(name)
  )).toBe(false);
});

it('names both global choices and their limits with searchable, descriptive switches', async () => {
  await mount();
  for (const [label, term, keywords] of [
    [titles, 'anthropic_thinking_titles', 'progress adaptive effort'],
    [apps, 'mcp_app_views', 'trusted server previews'],
  ]) {
    expect(checked(label)).toBe('false');
    expect(toggle(label).disabled).toBe(false);
    expect(note(label)).toContain('across projects');
    expect(paletteSettings('settings ' + term)[0]).toMatchObject({ tab: 'preferences', label });
    expect(searchSettings(keywords).flat()[0]?.label).toBe(label);
    expect(settingsTarget(container, label)).toBe(toggle(label).closest('.settings-pref-row'));
  }
  for (const word of ['direct Anthropic', 'adaptive thinking', 'effort', 'beta', 'summaries']) {
    expect(note(titles)).toContain(word);
  }
  for (const word of ['desktop', 'trusted MCP', 'same server', 'network', 'tools']) expect(note(apps)).toContain(word);
  expect(searchSettings('MCP Apps').flat()[0]?.label).toBe(apps);
  expect(save).not.toHaveBeenCalled();
});

it.each([
  { label: titles, key: 'anthropic_thinking_titles', veto: 'thinking_titles_blocked', sibling: apps },
  { label: apps, key: 'mcp_app_views', veto: 'mcp_app_views_blocked', sibling: titles },
])('saves only $key under its reviewed workspace and honors vetoes', async ({ label, key, veto, sibling }) => {
  await mount();
  let finish!: (saved: SettingsOverview) => void;
  save.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
  await click(label);
  expect(save).toHaveBeenCalledExactlyOnceWith({
    workspacePath: snapshot().workspace_path, feature: key, enabled: true,
  });
  expect(checked(label)).toBe('false');
  for (const option of [titles, apps, 'Chat handoffs', 'OpenAI classifications', 'Local artifacts', 'Format on edit']) {
    expect(toggle(option).disabled).toBe(true);
    await click(option);
  }
  expect(save).toHaveBeenCalledTimes(1);
  await act(async () => finish({
    ...settings, local_artifacts: true, mcp_app_views: true, anthropic_thinking_titles: true, [veto]: true,
  }));
  expect(checked(label)).toBe('true');
  expect(note(label)).toContain('disabled in this project');
  expect(checked(sibling)).toBe('false');
  expect(checked('Local artifacts')).toBe('false');
  save.mockResolvedValueOnce(settings);
  await click(label);
  expect(save).toHaveBeenLastCalledWith({
    workspacePath: snapshot().workspace_path, feature: key, enabled: false,
  });
  expect(checked(label)).toBe('false');
  expect(note(label)).not.toContain('disabled in this project');
});

it('retains a saved choice on errors or incomplete replies and never exposes native details', async () => {
  settings.mcp_app_views = true;
  await mount();
  save.mockRejectedValueOnce(new Error('private config data'))
    .mockResolvedValueOnce({ ...overview, mcp_app_views_blocked: undefined })
    .mockResolvedValueOnce({ ...overview, mcp_app_views_blocked: true })
    .mockResolvedValueOnce(settings)
    .mockResolvedValueOnce(overview);
  for (let attempt = 0; attempt < 4; attempt++) {
    await click(apps);
    expect(checked(apps)).toBe('true');
    expect(container.textContent).toContain('Could not save MCP App previews');
    expect(container.textContent).not.toContain('private config data');
  }
  await click(apps);
  expect(checked(apps)).toBe('false');
  expect(container.textContent).not.toContain('Could not save');
});

it('rechecks effective project state if the settings overview changes during a save', async () => {
  await mount();
  let finish!: (saved: SettingsOverview) => void;
  save.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
  await click(titles);
  settings = { ...overview, anthropic_thinking_titles: true };
  await open();
  await act(async () => finish({ ...settings, thinking_titles_blocked: true }));
  expect(checked(titles)).toBe('true');
  expect(note(titles)).not.toContain('disabled in this project');
});

it.each(['missing', 'partial', 'malformed', 'running', 'background'])('keeps unavailable switches inert for %s state', async (state) => {
  if (state === 'missing') {
    delete settings.anthropic_thinking_titles;
    delete settings.mcp_app_views;
  }
  if (state === 'partial') {
    delete settings.mcp_app_views_blocked;
    delete settings.thinking_titles_blocked;
  }
  if (state === 'malformed') {
    settings.thinking_titles_blocked = true;
    settings.mcp_app_views_blocked = true;
  }
  await mount(state === 'background' ? {
    sessions: [session(), session({ id: SESSION_ID_2 })],
    running_session_ids: [SESSION_ID_2], running_session_id: SESSION_ID_2,
  } : { busy: state === 'running' });
  for (const label of [titles, apps]) {
    expect(toggle(label).disabled).toBe(true);
    await click(label);
  }
  expect(save).not.toHaveBeenCalled();
});

it.each([false, true])('restores disabled switch focus only before another action (intervening action %s)', async (moved) => {
  await mount();
  let finish!: (saved: SettingsOverview) => void;
  save.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
  const button = toggle(apps);
  button.focus();
  await click(apps);
  expect(button.disabled).toBe(true);
  button.blur();
  if (moved) {
    const panel = container.querySelector<HTMLElement>('.settings-tab-panel')!;
    panel.focus();
    panel.blur();
  }
  await act(async () => finish({ ...settings, mcp_app_views: true }));
  expect(button.disabled).toBe(false);
  expect(document.activeElement).toBe(moved ? document.body : button);
});
