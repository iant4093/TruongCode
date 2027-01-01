// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import * as api from '../contract';
import { setFieldValue } from '../lib/fieldEdit';
import { loadPreferences, PREFS_STORAGE_KEY } from '../lib/preferences';
import { MESSAGE_ID, MESSAGE_ID_2, NOW, SESSION_ID, SESSION_ID_2, session, snapshot, userMessage } from './fixtures';

const bridge = vi.hoisted(() => ({
  invoke: vi.fn(), open: vi.fn(),
  receive: null as null | ((event: { payload: api.AgentEvent }) => void),
}));
vi.mock('@tauri-apps/api/core', () => bridge);
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, callback: typeof bridge.receive) => {
    if (name === 'agent-event') bridge.receive = callback;
    return () => {};
  },
}));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));

const here = '/work/demo';
const away = '/work/other';
const local = { ...session(), workspace_path: here };
const other = { ...session({ id: SESSION_ID_2, title: 'Another chat' }), workspace_path: away };
const projects = [here, away].map(path => ({ path, name: path.slice(6), updated_at: NOW, session_count: 1 }));
const run = 'eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee';
const busy = (turn: string | null = run) => snapshot({
  busy: true, running_session_id: SESSION_ID, running_session_ids: [SESSION_ID],
  steer_turn_id: turn, messages: [userMessage(MESSAGE_ID, 'Please continue')],
});
const target = () => snapshot({ workspace_path: away, sessions: [other], session: null, messages: [] });
let displayed: api.WorkspaceSnapshot;
let host: HTMLDivElement;
let root: Root;
const oldScroll = Element.prototype.scrollIntoView;
const get = <T extends HTMLElement = HTMLButtonElement>(query: string) => document.querySelector<T>(query)!;
const click = (query: string) => act(async () => get(query).click());
const press = (key: string, code: string, shiftKey = false) => act(async () => {
  window.dispatchEvent(new KeyboardEvent('keydown', { key, code, ctrlKey: true, shiftKey, bubbles: true, cancelable: true }));
});
const composer = () => get<HTMLTextAreaElement>('textarea.composer-input');
const menu = '.sidebar-project-switcher';
const foreign = '#project-menu [data-project-path="/work/other"]';
const homeRow = '.home-project-row[data-project-path="/work/other"]';
const add = '[title="Choose a folder to open as a project"]';
const submit = '.workspace-dialog button[type="submit"]';
const calls = () => bridge.invoke.mock.calls.filter(([name]) => name === 'open_workspace');
const emit = (payload: api.AgentEvent) => act(async () => bridge.receive!({ payload }));
const start = () => emit({ type: 'steer_injected', session_id: SESSION_ID, message_id: MESSAGE_ID, text: 'Started elsewhere' });
const change = (input: HTMLInputElement | HTMLTextAreaElement, value: string) => act(async () => {
  input.focus();
  setFieldValue(input, value, value.length);
});
async function settings() {
  await press(',', 'Comma');
  await act(async () => { await vi.dynamicImportSettled(); });
  await click('#settings-tab-projects');
}

async function mount(source = snapshot({ steer_turn_id: null })) {
  displayed = source;
  await act(async () => root.render(createElement(App)));
}

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  localStorage.clear();
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ interfaceLayout: 'side', sidebarVisible: true }));
  Element.prototype.scrollIntoView = vi.fn();
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  bridge.receive = null;
  bridge.open.mockReset().mockImplementation(async () => { displayed = target(); return displayed; });
  bridge.invoke.mockReset().mockImplementation(async (cmd, args) => {
    switch (cmd) {
      case 'bootstrap': return displayed;
      case 'open_workspace': return bridge.open(args);
      case 'list_projects': return projects;
      case 'get_home_overview': return { workspace_path: displayed.workspace_path, projects, sessions: [local, other] };
      case 'get_session_archives': return {};
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'current_steer_turn': return run;
      case 'list_empty_sessions': case 'pending_questions': case 'pending_secret_requests': return [];
      default: throw Error('Unexpected call ' + cmd);
    }
  });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  localStorage.clear();
  Element.prototype.scrollIntoView = oldScroll;
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  expect(bridge.invoke.mock.calls.filter(([name]) =>
    ['cancel_turn', 'stop_session_turn', 'send_prompt', 'new_session', 'load_session', 'open_session_anywhere'].includes(name))).toEqual([]);
});

