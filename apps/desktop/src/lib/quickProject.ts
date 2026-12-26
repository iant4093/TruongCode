import type { PaletteResults } from './palette';
import { projectNameError, validProjectNamePath } from './projectNames';
import type { ReferenceInventory } from './sessionReference';
import type { SidebarProject } from './sidebarProjects';

export interface ProjectInput {
  query: string;
  start: number;
  end: number;
  direction: 'forward' | 'backward' | 'none';
}

export function projectInput(field: HTMLInputElement): ProjectInput {
  return { query: field.value, start: field.selectionStart ?? 0, end: field.selectionEnd ?? 0,
    direction: field.selectionDirection ?? 'none' };
}

/** Only the word under a collapsed caret is a picker. Keep original UTF-16
 * offsets for input.setSelectionRange, including text on both sides. */
export function projectToken(query: string, caret: number | null) {
  if (caret === null || caret < 0 || caret > query.length || !Number.isInteger(caret)) return null;
  let start = caret;
  let end = caret;
  while (start && !/\s/u.test(query.charAt(start - 1))) start--;
  while (end < query.length && !/\s/u.test(query.charAt(end))) end++;
  if (query.slice(start, start + 8).toLowerCase() !== 'project:') return null;
  const before = query.slice(0, start).trimEnd();
  const after = query.slice(end).trimStart();
  const saved: ProjectInput = {
    query: before && after ? before + ' ' + after : before || after,
    start: before.length, end: before.length, direction: 'none',
  };
  return { needle: query.slice(start + 8, end), saved };
}

const folded = (text: string) => text.normalize('NFKC').toLowerCase();

/** Display names can change and different paths can have the same label.
 * Require a single exact path in both inventories. A label cannot take
 * another project's name, even if the other project also has an alias. */
export function projectChoices(
  inventory: ReferenceInventory | undefined,
  projects: readonly SidebarProject[] | undefined,
) {
  const source = inventory?.source;
  if (!inventory || !projects || !source || !Array.isArray(source.projects) || inventory.error || inventory.loading ||
      source.workspace_path !== inventory.board.workspacePath || !validProjectNamePath(source.workspace_path)) return [];
  const paths = new Set<string>();
  const labels = new Map<string, string | null>();
  function reserve(name: string, path: string) {
    const label = folded(name.trim());
    labels.set(label, labels.has(label) && labels.get(label) !== path ? null : path);
  }
  for (const project of source.projects) {
    if (paths.has(project.path) || typeof project.name !== 'string' ||
        !Number.isSafeInteger(project.session_count) || project.session_count < 0) return [];
    paths.add(project.path);
    reserve(project.name, project.path);
  }
  const rows = new Set<string>();
  const choices: SidebarProject[] = [];
  for (const project of projects) {
    const { name, path } = project;
    if (!paths.has(path) || !validProjectNamePath(path) || typeof name !== 'string' || projectNameError(name)) continue;
    if (rows.has(path)) return [];
    rows.add(path);
    reserve(name, path);
    choices.push(project);
  }
  return choices.map((project) => ({ project, unique: labels.get(folded(project.name.trim())) === project.path }));
}

export function projectOptions(choices: ReturnType<typeof projectChoices>, text: string): PaletteResults {
  const needle = folded(text.trim());
  const path = needle.replaceAll('\\', '/');
  const entries: PaletteResults['entries'] = [];
  if ('all projects'.includes(needle)) entries.push({ kind: 'filter', project: null });
  // An alias that shadows a folder basename must not silently select the
  // folder with that basename via the path fallback. Ask for more path.
  const ambiguous = !!needle && !path.includes('/') &&
    choices.some(({ project, unique }) => !unique && folded(project.name.trim()) === needle);
  for (const { project, unique } of choices) {
    if (!ambiguous && (!needle || (unique && folded(project.name).includes(needle)) || folded(project.path).includes(path))) {
      entries.push({ kind: 'filter', project });
    }
  }
  return { order: ['filter'], entries, sessions: [], projects: [], commands: [], files: [] };
}
