// T67: wire-level + pure-helper tests for MCP OAuth (sign-in / sign-out /
// status IPC, the `mcp-auth-changed` listener, the secret-free OAuth form
// mapping and validation). Tauri's JS modules are mocked so this stays
// deterministic and offline.
import { beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn() }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: vi.fn() }));

import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import {
  MCP_AUTH_CHANGED_EVENT_NAME,
  listenMcpAuthChanged,
  mcpAuthStatus,
  retryMcpAuth,
  signOutMcp,
  startMcpOAuth,
  type McpAuthChangedEvent,
  type McpServerSetting,
  type SettingsOverview,
} from '../contract';
import {
  MCP_OAUTH_CLIENT_ID_MAX_CHARS,
  mcpAuthLabel,
  mcpFormFromServer,
  mcpOAuthSignInAvailable,
  mcpServerInputFromForm,
  validateMcpServerForm,
} from '../lib/settings';

function oauth(overrides: Partial<McpServerSetting['oauth']> = {}): McpServerSetting['oauth'] {
  return {
    enabled: true,
    configured: false,
    client_id: null,
    has_client_secret: false,
    scope: null,
    redirect_uri: null,
    auth_server_metadata_url: null,
    ...overrides,
  };
}

function httpServer(overrides: Partial<McpServerSetting> = {}): McpServerSetting {
  return {
    name: 'remote',
    transport: 'http',
    summary: 'https://mcp.example.test/mcp',
    enabled: true,
    command: '',
    args: [],
    url: 'https://mcp.example.test/mcp',
    env_keys: [],
    header_keys: [],
    connected: false,
    tool_count: 0,
    prompt_count: 0,
    resource_count: 0,
    resource_template_count: 0,
    has_instructions: false,
    auth: 'none',
    auth_message: null,
    oauth: oauth(),
    ...overrides,
  };
}

function overview(mcp_servers: McpServerSetting[]): SettingsOverview {
  return {
    config_path: '/home/tester/.config/opencode-rs/config.toml',
    title_model: null,
    auto_resume: true,
    subagent_model: null,
    general_model: null,
    custom_agents: [],
    custom_agent_notices: [],
    custom_agent_rows: [],
    custom_commands: [],
    custom_command_notices: [],
    custom_skill_rows: [],
    custom_skill_notices: [],
    websearch_provider: 'auto',
    tavily_key_set: false,
    exa_key_set: false,
    permissions: [],
    mcp_servers,
  };
}

beforeEach(() => {
  vi.clearAllMocks();
});

describe('MCP OAuth IPC wrappers', () => {
  it('invokes the documented commands with the server and reviewed revision and returns the auth status', async () => {
    vi.mocked(invoke)
      .mockResolvedValueOnce({ auth: 'needs_auth', auth_message: 'Sign in required.' })
      .mockResolvedValueOnce({ auth: 'pending', auth_message: 'Waiting for browser…' })
      .mockResolvedValueOnce(overview([httpServer({ auth: 'needs_auth' })]))
      .mockResolvedValueOnce({ auth: 'authorized', auth_message: null });

    await expect(mcpAuthStatus('remote')).resolves.toEqual({
      auth: 'needs_auth',
      auth_message: 'Sign in required.',
    });
    await expect(startMcpOAuth('remote', 'a'.repeat(32))).resolves.toEqual({
      auth: 'pending',
      auth_message: 'Waiting for browser…',
    });
    await expect(signOutMcp('remote', 'a'.repeat(32))).resolves.toEqual(
      overview([httpServer({ auth: 'needs_auth' })]),
    );
    await expect(retryMcpAuth('remote', 'a'.repeat(32))).resolves.toEqual({
      auth: 'authorized',
      auth_message: null,
    });

    expect(invoke).toHaveBeenNthCalledWith(1, 'mcp_auth_status', { server: 'remote' });
    expect(invoke).toHaveBeenNthCalledWith(2, 'start_mcp_oauth', { server: 'remote', revision: 'a'.repeat(32) });
    expect(invoke).toHaveBeenNthCalledWith(3, 'sign_out_mcp', { server: 'remote', revision: 'a'.repeat(32) });
    expect(invoke).toHaveBeenNthCalledWith(4, 'retry_mcp_auth', { server: 'remote', revision: 'a'.repeat(32) });
  });

  it('propagates clean host errors without inventing a status', async () => {
    vi.mocked(invoke).mockRejectedValueOnce('OAuth is disabled for MCP server `remote`.');
    await expect(startMcpOAuth('remote', 'a'.repeat(32))).rejects.toBe(
      'OAuth is disabled for MCP server `remote`.',
    );
  });
});

describe('listenMcpAuthChanged', () => {
  it('subscribes to mcp-auth-changed, forwards the secret-free payload and returns unlisten', async () => {
    const unlisten = vi.fn();
    let captured: ((event: { payload: McpAuthChangedEvent }) => void) | null = null;
    vi.mocked(listen).mockImplementation(async (name, handler) => {
      expect(name).toBe(MCP_AUTH_CHANGED_EVENT_NAME);
      captured = handler as (event: { payload: McpAuthChangedEvent }) => void;
      return unlisten;
    });
    const seen: McpAuthChangedEvent[] = [];
    const stop = await listenMcpAuthChanged((event) => seen.push(event));
    expect(MCP_AUTH_CHANGED_EVENT_NAME).toBe('mcp-auth-changed');
    expect(captured).not.toBeNull();
    (captured as unknown as (event: { payload: McpAuthChangedEvent }) => void)({
      payload: { server: 'remote', auth: 'authorized', auth_message: null },
    });
    expect(seen).toEqual([{ server: 'remote', auth: 'authorized', auth_message: null }]);
    stop();
    expect(unlisten).toHaveBeenCalledTimes(1);
  });
});

