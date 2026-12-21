// @vitest-environment jsdom
import { act, createElement, type ComponentProps } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from '../App';
import { hideContextMenu } from '../components/ContextMenu';
import { SearchView } from '../components/SearchView';
import { loadPreferences, PREFS_STORAGE_KEY } from '../lib/preferences';
import { saveDrafts, loadDrafts } from '../lib/drafts';
import { saveQueueStore, loadQueueStore } from '../lib/followups';
import { SEARCH_DEBOUNCE_MS, SEARCH_RESULT_LIMIT } from '../lib/search';
import { MESSAGE_ID, NOW, session, snapshot, userMessage } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const here = 'C:/work/app';
const other = 'D:/work/app';
const projects = [here, other].map((path) => ({ path, name: 'app', session_count: 2, updated_at: NOW }));
const [a, b, hidden, archived] = ['Here', 'Away', 'Hidden chat', 'Archived chat'].map((title, i) => ({
  ...session({ id: String(i + 1).repeat(8) + '-1111-4111-8111-111111111111', title }),
  workspace_path: i === 0 ? here : other,
  match_count: 1, snippets: [{ source: 'message', text: 'A match', highlights: [] }],
}));
const sessions = [a!, b!, hidden!, archived!];
const find = vi.fn(async (path?: string): Promise<unknown> =>
  sessions.filter((row) => !path || row.workspace_path === path));
const searchCalls = () => invoke.mock.calls.filter(([name]) => name === 'search_sessions').map(([, args]) => args);
const query = () => document.querySelector<HTMLInputElement>('input[type=search]')!;
const scope = () => document.querySelector<HTMLSelectElement>('.search-project-select')!;
const titles = () => [...document.querySelectorAll('.session-result-title')].map((el) => el.textContent);
const key = (el: EventTarget, key: string, init: KeyboardEventInit) => act(async () => {
  el.dispatchEvent(new KeyboardEvent('keydown', { key, ...init, bubbles: true, cancelable: true }));
});
const change = (value: string) => act(async () => {
  const select = scope();
  select.focus();
  select.value = value;
  select.dispatchEvent(new Event('change', { bubbles: true }));
});
const settle = () => act(async () => { await vi.advanceTimersByTimeAsync(SEARCH_DEBOUNCE_MS + 1); });
const click = (selector: string) => act(async () => document.querySelector<HTMLElement>(selector)!.click());

let root: Root;
let host: HTMLDivElement;
const show = (extra?: Partial<ComponentProps<typeof SearchView>>) => act(async () => root.render(
  createElement(SearchView, {
    sessions, projects, hiddenIds: [hidden!.id], archivedIds: [archived!.id],
    initialQuery: '', focusSignal: 1, pendingSessionId: null, loading: false, error: null, searchShortcut: '',
    onRetry: vi.fn(), onUnarchive: vi.fn(), onUnhide: vi.fn(), onOpenSession: vi.fn(), ...extra,
  }),
));

beforeEach(() => {
  vi.useFakeTimers({ toFake: ['Date', 'setTimeout', 'clearTimeout'] });
  vi.setSystemTime(NOW);
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  localStorage.clear();
  find.mockReset().mockImplementation(async (path) => sessions.filter((row) => !path || row.workspace_path === path));
  invoke.mockReset().mockImplementation(async (name: string, args?: { workspace?: string }) => {
    switch (name) {
      case 'bootstrap': return snapshot({ workspace_path: here, session: a!, sessions: [a!],
        messages: [userMessage(MESSAGE_ID, 'Private', NOW, a!.id)] });
      case 'get_home_overview': return { workspace_path: here, projects, sessions };
      case 'search_sessions': return find(args?.workspace);
      case 'closed_chat_owners': return [{ id: b!.id, workspace_path: other, created_at: b!.created_at }];
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'get_session_archives': return {};
      case 'list_projects': case 'list_empty_sessions':
      case 'pending_questions': case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected command ' + name);
    }
  });
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => { hideContextMenu(); root.unmount(); });
  host.remove();
  localStorage.clear();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  expect(invoke.mock.calls.filter(([name]) => [
    'new_session', 'send_prompt', 'cancel_turn', 'delete_session', 'open_workspace', 'open_session_anywhere', 'load_session',
  ].includes(name))).toEqual([]);
});

