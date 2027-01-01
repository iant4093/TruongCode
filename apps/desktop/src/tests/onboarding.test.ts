// Pure onboarding decisions: provider preselect/recommended badges, key-source
// copy and input/validation rules, model defaults/labels, workspace validation
// and the exact `complete_setup` payload. No DOM or Tauri required.
import { describe, expect, it } from 'vitest';
import type { SetupInfo, SetupProvider } from '../contract';
import {
  CONNECT_STEP_EYEBROW,
  CUSTOM_STEP_EYEBROW,
  EMPTY_CUSTOM_PROVIDER_DRAFT,
  KEY_DETECTED_LABEL,
  POPULAR_PROVIDER_IDS,
  PROVIDER_STEP_EYEBROW,
  RECOMMENDED_LABEL,
  WORKSPACE_STEP_EYEBROW,
  buildCompleteSetupRequest,
  buildCustomSetupRequest,
  setupWorkspaceKey,
  setupRouteRevision,
  sameSetupRoute,
  canChangeStoredKey,
  canKeepStoredKey,
  customSetupSummary,
  gatewayReplacement,
  missingGatewayModels,
  connectHeading,
  connectSubtitleFor,
  filterModels,
  formatContextWindow,
  initialModelFor,
  initialProviderId,
  keyDetectedLabel,
  keyInputNeeded,
  keyStatusFor,
  keySummaryFor,
  modelCountLabel,
  modelOptionLabel,
  modelOptionsFor,
  parseModelIds,
  providerAccessHint,
  providerBlurb,
  providerBrowser,
  providerById,
  providerChoices,
  providerShortName,
  slugifyProviderId,
  validateApiKey,
  validateCustomProvider,
  validateWorkspacePath,
  type CustomProviderDraft,
} from '../lib/onboarding';

it('discovers only explicitly supported PDF and image models during setup', () => {
  const provider = anthropic({ models: [
    { id: 'one', label: 'One', context_window: 1024, reasoning: false,
      input_media: { images: [], pdf: 'unsupported' } },
    { id: 'two', label: 'Two', context_window: 1024, reasoning: false,
      input_media: { images: ['image/png'], pdf: 'gateway' } },
  ] });
  expect(filterModels(provider, 'PDF').map((item) => item.id)).toEqual(['two']);
  expect(filterModels(provider, 'png').map((item) => item.id)).toEqual(['two']);
  expect(filterModels(provider, 'ocr').map((item) => item.id)).toEqual(['two']);
  expect(filterModels(provider, '  oCr claude   PNG tWo  ')).toEqual([provider.models[1]]);
  expect(filterModels(provider, '  PNG one  ')).toEqual([]);
});

it('combines provider and model names and IDs without changing exact catalog rows', () => {
  const provider = anthropic({ id: 'vendor', label: 'École', models: [
    { id: 'local-β', label: 'Précis', context_window: 1000, reasoning: false },
    { id: 'hosted', label: 'Précis', context_window: 2000, reasoning: true },
  ] });
  expect(filterModels(provider, 'Vendor   E\u0301cole')).toEqual(provider.models);
  const rows = filterModels(provider, 'PRE\u0301CIS\t vendor  École Β β');
  expect(rows).toHaveLength(1);
  expect(rows[0]).toBe(provider.models[0]);
  expect(filterModels(provider, 'École hosted local')).toEqual([]);
});

function anthropic(overrides: Partial<SetupProvider> = {}): SetupProvider {
  return {
    id: 'anthropic',
    label: 'Anthropic (Claude)',
    description: 'Claude Sonnet and Haiku models for careful, high-quality coding.',
    env_var: 'ANTHROPIC_API_KEY',
    key_source: 'missing',
    key_url: 'https://console.anthropic.com/settings/keys',
    key_placeholder: 'sk-ant-…',
    recommended_model: 'claude-sonnet-4-5',
    models: [
      { id: 'claude-sonnet-4-5', label: 'Claude Sonnet 4.5', context_window: 200_000, reasoning: true },
      { id: 'claude-haiku-4-5', label: 'Claude Haiku 4.5', context_window: 200_000, reasoning: true },
    ],
    key_required: true,
    custom: false,
    ...overrides,
  };
}

function openAi(overrides: Partial<SetupProvider> = {}): SetupProvider {
  return {
    id: 'openai',
    label: 'OpenAI (GPT)',
    description: 'GPT models for fast, general-purpose coding assistance.',
    env_var: 'OPENAI_API_KEY',
    key_source: 'missing',
    key_url: 'https://platform.openai.com/api-keys',
    key_placeholder: 'sk-…',
    recommended_model: 'gpt-4.1',
    models: [{ id: 'gpt-4.1', label: 'GPT-4.1', context_window: 1_047_576, reasoning: false }],
    key_required: true,
    custom: false,
    ...overrides,
  };
}

function setupInfo(overrides: Partial<SetupInfo> = {}): SetupInfo {
  return {
    workspace_path: '/Users/ian/projects/truongcode',
    configured_model: null,
    preferred_provider: 'anthropic',
    providers: [anthropic(), openAi()],
    ...overrides,
  };
}

