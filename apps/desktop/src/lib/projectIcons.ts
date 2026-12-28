import { historyKey } from './historyNamespace';
import { projectPreference } from './projectNames';

export const PROJECT_ICONS_KEY = historyKey('truongcode.project-icons.v1');
export const iconNames = {
  mosaic: 'Project pattern',
  code: 'Code',
  terminal: 'Terminal',
  layers: 'Layers',
  package: 'Package',
  globe: 'Globe',
  phone: 'Mobile',
  database: 'Database',
  cloud: 'Cloud',
  book: 'Book',
  palette: 'Palette',
  music: 'Music',
  game: 'Game',
  flask: 'Experiment',
} as const;

export type ProjectIconId = keyof typeof iconNames;
export type ProjectIcons = ReadonlyMap<string, ProjectIconId>;

export const { load: loadProjectIcons, save: saveProjectIcon } = projectPreference<ProjectIconId>(
  PROJECT_ICONS_KEY, (id) => Object.hasOwn(iconNames, id) ? id as ProjectIconId : undefined,
);

// Seed a small symmetric tile from the exact workspace path. Similar folder
// names in unrelated directories should still have visibly distinct marks.
export function projectTile(path: string): string {
  let hash = 2166136261;
  for (let i = 0; i < path.length; i++) {
    hash = Math.imul(hash ^ path.charCodeAt(i), 16777619);
  }
  hash ^= hash >>> 16;
  let d = '';
  for (let y = 0; y < 5; y++) {
    const row = (hash >>> (y * 3)) & 7;
    const bits = row || 2;
    for (let x = 0; x < 5; x++) {
      if (bits & (1 << Math.min(x, 4 - x))) d += 'M' + (1 + 3 * x) + ' ' + (1 + 3 * y) + 'h2.5v2.5h-2.5Z';
    }
  }
  return d;
}
