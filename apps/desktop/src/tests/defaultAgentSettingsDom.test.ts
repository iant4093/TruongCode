// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { NewChatAgentSettings, SettingsOverview, WorkspaceSnapshot } from '../contract';
import { setFieldValue } from '../lib/fieldEdit';
import { PREFS_STORAGE_KEY } from '../lib/preferences';
import { defaultAgentReview } from '../lib/settings';
import { paletteSettings, searchSettings, settingsTarget } from '../lib/settingsSearch';
import { SESSION_ID, SESSION_ID_2, session, snapshot } from './fixtures';

const host = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));

const workspace = '/work/demo';
const review: NewChatAgentSettings = {
  workspace_path: workspace, revision: 'eef8019d-9baf-49f3-9251-b3bbd88ccc71', selected: 'build',
  choices: [{ id: 'build', model_id: null }, { id: 'plan', model_id: 'claude-sonnet-4-5' },
    { id: 'team_writer-2', model_id: 'local/another' }],
};
const receipt = (selected: string | null): NewChatAgentSettings =>
  ({ ...review, selected, revision: 'da2c7629-59e0-48d2-8371-7fd7912e03a0' });
const overview = (new_chat_agent?: NewChatAgentSettings): SettingsOverview => ({
  config_path: 'config.toml', new_chat_agent, title_model: null, general_model: null, subagent_model: null,
  auto_resume: true, websearch_provider: 'auto', tavily_key_set: false, exa_key_set: false,
  custom_agent_rows: [], custom_agents: [], custom_agent_notices: [], permissions: [], mcp_servers: [],
  custom_commands: [], custom_command_notices: [], custom_skill_rows: [], custom_skill_notices: [],
});
const scroll = Element.prototype.scrollIntoView;
let root: Root;
let container: HTMLElement;
let settings: SettingsOverview;
let displayed: WorkspaceSnapshot;
const save = vi.fn();
const query = <T extends HTMLElement = HTMLElement>(selector: string) => container.querySelector<T>(selector)!;
const picker = () => query<HTMLSelectElement>('#new-chat-agent');
const button = () => query<HTMLButtonElement>('[data-default-agent] button');
const draft = () => query<HTMLTextAreaElement>('.composer-input');
const status = () => query('#new-chat-agent-status').textContent;
const open = async (edit = false) => {
  await act(async () => root.render(createElement(App)));
  if (edit) await act(async () => setFieldValue(draft(), 'Keep my prompt', 8));
  await act(async () => { window.dispatchEvent(new KeyboardEvent('keydown', {
    key: ',', ctrlKey: true, cancelable: true,
  })); });
  await act(async () => { await vi.dynamicImportSettled(); });
  await act(async () => query('#settings-tab-agents').click());
};
const choose = (id: string) => act(async () => {
  picker().value = id;
  picker().dispatchEvent(new Event('change', { bubbles: true }));
});
const apply = () => act(async () => button().click());

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  Element.prototype.scrollIntoView = vi.fn();
  localStorage.clear();
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
  const current = session({ mode: 'plan' });
  displayed = snapshot({ mode: 'plan', session: current, sessions: [current] });
  settings = overview(review);
  save.mockReset();
  host.invoke.mockReset().mockImplementation(async (cmd, args) => {
    switch (cmd) {
      case 'bootstrap': return displayed;
      case 'get_settings_overview': return settings;
      case 'set_default_agent': return save(args);
      case 'get_home_overview': return { workspace_path: displayed.workspace_path, projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_empty_sessions': case 'list_projects':
      case 'pending_questions': case 'pending_secret_requests': return [];
      default: throw Error('Unexpected command');
    }
  });
});
afterEach(() => {
  act(() => root.unmount());
  container.remove();
  Element.prototype.scrollIntoView = scroll;
  localStorage.clear();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  expect(host.invoke.mock.calls.map(([cmd]) => cmd).filter(cmd =>
    ['set_agent', 'set_model', 'new_session', 'send_prompt', 'load_session', 'reload_workspace',
      'save_custom_agent', 'delete_custom_agent'].includes(cmd))).toEqual([]);
});