describe('provider choices and preselection', () => {
  it('marks the first catalog provider as recommended and detects quiet key badges', () => {
    const choices = providerChoices(
      setupInfo({
        providers: [
          anthropic({ key_source: 'stored' }),
          openAi({ key_source: 'environment' }),
        ],
      }),
    );
    expect(choices).toHaveLength(2);
    expect(choices[0]).toMatchObject({
      recommended: true,
      keyDetected: true,
    });
    expect(choices[1]).toMatchObject({
      recommended: false,
      keyDetected: true,
    });
    expect(KEY_DETECTED_LABEL).toBe('Key detected');
    expect(RECOMMENDED_LABEL).toBe('Recommended');
    expect(choices[0]?.provider.description).toContain('Claude Sonnet and Haiku');
    expect(choices[1]?.provider.description).toContain('GPT models');
    expect(keyDetectedLabel(anthropic({ key_source: 'missing' }))).toBeNull();
    expect(keyDetectedLabel(anthropic({ key_source: 'stored' }))).toBe('Key detected');
    expect(keyDetectedLabel(openAi({ key_source: 'environment' }))).toBe('Key detected');
  });

  it('preselects the backend-preferred provider when it names a real provider', () => {
    const info = setupInfo({ preferred_provider: 'openai' });
    expect(initialProviderId(info)).toBe('openai');
    expect(providerById(info, 'openai')?.label).toBe('OpenAI (GPT)');
  });

  it('falls back to the first provider when the preference is null or stale', () => {
    expect(initialProviderId(setupInfo({ preferred_provider: null }))).toBe('anthropic');
    expect(initialProviderId(setupInfo({ preferred_provider: 'removed-provider' }))).toBe(
      'anthropic',
    );
    expect(initialProviderId(setupInfo({ providers: [] }))).toBeNull();
    expect(providerById(setupInfo(), null)).toBeNull();
    expect(providerById(setupInfo(), 'removed-provider')).toBeNull();
  });

  it('keeps a preferred provider whose key is already detected (one-click-ish path)', () => {
    const info = setupInfo({
      preferred_provider: 'openai',
      providers: [anthropic(), openAi({ key_source: 'stored' })],
    });
    expect(initialProviderId(info)).toBe('openai');
    const selected = providerById(info, initialProviderId(info));
    expect(selected).not.toBeNull();
    if (selected) {
      expect(keyStatusFor(selected, false).kind).toBe('stored');
      expect(initialModelFor(selected, null)).toBe('gpt-4.1');
    }
  });
});

describe('provider and step copy', () => {
  it('derives the connect heading and three-step eyebrows', () => {
    expect(connectHeading(anthropic())).toBe('Connect Anthropic (Claude)');
    expect(connectHeading(openAi())).toBe('Connect OpenAI (GPT)');
    expect(PROVIDER_STEP_EYEBROW).toBe('Setup 1/3');
    expect(CONNECT_STEP_EYEBROW).toBe('Setup 2/3');
    expect(WORKSPACE_STEP_EYEBROW).toBe('Setup 3/3');
    expect(CUSTOM_STEP_EYEBROW).toBe('Setup · Custom');
  });

  it('shortens provider labels for inline validation copy only', () => {
    expect(providerShortName('Anthropic (Claude)')).toBe('Anthropic');
    expect(providerShortName('OpenAI (GPT)')).toBe('OpenAI');
    expect(providerShortName('Google')).toBe('Google');
    expect(providerShortName('Acme (Labs) Pro')).toBe('Acme (Labs) Pro');
  });
});

describe('model choices', () => {
  it('formats context windows compactly for model options', () => {
    expect(formatContextWindow(200_000)).toBe('200k');
    expect(formatContextWindow(128_000)).toBe('128k');
    expect(formatContextWindow(1_047_576)).toBe('1M');
    expect(formatContextWindow(1_000_000)).toBe('1M');
    expect(formatContextWindow(1_500_000)).toBe('1.5M');
    expect(formatContextWindow(0)).toBe('');
    expect(formatContextWindow(Number.NaN)).toBe('');
  });

  it('labels options with the model name and context window', () => {
    expect(
      modelOptionLabel({ id: 'claude-sonnet-4-5', label: 'Claude Sonnet 4.5', context_window: 200_000, reasoning: true }),
    ).toBe('Claude Sonnet 4.5 · 200k context');
    expect(
      modelOptionLabel({ id: 'gpt-4.1', label: 'GPT-4.1', context_window: 1_047_576, reasoning: false }),
    ).toBe('GPT-4.1 · 1M context');
    expect(modelOptionLabel({ id: 'mystery', label: 'Mystery', context_window: 0, reasoning: false })).toBe(
      'Mystery',
    );
  });

  it('offers every model of the provider in catalog order', () => {
    expect(modelOptionsFor(anthropic())).toEqual([
      ['claude-sonnet-4-5', 'Claude Sonnet 4.5 · 200k context'],
      ['claude-haiku-4-5', 'Claude Haiku 4.5 · 200k context'],
    ]);
    expect(modelOptionsFor(openAi())).toEqual([['gpt-4.1', 'GPT-4.1 · 1M context']]);
  });

  it('defaults to the configured model when it belongs to the provider, else recommended', () => {
    const info = setupInfo({ configured_model: 'gpt-4.1' });
    expect(initialModelFor(openAi(), info.configured_model)).toBe('gpt-4.1');
    // Configured for another provider → this provider keeps its recommendation.
    expect(initialModelFor(anthropic(), info.configured_model)).toBe('claude-sonnet-4-5');

    expect(initialModelFor(anthropic(), null)).toBe('claude-sonnet-4-5');
    expect(initialModelFor(openAi(), null)).toBe('gpt-4.1');
    expect(initialModelFor(anthropic(), 'unknown-model')).toBe('claude-sonnet-4-5');
    // A configured non-recommended model of the same provider is kept.
    expect(initialModelFor(anthropic(), 'claude-haiku-4-5')).toBe('claude-haiku-4-5');
  });

  it('falls back to the first model when the recommended id is not in the list', () => {
    const stale = anthropic({ recommended_model: 'claude-retired' });
    expect(initialModelFor(stale, null)).toBe('claude-sonnet-4-5');
    expect(initialModelFor(anthropic({ models: [], recommended_model: '' }), null)).toBe('');
  });
});