describe('MCP OAuth form helpers', () => {
  it('prefills the non-secret OAuth fields and never the client secret', () => {
    const server = httpServer({
      oauth: oauth({
        configured: true,
        client_id: 'client-1',
        has_client_secret: true,
        scope: 'mcp:tools',
      }),
    });
    const form = mcpFormFromServer(server);
    expect(form.oauthEnabled).toBe(true);
    expect(form.oauthConfigured).toBe(true);
    expect(form.oauthClientId).toBe('client-1');
    expect(form.oauthScope).toBe('mcp:tools');
    expect(form.oauthClientSecret).toBe('');
    expect(JSON.stringify(form)).not.toContain('client-secret');

    // oauth = false → unchecked toggle; stdio → defaults but unused.
    const off = mcpFormFromServer(httpServer({ oauth: oauth({ enabled: false, configured: true }) }));
    expect(off.oauthEnabled).toBe(false);
    expect(off.oauthConfigured).toBe(true);
    const stdio = mcpFormFromServer({
      ...httpServer({ name: 'local', transport: 'stdio', command: 'echo', args: [], url: '' }),
    });
    expect(stdio.oauthEnabled).toBe(true);
    const blank = mcpFormFromServer(null);
    expect(blank.oauthEnabled).toBe(true);
    expect(blank.oauthConfigured).toBe(false);
    expect(blank.oauthClientId).toBe('');
    expect(blank.oauthClientSecret).toBe('');
    expect(blank.oauthScope).toBe('');
  });

  it('maps the form to the OAuth upsert payload (write-only secret, disabled, auto)', () => {
    // New HTTP server with pre-registered client credentials.
    let form = mcpFormFromServer(null);
    form = {
      ...form,
      name: 'remote',
      transport: 'http',
      url: 'https://mcp.example.test/mcp',
      oauthClientId: '  client-1  ',
      oauthClientSecret: 'secret-value',
      oauthScope: ' mcp:tools ',
    };
    expect(mcpServerInputFromForm(form).oauth).toEqual({
      auto: false,
      clientId: 'client-1',
      clientSecret: 'secret-value',
      scope: 'mcp:tools',
    });

    // Editing an existing oauth table: blank secret keeps it; auto keeps the key
    // when every field is cleared.
    form = mcpFormFromServer(
      httpServer({
        oauth: oauth({ configured: true, client_id: 'client-1', has_client_secret: true }),
      }),
    );
    expect(mcpServerInputFromForm(form).oauth).toEqual({
      auto: true,
      clientId: 'client-1',
      clientSecret: '',
      scope: '',
    });
    // Toggle off → `oauth = false`, no table fields sent.
    expect(mcpServerInputFromForm({ ...form, oauthEnabled: false }).oauth).toEqual({
      disabled: true,
    });
    // stdio never sends OAuth fields.
    const stdio = mcpFormFromServer(
      httpServer({ name: 'local', transport: 'stdio', command: 'echo', args: [], url: '' }),
    );
    expect(mcpServerInputFromForm(stdio)).not.toHaveProperty('oauth');
  });

  it('validates OAuth field lengths and control characters only when OAuth is on', () => {
    const existing: McpServerSetting[] = [];
    let form = mcpFormFromServer(null);
    form = {
      ...form,
      name: 'remote',
      transport: 'http',
      url: 'https://mcp.example.test/mcp',
      oauthClientId: 'x'.repeat(MCP_OAUTH_CLIENT_ID_MAX_CHARS + 1),
    };
    let errors = validateMcpServerForm(form, existing);
    expect(errors.oauthClientId).toContain('characters or fewer');
    expect(errors.oauthScope).toBeNull();
    // OAuth off: values are ignored, no errors.
    expect(validateMcpServerForm({ ...form, oauthEnabled: false }, existing).oauthClientId).toBeNull();
    form = {
      ...form,
      oauthClientId: 'ok',
      oauthClientSecret: 'bad\nsecret',
      oauthScope: 'mcp:tools\nrm',
    };
    errors = validateMcpServerForm(form, existing);
    expect(errors.oauthClientSecret).toContain('control characters');
    expect(errors.oauthScope).toContain('control characters');
    expect(validateMcpServerForm({ ...form, oauthClientId: 'ok', oauthClientSecret: '', oauthScope: 'mcp:tools' }, existing)).toEqual({
      name: null,
      command: null,
      url: null,
      args: null,
      env: null,
      headers: null,
      oauthClientId: null,
      oauthClientSecret: null,
      oauthScope: null,
    });
  });

  it('labels auth states and only offers sign-in for enabled HTTP servers with OAuth on', () => {
    expect(mcpAuthLabel('none')).toBeNull();
    expect(mcpAuthLabel('needs_auth')).toBe('Sign-in required');
    expect(mcpAuthLabel('pending')).toBe('Signing in…');
    expect(mcpAuthLabel('authorized')).toBe('Authorized');
    expect(mcpAuthLabel('error')).toBe('Sign-in failed');
    expect(mcpOAuthSignInAvailable(httpServer({ auth: 'needs_auth' }))).toBe(true);
    expect(mcpOAuthSignInAvailable(httpServer({ enabled: false }))).toBe(false);
    expect(mcpOAuthSignInAvailable(httpServer({ oauth: oauth({ enabled: false }) }))).toBe(false);
    expect(
      mcpOAuthSignInAvailable(httpServer({ transport: 'stdio', command: 'echo', url: '' })),
    ).toBe(false);
  });
});
