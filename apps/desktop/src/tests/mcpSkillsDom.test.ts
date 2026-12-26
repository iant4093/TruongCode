// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import { McpPanel } from '../components/SettingsPanels';
import type { McpServerSetting, SettingsOverview } from '../contract';
import { confirmsMcpDiscovery, currentMcpDiscovery, mcpDiscoveryReview } from '../lib/settings';
import { snapshot } from './fixtures';

const host = vi.hoisted(() => ({ invoke: vi.fn(), apply: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));

const revision = 'a'.repeat(32);
const next = 'b'.repeat(32);
const remote: McpServerSetting = {
  name: 'remote', transport: 'http', enabled: true, command: '', args: [],
  url: 'https://docs.test:8443/private-path?key=private-value', summary: 'https://docs.test:8443/private-path',
  env_keys: [], header_keys: ['X-Token'], connected: false, tool_count: 0, prompt_count: 0, resource_count: 0,
  resource_template_count: 0, has_instructions: false, auth: 'authorized', auth_message: null,
  oauth: { enabled: true, configured: true, client_id: 'private-id', scope: null, redirect_uri: null,
    has_client_secret: true, auth_server_metadata_url: null },
  skills_revision: revision,
};
const local: McpServerSetting = { ...remote, name: 'local', transport: 'stdio', url: '', auth: 'none',
  command: 'C:\\private-path\\stdio.exe', args: ['--token', 'private-value'], summary: 'stdio.exe --token private-value' };
const settings = (row = remote): SettingsOverview => ({
  config_path: 'global.toml', title_model: null, subagent_model: null, general_model: null,
  auto_resume: true, websearch_provider: 'auto', tavily_key_set: false, exa_key_set: false,
  custom_agents: [], custom_agent_notices: [], custom_agent_rows: [], custom_commands: [],
  custom_command_notices: [], custom_skill_rows: [], custom_skill_notices: [], permissions: [], mcp_servers: [row],
});

let container: HTMLDivElement;
let root: Root;
const trigger = () => container.querySelector<HTMLButtonElement>('.mcp-discovery-button')!;
const dialog = () => container.querySelector<HTMLDivElement>('.mcp-skills-review')!;
const confirm = () => dialog().querySelector<HTMLButtonElement>('.button-primary')!;
const cancel = () => dialog().querySelector<HTMLButtonElement>('button')!;
const press = (key: string, options: KeyboardEventInit = {}) => act(async () => {
  (document.activeElement ?? window).dispatchEvent(new KeyboardEvent('keydown', {
    key, bubbles: true, cancelable: true, ...options,
  }));
});
const click = (button: HTMLElement) => act(async () => button.click());
const scroll = Element.prototype.scrollIntoView;

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  localStorage.clear();
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});
afterEach(() => {
  expect(JSON.stringify(localStorage)).not.toMatch(/private-path|private-value|private-id|a{32}/);
  expect(host.invoke.mock.calls.filter(([name]) => [
    'set_mcp_server_enabled', 'upsert_mcp_server', 'start_mcp_oauth', 'reply_permission', 'send_prompt',
    'invoke_mcp_prompt', 'read_workspace_file',
  ].includes(name))).toEqual([]);
  act(() => root.unmount());
  container.remove();
  Element.prototype.scrollIntoView = scroll;
  localStorage.clear();
  vi.resetAllMocks();
  vi.unstubAllGlobals();
});

function panel(row: McpServerSetting, busy = false, workspacePath = '/work') {
  const unused = vi.fn(async () => null);
  act(() => root.render(createElement(McpPanel, {
    key: workspacePath, workspacePath, sessionId: null, phase: 'ready', busy, locked: false,
    overview: settings(row), loading: false, error: null, onRetry: vi.fn(), onSetServerSkills: host.apply,
    onUpsertServer: unused, onDeleteServer: unused, onSetServerEnabled: unused, onApplyImport: unused,
    onStartMcpOAuth: unused, onSignOutMcp: unused, onRetryMcpAuth: unused,
  })));
}