it.each([
  ['agent', '#agent-prompt'],
  ['command', '#command-template'],
  ['skill', '#skill-body'],
])('keeps the %s draft and native editing owner during shell shortcuts', async (kind, selector) => {
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ keymapOverrides: { nextTab: ['F2'] } }));
  await open(true);
  if (kind !== 'agent') await act(async () => query(`#settings-tab-${kind}s`).click());
  const create = Array.from(container.querySelectorAll('button')).find(b => b.textContent?.trim() === 'New ' + kind)!;
  await act(async () => create.click());
  const field = query<HTMLTextAreaElement>(selector);
  const value = 'An unsent draft\nincluding a second line';
  act(() => setFieldValue(field, value, value.length));
  field.focus();
  field.setSelectionRange(3, 11, 'backward');
  const press = async (key: string, options: KeyboardEventInit = {}) => {
    const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...options });
    await act(async () => { document.activeElement!.dispatchEvent(event); });
    return event.defaultPrevented;
  };
  for (const key of ['a', 'c', 'v', 'x', 'y', 'z', 'ArrowLeft', 'ArrowRight', 'f']) {
    expect(await press(key, { ctrlKey: true })).toBe(false);
  }
  expect(await press('Tab', { ctrlKey: true, isComposing: true })).toBe(false);
  expect(await press('Tab', { ctrlKey: true, keyCode: 229 })).toBe(false);
  for (const key of ['Tab', 'r', 'w', 'p', 'b', 'k', '1']) expect(await press(key, { ctrlKey: true })).toBe(true);
  expect(await press('Tab', { ctrlKey: true, shiftKey: true })).toBe(true);
  await press('ArrowLeft', { ctrlKey: true, altKey: true });
  await press('F2');
  await press(',', { ctrlKey: true });
  expect(field.isConnected).toBe(true);
  expect(document.activeElement).toBe(field);
  expect([field.value, field.selectionStart, field.selectionEnd, field.selectionDirection])
    .toEqual([value, 3, 11, 'backward']);
  expect(document.querySelector('.palette-panel')).toBeNull();
  expect(await press('Escape')).toBe(true);
  expect(field.isConnected).toBe(false);
  expect(await press('F2')).toBe(true);
  expect(draft().value).toBe('Keep my prompt');
  expect(host.invoke.mock.calls.filter(([id]) => /^(save|delete)_custom_(agent|command|skill)$/.test(id))).toEqual([]);
});

it('shows a qualified agent route and effort without changing the new-chat choice', async () => {
  settings = overview({ ...review, choices: [
    ...review.choices, { id: 'qualified', model_id: 'anthropic/claude-sonnet-4-5#X_HIGH' },
  ] });
  await open();
  await choose('qualified');
  expect(status()).toContain('Anthropic / Claude Sonnet 4.5 · XHigh');
  expect(save).not.toHaveBeenCalled();
});

it('saves a single exact choice without replacing the live Plan draft', async () => {
  await open(true);
  const label = 'Default agent for new chats';
  expect(searchSettings('default agent').flat()[0]).toMatchObject({ tab: 'agents', label });
  expect(paletteSettings('settings default agent')[0]).toMatchObject({ tab: 'agents', label });
  expect(settingsTarget(container, label)).toBe(query('[data-default-agent] label'));
  expect(Array.from(picker().options, o => o.text)).toEqual(['Build', 'Plan', 'team_writer-2']);
  expect(picker().value).toBe('build');
  expect(button().disabled).toBe(true);
  await choose('plan');
  expect(status()).toMatch(/Sonnet/i);
  expect(query('[data-default-agent]').textContent).toContain('Plan is read-only');
  await choose('team_writer-2');
  expect(status()).toContain('local/another');
  expect(save).not.toHaveBeenCalled();
  let finish!: (value: SettingsOverview) => void;
  save.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  button().focus();
  await apply();
  await apply();
  expect(save).toHaveBeenCalledExactlyOnceWith({
    request: { workspace_path: workspace, revision: review.revision, agent: 'team_writer-2' },
  });
  expect(picker().disabled).toBe(true);
  expect(button().getAttribute('aria-busy')).toBe('true');
  button().blur();
  await act(async () => finish(overview(receipt('team_writer-2'))));
  expect(document.activeElement).toBe(picker());
  expect(button().disabled).toBe(true);
  expect(picker().value).toBe('team_writer-2');
  expect(JSON.stringify(localStorage)).not.toMatch(/team_writer|eef8019d/);
  await act(async () => query('.session-row[data-session-id="' + SESSION_ID + '"]').click());
  expect(draft().value).toBe('Keep my prompt');
  expect(query('.composer-readonly-note').getAttribute('aria-label')).toBe('Plan · Read-only');
  expect(host.invoke.mock.calls.filter(([cmd]) => cmd === 'bootstrap')).toHaveLength(1);
});

it('allows an explicit Build reset when the saved name is unavailable', async () => {
  settings = overview({ ...review, selected: null });
  await open();
  expect(picker().selectedOptions[0].text).toBe('Unavailable');
  expect(button().disabled).toBe(true);
  expect(status()).toContain('Build');
  await choose('build');
  expect(save).not.toHaveBeenCalled();
  save.mockResolvedValueOnce(overview(receipt('build')));
  await apply();
  expect(save).toHaveBeenCalledExactlyOnceWith({
    request: { workspace_path: workspace, revision: review.revision, agent: 'build' },
  });
  expect(picker().selectedOptions[0].text).toBe('Build');
  expect(button().disabled).toBe(true);
});