describe('API key state', () => {
  it('shows an environment notice with precedence copy and never asks for input', () => {
    const provider = anthropic({ key_source: 'environment' });
    const status = keyStatusFor(provider, false);
    expect(status.kind).toBe('environment');
    expect(status.message).toBe('Using ANTHROPIC_API_KEY');
    expect(status.detail).toBe('Overrides saved keys.');
    expect(keyStatusFor(provider, true).kind).toBe('environment');
    expect(keyInputNeeded(provider, false)).toBe(false);
    expect(keyInputNeeded(provider, true)).toBe(false);
    expect(canChangeStoredKey(provider, false)).toBe(false);
    expect(canKeepStoredKey(provider, true)).toBe(false);
  });

  it('shows the saved-key row with Change key until the user opts to change it', () => {
    const provider = openAi({ key_source: 'stored' });
    const status = keyStatusFor(provider, false);
    expect(status.kind).toBe('stored');
    expect(status.message).toBe('Key saved on this device');
    expect(status.detail).toBe('Saved locally.');
    expect(canChangeStoredKey(provider, false)).toBe(true);
    expect(keyInputNeeded(provider, false)).toBe(false);
    expect(canKeepStoredKey(provider, false)).toBe(false);

    // Revealing the password field turns the area into input mode.
    expect(keyStatusFor(provider, true).kind).toBe('input');
    expect(keyInputNeeded(provider, true)).toBe(true);
    expect(canChangeStoredKey(provider, true)).toBe(false);
    expect(canKeepStoredKey(provider, true)).toBe(true);
  });

  it('requires the password input when no key exists at all', () => {
    const provider = anthropic({ key_source: 'missing' });
    const status = keyStatusFor(provider, false);
    expect(status.kind).toBe('input');
    expect(status.message).toBe('');
    expect(keyInputNeeded(provider, false)).toBe(true);
    expect(keyInputNeeded(provider, true)).toBe(true);
    expect(canChangeStoredKey(provider, false)).toBe(false);
    expect(canKeepStoredKey(provider, false)).toBe(false);
  });

  it('validates a non-empty key inline only when the input is actually shown', () => {
    expect(validateApiKey('', true, 'Anthropic (Claude)')).toBe(
      'Paste your Anthropic API key.',
    );
    expect(validateApiKey('   ', true, 'OpenAI (GPT)')).toBe(
      'Paste your OpenAI API key.',
    );
    expect(validateApiKey('sk-ant-abc', true, 'Anthropic (Claude)')).toBeNull();
    expect(validateApiKey('  sk-ant-abc  ', true, 'Anthropic (Claude)')).toBeNull();
    // A detected environment/stored key does not need the field filled.
    expect(validateApiKey('', false, 'Anthropic (Claude)')).toBeNull();
  });
});

describe('workspace validation and submit payload', () => {
  it('requires a non-empty workspace path and trims before validating', () => {
    expect(validateWorkspacePath('')).toBe('Choose a workspace folder.');
    expect(validateWorkspacePath('   ')).toBe('Choose a workspace folder.');
    expect(validateWorkspacePath('/Users/ian/projects/truongcode')).toBeNull();
    expect(validateWorkspacePath('  /Users/ian/projects/truongcode  ')).toBeNull();
  });

  it('sends a trimmed pasted key with the chosen provider, model and workspace', () => {
    const request = buildCompleteSetupRequest({
      provider: anthropic({ key_source: 'missing' }),
      model: '  claude-haiku-4-5  ',
      workspace: '  /Users/ian/projects/truongcode  ',
      apiKey: '  sk-ant-pasted  ',
      changing: false,
    });
    expect(request).toEqual({
      provider: 'anthropic',
      model: 'claude-haiku-4-5',
      apiKey: 'sk-ant-pasted',
      workspace: '/Users/ian/projects/truongcode',
    });
  });

  it('never sends a key when one is already detected and unchanged', () => {
    expect(
      buildCompleteSetupRequest({
        provider: openAi({ key_source: 'stored' }),
        model: 'gpt-4.1',
        workspace: '/work/demo',
        apiKey: '',
        changing: false,
      }).apiKey,
    ).toBeNull();
    expect(
      buildCompleteSetupRequest({
        provider: anthropic({ key_source: 'environment' }),
        model: 'claude-sonnet-4-5',
        workspace: '/work/demo',
        apiKey: 'should-not-be-sent',
        changing: false,
      }).apiKey,
    ).toBeNull();
    // A blank key is sent as null (never an empty string); required providers
    // (including OpenCode) are blocked by validation before submit.
    expect(
      buildCompleteSetupRequest({
        provider: anthropic({ key_source: 'missing' }),
        model: 'claude-sonnet-4-5',
        workspace: '/work/demo',
        apiKey: '',
        changing: false,
      }).apiKey,
    ).toBeNull();
    const opencodeRequest = buildCompleteSetupRequest({
      provider: opencode({ key_source: 'missing' }),
      model: 'big-pickle',
      workspace: '/work/demo',
      apiKey: '   ',
      changing: false,
    });
    expect(opencodeRequest).toMatchObject({ provider: 'opencode', model: 'big-pickle', apiKey: null });
    // A real OpenCode key gets sent when entered.
    expect(
      buildCompleteSetupRequest({
        provider: opencode({ key_source: 'missing' }),
        model: 'big-pickle',
        workspace: '/work/demo',
        apiKey: '  sk-opencode-real  ',
        changing: false,
      }).apiKey,
    ).toBe('sk-opencode-real');
  });

  it('sends the replacement key when the user chooses to change a saved key', () => {
    const request = buildCompleteSetupRequest({
      provider: openAi({ key_source: 'stored' }),
      model: 'gpt-4.1',
      workspace: '/work/demo',
      apiKey: '  sk-new-key  ',
      changing: true,
    });
    expect(request.apiKey).toBe('sk-new-key');
    expect(request.provider).toBe('openai');
    // Keeping the saved key (changing=false) goes back to null.
    expect(
      buildCompleteSetupRequest({
        provider: openAi({ key_source: 'stored' }),
        model: 'gpt-4.1',
        workspace: '/work/demo',
        apiKey: 'sk-new-key',
        changing: false,
      }).apiKey,
    ).toBeNull();
  });
});

// ---------------------------------------------------------------------------
// T7: provider browser, searchable models, custom providers
// ---------------------------------------------------------------------------

function google(overrides: Partial<SetupProvider> = {}): SetupProvider {
  return {
    id: 'google',
    label: 'Google (Gemini)',
    description: 'Gemini 4 and Flash models with a 1M-token context for long-context coding.',
    env_var: 'GEMINI_API_KEY',
    key_source: 'missing',
    key_url: 'https://aistudio.google.com/apikey',
    key_placeholder: 'AIza…',
    recommended_model: 'gemini-4-neon',
    models: [
      { id: 'gemini-4-neon', label: 'Gemini 4 Neon', context_window: 1_048_576, reasoning: true },
      { id: 'gemini-3.8-flash', label: 'Gemini 3.8 Flash', context_window: 1_048_576, reasoning: true },
    ],
    key_required: true,
    custom: false,
    ...overrides,
  };
}

