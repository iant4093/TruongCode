import type { EffortTarget, KeySource, ModelDto, ModelSetupReview, SetupInfo, SetupModel, SetupProvider } from '../contract';
import { setupWorkspaceKey } from './onboarding';
import { matchesSetupDeclaration } from './providerDiagnostics';
import { environmentName, environmentOnly, validKeyPolicy } from './setupValidation';

export interface PickerRoute {
  id: string;
  provider: string;
}

/** Retained for one manual reopen after a failed change in the same chat.
 * No provider hints, reviews or credentials travel with a search. */
export interface PickerSearch {
  query: string;
  providerFilter: string | null;
  cursor: PickerRoute;
  collapsed: ReadonlySet<string>;
}

export interface CheckedModel extends PickerRoute {
  source: KeySource;
  required: boolean;
  custom: boolean;
  environment?: string;
}

export interface ModelCheck {
  routes: ReadonlyMap<string, CheckedModel>;
  detectedOrOptional: ReadonlySet<string>;
}

export interface ModelSetupOwner {
  target: EffortTarget;
  busy: boolean;
  current: () => boolean;
  commit: (review: ModelSetupReview, search: PickerSearch, apiKey?: string) => boolean;
}

export function keyHint(route: CheckedModel | undefined): string {
  if (!route) return 'Key status unknown';
  if (route.environment) return route.source === 'environment' ? 'Environment only' : 'Environment missing';
  if (!route.required) return 'No API key required';
  if (route.source === 'environment') return 'Environment key';
  if (route.source === 'stored') return 'Stored key';
  return 'Key not detected';
}

/** Match public, selectable model declarations in linear time, keeping only
 * local presence hints. Never trust the recommended model, labels or links. */
export function checkModelProviders(
  workspace: string,
  models: readonly ModelDto[],
  info: SetupInfo,
): ModelCheck | null {
  if (!workspace || setupWorkspaceKey(info) !== workspace || !Array.isArray(info.providers)) return null;
  const providers = new Set<string>();
  const repeated = new Set<string>();
  const catalog = new Map<string, { provider: SetupProvider; row: SetupModel } | null>();
  for (const provider of info.providers) {
    if (typeof provider?.id !== 'string' || !provider.id || !Array.isArray(provider.models)) return null;
    if (providers.has(provider.id)) repeated.add(provider.id);
    providers.add(provider.id);
    for (const row of provider.models) {
      if (typeof row?.id !== 'string' || !row.id) return null;
      catalog.set(row.id, catalog.has(row.id) ? null : { provider, row });
    }
  }

  const routes = new Map<string, CheckedModel>();
  const detectedOrOptional = new Set<string>();
  const seen = new Set<string>();
  for (const model of models) {
    const { id, provider } = model;
    if (seen.has(id)) {
      routes.delete(id);
      detectedOrOptional.delete(id);
      continue;
    }
    seen.add(id);
    const entry = catalog.get(id);
    if (!entry || repeated.has(provider) || ('retired_replacement' in entry.row && entry.row.retired_replacement != null) ||
        !matchesSetupDeclaration(model, entry.provider, entry.row) ||
        !Array.isArray(model.reasoning_variants) ||
        entry.row.reasoning !== model.reasoning_variants.some((variant) => variant.id !== 'default')) continue;
    const { key_source: source, key_required: required, custom } = entry.provider;
    const environment = environmentOnly(entry.provider) ? environmentName(entry.provider.env_var) : null;
    routes.set(id, { id, provider, source, required, custom, ...(environment ? { environment } : {}) });
    if (!required || source !== 'missing') detectedOrOptional.add(id);
  }
  return { routes, detectedOrOptional };
}

export function sameCheckedModel(reviewed: CheckedModel, fresh?: CheckedModel) {
  return fresh?.id === reviewed.id && fresh.provider === reviewed.provider &&
    fresh.environment === reviewed.environment &&
    fresh.source === reviewed.source && fresh.required === reviewed.required && fresh.custom === reviewed.custom;
}

export function reviewId(value: unknown): value is string {
  return typeof value === 'string' && /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/.test(value);
}

/** Only check a canonical origin returned by matchesModelReview. */
export function insecureModelOrigin(origin: string): boolean {
  const { protocol, hostname } = new URL(origin);
  return protocol === 'http:' && hostname !== 'localhost' && hostname !== '[::1]' &&
    !/^127(?:\.[0-9]{1,3}){3}$/.test(hostname);
}

export function matchesModelReview(route: CheckedModel, review: ModelSetupReview): boolean {
  if (!reviewId(review?.review_id) || route.provider !== review.provider || route.id !== review.model_id ||
      !validKeyPolicy(review) || environmentOnly(review) !== !!route.environment ||
      route.source !== review.key_source || route.required !== review.key_required ||
      typeof review.origin !== 'string' || review.origin.length > 2048) return false;
  try {
    const url = new URL(review.origin);
    return (url.protocol === 'https:' || url.protocol === 'http:') &&
      url.origin === review.origin && url.port !== '0';
  } catch {
    return false;
  }
}
