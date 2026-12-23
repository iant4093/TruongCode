import type { ModelDto } from '../contract';
import { modelDisplayName, shortModelName } from './format';
import { mediaSearchTerms } from './inputMedia';
import { providerLabel } from './view';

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

/** The desktop host resolves a bare model ID in catalog order. Filter
 * providers and search terms only after deciding which row owns each ID. */
export function firstModelChoices(models: readonly ModelDto[]): readonly ModelDto[] {
  const seen = new Set<string>();
  let unique: ModelDto[] | undefined;
  for (let i = 0; i < models.length; i++) {
    const model = models[i];
    if (seen.has(model.id)) {
      unique ??= models.slice(0, i);
    } else {
      seen.add(model.id);
      unique?.push(model);
    }
  }
  return unique ?? models;
}

// Treat 4.6, 4-6 and 4 6 as one version, keeping 3.1 405B and 2.5-7B
// separate. Numeric terms match from a version's start, never its minor digit.
function normalized(text: string) {
  return text.normalize('NFKC').toLowerCase()
    .replace(/(\d)(?:\.(?=\d)|[- ](?=\d(?:(?![a-z0-9])|[a-z]{2})))/g, '$1')
    .replace(/[^\p{L}\p{N}]+/gu, ' ').trim();
}

function splitTerm(word: string) {
  // o3, 4o, r1 and 7b are identifiers in their own right. Splitting them
  // would let unrelated letters in a provider name satisfy half the query.
  if (/^(?:[a-z]\d+|\d+[a-z])$/.test(word)) return [word];
  return word.match(/\d+[a-z]$|\d+|[^\d]+/gu) ?? [];
}

function indexModel(model: ModelDto, release: Readonly<Release> | undefined) {
  const { id, provider, input_media: media } = model;
  const names = [modelDisplayName(id), shortModelName(id), id];
  if (release) names.push(release.name);
  if (release?.family) names.push(release.family);
  const labels = names.map(normalized);
  const fields = [...labels, normalized(provider), normalized(providerLabel(provider)), normalized(mediaSearchTerms(media))]
    .map((text) => text.replaceAll(' ', ''));
  return {
    id, provider, release, pdf: media?.pdf, images: media?.images?.slice(), recordings: media?.recordings,
    names: fields.slice(0, labels.length), fields,
    words: labels.flatMap((name) => name.split(' ')),
    // Never infer a version from a raw ID namespace or the release date.
    versions: labels.flatMap((name, index) => index === 2 ? [] : name.match(/\d+/g) ?? []),
  };
}

// Picker filters create new arrays on each keystroke but keep the individual
// model objects. Hold no catalog or search text. Snapshot the fields that
// affect matching so even a media array edited in place stays accurate.
const indexes = new WeakMap<ModelDto, ReturnType<typeof indexModel>>();

function searchIndex(model: ModelDto) {
  const cached = indexes.get(model);
  const media = model.input_media;
  const images = media?.images;
  const release = modelRelease(model.release);
  if (cached && cached.id === model.id && cached.provider === model.provider && cached.pdf === media?.pdf &&
      cached.release === release && cached.recordings === media?.recordings &&
      cached.images?.length === images?.length &&
      (!images || images.every((mime, i) => mime === cached.images?.[i]))) return cached;
  const next = indexModel(model, release);
  indexes.set(model, next);
  return next;
}

function inOrder(needle: string, text: string) {
  let index = 0;
  for (const char of text) {
    if (char === needle[index]) index++;
    if (index === needle.length) return true;
  }
  return false;
}

/** Keep the catalog's grouping order. The best match drives the keyboard
 * cursor separately, so an exact id wins even below a similar favourite. */
export function matchModels(models: readonly ModelDto[], query: string) {
  const input = query.trim();
  const raw = input.toLowerCase();
  const text = normalized(raw);
  if (!raw) return { matches: models, preferred: undefined };
  const compact = text.replaceAll(' ', '');
  const terms = text.split(' ').flatMap(splitTerm);
  const short = terms.filter((term) => /^(?:[a-z]\d+|\d+[a-z])$/.test(term));
  const versions = terms.filter((term) => /^\d+$/.test(term));
  const allowLoose = /^[a-z]{4,}$/.test(compact) &&
    !['free', 'fast', 'images', 'image', 'jpeg', 'webp', 'native', 'gateway', 'parsed',
      'recordings', 'audio', 'video', 'flac', 'webm', 'weba'].includes(compact);

  const matches: ModelDto[] = [];
  const loose: ModelDto[] = [];
  let highest = 0;
  let preferred: string | undefined;
  for (const model of models) {
    const rawId = model.id.toLowerCase();
    let score = 0;
    if (model.id === input) score = 11;
    else if (rawId === raw) score = 10;
    else if (compact) {
      const { names, fields, words, versions: numbers } = searchIndex(model);
      if (!short.every((id) => words.some((word) =>
        word.startsWith(id) || (/^\d/.test(id) && word.endsWith(id))))) continue;
      if (!versions.every((version) => numbers.some((value) => value.startsWith(version)))) continue;
      if (names[2] === compact) score = 9;
      else if (names.includes(compact)) score = 8;
      else if (names.some((name) => name.startsWith(compact))) score = 7;
      else if (names.some((name) => name.includes(compact))) score = 6;
      else if (fields.some((field) => field.includes(compact))) score = 5;
      else if (terms.every((term) => fields.some((field) => field.includes(term)))) score = 4;
      else if (!matches.length && allowLoose && names.some((name) => inOrder(compact, name))) loose.push(model);
    }
    if (!score) continue;
    matches.push(model);
    if (score > highest) {
      highest = score;
      preferred = model.id;
    }
  }
  return { matches: matches.length ? matches : loose, preferred };
}
