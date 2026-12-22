import { validAccessWorkspace } from './workspaceAccess';

// Only the presentation layer reads these local labels. Never add a project
// from this map, or use a name as a workspace key or native command argument.
export type ProjectNames = ReadonlyMap<string, string>;
export const PROJECT_NAMES_KEY = 'truongcode.project-names.v1';
export const NAME_LIMIT = 64;
const MAX_PROJECTS = 256;
const MAX_SIZE = 1_200_000;
const unsafe = /[\p{Cc}\p{Cs}\p{Bidi_Control}\u2028\u2029\u200b\u2060\ufeff]/u;

export function validProjectNamePath(path: unknown): path is string {
  return typeof path === 'string' && path.length <= 4096 && !unsafe.test(path) && validAccessWorkspace(path);
}

export function projectNameError(name: string) {
  if (unsafe.test(name)) return 'Use a single line without control characters.';
  const clean = name.trim();
  if (!/[^\s\p{Default_Ignorable_Code_Point}]/u.test(clean)) return 'Enter a display name.';
  if (clean.length > NAME_LIMIT * 2 || [...clean].length > NAME_LIMIT) {
    return 'Use at most ' + NAME_LIMIT + ' characters.';
  }
}

/** Feed labels to display and filter functions without modifying host data. */
export function namedProjects<T extends { path: string; name: string }>(
  projects: readonly T[], names?: ProjectNames,
): readonly T[] {
  if (!names?.size) return projects;
  return projects.map((row) => {
    const name = names.get(row.path);
    return name ? { ...row, name } : row;
  });
}

type Store = Pick<Storage, 'getItem' | 'setItem'>;

function local() {
  try {
    return window.localStorage;
  } catch {
    return null;
  }
}

function parse(text: string | null): Map<string, string> | null {
  const result = new Map<string, string>();
  if (text === null) return result;
  if (text.length > MAX_SIZE) return null;
  const rows: unknown = JSON.parse(text);
  if (!Array.isArray(rows) || rows.length > MAX_PROJECTS) return null;
  for (const row of rows) {
    if (!Array.isArray(row) || row.length !== 2) return null;
    const [path, name] = row;
    if (!validProjectNamePath(path) || result.has(path) || typeof name !== 'string' ||
        projectNameError(name) || name !== name.trim()) return null;
    result.set(path, name);
  }
  return result;
}

export function loadProjectNames(storage: Store | null = local()): ProjectNames {
  try {
    if (storage) return parse(storage.getItem(PROJECT_NAMES_KEY)) ?? new Map();
  } catch {
    // Storage can be disabled. Continue showing the real folder names.
  }
  return new Map();
}

export function saveProjectName(
  path: string, expected: string | undefined, name: string | undefined, storage: Store | null = local(),
): ProjectNames | 'changed' | 'failed' | 'full' {
  if (!storage || !validProjectNamePath(path) || (name !== undefined && projectNameError(name))) return 'failed';
  try {
    const raw = storage.getItem(PROJECT_NAMES_KEY);
    const all = parse(raw);
    if (!all) return 'failed';
    if (all.get(path) !== expected) return 'changed';
    if (name === undefined) all.delete(path);
    else all.set(path, name.trim());
    const value = JSON.stringify([...all]);
    if (all.size > MAX_PROJECTS || value.length > MAX_SIZE) return 'full';
    if (storage.getItem(PROJECT_NAMES_KEY) !== raw) return 'changed';
    storage.setItem(PROJECT_NAMES_KEY, value);
    return all;
  } catch {
    return 'failed';
  }
}
