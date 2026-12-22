// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { HomeOverview, ProjectDto } from '../contract';
import { latestProjectListing, listedOverview } from '../lib/projectListing';
import { PREFS_STORAGE_KEY } from '../lib/preferences';
import { NOW, SESSION_ID_2, session, snapshot } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const workspace = '/work/demo';
const local = { path: workspace, name: 'demo', updated_at: NOW, session_count: 1 };
const other = { ...local, name: 'Saved', path: '/archive/demo' };
const saved: HomeOverview = {
  workspace_path: workspace, projects: [local, other],
  sessions: [{ ...session({ id: SESSION_ID_2, title: 'Saved chat' }), workspace_path: other.path }],
};
const selected = () => document.querySelector<HTMLButtonElement>('.sidebar-project-switcher')!;
const foreign = () => document.querySelector<HTMLButtonElement>('#project-menu [data-project-path="/archive/demo"]');
const group = () => document.querySelector('[data-testid="sidebar-project-group"][data-project-path="/archive/demo"]');
const key = (value: string) => act(async () => {
  document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key: value, bubbles: true, cancelable: true }));
});

let container: HTMLDivElement;
let root: Root;
beforeEach(() => {
  invoke.mockReset();
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  localStorage.clear();
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ interfaceLayout: 'side', sidebarVisible: true }));
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
});
afterEach(() => {
  act(() => root.unmount());
  container.remove();
  localStorage.clear();
  vi.unstubAllGlobals();
});

async function mount(list: () => Promise<ProjectDto[]>, home: () => Promise<HomeOverview>) {
  invoke.mockImplementation(async (command: string) => {
    switch (command) {
      case 'bootstrap': return snapshot();
      case 'list_projects': return list();
      case 'get_home_overview': return home();
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'get_session_archives': return {};
      case 'list_empty_sessions': case 'pending_questions': case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected command ' + command);
    }
  });
  await act(async () => root.render(createElement(App)));
  await act(async () => selected().click());
}

it.each(['empty', 'failed', 'partial'])('populates the switcher and rail when the list is %s', async (kind) => {
  await mount(async () => {
    if (kind === 'failed') throw new Error('Temporarily unavailable');
    return kind === 'empty' ? [] : [{ ...other, path: '/obsolete' }];
  }, async () => saved);
  expect(group()?.textContent).toContain('Saved chat');
  expect(foreign()?.textContent).toContain(other.path);
  expect(document.querySelector('[data-project-path="/obsolete"]')).toBeNull();
  expect(selected().dataset.projectScope).toBe('all');
  await key('ArrowDown');
  await key('ArrowDown');
  expect(document.activeElement).toBe(foreign());
  await key('Escape');
  expect(document.activeElement).toBe(selected());
});

it('does not resurrect a withdrawn project from a delayed Home answer', async () => {
  let resolve!: (value: HomeOverview) => void;
  const delayed = new Promise<HomeOverview>((done) => { resolve = done; });
  await mount(async () => [local], () => delayed);
  await act(async () => resolve(saved));
  expect(group()).toBeNull();
  expect(foreign()).toBeNull();
  expect(selected().dataset.projectScope).toBe('current');
  expect(document.querySelectorAll('#project-menu .project-menu-project')).toHaveLength(1);
});

it('keeps keyboard focus in the menu when its project disappears without opening another chat', async () => {
  let resolve!: (value: ProjectDto[]) => void;
  const delayed = new Promise<ProjectDto[]>((done) => { resolve = done; });
  await mount(() => delayed, async () => saved);
  expect(foreign()).not.toBeNull();
  act(() => foreign()!.focus());
  await act(async () => resolve([local]));
  expect(foreign()).toBeNull();
  expect(group()).toBeNull();
  expect(document.activeElement).toBe(document.querySelector('#project-menu'));
  await key('Enter');
  await key('ArrowDown');
  expect(document.activeElement).toBe(document.querySelector('#project-menu [data-project-scope="all"]'));
  expect(invoke.mock.calls.filter(([name]) =>
    ['load_session', 'open_session_anywhere', 'open_workspace', 'new_session', 'move_session'].includes(name))).toEqual([]);
});

it('uses request order within one workspace and preserves the original overview when no rows changed', () => {
  const seen = { workspace, request: 3, projects: saved.projects };
  const old = { workspace, request: 1, projects: [local] };
  const empty = { workspace, request: 4, projects: [] };
  expect(latestProjectListing(seen, old)).toBe(seen);
  expect(latestProjectListing(seen, empty)).toBe(seen);
  expect(latestProjectListing(empty, seen)).toBe(seen);
  const elsewhere = { ...empty, workspace: other.path };
  expect(latestProjectListing(seen, elsewhere)).toBe(elsewhere);
  expect(listedOverview(saved, { ...old, workspace: other.path })).toBe(saved);
  expect(listedOverview(saved, { ...seen, projects: [{ ...local }, { ...other }] })).toBe(saved);
  expect(listedOverview(saved, old)).toEqual({ ...saved, projects: [local], sessions: [] });
  expect(saved.sessions).toHaveLength(1);
});
