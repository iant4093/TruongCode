// Pure Settings helpers (T6.3 + T9): OpenCode-order nav tabs, seven-permission
// metadata, Allow/Ask/Deny hints, pattern-rule notes, MCP transport labels, the
// editable shortcuts model (T39/T50/T54), and the Models/Providers page grouping helpers.
// No DOM or Tauri required.
import { describe, expect, it } from 'vitest';
import type { McpImportPreview, McpServerSetting, ModelDto, SetupProvider } from '../contract';
import {
  PERMISSION_ACTION_META,
  PERMISSION_EFFECT_META,
  GENERAL_MODEL_MAX_CHARS,
  PERMISSION_PATTERN_MAX_CHARS,
  SUBAGENT_MODEL_MAX_CHARS,
  SETTINGS_TABS,
  filterSetupProviders,
  generalModelLabel,
  groupModelsByProvider,
  mcpImportConfirmLabel,
  mcpImportCountLabel,
  mcpImportInitialSelection,
  mcpImportKeyCountLabel,
  mcpImportKindLabel,
  mcpImportOrderedSelection,
  mcpImportReplacementCount,
  mcpImportToggleSelection,
  mcpAddRow,
  mcpFormFromServer,
  mcpFormHasErrors,
  mcpRemoveRow,
  mcpServerInputFromForm,
  mcpServerMeta,
  mcpTransportLabel,
  mcpUpdateRow,
  permissionEffectLabel,
  permissionEffectMeta,
  permissionLabel,
  permissionMeta,
  permissionPatternNote,
  permissionRulesLabel,
  providerKeySourceLabel,
  providerModelCount,
  splitMcpArgs,
  splitProvidersByConnection,
  subagentModelLabel,
  titleModelLabel,
  validateGeneralModel,
  validateSubagentModel,
  validatePermissionPattern,
  validateMcpServerForm,
} from '../lib/settings';

describe('settings tabs', () => {
  it('lists OpenCode-order settings pages incl. Worktrees and Server, with our advanced pages last (T9/T14/T37/T107)', () => {
    expect(SETTINGS_TABS.map((tab) => tab.id)).toEqual([
      'preferences',
      'timeline',
      'appearance',
      'notifications',
      'shortcuts',
      'providers',
      'models',
      'commands',
      'agents',
      'skills',
      'projects',
      'worktrees',
      'about',
      'server',
      'permissions',
      'mcp',
      'secrets',
    ]);
    expect(SETTINGS_TABS.map((tab) => tab.label)).toEqual([
      'Preferences',
      'Timeline',
      'Appearance',
      'Notifications',
      'Shortcuts',
      'Providers',
      'Models',
      'Commands',
      'Agents',
      'Skills',
      'Projects',
      'Worktrees',
      'About',
      'Server',
      'Permissions',
      'MCP servers',
      'Secrets',
    ]);
    // Notifications is real (T10); no fake pages for unimplemented categories.
    const ids = SETTINGS_TABS.map((tab) => tab.id) as string[];
    expect(ids.indexOf('notifications')).toBe(ids.indexOf('appearance') + 1);
    expect(ids.indexOf('server')).toBe(ids.indexOf('about') + 1);
    expect(ids.indexOf('worktrees')).toBe(ids.indexOf('projects') + 1);
    // T79: the Commands manager sits right after Models; T82 adds the Agents
    // manager right after Commands; T86 adds the Skills manager right after
    // Agents (before Projects).
    expect(ids.indexOf('commands')).toBe(ids.indexOf('models') + 1);
    expect(ids.indexOf('agents')).toBe(ids.indexOf('commands') + 1);
    expect(ids.indexOf('skills')).toBe(ids.indexOf('agents') + 1);
    expect(ids.indexOf('projects')).toBe(ids.indexOf('skills') + 1);
    for (const omitted of ['extensions', 'pairing', 'browser', 'experimental', 'questions']) {
      expect(ids).not.toContain(omitted);
    }
  });
});

function model(overrides: Partial<ModelDto> & Pick<ModelDto, 'id' | 'provider'>): ModelDto {
  return {
    context_window: 128_000,
    max_output: 16_384,
    supports_thinking: false,
    supports_caching: false,
    reasoning_variants: [{ id: 'default', label: 'Default' }],
    input_cost_per_mtok: 0,
    output_cost_per_mtok: 0,
    ...overrides,
  };
}

function provider(overrides: Partial<SetupProvider> & Pick<SetupProvider, 'id' | 'label'>): SetupProvider {
  return {
    description: `${overrides.label} description`,
    env_var: `${overrides.id.toUpperCase()}_API_KEY`,
    key_source: 'missing',
    key_url: null,
    key_placeholder: 'sk-…',
    recommended_model: `${overrides.id}-model`,
    models: [{ id: `${overrides.id}-model`, label: `${overrides.label} model`, context_window: 128_000, reasoning: false }],
    key_required: true,
    custom: false,
    ...overrides,
  };
}

