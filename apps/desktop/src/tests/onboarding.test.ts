// Pure onboarding decisions: provider preselect/recommended badges, key-source
// copy and input/validation rules, model defaults/labels, workspace validation
// and the exact `complete_setup` payload. No DOM or Tauri required.
import { describe, expect, it } from 'vitest';
import type { SetupInfo, SetupProvider } from '../contract';
import {
  CONNECT_STEP_EYEBROW,
  KEY_DETECTED_LABEL,
  PROVIDER_STEP_EYEBROW,
  RECOMMENDED_LABEL,
  buildCompleteSetupRequest,
  canChangeStoredKey,
  canKeepStoredKey,
  connectHeading,
  formatContextWindow,
  initialModelFor,
  initialProviderId,
  keyDetectedLabel,
  keyInputNeeded,
  keyStatusFor,
  modelOptionLabel,
  modelOptionsFor,
  providerById,
  providerChoices,
  providerShortName,
  validateApiKey,
  validateWorkspacePath,
} from '../lib/onboarding';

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
      { id: 'claude-sonnet-4-5', label: 'Claude Sonnet 4.5', context_window: 200_000 },
      { id: 'claude-haiku-4-5', label: 'Claude Haiku 4.5', context_window: 200_000 },
    ],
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
    models: [{ id: 'gpt-4.1', label: 'GPT-4.1', context_window: 1_047_576 }],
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
  it('derives the connect heading and two-step eyebrows', () => {
    expect(connectHeading(anthropic())).toBe('Connect Anthropic (Claude)');
    expect(connectHeading(openAi())).toBe('Connect OpenAI (GPT)');
    expect(PROVIDER_STEP_EYEBROW).toContain('Step 1 of 2');
    expect(CONNECT_STEP_EYEBROW).toContain('Step 2 of 2');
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
      modelOptionLabel({ id: 'claude-sonnet-4-5', label: 'Claude Sonnet 4.5', context_window: 200_000 }),
    ).toBe('Claude Sonnet 4.5 · 200k context');
    expect(
      modelOptionLabel({ id: 'gpt-4.1', label: 'GPT-4.1', context_window: 1_047_576 }),
    ).toBe('GPT-4.1 · 1M context');
    expect(modelOptionLabel({ id: 'mystery', label: 'Mystery', context_window: 0 })).toBe(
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
    expect(status.message).toBe('Using ANTHROPIC_API_KEY from your environment');
    expect(status.detail).toContain('take precedence');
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
    expect(status.message).toBe('API key saved on this device');
    expect(status.detail).toContain('credentials');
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
      'Paste your Anthropic API key to continue.',
    );
    expect(validateApiKey('   ', true, 'OpenAI (GPT)')).toBe(
      'Paste your OpenAI API key to continue.',
    );
    expect(validateApiKey('sk-ant-abc', true, 'Anthropic (Claude)')).toBeNull();
    expect(validateApiKey('  sk-ant-abc  ', true, 'Anthropic (Claude)')).toBeNull();
    // A detected environment/stored key does not need the field filled.
    expect(validateApiKey('', false, 'Anthropic (Claude)')).toBeNull();
  });
});

describe('workspace validation and submit payload', () => {
  it('requires a non-empty workspace path and trims before validating', () => {
    expect(validateWorkspacePath('')).toBe('Choose a workspace folder to continue.');
    expect(validateWorkspacePath('   ')).toBe('Choose a workspace folder to continue.');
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
    // The backend gets `null` and resolves the environment/stored key itself.
    expect(
      buildCompleteSetupRequest({
        provider: anthropic({ key_source: 'missing' }),
        model: 'claude-sonnet-4-5',
        workspace: '/work/demo',
        apiKey: '',
        changing: false,
      }).apiKey,
    ).toBe('');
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
