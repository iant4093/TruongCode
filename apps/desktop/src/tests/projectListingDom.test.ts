// @vitest-environment jsdom
import { act, createElement, StrictMode } from 'react';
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
  vi.useRealTimers();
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

const calls = (command: string) => invoke.mock.calls.filter(([name]) => name === command);
const advance = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
function delayed<T>() {
  let finish!: (value: T) => void;
  const promise = new Promise<T>(resolve => { finish = resolve; });
  return { promise, finish };
}

async function start(home: () => unknown, list: () => unknown = () => saved.projects,
  bootstrap: () => unknown = () => snapshot()) {
  invoke.mockImplementation(async (command: string) => {
    switch (command) {
      case 'bootstrap': return bootstrap();
      case 'get_home_overview': return home();
      case 'list_projects': return list();
      case 'get_session_archives': return {};
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_empty_sessions': case 'prune_empty_sessions':
      case 'pending_questions': case 'pending_secret_requests': return [];
      case 'get_setup_info': return {
        workspace_path: workspace, configured_model: null, preferred_provider: null,
        providers: [{
          id: 'opencode', label: 'OpenCode', env_var: '', key_source: 'missing', description: '',
          key_url: null, key_required: false, key_placeholder: '', recommended_model: 'default', custom: false,
          models: [{ id: 'default', label: 'Default', context_window: 100000, reasoning: false }],
        }],
      };
      case 'complete_setup': return snapshot();
      default: throw new Error('Unexpected command ' + command);
    }
  });
  await act(async () => root.render(createElement(StrictMode, null, createElement(App))));
}

it('shares the complete Home listing on a cold StrictMode start and still refreshes on an explicit open', async () => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
  await start(() => saved);
  await advance(1500);
  expect(group()?.textContent).toContain('Saved chat');
  for (const name of ['bootstrap', 'get_home_overview', 'get_session_archives', 'list_empty_sessions',
    'pending_questions', 'pending_secret_requests']) expect(calls(name)).toHaveLength(1);
  expect(calls('list_projects')).toHaveLength(0);
  await act(async () => selected().click());
  expect(calls('list_projects')).toHaveLength(1);
  expect(foreign()).not.toBeNull();
});

it.each(['normal', 'rejected'])('uses Home first after completing setup (%s)', async scenario => {
  await start(() => {
    if (scenario === 'rejected') throw Error('Offline');
    return saved;
  }, undefined, () => { throw Error('Setup required'); });
  await act(async () => { await vi.dynamicImportSettled(); });
  expect(calls('get_home_overview')).toHaveLength(0);
  expect(calls('list_projects')).toHaveLength(0);
  const click = (selector: string) => act(async () => container.querySelector<HTMLButtonElement>(selector)!.click());
  await click('[data-provider=opencode]');
  await click('button[type=submit]');
  await click('.onboarding-workspace-view button[type=submit]');
  expect(calls('complete_setup')).toHaveLength(1);
  expect(calls('get_home_overview')).toHaveLength(1);
  expect(calls('list_projects')).toHaveLength(scenario === 'normal' ? 0 : 1);
  expect(selected().dataset.projectScope).toBe('all');
});

it.each([
  ['missing project', { ...saved, projects: [other] }],
  ['empty listing', { ...saved, projects: [] }],
  ['rejected', undefined],
  ['wrong project', { ...saved, workspace_path: other.path }],
  ['missing result', null],
  ['bad projects', { ...saved, projects: {} }],
  ['bad path', { ...saved, projects: [local, { ...other, path: 3 }] }],
  ['duplicate', { ...saved, projects: [local, local] }],
  ['incomplete statistics', { ...saved, projects: [{ path: workspace, name: 'demo' }] }],
  ['bad session', { ...saved, sessions: [null] }],
  ['bad running sessions', { ...saved, running_session_ids: 'unknown' }],
] as const)('takes a single fallback on %s', async (_kind, value) => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
  await start(() => {
    if (value === undefined) throw Error('Offline');
    return value;
  });
  await advance(1500);
  expect(calls('get_home_overview')).toHaveLength(1);
  expect(calls('list_projects')).toHaveLength(1);
  expect(selected().dataset.projectScope).toBe('all');
});

