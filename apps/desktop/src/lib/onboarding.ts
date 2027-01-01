// Pure presentation and validation helpers for guided first-run onboarding (T7).
//
// No DOM and no Tauri access: `components/SetupView.tsx` maps these decisions
// onto the template's Codex Dark primitives and `src/tests/onboarding.test.ts`
// locks them down. The backend (`get_setup_info`/`complete_setup`) remains the
// source of truth for what is in the catalog, which keys exist and whether a
// workspace exists; these helpers only choose what to show and what to send.

import type { CustomProviderInput, GatewayReplacement, SetupInfo, SetupModel, SetupProvider } from '../contract';
import { mediaSearchTerms } from './inputMedia';
import { environmentHelp, environmentName, environmentOnly, missingEnvironment, validKeyPolicy } from './setupValidation';
import { validAccessWorkspace } from './workspaceAccess';
import { compactInput, modelLimits, validCapacity } from './modelLimits';

/** The onboarding flow: provider browser → connect/model → workspace (or custom provider). */
export type OnboardingStep = 'provider' | 'connect' | 'workspace' | 'custom';

/** A short-lived launch from Settings. The provider is the displayed row
 * (only detection metadata), never credentials or a replacement endpoint. */
export type ProviderAction = SetupProvider | 'custom';
export interface SetupDestination {
  workspace: string;
  action: ProviderAction;
  /** A short-lived filter from the provider row. Never part of complete_setup. */
  search?: string;
}

export const PROVIDER_SEARCH_LIMIT = 512;

/** Recompute a filter against one provider's public catalog, never key fields. */
export function setupProviderMatch(provider: SetupProvider, search?: string): ProviderChoice | null {
  if (!search?.trim() || search.length > PROVIDER_SEARCH_LIMIT || /[\p{Cc}\p{Cs}]/u.test(search)) return null;
  return providerBrowser({ providers: [provider] }, search).matching[0] ?? null;
}

/** On Windows the folder picker needs native separators while snapshots use
 * slash-separated keys. Only trust this pairing when the host supplies both.
 * Never reinterpret a literal backslash in a Unix filename or fold case. */
export function setupWorkspaceKey(info: SetupInfo | null | undefined): string | null {
  if (!info || typeof info.workspace_path !== 'string') return null;
  const path = info.workspace_path;
  const key = info.workspace_key === undefined ? path : info.workspace_key;
  if (!validAccessWorkspace(key)) return null;
  if (key === path) return key;
  const windows = /^(?:[A-Za-z]:\/|\/\/)/.test(key);
  return windows && key.replaceAll('/', '\\') === path ? key : null;
}

/** Resolve on the new host lookup. Avoid switching to a preferred provider
 * or another provider with the same label after a catalog refresh. */
export function resolveSetupDestination(info: SetupInfo, target: SetupDestination): ProviderAction | null {
  if (setupWorkspaceKey(info) !== target.workspace) return null;
  const { action } = target;
  if (action === 'custom') return action;
  const matches = info.providers.filter((item) => item.id === action.id);
  const provider = matches[0];
  if (matches.length !== 1 || provider.custom !== action.custom ||
      provider.route_revision !== action.route_revision ||
      !validKeyPolicy(provider) || !validKeyPolicy(action) || environmentOnly(provider) !== environmentOnly(action) ||
      provider.label !== action.label || provider.key_required !== action.key_required ||
      provider.key_source !== action.key_source || provider.env_var !== action.env_var) return null;
  if (target.search) {
    const prior = setupProviderMatch(action, target.search);
    const fresh = setupProviderMatch(provider, target.search);
    if (!prior || !fresh || prior.modelMatch?.query !== fresh.modelMatch?.query) return null;
    if (prior.modelMatch) {
      const before = prior.modelMatch.model;
      const after = fresh.modelMatch?.model;
      if (!after || before.id !== after.id || before.label !== after.label ||
          action.models.filter((model) => model.id === before.id).length !== 1 ||
          provider.models.filter((model) => model.id === after.id).length !== 1) return null;
    }
  }
  return provider;
}

