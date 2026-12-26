import { expect, it } from 'vitest';
import { searchProjects } from '../lib/searchProjects';
import { NOW, SESSION_ID } from './fixtures';

const workspace = '/work/project';
const board = { workspacePath: workspace, sessions: [], activeSession: null };
const make = (name: string, index: number) => ({
  path: index ? '/work/demo/' + index : workspace, name, session_count: 15, updated_at: NOW,
});
const projects = ['My Studio', 'Studio North', 'Studio', 'Studio South', '雪 Café'].map(make);
const source = { workspace_path: workspace, projects, sessions: [] };

it('prioritizes exact and prefix matches, returning at most three existing projects', () => {
  expect(searchProjects(' studio ', projects, source, board)).toEqual([2, 1, 3].map(i => ({
    path: projects[i]!.path, name: projects[i]!.name,
  })));
  for (const query of ['雪 Cafe\u0301', ' CAFE ', '雪']) {
    expect(searchProjects(query, projects, source, board)).toEqual([{ path: projects[4]!.path, name: '雪 Café' }]);
  }
  expect(searchProjects('cafè', projects, source, board)).toEqual([]);
});

it('restricts aliases to displayed owners, never fallback paths or pasted references', () => {
  const aliases = new Map([[workspace, 'Workspace  beta'], ['/not/listed', 'Other Beta']]);
  expect(searchProjects('beta', projects, source, board, aliases)).toEqual([{ path: workspace, name: 'Workspace  beta' }]);
  expect(searchProjects('my studio', projects, source, board, aliases)).toEqual([]);
  for (const text of ['demo', '/work', '', '   ', 'project']) {
    expect(searchProjects(text, projects, source, board)).toEqual([]);
  }
  for (const text of [SESSION_ID, '@session:' + SESSION_ID, '@session:', '@Session:', 'where/now']) {
    expect(searchProjects(text, projects, source, board, new Map([[workspace, text]]))).toEqual([]);
  }
});

it('rejects ambiguous, incomplete and stale project data, including alias changes in either direction', () => {
  for (const aliases of [
    new Map([[workspace, 'Studio North']]),
    new Map([[workspace, 'STUDIO NORTH'], [projects[1]!.path, 'Renamed']]),
    new Map([[workspace, 'studio north'], [projects[1]!.path, 'Studio North']]),
  ]) expect(searchProjects('studio north', projects, source, board, aliases)).toEqual([]);
  for (const changed of [
    { ...source, workspace_path: '/other' },
    { ...source, projects: [...projects].reverse() },
    { ...source, projects: projects.slice(1) },
    { ...source, projects: [{ ...projects[0]!, session_count: 7 }, ...projects.slice(1)] },
  ]) expect(searchProjects('studio', projects, changed, board)).toEqual([]);
  for (const changed of [
    [projects[0]!, projects[0]!],
    [{ ...projects[0]!, path: '../invalid' }],
    [{ ...projects[0]!, session_count: 0 }],
    [{ ...projects[0]!, name: 'Studio\u202eSpoof' }],
  ]) expect(searchProjects('studio', changed, { ...source, projects: changed }, board)).toEqual([]);
});
