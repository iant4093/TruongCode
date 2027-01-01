// @vitest-environment jsdom
import { act, createElement, type ComponentProps } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from '../App';
import { searchSessionTranscripts } from '../contract';
import { hideContextMenu } from '../components/ContextMenu';
import { SearchView } from '../components/SearchView';
import { loadPreferences, PREFS_STORAGE_KEY } from '../lib/preferences';
import { saveDrafts, loadDrafts } from '../lib/drafts';
import { loadProjectIcons, PROJECT_ICONS_KEY, saveProjectIcon } from '../lib/projectIcons';
import { loadProjectNames, PROJECT_NAMES_KEY, saveProjectName } from '../lib/projectNames';
import { SESSION_STATE_STORAGE_KEY } from '../lib/sessionState';
import { saveQueueStore, loadQueueStore } from '../lib/followups';
import { SEARCH_DEBOUNCE_MS, SEARCH_RESULT_LIMIT } from '../lib/search';
import { MESSAGE_ID, NOW, session, snapshot, userMessage } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
const events = vi.hoisted(() => ({ agent: undefined as ((event: { payload: unknown }) => void) | undefined }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, receive: typeof events.agent) => {
    if (name === 'agent-event') events.agent = receive;
    return () => { if (name === 'agent-event' && events.agent === receive) events.agent = undefined; };
  },
}));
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
const searches = () => invoke.mock.calls.filter(([name]) => name === 'search_sessions').map(([, args]) => args);
const cancellations = () => invoke.mock.calls.filter(([name]) => name === 'cancel_session_search').map(([, args]) => args);
const searchCalls = () => {
  const latest = new Map<string, number>();
  return searches().map(({ request, visibility, ...query }) => {
    expect(visibility).toEqual({
      archived: expect.any(Array), hidden: expect.any(Array), pinned: expect.any(Array), omitted: expect.any(Array),
      showArchived: expect.any(Boolean), showHidden: expect.any(Boolean),
    });
    expect(request).toEqual({
      consumer: expect.stringMatching(/^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/),
      sequence: expect.any(Number),
    });
    expect(Number.isSafeInteger(request.sequence)).toBe(true);
    expect(request.sequence).toBeGreaterThan(latest.get(request.consumer) ?? 0);
    latest.set(request.consumer, request.sequence);
    return query;
  });
};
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
      case 'cancel_session_search': return null;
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
  const historyOverview = { workspace_path: here, projects, sessions };
  const historyBoard = { workspacePath: here, sessions: [a!], activeSession: a! };
  const references = { historyOverview, historyBoard, initialQuery: '@session:' + b!.id };

  const named = projects.map((p, i) => ({ ...p, name: i ? '雪 Café' : 'Here', session_count: i ? 3 : 1 }));
  const suggestions = {
    historyOverview: { ...historyOverview, projects: named, sessions: [a!] },
    sessions: [a!], historyBoard, projects: named, initialQuery: '雪 CAFE',
  };
  const suggestion = () => document.querySelector<HTMLButtonElement>('.search-project-match');
  const scopedReads = () => invoke.mock.calls.filter(([name]) => name === 'get_home_overview');

  it('clears a session query only on a fresh plain Escape from its focused field', async () => {
    await show({ initialQuery: 'Keep the query' });
    await settle();
    const input = query();
    input.focus();
    input.setSelectionRange(2, 6, 'backward');
    const escape = async (init: KeyboardEventInit = {}) => {
      const event = new KeyboardEvent('keydown', { key: 'Escape', ...init, bubbles: true, cancelable: true });
      await act(async () => { input.dispatchEvent(event); });
      return event.defaultPrevented;
    };
    for (const init of [{ ctrlKey: true }, { metaKey: true }, { altKey: true }, { shiftKey: true }, { repeat: true }]) {
      expect(await escape(init)).toBe(true);
    }
    expect(await escape({ isComposing: true })).toBe(false);
    expect(await escape({ keyCode: 229 })).toBe(false);
    act(() => { input.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
    await escape();
    act(() => { input.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true })); });
    expect([input.value, input.selectionStart, input.selectionEnd, input.selectionDirection])
      .toEqual(['Keep the query', 2, 6, 'backward']);
    expect(searches()).toHaveLength(1);
    expect(await escape()).toBe(true);
    expect(input.value).toBe('');
    expect(document.activeElement).toBe(input);
    expect(await escape()).toBe(false);
  });

  it('leaves a session query untouched when another control or a menu owns Escape', async () => {
    await show({ initialQuery: 'Review' });
    const input = query();
    act(() => scope().focus());
    await key(input, 'Escape', {});
    expect(document.activeElement).toBe(scope());
    expect(input.value).toBe('Review');
    act(() => input.focus());
    const menu = document.createElement('div');
    menu.setAttribute('role', 'menu');
    document.body.append(menu);
    try {
      await key(input, 'Escape', {});
      expect(input.value).toBe('Review');
    } finally {
      menu.remove();
    }
    await key(input, 'Escape', { repeat: true });
    expect(input.value).toBe('Review');
    input.addEventListener('keydown', event => event.preventDefault(), { once: true });
    await key(input, 'Escape', {});
    expect(input.value).toBe('Review');
    await key(input, 'Escape', {});
    expect(input.value).toBe('');
  });

  it('browses older project sessions only after a deliberate pick, preserving keyboard focus and exclusions', async () => {
    find.mockResolvedValue([]);
    await show(suggestions);
    expect(suggestion()).toBeNull();
    await settle();
    expect(scope().value).toBe('');
    expect(suggestion()?.textContent).toBe('雪 Café');
    expect(document.querySelector('.search-no-results')).toBeNull();
    expect(document.querySelector('.search-summary')?.textContent).toBe('No text matches');
    expect(scopedReads()).toEqual([]);
    await key(query(), 'ArrowDown', {});
    expect(document.activeElement).toBe(suggestion());
    await key(suggestion()!, 'ArrowUp', {});
    expect(document.activeElement).toBe(query());
    invoke.mockResolvedValueOnce({ workspace_path: here, projects: [named[1]], sessions: [b, hidden, archived] });
    await click('.search-project-match');
    expect(scopedReads()).toEqual([['get_home_overview', { workspace: other }]]);
    expect(searchCalls()).toEqual([{ query: suggestions.initialQuery, limit: SEARCH_RESULT_LIMIT }]);
    expect(query().value).toBe('');
    expect(scope().value).toBe(other);
    expect(document.activeElement).toBe(query());
    expect(titles()).toEqual(['Away']);
    await key(query(), 'ArrowDown', {});
    expect(document.activeElement).toBe(document.querySelector('.session-result-row'));
    await key(document.activeElement!, 'ArrowUp', {});
    expect(document.activeElement).toBe(query());
  });

  it('keeps real text hits ahead of project suggestions, without implicit filtering or a second read', async () => {
    find.mockResolvedValueOnce([a!]);
    await show(suggestions);
    await settle();
    await key(query(), 'ArrowDown', {});
    expect(document.activeElement).toBe(document.querySelector('.session-result-row'));
    await key(document.activeElement!, 'End', {});
    expect(document.activeElement).toBe(suggestion());
    expect(titles()).toEqual(['Here']);
    expect(scopedReads()).toEqual([]);
    expect(query().value).toBe(suggestions.initialQuery);
    await click('.search-hidden-toggle');
    await settle();
    expect(suggestion()).toBeNull();
  });

  it.each(['menu', 'modified', 'query', 'date', 'project', 'alias', 'retired'])(
    'refuses a stale project shortcut on %s', async reason => {
      find.mockResolvedValue([]);
      await show({ ...suggestions, projectNames: new Map() });
      await settle();
      const button = suggestion()!;
      if (reason === 'menu') host.setAttribute('inert', '');
      if (reason === 'query') query().value = 'changed';
      if (reason === 'project') scope().value = here;
      if (reason === 'date') field('since').value = '2025-11-30';
      if (reason === 'alias') localStorage.setItem(PROJECT_NAMES_KEY, JSON.stringify([[other, 'Renamed']]));
      if (reason === 'retired') await show({ ...suggestions, pendingSessionId: a!.id });
      await act(async () => {
        button.dispatchEvent(new MouseEvent('click', { bubbles: true, ctrlKey: reason === 'modified' }));
      });
      expect(scopedReads()).toEqual([]);
      expect(query().value).not.toBe('');
    },
  );

  it('does not offer a project shortcut for a scoped, dated or sorted search', async () => {
    find.mockResolvedValue({ hits: [], archived_count: 0, hidden_count: 0 });
    await show(suggestions);
    await settle();
    expect(suggestion()).not.toBeNull();
    await click(filters);
    await edit('sort', 'updated');
    await settle();
    expect(suggestion()).toBeNull();
    await edit('since', '2023-10-01');
    await edit('sort', 'relevance');
    await settle();
    expect(suggestion()).toBeNull();
    await click('.search-criteria-reset');
    await change(other);
    await settle();
    expect(suggestion()).toBeNull();
    expect(scopedReads()).toEqual([]);
  });

  const filters = '.search-criteria-trigger';
  const field = (name: string) =>
    document.querySelector<HTMLInputElement | HTMLSelectElement>('.search-criteria [name="' + name + '"]')!;
  const edit = (name: string, value: string) => act(async () => {
    const node = field(name);
    node.focus();
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(node), 'value')!.set!.call(node, value);
    node.dispatchEvent(new Event(node.tagName === 'SELECT' ? 'change' : 'input', { bubbles: true }));
  });
  const visible = (...rows: typeof sessions) => ({
    hits: rows.map(row => ({ ...row, archived: row === archived })), hidden_count: 1, archived_count: 1,
  });

  it.each(['since', 'until'])('keeps %s and its range after a menu returns focus during Escape', async name => {
    await show({ initialQuery: 'Review' });
    await click(filters);
    await edit(name, '2023-12-24');
    const date = field(name) as HTMLInputElement;
    const trigger = host.querySelector(filters)!;
    date.setSelectionRange(1, 4, 'backward');
    for (const flags of [{ repeat: true }, { isComposing: true }, { keyCode: 229 },
      { ctrlKey: true }, { altKey: true }, { metaKey: true }, { shiftKey: true }]) {
      await key(date, 'Escape', flags);
      expect(trigger.getAttribute('aria-expanded')).toBe('true');
      expect(document.activeElement).toBe(date);
      expect([date.value, date.selectionStart, date.selectionEnd, date.selectionDirection])
        .toEqual(['2023-12-24', 1, 4, 'backward']);
    }
    date.dispatchEvent(new KeyboardEvent('keyup', { key: 'Escape', bubbles: true }));
    await key(date, 'Enter', {});
    expect(document.activeElement).toBe(query());
    act(() => date.focus());
    await key(date, 'Escape', {});
    expect(document.activeElement).toBe(trigger);
    expect(trigger.getAttribute('aria-expanded')).toBe('false');
    expect(date.value).toBe('2023-12-24');
    expect(query().value).toBe('Review');
  });

  it('composes date and order with project, hidden, archived and pinned IDs and resets the exact original request', async () => {
    await show({ initialQuery: 'match', initialWorkspace: other, pinnedIds: [b!.id] });
    await settle();
    const original = searches()[0].visibility;
    expect(original).not.toHaveProperty('criteria');
    await click(filters);
    await edit('since', '2024-02-29');
    await edit('until', '2024-02-29');
    await edit('sort', 'updated');
    expect(titles()).toEqual([]);
    find.mockResolvedValueOnce(visible(b!));
    await settle();
    expect(searches()[1]).toMatchObject({ query: 'match', workspace: other });
    const criteria = { since: '2024-02-29', until: '2024-02-29', sort: 'updated' };
    expect(searches()[1].visibility).toEqual({ ...original, criteria });
    expect(titles()).toEqual(['Away']);
    await click('.search-hidden-toggle');
    await click('.search-archived-toggle:not(.search-hidden-toggle)');
    find.mockResolvedValueOnce(visible(hidden!, b!, archived!));
    await settle();
    expect(searches()[2].visibility).toEqual({ ...original, criteria, showArchived: true, showHidden: true });
    expect(titles()).toEqual(['Away', 'Hidden chat', 'Archived chat']);
    await click('.search-criteria-reset');
    expect(document.activeElement).toBe(query());
    await settle();
    expect(searches()[3].visibility).toEqual({ ...original, showArchived: true, showHidden: true });
    expect(query().value).toBe('match');
    expect(scope().value).toBe(other);
  });

  it('cancels stale date searches and never broadens incomplete, inverted, impossible or legacy filters', async () => {
    await show({ initialQuery: 'match' });
    await click(filters);
    await edit('since', '2025-01-01');
    let resolve!: (rows: unknown) => void;
    find.mockReturnValueOnce(new Promise(done => { resolve = done; }));
    await settle();
    expect(searches()[0].visibility.criteria).toEqual({ since: '2025-01-01', until: null, sort: 'relevance' });
    for (const day of ['2025-', '2025-02-29', '2024-12-31', '2025-01-01T00:00Z']) {
      await edit('until', day);
      await settle();
      expect(field('until').getAttribute('aria-invalid')).toBe('true');
      expect(host.querySelector('[role=alert]')).toBeTruthy();
      expect(host.querySelector('.search-loading')).toBeNull();
      expect(searches()).toHaveLength(1);
    }
    expect(cancellations()).toEqual([{ request: searches()[0].request }]);
    await act(async () => resolve(visible(a!)));
    expect(titles()).toEqual([]);
    await edit('until', '2025-01-02');
    await settle();
    expect(titles()).toEqual([]);
    expect(host.querySelector('.search-error')?.textContent).toContain('filters');
    find.mockResolvedValueOnce(visible(b!));
    await click('.search-error button');
    await settle();
    expect(searches()[2].visibility).toEqual(searches()[1].visibility);
    expect(titles()).toEqual(['Away']);
  });

  it('keeps dates out of recent rows, prevents direct ID bypass and rejects stale native edits before row actions', async () => {
    const onOpenSession = vi.fn();
    await show({ ...references, onPickReference: vi.fn(), onOpenSession });
    expect(titles()).toEqual(['Away']);
    await click(filters);
    await edit('until', '2024-01-01');
    expect(titles()).toEqual([]);
    find.mockResolvedValueOnce(visible(a!));
    await settle();
    expect(titles()).toEqual(['Here']);
    field('until').value = '2020-01-01';
    await click('.session-result-row');
    expect(onOpenSession).not.toHaveBeenCalled();
    await click('.search-field-clear');
    expect(document.activeElement).toBe(query());
    expect(field('until').value).toBe('');
    expect(titles()).toEqual(['Here', 'Away']);
    await click(filters);
    await edit('sort', 'updated');
    await key(field('since'), 'Escape', {});
    expect(document.activeElement).toBe(host.querySelector(filters));
    expect(host.querySelector(filters)?.getAttribute('aria-expanded')).toBe('false');
    expect(host.textContent).toContain('Recent sessions are unchanged');
    await settle();
    expect(searches()).toHaveLength(1);
    await show({ initialQuery: 'another', focusSignal: 2 });
    await settle();
    expect(searches()[1].visibility).not.toHaveProperty('criteria');
    expect(document.activeElement).toBe(query());
  });

  it('keeps one exact reference ahead of pinned text hits with snippets and verified opening', async () => {
    const onPickReference = vi.fn();
    const onOpenSession = vi.fn();
    await show({ ...references, pinnedIds: [a!.id], onPickReference, onOpenSession });
    expect(titles()).toEqual(['Away']);
    expect(searchCalls()).toEqual([]);
    await settle();
    expect(searchCalls()).toEqual([{ query: references.initialQuery, limit: SEARCH_RESULT_LIMIT }]);
    expect(titles()).toEqual(['Away', 'Here']);
    expect(document.querySelector('.session-result-row')?.textContent).toContain('A match');
    await click('.session-result-row');
    expect(onPickReference).toHaveBeenCalledWith(b, historyOverview, expect.any(Function));
    expect(onOpenSession).not.toHaveBeenCalled();
    await change(here);
    expect(titles()).toEqual([]);
    await settle();
    expect(titles()).toEqual(['Here']);
    await click('.session-result-row');
    expect(onOpenSession).toHaveBeenCalledWith(a, expect.any(Function));
  });

  it('retains a visible ID while text search fails and retries, then drops it on stale or hidden inventory', async () => {
    const options = { ...references, onPickReference: vi.fn(), initialQuery: b!.id, initialWorkspace: other };
    find.mockRejectedValueOnce(new Error('offline')).mockResolvedValueOnce([]);
    await show(options);
    await settle();
    expect(titles()).toEqual(['Away']);
    expect(document.querySelector('[role=alert]')?.textContent).toContain('offline');
    await click('.search-error button');
    expect(titles()).toEqual(['Away']);
    await settle();
    expect(titles()).toEqual(['Away']);
    expect(document.querySelector('[role=alert]')).toBeNull();
    expect(searchCalls()).toEqual(Array(2).fill({ workspace: other, query: b!.id, limit: SEARCH_RESULT_LIMIT }));
    for (const overlay of [{ hiddenIds: [b!.id] }, { archivedIds: [b!.id] }, { pendingDeletedIds: [b!.id] },
      { hiddenEmptyIds: [b!.id] }, { historyBoard: { ...historyBoard, activeSession: b! } },
      { historyOverview: { ...historyOverview, sessions: [b!, b!] } }, { projects: [projects[0]!] }]) {
      await show({ ...options, ...overlay });
      expect(titles()).toEqual([]);
    }
  });

  it('does not associate a duplicate or re-created ID with an existing result or its focused button', async () => {
    const options = { ...references, onPickReference: vi.fn() };
    find.mockResolvedValueOnce([a, { ...b, created_at: NOW + 1 }]).mockResolvedValueOnce([b, b, a]);
    await show(options);
    const button = document.querySelector<HTMLButtonElement>('.session-result-row')!;
    button.focus();
    expect(button).toBe(document.activeElement);
    await settle();
    expect(titles()).toEqual(['Here']);
    expect(button.isConnected).toBe(false);
    await show({ ...options, initialQuery: b!.id, focusSignal: 2 });
    await settle();
    expect(titles()).toEqual(['Here']);
    expect(options.onPickReference).not.toHaveBeenCalled();
  });

  it('removes a token-only namesake but retains notes and the verified reference in project searches', async () => {
    const spoof = { ...a!, title: '(' + references.initialQuery + ')', title_matches: 1, message_matches: 0,
      tool_matches: 0, snippets: [{ source: 'title', text: references.initialQuery, highlights: [] }] };
    const note = { ...spoof, id: 'aaaaaaaa-1111-4111-8111-111111111111', title: 'See ' + references.initialQuery };
    const onPickReference = vi.fn();
    const onOpenSession = vi.fn();
    find.mockResolvedValue([spoof, note]);
    await show({ ...references, onPickReference, onOpenSession });
    await settle();
    expect(titles()).toEqual(['Away', note.title]);
    const rows = document.querySelectorAll<HTMLButtonElement>('.session-result-row');
    expect(rows[0]!.getAttribute('aria-label')).toContain('Exact ID');
    expect(rows[1]!.getAttribute('aria-label')).toContain('Text match');
    expect(rows[1]!.title).toContain('Text match');
    scope().value = here;
    await click('.session-result-row');
    expect(onPickReference).not.toHaveBeenCalled();
    await change(here);
    await settle();
    expect(titles()).toEqual([note.title]);
    await click('.session-result-row');
    expect(onOpenSession).toHaveBeenCalledExactlyOnceWith(note, expect.any(Function));
    const current = onOpenSession.mock.calls[0]![1];
    expect(current()).toBe(true);
    await change(other);
    await settle();
    await change(here);
    await settle();
    expect(current()).toBe(false);
  });

  it('guards disclosed rows across foreground, context menu and secondary actions', async () => {
    const canActivate = vi.fn(() => true);
    const actions = {
      onOpenSession: vi.fn(), onOpenSessionMenu: vi.fn(), onUnhide: vi.fn(), onUnarchive: vi.fn(),
    };
    await show({ canActivate, ...actions });
    await click('.search-hidden-toggle');
    await click('.search-archived-toggle:not(.search-hidden-toggle)');
    await click('.session-result-row.is-hidden');
    expect(actions.onOpenSession).toHaveBeenCalledExactlyOnceWith(hidden, expect.any(Function));
    canActivate.mockReturnValue(false);
    expect(actions.onOpenSession.mock.calls[0]![1]()).toBe(false);
    await click('.session-result-row.is-archived');
    await click('.session-result-unhide');
    await click('.is-archived .session-result-unarchive');
    const row = document.querySelector<HTMLElement>('.session-result-row')!;
    await act(async () => {
      row.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
    });
    await key(row, 'F10', { shiftKey: true });
    expect(actions.onOpenSession).toHaveBeenCalledTimes(1);
    expect(actions.onOpenSessionMenu).not.toHaveBeenCalled();
    expect(actions.onUnarchive).not.toHaveBeenCalled();
    expect(actions.onUnhide).not.toHaveBeenCalled();
  });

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

  it('leaves direct callers independent and does not cancel a debounced or completed request', async () => {
    await searchSessionTranscripts('legacy', 4, other);
    expect(searches()).toEqual([{ query: 'legacy', limit: 4, workspace: other }]);
    invoke.mockClear();
    await show({ initialQuery: 'needle' });
    await change(here);
    await settle();
    await change(other);
    await settle();
    await act(async () => root.render(null));
    expect(searchCalls()).toEqual([here, other].map((workspace) => ({ query: 'needle', workspace, limit: SEARCH_RESULT_LIMIT })));
    expect(cancellations()).toEqual([]);
  });

  it('cancels the exact in-flight generations on invalid query and unmount, including a late rejection', async () => {
    let reject!: (reason: unknown) => void;
    find.mockImplementationOnce(() => new Promise((_, fail) => { reject = fail; }));
    await show({ initialQuery: 'needle' });
    await settle();
    await show({ initialQuery: 'n', focusSignal: 2 });
    const first = searches()[0].request;
    expect(cancellations()).toEqual([{ request: first }]);
    await act(async () => reject(new Error('obsolete search')));
    expect(document.body.textContent).not.toContain('obsolete search');
    find.mockImplementationOnce(() => new Promise(() => {}));
    await show({ initialQuery: 'next', focusSignal: 3 });
    await settle();
    const second = searches()[1].request;
    expect(second.consumer).toBe(first.consumer);
    expect(second.sequence).toBeGreaterThan(first.sequence);
    await act(async () => root.render(null));
    expect(cancellations()).toEqual([{ request: first }, { request: second }]);
    await show({ initialQuery: 'next' });
    await settle();
    expect(searches()[2].request.consumer).not.toBe(first.consumer);
    expect(searchCalls().map((args) => args.query)).toEqual(['needle', 'next', 'next']);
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
    expect(cancellations()).toEqual([{ request: searches()[0].request }]);
    expect(new Set(searches().map(({ request }) => request.consumer)).size).toBe(1);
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

describe('a project outside the Home recents limit', () => {
  const scopedProjects = [{ ...projects[0]!, session_count: 1 }, { ...projects[1]!, session_count: 3 }];
  const source = { workspace_path: here, projects: scopedProjects, sessions: [a!] };
  const props = { historyOverview: source, projects: scopedProjects, sessions: source.sessions, initialWorkspace: other };
  const reply = { workspace_path: here, projects: [scopedProjects[1]!], sessions: [b!, hidden!, archived!] };

  it('keeps the selected project’s verified recent ID while filtering and retrying without another metadata scan', async () => {
    invoke.mockResolvedValueOnce(reply);
    const options = { ...props, historyBoard: { workspacePath: here, sessions: [a!], activeSession: a! },
      onPickReference: vi.fn() };
    find.mockRejectedValueOnce(new Error('offline')).mockResolvedValue([]);
    await show(options);
    expect(titles()).toEqual(['Away']);
    const typing = { ...options, initialQuery: b!.id, focusSignal: 2 };
    await show(typing);
    await settle();
    expect(titles()).toEqual(['Away']);
    await click('.search-error button');
    await settle();
    expect(titles()).toEqual(['Away']);
    await click('.session-result-row');
    expect(options.onPickReference).toHaveBeenCalledWith(b, source, expect.any(Function));
    await show({ ...typing, historyOverview: { ...source } });
    expect(titles()).toEqual([]);
    await change(here);
    await settle();
    expect(titles()).toEqual([]);
    expect(invoke.mock.calls.filter(([cmd]) => cmd === 'get_home_overview'))
      .toEqual([['get_home_overview', { workspace: other }]]);
  });

  it('gets only missing primary metadata after Home settles, then applies visibility and pending changes locally', async () => {
    invoke.mockResolvedValueOnce(reply);
    await show({ ...props, loading: true });
    expect(invoke).not.toHaveBeenCalled();
    expect(document.querySelector('.search-loading')).not.toBeNull();
    await show(props);
    expect(invoke).toHaveBeenCalledWith('get_home_overview', { workspace: other });
    expect(titles()).toEqual(['Away']);
    expect(document.activeElement).toBe(query());
    await show({ ...props, pendingDeletedIds: [b!.id], hiddenEmptyIds: [hidden!.id] });
    expect(document.querySelector('.search-hidden-toggle')?.textContent).toContain('(0)');
    await click('.search-hidden-toggle');
    await click('.search-archived-toggle:not(.search-hidden-toggle)');
    expect(titles()).toEqual(['Archived chat']);
    await show({ ...props, pendingDeletedIds: [archived!.id] });
    expect(titles().sort()).toEqual(['Away', 'Hidden chat']);
    await change(here);
    expect(titles()).toEqual(['Here']);
    await change('');
    expect(titles()).toEqual(['Here']);
    expect(invoke).toHaveBeenCalledTimes(1);
  });

  it('discards late metadata when changing project, searching or replacing a Home snapshot', async () => {
    let finish!: (data: unknown) => void;
    const delayed = () => invoke.mockImplementationOnce(() => new Promise((resolve) => { finish = resolve; }));
    delayed();
    await show(props);
    await change(here);
    await act(async () => finish(reply));
    expect(titles()).toEqual(['Here']);
    expect(document.activeElement).toBe(scope());
    delayed();
    await change(other);
    await show({ ...props, historyOverview: { ...source, sessions }, sessions });
    await act(async () => finish({ ...reply, sessions: [{ ...b!, title: 'Outdated' }, hidden!, archived!] }));
    expect(titles()).toEqual(['Away']);
    delayed();
    await show(props);
    await show({ ...props, initialQuery: 'needle', focusSignal: 2 });
    await settle();
    await act(async () => finish({ ...reply, sessions: [{ ...b!, title: 'Outdated' }, hidden!, archived!] }));
    expect(titles()).toEqual(['Away']);
    expect(query().value).toBe('needle');
    expect(searchCalls()).toEqual([{ query: 'needle', limit: SEARCH_RESULT_LIMIT, workspace: other }]);
    expect(invoke).toHaveBeenCalledTimes(4);
  });

  it('rejects stale, incomplete, mixed or duplicate project history without broadening the search', async () => {
    const invalid = [
      { ...reply, workspace_path: other },
      { ...reply, projects: scopedProjects },
      { ...reply, sessions: [b!] },
      { ...reply, sessions: [b!, hidden!, a!] },
      { ...reply, sessions: [b!, b!, archived!] },
      { ...reply, sessions: [b!, hidden!, { ...archived!, parent_id: b!.id }] },
    ];
    invoke.mockRejectedValueOnce(new Error('private absolute path'));
    for (const data of invalid) invoke.mockResolvedValueOnce(data);
    invoke.mockResolvedValueOnce(reply);
    await show(props);
    expect(document.body.textContent).not.toContain('private absolute path');
    for (let i = 0; i <= invalid.length; i += 1) {
      expect(scope().value).toBe(other);
      expect(titles()).toEqual([]);
      expect(document.querySelector('.search-error')?.textContent).toContain('Could not load recent sessions');
      await click('.search-error button');
    }
    expect(titles()).toEqual(['Away']);
    expect(invoke.mock.calls).toEqual(Array(invalid.length + 2).fill(['get_home_overview', { workspace: other }]));
  });

  it('shows the project history limit without requesting the same 200 chats twice', async () => {
    const rows = Array.from({ length: 200 }, (_, i) => ({
      ...b!, id: i.toString().padStart(8, '0') + '-1111-4111-8111-111111111111', title: 'Older ' + i,
    }));
    const project = { ...scopedProjects[1]!, session_count: 201 };
    const projects = [scopedProjects[0]!, project];
    const historyOverview = { ...source, projects, sessions: rows };
    await show({ ...props, projects, historyOverview, sessions: rows });
    expect(titles()).toHaveLength(200);
    expect(document.querySelector('.search-summary')?.textContent).toContain('most recent 200');
    expect(invoke).not.toHaveBeenCalled();
    invoke.mockResolvedValueOnce({ ...reply, projects: [project], sessions: rows });
    await show({ ...props, projects, historyOverview: { ...source, projects } });
    expect(titles()).toHaveLength(200);
    expect(document.querySelector('.search-summary')?.textContent).toContain('most recent 200');
    expect(invoke).toHaveBeenCalledTimes(1);
  });
});

describe('reviewed recent session pages', () => {
  const rows = Array.from({ length: 201 }, (_, i) => ({
    ...session({ id: String(60000000 + i) + '-1111-4111-8111-111111111111', title: 'Row ' + (i + 1) }),
    workspace_path: here,
  }));
  const first = { offset: 0, stamp: 'a'.repeat(16) };
  const next = { offset: 200, stamp: 'b'.repeat(16) };
  const scoped = { offset: 200, stamp: 'c'.repeat(16) };
  const last = rows.at(-1)!;
  const listing = [{ ...projects[0]!, session_count: 201 }];
  const source = { projects: listing, workspace_path: here, sessions: rows.slice(0, 200),
    page: { ...first, older: next, project_older: scoped } };
  const tail = { projects: listing, workspace_path: here, sessions: [last], page: { ...next, newer: first } };
  const props = { projects: listing, historyOverview: source, sessions: source.sessions,
    historyBoard: { workspacePath: here, sessions: rows, activeSession: rows[0]! } };
  const older = '[data-recent-page="older"]';
  const newer = '[data-recent-page="newer"]';
  const hidden = source.sessions.map(row => row.id);
  const status = () => document.querySelector('.search-summary')?.textContent;

  it('keeps Older reachable through an archived first page and Newer through an empty last page', async () => {
    const visibility = { archivedIds: hidden, hiddenIds: [last.id] };
    const open = vi.fn();
    await show({ ...props, ...visibility, onOpenSession: open });
    expect(status()).toBe('0 sessions · page 1 of 2');
    expect(titles()).toEqual([]);
    expect(invoke).not.toHaveBeenCalled();
    await key(query(), 'ArrowDown', {});
    expect(document.activeElement).toBe(document.querySelector(older));
    invoke.mockResolvedValueOnce(tail);
    await click(older);
    expect(document.activeElement).toBe(query());
    expect(status()).toBe('0 sessions · page 2 of 2');
    expect(document.body.textContent).not.toContain(last.title);
    await click('.search-hidden-toggle');
    expect(titles()).toEqual([last.title]);
    await click('.session-result-row');
    expect(open).toHaveBeenCalledWith(last, expect.any(Function));
    const valid = open.mock.calls[0]![1];
    expect(valid()).toBe(true);
    invoke.mockResolvedValueOnce(source);
    await click(newer);
    expect(valid()).toBe(false);
    expect(status()).toBe('0 sessions · page 1 of 2');
    expect(invoke.mock.calls).toEqual([
      ['get_home_overview', { anchor: next }], ['get_home_overview', { anchor: first }],
    ]);
  });

  it('uses the distinct project anchor without re-reading the global page, then focuses a visible result', async () => {
    await show({ ...props, initialWorkspace: here });
    expect(invoke).not.toHaveBeenCalled();
    invoke.mockResolvedValueOnce({ ...tail, page: { ...scoped, newer: { ...first, stamp: 'd'.repeat(16) } } });
    await click(older);
    expect(invoke.mock.calls).toEqual([['get_home_overview', { workspace: here, anchor: scoped }]]);
    expect(titles()).toEqual([last.title]);
    expect(document.activeElement).toBe(document.querySelector('.session-result-row'));
    await change('');
    expect(status()).toBe('200 sessions · page 1 of 2');
    expect(titles()).not.toContain(last.title);
  });

  it('ignores modified actions and releases a pending delivery on Escape, blur, replacement and a new query', async () => {
    let visit = props;
    await show(visit);
    const button = document.querySelector<HTMLButtonElement>(older)!;
    await act(async () => {
      button.dispatchEvent(new MouseEvent('click', { bubbles: true, ctrlKey: true }));
      button.dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 2 }));
    });
    for (const init of [{ repeat: true }, { isComposing: true }, { shiftKey: true }]) {
      const event = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true, ...init });
      await act(async () => { button.dispatchEvent(event); });
      expect(event.defaultPrevented).toBe(true);
    }
    expect(invoke).not.toHaveBeenCalled();
    for (const action of ['escape', 'blur', 'owner', 'query']) {
      let finish!: () => void;
      invoke.mockImplementationOnce(() => new Promise(resolve => { finish = () => resolve(tail); }));
      await click(older);
      expect(document.querySelector(older)?.textContent).toContain('Cancel');
      if (action === 'escape') await key(document.activeElement!, 'Escape', {});
      if (action === 'blur') await act(async () => { query().focus(); });
      if (action === 'owner') {
        visit = { ...props, historyOverview: { ...source } };
        await show(visit);
      }
      if (action === 'query') await show({ ...visit, initialQuery: 'n', focusSignal: 2 });
      await act(async () => finish());
      expect(titles()).not.toContain(last.title);
      if (action !== 'query') expect(status()).toBe('200 sessions · page 1 of 2');
    }
    expect(query().value).toBe('n');
    expect(invoke.mock.calls).toEqual(Array(4).fill(['get_home_overview', { anchor: next }]));
  });

  it('leaves prior results usable on failed or mismatched receipts and only refreshes on request', async () => {
    const refresh = vi.fn();
    await show({ ...props, hiddenEmptyIds: hidden, onRetry: refresh });
    expect(titles()).toEqual([]);
    invoke.mockRejectedValueOnce(new Error('private host details'))
      .mockResolvedValueOnce({ ...tail, workspace_path: other });
    for (let i = 0; i < 2; i++) {
      await click(older);
      expect(status()).toBe('0 sessions · page 1 of 2');
      expect(document.body.textContent).not.toContain('private host details');
      expect(document.body.textContent).not.toContain(last.title);
      expect(document.querySelector('.search-more')?.textContent).toContain('Could not load this page');
    }
    expect(refresh).not.toHaveBeenCalled();
    await click('[data-recent-page="refresh"]');
    expect(refresh).toHaveBeenCalledTimes(1);
    expect(document.activeElement).toBe(query());
    expect(invoke).toHaveBeenCalledTimes(2);
  });
});