function customOllama(overrides: Partial<SetupProvider> = {}): SetupProvider {
  return {
    id: 'ollama',
    label: 'ollama',
    description: 'Custom OpenAI-compatible endpoint from your user model catalog.',
    env_var: 'OLLAMA_API_KEY',
    key_source: 'stored',
    key_url: null,
    key_placeholder: 'API key (optional for local servers)',
    recommended_model: 'llama3.1:8b',
    models: [
      { id: 'llama3.1:8b', label: 'llama3.1:8b', context_window: 128_000, reasoning: false },
      { id: 'qwen2.5-coder:32b', label: 'qwen2.5-coder:32b', context_window: 128_000, reasoning: false },
    ],
    key_required: false,
    custom: true,
    ...overrides,
  };
}

function manyProvidersInfo(): SetupInfo {
  const ids = [
    'anthropic', 'openai', 'google', 'openrouter', 'meta', 'deepseek', 'xai', 'groq',
    'mistral', 'togetherai', 'fireworks', 'cerebras', 'vercel',
  ];
  const providers = ids.map((id, index) => {
    if (id === 'anthropic') return anthropic();
    if (id === 'openai') return openAi();
    if (id === 'google') return google();
    return {
      ...google(),
      id,
      label: id[0]!.toUpperCase() + id.slice(1),
      description: `${id} models`,
      env_var: `${id.toUpperCase().replace(/-/g, '_')}_API_KEY`,
      recommended_model: `${id}-best`,
      models: [
        { id: `${id}-best`, label: `${id} Best`, context_window: 128_000, reasoning: index < 8 },
        { id: `${id}-fast`, label: `${id} Fast`, context_window: 64_000, reasoning: false },
      ],
      key_url: null,
    };
  });
  return setupInfo({ providers });
}

describe('provider browser (T7)', () => {
  it('ranks exact IDs and names above descriptions and catalog models without mixing rows or exposing credentials', () => {
    const info = setupInfo({ providers: [
      anthropic({ id: 'tools', label: 'Remote', description: 'Hosted provider', env_var: 'PRIVATE_VAR',
        models: [
          { id: 'alias-β', label: 'Élan', context_window: 32000, reasoning: false },
          { id: 'coder', label: 'Rapid', context_window: 32000, reasoning: false },
        ],
      }),
      openAi({ id: 'described', description: 'A gateway for Élan' }),
      openAi({ id: 'named', label: 'Élan Provider' }),
      openAi({ id: 'élan', label: 'Exact' }),
    ] });
    const results = providerBrowser(info, 'E\u0301lan').matching;
    expect(results.map(({ provider }) => provider.id)).toEqual(['élan', 'named', 'described', 'tools']);
    expect(results.slice(0, 3).every((row) => row.modelMatch === undefined)).toBe(true);
    const matches = providerBrowser(info, 'remote Hosted ALIAS  Élan β').matching;
    expect(matches).toHaveLength(1);
    expect(matches[0].modelMatch?.query).toBe('alias élan β');
    expect(matches[0].modelMatch?.model).toBe(info.providers[0].models[0]);
    expect(providerBrowser(info, 'Rapid Élan tools').matching).toHaveLength(0);
    expect(providerBrowser(info, 'PRIVATE_VAR').matching).toHaveLength(0);
  });

  it('prefers one explicit provider ID over a compatible gateway with the same model, and refuses two explicit IDs', () => {
    const info = setupInfo({ providers: [
      anthropic({ id: 'gateway', label: 'Provider', description: 'A vendor compatible service' }),
      anthropic({ id: 'vendor', label: 'Provider', description: 'A gateway compatible service' }),
    ] });
    const results = providerBrowser(info, 'vendor haiku');
    expect(results.matching.map((entry) => entry.provider.id)).toEqual(['vendor', 'gateway']);
    expect(results.exact).toBe(results.matching[0]);
    expect(results.exact?.modelMatch?.query).toBe('haiku');
    expect(providerBrowser(info, 'Vendor gateway haiku').exact).toBeUndefined();
  });

  it('shows popular providers first, keeps the rest behind Show all, and marks only the first recommended', () => {
    const info = manyProvidersInfo();
    const browser = providerBrowser(info, '');
    expect(browser.hasQuery).toBe(false);
    expect(browser.total).toBe(13);
    // T16: POPULAR_PROVIDER_IDS now also lists `opencode`, which this T7
    // fixture (13 legacy providers) intentionally does not contain.
    expect(browser.popular.map((c) => c.provider.id)).toEqual(
      POPULAR_PROVIDER_IDS.filter((id) => id !== 'opencode'),
    );
    expect(browser.popular[0]?.recommended).toBe(true);
    expect(browser.popular.filter((c) => c.recommended)).toHaveLength(1);
    expect(browser.others.map((c) => c.provider.id)).toEqual([
      'mistral', 'togetherai', 'fireworks', 'cerebras', 'vercel',
    ]);
    expect(browser.popular.length + browser.others.length).toBe(13);
  });

  it('surfaces key-detected providers (including custom ones) first', () => {
    const info = manyProvidersInfo();
    info.providers.push(customOllama());
    info.providers = info.providers.map((p) =>
      p.id === 'cerebras' ? { ...p, key_source: 'stored' as const } : p,
    );
    const browser = providerBrowser(info, '');
    expect(browser.popular.slice(0, 2).map((c) => c.provider.id)).toEqual(['cerebras', 'ollama']);
    expect(browser.popular[0]?.keyDetected).toBe(true);
    expect(browser.others.map((c) => c.provider.id)).not.toContain('ollama');
    expect(browser.total).toBe(14);
  });

  it('searches id, label and description; empty results clear cleanly', () => {
    const info = manyProvidersInfo();
    expect(providerBrowser(info, 'gemini').matching.map((c) => c.provider.id)).toEqual(['google']);
    expect(providerBrowser(info, 'Google').matching.map((c) => c.provider.id)).toEqual(['google']);
    expect(providerBrowser(info, 'xai models').matching.map((c) => c.provider.id)).toEqual(['xai']);
    const empty = providerBrowser(info, 'zzz-nothing');
    expect(empty.matching).toEqual([]);
    expect(empty.popular).toEqual([]);
    expect(empty.others).toEqual([]);
    expect(empty.hasQuery).toBe(true);
    expect(providerBrowser(info, '  ').hasQuery).toBe(false);
  });
});

