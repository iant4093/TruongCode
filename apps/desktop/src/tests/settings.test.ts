// Pure Settings helpers (T6.3 + T9): OpenCode-order nav tabs, seven-permission
// metadata, Allow/Ask/Deny hints, pattern-rule notes, MCP transport labels, the
// read-only shortcuts reference, and the Models/Providers page grouping helpers.
// No DOM or Tauri required.
import { describe, expect, it } from 'vitest';
import type { McpImportPreview, McpServerSetting, ModelDto, SetupProvider } from '../contract';
import {
  PERMISSION_ACTION_META,
  PERMISSION_EFFECT_META,
  PERMISSION_PATTERN_MAX_CHARS,
  SUBAGENT_MODEL_MAX_CHARS,
  SETTINGS_TABS,
  filterSetupProviders,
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
  shortcutGroups,
  splitMcpArgs,
  splitProvidersByConnection,
  subagentModelLabel,
  titleModelLabel,
  validateSubagentModel,
  validatePermissionPattern,
  validateMcpServerForm,
} from '../lib/settings';

describe('settings tabs', () => {
  it('lists OpenCode-order settings pages incl. Worktrees and Server, with our advanced pages last (T9/T14/T37)', () => {
    expect(SETTINGS_TABS.map((tab) => tab.id)).toEqual([
      'preferences',
      'appearance',
      'notifications',
      'shortcuts',
      'providers',
      'models',
      'projects',
      'worktrees',
      'about',
      'server',
      'permissions',
      'mcp',
    ]);
    expect(SETTINGS_TABS.map((tab) => tab.label)).toEqual([
      'Preferences',
      'Appearance',
      'Notifications',
      'Shortcuts',
      'Providers',
      'Models',
      'Projects',
      'Worktrees',
      'About',
      'Server',
      'Permissions',
      'MCP servers',
    ]);
    // Notifications is real (T10); no fake pages for unimplemented categories.
    const ids = SETTINGS_TABS.map((tab) => tab.id) as string[];
    expect(ids.indexOf('notifications')).toBe(ids.indexOf('appearance') + 1);
    expect(ids.indexOf('server')).toBe(ids.indexOf('about') + 1);
    expect(ids.indexOf('worktrees')).toBe(ids.indexOf('projects') + 1);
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
  });

  it('shows the OpenCode free gateway as key-optional and available without a key (T16)', () => {
    const opencode = provider({ id: 'opencode', label: 'OpenCode (Free models)', key_required: false, key_source: 'missing' });
    const sections = splitProvidersByConnection([...providers, opencode]);
    expect(sections.available.map((p) => p.id)).toContain('opencode');
    expect(providerKeySourceLabel(opencode)).toBe('No key needed — free models via OpenCode public gateway');
    expect(providerKeySourceLabel({ ...opencode, key_source: 'environment' })).toBe('Key from OPENCODE_API_KEY (environment)');
    expect(providerKeySourceLabel({ ...opencode, key_source: 'stored' })).toBe('Key saved on this device');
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
  };

  it('builds a clean add form and prefills edit fields without any stored secret', () => {
    const blank = mcpFormFromServer(null);
    expect(blank).toMatchObject({
      name: '',
      transport: 'stdio',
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
        notices: ['`timeout` isn\'t supported; the default startup timeout applies.'],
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

describe('keyboard shortcuts reference', () => {
  it('groups real shortcuts into General, Tabs, Sessions, Composer, Models and Terminal', () => {
    const groups = shortcutGroups(true);
    expect(groups.map((group) => group.title)).toEqual([
      'General',
      'Tabs',
      'Sessions',
      'Composer',
      'Models',
      'Terminal',
    ]);
    const all = groups.flatMap((group) => group.rows);
    const keys = all.flatMap((row) => row.keys);
    for (const expected of ['⇧⌘P', '⌘K', '⇧⌘D', '⌘.', '⇧⌘.', '⇧⌘A', '⌘=', '⌘-', '⌘0', 'Ctrl+G', '⇧⌘F', '⌘B', '⌘,', '⌘T', '⌘N', '⌥↑', '⌥↓', '⌃R', 'Enter', '⌘Enter', '/model', '⌘F', '⌘G', '⇧⌘G', '⌘P', '⌘\\', '⌥⌘B', '⌘W', '⇧⌘T', '⌘1…⌘9', 'Ctrl+Tab', 'Ctrl+Shift+Tab', '⇧⌘B', '⌘J', '⌘C', '⌘V']) {
      expect(keys, expected).toContain(expected);
    }
    // Real command-palette and project-switcher chords.
    expect(keys).toContain('⇧⌘P');
    expect(keys).toContain('⌘O');
    expect(keys).toContain('⇧⌘O');
    // T28: the terminal group documents the real chords, and nothing is
    // fabricated (no archive/attach shortcuts).
    expect(keys.some((key) => /⌘U|⌘`/.test(key))).toBe(false);
    expect(keys).toContain('⌘J');
    const terminalGroup = groups.find((group) => group.id === 'terminal');
    expect(terminalGroup?.title).toBe('Terminal');
    expect(terminalGroup?.rows.find((row) => /Show or hide the integrated terminal/i.test(row.description))?.keys).toEqual(['⌘J']);
    expect(terminalGroup?.rows.find((row) => /Copy selected terminal text/i.test(row.description))?.keys).toEqual(['⌘C']);
    expect(terminalGroup?.rows.find((row) => /Paste into the terminal/i.test(row.description))?.keys).toEqual(['⌘V']);
    expect(terminalGroup?.note).toMatch(/terminal has focus it owns the keyboard/i);
    expect(all.some((row) => /archive/i.test(row.description))).toBe(false);
    for (const row of all) {
      expect(row.description.trim().length).toBeGreaterThan(0);
      expect(row.keys.length).toBeGreaterThan(0);
    }
    // Model picker and command palette are distinct shortcuts now.
    const palette = all.find((row) => row.description === 'Open the command palette');
    expect(palette?.keys).toEqual(['⇧⌘P']);
    const picker = all.find((row) => row.description === 'Open the composer model picker from any view');
    expect(picker?.keys).toEqual(['⌘K']);
    expect(groups.find((group) => group.id === 'models')?.note).toContain('non-reasoning models expose only Default');
    expect(all.find((row) => /auto-accept permissions/i.test(row.description))?.keys).toEqual(['⇧⌘A']);
    expect(all.find((row) => /stops? a running turn/i.test(row.description))?.keys).toEqual(['Esc', 'Ctrl+G']);
    expect(all.find((row) => /Find in the current session transcript/i.test(row.description))?.keys).toEqual(['⌘F']);
    expect(all.find((row) => /Find next \/ previous match/i.test(row.description))?.keys).toEqual(['⌘G', '⇧⌘G']);
    expect(all.find((row) => /Quick Open a workspace file/i.test(row.description))?.keys).toEqual(['⌘P']);
    // T32: the Files tree toggle is a real, documented chord.
    expect(all.find((row) => /Toggle the workspace Files tree/i.test(row.description))?.keys).toEqual(['⌘\\']);
    expect(all.find((row) => /closes find, Quick Open, the file viewer, the Files tree/i.test(row.description))).toBeTruthy();
    expect(all.find((row) => /Review changes in the current session/i.test(row.description))?.keys).toEqual(['⌥⌘B']);
    // T22 Tabs group: real tab chords, sidebar toggle in Side tabs.
    const tabsGroup = groups.find((group) => group.id === 'tabs');
    expect(tabsGroup?.title).toBe('Tabs');
    expect(tabsGroup?.rows.find((row) => row.description === 'New tab / session')?.keys).toEqual(['⌘T', '⌘N']);
    expect(tabsGroup?.rows.find((row) => row.description === 'Close active tab')?.keys).toEqual(['⌘W']);
    expect(tabsGroup?.rows.find((row) => row.description === 'Reopen closed tab')?.keys).toEqual(['⇧⌘T']);
    expect(tabsGroup?.rows.find((row) => row.description === 'Switch to tab 1–9')?.keys).toEqual(['⌘1…⌘9']);
    expect(tabsGroup?.rows.find((row) => row.description === 'Next / previous tab')?.keys).toEqual(['Ctrl+Tab', 'Ctrl+Shift+Tab']);
    expect(tabsGroup?.rows.find((row) => row.description === 'Toggle sidebar (Side tabs)')?.keys).toEqual(['⇧⌘B']);
  });

  it('uses Ctrl/Alt chords and Windows-style labels when not on macOS', () => {
    const groups = shortcutGroups(false);
    const keys = groups.flatMap((group) => group.rows).flatMap((row) => row.keys);
    for (const expected of ['Ctrl+K', 'Ctrl+Shift+P', 'Ctrl+Shift+D', 'Ctrl+.', 'Ctrl+Shift+.', 'Ctrl+Shift+A', 'Ctrl+=', 'Ctrl+-', 'Ctrl+0', 'Ctrl+G', 'Ctrl+Shift+F', 'Ctrl+B', 'Ctrl+,', 'Ctrl+T', 'Ctrl+N', 'Alt+↑', 'Alt+↓', 'Ctrl+R', 'Ctrl+Enter', 'Ctrl+F', 'Ctrl+Shift+G', 'Ctrl+P', 'Ctrl+\\', 'Ctrl+Shift+R', 'Ctrl+W', 'Ctrl+Shift+T', 'Ctrl+1…9', 'Ctrl+Shift+B', 'Ctrl+J', 'Ctrl+Shift+C', 'Ctrl+Shift+V']) {
      expect(keys, expected).toContain(expected);
    }
    expect(keys.some((key) => /[⌘⇧⌥⌃]/.test(key))).toBe(false);
    expect(groups.find((group) => group.id === 'composer')?.rows.some((row) => row.keys.includes('Shift+Enter'))).toBe(true);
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
});