it('keeps a pending or refused project switch in All projects with the original tabs and input selection', async () => {
  await mount();
  await change(composer(), 'Review this draft');
  composer().setSelectionRange(4, 9, 'backward');
  const tabs = loadPreferences().openTabs;
  const active = loadPreferences().activeTabId;
  let reject!: () => void;
  bridge.open.mockReturnValueOnce(new Promise((_, fail) => { reject = () => fail(Error('Folder unavailable')); }));
  expect(get(menu).dataset.projectScope).toBe('all');
  await click(menu);
  await click(foreign);
  expect(calls()).toEqual([['open_workspace', { path: away }]]);
  expect(get(menu).dataset.projectScope).toBe('all');
  await act(async () => reject());
  await act(async () => { await new Promise(requestAnimationFrame); });
  expect(get(menu).dataset.projectScope).toBe('all');
  expect(get('.workbench-alerts').textContent).toContain('Folder unavailable');
  expect(loadPreferences()).toMatchObject({ openTabs: tabs, activeTabId: active });
  expect(document.activeElement).toBe(composer());
  expect(composer().value).toBe('Review this draft');
  expect([composer().selectionStart, composer().selectionEnd, composer().selectionDirection]).toEqual([4, 9, 'backward']);
  await click(menu);
  await click(foreign);
  expect(get(menu).dataset.projectScope).toBe('current');
  expect(get(menu).title).toContain(away);
  expect(composer().value).toBe('');
});

it('reports a failed Home open beside the same project list and preserves the search and composer', async () => {
  await mount();
  await change(composer(), 'Keep this draft');
  await press('b', 'KeyB');
  await change(get<HTMLInputElement>('.home-search-input'), 'partial');
  bridge.open.mockRejectedValueOnce(Error('Folder unavailable'));
  await click(homeRow);
  expect(calls()).toEqual([['open_workspace', { path: away }]]);
  expect(get<HTMLInputElement>('.home-search-input').value).toBe('partial');
  expect(document.body.textContent).toContain('Could not open project: Folder unavailable');
  await press('b', 'KeyB');
  expect(composer().value).toBe('Keep this draft');
  expect(get('.workbench-alerts')).toBeNull();
});

it('keeps the current project and All usable while blocking a different project during a displayed turn', async () => {
  await mount(busy());
  await click(menu);
  expect(get(foreign).getAttribute('aria-disabled')).toBe('true');
  await click(foreign);
  await click('#project-menu [data-project-path="/work/demo"]');
  expect(get(menu).dataset.projectScope).toBe('current');
  await click(menu);
  await click('#project-menu [data-project-scope="all"]');
  expect(get(menu).dataset.projectScope).toBe('all');
  await press('b', 'KeyB');
  expect(get(homeRow).getAttribute('aria-disabled')).toBe('true');
  await click(homeRow);
  await click('.home-project-row[data-project-path="/work/demo"]');
  expect(get('.home-viewport')).toBeNull();
  expect(calls()).toEqual([]);
});

it('does not block a fresh project when only a background chat is running', async () => {
  await mount(snapshot({ running_session_id: SESSION_ID_2, running_session_ids: [SESSION_ID_2] }));
  await click(menu);
  await click(foreign);
  expect(calls()).toEqual([['open_workspace', { path: away }]]);
});

it.each(['menu', 'home', 'picker'] as const)('does not grant an opening after streaming starts in a pending %s', async source => {
  await mount();
  let done!: (path: string) => void;
  const picker = vi.spyOn(api, 'pickWorkspaceDirectory').mockImplementation(() => new Promise(resolve => { done = resolve; }));
  if (source === 'picker') {
    await settings();
    await click(add);
    expect(picker).toHaveBeenCalledOnce();
  } else if (source === 'menu') await click(menu);
  else await press('b', 'KeyB');
  await start();
  if (source === 'picker') await act(async () => done(away));
  else await click(source === 'menu' ? foreign : homeRow);
  expect(calls()).toEqual([]);
});

it('retires the native folder choice when leaving Settings and returning before its answer', async () => {
  let done!: (path: string) => void;
  const picker = vi.spyOn(api, 'pickWorkspaceDirectory').mockImplementationOnce(() => new Promise(resolve => { done = resolve; }))
    .mockResolvedValueOnce(away);
  await mount();
  await settings();
  await click(add);
  expect(picker).toHaveBeenCalledOnce();
  await click('#settings-tab-preferences');
  await click('#settings-tab-projects');
  await act(async () => done(away));
  expect(calls()).toEqual([]);
  bridge.open.mockRejectedValueOnce(Error('Local directory unavailable'));
  await click(add);
  expect(calls()).toEqual([['open_workspace', { path: away }]]);
  expect(get('.settings-projects-search').parentElement?.textContent).toContain('Local directory unavailable');
});