describe('pinned local sessions outside the recent history page', () => {
  const recent = Array.from({ length: 200 }, (_, i) => ({
    ...session({ id: String(30000000 + i) + '-1111-4111-8111-111111111111', title: 'Chat ' + i }),
    workspace_path: here,
  }));
  const local = { ...a!, title: 'Old local pin', updated_at: NOW - 55_000 };
  const scopeProjects = [{ ...projects[0]!, session_count: 201 }, { ...projects[1]!, session_count: 0 }];
  const source = { workspace_path: here, projects: scopeProjects, sessions: recent };
  const props = {
    sessions: recent, projects: scopeProjects, historyOverview: source, pinnedIds: [local.id], olderPins: [local],
    historyBoard: { workspacePath: here, sessions: [local], activeSession: local },
  };
  const summary = () => document.querySelector('.search-summary')?.textContent;

  it('qualifies global and project empty states when only the newest primary rows are archived', async () => {
    const covered = { ...props, pinnedIds: [], olderPins: [], archivedIds: recent.map(row => row.id) };
    await show(covered);
    const check = () => {
      expect(titles()).toEqual([]);
      expect(summary()).toContain('0 sessions · most recent 200');
      expect(document.querySelector('.search-no-results-title')?.textContent).toBe('No recent sessions shown');
      const description = document.getElementById(query().getAttribute('aria-describedby')!);
      expect(description?.textContent).toContain('most recent 200');
      expect(document.body.textContent).not.toContain('All sessions archived');
      expect(document.body.textContent).not.toContain(recent[0]!.title);
    };
    check();
    await change(here);
    check();
    await click('.search-archived-toggle');
    expect(titles()).toHaveLength(200);
    expect(invoke).not.toHaveBeenCalled();
  });

  it('keeps all 200 native results, counts an older pin once and never leaks it to another project', async () => {
    await show(props);
    expect(titles()).toEqual([local.title, ...recent.map(row => row.title)]);
    expect(summary()).toContain('201 sessions · including 1 older pin');
    await change(here);
    expect(titles()).toHaveLength(201);
    expect(summary()).toContain('recent list limited to 200');
    await change(other);
    expect(titles()).toEqual([]);
    expect(summary()).toBeUndefined();
    expect(document.querySelector('.search-empty')?.textContent).toBe('No recent sessions here. Search this project by title or message.');
    await change('');
    expect(titles()[0]).toBe(local.title);
    expect(invoke).not.toHaveBeenCalled();
  });

  it('uses the scoped native page instead of an extra pin on duplicate, replacement or removal', async () => {
    const matching = { ...local, title: 'Updated in this project' };
    const project = { ...projects[0]!, session_count: 2 };
    const scoped = { workspace_path: here, projects: [project], sessions: [matching, recent[0]!] };
    const elsewhere = recent.map(row => ({ ...row, workspace_path: other }));
    const opts = { ...props, sessions: elsewhere, initialWorkspace: here, projects: [project] };
    invoke.mockResolvedValueOnce(scoped);
    await show({ ...opts, historyOverview: { ...source, sessions: elsewhere, projects: [project] } });
    expect(titles()).toEqual([matching.title, recent[0]!.title]);
    expect(summary()).not.toContain('older pin');
    invoke.mockResolvedValueOnce({ ...scoped, sessions: recent.slice(0, 2) });
    await show({ ...opts, historyOverview: { ...source, sessions: elsewhere, projects: [project] } });
    expect(titles()).toEqual([recent[0]!.title, recent[1]!.title]);
    expect(searches()).toEqual([]);
  });
});

