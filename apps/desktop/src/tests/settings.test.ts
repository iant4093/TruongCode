// Pure Settings helpers (T6.3 + T9): OpenCode-order nav tabs, seven-permission
// metadata, Allow/Ask/Deny hints, pattern-rule notes, MCP transport labels, the
// read-only shortcuts reference, and the Models/Providers page grouping helpers.
// No DOM or Tauri required.
import { describe, expect, it } from 'vitest';
import type { ModelDto, SetupProvider } from '../contract';
import {
  PERMISSION_ACTION_META,
  PERMISSION_EFFECT_META,
  SETTINGS_TABS,
  filterSetupProviders,
  groupModelsByProvider,
  mcpServerMeta,
  mcpTransportLabel,
  permissionEffectLabel,
  permissionEffectMeta,
  permissionLabel,
  permissionMeta,
  permissionPatternNote,
  providerKeySourceLabel,
  providerModelCount,
  shortcutGroups,
  splitProvidersByConnection,
} from '../lib/settings';

describe('settings tabs', () => {
  it('lists OpenCode-order settings pages with our advanced pages last (T9)', () => {
    expect(SETTINGS_TABS.map((tab) => tab.id)).toEqual([
      'preferences',
      'appearance',
      'notifications',
      'shortcuts',
      'providers',
      'models',
      'projects',
      'about',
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
      'About',
      'Permissions',
      'MCP servers',
    ]);
    // Notifications is real (T10); no fake pages for unimplemented categories.
    const ids = SETTINGS_TABS.map((tab) => tab.id) as string[];
    expect(ids.indexOf('notifications')).toBe(ids.indexOf('appearance') + 1);
    for (const omitted of ['extensions', 'worktrees', 'server', 'pairing', 'browser', 'experimental', 'questions']) {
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
  it('covers the seven canonical actions with labels and one-line descriptions', () => {
    expect(PERMISSION_ACTION_META.map((entry) => entry.action)).toEqual([
      'read',
      'edit',
      'glob',
      'grep',
      'shell',
      'webfetch',
      'subagent',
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

describe('keyboard shortcuts reference', () => {
  it('groups real shortcuts into General, Sessions, Composer and Models', () => {
    const groups = shortcutGroups(true);
    expect(groups.map((group) => group.title)).toEqual([
      'General',
      'Sessions',
      'Composer',
      'Models',
    ]);
    const all = groups.flatMap((group) => group.rows);
    const keys = all.flatMap((row) => row.keys);
    for (const expected of ['⇧⌘P', '⌘K', '⇧⌘D', '⌘.', '⇧⌘.', '⇧⌘A', '⌘=', '⌘-', '⌘0', 'Ctrl+G', '⇧⌘F', '⌘B', '⌘,', '⌘T', '⌘N', '⌥↑', '⌥↓', '⌃R', 'Enter', '⌘Enter', '/model']) {
      expect(keys, expected).toContain(expected);
    }
    // Real command-palette and project-switcher chords.
    expect(keys).toContain('⇧⌘P');
    expect(keys).toContain('⌘O');
    expect(keys).toContain('⇧⌘O');
    // Nothing fabricated: no archive, terminal toggle or attach shortcut.
    expect(keys.some((key) => /⌘U|⌘J|⌘`/.test(key))).toBe(false);
    expect(all.some((row) => /terminal|archive/i.test(row.description))).toBe(false);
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
  });

  it('uses Ctrl/Alt chords and Windows-style labels when not on macOS', () => {
    const groups = shortcutGroups(false);
    const keys = groups.flatMap((group) => group.rows).flatMap((row) => row.keys);
    for (const expected of ['Ctrl+K', 'Ctrl+Shift+P', 'Ctrl+Shift+D', 'Ctrl+.', 'Ctrl+Shift+.', 'Ctrl+Shift+A', 'Ctrl+=', 'Ctrl+-', 'Ctrl+0', 'Ctrl+G', 'Ctrl+Shift+F', 'Ctrl+B', 'Ctrl+,', 'Ctrl+T', 'Ctrl+N', 'Alt+↑', 'Alt+↓', 'Ctrl+R', 'Ctrl+Enter']) {
      expect(keys, expected).toContain(expected);
    }
    expect(keys.some((key) => /[⌘⇧⌥⌃]/.test(key))).toBe(false);
    expect(groups.find((group) => group.id === 'composer')?.rows.some((row) => row.keys.includes('Shift+Enter'))).toBe(true);
  });
});