async function reviewFolder() {
  await click(menu);
  await click('.project-menu-open');
  await change(get<HTMLInputElement>('#workspace-path-input'), away);
}

it('discloses and confirms only the exact displayed turn in the explicit workspace dialog', async () => {
  await mount(busy());
  await reviewFolder();
  expect(get(submit).textContent).toContain('Stop turn and open');
  expect(get('#workspace-path-hint').textContent).toContain('stop the current turn');
  await click(submit);
  expect(calls()).toEqual([['open_workspace', { path: away, confirmedTurn: run }]]);
});

it.each(['unknown', 'arrived', 'replaced'] as const)('never stops a turn that was %s after opening the dialog', async kind => {
  await mount(kind === 'arrived' ? snapshot({ steer_turn_id: null }) : busy(kind === 'unknown' ? null : run));
  await reviewFolder();
  if (kind === 'arrived') await start();
  if (kind === 'replaced') {
    displayed = busy(MESSAGE_ID_2);
    await emit({ type: 'turn_finished', session_id: SESSION_ID, steps: 1, reason: 'completed' });
  }
  expect(get(submit).disabled).toBe(true);
  expect(get('#workspace-path-hint').textContent).toContain('Wait for the turn to finish');
  await act(async () => { get('.workspace-dialog form').dispatchEvent(new Event('submit', { bubbles: true, cancelable: true })); });
  expect(calls()).toEqual([]);
  expect(get<HTMLInputElement>('#workspace-path-input').value).toBe(away);
});

it.each(['unchanged', 'replaced', 'reopened'] as const)(
  'checks the original dialog and turn again after a pending deletion settles (%s)', async kind => {
    const remove = session({ id: '33333333-3333-4333-8333-333333333333', title: 'Delete this' });
    const prior = bridge.invoke.getMockImplementation()!;
    let finish!: () => void;
    bridge.invoke.mockImplementation(async (name, args) => {
      if (name === 'prepare_session_delete') return 'review';
      if (name === 'delete_session') return new Promise(resolve => {
        finish = () => resolve(snapshot({ sessions: [local] }));
      });
      return prior(name, args);
    });
    await mount(snapshot({ sessions: [local, remove], steer_turn_id: null }));
    await click('.session-row-wrap[data-session-id="' + remove.id + '"] .session-row-actions');
    await click('[data-session-action="delete"]');
    await click('.delete-dialog .button-danger');
    expect(get('[aria-label="Undo delete session"]')).not.toBeNull();
    await start();
    await reviewFolder();
    expect(get(submit).textContent).toContain('Stop turn and open');
    await click(submit);
    expect(finish).toBeTypeOf('function');
    expect(calls()).toEqual([]);
    if (kind === 'replaced') {
      displayed = busy(MESSAGE_ID_2);
      await emit({ type: 'turn_finished', session_id: SESSION_ID, steps: 1, reason: 'completed' });
    }
    if (kind === 'reopened') {
      await click('.workspace-actions button[type=button]');
      await reviewFolder();
    }
    await act(async () => finish());
    expect(calls()).toEqual(kind === 'unchanged' ? [['open_workspace', { path: away, confirmedTurn: run }]] : []);
  });

it('keeps a rejected path editable with its error and focus in the active dialog', async () => {
  let reject!: () => void;
  bridge.open.mockReturnValueOnce(new Promise((_, fail) => { reject = () => fail(Error('Folder unavailable')); }));
  await mount();
  await reviewFolder();
  await click(submit);
  const field = get<HTMLInputElement>('#workspace-path-input');
  expect(field.disabled).toBe(true);
  field.blur();
  await act(async () => reject());
  expect(field.value).toBe(away);
  expect(field.disabled).toBe(false);
  expect(document.activeElement).toBe(field);
  expect(get('.workspace-inline-error').textContent).toContain('Folder unavailable');
  await click(submit);
  expect(calls()).toEqual(Array(2).fill(['open_workspace', { path: away }]));
  expect(get('.workspace-dialog')).toBeNull();
});