describe('searchable model list (T7)', () => {
  it('filters models by label or raw id and reports counts', () => {
    const provider = customOllama();
    expect(filterModels(provider, '').map((m) => m.id)).toEqual(['llama3.1:8b', 'qwen2.5-coder:32b']);
    expect(filterModels(provider, 'qwen').map((m) => m.id)).toEqual(['qwen2.5-coder:32b']);
    expect(filterModels(provider, 'LLAMA').map((m) => m.id)).toEqual(['llama3.1:8b']);
    expect(filterModels(provider, 'zzz')).toEqual([]);
    expect(provider.models[0]?.reasoning).toBe(false);
    expect(google().models[0]?.reasoning).toBe(true);
    expect(modelCountLabel(2, 2)).toBe('2 models');
    expect(modelCountLabel(10, 2)).toBe('2 of 10 models');
    expect(modelCountLabel(1, 1)).toBe('1 model');
  });

  it('keeps the configured/recommended default when the list is filtered', () => {
    const provider = google();
    expect(initialModelFor(provider, null)).toBe('gemini-4-neon');
    expect(initialModelFor(provider, 'gemini-3.8-flash')).toBe('gemini-3.8-flash');
    expect(initialModelFor(provider, 'config-model')).toBe('gemini-4-neon');
  });

  it('reports local key summary for key-optional custom providers', () => {
    expect(keySummaryFor(customOllama(), '', false)).toBe('Key saved on this device');
    expect(keySummaryFor(customOllama({ key_source: 'missing' }), '', false)).toBe(
      'No key needed',
    );
    expect(keySummaryFor(anthropic({ key_source: 'environment' }), '', false)).toBe(
      'Using ANTHROPIC_API_KEY',
    );
    expect(keySummaryFor(anthropic({ key_source: 'missing' }), 'sk-pasted', false)).toBe(
      'Key ready to save',
    );
  });
});

describe('custom provider validation and payload (T7)', () => {
  const bundled = ['anthropic', 'openai', 'google'];

  function draft(overrides: Partial<CustomProviderDraft> = {}): CustomProviderDraft {
    return {
      ...EMPTY_CUSTOM_PROVIDER_DRAFT,
      id: 'Ollama',
      baseUrl: 'http://localhost:11434/v1/',
      modelIdsText: 'llama3.1:8b, qwen2.5-coder:32b\nllama3.1:8b',
      contextWindowText: '',
      ...overrides,
    };
  }

  it('blocks provider-qualified pairs in either order but permits literal gateway IDs', () => {
    const validate = (modelIdsText: string) => validateCustomProvider(draft({ id: '  My Gateway!! ', modelIdsText }), []);
    for (const list of ['vendor/x, my-gateway/vendor/x', 'my-gateway/vendor/x\nvendor/x', 'a, my-gateway/a, a']) {
      const result = validate(list);
      expect(result.input).toBeNull();
      expect(result.errors.modelIds).toContain('with and without the provider ID');
    }
    for (const list of ['my-gateway/vendor/x', 'vendor/x, other/vendor/x', 'vendor/x, my-gateway/Vendor/x']) {
      expect(validate(list).input?.modelIds).toEqual(parseModelIds(list));
    }
  });

  it('normalizes ids, URLs and model lists', () => {
    expect(slugifyProviderId('  My Gateway!! ')).toBe('my-gateway');
    expect(slugifyProviderId('ollama')).toBe('ollama');
    expect(parseModelIds('a, b\nc,, a')).toEqual(['a', 'b', 'c']);
    const result = validateCustomProvider(draft(), bundled);
    expect(result.errors).toEqual({});
    expect(result.normalizedId).toBe('ollama');
    expect(result.modelIds).toEqual(['llama3.1:8b', 'qwen2.5-coder:32b']);
    expect(result.input).toEqual({
      id: 'ollama',
      baseUrl: 'http://localhost:11434/v1',
      apiKey: null,
      modelIds: ['llama3.1:8b', 'qwen2.5-coder:32b'],
      contextWindow: null,
    });
  });

  it('accepts an explicit context window and API key; trims them', () => {
    const result = validateCustomProvider(
      draft({ id: 'my-gateway', baseUrl: ' https://api.example.com/v1 ', apiKey: '  sk-local  ', contextWindowText: ' 65536 ' }),
      bundled,
    );
    expect(result.errors).toEqual({});
    expect(result.input).toMatchObject({
      id: 'my-gateway',
      baseUrl: 'https://api.example.com/v1',
      apiKey: 'sk-local',
      contextWindow: 65536,
    });
  });

  it('rejects missing fields, built-in IDs, bad URLs, spaces in model ids and bad context windows', () => {
    expect(validateCustomProvider(EMPTY_CUSTOM_PROVIDER_DRAFT, bundled).errors).toEqual({
      id: expect.stringContaining('provider ID'),
      baseUrl: expect.stringContaining('base URL'),
      modelIds: expect.stringContaining('at least one model'),
    });
    expect(validateCustomProvider(draft({ id: 'Google' }), bundled).errors.id).toContain(
      'built-in provider',
    );
    expect(validateCustomProvider(draft({ baseUrl: 'ftp://example.com' }), bundled).errors.baseUrl).toContain(
      'http://',
    );
    expect(validateCustomProvider(draft({ baseUrl: 'not a url' }), bundled).errors.baseUrl).toContain(
      'http://',
    );
    expect(validateCustomProvider(draft({ baseUrl: 'http://' }), bundled).errors.baseUrl).toBeTruthy();
    expect(
      validateCustomProvider(draft({ modelIdsText: 'good-model, bad model' }), bundled).errors.modelIds,
    ).toContain('cannot contain spaces');
    expect(
      validateCustomProvider(draft({ contextWindowText: '10' }), bundled).errors.contextWindow,
    ).toContain('1,024');
    expect(
      validateCustomProvider(draft({ contextWindowText: 'abc' }), bundled).errors.contextWindow,
    ).toContain('whole number');
    const tooBig = validateCustomProvider(draft({ id: 'x'.repeat(41) }), bundled);
    expect(tooBig.errors.id).toContain('40 characters');
  });

  it('allows updating an existing custom id (only bundled ids are forbidden)', () => {
    const result = validateCustomProvider(draft({ id: 'ollama' }), bundled);
    expect(result.errors).toEqual({});
    expect(result.input?.id).toBe('ollama');
  });

  it('builds the complete_setup payload with customProvider and first model as default', () => {
    const input = validateCustomProvider(draft(), bundled).input!;
    expect(buildCustomSetupRequest(input, '  /work/demo  ')).toEqual({
      provider: 'ollama',
      model: 'llama3.1:8b',
      apiKey: null,
      workspace: '/work/demo',
      customProvider: input,
    });
    const keyed = validateCustomProvider(
      draft({ id: 'my-gateway', baseUrl: 'https://api.example.com/v1', apiKey: 'sk-x', modelIdsText: 'm1, m2' }),
      bundled,
    ).input!;
    expect(buildCustomSetupRequest(keyed, '/work/demo')).toMatchObject({
      provider: 'my-gateway',
      model: 'm1',
      apiKey: 'sk-x',
      customProvider: keyed,
    });
  });

  it('keeps key optional only for custom providers (hosted providers still require one)', () => {
    const custom = customOllama({ key_source: 'missing' });
    expect(custom.key_required).toBe(false);
    expect(keyInputNeeded(custom, false)).toBe(true);
    expect(validateApiKey('', true, custom.label, custom.key_required)).toBeNull();
    expect(validateApiKey('', true, 'Anthropic (Claude)', true)).toBe(
      'Paste your Anthropic API key.',
    );
    // A saved custom/provider key is treated like any stored key (Change key flow).
    expect(keyInputNeeded(customOllama(), false)).toBe(false);
    expect(keyStatusFor(customOllama(), false).kind).toBe('stored');
    expect(canChangeStoredKey(customOllama(), false)).toBe(true);
    expect(canKeepStoredKey(customOllama(), true)).toBe(true);
  });
});


