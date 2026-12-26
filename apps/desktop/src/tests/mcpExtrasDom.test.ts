// @vitest-environment jsdom
// T57 DOM-level test: Settings → MCP shows per-server capability counts
// (tools/prompts/resources/templates/instructions) for connected servers and a
// clear "Not connected" state otherwise, without exposing instructions text.
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { McpPanel } from '../components/SettingsPanels';
import type { McpServerSetting, SettingsOverview } from '../contract';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

function server(overrides: Partial<McpServerSetting>): McpServerSetting {
  return {
    name: 'demo',
    transport: 'stdio',
    summary: 'demo-mcp --stdio',
    enabled: true,
    command: 'demo-mcp',
    args: ['--stdio'],
    url: '',
    env_keys: ['DEMO_TOKEN'],
    header_keys: [],
    connected: true,
    tool_count: 3,
    prompt_count: 2,
    resource_count: 2,
    resource_template_count: 1,
    has_instructions: true,
    auth: 'none',
    auth_message: null,
    oauth: {
      enabled: true,
      configured: false,
      client_id: null,
      has_client_secret: false,
      scope: null,
      redirect_uri: null,
      auth_server_metadata_url: null,
    },
    ...overrides,
  };
}

function overview(mcpServers: McpServerSetting[]): SettingsOverview {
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
    mcp_servers: mcpServers,
  };
}

describe('McpPanel — connected capability summary (T57)', () => {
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

  function renderPanel(data: SettingsOverview) {
    const noop = vi.fn();
    const asyncNoop = vi.fn(async () => null);
    act(() => {
      root.render(
        createElement(McpPanel, {
          workspacePath: '/work',
          sessionId: null,
          phase: 'ready',
          busy: false,
          locked: false,
          overview: data,
          loading: false,
          error: null,
          onRetry: noop,
          onUpsertServer: asyncNoop,
          onDeleteServer: asyncNoop,
          onSetServerEnabled: asyncNoop,
          onApplyImport: asyncNoop,
          onStartMcpOAuth: asyncNoop,
          onSignOutMcp: asyncNoop,
          onRetryMcpAuth: asyncNoop,
        }),
      );
    });
  }

  it('shows tools, prompts, resources, templates and instructions counts for a connected server', () => {
    renderPanel(
      overview([
        server({}),
        server({
          name: 'off',
          connected: false,
          tool_count: 0,
          prompt_count: 0,
          resource_count: 0,
          resource_template_count: 0,
          has_instructions: false,
        }),
        server({ name: 'disabled', enabled: false, connected: false }),
      ]),
    );
    const demo = container.querySelector('[data-testid="mcp-capabilities-demo"]');
    expect(demo).not.toBeNull();
    const demoText = demo?.textContent ?? '';
    expect(demoText).toContain('3 tools');
    expect(demoText).toContain('2 prompts');
    expect(demoText).toContain('2 resources (+1 templates)');
    expect(demoText).toContain('server instructions');

    const off = container.querySelector('[data-testid="mcp-capabilities-off"]');
    expect(off?.textContent ?? '').toContain('Not connected');
    expect(off?.textContent ?? '').not.toContain('tools');

    // Disabled rows show no capability summary at all.
    expect(container.querySelector('[data-testid="mcp-capabilities-disabled"]')).toBeNull();
    // Instructions text is never rendered in the settings card; only the indicator.
    expect(container.textContent ?? '').not.toContain('Always cite the source');
  });

  it('uses singular labels for a one-of-each server and omits templates when zero', () => {
    renderPanel(
      overview([
        server({
          name: 'solo',
          tool_count: 1,
          prompt_count: 1,
          resource_count: 1,
          resource_template_count: 0,
          has_instructions: false,
        }),
      ]),
    );
    const solo = container.querySelector('[data-testid="mcp-capabilities-solo"]');
    const text = solo?.textContent ?? '';
    expect(text).toContain('1 tool');
    expect(text).not.toContain('1 tools');
    expect(text).toContain('1 prompt');
    expect(text).toContain('1 resource');
    expect(text).not.toContain('templates');
    expect(text).not.toContain('server instructions');
  });
});
