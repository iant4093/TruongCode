import type { ModelDto } from '../contract';
import { modelDisplayName } from './format';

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

/** Use a concise title beside a separately displayed ID. Native selects,
 * confirmations and switches need the exact route in the label itself. */
export function modelName(model: ModelDto, style: 'brief' | 'route' = 'brief'): string {
  const name = modelRelease(model.release)?.name;
  if (!name) return modelDisplayName(model.id);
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
