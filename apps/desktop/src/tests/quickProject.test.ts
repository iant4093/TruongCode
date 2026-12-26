import { expect, it } from 'vitest';
import { projectChoices, projectOptions, projectToken } from '../lib/quickProject';

const here = 'C:/src/app';
const other = 'D:/dev/alt';
const projects = [here, other].map((path, i) => ({
  path, name: i ? 'Café 水' : 'App', isCurrent: !i, sessionCount: 3, updatedAt: 20,
}));
const source = { workspace_path: here, sessions: [], projects: projects.map((p, i) => ({
  path: p.path, name: i ? 'Alt' : 'App', session_count: 3, updated_at: 20,
})) };
const owner = {
  board: { workspacePath: here, sessions: [], activeSession: null },
  hidden: [], archived: [], pending: [], loading: false, error: false, source,
};

it('removes only the active project word and restores a UTF-16 caret before the following text', () => {
  const query = '🌿 bug   PROJECT:水  report text';
  for (const pos of [query.indexOf('PROJECT'), query.indexOf('水'), query.indexOf('水') + 1]) {
    expect(projectToken(query, pos)).toEqual({ needle: '水',
      saved: { query: '🌿 bug report text', start: 6, end: 6, direction: 'none' } });
  }
  expect(projectToken('project:river bug', 2)?.saved.start).toBe(0);
  expect(projectToken('project:river bug', 2)?.saved.query).toBe('bug');
  expect(projectToken('project:river bug', 16)).toBeNull();
  expect(projectToken('project:river bug', null)).toBeNull();
  expect(projectToken('file-project:river', 15)).toBeNull();
  expect(projectToken('project:river', 22)).toBeNull();
  expect(projectToken('project:', 8)?.needle).toBe('');
});

it('extends only a complete pasted project path at the end of the input', () => {
  const text = 'project:D:/My App';
  const known = (path: string) => path === 'D:/My App';
  expect(projectToken(text, text.length, known)?.needle).toBe('D:/My App');
  expect(projectToken(text, 10, known)?.needle).toBe('D:/My');
  expect(projectToken(text, text.length, () => false)).toBeNull();
  expect(projectToken(text + ' bug', text.length + 4, known)).toBeNull();
  expect(projectToken('project:D:/My ', 14, () => true)).toBeNull();
  expect(projectToken('project:river bug', 17, known)).toBeNull();
});

it('matches Unicode display names and Windows path spelling without using either as a location', () => {
  const choices = projectChoices(owner, projects);
  const options = (text: string) => projectOptions(choices, text).entries;
  for (const text of ['CAFE\u0301 水', '水', 'd:\\DEV\\alt', 'D:/dev']) {
    expect(options(text)).toEqual([{ kind: 'filter', project: projects[1] }]);
  }
  expect(options('all projects')).toEqual([{ kind: 'filter', project: null }]);
  expect(options('')).toHaveLength(3);
});

it('fails closed for stale owners, duplicate paths, unsafe display names and colliding visible or replaced aliases', () => {
  for (const inventory of [
    { ...owner, loading: true }, { ...owner, error: true },
    { ...owner, source: { ...source, workspace_path: other } },
    { ...owner, source: { ...source, projects: [...source.projects, source.projects[0]!] } },
  ]) expect(projectChoices(inventory, projects)).toEqual([]);
  expect(projectChoices(owner, [...projects, projects[1]!])).toHaveLength(0);
  for (const name of ['\u2066hidden', '']) {
    expect(projectChoices(owner, [projects[0]!, { ...projects[1]!, name }])).toHaveLength(1);
  }
  for (const name of ['Alias', 'Ａｌｉａｓ']) {
    const choices = projectChoices(owner, projects.map((p, i) => ({ ...p, name: i ? name : 'Alias' })));
    expect(projectOptions(choices, 'alias').entries).toEqual([]);
    expect(projectOptions(choices, 'D:/dev').entries).toHaveLength(1);
  }
  const choices = projectChoices(owner, [{ ...projects[0]!, name: 'Alt' }, projects[1]!]);
  expect(projectOptions(choices, 'alt').entries).toEqual([]);
  expect(projectOptions(choices, 'D:/dev/alt').entries).toEqual([{ kind: 'filter', project: projects[1] }]);
});
