import type { ModelDto } from '../contract';
import { modelDisplayName, shortModelName } from './format';
import { mediaSearchTerms } from './inputMedia';
import { providerLabel } from './view';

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

function field(raw: string) {
  const text = normalized(raw);
  return { text, compact: text.replaceAll(' ', ''), numbers: text.match(/\d+/g) ?? [] };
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
    !['free', 'fast', 'images', 'image', 'jpeg', 'webp', 'native', 'gateway', 'parsed'].includes(compact);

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
      const name = modelDisplayName(model.id);
      const fields = [
        name, shortModelName(model.id), model.id, model.provider, providerLabel(model.provider),
        mediaSearchTerms(model.input_media),
      ].map(field);
      const names = fields.slice(0, 3);
      if (!short.every((id) => names.some(({ text }) => text.split(' ').some((word) =>
        word.startsWith(id) || (/^\d/.test(id) && word.endsWith(id)))))) continue;
      const numbers = names.slice(0, 2).flatMap((entry) => entry.numbers);
      if (!versions.every((version) => numbers.some((value) => value.startsWith(version)))) continue;
      if (fields[2].compact === compact) score = 9;
      else if (names.some((entry) => entry.compact === compact)) score = 8;
      else if (names.some((entry) => entry.compact.startsWith(compact))) score = 7;
      else if (names.some((entry) => entry.compact.includes(compact))) score = 6;
      else if (fields.some((entry) => entry.compact.includes(compact))) score = 5;
      else if (terms.every((term) => fields.some((entry) => entry.compact.includes(term)))) score = 4;
      else if (allowLoose && names.some((entry) => inOrder(compact, entry.compact))) loose.push(model);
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
