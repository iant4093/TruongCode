// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent, McpAuthChangedEvent, McpServerSetting } from '../contract';
import { setFieldValue } from '../lib/fieldEdit';
import { SESSION_ID, snapshot } from './fixtures';

const bridge = vi.hoisted(() => ({
  invoke: vi.fn(),
  auth: null as null | ((event: { payload: McpAuthChangedEvent }) => void),
  event: null as null | ((event: { payload: AgentEvent }) => void),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: bridge.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, receive: typeof bridge.auth | typeof bridge.event) => {
    if (name === 'mcp-auth-changed') bridge.auth = receive as typeof bridge.auth;
    if (name === 'agent-event') bridge.event = receive as typeof bridge.event;
    return () => {};
  },
}));

const secret = 'PRIVATE_CONFIGURATION';
function server(changes: Partial<McpServerSetting> = {}): McpServerSetting {
  return {
    name: 'work', auth: 'needs_auth', auth_message: secret, transport: 'http', enabled: true,
    summary: secret, command: secret, url: 'https://private.invalid/' + secret, args: [secret],
    env_keys: [secret], header_keys: [secret], connected: false, tool_count: 0, prompt_count: 0,
    resource_count: 0, resource_template_count: 0, has_instructions: false, skills_revision: '1'.repeat(32), auth_revision: 'a'.repeat(32),
    oauth: { enabled: true, configured: true, client_id: secret, has_client_secret: true,
      scope: secret, redirect_uri: null, auth_server_metadata_url: null },
    ...changes,
  };
}

let rows: McpServerSetting[];
let board = snapshot();
let host: HTMLDivElement;
let root: Root;
const original = Element.prototype.scrollIntoView;
const initialClipboard = Object.getOwnPropertyDescriptor(navigator, 'clipboard');
const writeText = vi.fn();
const overview = vi.fn();
const result = vi.fn();
const filter = () => host.querySelector<HTMLInputElement>('[aria-label="Filter MCP servers"]')!;
const dialog = () => host.querySelector<HTMLElement>('.mcp-picker')!;
const button = (label: string) => dialog().querySelector<HTMLButtonElement>('button[aria-label="' + label + '"]')!;
const click = (label: string) => act(async () => button(label).click());
const key = async (key: string, init: KeyboardEventInit = {}) => {
  const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init });
  await act(async () => { (document.activeElement ?? window).dispatchEvent(event); });
  return event.defaultPrevented;
};
const shortcut = () => key(';', { ctrlKey: true, code: 'Semicolon' });
const open = async () => {
  await act(async () => { root.render(createElement(App)); });
  await shortcut();
  expect(document.activeElement).toBe(filter());
};
const emit = async (auth: McpServerSetting['auth']) => {
  rows = [server({ auth, connected: auth === 'authorized', tool_count: 12 })];
  await act(async () => { bridge.auth!({ payload: { server: 'work', auth, auth_message: secret } }); });
};

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true });
  localStorage.clear();
  rows = [server()];
  board = snapshot();
  bridge.auth = null;
  bridge.event = null;
  writeText.mockReset().mockResolvedValue(undefined);
  overview.mockReset().mockImplementation(() => ({
    config_path: 'global.toml', title_model: null, subagent_model: null, general_model: null,
    auto_resume: true, websearch_provider: 'auto', tavily_key_set: false, exa_key_set: false,
    custom_agents: [], custom_agent_notices: [], custom_agent_rows: [], custom_commands: [],
    custom_command_notices: [], custom_skill_rows: [], custom_skill_notices: [], permissions: [],
    mcp_servers: structuredClone(rows),
  }));
  result.mockReset().mockResolvedValue({ auth: 'pending', auth_message: secret });
  bridge.invoke.mockReset().mockImplementation(async (name: string, args: unknown) => {
    switch (name) {
      case 'bootstrap': return board;
      case 'get_home_overview': return { workspace_path: board.workspace_path, sessions: [], projects: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'get_settings_overview': return overview();
      case 'start_mcp_oauth':
      case 'retry_mcp_auth':
      case 'sign_out_mcp': return result(name, args);
      case 'list_projects':
      case 'list_mcp_prompts':
      case 'list_empty_sessions':
      case 'pending_questions':
      case 'pending_secret_requests': return [];
      default: throw Error('Unexpected native command ' + name);
    }
  });
  host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  Element.prototype.scrollIntoView = original;
  if (initialClipboard) Object.defineProperty(navigator, 'clipboard', initialClipboard);
  else Reflect.deleteProperty(navigator, 'clipboard');
  localStorage.clear();
  vi.unstubAllGlobals();
});