describe('models page helpers (T9)', () => {
  const models = [
    model({ id: 'claude-fable-5-2', provider: 'anthropic', supports_thinking: true }),
    model({ id: 'gpt-6.3-astra', provider: 'openai', supports_thinking: true }),
    model({ id: 'claude-sonnet-4-5', provider: 'anthropic', supports_thinking: true }),
    model({ id: 'meta/muse-ember-1.1:free', provider: 'openrouter', supports_thinking: true }),
    model({ id: 'llama3.1:8b', provider: 'ollama' }),
  ];

  it('groups models by provider in catalog order with friendly labels', () => {
    const result = groupModelsByProvider(models, '');
    expect(result.total).toBe(5);
    expect(result.matching).toBe(5);
    expect(result.groups.map((g) => g.providerId)).toEqual(['anthropic', 'openai', 'openrouter', 'ollama']);
    expect(result.groups[0]?.models.map((m) => m.id)).toEqual(['claude-fable-5-2', 'claude-sonnet-4-5']);
    expect(result.groups[0]?.providerLabel).toBe('Anthropic');
    expect(result.groups[3]?.providerLabel.toLowerCase()).toContain('ollama');
  });

  it('searches by friendly label, raw id, provider label or provider id', () => {
    expect(groupModelsByProvider(models, 'fable').groups.map((g) => g.providerId)).toEqual(['anthropic']);
    expect(groupModelsByProvider(models, 'fable').matching).toBe(1);
    expect(groupModelsByProvider(models, 'gpt-6.3').matching).toBe(1);
    expect(groupModelsByProvider(models, 'claude').matching).toBe(2);
    expect(groupModelsByProvider(models, 'openrouter').matching).toBe(1);
    expect(groupModelsByProvider(models, 'OLLAMA').matching).toBe(1);
    expect(groupModelsByProvider(models, 'zzz-nothing').groups).toEqual([]);
    expect(groupModelsByProvider(models, 'zzz-nothing').matching).toBe(0);
  });
});

describe('providers page helpers (T9)', () => {
  const providers = [
    provider({ id: 'anthropic', label: 'Anthropic (Claude)', key_source: 'environment', env_var: 'ANTHROPIC_API_KEY' }),
    provider({ id: 'openai', label: 'OpenAI (GPT)', key_source: 'stored', models: [
      { id: 'gpt-6.3-astra', label: 'GPT-6.3-astra', context_window: 1_050_000, reasoning: true },
      { id: 'gpt-4.1', label: 'GPT-4.1', context_window: 1_047_576, reasoning: false },
    ] }),
    provider({ id: 'google', label: 'Google (Gemini)', description: 'Gemini models for long-context coding.' }),
    provider({ id: 'ollama', label: 'ollama', custom: true, key_required: false, key_source: 'stored', env_var: 'OLLAMA_API_KEY' }),
  ];

  it('splits connected (env/stored) from available providers', () => {
    const sections = splitProvidersByConnection(providers);
    expect(sections.connected.map((p) => p.id)).toEqual(['anthropic', 'openai', 'ollama']);
    expect(sections.available.map((p) => p.id)).toEqual(['google']);
  });

  it('searches providers by label, id or description', () => {
    expect(filterSetupProviders(providers, 'gemini').map((p) => p.id)).toEqual(['google']);
    expect(filterSetupProviders(providers, 'openai').map((p) => p.id)).toEqual(['openai']);
    expect(filterSetupProviders(providers, '  ').length).toBe(4);
    expect(filterSetupProviders(providers, 'zzz')).toEqual([]);
    expect(filterSetupProviders(providers, 'OpEnAI Astra').map((p) => p.id)).toEqual(['openai']);
    expect(filterSetupProviders(providers, 'gpt-4.1').map((p) => p.id)).toEqual(['openai']);
    expect(filterSetupProviders(providers, 'astra 4.1')).toEqual([]);
    expect(filterSetupProviders(providers, 'ANTHROPIC_API_KEY')).toEqual([]);
  });

  it('shows OpenCode as requiring a real key (no keyless free gateway, T16)', () => {
    const opencode = provider({ id: 'opencode', label: 'OpenCode', key_required: true, key_source: 'missing' });
    const sections = splitProvidersByConnection([...providers, opencode]);
    expect(sections.available.map((p) => p.id)).toContain('opencode');
    expect(providerKeySourceLabel(opencode)).toBe('No key connected');
    expect(providerKeySourceLabel({ ...opencode, key_source: 'environment' })).toBe('Key from OPENCODE_API_KEY (environment)');
    expect(providerKeySourceLabel({ ...opencode, key_source: 'stored' })).toBe('Key saved on this device');
    // OpenCode models are never advertised as free/keyless.
    expect(opencode.key_required).toBe(true);
  });

  it('describes key sources honestly, including optional custom endpoints', () => {
    expect(providerKeySourceLabel(providers[0]!)).toBe('Key from ANTHROPIC_API_KEY (environment)');
    expect(providerKeySourceLabel(providers[1]!)).toBe('Key saved on this device');
    expect(providerKeySourceLabel(providers[2]!)).toBe('No key connected');
    expect(providerKeySourceLabel(providers[3]!)).toContain('key optional');
    expect(providerKeySourceLabel(provider({ id: 'x', label: 'X', custom: true, key_required: false, key_source: 'missing' }))).toBe('No key required — local endpoint');
    expect(providerModelCount(providers[1]!)).toBe('2 models');
    expect(providerModelCount(providers[2]!)).toBe('1 model');
  });
});

