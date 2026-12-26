// @vitest-environment jsdom
// T67 DOM tests: Settings → MCP OAuth status/actions (Sign in → pending →
// authorized → sign out, error + retry, reconnect) and the add/edit modal's
// OAuth fields (client id / write-only secret / scope, oauth = false toggle,
// HTTP-only) — all with mock callbacks, tokens/secrets never in the DOM.
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { McpServerModal } from '../components/McpServerModal';
import { McpImportModal } from '../components/McpImportModal';
import { McpPanel } from '../components/SettingsPanels';
import type {
  McpServerInput,
  McpServerSetting,
  SettingsOverview,
} from '../contract';
import { setFieldValue } from '../lib/fieldEdit';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

function oauth(overrides: Partial<McpServerSetting['oauth']> = {}): McpServerSetting['oauth'] {
  return {
    enabled: true,
    configured: true,
    client_id: 'client-1',
    has_client_secret: true,
    scope: 'mcp:tools',
    redirect_uri: null,
    auth_server_metadata_url: null,
    ...overrides,
  };
}

function server(overrides: Partial<McpServerSetting> = {}): McpServerSetting {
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
    auth: 'needs_auth',
    auth_message: 'MCP server `remote` requires OAuth sign-in. Open Settings → MCP servers.',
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

function button(scope: ParentNode, label: string): HTMLButtonElement | null {
  return (
    (Array.from(scope.querySelectorAll('button')).find((candidate) =>
      candidate.textContent?.includes(label),
    ) as HTMLButtonElement | undefined) ?? null
  );
}

describe('McpPanel — OAuth status and actions (T67)', () => {
  let container: HTMLDivElement;
  let root: Root;

  beforeEach(() => {
    container = document.createElement('div');
    document.body.appendChild(container);
    root = createRoot(container);
  });

  afterEach(() => {
    act(() => root.unmount());
    container.remove();
  });

  function renderPanel(
    rows: McpServerSetting[],
    options: {
      busy?: boolean;
      locked?: boolean;
      onStartMcpOAuth?: (name: string) => Promise<string | null>;
      onSignOutMcp?: (name: string) => Promise<string | null>;
      onRetryMcpAuth?: (name: string) => Promise<string | null>;
    } = {},
  ) {
    const handlers = {
      onStartMcpOAuth: options.onStartMcpOAuth ?? vi.fn(async () => null),
      onSignOutMcp: options.onSignOutMcp ?? vi.fn(async () => null),
      onRetryMcpAuth: options.onRetryMcpAuth ?? vi.fn(async () => null),
    };
    const asyncNoop = vi.fn(async () => null);
    act(() => {
      root.render(
        createElement(McpPanel, {
          workspacePath: '/work',
          sessionId: null,
          phase: 'ready',
          busy: options.busy ?? false,
          locked: options.locked ?? false,
          overview: overview(rows),
          loading: false,
          error: null,
          onRetry: vi.fn(),
          onUpsertServer: asyncNoop,
          onDeleteServer: asyncNoop,
          onSetServerEnabled: asyncNoop,
          onApplyImport: asyncNoop,
          ...handlers,
        }),
      );
    });
    return handlers;
  }

  function authBlock(name = 'remote'): HTMLElement {
    const block = container.querySelector<HTMLElement>(`[data-testid="mcp-auth-${name}"]`);
    expect(block).not.toBeNull();
    return block as HTMLElement;
  }

  it('shows the configured negotiation policy on each transport without starting authentication', () => {
    const handlers = renderPanel([
      server({ name: 'local', transport: 'stdio', protocol: 'legacy', auth: 'none' }),
      server({ name: 'modern', protocol: '2026-07-28' }),
      server({ name: 'original' }),
    ]);
    expect(container.querySelector('[data-server="local"]')?.textContent).toContain('Protocol · Legacy');
    expect(container.querySelector('[data-server="modern"]')?.textContent).toContain('Protocol · 2026-07-28');
    expect(container.querySelector('[data-server="original"]')?.textContent).toContain('Protocol · Compatibility');
    expect(handlers.onStartMcpOAuth).not.toHaveBeenCalled();
  });

  it('shows reviewed protocol choices and sends only selected names on import', async () => {
    const onImport = vi.fn(async () => null);
    const common = {
      enabled: false, env_keys: [], header_keys: [], importable: true, replaces_existing: false, notices: [],
    };
    act(() => root.render(createElement(McpImportModal, {
      preview: { review_id: 'test-review', file_name: 'opencode.json', path: '/work/opencode.json', notices: [], servers: [
        { ...common, name: 'local', kind: 'local', summary: 'tools', protocol: 'auto' },
        { ...common, name: 'remote', kind: 'remote', summary: 'https://example.test', protocol: '2026-07-28' },
        { ...common, name: 'old', kind: 'local', summary: 'existing' },
      ] },
      onImport,
      onCancel: vi.fn(),
    })));
    expect(container.querySelector('[data-import-server="local"]')?.textContent).toContain('Protocol · Auto');
    expect(container.querySelector('[data-import-server="remote"]')?.textContent).toContain('Protocol · 2026-07-28');
    expect(container.querySelector('[data-import-server="old"]')?.textContent).toContain('Protocol · Compatibility');
    expect(onImport).not.toHaveBeenCalled();
    await act(async () => container.querySelector<HTMLButtonElement>('.mcp-import-actions .button-primary')!.click());
    expect(onImport).toHaveBeenCalledWith(['local', 'remote', 'old']);
  });

  it('needs_auth shows Sign-in required + Sign in and starts the flow on click', async () => {
    const { onStartMcpOAuth } = renderPanel([server({ auth: 'needs_auth' })]);
    const block = authBlock();
    expect(block.dataset.auth).toBe('needs_auth');
    expect(block.textContent).toContain('Sign-in required');
    const signIn = button(block, 'Sign in');
    expect(signIn).not.toBeNull();
    expect(signIn?.disabled).toBe(false);
    expect(button(block, 'Sign out')).toBeNull();
    await act(async () => {
      signIn?.click();
    });
    expect(onStartMcpOAuth).toHaveBeenCalledTimes(1);
    expect(onStartMcpOAuth).toHaveBeenCalledWith('remote');
  });

  it('pending shows a spinner + Signing in… and no actions', () => {
    renderPanel([server({ auth: 'pending', auth_message: 'Waiting for browser sign-in…' })]);
    const block = authBlock();
    expect(block.dataset.auth).toBe('pending');
    expect(block.textContent).toContain('Signing in…');
    expect(block.textContent).toContain('Finish in your browser.');
    expect(button(block, 'Sign in')).toBeNull();
    expect(button(block, 'Sign out')).toBeNull();
    expect(button(block, 'Retry')).toBeNull();
    expect(button(container, 'Sign in')).toBeNull();
  });

  it('authorized + connected shows the Authorized badge and signs out', async () => {
    const { onSignOutMcp } = renderPanel([
      server({ auth: 'authorized', auth_message: null, connected: true, tool_count: 1 }),
    ]);
    const block = authBlock();
    expect(block.dataset.auth).toBe('authorized');
    expect(block.textContent).toContain('Authorized');
    expect(button(block, 'Sign in')).toBeNull();
    expect(button(block, 'Reconnect')).toBeNull();
    const signOut = button(block, 'Sign out');
    expect(signOut).not.toBeNull();
    await act(async () => {
      signOut?.click();
    });
    expect(onSignOutMcp).toHaveBeenCalledTimes(1);
    expect(onSignOutMcp).toHaveBeenCalledWith('remote');
  });

  it('authorized but not connected offers Reconnect (retry_mcp_auth) and Sign out', async () => {
    const { onRetryMcpAuth, onSignOutMcp } = renderPanel([
      server({ auth: 'authorized', auth_message: null, connected: false }),
    ]);
    const block = authBlock();
    const reconnect = button(block, 'Reconnect');
    expect(reconnect).not.toBeNull();
    await act(async () => {
      reconnect?.click();
    });
    expect(onRetryMcpAuth).toHaveBeenCalledTimes(1);
    expect(onRetryMcpAuth).toHaveBeenCalledWith('remote');
    expect(onSignOutMcp).not.toHaveBeenCalled();
    expect(button(block, 'Sign out')).not.toBeNull();
  });

  it('error shows the clean message + Retry (no fake Sign in) and retries via retry_mcp_auth', async () => {
    const { onRetryMcpAuth } = renderPanel([
      server({
        auth: 'error',
        auth_message: 'Could not open the system browser for OAuth sign-in: no display.',
      }),
    ]);
    const block = authBlock();
    expect(block.dataset.auth).toBe('error');
    const alert = block.querySelector('[role="alert"]');
    expect(alert?.textContent).toContain('Could not open the system browser');
    expect(button(block, 'Sign in')).toBeNull();
    const retry = button(block, 'Retry');
    expect(retry).not.toBeNull();
    await act(async () => {
      retry?.click();
    });
    expect(onRetryMcpAuth).toHaveBeenCalledTimes(1);
    expect(onRetryMcpAuth).toHaveBeenCalledWith('remote');
  });

  it('shows an inline error when starting sign-in is refused (and allows another try)', async () => {
    const onStartMcpOAuth = vi
      .fn<(name: string) => Promise<string | null>>()
      .mockResolvedValueOnce('OAuth is disabled for MCP server `remote`.')
      .mockResolvedValueOnce(null);
    renderPanel([server({ auth: 'needs_auth' })], { onStartMcpOAuth });
    await act(async () => {
      button(authBlock(), 'Sign in')?.click();
    });
    expect(authBlock().querySelector('[role="alert"]')?.textContent).toContain(
      'OAuth is disabled for MCP server',
    );
    // The button stays available for a retry.
    await act(async () => {
      button(authBlock(), 'Sign in')?.click();
    });
    expect(onStartMcpOAuth).toHaveBeenCalledTimes(2);
    expect(authBlock().querySelector('[role="alert"]')).toBeNull();
  });

  it('disables auth actions while a turn is running', async () => {
    const { onStartMcpOAuth } = renderPanel([server({ auth: 'needs_auth' })], { busy: true });
    const signIn = button(authBlock(), 'Sign in');
    expect(signIn).not.toBeNull();
    expect(signIn?.disabled).toBe(true);
    await act(async () => {
      signIn?.click();
    });
    expect(onStartMcpOAuth).not.toHaveBeenCalled();
  });

  it('hides the auth line for stdio servers, oauth = false and disabled non-authorized rows', () => {
    renderPanel([
      { ...server(), name: 'local', transport: 'stdio', command: 'echo', args: [], url: '', auth: 'none', oauth: oauth({ configured: false }) },
      { ...server(), name: 'noauth', auth: 'none', oauth: oauth({ enabled: false }) },
      { ...server(), name: 'off', enabled: false, auth: 'needs_auth' },
    ]);
    expect(container.querySelector('[data-testid="mcp-auth-local"]')).toBeNull();
    expect(container.querySelector('[data-testid="mcp-auth-noauth"]')).toBeNull();
    expect(container.querySelector('[data-testid="mcp-auth-off"]')).toBeNull();
    expect(container.textContent).not.toContain('Sign-in required');
  });

  it('never renders a client secret or token even when the host says one is stored', () => {
    renderPanel([
      server({
        auth: 'authorized',
        connected: true,
        tool_count: 1,
        oauth: oauth({ has_client_secret: true }),
      }),
    ]);
    const text = container.textContent ?? '';
    expect(text).toContain('Authorized');
    expect(text).not.toContain('client-secret');
    expect(text).not.toContain('access_token');
    expect(text).not.toContain('Bearer ');
  });
});

describe('McpServerModal — OAuth fields (T67)', () => {
  let container: HTMLDivElement;
  let root: Root;

  beforeEach(() => {
    container = document.createElement('div');
    document.body.appendChild(container);
    root = createRoot(container);
  });

  afterEach(() => {
    act(() => root.unmount());
    container.remove();
  });

  function renderModal(
    target: McpServerSetting | null,
    options: { existing?: McpServerSetting[]; disabled?: boolean } = {},
  ) {
    const onSave = vi.fn(async (_input: McpServerInput) => null);
    act(() => {
      root.render(
        createElement(McpServerModal, {
          server: target,
          existing: options.existing ?? [],
          disabled: options.disabled ?? false,
          onCancel: vi.fn(),
          onSave,
        }),
      );
    });
    return { onSave };
  }

  function input(id: string): HTMLInputElement {
    const element = container.querySelector<HTMLInputElement>(`#${id}`);
    expect(element).not.toBeNull();
    return element as HTMLInputElement;
  }

  async function submit(): Promise<void> {
    const form = container.querySelector<HTMLFormElement>('form.mcp-form');
    expect(form).not.toBeNull();
    await act(async () => {
      form?.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }));
    });
  }

  it('starts new entries on Auto and retains the selected revision across transport changes', async () => {
    const { onSave } = renderModal(null);
    const protocol = container.querySelector<HTMLSelectElement>('#mcp-protocol')!;
    expect(protocol.value).toBe('auto');
    expect(Array.from(protocol.options, (option) => option.value)).toEqual(['auto', '2026-07-28', 'legacy']);
    act(() => {
      protocol.value = '2026-07-28';
      protocol.dispatchEvent(new Event('change', { bubbles: true }));
    });
    expect(container.querySelector('#mcp-protocol-hint')?.textContent).toContain('sessionless');
    act(() => container.querySelector<HTMLInputElement>('[name="mcp-transport"][value="http"]')!.click());
    expect(protocol.value).toBe('2026-07-28');
    expect(onSave).not.toHaveBeenCalled();
    act(() => {
      setFieldValue(input('mcp-name'), 'modern', 6);
      setFieldValue(input('mcp-url'), 'https://example.test', 20);
    });
    await submit();
    expect(onSave).toHaveBeenCalledWith(expect.objectContaining({
      transport: 'http', protocol: '2026-07-28', name: 'modern',
    }));
  });

  it('keeps compatibility until the user chooses a protocol and leaves saved credentials blank', async () => {
    const { onSave } = renderModal(server({ header_keys: ['Authorization'] }));
    const protocol = container.querySelector<HTMLSelectElement>('#mcp-protocol')!;
    expect(protocol.selectedOptions[0]!.textContent).toBe('Compatibility');
    expect(container.querySelector('#mcp-protocol-hint')?.textContent).toContain('legacy initialization first');
    act(() => {
      protocol.value = 'legacy';
      protocol.dispatchEvent(new Event('change', { bubbles: true }));
    });
    expect(onSave).not.toHaveBeenCalled();
    await submit();
    expect(onSave.mock.calls[0]![0]).toMatchObject({
      protocol: 'legacy', headers: [{ key: 'Authorization', value: '' }], oauth: { clientSecret: '' },
    });
  });

  it('locks the protocol and refuses changes while the runtime is busy', async () => {
    const { onSave } = renderModal(server({ protocol: 'legacy' }), { disabled: true });
    const protocol = container.querySelector<HTMLSelectElement>('#mcp-protocol')!;
    expect(protocol.value).toBe('legacy');
    expect(protocol.disabled).toBe(true);
    await submit();
    expect(onSave).not.toHaveBeenCalled();
  });

  it('renders HTTP OAuth fields with the write-only secret kept blank', () => {
    renderModal(
      server({ oauth: oauth({ configured: true, client_id: 'client-1', scope: 'mcp:tools' }) }),
    );
    expect(container.querySelector('[data-testid="mcp-oauth-fields"]')).not.toBeNull();
    expect(input('mcp-oauth-client-id').value).toBe('client-1');
    expect(input('mcp-oauth-scope').value).toBe('mcp:tools');
    const secret = input('mcp-oauth-client-secret');
    expect(secret.type).toBe('password');
    expect(secret.value).toBe('');
    expect(secret.placeholder).toBe('Configured — leave blank to keep');
    expect(container.textContent).toContain('OAuth');
    expect(container.textContent).toContain('0600');
  });

  it('submits edited client id / scope and a replacement secret', async () => {
    const { onSave } = renderModal(server());
    await act(async () => {
      setFieldValue(input('mcp-oauth-client-id'), 'client-2', 'client-2'.length);
      setFieldValue(input('mcp-oauth-client-secret'), 'new-secret', 'new-secret'.length);
      setFieldValue(input('mcp-oauth-scope'), 'mcp:tools mcp:read', 'mcp:tools mcp:read'.length);
    });
    await submit();
    expect(onSave).toHaveBeenCalledTimes(1);
    const payload = onSave.mock.calls[0][0];
    expect(payload.oauth).toEqual({
      auto: true,
      clientId: 'client-2',
      clientSecret: 'new-secret',
      scope: 'mcp:tools mcp:read',
    });
  });

  it('leaving the secret blank keeps it (empty clientSecret) and auto stays on', async () => {
    const { onSave } = renderModal(server());
    await act(async () => {
      setFieldValue(input('mcp-oauth-client-id'), 'client-1', 'client-1'.length);
      setFieldValue(input('mcp-oauth-scope'), 'mcp:tools', 'mcp:tools'.length);
    });
    await submit();
    expect(onSave).toHaveBeenCalledTimes(1);
    expect(onSave.mock.calls[0][0].oauth).toEqual({
      auto: true,
      clientId: 'client-1',
      clientSecret: '',
      scope: 'mcp:tools',
    });
  });

  it('toggling OAuth off hides the fields and saves oauth = false (disabled: true)', async () => {
    const { onSave } = renderModal(server());
    const toggle = container.querySelector<HTMLButtonElement>(
      'button[role="switch"][aria-label="OAuth sign-in"]',
    );
    expect(toggle).not.toBeNull();
    await act(async () => {
      toggle?.click();
    });
    expect(container.querySelector('#mcp-oauth-client-id')).toBeNull();
    expect(container.textContent).toContain('OAuth is off for this server');
    await submit();
    expect(onSave).toHaveBeenCalledTimes(1);
    expect(onSave.mock.calls[0][0].oauth).toEqual({ disabled: true });
  });

  it('shows no OAuth section for stdio servers and omits oauth from the payload', async () => {
    const { onSave } = renderModal(
      server({
        name: 'local',
        transport: 'stdio',
        command: 'echo',
        args: ['hi'],
        url: '',
        oauth: oauth({ configured: false }),
      }),
    );
    expect(container.querySelector('[data-testid="mcp-oauth-fields"]')).toBeNull();
    expect(container.querySelector('#mcp-oauth-client-id')).toBeNull();
    await submit();
    expect(onSave).toHaveBeenCalledTimes(1);
    expect(onSave.mock.calls[0][0]).not.toHaveProperty('oauth');
  });

  it('adds a new HTTP server with OAuth defaults and validates long client ids inline', async () => {
    const { onSave } = renderModal(null);
    // Default transport is stdio → no OAuth fields; switch to HTTP.
    expect(container.querySelector('[data-testid="mcp-oauth-fields"]')).toBeNull();
    const radio = container.querySelector<HTMLInputElement>('input[name="mcp-transport"][value="http"]');
    await act(async () => {
      radio?.click();
    });
    expect(container.querySelector('[data-testid="mcp-oauth-fields"]')).not.toBeNull();
    await act(async () => {
      setFieldValue(input('mcp-name'), 'new-remote', 'new-remote'.length);
      setFieldValue(input('mcp-url'), 'https://mcp.example.test/mcp', 'https://mcp.example.test/mcp'.length);
      setFieldValue(input('mcp-oauth-client-id'), 'x'.repeat(520), 520);
    });
    await submit();
    expect(onSave).not.toHaveBeenCalled();
    expect(container.querySelector('#mcp-oauth-client-id-error')?.textContent).toContain(
      'characters or fewer',
    );
    // Fix the field → save succeeds; a new server sends auto:false + no secret.
    await act(async () => {
      setFieldValue(input('mcp-oauth-client-id'), '', 0);
    });
    await submit();
    expect(onSave).toHaveBeenCalledTimes(1);
    const payload = onSave.mock.calls[0][0];
    expect(payload.transport).toBe('http');
    expect(payload.oauth).toEqual({ auto: false, clientId: '', clientSecret: '', scope: '' });
  });
});