it.each(['wrong workspace', 'wrong choice', 'old revision', 'host changed', 'unknown failure'])(
  'requires another deliberate selection after %s', async reason => {
    await open();
    await choose('plan');
    if (reason === 'host changed') save.mockRejectedValueOnce(
      'The new chat choices changed. Refresh Settings and choose the agent again.');
    else if (reason === 'unknown failure') save.mockRejectedValueOnce('private failure');
    else save.mockResolvedValueOnce(overview({
      ...receipt(reason === 'wrong choice' ? 'team_writer-2' : 'plan'),
      ...(reason === 'wrong workspace' && { workspace_path: '/private' }),
      ...(reason === 'old revision' && { revision: review.revision }),
    }));
    await apply();
    expect(query('[data-default-agent] [role="alert"]').textContent).toContain('Refresh Settings');
    expect(container.innerHTML).not.toContain('private failure');
    expect(picker().disabled).toBe(true);
    expect(button().textContent).toBe('Refresh Settings');
    const revised = receipt('build');
    settings = overview(revised);
    await apply();
    expect(picker().value).toBe('build');
    expect(save).toHaveBeenCalledTimes(1);
    await choose('plan');
    save.mockResolvedValueOnce(overview({ ...review, selected: 'plan' }));
    await apply();
    expect(save).toHaveBeenLastCalledWith({
      request: { workspace_path: workspace, revision: revised.revision, agent: 'plan' },
    });
    expect(button().disabled).toBe(true);
  },
);

it('shows the safe model warning and allows a different choice', async () => {
  await open();
  await choose('plan');
  const unavailable = 'Choose a configured model for this mode before changing the default agent.';
  save.mockRejectedValueOnce(unavailable);
  await apply();
  expect(query('[data-default-agent] [role="alert"]').textContent).toBe(unavailable);
  await choose('build');
  expect(query('[data-default-agent] [role="alert"]')).toBeNull();
  expect(button().disabled).toBe(true);
  expect(save).toHaveBeenCalledTimes(1);
});

it.each(['missing', 'running', 'background', 'mismatched'])('protects %s settings without issuing a save', async type => {
  if (type === 'missing') settings = overview();
  if (type === 'running') displayed.busy = true;
  if (type === 'background') displayed.running_session_ids = [SESSION_ID_2];
  if (type === 'mismatched') settings = overview({ ...review, workspace_path: '/elsewhere' });
  await open();
  if (type === 'missing') expect(picker()).toBeNull();
  else {
    expect(picker().disabled).toBe(true);
    if (type === 'mismatched') expect(container.innerHTML).not.toContain('team_writer');
    else expect(status()).toContain('running chats');
  }
  expect(save).not.toHaveBeenCalled();
});

it('drops a late response after a workspace switch', async () => {
  await open();
  await choose('plan');
  let finish!: (value: SettingsOverview) => void;
  save.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  await apply();
  displayed = snapshot({ workspace_path: '/work/new', session: null });
  settings = overview({ ...receipt('build'), workspace_path: displayed.workspace_path, choices: review.choices.slice(0, 2) });
  vi.spyOn(Date, 'now').mockReturnValue(Date.now() + 2000);
  await act(async () => { window.dispatchEvent(new Event('focus')); });
  await act(async () => finish(overview(receipt('plan'))));
  expect(picker().value).toBe('build');
  expect(picker().disabled).toBe(false);
  expect(container.innerHTML).not.toContain('team_writer');
  expect(query('[data-default-agent] [role="alert"]')).toBeNull();
  expect(save).toHaveBeenCalledTimes(1);
});

it('retains the newer settings and focus if a save completes after another review', async () => {
  await open();
  await choose('plan');
  let finish!: (value: SettingsOverview) => void;
  save.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  await apply();
  settings = overview(receipt('team_writer-2'));
  await act(async () => query('#settings-tab-preferences').click());
  await act(async () => query('#settings-tab-agents').click());
  const search = query('[aria-label="Search settings"]');
  act(() => search.focus());
  await act(async () => finish(overview(receipt('plan'))));
  expect(document.activeElement).toBe(search);
  expect(picker().value).toBe('team_writer-2');
  expect(button().disabled).toBe(true);
  expect(container.textContent).not.toContain('Default agent saved');
  expect(save).toHaveBeenCalledTimes(1);
});

it('rejects ambiguous, malformed or unreviewed choices before rendering labels', () => {
  expect(defaultAgentReview(review, workspace)).toBe(review);
  for (const bad of [
    { selected: 'private' }, { revision: 'old' }, { workspace_path: '/elsewhere' },
    { choices: [] }, { choices: [...review.choices, review.choices[1]] },
    { choices: [...review.choices, { id: 'explore', model_id: null }] },
    { choices: [...review.choices, { id: 'untrusted label', model_id: null }] },
    { choices: [...review.choices, { id: 'agent', model_id: 'private\u202e' }] },
  ]) expect(defaultAgentReview({ ...review, ...bad }, workspace)).toBeNull();
});