// ---------------------------------------------------------------------------
// T16 — OpenCode models require an OpenCode key + OpenRouter free models onboarding
// ---------------------------------------------------------------------------

function opencode(overrides: Partial<SetupProvider> = {}): SetupProvider {
  return {
    id: 'opencode',
    label: 'OpenCode',
    description:
      "OpenCode models. Requires an OpenCode API key or paid plan — free usage inside OpenCode does not carry over here.",
    env_var: 'OPENCODE_API_KEY',
    key_source: 'missing',
    key_url: 'https://opencode.ai/auth',
    key_placeholder: 'Paste your OpenCode API key',
    recommended_model: 'big-pickle',
    models: [
      { id: 'big-pickle', label: 'Big Pickle', context_window: 200_000, reasoning: false, free: false },
      { id: 'deepseek-v4.1-flash-free', label: 'DeepSeek V4.1 Flash', context_window: 200_000, reasoning: false, free: false },
      { id: 'muse-ember-1.1-free', label: 'Muse Ember 1.1', context_window: 1_048_576, reasoning: false, free: false },
      { id: 'paid-model', label: 'Paid Model', context_window: 128_000, reasoning: false, free: false },
    ],
    key_required: true,
    custom: false,
    ...overrides,
  };
}

describe('T16 OpenCode key-required + OpenRouter free onboarding', () => {
  it('requires an OpenCode API key in Popular onboarding (no keyless free gateway)', () => {
    const provider = opencode();
    expect(providerAccessHint(provider)).toBe('OPENCODE_API_KEY');
    expect(providerBlurb(provider)).toBe('Requires an OpenCode key');
    expect(providerBlurb(customOllama())).toBe(customOllama().description);
    expect(keyDetectedLabel(provider)).toBeNull();
    expect(keyInputNeeded(provider, false)).toBe(true);
    expect(validateApiKey('', true, provider.label, true)).toBe('Paste your OpenCode API key.');
    expect(validateApiKey('   ', true, provider.label, true)).toBe('Paste your OpenCode API key.');
    expect(validateApiKey('sk-opencode-real', true, provider.label, true)).toBeNull();
    expect(connectSubtitleFor(provider)).toBe('Paste your API key and pick a model.');
    expect(connectHeading(provider)).toBe('Connect OpenCode');
    // Custom-key-optional wording stays specific to custom endpoints.
    expect(providerAccessHint(customOllama())).toBe('API key optional');
    expect(connectSubtitleFor(customOllama())).toBe('No key needed. Pick a model.');
    expect(connectSubtitleFor(anthropic())).toBe('Paste your API key and pick a model.');
    // POPULAR_PROVIDER_IDS places OpenCode right after Anthropic.
    expect(POPULAR_PROVIDER_IDS.indexOf('opencode')).toBe(1);
    expect(POPULAR_PROVIDER_IDS.indexOf('anthropic')).toBe(0);
  });

  it("never marks OpenCode's zero-cost models as Free (FreeBadge stays OpenRouter-only)", () => {
    const provider = opencode();
    expect(provider.models.filter((model) => model.free === true)).toHaveLength(0);
    expect(provider.models.find((model) => model.id === 'paid-model')?.free).toBe(false);
    const freeMatches = filterModels(provider, 'free');
    expect(freeMatches.map((model) => model.id)).toEqual([
      'deepseek-v4.1-flash-free',
      'muse-ember-1.1-free',
    ]);
    expect(filterModels(provider, 'big pickle').map((model) => model.id)).toEqual(['big-pickle']);
    expect(initialModelFor(provider, null)).toBe('big-pickle');
    expect(initialModelFor(provider, 'muse-ember-1.1-free')).toBe('muse-ember-1.1-free');
    expect(modelOptionLabel(provider.models[0]!)).toBe('Big Pickle · 200k context');
  });

  it('mentions free access only for a current model with an explicit free flag', () => {
    const route = opencode({ id: 'openrouter', label: 'OpenRouter', env_var: 'OPENROUTER_API_KEY' });
    const free = { ...route.models[0], id: 'openrouter/free', free: true };
    const paid = { ...free, free: false };
    const retired = { ...free, retired_replacement: 'other' };
    for (const models of [[], [paid], [{ ...free, free: undefined }], [retired, paid]]) {
      expect(providerBlurb({ ...route, models })).toBe('Multi-provider gateway');
    }
    for (const models of [[free], [paid, free], [retired, free]]) {
      expect(providerBlurb({ ...route, models })).toBe('Many models, incl. free');
      expect(providerBlurb({ ...route, models, env_only: true })).toBe('Environment only');
    }
  });

  it('keeps OpenRouter free models in the provider browser behind Show all/search', () => {
    const openrouter: SetupProvider = {
      id: 'openrouter',
      label: 'OpenRouter',
      description: 'One key for Claude, GPT, Gemini and more — or free-tier models.',
      env_var: 'OPENROUTER_API_KEY',
      key_source: 'missing',
      key_url: 'https://openrouter.ai/keys',
      key_placeholder: 'sk-or-v1-…',
      recommended_model: 'anthropic/claude-fable-5.2',
      models: [
        { id: 'anthropic/claude-fable-5.2', label: 'Claude Fable 5.2', context_window: 1_000_000, reasoning: true, free: false },
        { id: 'openrouter/free', label: 'OpenRouter Free', context_window: 200_000, reasoning: false, free: true },
        { id: 'z-ai/glm-5.3:free', label: 'GLM 5.3 (free)', context_window: 1_048_576, reasoning: false, free: true },
      ],
      key_required: true,
      custom: false,
    };
    expect(providerAccessHint(openrouter)).toBe('OPENROUTER_API_KEY');
    expect(connectSubtitleFor(openrouter)).toContain('Paste your API key');
    expect(filterModels(openrouter, 'free').map((model) => model.id)).toEqual([
      'openrouter/free',
      'z-ai/glm-5.3:free',
    ]);
    expect(openrouter.models.filter((model) => model.free).map((model) => model.label)).toEqual([
      'OpenRouter Free',
      'GLM 5.3 (free)',
    ]);
  });
});

