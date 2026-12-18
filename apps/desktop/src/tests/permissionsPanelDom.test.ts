// @vitest-environment jsdom
// T35 DOM-level tests: Settings → Permissions renders all nine canonical
// actions (including MCP tools) and the MCP row's per-tool pattern-rule editor
// adds/removes `[permissions.mcp]` rules through the existing callbacks.
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { PermissionsPanel } from '../components/SettingsPanels';
import type {
  PermissionAction,
  PermissionEffect,
  PermissionPatternRule,
  PermissionSetting,
  SettingsOverview,
} from '../contract';
import { setFieldValue } from '../lib/fieldEdit';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const ACTIONS: PermissionAction[] = [
  'read',
  'edit',
  'glob',
  'grep',
  'shell',
  'webfetch',
  'subagent',
  'mcp',
  'browser',
];

function rule(action: string, pattern: string, effect: PermissionEffect): PermissionPatternRule {
  return { action, pattern, effect };
}

function overview(mcpRules: PermissionPatternRule[]): SettingsOverview {
  const permissions: PermissionSetting[] = ACTIONS.map((action) => {
    if (action === 'mcp') {
      return {
        action,
        effect: 'ask',
        has_pattern_rules: mcpRules.length > 0,
        pattern_count: mcpRules.length,
        rules: mcpRules,
      };
    }
    return {
      action,
      effect: action === 'read' ? 'allow' : 'ask',
      has_pattern_rules: false,
      pattern_count: 0,
      rules: [],
    };
  });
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
    permissions,
    mcp_servers: [],
  };
}

describe('PermissionsPanel — MCP action', () => {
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
    data: SettingsOverview,
    overrides: Partial<{
      onSetPermission: (action: string, effect: PermissionEffect) => void;
      onAddPermissionRule: (
        action: string,
        pattern: string,
        effect: PermissionEffect,
      ) => Promise<boolean>;
      onRemovePermissionRule: (
        action: string,
        pattern: string,
        effect: PermissionEffect,
      ) => Promise<boolean>;
    }> = {},
  ) {
    const onSetPermission = overrides.onSetPermission ?? vi.fn();
    const onAddPermissionRule = overrides.onAddPermissionRule ?? vi.fn(async () => true);
    const onRemovePermissionRule = overrides.onRemovePermissionRule ?? vi.fn(async () => true);
    act(() => {
      root.render(
        createElement(PermissionsPanel, {
          phase: 'ready',
          busy: false,
          locked: false,
          overview: data,
          loading: false,
          error: null,
          pendingAction: null,
          actionError: null,
          onRetry: vi.fn(),
          onSetPermission,
          onAddPermissionRule,
          onRemovePermissionRule,
        }),
      );
    });
    return { onSetPermission, onAddPermissionRule, onRemovePermissionRule };
  }

  it('renders the MCP tools row among all nine actions with its rules expanded', async () => {
    const { onAddPermissionRule, onRemovePermissionRule } = renderPanel(
      overview([
        rule('mcp', 'qastdio_*', 'allow'),
        rule('mcp', 'qastdio_danger', 'deny'),
      ]),
    );
    const rows = container.querySelectorAll('.settings-permission-row');
    expect(rows.length).toBe(9);
    expect(
      Array.from(rows).map((row) => row.getAttribute('data-action')),
    ).toEqual(ACTIONS);

    const mcpRow = container.querySelector('[data-action="mcp"]') as HTMLElement | null;
    expect(mcpRow).not.toBeNull();
    const text = mcpRow!.textContent ?? '';
    expect(text).toContain('MCP tools');
    expect(text).toContain('mcp');
    expect(text).toContain('Call tools exposed by configured MCP servers.');
    expect(text).toContain('Ask — Prompts first');
    // Conservative mixed-table effect: the simple control warns it would replace rules.
    expect(text).toContain('Replaces 2 pattern rules for this action with one rule.');

    // The first action with rules (MCP) is expanded by default.
    const editor = mcpRow!.querySelector('#permission-rules-mcp');
    expect(editor).not.toBeNull();
    const list = mcpRow!.querySelector('[aria-label="MCP tools pattern rules"]');
    expect(list?.textContent).toContain('qastdio_*');
    expect(list?.textContent).toContain('Allow');
    expect(list?.textContent).toContain('qastdio_danger');
    expect(list?.textContent).toContain('Deny');

    // Removing a rule passes the action + pattern + effect to the host callback.
    const remove = mcpRow!.querySelector(
      'button[aria-label="Remove pattern rule qastdio_* (Allow)"]',
    ) as HTMLButtonElement | null;
    expect(remove).not.toBeNull();
    await act(async () => {
      remove!.click();
    });
    expect(onRemovePermissionRule).toHaveBeenCalledWith('mcp', 'qastdio_*', 'allow');
    expect(onAddPermissionRule).not.toHaveBeenCalled();
  });

  it('adds a per-tool MCP pattern rule with the chosen effect and clears the input', async () => {
    const { onAddPermissionRule } = renderPanel(
      overview([rule('mcp', 'qastdio_*', 'allow')]),
    );
    const mcpRow = container.querySelector('[data-action="mcp"]') as HTMLElement;
    const input = mcpRow.querySelector(
      'input[aria-label="Pattern for MCP tools"]',
    ) as HTMLInputElement;
    const select = mcpRow.querySelector(
      'select[aria-label="Effect for the new MCP tools rule"]',
    ) as HTMLSelectElement;
    expect(input).not.toBeNull();
    expect(select).not.toBeNull();

    await act(async () => {
      setFieldValue(input, 'qastdio_echo', 'qastdio_echo'.length);
      select.value = 'ask';
      select.dispatchEvent(new Event('change', { bubbles: true }));
      mcpRow
        .querySelector('form.settings-permission-rule-form')!
        .dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }));
    });

    expect(onAddPermissionRule).toHaveBeenCalledTimes(1);
    expect(onAddPermissionRule).toHaveBeenCalledWith('mcp', 'qastdio_echo', 'ask');
    expect(input.value).toBe('');
  });

  it('lets the simple control set the MCP action effect and opens the editor when collapsed', () => {
    const { onSetPermission } = renderPanel(overview([]));
    const mcpRow = container.querySelector('[data-action="mcp"]') as HTMLElement;
    expect(mcpRow.querySelector('#permission-rules-mcp')).toBeNull();

    const toggle = mcpRow.querySelector(
      'button[aria-controls="permission-rules-mcp"]',
    ) as HTMLButtonElement;
    act(() => {
      toggle.click();
    });
    expect(mcpRow.querySelector('#permission-rules-mcp')).not.toBeNull();
    expect(mcpRow.textContent).toContain('No pattern rules.');

    const deny = mcpRow.querySelector(
      'button[role="radio"][aria-label="Deny — Blocks the action"]',
    ) as HTMLButtonElement;
    expect(deny).not.toBeNull();
    act(() => {
      deny.click();
    });
    expect(onSetPermission).toHaveBeenCalledWith('mcp', 'deny');
  });
});