/** One provider row: the catalog choice plus the quiet badges it shows. */
export interface ProviderChoice {
  provider: SetupProvider;
  /** Only the first catalog provider is marked Recommended. */
  recommended: boolean;
  /** A key already exists in the environment or on this device. */
  keyDetected: boolean;
  /** A single catalog row explains every term that only matched a model. */
  modelMatch?: { model: SetupModel; query: string };
}

export const KEY_DETECTED_LABEL = 'Key detected';
export const RECOMMENDED_LABEL = 'Recommended';
export const CUSTOM_PROVIDER_LABEL = 'Custom provider…';
export const PROVIDER_STEP_EYEBROW = 'Setup 1/3';
export const CONNECT_STEP_EYEBROW = 'Setup 2/3';
export const WORKSPACE_STEP_EYEBROW = 'Setup 3/3';
export const CUSTOM_STEP_EYEBROW = 'Setup · Custom';
export const SETUP_BADGE_LABEL = 'Get started';
export const START_LABEL = 'Start';
export const START_BUSY_LABEL = 'Starting…';
export const POPULAR_HEADING = 'Popular providers';

/**
 * Providers shown in the "Popular providers" section (in catalog order).
 * Any provider with a detected key is surfaced there too; the rest live behind
 * "Show all providers (N)" or search.
 */
export const POPULAR_PROVIDER_IDS: readonly string[] = [
  'anthropic',
  // T16: OpenCode provider — shown in Popular right after Anthropic; it now
  // requires an OpenCode API key / paid plan (no keyless free access here).
  'opencode',
  'openai',
  'google',
  'openrouter',
  'meta',
  'deepseek',
  'xai',
  'groq',
];

/** Provider rows in catalog order, with recommended/key-detected badges. */
export function providerChoices(info: { providers: readonly SetupProvider[] }): ProviderChoice[] {
  return info.providers.map((provider, index) => ({
    provider,
    recommended: index === 0,
    keyDetected: keyDetectedLabel(provider) !== null,
  }));
}

export interface ProviderBrowser {
  /** Rows for the "Popular providers" section (search results when querying). */
  popular: ProviderChoice[];
  /** Remaining rows revealed by "Show all providers (N)" (empty while querying). */
  others: ProviderChoice[];
  /** Direct matches first, in catalog order within each group. */
  matching: ProviderChoice[];
  /** Exactly one visible provider ID occurs as a whole query term. */
  exact?: ProviderChoice;
  total: number;
  hasQuery: boolean;
}

/**
 * Search/group providers OpenCode-style: a "Popular providers" section with
 * key-detected providers surfaced first, the remainder behind "Show all
 * providers (N)", and a flat search result when querying. Exact provider IDs
 * precede names, descriptions and individual models. Avoid combining one
 * model's name with a different model's ID to invent a match.
 */
