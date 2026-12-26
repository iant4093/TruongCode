import type { HomeOverview, ProjectDto } from '../contract';
import type { HomeBoard } from './homeQuick';
import { projectNameError, validProjectNamePath, type ProjectNames } from './projectNames';
import { parseSessionReference } from './sessionReference';
import { compileLiteralSearch } from './textSearch';

export interface SearchProject {
  path: string;
  name: string;
}

const key = (name: string) => name.trim().normalize('NFKC').toLowerCase();

/** A shortcut is only another way to select a listed project. Keep its
 * actual path throughout. A path, a colliding alias or an old project
 * snapshot must never be interpreted as a search term or a destination. */
export function searchProjects(
  query: string, projects: readonly ProjectDto[], overview: HomeOverview | undefined,
  board: HomeBoard | undefined, aliases?: ProjectNames,
): SearchProject[] {
  const text = query.trim();
  if (!text || parseSessionReference(text) || /^@session:/i.test(text) || !board || !overview ||
      !validProjectNamePath(board.workspacePath) || board.workspacePath !== overview.workspace_path ||
      projects.length !== overview.projects.length) return [];

  const paths = new Set<string>();
  const owners = new Map<string, string | null>();
  const names: SearchProject[] = [];
  for (const [index, project] of projects.entries()) {
    const source = overview.projects[index];
    const { path, name: original } = project;
    if (source?.path !== path || source.name !== original || source.session_count !== project.session_count ||
        paths.has(path)) return [];
    paths.add(path);
    const name = (aliases?.get(path) ?? original).trim();
    // Do not let an alias take over another project's name, even when
    // that project also has an alias. Never search the replaced name.
    for (const label of [name, original]) {
      const id = key(label);
      if (!owners.has(id)) owners.set(id, path);
      else if (owners.get(id) !== path) owners.set(id, null);
    }
    if (validProjectNamePath(path) && !projectNameError(name) && !/[\\/]/.test(name) &&
        Number.isSafeInteger(project.session_count) && project.session_count > 0) names.push({ path, name });
  }

  const scan = compileLiteralSearch(text);
  const exact: SearchProject[] = [];
  const prefix: SearchProject[] = [];
  const other: SearchProject[] = [];
  for (const project of names) {
    if (owners.get(key(project.name)) !== project.path) continue;
    let matched = false;
    scan(project.name, (start, end) => {
      if (matched) return;
      matched = true;
      const group = start ? other : end === project.name.length ? exact : prefix;
      group.push(project);
    });
  }
  return [...exact, ...prefix, ...other].slice(0, 3);
}