describe('permission metadata', () => {
  it('covers the nine canonical actions with labels and one-line descriptions', () => {
    expect(PERMISSION_ACTION_META.map((entry) => entry.action)).toEqual([
      'read',
      'edit',
      'glob',
      'grep',
      'shell',
      'webfetch',
      'subagent',
      'mcp',
      'browser',
    ]);
    for (const entry of PERMISSION_ACTION_META) {
      expect(entry.label.trim().length).toBeGreaterThan(0);
      expect(entry.description.trim().length).toBeGreaterThan(0);
    }
    expect(permissionLabel('edit')).toBe('Edit files');
    expect(permissionLabel('shell')).toBe('Shell commands');
    expect(permissionLabel('mystery')).toBe('Mystery');
    expect(permissionMeta('read').description).toContain('workspace');
  });

  it('maps Allow / Ask / Deny to labels and semantic hints', () => {
    expect(PERMISSION_EFFECT_META.map((entry) => entry.effect)).toEqual(['allow', 'ask', 'deny']);
    expect(PERMISSION_EFFECT_META.map((entry) => entry.label)).toEqual(['Allow', 'Ask', 'Deny']);
    expect(permissionEffectMeta('allow').hint).toBe('Runs silently');
    expect(permissionEffectMeta('ask').hint).toBe('Prompts first');
    expect(permissionEffectMeta('deny').hint).toBe('Blocks the action');
    expect(permissionEffectLabel('allow')).toBe('Allow');
    expect(permissionEffectLabel('deny')).toBe('Deny');
    // Unknown effects fall back to the engine default label (Ask), never blank.
    expect(permissionEffectMeta('weird').effect).toBe('ask');
    expect(permissionEffectLabel('weird')).toBe('Ask');
  });

  it('warns only when pattern rules will be replaced, with a singular/plural count', () => {
    expect(permissionPatternNote({ has_pattern_rules: false, pattern_count: 0 })).toBeNull();
    expect(permissionPatternNote({ has_pattern_rules: true, pattern_count: 1 })).toBe(
      'Replaces 1 pattern rule for this action with one rule.',
    );
    expect(permissionPatternNote({ has_pattern_rules: true, pattern_count: 3 })).toBe(
      'Replaces 3 pattern rules for this action with one rule.',
    );
  });
});

describe('MCP display helpers', () => {
  it('labels stdio and HTTP transports and enabled state', () => {
    expect(mcpTransportLabel('stdio')).toBe('stdio');
    expect(mcpTransportLabel('http')).toBe('HTTP');
    expect(mcpServerMeta({ transport: 'stdio', enabled: true })).toBe('stdio · Enabled');
    expect(mcpServerMeta({ transport: 'http', enabled: false })).toBe('HTTP · Disabled');
  });
});

