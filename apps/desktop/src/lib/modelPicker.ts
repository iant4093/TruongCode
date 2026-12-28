// Pure model picker model (T18): provider grouping, favourites section,
// hidden-model filtering and case-insensitive search over friendly name, raw
// id and provider (both friendly label and raw id). Kept free of React/DOM so
// grouping/order/search/count behaviour is unit-testable and shared by the
// dialog and the App.
//
// Ordering mirrors the old grouped dropdown: a `Favourites` section first
// (OpenCode's picker pulls favourites out of the provider groups), then
// provider groups in catalog order. Favourited models live only in the
// Favourites section while visible (never duplicated), and hidden model ids
// never appear — even when they are the active model (the composer trigger
// keeps showing the active label; the picker simply omits the row).

import type { ModelDto } from '../contract';
import type { RecentModel } from './modelRecents';
import { firstModelChoices, matchModels } from './modelSearch';
import { modelRelease } from './modelLabel';
import { modelLimits, validCapacity } from './modelLimits';
import { mediaSearchTerms } from './inputMedia';
import { formatContextWindow, modelDisplayName } from './format';
import { providerLabel } from './view';

export const MODEL_PICKER_FAVOURITES_TITLE = 'Favourites';

export interface ModelPickerRow {
  release?: ModelDto['release'];
  input_media?: ModelDto['input_media'];
  chatOnly?: boolean;
  /** Raw catalog id (`set_model` value). */
  id: string;
  /** Friendly display name (`OpenRouter / Muse Ember 1.1 Free` row → `Muse Ember 1.1 Free`). */
  name: string;
  provider: string;
  /** Compact context label (`200k`, `1M`); empty when unknown. */
  contextLabel: string;
  contextWindow: number;
  inputLimit?: number;
  /** Zero input + zero output cost → `Free` badge. */
  free: boolean;
  favourite: boolean;
  current: boolean;
}

export interface ModelPickerGroup {
  /** Stable group key, independent of the display label. */
  id: string;
  title: string;
  kind: 'favourites' | 'recent' | 'provider';
  models: ModelPickerRow[];
}

export interface ModelPickerModel {
  groups: ModelPickerGroup[];
  /** Every selectable row in rendered order (unique model ids). */
  rows: ModelPickerRow[];
  /** Unique models matching the current search (and not hidden). */
  matched: number;
  /** Non-hidden models within the selected provider, before text search. */
  visible: number;
  /** All visible serving providers before either filter, in catalog order. */
  providers: { id: string; label: string; count: number }[];
  /** Strongest query match before lifting favourites into their own group. */
  preferred?: string;
  /** Trimmed current query. */
  query: string;
}

export interface ModelPickerInput {
  currentModelId: string;
  favouriteIds: readonly string[];
  recentModels?: readonly RecentModel[];
  /** Ids hidden in Settings → Models; never shown in the picker. */
  hiddenIds: readonly string[];
  /** An explicit local key filter, independent of text and serving provider. */
  eligible?: ReadonlySet<string>;
  /** Exact serving route. A vendor prefix in a model id is not a route. */
  providerFilter?: string | null;
  query: string;
}

/**
 * Zero-cost OpenRouter routes get the Free badge. OpenCode's zero-cost catalog
 * entries are NOT free here — they work only inside OpenCode and require an
 * OpenCode API key/plan in TruongCode.
 */
export function isFreeModel(
  model: Pick<ModelDto, 'input_cost_per_mtok' | 'output_cost_per_mtok'> & {
    provider?: string;
    pricing_unknown?: boolean;
  },
): boolean {
  return (model.pricing_unknown === undefined || model.pricing_unknown === false) && model.provider !== 'opencode' &&
    model.input_cost_per_mtok === 0 && model.output_cost_per_mtok === 0;
}

export type ModelCost = 'free' | 'priced' | 'unknown';

/** No-price placeholders, notably gateways and plan-based routes, are not
 * evidence that a model is free. One non-zero rate is still a priced route. */
export function modelCost(model: Pick<ModelDto,
  'provider' | 'pricing_unknown' | 'input_cost_per_mtok' | 'output_cost_per_mtok'>): ModelCost {
  if (isFreeModel(model)) return 'free';
  const rates = [model.input_cost_per_mtok, model.output_cost_per_mtok];
  return (model.pricing_unknown === undefined || model.pricing_unknown === false) &&
    rates.every((rate) => Number.isFinite(rate) && rate >= 0) &&
    rates.some((rate) => rate > 0) ? 'priced' : 'unknown';
}

/** Search terms: whitespace-separated, lower-cased tokens (all must match). */
export function modelSearchTokens(query: string): string[] {
  return query
    .trim()
    .toLowerCase()
    .split(/\s+/)
    .filter((token) => token.length > 0);
}

/** Lower-cased haystack for one model: friendly name, raw id + provider labels. */
export function modelSearchHaystack(model: Pick<ModelDto, 'id' | 'provider' | 'input_media' | 'release'>): string {
  const release = modelRelease(model.release);
  return [
    ...(release ? [release.name, release.family ?? ''] : []),
    modelDisplayName(model.id),
    model.id,
    model.provider,
    providerLabel(model.provider),
    mediaSearchTerms(model.input_media),
  ]
    .join(' ')
    .toLowerCase();
}

/**
 * Build the picker sections + flat navigation rows for the current query.
 * Deduplicates repeated catalog ids (first wins), drops hidden ids, searches
 * name/id/provider, lifts favourites into a top section, and keeps catalog
 * order everywhere else.
 */