it('keeps the filter and row focus through live sign-in, failure, retry and connection updates', async () => {
  await open();
  await act(async () => { setFieldValue(filter(), 'wo', 2); });
  await key('ArrowDown');
  expect(document.activeElement).toBe(button('work'));
  await key('Tab');
  expect(document.activeElement).toBe(button('Sign in · work'));
  expect(await key('Enter', { repeat: true })).toBe(true);
  expect(result).not.toHaveBeenCalled();
  await click('Sign in · work');
  expect(result).toHaveBeenCalledExactlyOnceWith('start_mcp_oauth', { server: 'work', revision: 'a'.repeat(32) });
  expect(dialog().textContent).toContain('Signing in…');
  expect(document.activeElement).toBe(button('work'));
  expect(button('work').getAttribute('aria-disabled')).toBe('true');
  await emit('error');
  expect(host.innerHTML).not.toContain(secret);
  await click('Copy status for work');
  expect(writeText).toHaveBeenCalledExactlyOnceWith('MCP server work · HTTP · Sign-in failed');
  expect(dialog().textContent).toContain('Server status copied.');
  result.mockClear();
  await click('Retry · work');
  expect(result).toHaveBeenCalledExactlyOnceWith('retry_mcp_auth', { server: 'work', revision: 'a'.repeat(32) });
  await emit('authorized');
  expect(button('work').textContent).toContain('12 tools');
  expect(filter().value).toBe('wo');
  expect(host.innerHTML).not.toContain(secret);
  expect(bridge.invoke.mock.calls.some(([name]) => name === 'send_prompt')).toBe(false);
});

it('requires confirmation before removing credentials and cancels with Escape inside the picker', async () => {
  rows = [server({ auth: 'authorized' })];
  await open();
  await click('Sign out of work');
  expect(document.activeElement?.textContent).toBe('Cancel');
  expect(dialog().textContent).toContain('all projects');
  expect(await key('Escape')).toBe(true);
  expect(button('Confirm sign out of work')).toBeNull();
  expect(result).not.toHaveBeenCalled();
  await click('Sign out of work');
  await key('Tab');
  expect(document.activeElement).toBe(button('Confirm sign out of work'));
  result.mockResolvedValueOnce({ mcp_servers: [server()] });
  await click('Confirm sign out of work');
  expect(result).toHaveBeenCalledExactlyOnceWith('sign_out_mcp', { server: 'work', revision: 'a'.repeat(32) });
  expect(button('Sign in · work')).not.toBeNull();
  expect(host.textContent).toContain('Signed out of work.');
});

it('refuses a replacement registration while the confirmation is open', async () => {
  rows = [server({ auth: 'authorized' })];
  await open();
  await click('Sign out of work');
  rows = [server({ auth: 'authorized', skills_revision: '2'.repeat(32), auth_revision: 'b'.repeat(32) })];
  await click('Confirm sign out of work');
  expect(result).not.toHaveBeenCalled();
  expect(dialog().textContent).toContain('server changed');
  expect(button('Confirm sign out of work')).toBeNull();
});

it('retires stale confirmation buttons and ignores closed or superseded requests', async () => {
  rows = [server({ auth: 'authorized' })];
  await open();
  await click('Sign out of work');
  const old = button('Confirm sign out of work');
  await emit('authorized');
  expect(old.isConnected).toBe(false);
  await act(async () => old.click());
  expect(result).not.toHaveBeenCalled();
  await emit('error');
  let release!: () => void;
  overview.mockImplementationOnce(() => new Promise(resolve => {
    release = () => resolve({ mcp_servers: rows });
  }));
  await click('Retry · work');
  await key('Escape');
  expect(dialog()).toBeNull();
  await shortcut();
  await act(async () => { release(); });
  expect(result).not.toHaveBeenCalled();
  expect(button('Retry · work')).not.toBeNull();
});