describe('MCP management helpers (T13)', () => {
  const stdioServer: McpServerSetting = {
    name: 'local',
    transport: 'stdio',
    summary: 'node server.js --stdio',
    enabled: true,
    command: 'node',
    args: ['server.js', '--stdio'],
    url: '',
    env_keys: ['API_TOKEN', 'MODE'],
    header_keys: [],
    connected: true,
    tool_count: 3,
    prompt_count: 1,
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
  };
  const httpServer: McpServerSetting = {
    name: 'remote',
    transport: 'http',
    summary: 'https://mcp.example.test/mcp',
    enabled: false,
    command: '',
    args: [],
    url: 'https://mcp.example.test/mcp',
    env_keys: [],
    header_keys: ['Authorization'],
    connected: false,
    tool_count: 0,
    prompt_count: 0,
    resource_count: 0,
    resource_template_count: 0,
    has_instructions: false,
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
  };

  it('builds a clean add form and prefills edit fields without any stored secret', () => {
    const blank = mcpFormFromServer(null);
    expect(blank).toMatchObject({
      name: '',
      transport: 'stdio',
      protocol: 'auto',
      command: '',
      argsText: '',
      url: '',
      enabled: true,
      originalName: null,
      envRows: [],
      headerRows: [],
    });
    const edit = mcpFormFromServer(stdioServer);
    expect(edit.originalName).toBe('local');
    expect(edit.name).toBe('local');
    expect(edit.command).toBe('node');
    expect(edit.argsText).toBe('server.js\n--stdio');
    expect(edit.enabled).toBe(true);
    expect(edit.envRows).toEqual([
      { id: 'env-configured-0-API_TOKEN', key: 'API_TOKEN', value: '', configured: true },
      { id: 'env-configured-1-MODE', key: 'MODE', value: '', configured: true },
    ]);
    expect(edit.headerRows).toEqual([]);
    expect(JSON.stringify(edit)).not.toContain('secret');
    const httpEdit = mcpFormFromServer(httpServer);
    expect(httpEdit.transport).toBe('http');
    expect(httpEdit.url).toBe('https://mcp.example.test/mcp');
    expect(httpEdit.enabled).toBe(false);
    expect(httpEdit.headerRows).toEqual([
      {
        id: 'header-configured-0-Authorization',
        key: 'Authorization',
        value: '',
        configured: true,
      },
    ]);
  });

  it('round-trips each configured protocol and omits it on edits of unversioned registrations', () => {
    for (const target of [stdioServer, httpServer]) {
      const old = mcpServerInputFromForm(mcpFormFromServer(target));
      expect(old).not.toHaveProperty('protocol');
      for (const protocol of ['auto', 'legacy', '2026-07-28'] as const) {
        const edited = mcpFormFromServer({ ...target, protocol });
        expect(edited.protocol).toBe(protocol);
        expect(mcpServerInputFromForm(edited)).toEqual({ ...old, protocol });
      }
    }
  });

  it('splits arguments one per line and ignores blank lines', () => {
    expect(splitMcpArgs('-y\r\n@linear/mcp-server\n\n  --stdio  \n')).toEqual([
      '-y',
      '@linear/mcp-server',
      '--stdio',
    ]);
    expect(splitMcpArgs('   \n\n')).toEqual([]);
  });

  it('adds, updates and removes rows while recording removed stored keys', () => {
    let form = mcpFormFromServer(stdioServer);
    form = mcpAddRow(form, 'env', 'env-new-1');
    expect(form.envRows).toHaveLength(3);
    expect(form.envRows[2]).toMatchObject({ key: '', value: '', configured: false });
    form = mcpUpdateRow(form, 'env', 'env-new-1', { key: 'EXTRA', value: 'value-1' });
    expect(form.envRows[2]).toMatchObject({ key: 'EXTRA', value: 'value-1' });
    // Removing a new row does not mark a stored key for deletion.
    form = mcpRemoveRow(form, 'env', 'env-new-1');
    expect(form.removedEnvKeys).toEqual([]);
    // Removing a configured row records the stored key and drops the row.
    form = mcpRemoveRow(form, 'env', 'env-configured-0-API_TOKEN');
    expect(form.envRows.map((row) => row.key)).toEqual(['MODE']);
    expect(form.removedEnvKeys).toEqual(['API_TOKEN']);
    expect(mcpRemoveRow(form, 'env', 'missing-id')).toBe(form);

    let http = mcpFormFromServer(httpServer);
    http = mcpRemoveRow(http, 'header', 'header-configured-0-Authorization');
    expect(http.headerRows).toEqual([]);
    expect(http.removedHeaderKeys).toEqual(['Authorization']);
  });

  it('maps stdio and HTTP form state to the exact upsert payload', () => {
    let form = mcpFormFromServer(null);
    form = {
      ...form,
      name: '  local  ',
      command: '  node  ',
      argsText: 'server.js\n--stdio\n',
      envRows: [
        { id: 'e1', key: 'API_TOKEN', value: 'secret-1', configured: false },
        { id: 'e2', key: '  ', value: '   ', configured: false },
        { id: 'e3', key: 'MODE', value: 'test', configured: false },
      ],
      headerRows: [{ id: 'h1', key: 'Ignored', value: 'ignored', configured: false }],
    };
    expect(mcpServerInputFromForm(form)).toEqual({
      name: 'local',
      originalName: null,
      transport: 'stdio',
      protocol: 'auto',
      command: 'node',
      args: ['server.js', '--stdio'],
      url: '',
      env: [
        { key: 'API_TOKEN', value: 'secret-1' },
        { key: 'MODE', value: 'test' },
      ],
      headers: [],
      removeEnvKeys: [],
      removeHeaderKeys: [],
      enabled: true,
    });

    // Edit an HTTP server: blank stored Authorization stays, X-Trace is removed
    // explicitly, a new header is added; stdio fields are never sent.
    let http = mcpFormFromServer(httpServer);
    http = mcpAddRow(http, 'header', 'header-new-1');
    http = mcpUpdateRow(http, 'header', 'header-new-1', { key: 'X-Trace', value: 'on' });
    http = mcpUpdateRow(http, 'header', 'header-configured-0-Authorization', {
      value: '',
    });
    http = {
      ...http,
      command: 'ignored',
      argsText: 'ignored',
      envRows: [{ id: 'e', key: 'IGNORED', value: 'ignored', configured: false }],
    };
    expect(mcpServerInputFromForm(http)).toEqual({
      name: 'remote',
      originalName: 'remote',
      transport: 'http',
      command: '',
      args: [],
      url: 'https://mcp.example.test/mcp',
      env: [],
      headers: [
        { key: 'Authorization', value: '' },
        { key: 'X-Trace', value: 'on' },
      ],
      removeEnvKeys: [],
      removeHeaderKeys: [],
      enabled: false,
      oauth: {
        auto: false,
        clientId: '',
        clientSecret: '',
        scope: '',
      },
    });
    http = mcpRemoveRow(http, 'header', 'header-configured-0-Authorization');
    expect(mcpServerInputFromForm(http).removeHeaderKeys).toEqual(['Authorization']);
    expect(mcpServerInputFromForm(http).headers).toEqual([{ key: 'X-Trace', value: 'on' }]);

    // Edit a stdio server: configured blank rows are sent as blank (keep), a
    // provided value replaces, and explicit removals travel as key lists.
    let stdio = mcpFormFromServer(stdioServer);
    stdio = mcpUpdateRow(stdio, 'env', 'env-configured-1-MODE', { value: 'prod' });
    stdio = mcpRemoveRow(stdio, 'env', 'env-configured-0-API_TOKEN');
    expect(mcpServerInputFromForm(stdio)).toMatchObject({
      name: 'local',
      originalName: 'local',
      transport: 'stdio',
      command: 'node',
      args: ['server.js', '--stdio'],
      env: [{ key: 'MODE', value: 'prod' }],
      removeEnvKeys: ['API_TOKEN'],
      removeHeaderKeys: [],
      enabled: true,
    });
  });

  it('validates names, collisions, transports and required fields inline', () => {
    const ok = validateMcpServerForm(
      { ...mcpFormFromServer(null), name: 'local', command: 'node' },
      [httpServer],
    );
    expect(mcpFormHasErrors(ok)).toBe(false);
    const blank = validateMcpServerForm(mcpFormFromServer(null), []);
    expect(blank.name).toContain('Enter a server name');
    expect(blank.command).toContain('Enter the command');
    expect(mcpFormHasErrors(blank)).toBe(true);
    expect(
      validateMcpServerForm({ ...mcpFormFromServer(null), name: 'Bad Name', command: 'node' }, [])
        .name,
    ).toContain('Use lowercase letters');
    expect(
      validateMcpServerForm({ ...mcpFormFromServer(null), name: '_bad', command: 'node' }, [])
        .name,
    ).toContain('Use lowercase letters');
    expect(
      validateMcpServerForm({ ...mcpFormFromServer(null), name: 'a'.repeat(65), command: 'node' }, [])
        .name,
    ).toContain('64 characters or fewer');
    // Add collision vs edit of the same server vs edit rename collision.
    expect(
      validateMcpServerForm({ ...mcpFormFromServer(null), name: 'remote', transport: 'http', url: 'https://x.test/mcp' }, [httpServer]).name,
    ).toContain('already exists');
    expect(
      validateMcpServerForm(mcpFormFromServer(httpServer), [httpServer, stdioServer]).name,
    ).toBeNull();
    expect(
      validateMcpServerForm({ ...mcpFormFromServer(httpServer), name: 'local' }, [httpServer, stdioServer]).name,
    ).toContain('already exists');

    // stdio: command/args validation; env rows validated, stored blank rows are valid.
    expect(
      validateMcpServerForm({ ...mcpFormFromServer(null), name: 's', command: '   ' }, []).command,
    ).toContain('Enter the command');
    expect(
      validateMcpServerForm(
        { ...mcpFormFromServer(null), name: 's', command: 'node', argsText: 'a\n'.repeat(65) },
        [],
      ).args,
    ).toContain('at most 64 arguments');
    expect(
      validateMcpServerForm(
        { ...mcpFormFromServer(null), name: 's', command: 'node', argsText: 'x'.repeat(2049) },
        [],
      ).args,
    ).toContain('2048 characters or fewer');
    // A stored configured row with a blank value is valid (keep secret).
    expect(validateMcpServerForm(mcpFormFromServer(stdioServer), [stdioServer]).env).toBeNull();
    let withBlankNew = mcpAddRow(mcpFormFromServer(stdioServer), 'env', 'env-new-1');
    withBlankNew = mcpUpdateRow(withBlankNew, 'env', 'env-new-1', { key: 'NEW_KEY' });
    expect(validateMcpServerForm(withBlankNew, [stdioServer]).env).toContain(
      'Enter a value for environment variable `NEW_KEY`',
    );
    let badKey = mcpAddRow(mcpFormFromServer(stdioServer), 'env', 'env-new-1');
    badKey = mcpUpdateRow(badKey, 'env', 'env-new-1', { key: 'NOT-VALID', value: 'x' });
    expect(validateMcpServerForm(badKey, [stdioServer]).env).toContain(
      'Invalid environment variable name `NOT-VALID`',
    );
    let duplicate = mcpAddRow(mcpFormFromServer(stdioServer), 'env', 'env-new-1');
    duplicate = mcpUpdateRow(duplicate, 'env', 'env-new-1', { key: 'MODE', value: 'x' });
    expect(validateMcpServerForm(duplicate, [stdioServer]).env).toContain(
      'Duplicate environment variable `MODE`',
    );
    let controlValue = mcpAddRow(mcpFormFromServer(stdioServer), 'env', 'env-new-1');
    controlValue = mcpUpdateRow(controlValue, 'env', 'env-new-1', {
      key: 'EXTRA',
      value: 'line1\nline2',
    });
    expect(validateMcpServerForm(controlValue, [stdioServer]).env).toContain(
      'cannot contain control characters',
    );
    let orphanValue = mcpAddRow(mcpFormFromServer(stdioServer), 'env', 'env-new-1');
    orphanValue = mcpUpdateRow(orphanValue, 'env', 'env-new-1', { value: 'orphan' });
    expect(validateMcpServerForm(orphanValue, [stdioServer]).env).toContain(
      'Enter a name for each environment variable',
    );

    // HTTP: URL rules mirrored from the host.
    const httpBase = { ...mcpFormFromServer(null), name: 'web', transport: 'http' as const };
    expect(validateMcpServerForm(httpBase, []).url).toContain('Enter the server URL');
    expect(validateMcpServerForm({ ...httpBase, url: 'ftp://x.test/mcp' }, []).url).toContain(
      'must start with `http://` or `https://`',
    );
    expect(validateMcpServerForm({ ...httpBase, url: 'https:///mcp' }, []).url).toContain(
      'full server URL with a host',
    );
    expect(validateMcpServerForm({ ...httpBase, url: 'https://mcp example.test' }, []).url).toContain(
      'cannot contain spaces',
    );
    expect(
      validateMcpServerForm({ ...httpBase, url: 'http://localhost:3000/mcp' }, []).url,
    ).toBeNull();
    expect(
      validateMcpServerForm({ ...httpBase, url: 'https://mcp.example.test/mcp' }, []).url,
    ).toBeNull();
    // Headers: invalid names, blank new values; configured blank values are valid.
    expect(validateMcpServerForm(mcpFormFromServer(httpServer), [httpServer]).headers).toBeNull();
    let badHeader = mcpAddRow(mcpFormFromServer(httpServer), 'header', 'header-new-1');
    badHeader = mcpUpdateRow(badHeader, 'header', 'header-new-1', {
      key: 'Bad Header',
      value: 'x',
    });
    expect(validateMcpServerForm(badHeader, [httpServer]).headers).toContain(
      'Invalid header name `Bad Header`',
    );
    let blankHeader = mcpAddRow(mcpFormFromServer(httpServer), 'header', 'header-new-1');
    blankHeader = mcpUpdateRow(blankHeader, 'header', 'header-new-1', { key: 'X-New' });
    expect(validateMcpServerForm(blankHeader, [httpServer]).headers).toContain(
      'Enter a value for header `X-New`',
    );
  });
});