async function mount(row = remote) {
  const displayed = snapshot();
  host.invoke.mockImplementation(async (cmd: string, args?: unknown) => {
    switch (cmd) {
      case 'bootstrap': return displayed;
      case 'get_settings_overview': return settings(row);
      case 'set_mcp_server_skills': return host.apply(args);
      case 'get_home_overview': return { workspace_path: displayed.workspace_path, projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'get_session_archives': return {};
      case 'list_empty_sessions': case 'prune_empty_sessions': case 'list_projects':
      case 'pending_questions': case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected native request');
    }
  });
  await act(async () => root.render(createElement(App)));
  await press(',', { ctrlKey: true });
  await act(async () => { await vi.dynamicImportSettled(); });
  await click(document.getElementById('settings-tab-mcp')!);
  expect(host.apply).not.toHaveBeenCalled();
}

it('requires a native revision and one enabled saved server, even under a matching label', () => {
  const review = mcpDiscoveryReview(remote)!;
  expect(review).toEqual({ name: 'remote', origin: 'https://docs.test:8443', revision, enabled: true });
  for (const change of [
    { skills_revision: undefined }, { skills_revision: null }, { skills_revision: 'legacy' },
    { name: 'Upper' }, { name: 'name ' }, { name: 'other.name' }, { enabled: false },
    { url: 'javascript:void(0)' }, { url: 'https://user:private-value@docs.test' },
  ]) {
    expect(mcpDiscoveryReview({ ...remote, ...change })).toBeNull();
  }
  expect(currentMcpDiscovery([remote, remote], review)).toBe(false);
  expect(currentMcpDiscovery([{ ...remote, url: 'https://another.test' }], review)).toBe(false);
  expect(confirmsMcpDiscovery([{ ...remote, skills: true }], review)).toBe(false);
  expect(confirmsMcpDiscovery([{ ...remote, skills: true, skills_revision: next }], review)).toBe(true);
});

it('reviews the saved registration and sends only the exact opaque native edit once', async () => {
  await mount();
  await click(trigger());
  expect(document.activeElement).toBe(cancel());
  expect(dialog().textContent).toContain('https://docs.test:8443');
  expect(dialog().textContent).toContain('separate approval each time');
  expect(container.innerHTML).not.toMatch(/private-path|private-value|private-id|a{32}/);
  expect(dialog().querySelector('a,iframe,script,img')).toBeNull();
  await press('Tab');
  expect(document.activeElement).toBe(confirm());
  await press('Tab', { shiftKey: true });
  expect(document.activeElement).toBe(cancel());
  await press('Escape');
  expect(dialog()).toBeNull();
  expect(document.activeElement).toBe(trigger());
  expect(host.apply).not.toHaveBeenCalled();
  await click(trigger());
  let finish!: (receipt: SettingsOverview) => void;
  host.apply.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
  await act(async () => { confirm().click(); confirm().click(); });
  expect(host.apply).toHaveBeenCalledExactlyOnceWith({ edit: {
    name: 'remote', revision, enabled: true, workspace_path: '/work/demo',
  } });
  expect(confirm().disabled).toBe(true);
  await press('Escape');
  expect(dialog()).not.toBeNull();
  await act(async () => finish(settings({ ...remote, skills: true, skills_revision: next })));
  expect(dialog()).toBeNull();
  expect(trigger().textContent).toContain('On');
  await click(container.querySelector<HTMLButtonElement>('[aria-label="Edit remote"]')!);
  expect(container.querySelector('#mcp-dialog-desc')?.textContent).toContain('turns off skill discovery');
});

it('can revoke a stale opt-in without enabling a disabled server', async () => {
  const stale = { ...local, name: 'Older.Docs', enabled: false, skills: true };
  await mount(stale);
  await click(trigger());
  expect(dialog().textContent).toContain('Local process · stdio.exe');
  expect(container.innerHTML).not.toMatch(/private-path|private-value|private-id|--token/);
  host.apply.mockResolvedValueOnce(settings({ ...stale, skills: undefined, skills_revision: undefined }));
  await click(confirm());
  expect(host.apply).toHaveBeenCalledExactlyOnceWith({ edit: {
    workspace_path: '/work/demo', name: 'Older.Docs', enabled: false, revision,
  } });
  expect(trigger()).toBeNull();
  expect(container.querySelector('.mcp-row-toggle-label')?.textContent).toBe('Off');
});

it('drops a review when its owner, auth state, registration or busy status changes', async () => {
  for (const changed of [{ ...remote, skills_revision: next }, { ...remote, auth: 'pending' as const },
    { ...remote, skills_revision: undefined }, { ...remote, enabled: false }]) {
    panel(remote);
    await click(trigger());
    const old = confirm();
    panel(changed);
    expect(dialog()).toBeNull();
    await click(old);
  }
  panel(remote);
  await click(trigger());
  panel(remote, true);
  expect(dialog()).toBeNull();
  expect(trigger().disabled).toBe(true);
  panel(remote);
  await click(trigger());
  panel(remote, false, '/other');
  expect(dialog()).toBeNull();
  expect(host.apply).not.toHaveBeenCalled();
});

it('discards an unverifiable receipt or a private failure without fallback writes', async () => {
  await mount();
  for (const receipt of [settings({ ...remote, skills: true }), { ...settings(), config_path: 'other' }, null]) {
    if (receipt) host.apply.mockResolvedValueOnce(receipt);
    else host.apply.mockRejectedValueOnce(new Error('private-value'));
    await click(trigger());
    await click(confirm());
    expect(dialog()).toBeNull();
    expect(trigger().textContent).toContain('Off');
    expect(container.textContent).toContain('Could not verify skill discovery');
    expect(container.innerHTML).not.toContain('private-value');
  }
  expect(host.apply).toHaveBeenCalledTimes(3);
});
