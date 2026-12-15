// Pure presentation and validation helpers for guided first-run onboarding.
//
// No DOM and no Tauri access: `components/SetupView.tsx` maps these decisions
// onto the template's Codex Dark primitives and `src/tests/onboarding.test.ts`
// locks them down. The backend (`get_setup_info`/`complete_setup`) remains the
// source of truth for what is in the catalog, which keys exist and whether a
// workspace exists; these helpers only choose what to show and what to send.

import type { SetupInfo, SetupModel, SetupProvider } from '../contract';

/** The onboarding flow has exactly two simple steps. */
export type OnboardingStep = 'provider' | 'connect';

/** One provider card: the catalog choice plus the quiet badges it shows. */
export interface ProviderChoice {
  provider: SetupProvider;
  /** The first catalog provider is the recommended default. */
  recommended: boolean;
  /** A key already exists in the environment or on this device. */
  keyDetected: boolean;
}

export const KEY_DETECTED_LABEL = 'Key detected';
export const RECOMMENDED_LABEL = 'Recommended';
export const PROVIDER_STEP_EYEBROW = 'First-run setup · Step 1 of 2';
export const CONNECT_STEP_EYEBROW = 'First-run setup · Step 2 of 2';
export const SETUP_BADGE_LABEL = 'Get started';
export const START_LABEL = 'Start using TruongCode';
export const START_BUSY_LABEL = 'Setting things up…';

/** Provider cards in catalog order, with recommended/key-detected badges. */
export function providerChoices(info: SetupInfo): ProviderChoice[] {
  return info.providers.map((provider, index) => ({
    provider,
    recommended: index === 0,
    keyDetected: provider.key_source !== 'missing',
  }));
}

/**
 * Provider preselected when the connect step opens: the backend preference
 * (configured model's provider, else a keyed provider) when it names a real
 * provider, otherwise the first catalog provider.
 */
export function initialProviderId(info: SetupInfo): string | null {
  const preferred = info.preferred_provider;
  if (preferred !== null && info.providers.some((provider) => provider.id === preferred)) {
    return preferred;
  }
  return info.providers[0]?.id ?? null;
}

/** Look up the selected provider, or null when it is unknown/stale. */
export function providerById(info: SetupInfo, providerId: string | null): SetupProvider | null {
  if (providerId === null) {
    return null;
  }
  return info.providers.find((provider) => provider.id === providerId) ?? null;
}

/**
 * Short provider name for inline copy: `Anthropic (Claude)` → `Anthropic`,
 * `OpenAI (GPT)` → `OpenAI`; anything without the trailing family is unchanged.
 */
export function providerShortName(label: string): string {
  const trimmed = label.trim();
  const index = trimmed.indexOf(' (');
  return index > 0 && trimmed.endsWith(')') ? trimmed.slice(0, index).trim() : trimmed;
}

/** Heading for the connect step: `Connect Anthropic (Claude)`. */
export function connectHeading(provider: SetupProvider): string {
  return `Connect ${provider.label}`;
}

/** Compact context-window label: `200k`, `1M`, `128k`. Empty when unknown. */
export function formatContextWindow(tokens: number): string {
  if (!Number.isFinite(tokens) || tokens <= 0) {
    return '';
  }
  if (tokens >= 1_000_000) {
    const millions = tokens / 1_000_000;
    const label = Number.isInteger(millions) ? String(millions) : millions.toFixed(1);
    return `${label.replace(/\.0$/, '')}M`;
  }
  if (tokens >= 1_000) {
    const thousands = tokens / 1_000;
    return `${Number.isInteger(thousands) ? thousands : Math.round(thousands)}k`;
  }
  return String(Math.round(tokens));
}

/** One model dropdown option: `Claude Sonnet 4.5 · 200k context`. */
export function modelOptionLabel(model: SetupModel): string {
  const context = formatContextWindow(model.context_window);
  return context.length > 0 ? `${model.label} · ${context} context` : model.label;
}