describe('setup project identity', () => {
  it('keeps the native spelling separate from the live owner on both platforms', () => {
    for (const [path, key] of [
      ['C:\\Work\\Desk', 'C:/Work/Desk'],
      ['D:\\', 'D:/'],
      ['\\\\server\\team share\\code', '//server/team share/code'],
      ['/Users/me/项目', '/Users/me/项目'],
    ]) {
      const info = setupInfo({ workspace_path: path, workspace_key: key });
      expect(setupWorkspaceKey(info)).toBe(key);
      expect(info.workspace_path).toBe(path);
    }
    expect(setupWorkspaceKey(setupInfo({ workspace_path: '/legacy' }))).toBe('/legacy');
  });

  it('rejects missing, malformed and incompatible workspace identities', () => {
    for (const [path, key] of [
      ['C:\\Work\\Desk', 'c:/work/desk'],
      ['C:\\Work\\Desk', 'C:/Work/Other'],
      ['C:\\Work\\Desk', undefined],
      ['C:\\Work/Desk', 'C:/Work/Desk'],
      ['C:\\Work\\..\\Desk', 'C:/Work/../Desk'],
      ['C:\\Work\\Desk', 'C:\\Work\\Desk'],
      ['/tmp/a\\b', '/tmp/a/b'],
      ['/tmp/a', '/tmp/b'],
      ['/tmp/a', null],
      ['/tmp/a', 42],
      ['relative', 'relative'],
    ]) {
      const invalid = { ...setupInfo(), workspace_path: path, workspace_key: key } as SetupInfo;
      expect(setupWorkspaceKey(invalid)).toBeNull();
    }
    expect(setupWorkspaceKey(null)).toBeNull();
  });
});

it('checks custom inference paths without changing the automatic provider payload', () => {
  const draft = { ...EMPTY_CUSTOM_PROVIDER_DRAFT, id: 'sample', baseUrl: 'https://example.test/v1/', modelIdsText: 'model' };
  expect(validateCustomProvider(draft, []).input).not.toHaveProperty('api');
  for (const path of ['/', 'tenant/model:stream', '/private/v2', 'a'.repeat(2048)]) {
    const api = { protocol: 'responses' as const, path };
    expect(validateCustomProvider({ ...draft, api }, []).input?.api).toEqual(api);
  }
  for (const path of ['', '//other.test', '/.', 'a/../b', 'x/%2e%2e', 'a\\b', '/a?apikey=x',
    'x#fragment', 'https://elsewhere', 'bad ', 'x\n', '/user@host', 'a'.repeat(2049)]) {
    const result = validateCustomProvider({ ...draft, api: { protocol: 'chat_completions', path } }, []);
    expect(result.input).toBeNull();
    expect(result.errors.api).toBeTruthy();
  }
});

it('checks the exact reviewed route even when the ID, credentials policy and model do not change', () => {
  const revision = 'a'.repeat(64);
  const row = anthropic({ route_revision: revision });
  const before = setupInfo({ providers: [row] });
  const request = { provider: row.id, model: row.models[0].id, workspace: before.workspace_path, apiKey: 'fixture' };
  expect(setupRouteRevision(before, request)).toBe(revision);
  expect(sameSetupRoute(before, structuredClone(before), request)).toBe(true);
  for (const changed of ['b'.repeat(64), '', 'new', 'A'.repeat(64), undefined]) {
    const after = setupInfo({ providers: [{ ...row, route_revision: changed }] });
    expect(sameSetupRoute(before, after, request)).toBe(false);
  }
  const ambiguous = setupInfo({ providers: [row, row] });
  expect(setupRouteRevision(ambiguous, request)).toBeNull();
  expect(sameSetupRoute(ambiguous, before, request)).toBe(false);
  const missing = setupInfo({ providers: [] });
  expect(setupRouteRevision(missing, request)).toBeNull();
  const create = buildCustomSetupRequest({ id: 'gateway', baseUrl: 'https://example.test', apiKey: null, modelIds: ['local'] }, '/local');
  expect(setupRouteRevision(missing, create)).toBe('new');
  const existing = { ...row, id: 'Gateway', custom: true };
  expect(setupRouteRevision(setupInfo({ providers: [existing] }), create)).toBe(revision);
  expect(setupRouteRevision(setupInfo({ providers: [existing, { ...existing, id: 'gateway' }] }), create)).toBeNull();
});

