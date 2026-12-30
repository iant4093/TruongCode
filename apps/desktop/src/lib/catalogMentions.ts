import type { ModelDto, ProjectDto } from '../contract';
import { modelName, modelRelease } from './modelLabel';
import { sanitizeNotificationText } from './notifications';
import { validProjectNamePath } from './projectNames';

// An informational row inserts exactly this text. The identifier is only
// for reviewing the same row across refreshes, never a command or a token.
export interface CatalogMention {
  kind: 'model' | 'project';
  id: string;
  text: string;
}

type ProjectLabel = Pick<ProjectDto, 'path' | 'name'>;

/** The same names as the project switcher, with a live guard for gestures
 * arriving between a project refresh and the next React commit. */
export interface ProjectMentions {
  rows: readonly ProjectLabel[];
  current: () => readonly ProjectLabel[] | undefined;
}

interface CatalogEntry {
  item: CatalogMention;
  fields: string[];
}

const GROUP_LIMIT = 6;
const provider = /^[a-z0-9][a-z0-9_.+-]{0,47}$/i;
const modelId = /^~?[a-z0-9][a-z0-9_.+-]*(?:[/:][a-z0-9][a-z0-9_.+-]*)*$/i;
const label = /^[\p{L}\p{N}][\p{L}\p{M}\p{N} _.+()-]*$/u;

function safe(value: string) {
  return !value.includes('..') && !/\p{Default_Ignorable_Code_Point}/u.test(value) &&
    !/(?:^|[ /:])(?:github_pat_|gh[pousr]_|xox[baprs]-|AKIA|ASIA|sk[-_])/i.test(value) &&
    sanitizeNotificationText(value, '', value.length) === value;
}

function compact(value: string) {
  return value.normalize('NFC').toLowerCase().replace(/[ _./+:-]/g, '');
}

function modelEntry(model: ModelDto): CatalogEntry | undefined {
  const { id, provider: route } = model;
  if (typeof id !== 'string' || id.length > 128 || !modelId.test(id) || !safe(id) ||
      typeof route !== 'string' || !provider.test(route) || !safe(route) ||
      Object.hasOwn(Object.prototype, id) || (model.release != null && !modelRelease(model.release))) return;
  const name = modelName(model);
  if (typeof name !== 'string' || !name || name.length > 128 ||
      (name !== id && (!label.test(name) || !safe(name)))) return;
  const text = 'Model ' + name + ' (' + route + (name === id ? '' : ' · ' + id) + ')';
  return { item: { kind: 'model', id, text }, fields: [compact(id), compact(name), compact(route + '/' + id)] };
}

/** The model picker and host both resolve repeated IDs in catalog order.
 * Build once for a visible picker, with no credential or backend lookups. */
export function modelCatalog(visible: readonly ModelDto[]): CatalogEntry[] {
  const seen = new Set<string>();
  const result: CatalogEntry[] = [];
  for (const model of visible) {
    if (!model || seen.has(model.id)) continue;
    seen.add(model.id);
    const entry = modelEntry(model);
    if (entry) result.push(entry);
  }
  return result;
}

export function currentCatalogModel(item: CatalogMention, visible: readonly ModelDto[]) {
  const row = visible.find(model => model?.id === item.id);
  return item.kind === 'model' && !!row && modelEntry(row)?.item.text === item.text;
}

/** Never use a directory as a label or a search field. Without a path in
 * the prompt, two workspaces with indistinguishable names cannot be safely
 * disambiguated. Count them across the entire list before applying a cap. */
export function projectCatalog(rows: readonly ProjectLabel[]): CatalogEntry[] {
  const byName = new Map<string, CatalogEntry | null>();
  const paths = new Set<string>();
  const repeated = new Set<string>();
  for (const row of rows) {
    if (!row || !validProjectNamePath(row.path)) continue;
    const { path, name } = row;
    if (paths.has(path)) repeated.add(path);
    paths.add(path);
    if (typeof name !== 'string' || name.length > 128 || !label.test(name) || !safe(name)) continue;
    const key = name.normalize('NFKC').toUpperCase();
    byName.set(key, byName.has(key) ? null : {
      item: { kind: 'project', id: path, text: 'Project “' + name + '”' },
      fields: [compact(name)],
    });
  }
  return [...byName.values()].filter((entry): entry is CatalogEntry => !!entry && !repeated.has(entry.item.id));
}

export function currentCatalogProject(item: CatalogMention, visible?: readonly ProjectLabel[]) {
  return item.kind === 'project' && !!visible && projectCatalog(visible).some(row =>
    row.item.id === item.id && row.item.text === item.text);
}

/** Keep catalog order on ties. Prefer exact identifiers, then complete
 * names, prefixes and contiguous matches over looser abbreviations. */
function score(entry: CatalogEntry, raw: string, needle: string) {
  if (entry.item.kind === 'model' && entry.item.id === raw) return 6;
  let best = 0;
  for (const field of entry.fields) {
    if (field === needle) return 5;
    if (field.startsWith(needle)) best = 4;
    else if (best < 3 && field.includes(needle)) best = 3;
    else if (!best && needle.length >= 3) {
      let i = 0;
      for (const char of field) {
        if (char === needle[i]) i++;
        if (i === needle.length) { best = 1; break; }
      }
    }
  }
  return best;
}

export function catalogMatches(entries: readonly CatalogEntry[], query: string): CatalogMention[] {
  if (!query) return entries.slice(0, GROUP_LIMIT).map(row => row.item);
  if (query.length > 160 || !/^[~\p{L}\p{N}][\p{L}\p{N}\p{M} _.+:/-]*$/u.test(query) ||
      query.includes('//') || /^session:/i.test(query) || !safe(query)) return [];
  const needle = compact(query);
  if (!needle) return [];
  const projectQuery = !/[/:~]/.test(query);
  const top: { item: CatalogMention; score: number }[] = [];
  for (const row of entries) {
    if (row.item.kind === 'project' && !projectQuery) continue;
    const rank = score(row, query, needle);
    if (!rank || (top.length === GROUP_LIMIT && rank <= top[GROUP_LIMIT - 1].score)) continue;
    let position = top.length;
    while (position > 0 && top[position - 1].score < rank) position--;
    top.splice(position, 0, { item: row.item, score: rank });
    if (top.length > GROUP_LIMIT) top.pop();
  }
  return top.map(row => row.item);
}