describe('project-scoped session search', () => {
  it('filters recents and their hidden and archived counts without a new search', async () => {
    await show();
    expect([...scope().options].map((option) => option.textContent)).toEqual(['All projects', here, other]);
    await change(here);
    expect(titles()).toEqual(['Here']);
    expect(document.querySelector('.search-hidden-toggle')?.textContent).toContain('(0)');
    await click('.search-hidden-toggle');
    await click('.search-archived-toggle:not(.search-hidden-toggle)');
    expect(titles()).toEqual(['Here']);
    await change(other);
    expect(titles().sort()).toEqual(['Archived chat', 'Away', 'Hidden chat']);
    expect(document.querySelector('.search-hidden-toggle')?.textContent).toContain('(1)');
    await show({ pendingDeletedIds: [b!.id] });
    expect(titles().sort()).toEqual(['Archived chat', 'Hidden chat']);
    await settle();
    expect(searchCalls()).toEqual([]);
  });

  it('keys a query by its project, rejecting late global replies without moving the caret or changing the query', async () => {
    let finish!: (result: unknown) => void;
    find.mockImplementationOnce(() => new Promise((resolve) => { finish = resolve; }));
    await show({ initialQuery: 'needle' });
    await settle();
    query().setSelectionRange(1, 5, 'backward');
    await change(other);
    await settle();
    expect(titles()).toEqual(['Away']);
    await act(async () => finish([a]));
    expect(titles()).toEqual(['Away']);
    expect(document.activeElement).toBe(scope());
    expect([query().value, query().selectionStart, query().selectionEnd, query().selectionDirection])
      .toEqual(['needle', 1, 5, 'backward']);
    await change(here);
    expect(titles()).toEqual([]);
    await settle();
    expect(titles()).toEqual(['Here']);
    const global = { query: 'needle', limit: SEARCH_RESULT_LIMIT };
    expect(searchCalls()).toEqual([global, { ...global, workspace: other }, { ...global, workspace: here }]);
  });

  it('does not silently broaden a missing project or accept mixed replies or nested workers', async () => {
    const init = { initialWorkspace: other, initialQuery: 'needle' };
    find.mockResolvedValueOnce([a, b]);
    await show(init);
    await settle();
    expect(document.body.textContent).toContain('The project results changed');
    expect(titles()).toEqual([]);
    find.mockResolvedValueOnce([b, { ...hidden, parent_id: b!.id }]);
    await click('.search-error button');
    await settle();
    expect(titles()).toEqual(['Away']);
    await show({ ...init, projects: [projects[0]!] });
    await settle();
    expect(scope().value).toBe(other);
    expect(document.body.textContent).toContain('no longer available');
    expect(titles()).toEqual([]);
    expect(searchCalls()).toHaveLength(2);
    await change('');
    await settle();
    expect(searchCalls().at(-1)).toEqual({ query: 'needle', limit: SEARCH_RESULT_LIMIT });
  });

  it('keeps an older project searchable beyond the Home recents limit', async () => {
    await show({ sessions: [a!], initialWorkspace: other });
    expect(titles()).toEqual([]);
    expect(document.body.textContent).toContain('No recent sessions here');
    await show({ sessions: [a!], initialWorkspace: other, initialQuery: 'needle', focusSignal: 2 });
    await settle();
    expect(titles()).toEqual(['Away']);
  });

  it('starts from the Home project menu with the typed query, retains a background tab, drafts and queue', async () => {
    const drafts = { ['session:' + a!.id]: 'My draft' };
    const queues = { ['session:' + b!.id]: [{ id: 'later', text: 'For later', createdAt: NOW }] };
    saveDrafts(drafts);
    saveQueueStore(queues);
    localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
      openTabs: [{ id: 'original', sessionId: a!.id }], activeTabId: 'original',
    }));
    await act(async () => root.render(createElement(App)));
    await key(window, 'b', { ctrlKey: true });
    await act(async () => {
      const field = query();
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set?.call(field, 'needle');
      field.dispatchEvent(new Event('input', { bubbles: true }));
    });
    const target = document.querySelectorAll<HTMLElement>('.home-project-row')[1]!;
    target.focus();
    await key(target, 'F10', { shiftKey: true });
    await click('[data-menu-item="project-search"]');
    await settle();
    expect(scope().value).toBe(other);
    expect(query().value).toBe('needle');
    expect(document.activeElement).toBe(query());
    expect(searchCalls()).toEqual([{ query: 'needle', limit: SEARCH_RESULT_LIMIT, workspace: other }]);
    expect(titles()).not.toContain('Here');
    const row = [...document.querySelectorAll<HTMLButtonElement>('.session-result-row')]
      .find((button) => button.textContent?.includes('Away'))!;
    await act(async () => {
      row.dispatchEvent(new MouseEvent('auxclick', { button: 1, bubbles: true, cancelable: true }));
    });
    expect(loadPreferences().activeTabId).toBe('original');
    expect(loadPreferences().openTabs.map((tab) => tab.sessionId)).toEqual([a!.id, b!.id]);
    expect(loadDrafts()).toEqual(drafts);
    expect(loadQueueStore()).toEqual(queues);
    expect(scope().value).toBe(other);
    expect(localStorage.getItem(PREFS_STORAGE_KEY)).not.toContain(other);
  });
});