it('keeps a usable composer and never loops if both listings fail', async () => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
  await start(() => null, () => [null]);
  await advance(1500);
  expect(calls('list_projects')).toHaveLength(1);
  expect(container.querySelector('.composer-input:enabled')).not.toBeNull();
  expect(calls('new_session')).toHaveLength(0);
});

it.each(['incomplete', 'older complete'])('falls back once on a stall, then keeps newer projects over %s Home', async kind => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
  const home = delayed<HomeOverview>();
  await start(() => home.promise, () => [local]);
  await advance(299);
  expect(calls('list_projects')).toHaveLength(0);
  expect(container.querySelector('.composer-input:enabled')).not.toBeNull();
  await advance(1);
  expect(calls('list_projects')).toHaveLength(1);
  await act(async () => home.finish(kind === 'incomplete' ? { ...saved, projects: [] } : saved));
  await advance(1500);
  expect(calls('list_projects')).toHaveLength(1);
  expect(group()).toBeNull();
  expect(selected().dataset.projectScope).toBe('current');
});

it('retires the fallback when the user opens the menu before Home returns', async () => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
  const home = delayed<HomeOverview>();
  await start(() => home.promise);
  await act(async () => selected().click());
  expect(foreign()).not.toBeNull();
  await advance(1100);
  await act(async () => home.finish({ ...saved, projects: [] }));
  expect(calls('list_projects')).toHaveLength(1);
  expect(foreign()).not.toBeNull();
});

it('does not let a slow fallback replace a newer menu result', async () => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
  const rows = delayed<ProjectDto[]>();
  await start(() => null, () => calls('list_projects').length === 1 ? rows.promise : [local]);
  await act(async () => selected().click());
  expect(calls('list_projects')).toHaveLength(2);
  await act(async () => rows.finish(saved.projects));
  expect(foreign()).toBeNull();
  expect(selected().dataset.projectScope).toBe('current');
});

it.each(['bootstrap', 'directory'])('retires the pending %s and fallback when unmounted', async kind => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
  const boot = delayed<ReturnType<typeof snapshot>>();
  const home = delayed<null>();
  await start(() => home.promise, undefined, () => kind === 'bootstrap' ? boot.promise : snapshot());
  await act(async () => root.render(null));
  await advance(1500);
  await act(async () => { boot.finish(snapshot()); home.finish(null); });
  expect(calls('get_home_overview')).toHaveLength(kind === 'bootstrap' ? 0 : 1);
  expect(calls('list_projects')).toHaveLength(0);
});

it('drops an old failure and timer after an independent switch on focus', async () => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'Date'] });
  const home = delayed<null>();
  const next = snapshot({ workspace_path: other.path, session: null, sessions: [] });
  await start(() => calls('get_home_overview').length === 1 ? home.promise :
    { workspace_path: other.path, projects: [other], sessions: [] }, () => [other],
    () => calls('bootstrap').length === 1 ? snapshot() : next);
  vi.setSystemTime(Date.now() + 3000);
  await act(async () => { window.dispatchEvent(new Event('focus')); });
  expect(calls('bootstrap')).toHaveLength(2);
  expect(calls('get_home_overview')).toHaveLength(2);
  expect(calls('list_projects')).toHaveLength(1);
  await advance(1500);
  await act(async () => home.finish(null));
  expect(calls('list_projects')).toHaveLength(1);
  expect(selected().dataset.projectScope).toBe('current');
});

it('ignores a late fallback while a newer Home read is pending', async () => {
  const rows = delayed<ProjectDto[]>();
  const refresh = delayed<HomeOverview>();
  await start(() => calls('get_home_overview').length === 1 ? null : refresh.promise, () => rows.promise);
  expect(calls('list_projects')).toHaveLength(1);
  await act(async () => { window.dispatchEvent(new KeyboardEvent('keydown', {
    key: 'b', ctrlKey: true, bubbles: true, cancelable: true,
  })); });
  expect(calls('get_home_overview')).toHaveLength(2);
  await act(async () => rows.finish(saved.projects));
  expect(selected().dataset.projectScope).toBe('current');
  await act(async () => refresh.finish(saved));
  expect(selected().dataset.projectScope).toBe('all');
  expect(calls('list_projects')).toHaveLength(1);
});