describe('OpenCode MCP import helpers (T29)', () => {
  const preview: McpImportPreview = {
    review_id: 'test-review',
    path: '/Users/me/opencode.json',
    file_name: 'opencode.json',
    notices: ['Ignored legacy `mcp.old` because `mcp.servers.old` also defines it.'],
    servers: [
      {
        name: 'linear',
        kind: 'local',
        summary: 'npx -y @linear/mcp-server --stdio',
        env_keys: ['LINEAR_API_KEY', 'LINEAR_TEAM'],
        header_keys: [],
        enabled: true,
        importable: true,
        replaces_existing: false,
        timeout: { startup: 10 },
        notices: ['Server `timeout` settings override file defaults by phase.'],
      },
      {
        name: 'docs',
        kind: 'remote',
        summary: 'https://mcp.example.test/mcp',
        env_keys: [],
        header_keys: ['Authorization'],
        enabled: false,
        importable: true,
        replaces_existing: true,
        notices: ['OAuth isn\'t supported; imported as a plain remote server.'],
      },
      {
        name: 'many',
        kind: 'remote',
        summary: 'https://many.example.test/mcp',
        env_keys: [],
        header_keys: ['Authorization', 'X-Trace'],
        enabled: true,
        importable: true,
        replaces_existing: true,
        notices: [],
      },
      {
        name: 'Bad Name',
        kind: 'local',
        summary: 'node broken.js',
        env_keys: ['SECRET_KEY'],
        header_keys: [],
        enabled: true,
        importable: false,
        replaces_existing: false,
        notices: ['Use lowercase letters, numbers, `-` or `_` for the server name (start with a letter or number).'],
      },
    ],
  };

  it('labels kind and secret-free env/header key counts', () => {
    expect(mcpImportKindLabel('local')).toBe('Local');
    expect(mcpImportKindLabel('remote')).toBe('Remote');
    expect(mcpImportKeyCountLabel(preview.servers[0])).toBe('2 env');
    expect(mcpImportKeyCountLabel(preview.servers[1])).toBe('1 header');
    expect(mcpImportKeyCountLabel(preview.servers[2])).toBe('2 headers');
    expect(
      mcpImportKeyCountLabel({
        ...preview.servers[0],
        env_keys: [],
      }),
    ).toBeNull();
    expect(
      mcpImportKeyCountLabel({
        ...preview.servers[1],
        header_keys: [],
      }),
    ).toBeNull();
    // Only key names/counts are exposed; the preview type has no value fields.
    const wire = JSON.stringify(preview);
    expect(wire).not.toContain('sk-');
    expect(wire).not.toContain('Bearer ');
  });

  it('selects every importable server by default and ignores non-importable rows', () => {
    expect(mcpImportInitialSelection(preview)).toEqual(['linear', 'docs', 'many']);
    expect(mcpImportInitialSelection({ ...preview, servers: [] })).toEqual([]);
    expect(
      mcpImportInitialSelection({
        ...preview,
        servers: preview.servers.filter((server) => !server.importable),
      }),
    ).toEqual([]);

    const initial = mcpImportInitialSelection(preview);
    const afterDeselect = mcpImportToggleSelection(initial, 'docs', preview);
    expect(afterDeselect).toEqual(['linear', 'many']);
    expect(initial).toEqual(['linear', 'docs', 'many']); // input not mutated
    expect(mcpImportToggleSelection(afterDeselect, 'docs', preview)).toEqual([
      'linear',
      'many',
      'docs',
    ]);
    // Non-importable and unknown names can never be selected.
    expect(mcpImportToggleSelection(initial, 'Bad Name', preview)).toEqual(initial);
    expect(mcpImportToggleSelection(initial, 'ghost', preview)).toEqual(initial);
  });

  it('orders the selected names by preview order and drops unknown/non-importable names', () => {
    expect(mcpImportOrderedSelection(['many', 'linear', 'docs'], preview)).toEqual([
      'linear',
      'docs',
      'many',
    ]);
    expect(mcpImportOrderedSelection(['Bad Name', 'ghost', 'docs'], preview)).toEqual(['docs']);
    expect(mcpImportOrderedSelection([], preview)).toEqual([]);
  });

  it('builds confirm labels and review counts for all selection states', () => {
    expect(mcpImportConfirmLabel(0)).toBe('Import');
    expect(mcpImportConfirmLabel(1)).toBe('Import 1 server');
    expect(mcpImportConfirmLabel(2)).toBe('Import 2 servers');
    expect(mcpImportConfirmLabel(4)).toBe('Import 4 servers');

    expect(mcpImportCountLabel(preview)).toBe('3 of 4 servers can be imported');
    expect(
      mcpImportCountLabel({
        ...preview,
        servers: preview.servers.filter((server) => server.importable),
      }),
    ).toBe('3 servers found');
    expect(
      mcpImportCountLabel({ ...preview, servers: [preview.servers[0]] }),
    ).toBe('1 server found');
    expect(
      mcpImportCountLabel({ ...preview, servers: [preview.servers[3]] }),
    ).toBe('0 of 1 server can be imported');
    expect(mcpImportCountLabel({ ...preview, servers: [] })).toBe('No servers');
  });

  it('counts selected servers that would replace an existing global server', () => {
    expect(mcpImportReplacementCount(['linear', 'docs', 'many'], preview)).toBe(2);
    expect(mcpImportReplacementCount(['linear'], preview)).toBe(0);
    expect(mcpImportReplacementCount(['docs'], preview)).toBe(1);
    expect(mcpImportReplacementCount(['Bad Name', 'ghost'], preview)).toBe(0);
    expect(mcpImportReplacementCount([], preview)).toBe(0);
  });
});

