// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { OpenCodeSettingsPreview, SettingsOverview, WorkspaceSnapshot } from '../contract';
import { pickOpencodeMcpFile } from '../contract';
import { setFieldValue } from '../lib/fieldEdit';
import { settingsTarget } from '../lib/settingsSearch';
import { SESSION_ID_2, snapshot } from './fixtures';

const host = vi.hoisted(() => ({ invoke: vi.fn(), open: vi.fn(), preview: vi.fn(), apply: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('@tauri-apps/plugin-dialog', () => ({ open: host.open }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));

const config = 'C:\\Users\\private-path\\opencode.jsonc';
const failure = new Error(config + ' private-provider-message');
const workspacePath = '/work/demo';
const reviewId = '530a35bf-073e-44e9-8310-ca6bbd00c2c6';
const receipt: OpenCodeSettingsPreview = {
  review_id: reviewId, skipped: 4, unchanged: 1, choices: [
    { key: 'plan_model', value: 'openai/provider-v2', current: 'other/earlier', ready: true },
    { key: 'explore_model', value: 'other/needs-key', current: null, ready: false },
    { key: 'buffer', value: '7.25%', current: '0', ready: true },
  ],
};
function settings(buffer: string | null = null): SettingsOverview {
  const saved = { model: null, automatic: true, background: false, keep_tokens: null, buffer, native_models: [] };
  return {
    config_path: 'global.toml', title_model: null, subagent_model: null, general_model: null,
    auto_resume: true, websearch_provider: 'auto', tavily_key_set: false, exa_key_set: false,
    custom_agents: [], custom_agent_notices: [], custom_agent_rows: [], custom_commands: [],
    custom_command_notices: [], custom_skill_rows: [], custom_skill_notices: [], permissions: [], mcp_servers: [],
    compaction: { saved, effective: saved, native_routes: [], native_available: [], native_active: false, native_ready: false,
      native_hidden: false, window: 120000, trigger_tokens: 96000, model_available: true },
  };
}

let root: Root;
let container: HTMLElement;
const scroll = Element.prototype.scrollIntoView;
const trigger = () => container.querySelector<HTMLButtonElement>('[data-opencode-settings]')!;
const dialog = () => document.querySelector<HTMLDivElement>('.settings-import-dialog')!;
const checks = () => Array.from(dialog().querySelectorAll('input'));
const apply = () => dialog().querySelector<HTMLButtonElement>('.button-primary')!;
const click = (node: HTMLElement) => act(async () => node.click());
const tab = (name: string) => click(document.getElementById('settings-tab-' + name)!);
const key = (key: string, init: KeyboardEventInit = {}) => act(async () => {
  (document.activeElement ?? window).dispatchEvent(new KeyboardEvent('keydown', {
    bubbles: true, cancelable: true, key, ...init,
  }));
});
const bootstraps = () => host.invoke.mock.calls.filter(([name]) => name === 'bootstrap').length;

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  localStorage.clear();
  for (const mock of Object.values(host)) mock.mockReset();
  host.open.mockResolvedValue(config);
  host.preview.mockResolvedValue(receipt);
  host.apply.mockResolvedValue(settings('7.25%'));
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});
afterEach(() => {
  expect(document.body.innerHTML).not.toMatch(/private-path|private-provider-message|530a35bf/);
  expect(JSON.stringify(localStorage)).not.toMatch(/private-path|private-provider-message|530a35bf|provider-v2/);
  act(() => root.unmount());
  container.remove();
  Element.prototype.scrollIntoView = scroll;
  localStorage.clear();
  vi.unstubAllGlobals();
  expect(host.invoke.mock.calls.filter(([name]) =>
    ['set_model', 'send_prompt', 'reload_workspace', 'set_compaction', 'apply_opencode_mcp_import',
      'preview_opencode_mcp_import', 'cancel_turn', 'reply_permission'].includes(name))).toEqual([]);
});

async function mount(overrides: Partial<WorkspaceSnapshot> = {}) {
  const displayed = snapshot(overrides);
  host.invoke.mockImplementation(async (name: string, args?: unknown) => {
    switch (name) {
      case 'bootstrap': return displayed;
      case 'get_settings_overview': return settings();
      case 'preview_opencode_settings': return host.preview(args);
      case 'apply_opencode_settings': return host.apply(args);
      case 'get_home_overview': return { workspace_path: displayed.workspace_path, projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'get_session_archives': return {};
      case 'list_empty_sessions': case 'prune_empty_sessions': case 'list_projects':
      case 'pending_questions': case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected native request');
    }
  });
  await act(async () => root.render(createElement(App)));
  await key(',', { ctrlKey: true });
  await act(async () => { await vi.dynamicImportSettled(); });
  await tab('models');
  expect(host.open).not.toHaveBeenCalled();
  expect(host.preview).not.toHaveBeenCalled();
  expect(host.apply).not.toHaveBeenCalled();
}

it('offers a built-in default separately with no automatic selection or session change', async () => {
  await mount();
  host.preview.mockResolvedValueOnce({ ...receipt, choices: [
    { key: 'default_agent', value: 'plan', current: null, ready: true }, ...receipt.choices,
  ] });
  await click(trigger());
  expect(checks().map((el) => el.checked)).toEqual([false, false, false, false]);
  expect(dialog().textContent).toContain('Built-in agent for new chats');
  expect(dialog().textContent).toContain('Plan (read-only)');
  expect(apply().disabled).toBe(true);
  await click(checks()[0]);
  expect(host.apply).not.toHaveBeenCalled();
  await click(apply());
  expect(host.apply).toHaveBeenCalledExactlyOnceWith({ workspacePath, reviewId, selected: ['default_agent'] });
  expect(dialog()).toBeNull();
});

it('explains an omitted policy-bearing default while keeping other choices independent', async () => {
  await mount();
  host.preview.mockResolvedValueOnce({ ...receipt, default_agent_notice: 'policy' });
  await click(trigger());
  expect(dialog().textContent).toContain('permissions');
  expect(checks()).toHaveLength(3);
  expect(apply().disabled).toBe(true);
  await click(checks()[2]);
  await click(apply());
  expect(host.apply).toHaveBeenCalledExactlyOnceWith({ workspacePath, reviewId, selected: ['buffer'] });
});

it('opens one native JSON or JSONC file explicitly and shows only an unchecked, read-only review', async () => {
  await mount();
  expect(settingsTarget(container, 'Choose OpenCode config')).toBe(trigger());
  await click(trigger());
  expect(host.open).toHaveBeenCalledExactlyOnceWith({
    multiple: false, directory: false, title: 'Choose OpenCode config',
    filters: [{ name: 'OpenCode config', extensions: ['json', 'jsonc'] }],
  });
  expect(host.preview).toHaveBeenCalledExactlyOnceWith({ path: config, workspacePath });
  expect(checks().map((el) => el.checked)).toEqual([false, false, false]);
  expect(checks().map((el) => el.disabled)).toEqual([false, true, false]);
  expect(apply().disabled).toBe(true);
  expect(trigger().closest('[inert]')).not.toBeNull();
  expect(document.activeElement).toBe(checks()[0]);
  for (const label of ['globally', 'Project overrides', 'chat content', 'tokens', 'Connect this provider',
    'other/earlier', 'openai/provider-v2', '0 tokens', '1 unchanged', '4 skipped']) {
    expect(dialog().textContent).toContain(label);
  }
  await key('Tab');
  expect(document.activeElement).toBe(checks()[2]);
  await key('k', { ctrlKey: true });
  expect(document.querySelector('.palette-panel')).toBeNull();
  await click(checks()[1]);
  expect(apply().disabled).toBe(true);
  await key('Escape');
  expect(dialog()).toBeNull();
  expect(document.activeElement).toBe(trigger());
  expect(host.apply).not.toHaveBeenCalled();
  await pickOpencodeMcpFile();
  expect(host.open).toHaveBeenLastCalledWith(expect.objectContaining({ title: 'Import OpenCode MCP config' }));
});

it('commits only selected keys with the exact native receipt and preserves an edited summary draft', async () => {
  await mount();
  const before = bootstraps();
  const field = () => container.querySelectorAll<HTMLInputElement>('[data-compaction-card] input')[1];
  act(() => setFieldValue(field(), '1200', 4));
  let finish!: (value: SettingsOverview) => void;
  host.apply.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
  await click(trigger());
  await click(checks()[2]);
  await click(checks()[0]);
  await click(apply());
  await click(apply());
  await key('Escape');
  expect(dialog()).not.toBeNull();
  expect(apply().disabled).toBe(true);
  expect(host.apply).toHaveBeenCalledExactlyOnceWith({ workspacePath, reviewId, selected: ['plan_model', 'buffer'] });
  await act(async () => finish(settings('7.25%')));
  expect(dialog()).toBeNull();
  expect(bootstraps()).toBe(before + 1);
  expect(field().value).toBe('1200');
  const latest = Array.from(container.querySelectorAll('button')).find((button) => button.textContent === 'Use latest');
  expect(latest).toBeDefined();
  await click(latest!);
  expect(field().value).toBe('7.25%');
});

it('drops stale picker and preview replies even on returning to the same tab', async () => {
  await mount();
  let finishPick!: (path: string) => void;
  host.open.mockReturnValueOnce(new Promise((resolve) => { finishPick = resolve; }));
  await click(trigger());
  await tab('preferences');
  await tab('models');
  await act(async () => finishPick(config));
  expect(host.preview).not.toHaveBeenCalled();
  let finishPreview!: (data: OpenCodeSettingsPreview) => void;
  host.preview.mockReturnValueOnce(new Promise((resolve) => { finishPreview = resolve; }));
  await click(trigger());
  await key('Escape');
  host.preview.mockResolvedValueOnce({ ...receipt, choices: [], unchanged: 3 });
  await click(trigger());
  await act(async () => finishPreview(receipt));
  expect(dialog().textContent).toContain('No changes available');
  expect(checks()).toHaveLength(0);
  expect(host.apply).not.toHaveBeenCalled();
});

it('never exposes picker, preview or provider errors and insists on a new unchecked review after failure', async () => {
  await mount();
  host.open.mockResolvedValueOnce(null).mockRejectedValueOnce(failure);
  host.preview.mockRejectedValueOnce(failure);
  host.apply.mockRejectedValueOnce(failure);
  await click(trigger());
  expect(dialog()).toBeNull();
  await click(trigger());
  for (let step = 0; step < 2; step++) {
    expect(dialog().querySelector('[role=alert]')?.textContent).toContain('Could not review');
    expect(document.body.innerHTML).not.toContain('private-path');
    await click(apply());
  }
  await click(checks()[0]);
  await click(apply());
  expect(checks()).toHaveLength(0);
  expect(dialog().textContent).toContain('Could not confirm');
  expect(document.body.innerHTML).not.toContain('private-provider-message');
  await click(apply());
  expect(apply().disabled).toBe(true);
  expect(checks().every((el) => !el.checked)).toBe(true);
  expect(host.apply).toHaveBeenCalledTimes(1);
  expect(host.preview).toHaveBeenCalledTimes(3);
});

it('does not adopt a stale apply receipt or refresh over a later settings visit', async () => {
  await mount();
  const before = bootstraps();
  let finish!: (value: SettingsOverview) => void;
  host.apply.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
  await click(trigger());
  await click(checks()[2]);
  await click(apply());
  await tab('preferences');
  await tab('models');
  await act(async () => finish(settings('7.25%')));
  expect(dialog()).toBeNull();
  expect(bootstraps()).toBe(before);
  expect(container.querySelectorAll<HTMLInputElement>('[data-compaction-card] input')[1].value).toBe('');
});

it('does not pick a config while a background session is running', async () => {
  await mount({ running_session_ids: [SESSION_ID_2] });
  expect(trigger().disabled).toBe(true);
  await click(trigger());
  expect(host.open).not.toHaveBeenCalled();
});

it('offers another file for unavailable choices and refuses to adopt a mismatched global settings response', async () => {
  await mount();
  const before = bootstraps();
  host.preview.mockResolvedValueOnce({ ...receipt, choices: [receipt.choices[1]] });
  await click(trigger());
  expect(checks()[0].disabled).toBe(true);
  expect(document.activeElement).toBe(apply());
  expect(apply().textContent).toBe('Choose another file');
  await click(apply());
  expect(host.apply).not.toHaveBeenCalled();
  host.apply.mockResolvedValueOnce({ ...settings('7.25%'), config_path: config });
  await click(checks()[2]);
  await click(apply());
  expect(dialog().textContent).toContain('Could not confirm');
  expect(bootstraps()).toBe(before);
  expect(container.querySelectorAll<HTMLInputElement>('[data-compaction-card] input')[1].value).toBe('');
});