it('summarizes known limits, retained settings and unknown key state without guessing at a saved route', () => {
  const existing = customOllama();
  const id = existing.models[0].id;
  const custom = { id: existing.id, baseUrl: 'https://proxy.test/v1', apiKey: null, modelIds: [id] };
  expect(customSetupSummary(custom)).toEqual({
    model: id + ' · ' + (128000).toLocaleString() + ' context · Custom',
    key: 'No key needed',
  });
  expect(customSetupSummary(custom, existing)).toEqual({
    model: id + ' · Saved or default context · Custom', key: 'Saved key setting',
  });
  expect(customSetupSummary(custom, { ...existing, key_source: 'missing' }).key).toBe('No key entered');
  expect(customSetupSummary(custom, { ...existing, key_source: 'environment' }).key).toBe('Environment key');
  const manual = { ...custom, contextWindow: 4096, apiKey: 'fixture',
    modelSettings: [{ id, tools: false, maxInput: 8192 }] };
  expect(customSetupSummary(manual, existing)).toEqual({
    model: id + ' · ' + (4096).toLocaleString() + ' context · Up to ' + (4096).toLocaleString() + ' input · Chat only',
    key: 'Key ready to save',
  });
  expect(customSetupSummary({ ...manual, modelSettings: [{ id, contextWindow: 8192, tools: true }] }, existing)
    .model).toBe(id + ' · ' + (8192).toLocaleString() + ' context · Tools enabled');
});

describe('review of an existing gateway', () => {
  const provider = customOllama({ route_revision: 'a'.repeat(64) });
  const [first, second] = provider.models;
  const aliased = { ...provider, models: [
    { ...first, id: 'gateway/shared', remote_id: 'shared' }, { ...second, id: 'private-model' },
  ] };

  it('adds only missing wire names while preserving submitted order, explicit wire IDs and limits', () => {
    const saved = missingGatewayModels(aliased, ['new', 'gateway/shared']);
    expect(saved?.next).toEqual(['new', 'shared', 'private-model']);
    expect(saved?.missing).toEqual(aliased.models);
    expect(saved?.issue).toBeNull();
    expect(missingGatewayModels(aliased, ['new', 'shared', 'private-model'])).toBeNull();
    expect(missingGatewayModels({ ...aliased, env_only: true }, [])).toBeNull();
    expect(missingGatewayModels({ ...aliased, custom: false }, [])).toBeNull();
    const overlapping = { ...aliased, models: [aliased.models[0], { ...second, id: 'gateway/shared' + '/2',
      remote_id: 'gateway/shared' }] };
    expect(missingGatewayModels(overlapping, ['gateway/shared'])?.next).toEqual(['gateway/shared', 'shared']);
    const full = Array.from({ length: 63 }, (_, index) => 'model-' + index);
    expect(missingGatewayModels(aliased, full)?.issue).toContain('64-model limit');
    for (const id of ['bad,name', 'bad\nname', '漢'.repeat(67)]) {
      expect(missingGatewayModels({ ...provider, models: [{ ...first, id }] }, [])?.issue).toContain('cannot be added');
    }
  });

  it('repairs known aliases without inventing names, changing the first choice or restoring omissions', () => {
    const gateway = { ...aliased, id: 'gateway' };
    for (const entered of [
      ['gateway/shared', 'extra', 'shared'], ['shared', 'extra', 'gateway/shared'], ['gateway/shared', 'extra'],
    ]) {
      const saved = missingGatewayModels(gateway, entered);
      expect(saved?.aliases).toEqual([gateway.models[0]]);
      expect(saved?.corrected).toEqual(['shared', 'extra']);
      expect(saved?.next).toEqual(['shared', 'extra', 'private-model']);
      expect(saved?.issue).toBeNull();
    }
    const both = missingGatewayModels(gateway, ['private-model', 'gateway/shared', 'shared']);
    expect(both?.missing).toEqual([]);
    expect(both?.corrected).toEqual(['private-model', 'shared']);
    const many = Array.from({ length: 63 }, (_, i) => 'extra/' + i);
    const full = missingGatewayModels(gateway, ['gateway/shared', ...many]);
    expect(full?.corrected).toEqual(['shared', ...many]);
    expect(full?.issue).toContain('64-model limit');
    const literal = missingGatewayModels(gateway, ['gateway/extra', 'extra']);
    expect(literal?.aliases).toEqual([]);
    expect(literal?.corrected).toEqual(['gateway/extra', 'extra']);
    expect(literal?.issue).toContain('with and without the provider ID');
    const possible = missingGatewayModels(gateway, ['gateway/private-model']);
    expect(possible?.corrected).toEqual(['gateway/private-model']);
    expect(possible?.issue).toContain('Including saved models would');
  });

  it('accepts only matching typed replacement decisions for unique saved local model IDs', () => {
    const change = { type: 'gateway_replacement', provider: provider.id, endpointChanged: false,
      removedIds: ['private-model'], remappedIds: ['gateway/shared'], review: 'f'.repeat(64) };
    expect(gatewayReplacement(change, aliased)).toEqual(change);
    expect(gatewayReplacement({ ...change, irrelevant: 'do not retain' }, aliased)).toEqual(change);
    expect(gatewayReplacement(change, { ...aliased, models: [...aliased.models, aliased.models[0]] })).toBeNull();
    expect(gatewayReplacement(change, { ...aliased, route_revision: undefined })).toBeNull();
    expect(gatewayReplacement(change, { ...aliased, env_only: true })).toBeNull();
    for (const bad of [
      { type: 'unknown' }, { provider: 'foreign' }, { endpointChanged: 'true' },
      { removedIds: ['shared'] }, { removedIds: ['gateway/shared'] }, { remappedIds: null },
      { removedIds: [], remappedIds: [] }, { removedIds: ['private-model', 'private-model'] },
      { review: 'bad' }, { review: provider.route_revision }, { review: 'A'.repeat(64) },
    ]) {
      expect(gatewayReplacement({ ...change, ...bad }, aliased)).toBeNull();
    }
    expect(gatewayReplacement(JSON.stringify(change), aliased)).toBeNull();
  });
});