/** Dropdown options for a provider's models, in catalog order. */
export function modelOptionsFor(provider: SetupProvider): Array<readonly [string, string]> {
  return provider.models.map((model) => [model.id, modelOptionLabel(model)] as const);
}

/**
 * Default model for a provider: the configured build model when it belongs to
 * this provider, else the provider's recommended model, else its first model.
 */
export function initialModelFor(provider: SetupProvider, configuredModel: string | null): string {
  const belongs = (id: string | null): id is string =>
    id !== null && provider.models.some((model) => model.id === id);
  if (belongs(configuredModel)) {
    return configuredModel;
  }
  if (belongs(provider.recommended_model)) {
    return provider.recommended_model;
  }
  return provider.models[0]?.id ?? '';
}

/** Quiet badge text on a provider card; null when no key is detected. */
export function keyDetectedLabel(provider: SetupProvider): string | null {
  return provider.key_source === 'missing' ? null : KEY_DETECTED_LABEL;
}

/** Key area copy for the connect step. */
export interface KeyStatusCopy {
  kind: 'environment' | 'stored' | 'input';
  /** Banner/row message for a detected key; empty when input is shown. */
  message: string;
  /** Secondary explanation for a detected key; null when not applicable. */
  detail: string | null;
}

/**
 * Decide what the API-key area shows: an environment notice (always wins), the
 * saved-key row (with a Change key action), or the password input.
 */
export function keyStatusFor(provider: SetupProvider, changing: boolean): KeyStatusCopy {
  if (provider.key_source === 'environment') {
    return {
      kind: 'environment',
      message: `Using ${provider.env_var} from your environment`,
      detail: 'Environment keys take precedence over keys saved on this device.',
    };
  }
  if (provider.key_source === 'stored' && !changing) {
    return {
      kind: 'stored',
      message: 'API key saved on this device',
      detail: 'Stored in your local credentials file — no need to paste it again.',
    };
  }
  return { kind: 'input', message: '', detail: null };
}

/** True when the password input must be shown (missing or changing a saved key). */
export function keyInputNeeded(provider: SetupProvider, changing: boolean): boolean {
  if (provider.key_source === 'missing') {
    return true;
  }
  return provider.key_source === 'stored' && changing;
}

/** True when the saved-key row should offer "Change key". */
export function canChangeStoredKey(provider: SetupProvider, changing: boolean): boolean {
  return provider.key_source === 'stored' && !changing;
}

/** True when the input opened by "Change key" can be dismissed with "Use saved key". */
export function canKeepStoredKey(provider: SetupProvider, changing: boolean): boolean {
  return provider.key_source === 'stored' && changing;
}

/** Inline API-key validation; only required when the input is actually shown. */
export function validateApiKey(value: string, needed: boolean, providerLabel: string): string | null {
  if (!needed) {
    return null;
  }
  if (value.trim().length === 0) {
    return `Paste your ${providerShortName(providerLabel)} API key to continue.`;
  }
  return null;
}

/** Inline workspace validation; the backend does the real existence check. */
export function validateWorkspacePath(value: string): string | null {
  if (value.trim().length === 0) {
    return 'Choose a workspace folder to continue.';
  }
  return null;
}

/** Payload for `completeSetup` (camelCase command args, snake_case response). */
export interface CompleteSetupRequest {
  provider: string;
  model: string;
  apiKey: string | null;
  workspace: string;
}

/**
 * Build the `complete_setup` payload: trim everything and only send a pasted
 * key when the input is active. A detected environment or unchanged saved key
 * is never retyped or resent — the backend resolves it from its own store.
 */
export function buildCompleteSetupRequest({
  provider,
  model,
  workspace,
  apiKey,
  changing,
}: {
  provider: SetupProvider;
  model: string;
  workspace: string;
  apiKey: string;
  changing: boolean;
}): CompleteSetupRequest {
  const needsInput = keyInputNeeded(provider, changing);
  return {
    provider: provider.id,
    model: model.trim(),
    apiKey: needsInput ? apiKey.trim() : null,
    workspace: workspace.trim(),
  };
}