describe('read visible chats from the Home project menu', () => {
  const more = Array.from({ length: 9 }, (_, i) => ({
    ...b!, id: '5555555' + i + '-1111-4111-8111-111111111111', updated_at: b!.updated_at - i - 1,
  }));
  const muted = more[0]!;
  const old = more[7]!;
  const child = { ...more[8]!, parent_id: b!.id };
  const unread = [b!.id, hidden!.id, archived!.id, muted.id, old.id, child.id];
  const action = '[data-menu-item="project-read"]';
  const saved = () => JSON.parse(localStorage.getItem(SESSION_STATE_STORAGE_KEY)!);
  const openMenu = async (verify?: () => Promise<unknown>) => {
    localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({
      unread, archived: [archived!.id], hidden: [hidden!.id], muted: [muted.id],
    }));
    const initial = invoke.getMockImplementation()!;
    invoke.mockImplementation((name: string, args?: { workspace?: string }) => {
      if (name === 'closed_chat_owners' && verify) return verify();
      if (name !== 'get_home_overview') return initial(name, args);
      const visible = args?.workspace ? [projects[1]!] : projects;
      const rows = [...sessions, ...more.slice(0, 8), child].filter((row) =>
        !args?.workspace || row.workspace_path === args.workspace);
      return Promise.resolve({ workspace_path: here, projects: visible, sessions: rows });
    });
    await act(async () => root.render(createElement(App)));
    await key(window, 'b', { ctrlKey: true });
    const target = document.querySelectorAll<HTMLButtonElement>('.home-project-row')[1]!;
    expect(target.title).toContain('1 unread recent chat');
    expect(target.querySelector('.home-project-unread')?.textContent).toBe('1');
    target.focus();
    await key(target, 'F10', { shiftKey: true });
    expect(document.querySelector(action)?.textContent).toContain('Mark 1 recent chat as read');
    await click(action);
    return target;
  };

  it('clears only the visible project marks, with no effect on the two projects, selection or draft', async () => {
    saveDrafts({ ['session:' + a!.id]: 'Keep writing' });
    const target = await openMenu();
    expect(saved().unread).toEqual(unread.slice(1));
    expect(target.querySelector('.home-project-unread')).toBeNull();
    expect(loadDrafts()).toEqual({ ['session:' + a!.id]: 'Keep writing' });
    expect(invoke.mock.calls).toContainEqual(['get_home_overview', { workspace: other }]);
    expect(invoke.mock.calls).toContainEqual(['closed_chat_owners', { sessionIds: [b!.id] }]);
    expect(document.querySelector('.home-project-row[aria-current]')?.getAttribute('title')).toContain(here);
    expect(searchCalls()).toEqual([]);
  });

  it('keeps marks when the owner changed, without exposing stale native details', async () => {
    const target = await openMenu(async () => [{ ...b!, workspace_path: here }]);
    expect(target.title).toContain('1 unread recent chat');
    expect(saved().unread).toEqual(unread);
    expect(document.body.textContent).toContain('Could not verify the recent chats');
  });

  it('reports write failure while keeping the visible marks', async () => {
    const original = Storage.prototype.setItem;
    const failure = vi.spyOn(Storage.prototype, 'setItem');
    try {
      const target = await openMenu(async () => {
        failure.mockImplementation(function (this: Storage, key, value) {
          if (key === SESSION_STATE_STORAGE_KEY) throw new Error('Private quota error');
          original.call(this, key, value);
        });
        return [b!];
      });
      expect(target.title).toContain('1 unread recent chat');
      expect(saved().unread).toEqual(unread);
      expect(document.body.textContent).toContain('Could not save the read marks');
      expect(document.body.textContent).not.toContain('Private quota error');
    } finally {
      failure.mockRestore();
    }
  });

  it('drops a delayed reply after a new mark in a second window', async () => {
    let finish!: () => void;
    await openMenu(() => new Promise((resolve) => { finish = () => resolve([b!]); }));
    const changed = { ...saved(), unread: [...unread, more[2]!.id] };
    localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify(changed));
    await act(async () => {
      window.dispatchEvent(new StorageEvent('storage', { key: SESSION_STATE_STORAGE_KEY }));
      finish();
    });
    expect(saved()).toEqual(changed);
    expect(document.body.textContent).toContain('Could not verify the recent chats');
  });

  it('never changes the stored marks if the user leaves Home before verification finishes', async () => {
    let finish!: () => void;
    await openMenu(() => new Promise((resolve) => { finish = () => resolve([b!]); }));
    await key(window, 'b', { ctrlKey: true });
    await act(async () => finish());
    expect(saved().unread).toEqual(unread);
    expect(document.querySelector('.home-project-row')).toBeNull();
    expect(document.body.textContent).not.toContain('Could not verify the recent chats');
  });
});