it('retires the active picker if a post-turn refresh replaces the workspace', async () => {
  let release!: () => void;
  await open();
  overview.mockImplementationOnce(() => new Promise(resolve => {
    release = () => resolve({ mcp_servers: rows });
  }));
  await click('Sign in · work');
  board = snapshot({ workspace_path: '/work/new', session: null, sessions: [] });
  await act(async () => {
    bridge.event!({ payload: { type: 'turn_finished', session_id: SESSION_ID, reason: 'completed', steps: 1 } });
  });
  expect(dialog()).toBeNull();
  await act(async () => { release(); });
  expect(result).not.toHaveBeenCalled();
});

it('hides private diagnostics and suppresses invalid, pending and disabled login actions', async () => {
  rows = [server(), server({ name: 'stdio', transport: 'stdio' }), server({ name: 'off', enabled: false }),
    server({ name: 'work2', auth: 'pending' }), server({ name: 'https://private.invalid/' + secret }),
    server({ name: 'duplicate' }), server({ name: 'duplicate' })];
  await open();
  expect(host.innerHTML).not.toContain(secret);
  expect(button('Sign in · stdio')).toBeNull();
  expect(button('Sign in · off')).toBeNull();
  expect(button('Sign in · duplicate')).toBeNull();
  await click('Sign in · work');
  await click('work');
  expect(result).not.toHaveBeenCalled();
  expect(bridge.invoke.mock.calls.some(([name]) => name === 'set_mcp_server_enabled')).toBe(false);
  rows = [server({ auth: 'authorized' })];
  await emit('authorized');
  rows[0] = server({ auth: 'authorized', connected: false });
  await shortcut();
  await shortcut();
  result.mockRejectedValueOnce(new Error(secret));
  await click('Reconnect · work');
  expect(result).toHaveBeenCalledExactlyOnceWith('retry_mcp_auth', { server: 'work', revision: 'a'.repeat(32) });
  expect(host.innerHTML).not.toContain(secret);
  expect(dialog().textContent).toContain('Change failed.');
});


it.each([
  ['needs_auth', 'Sign in', 'start_mcp_oauth'],
  ['error', 'Retry', 'retry_mcp_auth'],
  ['authorized', 'Sign out', 'sign_out_mcp'],
] as const)('passes the visible auth revision from Settings for %s', async (auth, label, command) => {
  rows = [server({ auth, auth_message: null })];
  await open();
  await act(async () => host.querySelector<HTMLButtonElement>('.mcp-picker-footer button')!.click());
  await act(async () => { await vi.dynamicImportSettled(); });
  const action = Array.from(host.querySelectorAll<HTMLButtonElement>('.mcp-auth-line button'))
    .find(item => item.textContent?.trim() === label)!;
  expect(action.disabled).toBe(false);
  if (command === 'sign_out_mcp') result.mockResolvedValueOnce(overview());
  await act(async () => action.click());
  expect(result).toHaveBeenCalledExactlyOnceWith(command, { server: 'work', revision: 'a'.repeat(32) });
  expect(JSON.stringify(localStorage)).not.toContain('a'.repeat(32));
});

it('never sends name-only auth IPC from either surface when a receipt is absent', async () => {
  rows = [server({ auth_revision: undefined })];
  await open();
  await click('Sign in · work');
  expect(result).not.toHaveBeenCalled();
  await act(async () => host.querySelector<HTMLButtonElement>('.mcp-picker-footer button')!.click());
  await act(async () => { await vi.dynamicImportSettled(); });
  await act(async () => host.querySelector<HTMLButtonElement>('.mcp-auth-line button')!.click());
  expect(result).not.toHaveBeenCalled();
});
