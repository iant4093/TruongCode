// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { SettingsOverview, WorkspaceSnapshot } from '../contract';
import { paletteSettings, searchSettings } from '../lib/settingsSearch';
import { session, snapshot, SESSION_ID_2 } from './fixtures';

const host = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const overview: SettingsOverview = {
  config_path: 'config.toml', title_model: null, subagent_model: null, general_model: null,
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
const toggle = (label = 'Chat handoffs') =>
  container.querySelector<HTMLButtonElement>('button[aria-label="' + label + '"]')!;
const checked = () => toggle().getAttribute('aria-checked');
const open = () => act(async () => {
  window.dispatchEvent(new KeyboardEvent('keydown', { key: ',', ctrlKey: true, cancelable: true }));
});
const click = (label?: string) => act(async () => toggle(label).click());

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
      case 'set_session_control': return save(args);
      case 'set_openai_decisions': return { ...settings, openai_decisions: args?.enabled };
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
    ['new_session', 'load_session', 'send_prompt', 'steer_prompt', 'cancel_turn', 'reply_permission'].includes(name)
  )).toBe(false);
});

it('makes the global opt-in and per-action consequences discoverable before saving', async () => {
  await mount();
  expect(checked()).toBe('false');
  expect(toggle().disabled).toBe(false);
  const description = document.getElementById(toggle().getAttribute('aria-describedby')!)!.textContent;
  for (const phrase of ['across projects', 'desktop chats in the same workspace',
    'confirm each new chat, prompt, steering message or interruption', 'even with Accept all',
    'Chat renames also require your approval', 'review both titles', 'model charges', 'stop running jobs',
    'review each managed worktree list before sharing it with the agent', 'each worktree before creation',
    'keeps your chat open', 'skips hooks and startup scripts', 'Removal stays manual',
    'Moves to managed worktrees require desktop approval', 'confirm each removal of a clean, unused checkout', 'branch and commits stay',
  ]) expect(description).toContain(phrase);
  expect(description).not.toContain('This project has disabled');
  expect(paletteSettings('settings session_control')[0]).toMatchObject({ tab: 'preferences', label: 'Chat handoffs' });
  expect(searchSettings('steer interrupt').flat()[0]?.label).toBe('Chat handoffs');
  expect(paletteSettings('settings rename chat')[0]).toMatchObject({ tab: 'preferences', label: 'Chat handoffs' });
  expect(searchSettings('title changes').flat()[0]?.label).toBe('Chat handoffs');
  for (const term of ['worktree_list', 'worktree_create', 'worktree_remove', 'managed checkout', 'git branch confirmation']) {
    expect(searchSettings(term).flat()).toContainEqual(expect.objectContaining({ tab: 'preferences', label: 'Chat handoffs' }));
  }
  expect(paletteSettings('settings managed worktrees')[0]).toMatchObject({ tab: 'preferences', label: 'Chat handoffs' });
  expect(save).not.toHaveBeenCalled();
});

it('prevents concurrent saves and preserves the prior switch on rejected or mismatched responses', async () => {
  await mount();
  let fail!: (reason: Error) => void;
  save.mockReturnValueOnce(new Promise((_, reject) => { fail = reject; }))
    .mockResolvedValueOnce(overview)
    .mockResolvedValueOnce({ ...overview, session_control: true, session_control_blocked: true, local_artifacts: true })
    .mockResolvedValueOnce(overview);
  await click();
  expect(save).toHaveBeenCalledExactlyOnceWith({ enabled: true });
  expect(checked()).toBe('false');
  for (const label of ['Chat handoffs', 'OpenAI classifications', 'Format on edit', 'Local artifacts']) {
    expect(toggle(label).disabled).toBe(true);
    await click(label);
  }
  expect(save).toHaveBeenCalledTimes(1);
  await act(async () => fail(new Error('private host details')));
  expect(container.textContent).toContain('Could not save chat handoffs.');
  expect(container.textContent).not.toContain('private host details');
  expect(checked()).toBe('false');
  expect(toggle().disabled).toBe(false);
  await click();
  expect(checked()).toBe('false');
  expect(container.textContent).toContain('Could not save chat handoffs.');
  await click();
  expect(checked()).toBe('true');
  expect(toggle('Local artifacts').getAttribute('aria-checked')).toBe('false');
  expect(container.textContent).not.toContain('Could not save chat handoffs.');
  expect(container.textContent).toContain('This project has disabled chat handoffs.');
  await click('OpenAI classifications');
  expect(host.invoke).toHaveBeenCalledWith('set_openai_decisions', { enabled: true });
  expect(toggle('OpenAI classifications').getAttribute('aria-checked')).toBe('true');
  expect(checked()).toBe('true');
  await click();
  expect(save).toHaveBeenLastCalledWith({ enabled: false });
  expect(checked()).toBe('false');
  expect(container.textContent).not.toContain('This project has disabled chat handoffs.');
});

it('refreshes after a concurrent settings reload instead of applying a stale project veto', async () => {
  await mount();
  let finish!: (saved: SettingsOverview) => void;
  save.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
  await click();
  settings = { ...overview, session_control: true };
  await open();
  await act(async () => finish({ ...settings, session_control_blocked: true }));
  expect(checked()).toBe('true');
  expect(toggle().disabled).toBe(false);
  expect(container.textContent).not.toContain('This project has disabled chat handoffs.');
});

it.each(['legacy', 'partial', 'busy'])('disables chat handoffs while unavailable (%s)', async (condition) => {
  if (condition === 'legacy') delete settings.session_control;
  if (condition !== 'busy') delete settings.session_control_blocked;
  await mount(condition === 'busy' ? {
    sessions: [session(), session({ id: SESSION_ID_2 })],
    running_session_ids: [SESSION_ID_2], running_session_id: SESSION_ID_2,
  } : {});
  expect(toggle().disabled).toBe(true);
  await click();
  expect(save).not.toHaveBeenCalled();
});