export function buildModelPicker(
  models: readonly ModelDto[],
  input: ModelPickerInput,
): ModelPickerModel {
  const hidden = new Set(input.hiddenIds);
  const favourites = new Set(input.favouriteIds);
  const visibleModels: ModelDto[] = [];
  const counts = new Map<string, number>();

  for (const model of firstModelChoices(models)) {
    if (hidden.has(model.id)) continue;
    counts.set(model.provider, (counts.get(model.provider) ?? 0) + 1);
    if (input.eligible && !input.eligible.has(model.id)) continue;
    if (input.providerFilter == null || model.provider === input.providerFilter) visibleModels.push(model);
  }
  const providers = Array.from(counts, ([id, count]) => ({ id, label: providerLabel(id), count }));
  const labels = new Set<string>();
  const duplicateLabels = new Set<string>();
  for (const { label } of providers) {
    if (labels.has(label)) duplicateLabels.add(label);
    labels.add(label);
  }
  for (const entry of providers) {
    if (duplicateLabels.has(entry.label)) entry.label += ' · ' + entry.id;
  }
  const { matches: matchedModels, preferred } = matchModels(visibleModels, input.query);

  const makeRow = (model: ModelDto): ModelPickerRow => {
    const release = modelRelease(model.release);
    const limits = modelLimits(model);
    return {
      id: model.id,
      ...(release && { release }),
      ...(model.input_media && { input_media: model.input_media }),
      ...(model.supports_tools === false && { chatOnly: true }),
      name: release?.name ?? modelDisplayName(model.id),
      provider: model.provider,
      contextLabel: validCapacity(model.context_window) ? formatContextWindow(model.context_window) : '',
      contextWindow: model.context_window,
      ...(limits && { inputLimit: limits.input }),
      free: isFreeModel(model),
      favourite: favourites.has(model.id),
      current: model.id === input.currentModelId,
    };
  };

  const groups: ModelPickerGroup[] = [];
  const favouriteModels = matchedModels.filter((model) => favourites.has(model.id));
  if (favouriteModels.length > 0) {
    groups.push({
      id: 'favourites',
      title: MODEL_PICKER_FAVOURITES_TITLE,
      kind: 'favourites',
      models: favouriteModels.map(makeRow),
    });
  }

  // History changes browsing order only. A search still ranks exact ids
  // independently, and an old route cannot select a different provider.
  const recent = new Map<string, ModelDto>();
  if (!input.query.trim()) {
    for (const saved of input.recentModels ?? []) {
      if (favourites.has(saved.id) || recent.has(saved.id)) continue;
      const model = matchedModels.find((row) => row.id === saved.id && row.provider === saved.provider);
      if (model) recent.set(model.id, model);
    }
    if (recent.size) {
      groups.push({ id: 'recent', title: 'Recent', kind: 'recent', models: Array.from(recent.values(), makeRow) });
    }
  }

  // Keep the remaining models in provider and catalog order.
  const providerOrder: string[] = [];
  const byProvider = new Map<string, ModelDto[]>();
  for (const model of matchedModels) {
    if (favourites.has(model.id) || recent.has(model.id)) continue;
    let bucket = byProvider.get(model.provider);
    if (bucket === undefined) {
      bucket = [];
      byProvider.set(model.provider, bucket);
      providerOrder.push(model.provider);
    }
    bucket.push(model);
  }
  for (const provider of providerOrder) {
    groups.push({
      id: `provider:${provider}`,
      title: providerLabel(provider),
      kind: 'provider',
      models: (byProvider.get(provider) ?? []).map(makeRow),
    });
  }

  return {
    groups,
    rows: groups.flatMap((group) => group.models),
    matched: matchedModels.length,
    preferred,
    visible: visibleModels.length,
    providers,
    query: input.query.trim(),
  };
}

/** Provider folds affect browsing only. Searches and an explicit provider
 * reveal their complete results without changing the user's folds. */
export function browseModelGroups(
  result: ModelPickerModel,
  collapsed: ReadonlySet<string>,
  providerFilter: string | null,
) {
  const browsing = !result.query && providerFilter === null;
  const groups = result.groups.map((group) => {
    const foldable = browsing && group.kind === 'provider';
    return { ...group, foldable, folded: foldable && collapsed.has(group.id) };
  });
  const rows = browsing && collapsed.size
    ? groups.flatMap((group) => group.folded ? [] : group.models)
    : result.rows;
  return { groups, rows };
}

/** Counts are scoped to the selected provider before applying text search. */
export function modelPickerCountLabel(result: Pick<ModelPickerModel, 'matched' | 'visible' | 'query'>): string {
  const label = result.visible === 1 ? 'model' : 'models';
  if (result.query.length > 0) return `${result.matched} of ${result.visible} ${label}`;
  return `${result.visible} ${label}`;
}

/** Index of the initial active row: the current model when it is listed, else the first row. */
export function initialModelPickerIndex(rows: readonly ModelPickerRow[]): number {
  if (rows.length === 0) return -1;
  const current = rows.findIndex((row) => row.current);
  return current >= 0 ? current : 0;
}

/** Clamp/wrap an active row index after ArrowUp/Down (`step` ±1). */
export function moveModelPickerIndex(index: number, count: number, step: 1 | -1): number {
  if (count <= 0) return -1;
  if (index < 0) return step > 0 ? 0 : count - 1;
  return (index + step + count) % count;
}

/** First/last selectable row index for Home/End. */
export function edgeModelPickerIndex(count: number, edge: 'first' | 'last'): number {
  if (count <= 0) return -1;
  return edge === 'first' ? 0 : count - 1;
}