describe('local project names on verified project rows', () => {
  const editor = () => document.querySelector<HTMLInputElement>('#project-name-field')!;
  const rename = '[data-menu-item="project-name"]';
  const save = '.project-name-dialog [type=submit]';
  const row = (path: string) => document.querySelector<HTMLButtonElement>('.home-project-row[data-project-path="' + path + '"]')!;
  const type = (field: HTMLInputElement, value: string) => act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(field, value);
    field.dispatchEvent(new Event('input', { bubbles: true }));
  });
  const home = async () => {
    await act(async () => root.render(createElement(App)));
    await key(window, 'b', { ctrlKey: true });
  };
  const edit = async (path: string) => {
    const button = row(path);
    button.focus();
    await key(button, 'F10', { shiftKey: true });
    await click(rename);
    expect(document.activeElement).toBe(editor());
    expect(document.querySelector('#project-name-path')?.textContent).toBe(path);
  };

  const changeIcon = '[data-menu-item="project-icon"]';
  const selectedIcon = () => document.querySelector<HTMLButtonElement>('.project-icon-options [aria-checked="true"]')!;
  const editIcon = async (path: string) => {
    const button = row(path);
    button.focus();
    await key(button, 'F10', { shiftKey: true });
    await click(changeIcon);
    expect(document.activeElement).toBe(selectedIcon());
    expect(document.querySelector('#project-name-path')?.textContent).toBe(path);
  };

  it('previews and changes only the selected icon, traps keyboard focus and resets in Settings', async () => {
    saveProjectName(other, undefined, 'Keep this label');
    saveProjectIcon(here, undefined, 'book');
    await home();
    await editIcon(other);
    expect(selectedIcon().getAttribute('aria-label')).toBe('Folder (default)');
    expect(document.querySelector<HTMLButtonElement>(save)?.disabled).toBe(true);
    expect(document.querySelectorAll('.project-icon-options [role=radio]')).toHaveLength(15);
    const calls = invoke.mock.calls.length;
    await key(selectedIcon(), 'ArrowLeft', {});
    expect(selectedIcon().title).toBe('Experiment');
    await key(selectedIcon(), 'Home', {});
    await key(selectedIcon(), 'ArrowDown', {});
    expect(selectedIcon().title).toBe('Package');
    await key(selectedIcon(), 'ArrowUp', {});
    await key(selectedIcon(), 'ArrowRight', {});
    expect(selectedIcon().title).toBe('Project pattern');
    expect(document.activeElement).toBe(selectedIcon());
    expect(document.querySelectorAll('.project-icon-options [tabindex="0"]')).toHaveLength(1);
    await key(selectedIcon(), 'Tab', { shiftKey: true });
    expect(document.activeElement).toBe(document.querySelector(save));
    await key(document.activeElement!, 'Tab', {});
    expect(document.activeElement).toBe(selectedIcon());
    expect(loadProjectIcons().has(other)).toBe(false);
    await click(save);
    expect(invoke.mock.calls).toHaveLength(calls);
    expect([...loadProjectIcons()]).toEqual([[here, 'book'], [other, 'mosaic']]);
    expect(row(here).querySelector('[data-project-icon=book]')).not.toBeNull();
    expect(row(other).querySelector('[data-project-icon=mosaic] path')).not.toBeNull();
    expect(row(other).textContent).toContain('Keep this label');

    await key(window, ',', { ctrlKey: true, code: 'Comma' });
    await act(async () => { await vi.dynamicImportSettled(); });
    await click('#settings-tab-projects');
    const settingsRow = '.settings-project-row[data-project-path="' + other + '"]';
    expect(document.querySelector(settingsRow + ' [data-project-icon=mosaic]')).not.toBeNull();
    await click('.settings-project-actions[data-project-path="' + other + '"]');
    await click(changeIcon);
    expect(selectedIcon().title).toBe('Project pattern');
    await click('.project-icon-options [aria-label="Folder (default)"]');
    await click(save);
    expect(document.querySelector(settingsRow + ' [data-project-icon]')).toBeNull();
    expect([...loadProjectIcons()]).toEqual([[here, 'book']]);
    expect(loadProjectNames().get(other)).toBe('Keep this label');
  });

  const interrupt = async (id: string) => {
    const request = { id, action: 'read', target: 'src/file.rs', session_id: a!.id };
    await act(async () => events.agent?.({ payload: { type: 'permission_requested', request } }));
    expect(document.querySelector('.project-name-dialog')).toBeNull();
    expect(document.querySelector('.home-project-row')).toBeNull();
    await act(async () => events.agent?.({
      payload: { type: 'permission_resolved', request_id: id, decision: 'deny' },
    }));
    expect(document.querySelector('.project-name-dialog')).toBeNull();
    await key(window, 'b', { ctrlKey: true });
  };

  it('restores an interrupted selection or name only on explicit reopen and drops it on cancel', async () => {
    saveProjectIcon(other, undefined, 'terminal');
    await home();
    await editIcon(other);
    await key(selectedIcon(), 'Home', {});
    await interrupt('icon');
    expect(loadProjectIcons().get(other)).toBe('terminal');
    await editIcon(other);
    expect(selectedIcon().title).toBe('Folder (default)');
    expect(document.querySelector('#project-name-info')?.textContent).toContain('Unsaved choice restored');
    await key(selectedIcon(), 'Escape', {});
    await editIcon(other);
    expect(selectedIcon().title).toBe('Terminal');
    await key(selectedIcon(), 'Escape', {});

    await edit(other);
    await type(editor(), 'Not yet saved');
    await interrupt('name');
    expect(loadProjectNames().size).toBe(0);
    await edit(other);
    expect(editor().value).toBe('Not yet saved');
    await click(save);
    expect(loadProjectNames().get(other)).toBe('Not yet saved');
    expect(loadProjectIcons().get(other)).toBe('terminal');
  });

  it('does not restore an interrupted draft on a different project or after an external change', async () => {
    await home();
    await edit(other);
    await type(editor(), 'Only the other project');
    await interrupt('name-other');
    await edit(here);
    expect(editor().value).toBe('app');
    await key(editor(), 'Escape', {});
    await editIcon(other);
    await click('.project-icon-options [aria-label=Music]');
    await interrupt('icon-other');
    saveProjectIcon(other, undefined, 'game');
    await act(async () => { window.dispatchEvent(new StorageEvent('storage', { key: PROJECT_ICONS_KEY })); });
    await editIcon(other);
    expect(selectedIcon().title).toBe('Game');
    expect(document.querySelector('#project-name-info')?.textContent).not.toContain('restored');
  });

  it('retains another window’s icon change, refuses a retargeted anchor and cancels cleanly', async () => {
    await home();
    await editIcon(other);
    await click('.project-icon-options [aria-label=Terminal]');
    saveProjectIcon(other, undefined, 'phone');
    await act(async () => { window.dispatchEvent(new StorageEvent('storage', { key: PROJECT_ICONS_KEY })); });
    await click(save);
    expect(document.querySelector('#project-name-error')?.textContent).toContain('project changed');
    expect(selectedIcon().title).toBe('Terminal');
    await key(selectedIcon(), 'Escape', {});
    expect(selectedIcon()).toBeNull();
    expect(row(other).querySelector('[data-project-icon=phone]')).not.toBeNull();
    await editIcon(other);
    const original = row(other);
    original.dataset.projectPath = here;
    await click('.project-icon-options [aria-label=Database]');
    await click(save);
    expect(document.querySelector('#project-name-error')?.textContent).toContain('project changed');
    expect([...loadProjectIcons()]).toEqual([[other, 'phone']]);
    await key(selectedIcon(), 'Escape', {});
    expect(selectedIcon()).toBeNull();
  });

  it('edits the exact foreign folder from Home, retaining query, draft, active tab and search routing', async () => {
    const drafts = { ['session:' + a!.id]: 'Stay here' };
    saveDrafts(drafts);
    localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
      openTabs: [{ id: 'original', sessionId: a!.id }], activeTabId: 'original', interfaceLayout: 'side',
    }));
    await home();
    await type(query(), 'needle');
    await edit(other);
    expect(editor().value).toBe('app');
    const calls = invoke.mock.calls.length;
    await type(editor(), '  Other project  ');
    await key(editor(), 't', { ctrlKey: true });
    await click(save);
    expect(invoke.mock.calls).toHaveLength(calls);
    expect(editor()).toBeNull();
    expect([...loadProjectNames()]).toEqual([[other, 'Other project']]);
    expect(row(other).textContent).toContain('Other project');
    expect(row(other).textContent).toContain(other);
    expect(row(here).textContent).not.toContain('Other project');
    expect(document.querySelector('.session-group[data-project-path="' + other + '"]')?.textContent).toContain('Other project');
    expect(document.querySelector('.session-result-project[title="' + other + '"]')?.textContent).toBe('Other project');
    expect(query().value).toBe('needle');
    expect(loadPreferences().activeTabId).toBe('original');
    expect(loadDrafts()).toEqual(drafts);
    await key(row(other), 'ContextMenu', {});
    await click('[data-menu-item="project-search"]');
    expect(scope().value).toBe(other);
    expect(scope().selectedOptions[0]?.textContent).toBe('Other project');
    await settle();
    expect(searchCalls()).toEqual([{ query: 'needle', workspace: other, limit: SEARCH_RESULT_LIMIT }]);
    expect(projects.map((p) => p.name)).toEqual(['app', 'app']);
  });

  it('shows paths for duplicate labels, preserves the Settings filter and resets only that project', async () => {
    for (const path of [here, other]) saveProjectName(path, undefined, 'Two apps');
    await home();
    for (const path of [here, other]) {
      expect(row(path).querySelector('.home-project-name')?.textContent).toBe('Two apps');
      expect(row(path).querySelector('.home-project-path')?.textContent).toBe(path);
    }
    await key(window, ',', { ctrlKey: true, code: 'Comma' });
    await act(async () => { await vi.dynamicImportSettled(); });
    await click('#settings-tab-projects');
    const filter = document.querySelector<HTMLInputElement>('.settings-projects-search input')!;
    await type(filter, 'Two apps');
    expect(document.querySelectorAll('.settings-project-row')).toHaveLength(2);
    await click('.settings-project-actions[data-project-path="' + other + '"]');
    await click(rename);
    expect(editor().value).toBe('Two apps');
    expect(document.querySelector('#project-name-path')?.textContent).toBe(other);
    const calls = invoke.mock.calls.length;
    const reset = [...document.querySelectorAll<HTMLButtonElement>('.project-name-dialog button')]
      .find((button) => button.textContent === 'Use folder name')!;
    await act(async () => reset.click());
    expect(invoke.mock.calls).toHaveLength(calls);
    expect([...loadProjectNames()]).toEqual([[here, 'Two apps']]);
    expect(filter.value).toBe('Two apps');
    expect(document.querySelector('#settings-tab-projects')?.getAttribute('aria-selected')).toBe('true');
    expect(document.querySelectorAll('.settings-project-row')).toHaveLength(1);
    expect(document.querySelector('.settings-project-row')?.getAttribute('data-project-path')).toBe(here);
    await type(filter, other);
    const button = document.querySelector<HTMLButtonElement>('.settings-project-row')!;
    await key(button, 'F10', { shiftKey: true });
    await click(rename);
    expect(editor().value).toBe('app');
    await type(editor(), 'Renamed in Settings');
    await click(save);
    expect(loadProjectNames().get(other)).toBe('Renamed in Settings');
    expect(filter.value).toBe(other);
  });

  it('leaves a conflicting edit untouched, validates the field and lets Escape cancel', async () => {
    await home();
    await edit(other);
    await type(editor(), 'x\u202ey');
    expect(editor().getAttribute('aria-invalid')).toBe('true');
    expect(document.querySelector<HTMLButtonElement>(save)?.disabled).toBe(true);
    await type(editor(), 'Unsaved');
    saveProjectName(other, undefined, 'Newer');
    await act(async () => { window.dispatchEvent(new StorageEvent('storage', { key: PROJECT_NAMES_KEY })); });
    await click(save);
    expect(editor().value).toBe('Unsaved');
    expect(document.querySelector('#project-name-error')?.textContent).toContain('project changed');
    await key(editor(), 'Escape', {});
    expect(editor()).toBeNull();
    expect(loadProjectNames().get(other)).toBe('Newer');
    expect(row(other).textContent).toContain('Newer');
  });

  it('rejects a detached or retargeted anchor and a stale project context item', async () => {
    await home();
    const button = row(other);
    await key(button, 'F10', { shiftKey: true });
    button.dataset.projectPath = here;
    await click(rename);
    expect(editor()).toBeNull();
    button.dataset.projectPath = other;
    await edit(other);
    await type(editor(), 'Never applied');
    button.dataset.projectPath = here;
    await click(save);
    expect(document.querySelector('#project-name-error')?.textContent).toContain('project changed');
    expect(loadProjectNames().size).toBe(0);
  });
});

