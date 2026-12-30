import type { ModelDto } from '../contract';
import { FREE_MODEL_LABELS, modelDisplayName } from './format';

type Release = NonNullable<ModelDto['release']>;
const releases = new WeakMap<Release, Readonly<Release>>();
const utf8 = new TextEncoder();

function validLabel(label: string) {
  return typeof label === 'string' && !!label && label.length <= 128 && label.trim() === label &&
    /^[\p{Alphabetic}\p{Number} _.+()-]+$/u.test(label) && utf8.encode(label).length <= 128;
}

/** Retain the exact published date, including across time zones. Ignore
 * malformed metadata as a unit so it never replaces a usable route label. */
export function modelRelease(value: ModelDto['release']) {
  if (!value || typeof value !== 'object') return;
  const { name, released, family } = value;
  const known = releases.get(value);
  if (known && known.name === name && known.released === released && known.family === family) return known;
  if (!validLabel(name) || (family !== undefined && (!validLabel(family) || family.includes(' '))) ||
      typeof released !== 'string' || !/^(?!0000)\d{4}-\d{2}-\d{2}$/.test(released)) return;
  const day = new Date(released + 'T00:00:00Z');
  if (!Number.isFinite(day.getTime()) || day.toISOString().slice(0, 10) !== released) return;
  const release = { name, released, ...(family && { family }) };
  releases.set(value, release);
  return release;
}

/** Older hosts omit pricing_unknown. OpenCode's zero rates still require a plan. */
export function isFreeModel(
  model: Pick<ModelDto, 'input_cost_per_mtok' | 'output_cost_per_mtok'> & {
    provider?: string;
    pricing_unknown?: boolean;
  },
): boolean {
  return !('retired_replacement' in model && model.retired_replacement != null) &&
    (model.pricing_unknown === undefined || model.pricing_unknown === false) && model.provider !== 'opencode' &&
    model.input_cost_per_mtok === 0 && model.output_cost_per_mtok === 0;
}

// A proxy can reuse a bundled ID or prefix it with its own provider.
// Only remove price suffixes supplied by our own friendly-name table.
function neutralTitle(model: ModelDto): string | undefined {
  const id = model.id.trim();
  const prefix = model.provider + '/';
  const label = FREE_MODEL_LABELS[id] ?? (id.startsWith(prefix) && FREE_MODEL_LABELS[id.slice(prefix.length)]);
  if (typeof label !== 'string') return;
  const neutral = label.replace(/ (?:Free|\(free\))$/, '');
  if (neutral !== label) return neutral;
}

// Keep ordinary friendly names when a model is missing. A raw ID containing
// ":free" can be shown literally without inventing a price for a saved route.
function fallbackName(id: string): string {
  const label = modelDisplayName(id);
  return /(?:^| )(?:Free|\(free\))$/.test(label) ? id : label;
}

/** An ID alone means the original route is unavailable. For a current row,
 * confirmations include the exact route alongside an authored title. */
export function modelName(model: ModelDto | string, style: 'brief' | 'route' = 'brief'): string {
  if (typeof model === 'string') return fallbackName(model);
  const release = modelRelease(model.release);
  if (!release && isFreeModel(model)) return modelDisplayName(model.id);
  const name = release?.name ?? neutralTitle(model);
  if (!name) return fallbackName(model.id);
  return style === 'route' && name !== model.id ? name + ' · ' + model.id : name;
}

/** Resolve repeated assignments without rescanning a large catalog. Like the
 * host, keep the first serving provider for a repeated ID. */
export function modelRoutes(models: readonly ModelDto[]): ReadonlyMap<string, ModelDto> {
  const routes = new Map<string, ModelDto>();
  for (const model of models) {
    if (!routes.has(model.id)) routes.set(model.id, model);
  }
  return routes;
}