export function providerBrowser(info: { providers: readonly SetupProvider[] }, query: string): ProviderBrowser {
  const all = providerChoices(info);
  const fold = (text: string) => text.normalize().toLowerCase();
  const needle = fold(query.trim());
  if (needle.length > 0) {
    const terms = [...new Set(needle.split(/\s+/u))];
    const exact: ProviderChoice[] = [];
    const named: ProviderChoice[] = [];
    const described: ProviderChoice[] = [];
    const models: ProviderChoice[] = [];
    for (const choice of all) {
      const { provider } = choice;
      const name = fold(provider.id + ' ' + provider.label);
      const description = fold(provider.description);
      const remaining = terms.filter((term) => !name.includes(term));
      const modelTerms = remaining.filter((term) => !description.includes(term));
      const explicit = terms.includes(fold(provider.id));
      if (modelTerms.length) {
        const model = provider.models.find((item) => {
          const text = fold(item.label + ' ' + item.id);
          return modelTerms.every((term) => text.includes(term));
        });
        if (!model) continue;
        choice.modelMatch = { model, query: modelTerms.join(' ') };
      }
      if (explicit) exact.push(choice);
      else if (!remaining.length) named.push(choice);
      else if (!modelTerms.length) described.push(choice);
      else models.push(choice);
    }
    const matching = [...exact, ...named, ...described, ...models];
    return { popular: matching, others: [], matching, total: all.length, hasQuery: true,
      exact: exact.length === 1 ? exact[0] : undefined };
  }
  const isPopular = (choice: ProviderChoice) =>
    choice.keyDetected || POPULAR_PROVIDER_IDS.includes(choice.provider.id);
  const popularRaw = all.filter(isPopular);
  // Surfacing detected-key providers first makes the "one-click-ish" path obvious.
  const popular = [
    ...popularRaw.filter((choice) => choice.keyDetected),
    ...popularRaw.filter((choice) => !choice.keyDetected),
  ];
  const others = all.filter((choice) => !isPopular(choice));
  return { popular, others, matching: all, total: all.length, hasQuery: false };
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
  if (!validCapacity(tokens)) {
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
export function modelOptionLabel(model: SetupModel, label = model.label): string {
  const context = formatContextWindow(model.context_window);
  const limits = modelLimits(model);
  return label + (context ? ' · ' + context + ' context' : '') +
    (limits ? ' · ' + compactInput(limits.input) : '');
}

/** Dropdown options for a provider's models, in catalog order. */
export function modelOptionsFor(provider: SetupProvider): Array<readonly [string, string]> {
  return provider.models.map((model) => [model.id, modelOptionLabel(model)] as const);
}

/** Terms can match different fields. Keep stored catalog order and the
 * original row objects so a selection always identifies one exact model. */
export function filterModels(provider: SetupProvider, query: string): SetupModel[] {
  const fold = (text: string) => text.normalize().toLowerCase();
  // Match provider prefixes at word boundaries. "llama" should still
  // narrow an Ollama catalog to the Llama models, never the whole list.
  const names = [fold(provider.id), fold(provider.label)];
  const words = names.flatMap((name) => [name, ...name.split(/[^\p{L}\p{N}]+/u)]);
  const tokens = [...new Set(fold(query).split(/\s+/u))].filter((token) =>
    token && !words.some((word) => word.startsWith(token)));
  if (!tokens.length) return provider.models;
  return provider.models.filter((model) => {
    const text = fold(model.label + ' ' + model.id + ' ' + mediaSearchTerms(model.input_media));
    return tokens.every((token) => text.includes(token));
  });
}

/** Visible model count copy: `10 models` or `2 of 10 models`. */
export function modelCountLabel(total: number, shown: number): string {
  const noun = total === 1 ? 'model' : 'models';
  return shown === total ? `${total} ${noun}` : `${shown} of ${total} ${noun}`;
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

/** Quiet badge text on a provider row; null when no key is detected. */
export function keyDetectedLabel(provider: SetupProvider): string | null {
  return provider.key_source === 'missing' || !validKeyPolicy(provider) ? null : KEY_DETECTED_LABEL;
}

/** Key area copy for the connect step. */
export interface KeyStatusCopy {
  kind: 'environment' | 'environment-missing' | 'stored' | 'input';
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
  if (missingEnvironment(provider)) {
    return { kind: 'environment-missing', message: environmentHelp(provider.env_var), detail: null };
  }
  if (provider.key_source === 'environment') {
    return {
      kind: 'environment',
      message: `Using ${environmentName(provider.env_var)}`,
      detail: environmentOnly(provider) ? 'This provider only uses the environment.' : 'Overrides saved keys.',
    };
  }
  if (provider.key_source === 'stored' && !changing) {
    return {
      kind: 'stored',
      message: 'Key saved on this device',
      detail: 'Saved locally.',
    };
  }
  return { kind: 'input', message: '', detail: null };
}

/**
 * True when the password input must be shown (missing or changing a saved key).
 * Optional-key custom providers still show the (optional) input when no key is
 * detected, so a local server can be used without one.
 */
export function keyInputNeeded(provider: SetupProvider, changing: boolean): boolean {
  if (environmentOnly(provider)) return false;
  if (!provider.key_required) {
    if (provider.key_source === 'environment') {
      return false;
    }
    return !(provider.key_source === 'stored' && !changing);
  }
  if (provider.key_source === 'missing') {
    return true;
  }
  return provider.key_source === 'stored' && changing;
}

/** True when the saved-key row should offer "Change key". */
export function canChangeStoredKey(provider: SetupProvider, changing: boolean): boolean {
  return !environmentOnly(provider) && provider.key_source === 'stored' && !changing;
}

/** True when the input opened by "Change key" can be dismissed with "Use saved key". */
export function canKeepStoredKey(provider: SetupProvider, changing: boolean): boolean {
  return !environmentOnly(provider) && provider.key_source === 'stored' && changing;
}

/** Inline API-key validation; only required when the input is actually shown. */
export function validateApiKey(
  value: string,
  needed: boolean,
  providerLabel: string,
  required = true,
): string | null {
  if (!needed) {
    return null;
  }
  if (value.trim().length === 0) {
    return required ? `Paste your ${providerShortName(providerLabel)} API key.` : null;
  }
  return null;
}

/** Inline workspace validation; the backend does the real existence check. */
export function validateWorkspacePath(value: string): string | null {
  if (value.trim().length === 0) {
    return 'Choose a workspace folder.';
  }
  return null;
}

/** Current hosts omit retired entries. Older catalogs may still include them. */
export function freeSetupModel(model: SetupModel): boolean {
  return model.free === true && !('retired_replacement' in model && model.retired_replacement != null);
}

/** Keep the accessible description and the short provider row consistent. */
export function providerBlurb(provider: SetupProvider, style: 'short' | 'description' = 'short'): string {
  if (environmentOnly(provider)) return 'Environment only';
  if (provider.id === 'openrouter' && !provider.models.some(freeSetupModel)) return 'Multi-provider gateway';
  if (style === 'description') return provider.description;
  const blurbs: Record<string, string> = {
    anthropic: 'Claude models',
    opencode: 'Requires an OpenCode key',
    openai: 'GPT models',
    google: 'Gemini models',
    openrouter: 'Many models, incl. free',
    meta: 'Muse models',
    deepseek: 'DeepSeek models',
    xai: 'Grok models',
    groq: 'Fast open models',
    mistral: 'Mistral models',
    togetherai: 'Open models',
    fireworks: 'Hosted open models',
    cerebras: 'Fast inference',
    vercel: 'Multi-provider gateway',
  };
  return blurbs[provider.id] ?? provider.description;
}

/** Provider-row access hint: env var for keyed providers, free/optional copy otherwise. */
export function providerAccessHint(provider: SetupProvider): string {
  if (environmentOnly(provider)) return environmentName(provider.env_var);
  if (!provider.key_required) {
    return 'API key optional';
  }
  return provider.env_var;
}

/** Subtitle for the connect step: bundled providers need a key; custom local ones may not. */
export function connectSubtitleFor(provider: SetupProvider): string {
  if (environmentOnly(provider)) return 'This provider requires an environment variable.';
  if (provider.key_required !== false) {
    return 'Paste your API key and pick a model.';
  }
  return 'No key needed. Pick a model.';
}

export function keySummaryFor(
  provider: SetupProvider,
  apiKey: string,
  changing: boolean,
): string {
  if (environmentOnly(provider)) return keyStatusFor(provider, changing).message;
  if (provider.key_source === 'environment' && !(changing && apiKey.trim().length > 0)) {
    return `Using ${environmentName(provider.env_var)}`;
  }
  if (provider.key_source === 'stored' && !changing) {
    return 'Key saved on this device';
  }
  if (apiKey.trim().length > 0) {
    return 'Key ready to save';
  }
  if (!provider.key_required) {
    return 'No key needed';
  }
  return 'Key saved on this device';
}

/** Payload for `completeSetup` (camelCase command args, snake_case response). */
export interface CompleteSetupRequest {
  provider: string;
  model: string;
  apiKey: string | null;
  workspace: string;
  customProvider?: CustomProviderInput | null;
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
  const trimmedKey = apiKey.trim();
  // Optional keys (custom local endpoints only) are sent as null — never as an
  // empty string. Required providers (including OpenCode) are validated before
  // submit; a detected stored/env key is also null so the backend resolves it.
  return {
    provider: provider.id,
    model: model.trim(),
    apiKey: needsInput && trimmedKey.length > 0 ? trimmedKey : null,
    workspace: workspace.trim(),
  };
}

// ---------------------------------------------------------------------------
// Custom OpenAI-compatible provider (T7)
// ---------------------------------------------------------------------------

export interface CustomProviderDraft {
  api?: CustomProviderInput['api'];
  id: string;
  baseUrl: string;
  apiKey: string;
  modelIdsText: string;
  contextWindowText: string;
}

export const EMPTY_CUSTOM_PROVIDER_DRAFT: CustomProviderDraft = {
  id: '',
  baseUrl: '',
  apiKey: '',
  modelIdsText: '',
  contextWindowText: '',
};

export interface CustomProviderErrors {
  api?: string;
  id?: string;
  baseUrl?: string;
  modelIds?: string;
  contextWindow?: string;
}

export interface CustomProviderValidation {
  /** Field errors keyed by field; empty object when the draft is valid. */
  errors: CustomProviderErrors;
  /** Normalized payload, present only when there are no errors. */
  input: CustomProviderInput | null;
  /** Normalized lowercase provider id (for collision hints/preview). */
  normalizedId: string;
  /** Parsed model ids in input order (deduplicated), even if other fields failed. */
  modelIds: string[];
}

/** Normalize a provider ID into a lowercase slug usable in `[mcp.servers]`-style ids. */
export function slugifyProviderId(raw: string): string {
  return raw
    .trim()
    .toLowerCase()
    .replace(/[\s]+/g, '-')
    .replace(/[^a-z0-9_-]+/g, '-')
    .replace(/-+/g, '-')
    .replace(/^[-_]+|[-_]+$/g, '');
}

/** Compare the actual ID that the custom form would submit. */
export function reservedGateway(info: SetupInfo, raw: string): boolean {
  const id = slugifyProviderId(raw);
  return !!id && info.providers.some((row) => row.id.toLowerCase() === id && environmentOnly(row));
}

/** Only an absent, new custom provider may use the creation marker.
 * Never substitute a refreshed revision for the one that was reviewed.
 * Earlier setup snapshots without revisions retain the old request shape.
 * The native command independently requires its own current binding. */
export function setupRouteRevision(info: SetupInfo, request: CompleteSetupRequest): string | null | undefined {
  const matches = info.providers.filter((row) => request.customProvider
    ? row.id.toLowerCase() === request.provider : row.id === request.provider);
  if (request.customProvider && matches.length === 0) return 'new';
  if (matches.length !== 1) return null;
  const revision = matches[0].route_revision;
  if (revision === undefined && info.providers.every((row) => row.route_revision === undefined)) return undefined;
  return typeof revision === 'string' && /^[0-9a-f]{64}$/.test(revision) ? revision : null;
}

/** A final local read protects a staged key, custom replacement or
 * environment-only selection if the catalog changed during setup. */
export function sameSetupRoute(before: SetupInfo, fresh: SetupInfo, request: CompleteSetupRequest): boolean {
  const workspace = setupWorkspaceKey(before);
  if (!workspace || setupWorkspaceKey(fresh) !== workspace || !Array.isArray(fresh.providers)) return false;
  const reviewed = setupRouteRevision(before, request);
  if (reviewed === null || reviewed !== setupRouteRevision(fresh, request)) return false;
  const { provider, customProvider } = request;
  const matches = (row: SetupProvider) => customProvider
    ? row.id.toLowerCase() === provider : row.id === provider;
  const prior = before.providers.filter(matches);
  const next = fresh.providers.filter(matches);
  if (customProvider && !prior.length) return !next.length;
  if (prior.length !== 1 || next.length !== 1 ||
      !resolveSetupDestination(fresh, { action: prior[0], workspace })) return false;
  const current = next[0];
  if (customProvider) return current.custom && !environmentOnly(current);
  const selected = prior[0].models.filter((model) => model.id === request.model);
  const available = current.models.filter((model) => model.id === request.model);
  return !missingEnvironment(current) && !(environmentOnly(current) && request.apiKey !== null) &&
    selected.length === 1 && available.length === 1 && selected[0].label === available[0].label;
}

// The setup snapshot intentionally omits the saved URL and API path. When
// updating an ID, only the host can resolve matching models and retained limits.
export function customSetupSummary(input: CustomProviderInput, existing?: SetupProvider) {
  const id = input.modelIds[0];
  const report = input.modelSettings?.find((row) => row.id === id);
  const context = report?.contextWindow ?? input.contextWindow ?? (existing ? undefined : 128_000);
  const parts = [id, context ? context.toLocaleString() + ' context' : 'Saved or default context'];
  if (report?.maxInput != null) {
    const cap = Math.min(report.maxInput, context ?? report.maxInput);
    parts.push((existing ? 'Up to ' : '') + cap.toLocaleString() + ' input');
  }
  if (report?.tools === false) parts.push('Chat only');
  else if (existing && report?.tools === true) parts.push('Tools enabled');
  else parts.push('Custom');
  const key = input.apiKey ? 'Key ready to save' : !existing ? 'No key needed'
    : existing.key_source === 'environment' ? 'Environment key'
    : existing.key_source === 'stored' ? 'Saved key setting' : 'No key entered';
  return { model: parts.join(' · '), key };
}

const utf8 = new TextEncoder();
export const CUSTOM_MODEL_LIMIT = 64;

/** A gateway may live on a LAN. Discovery additionally requires HTTPS or
 * loopback HTTP. Credentials belong only in the separate key field. */
export function customBaseUrl(value: string): URL | null {
  const raw = value.trim();
  if (!/^https?:\/\/[^/]/.test(raw) || raw.length > 2048 || utf8.encode(raw).length > 2048 ||
      /[\\?#@%\s\p{C}]/u.test(raw) || raw.split('://').length !== 2 ||
      raw.split('/').some((part) => part === '.' || part === '..') || raw.split('/')[2].endsWith(':')) {
    return null;
  }
  try {
    const url = new URL(raw);
    return url.hostname && url.port !== '0' ? url : null;
  } catch {
    return null;
  }
}

/** Parse comma/newline separated model IDs into a trimmed, de-duplicated list. */
export function parseModelIds(text: string): string[] {
  const ids = new Set<string>();
  for (const part of text.split(/[\n,]+/)) {
    const id = part.trim();
    if (id.length > 0) ids.add(id);
  }
  return [...ids];
}

function validModelId(id: string): boolean {
  return id.length > 0 && id.length <= 200 && utf8.encode(id).length <= 200 && !/[\s,\p{Cc}]/u.test(id);
}

// The host reserves provider/id for the local route to id, even when id
// currently has no saved alias. A lone qualified gateway name remains valid.
function modelNameConflict(provider: string, ids: Set<string>): boolean {
  if (!provider) return false;
  for (const id of ids) {
    if (ids.has(provider + '/' + id)) return true;
  }
  return false;
}

/** Local chat IDs may be qualified to keep two gateways distinct. Only
 * submit upstream names, and only add saved names after an explicit action. */
export function missingGatewayModels(provider: SetupProvider | undefined, current: string[]) {
  if (!provider?.custom || environmentOnly(provider)) return null;
  const present = new Set(current);
  const missing = provider.models.filter((model) => !present.has(model.remote_id ?? model.id));
  const wires = new Set(provider.models.map((model) => model.remote_id ?? model.id));
  // A pasted local ID may also be present beside the wire name returned by
  // discovery. Translate only known aliases, never actual gateway names.
  const aliases = provider.models.filter((model) => model.remote_id && present.has(model.id) &&
    !wires.has(model.id) && validModelId(model.remote_id));
  if (!missing.length && !aliases.length) return null;
  const names = new Map(aliases.map((model) => [model.id, model.remote_id]));
  const corrected = [...new Set(current.map((id) => names.get(id) ?? id))];
  const merged = new Set(corrected);
  for (const wire of wires) merged.add(wire);
  const issue = merged.size > CUSTOM_MODEL_LIMIT
    ? 'Adding the saved models would exceed the 64-model limit. Remove other entries or use another provider ID.'
    : [...merged].some((id) => !validModelId(id))
      ? 'Some model names cannot be added here. Use a different provider ID to keep the saved list.'
      : modelNameConflict(provider.id, merged)
        ? 'Including saved models would list a name both with and without the provider ID. Choose one name to keep.'
        : null;
  return { missing, aliases, corrected, next: [...merged], issue };
}

/** Only name saved local IDs from the reviewed setup snapshot. An unrelated
 * or malformed native rejection must never become confirmation UI. */
export function gatewayReplacement(reason: unknown, provider: SetupProvider | undefined): GatewayReplacement | null {
  if (!provider?.custom || environmentOnly(provider) || !provider.route_revision ||
      !/^[0-9a-f]{64}$/.test(provider.route_revision) || !reason || typeof reason !== 'object') return null;
  const value = reason as Partial<GatewayReplacement>;
  if (value.type !== 'gateway_replacement' || value.provider !== provider.id ||
      typeof value.endpointChanged !== 'boolean' || typeof value.review !== 'string' ||
      !/^[0-9a-f]{64}$/.test(value.review) || value.review === provider.route_revision ||
      !Array.isArray(value.removedIds) || !Array.isArray(value.remappedIds)) return null;
  const ids = new Set(provider.models.map((model) => model.id));
  const changes = [...value.removedIds, ...value.remappedIds];
  if (ids.size !== provider.models.length || (!changes.length && !value.endpointChanged) ||
      changes.some((id) => typeof id !== 'string' || !ids.delete(id))) return null;
  return {
    type: 'gateway_replacement', provider: provider.id, endpointChanged: value.endpointChanged,
    removedIds: [...value.removedIds], remappedIds: [...value.remappedIds], review: value.review,
  };
}

/** Match the catalog's relative path grammar before displaying the destination. */
export function validGatewayPath(path: string): boolean {
  return path.length > 0 && path.length <= 2048 && !/[^a-zA-Z0-9/:._~-]/.test(path) &&
    !path.includes('//') && !path.split('/').some((part) => part === '.' || part === '..');
}

export function gatewayDestination({ baseUrl, api, apiKey }: Pick<CustomProviderInput, 'baseUrl' | 'api' | 'apiKey'>): string | null {
  if (!api || !validGatewayPath(api.path) || !customBaseUrl(baseUrl)) return null;
  const path = api.path.replace(/^\//, '');
  const url = baseUrl.trim().replace(/\/+$/, '') + (path ? '/' + path : '');
  const key = apiKey?.trim();
  return key && url.includes(key) ? null : url;
}

/**
 * Validate the custom provider form client-side (the host validates again and
 * is authoritative). `bundledIds` are the built-in provider ids that must not
 * be shadowed; an existing custom id replaces that custom provider's entry.
 */
export function validateCustomProvider(
  draft: CustomProviderDraft,
  bundledIds: readonly string[],
): CustomProviderValidation {
  const errors: CustomProviderErrors = {};
  const normalizedId = slugifyProviderId(draft.id);
  const modelIds = parseModelIds(draft.modelIdsText);

  if (normalizedId.length === 0) {
    errors.id = 'Enter a provider ID (e.g. ollama).';
  } else if (normalizedId.length > 40) {
    errors.id = 'Provider ID must be 40 characters or fewer.';
  } else if (bundledIds.includes(normalizedId)) {
    errors.id = `\`${normalizedId}\` is a built-in provider. Choose a different ID.`;
  }

  const baseUrl = draft.baseUrl.trim().replace(/\/+$/, '');
  if (baseUrl.length === 0) {
    errors.baseUrl = 'Enter a base URL (e.g. http://localhost:11434/v1).';
  } else if (/\s/.test(baseUrl) || !/^https?:\/\//i.test(baseUrl)) {
    errors.baseUrl = 'Base URL must start with http:// or https:// and contain no spaces.';
  } else if (!customBaseUrl(draft.baseUrl)) {
    errors.baseUrl = 'Enter a valid API base URL without credentials, query parameters or fragments.';
  }

  if (modelIds.length === 0) {
    errors.modelIds = 'Enter at least one model ID (e.g. llama3.1:8b).';
  } else if (modelIds.length > CUSTOM_MODEL_LIMIT) {
    errors.modelIds = `Add at most ${CUSTOM_MODEL_LIMIT} models per custom provider.`;
  } else if (modelIds.some((id) => !validModelId(id))) {
    errors.modelIds = 'Model IDs cannot contain spaces, commas or control characters. Each ID can use up to 200 UTF-8 bytes.';
  } else if (modelNameConflict(normalizedId, new Set(modelIds))) {
    errors.modelIds = 'A model is listed both with and without the provider ID. Keep only the name used by your gateway.';
  }

  let contextWindow: number | null = null;
  const contextText = draft.contextWindowText.trim();
  if (contextText.length > 0) {
    if (!/^\d+$/.test(contextText)) {
      errors.contextWindow = 'Use a whole number from 1,024 to 10,000,000.';
    } else {
      const parsed = Number.parseInt(contextText, 10);
      if (!Number.isFinite(parsed) || parsed < 1024 || parsed > 10_000_000) {
        errors.contextWindow = 'Use a whole number from 1,024 to 10,000,000.';
      } else {
        contextWindow = parsed;
      }
    }
  }

  if (draft.api && (!['chat_completions', 'responses'].includes(draft.api.protocol) ||
      !validGatewayPath(draft.api.path))) {
    errors.api = 'Enter a relative request path without spaces, query parameters, fragments or parent segments.';
  } else if (draft.api && !errors.baseUrl && !gatewayDestination(draft)) {
    errors.api = 'Keep the API key out of the request URL.';
  }

  const valid = Object.keys(errors).length === 0;
  const input: CustomProviderInput | null = valid
    ? {
        id: normalizedId,
        baseUrl,
        ...(draft.api ? { api: { ...draft.api } } : {}),
        apiKey: draft.apiKey.trim().length > 0 ? draft.apiKey.trim() : null,
        modelIds,
        contextWindow,
      }
    : null;
  return { errors, input, normalizedId, modelIds };
}

/** Build the `complete_setup` payload for a validated custom provider. */
export function buildCustomSetupRequest(
  input: CustomProviderInput,
  workspace: string,
): CompleteSetupRequest {
  return {
    provider: input.id,
    model: input.modelIds[0] ?? '',
    apiKey: input.apiKey ?? null,
    workspace: workspace.trim(),
    customProvider: input,
  };
}