describe('explicitly expanding session search', () => {
  const hits = Array.from({ length: 100 }, (_, i) => ({
    ...b!, id: '70000000-1111-4111-8111-' + String(i + 1).padStart(12, '0'),
    title: 'Chat ' + (i + 1), archived: false,
  }));
  const page = (size: number) => ({ hits: hits.slice(0, size), hidden_count: 1, archived_count: 2 });
  const more = () => document.querySelector<HTMLButtonElement>('.search-more button')!;
  const summary = () => document.querySelector('.search-summary')!.textContent;
  const props = { initialWorkspace: other, initialQuery: 'match', pinnedIds: [hits[0]!.id] };
  async function full() {
    find.mockResolvedValueOnce(page(50));
    await show(props);
    await settle();
    expect(titles()).toHaveLength(50);
    expect(searches()).toHaveLength(1);
    expect(summary()).toContain('50-result limit');
    expect(more().textContent).toContain('100');
  }

  it('preserves the selected scope, filters and host ranking, then focuses the first extra result', async () => {
    await full();
    await key(query(), 'ArrowDown', {});
    await key(document.activeElement!, 'End', {});
    expect(document.activeElement).toBe(more());
    find.mockResolvedValueOnce(page(100));
    await click('.search-more button');
    const [base, expanded] = searches();
    expect(expanded).toEqual({ ...base, limit: 100, request: {
      consumer: base.request.consumer, sequence: base.request.sequence + 1,
    } });
    expect(more()).toBeNull();
    expect(titles()).toEqual(hits.map(hit => hit.title));
    expect(summary()).toContain('100-result limit');
    expect(document.activeElement?.querySelector('.session-result-title')?.textContent).toBe('Chat 51');
    expect(query().value).toBe(props.initialQuery);
    expect(scope().value).toBe(other);
    expect(cancellations()).toHaveLength(0);
  });

  it('keeps date and ordering criteria during a refresh and respects a changed result order', async () => {
    await show(props);
    await click('.search-criteria-trigger');
    const sort = document.querySelector<HTMLSelectElement>('.search-criteria [name=sort]')!;
    await act(async () => {
      sort.value = 'updated';
      sort.dispatchEvent(new Event('change', { bubbles: true }));
    });
    find.mockResolvedValueOnce(page(50));
    await settle();
    find.mockResolvedValueOnce({ ...page(100), hits: hits.slice(10, 75) });
    await click('.search-more button');
    expect(searches()[1].visibility.criteria).toEqual({ since: null, until: null, sort: 'updated' });
    expect(titles()).toEqual(hits.slice(10, 75).map(hit => hit.title));
    expect(summary()).toContain('results updated');
    expect(document.activeElement).toBe(query());
  });

  it.each(['legacy', 'partial', 'busy'])('offers no additional request for a %s page', async state => {
    find.mockResolvedValueOnce(state === 'legacy' ? page(50).hits : page(state === 'busy' ? 50 : 49));
    await show({ ...props, pendingSessionId: state === 'busy' ? b!.id : null });
    await settle();
    expect(searches()).toHaveLength(1);
    expect(more()).toBeNull();
  });

  it.each(['hidden', 'scope', 'pending', 'escape', 'focus', 'cancel', 'unmount'])(
    'cancels stale expansion on %s, retaining the original page for local cancellation', async changeKind => {
      await full();
      let finish!: (data: unknown) => void;
      find.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
      await click('.search-more button');
      expect(more().textContent).toContain('Cancel');
      expect(titles()).toHaveLength(50);
      if (changeKind === 'hidden') await click('.search-hidden-toggle');
      if (changeKind === 'scope') await change(here);
      if (changeKind === 'pending') await show({ ...props, pendingDeletedIds: [hits[2]!.id] });
      if (changeKind === 'escape') await key(more(), 'Escape', {});
      if (changeKind === 'focus') act(() => query().focus());
      if (changeKind === 'cancel') await click('.search-more button');
      if (changeKind === 'unmount') act(() => root.render(null));
      expect(cancellations()).toEqual([{ request: searches()[1].request }]);
      await act(async () => finish(page(100)));
      expect(titles()).toHaveLength(['cancel', 'escape', 'focus'].includes(changeKind) ? 50 : 0);
      expect(searches()).toHaveLength(2);
    },
  );

  it('keeps a successful retry when an earlier cancelled page finishes late', async () => {
    await full();
    let complete!: (data: unknown) => void;
    find.mockImplementationOnce(() => new Promise(resolve => { complete = resolve; }));
    await click('.search-more button');
    await key(more(), 'Escape', {});
    find.mockResolvedValueOnce(page(72));
    await click('.search-more button');
    await act(async () => complete(page(100)));
    expect(titles()).toHaveLength(72);
    expect(searches()[2].request.sequence).toBeGreaterThan(searches()[1].request.sequence);
    expect(cancellations()).toEqual([{ request: searches()[1].request }]);
  });

  it('preserves usable rows on failure, hides details, and returns focus when no extra results exist', async () => {
    await full();
    find.mockRejectedValueOnce(new Error('sensitive server details'));
    await click('.search-more button');
    expect(titles()).toHaveLength(50);
    expect(host.textContent).not.toContain('sensitive server details');
    expect(host.textContent).toContain('Could not load more results');
    expect(document.activeElement).toBe(more());
    find.mockResolvedValueOnce(page(50));
    await click('.search-more button');
    expect(titles()).toHaveLength(50);
    expect(summary()).toContain('checked up to 100');
    expect(more()).toBeNull();
    expect(document.activeElement).toBe(query());
  });
});