describe('permission pattern rules + title model helpers (T19)', () => {
  it('validates pattern input like the host: non-empty, bounded and control-free', () => {
    expect(validatePermissionPattern('git *')).toBeNull();
    expect(validatePermissionPattern('  src/**  ')).toBeNull();
    expect(validatePermissionPattern('https://*.example.test')).toBeNull();
    expect(validatePermissionPattern('')).toContain('Enter a permission pattern');
    expect(validatePermissionPattern('   ')).toContain('Enter a permission pattern');
    expect(validatePermissionPattern('a'.repeat(PERMISSION_PATTERN_MAX_CHARS))).toBeNull();
    expect(validatePermissionPattern('a'.repeat(PERMISSION_PATTERN_MAX_CHARS + 1))).toContain(
      'characters or fewer',
    );
    expect(validatePermissionPattern('git *\nrm *')).toContain('control characters');
    expect(validatePermissionPattern('git *\u0007')).toContain('control characters');
  });

  it('labels the expandable pattern-rules toggle with the rule count', () => {
    expect(permissionRulesLabel({ rules: [] })).toBe('Pattern rules');
    expect(
      permissionRulesLabel({
        rules: [{ action: 'shell', pattern: 'git *', effect: 'allow' }],
      }),
    ).toBe('Pattern rules (1)');
    expect(
      permissionRulesLabel({
        rules: [
          { action: 'shell', pattern: '*', effect: 'ask' },
          { action: 'shell', pattern: 'git *', effect: 'allow' },
        ],
      }),
    ).toBe('Pattern rules (2)');
  });

  it('labels the title-generation model as Automatic or Provider / friendly name', () => {
    const models = [
      model({ id: 'muse-ember-1.1', provider: 'meta' }),
      model({ id: 'claude-fable-5-2', provider: 'anthropic' }),
    ];
    expect(titleModelLabel(models, null)).toBe('Automatic');
    expect(titleModelLabel(models, 'muse-ember-1.1')).toBe('Meta / Muse Ember 1.1');
    expect(titleModelLabel(models, 'claude-fable-5-2')).toBe('Anthropic / Claude Fable 5.2');
    // A removed/unknown configured id still renders something readable.
    expect(titleModelLabel(models, 'removed-model').length).toBeGreaterThan(0);
  });

  it('labels the subagent model as Automatic or Provider / friendly name (T41)', () => {
    const models = [
      model({ id: 'muse-ember-1.1', provider: 'meta' }),
      model({ id: 'claude-fable-5-2', provider: 'anthropic' }),
    ];
    expect(subagentModelLabel(models, null)).toBe('Automatic');
    expect(subagentModelLabel(models, 'muse-ember-1.1')).toBe('Meta / Muse Ember 1.1');
    expect(subagentModelLabel(models, 'claude-fable-5-2')).toBe(
      'Anthropic / Claude Fable 5.2',
    );
    expect(subagentModelLabel(models, 'removed-model').length).toBeGreaterThan(0);
  });

  it('validates subagent model input like the host: trimmed, bounded and control-free (T41)', () => {
    expect(validateSubagentModel('claude-haiku-4-5')).toBeNull();
    expect(validateSubagentModel('  claude-haiku-4-5  ')).toBeNull();
    expect(validateSubagentModel('')).toContain('Choose a subagent model');
    expect(validateSubagentModel('   ')).toContain('Choose a subagent model');
    expect(validateSubagentModel('a'.repeat(SUBAGENT_MODEL_MAX_CHARS))).toBeNull();
    expect(validateSubagentModel('a'.repeat(SUBAGENT_MODEL_MAX_CHARS + 1))).toContain(
      'characters or fewer',
    );
    expect(validateSubagentModel('bad\nmodel')).toContain('control characters');
    expect(validateSubagentModel('bad\u0007model')).toContain('control characters');
  });

  it('labels the General subagent model as Automatic or Provider / friendly name (T47)', () => {
    const models = [
      model({ id: 'muse-ember-1.1', provider: 'meta' }),
      model({ id: 'claude-fable-5-2', provider: 'anthropic' }),
    ];
    expect(generalModelLabel(models, null)).toBe('Automatic');
    expect(generalModelLabel(models, 'muse-ember-1.1')).toBe('Meta / Muse Ember 1.1');
    expect(generalModelLabel(models, 'claude-fable-5-2')).toBe(
      'Anthropic / Claude Fable 5.2',
    );
    // A removed/unknown configured id still renders something readable.
    expect(generalModelLabel(models, 'removed-model').length).toBeGreaterThan(0);
    // Explore and General labels share the same catalog formatting.
    expect(generalModelLabel(models, 'muse-ember-1.1')).toBe(
      subagentModelLabel(models, 'muse-ember-1.1'),
    );
  });

  it('validates General subagent model input like the host: trimmed, bounded and control-free (T47)', () => {
    expect(validateGeneralModel('claude-haiku-4-5')).toBeNull();
    expect(validateGeneralModel('  claude-haiku-4-5  ')).toBeNull();
    expect(validateGeneralModel('')).toContain('Choose a general subagent model');
    expect(validateGeneralModel('   ')).toContain('Choose a general subagent model');
    expect(validateGeneralModel('a'.repeat(GENERAL_MODEL_MAX_CHARS))).toBeNull();
    expect(validateGeneralModel('a'.repeat(GENERAL_MODEL_MAX_CHARS + 1))).toContain(
      'characters or fewer',
    );
    expect(validateGeneralModel('bad\nmodel')).toContain('control characters');
    expect(validateGeneralModel('bad\u0007model')).toContain('control characters');
    // The Explore validator keeps its own independent message.
    expect(validateSubagentModel('   ')).toContain('Choose a subagent model');
    expect(validateSubagentModel('   ')).not.toContain('general');
  });
});