describe('server-filtered session pages', () => {
  const ids = (seed: string) => Array.from({ length: 55 }, (_, i) =>
    seed.repeat(8) + '-1111-4111-8111-' + String(i).padStart(12, '0'));
  const archivedBatch = ids('a');
  const hiddenBatch = ids('b');
  const page = {
    hits: [{ ...b!, archived: false }], hidden_count: 55, archived_count: 55,
  };
  const setup = {
    initialQuery: 'needle', initialWorkspace: other, pinnedIds: [b!.id],
    archivedIds: archivedBatch, hiddenIds: hiddenBatch,
    pendingDeletedIds: [a!.id], hiddenEmptyIds: [a!.id, hidden!.id],
  };
  const toggle = '.search-archived-toggle:not(.search-hidden-toggle)';

  it('keeps App search usable with old preference IDs without changing the saved overlay', async () => {
    const old = {
      pinned: ['old-pin', b!.id], archived: ['old-archive', archived!.id], hidden: ['old-hidden', hidden!.id],
      unread: [], muted: [],
    };
    localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify(old));
    await act(async () => root.render(createElement(App)));
    await key(window, 'F', { ctrlKey: true, shiftKey: true, code: 'KeyF' });
    await act(async () => {
      const field = query();
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(field, 'needle');
      field.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await settle();
    expect(searchCalls()).toEqual([{ query: 'needle', limit: SEARCH_RESULT_LIMIT }]);
    expect(searches()[0].visibility).toEqual({
      pinned: [b!.id], archived: [archived!.id], hidden: [hidden!.id], omitted: [],
      showHidden: false, showArchived: false,
    });
    expect(titles()).toEqual(['Away', 'Here']);
    expect(JSON.parse(localStorage.getItem(SESSION_STATE_STORAGE_KEY)!)).toEqual(old);
  });

  it('sends the exact eligible sets, shows a hit beyond the first 50, and labels database-only archives', async () => {
    find.mockResolvedValueOnce(page);
    await show(setup);
    await settle();
    expect(titles()).toEqual(['Away']);
    expect(document.querySelector('.search-hidden-toggle')?.textContent).toContain('(55)');
    expect(document.querySelector(toggle)?.textContent).toContain('(55)');
    expect(searches()[0].visibility).toEqual({
      archived: archivedBatch, hidden: hiddenBatch, pinned: [b!.id], omitted: [a!.id, hidden!.id],
      showArchived: false, showHidden: false,
    });
    expect(searchCalls()).toEqual([{ query: 'needle', limit: SEARCH_RESULT_LIMIT, workspace: other }]);
    await show({ ...setup, archivedIds: archivedBatch.slice().reverse() });
    await settle();
    expect(searches()).toHaveLength(1);
    find.mockResolvedValueOnce({ ...page, hits: [{ ...archived!, archived: true }] });
    await click(toggle);
    expect(titles()).toEqual([]);
    await settle();
    expect(searches()[1].visibility).toEqual({ ...searches()[0].visibility, showArchived: true });
    expect(titles()).toEqual(['Archived chat']);
    expect(document.querySelector('button[aria-label="Unarchive Archived chat"]')).not.toBeNull();
    expect(document.querySelector('.session-result-row')?.getAttribute('aria-label')).toContain('Archived');
  });

  it('cancels and discards stale filtered pages when the pending, empty, hidden or pinned overlay changes', async () => {
    let finish!: (result: unknown) => void;
    find.mockImplementationOnce(() => new Promise((resolve) => { finish = resolve; }));
    await show(setup);
    await settle();
    const next = { ...setup, pendingDeletedIds: [b!.id], hiddenEmptyIds: [], hiddenIds: [b!.id], pinnedIds: [] };
    await show(next);
    expect(cancellations()).toEqual([{ request: searches()[0].request }]);
    find.mockResolvedValueOnce({ hits: [], archived_count: 0, hidden_count: 0 });
    await settle();
    expect(searches()[1].visibility).toEqual({
      ...searches()[0].visibility, hidden: [b!.id], omitted: [b!.id], pinned: [],
    });
    await act(async () => finish(page));
    expect(titles()).toEqual([]);
    expect(document.querySelector(toggle)?.textContent).toContain('(0)');
    expect(document.querySelector('.search-hidden-toggle')?.textContent).toContain('(0)');
    expect(document.body.textContent).not.toContain('A match');
    find.mockResolvedValueOnce(page);
    await show(setup);
    await settle();
    expect(titles()).toEqual(['Away']);
    expect(searches()).toHaveLength(3);
    expect(searches()[2].request.sequence).toBeGreaterThan(searches()[1].request.sequence);
  });

  it('never renders disallowed rows or falls back to an unfiltered request after a bad response', async () => {
    find.mockResolvedValueOnce({ ...page, hits: [{ ...hidden!, archived: false }] });
    await show(setup);
    await settle();
    expect(document.querySelector('.search-error')).not.toBeNull();
    expect(document.body.textContent).not.toMatch(/Hidden chat|A match/);
    expect(searches()).toHaveLength(1);
    expect(searches()[0].visibility.omitted).toContain(hidden!.id);
    await show({ ...setup, hiddenIds: ['invalid'] });
    await settle();
    expect(searches()).toHaveLength(1);
    expect(document.querySelector('.search-error')?.textContent).toContain('filters');
    find.mockRejectedValueOnce(new Error('Please refresh'));
    await show(setup);
    await settle();
    expect(searches()).toHaveLength(2);
    expect(searches()[1].visibility).toEqual(searches()[0].visibility);
    expect(document.querySelector('.search-error')?.textContent).toContain('Please refresh');
  });
});

describe('searching later groups of chats', () => {
  const props = { initialWorkspace: other, initialQuery: 'match', pinnedIds: [b!.id] };
  const older = { kind: 'older', cursor: 'a'.repeat(36) };
  const next = '[data-search-page=next]';
  const previous = '[data-search-page=previous]';
  const restart = '[data-search-page=restart]';
  const summary = () => document.querySelector('.search-summary')!.textContent;
  const batch = (offset: number, count: number) => ({
    hits: Array.from({ length: count }, (_, index) => ({
      ...b!, id: '72000000-1111-4111-8111-' + String(offset + index).padStart(12, '0'),
      title: 'Search result ' + (offset + index), archived: false,
    })),
    hidden_count: 0, archived_count: 0,
  });
  async function initial(count = 0) {
    find.mockResolvedValueOnce({ ...batch(1, count), next: older });
    await show(props);
    await settle();
    expect(document.querySelector(next)?.textContent).toBe('Search older chats');
  }

  it('keeps a way forward from an empty scan and reloads the first group on return', async () => {
    await initial();
    expect(titles()).toEqual([]);
    expect(host.textContent).toContain('No matches on this page');
    expect(summary()).toContain('older chats available');
    find.mockResolvedValueOnce({ ...batch(51, 1), partial: true });
    await click(next);
    expect(titles()).toEqual(['Search result 51']);
    const [first, second] = searches();
    expect(second).toEqual({
      ...first, limit: 100, visibility: { ...first.visibility, cursor: older.cursor },
      request: { consumer: first.request.consumer, sequence: first.request.sequence + 1 },
    });
    expect(document.querySelector(next)).toBeNull();
    expect(document.activeElement?.querySelector('.session-result-title')?.textContent).toBe('Search result 51');
    expect(summary()).toContain('page 2');
    expect(summary()).toContain('long chat');
    expect(summary()).not.toContain('older chats');
    find.mockResolvedValueOnce({ ...batch(2, 2), next: older });
    await click(previous);
    expect(searches()[2].visibility).toEqual(first.visibility);
    expect(titles()).toEqual(['Search result 2', 'Search result 3']);
    expect(document.querySelector(previous)).toBeNull();
    expect(summary()).not.toContain('long chat');
    expect(query().value).toBe('match');
    expect(scope().value).toBe(other);
    expect(cancellations()).toHaveLength(0);
  });

  it('uses the latest expanded position, then pages within a batch before searching older chats', async () => {
    const matches = { kind: 'matches', cursor: 'b'.repeat(36) };
    find.mockResolvedValueOnce({ ...batch(1, 50), next: matches });
    await show(props);
    await settle();
    const expanded = { ...matches, cursor: 'c'.repeat(36) };
    find.mockResolvedValueOnce({ ...batch(1, 100), next: expanded });
    await click('[data-search-page=expand]');
    expect(titles()).toHaveLength(100);
    expect(document.querySelector(next)?.textContent).toBe('Next matches');
    expect(searches()[1].visibility.cursor).toBeUndefined();
    find.mockResolvedValueOnce({ ...batch(101, 5), next: older });
    await click(next);
    expect(searches()[2].visibility.cursor).toBe(expanded.cursor);
    expect(titles()).toHaveLength(5);
    expect(titles()[0]).toBe('Search result 101');
    find.mockResolvedValueOnce(batch(200, 1));
    await click(next);
    expect(searches()[3].visibility.cursor).toBe(older.cursor);
    expect(titles()).toEqual(['Search result 200']);
    expect(document.querySelector(restart)).not.toBeNull();
    find.mockResolvedValueOnce({ ...batch(101, 5), next: older });
    await click(previous);
    expect(searches()[4].visibility.cursor).toBe(expanded.cursor);
    expect(titles()).toHaveLength(5);
    expect(summary()).toContain('page 2');
  });

  it('retains the current batch on a repeated owner or error and restarts without any position', async () => {
    await initial(1);
    find.mockResolvedValueOnce(batch(1, 1));
    await click(next);
    expect(host.textContent).toContain('Could not load more results');
    expect(titles()).toEqual(['Search result 1']);
    find.mockRejectedValueOnce(new Error('private stale history'));
    await click(next);
    expect(host.textContent).not.toContain('private stale history');
    expect(titles()).toEqual(['Search result 1']);
    find.mockResolvedValueOnce(batch(33, 1));
    const staleButton = document.querySelector<HTMLButtonElement>(next)!;
    await click(restart);
    expect(document.querySelector(next)).toBeNull();
    expect(staleButton.isConnected).toBe(false);
    await act(async () => staleButton.click());
    expect(searches()).toHaveLength(3);
    await settle();
    expect(titles()).toEqual(['Search result 33']);
    expect(searches()[3].visibility.cursor).toBeUndefined();
    expect(searches()[3].limit).toBe(50);
    expect(document.activeElement).toBe(query());
  });

  it.each(['blur','cancel','filters','workspace','escape','pending'])(
    'drops late pages on %s, without mixing results', async kind => {
      await initial(1);
      let deliver!: (data: unknown) => void;
      find.mockImplementationOnce(() => new Promise(resolve => { deliver = resolve; }));
      await click(next);
      expect(document.querySelector(next)?.textContent).toContain('Cancel');
      if (kind === 'blur') act(() => query().focus());
      if (kind === 'cancel') await click(next);
      if (kind === 'filters') await click('.search-hidden-toggle');
      if (kind === 'workspace') await change(here);
      if (kind === 'escape') await key(document.querySelector(next)!, 'Escape', {});
      if (kind === 'pending') await show({ ...props, pendingSessionId: b!.id });
      expect(cancellations()).toEqual([{ request: searches()[1].request }]);
      await act(async () => deliver(batch(51, 1)));
      expect(titles()).not.toContain('Search result 51');
      expect(searches()).toHaveLength(2);
    },
  );
});
