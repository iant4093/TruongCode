// @vitest-environment jsdom
import { act, createElement, type ComponentProps } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import { CommandPalette } from '../components/CommandPalette';
import type { SessionSearchHit } from '../contract';
import { setFieldValue } from '../lib/fieldEdit';
import { SEARCH_DEBOUNCE_MS, SEARCH_RESULT_LIMIT } from '../lib/search';
import { PREFS_STORAGE_KEY } from '../lib/preferences';
import { SESSION_STATE_STORAGE_KEY } from '../lib/sessionState';
import {
  assistantMessage, MESSAGE_ID, MESSAGE_ID_2, NOW, SESSION_ID_2, session, snapshot, textPart, userMessage,
} from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));

const here = 'C:/work/river';
const current = session({ title: 'In progress' });
const saved = { ...session({ id: SESSION_ID_2, title: 'A saved chat' }), workspace_path: here };
const overview = { workspace_path: here, sessions: [saved],
  projects: [{ path: here, name: 'river', session_count: 2, updated_at: NOW }] };
const inventory = {
  board: { workspacePath: here, sessions: [current, saved], activeSession: current },
  source: overview, archived: [], hidden: [], pending: [], loading: false, error: false,
};
const match: SessionSearchHit & { archived: boolean } = {
  ...saved, archived: false, match_count: 2, title_matches: 0, message_matches: 2, tool_matches: 0, score: 20,
  snippets: [
    { source: 'message', message_id: MESSAGE_ID, text: 'First riverstone', highlights: [{ start: 6, end: 16 }] },
    { source: 'message', message_id: MESSAGE_ID_2, text: 'Next riverstone', highlights: [{ start: 5, end: 15 }] },
  ],
};
const page = (hits = [match]) => ({ hits, archived_count: 0, hidden_count: 0 });
const prompt = userMessage(MESSAGE_ID, 'First riverstone', NOW, saved.id);
const reply = assistantMessage(MESSAGE_ID_2, [textPart('Next **riverstone**')], NOW + 1, saved.id);
const opened = snapshot({ workspace_path: here, session: saved, sessions: [current, saved], messages: [prompt, reply] });
const search = vi.fn<() => Promise<unknown>>();
const load = vi.fn<() => Promise<unknown>>();
const pick = vi.fn();
const rows = () => [...host.querySelectorAll<HTMLElement>('.palette-message-row')];
const active = () => host.querySelector<HTMLElement>('.palette-row.is-active');
const input = () => host.querySelector<HTMLInputElement>('.palette-search-input')!;
const status = () => host.querySelector('[data-find-status]')?.textContent;
const calls = (cmd: string) => invoke.mock.calls.filter(([name]) => name === cmd).map(([, args]) => args);
const key = (key: string, extra: KeyboardEventInit = {}) => act(async () => {
  (document.activeElement ?? window).dispatchEvent(new KeyboardEvent('keydown', {
    key, bubbles: true, cancelable: true, ...extra,
  }));
});
const type = (value: string) => act(async () => setFieldValue(input(), value, value.length));
const flush = () => act(async () => { await vi.advanceTimersByTimeAsync(SEARCH_DEBOUNCE_MS + 80); });
const render = (options: Partial<ComponentProps<typeof CommandPalette>> = {}) => act(async () => {
  root.render(createElement(CommandPalette, {
    inventory, mode: 'quick', sessions: [saved], workspacePath: here, commands: [], searchFiles: async () => [],
    onOpenFile: vi.fn(), onCommand: vi.fn(), onDismiss: vi.fn(), onOpenSession: vi.fn(), onOpenMessage: pick,
    ...options,
  }));
});
async function open() {
  await act(async () => root.render(createElement(App)));
  await key('o', { ctrlKey: true, code: 'KeyO' });
  await type('riverstone');
  await flush();
  expect(rows()).toHaveLength(2);
}

let host: HTMLDivElement;
let root: Root;
const scroll = Element.prototype.scrollIntoView;
const scrollTo = Element.prototype.scrollTo;
beforeEach(() => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'requestAnimationFrame', 'cancelAnimationFrame'] });
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  Element.prototype.scrollTo = vi.fn();
  localStorage.clear();
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  pick.mockReset();
  load.mockReset().mockResolvedValue(opened);
  search.mockReset().mockResolvedValue(page());
  invoke.mockReset().mockImplementation(async (name) => {
    switch (name) {
      case 'bootstrap': return snapshot({ workspace_path: here, session: current, sessions: [current, saved] });
      case 'get_home_overview': return overview;
      case 'list_projects': return overview.projects;
      case 'get_session_archives': return {};
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'search_workspace_files': case 'list_empty_sessions': case 'prune_empty_sessions':
      case 'pending_questions': case 'pending_secret_requests': return [];
      case 'search_sessions': return search();
      case 'cancel_session_search': case 'cancel_workspace_file_search': return null;
      case 'open_session_anywhere': return load();
      default: throw new Error('Unexpected native command ' + name);
    }
  });
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  localStorage.clear();
  Element.prototype.scrollIntoView = scroll;
  Element.prototype.scrollTo = scrollTo;
  vi.useRealTimers();
  vi.unstubAllGlobals();
  expect(invoke.mock.calls.filter(([name]) => ['new_session', 'send_prompt', 'cancel_turn', 'open_workspace',
    'read_workspace_file', 'load_session', 'reply_permission'].includes(name))).toEqual([]);
});

it.each(['ordinary', 'busy', 'outside Home', 'foreign', 'changed'])(
  'opens a title match only for its displayed project and creation time (%s)', async scenario => {
    const base = invoke.getMockImplementation()!;
    const foreign = scenario === 'foreign';
    const busy = scenario === 'busy';
    const workspace = foreign ? 'D:/other/river' : here;
    const target = { ...saved, workspace_path: workspace };
    const projects = foreign ? [...overview.projects, { ...overview.projects[0], path: workspace }] : overview.projects;
    const session = scenario === 'changed' ? { ...saved, created_at: saved.created_at + 1 } : saved;
    invoke.mockImplementation(async (command, ...args) => {
      if (command === 'bootstrap') return snapshot({
        workspace_path: here, session: current, sessions: foreign ? [current] : [current, session],
        busy, running_session_id: busy ? current.id : null, running_session_ids: busy ? [current.id] : [],
      });
      if (command === 'list_projects') return projects;
      if (command === 'get_home_overview') return { ...overview, projects,
        sessions: scenario === 'outside Home' ? [] : [target],
      };
      return base(command, ...args);
    });
    load.mockResolvedValue({ ...opened, workspace_path: workspace, session: target, sessions: [target] });
    await act(async () => root.render(createElement(App)));
    await key('o', { ctrlKey: true, code: 'KeyO' });
    await type(saved.title);
    expect(active()?.textContent).toContain(saved.title);
    await key('Enter', { repeat: true });
    expect(load).not.toHaveBeenCalled();
    await key('Enter');
    expect(calls('open_session_anywhere')).toEqual(scenario === 'changed' ? [] : [{
      sessionId: target.id, expectedWorkspace: workspace, expectedCreatedAt: target.created_at,
    }]);
    expect(host.querySelector('.find-input')).toBeNull();
  },
);

it.each(['visible', 'hidden', 'archived'])('rechecks the %s title pick after a pending deletion settles', async state => {
  const extra = session({ id: '30000000-1111-4111-8111-111111111111', title: 'Delete this chat' });
  const initial = snapshot({ workspace_path: here, session: current, sessions: [current, saved, extra] });
  const base = invoke.getMockImplementation()!;
  let finish!: () => void;
  invoke.mockImplementation(async (command, ...args) => {
    if (command === 'bootstrap') return initial;
    if (command === 'prepare_session_delete') return 'review';
    if (command === 'delete_session') return new Promise(resolve => {
      finish = () => resolve({ ...initial, sessions: [current, saved] });
    });
    return base(command, ...args);
  });
  await act(async () => root.render(createElement(App)));
  const click = (selector: string) => act(async () => document.querySelector<HTMLButtonElement>(selector)!.click());
  await click('.session-row-wrap[data-session-id="' + extra.id + '"] .session-row-actions');
  await click('[data-session-action="delete"]');
  await click('.delete-dialog .button-danger');
  expect(host.querySelector('[aria-label="Undo delete session"]')).not.toBeNull();
  await key('o', { ctrlKey: true, code: 'KeyO' });
  await type(saved.title);
  expect(active()?.textContent).toContain(saved.title);
  await key('Enter');
  expect(finish).toBeTypeOf('function');
  expect(load).not.toHaveBeenCalled();
  if (state !== 'visible') localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ [state]: [saved.id] }));
  await act(async () => finish());
  expect(calls('open_session_anywhere')).toEqual(state === 'visible' ? [{
    sessionId: saved.id, expectedWorkspace: here, expectedCreatedAt: saved.created_at,
  }] : []);
});

it('opens the exact saved reply, ignores held Enter and returns to the same result with fresh checks', async () => {
  await open();
  expect(active()).toBe(rows()[0]);
  expect(rows().map((row) => row.querySelector('mark')?.textContent)).toEqual(['riverstone', 'riverstone']);
  await key('ArrowDown');
  expect(active()).toBe(rows()[1]);
  await key('Enter', { repeat: true });
  expect(load).not.toHaveBeenCalled();
  await key('Enter');
  expect(calls('open_session_anywhere')).toEqual([{
    sessionId: saved.id, expectedWorkspace: here, expectedCreatedAt: saved.created_at,
  }]);
  expect(document.activeElement).toBe(host.querySelector('.find-input'));
  expect(status()).toBe('2 of 2');
  await key('Enter', { repeat: true });
  expect(status()).toBe('2 of 2');
  const back = host.querySelector<HTMLButtonElement>('[aria-label="Return to Quick switcher"]')!;
  await key('Tab', { shiftKey: true });
  expect(document.activeElement).toBe(back);
  search.mockResolvedValue(page([{ ...match, snippets: [...match.snippets].reverse() }]));
  await act(async () => back.click());
  expect(document.activeElement).toBe(input());
  expect(input().value).toBe('riverstone');
  expect(rows()).toEqual([]);
  await flush();
  expect(search).toHaveBeenCalledTimes(2);
  expect(active()).toBe(rows()[0]);
  expect(active()?.textContent).toContain('Next riverstone');
  await key('Escape');
  expect(input()).toBeNull();
  expect(Object.values(localStorage).join('')).not.toContain('riverstone');
});

it.each(['changed chat', 'missing message', 'hidden during open'])('discards the jump for %s', async (change) => {
  let resolve!: (v: unknown) => void;
  load.mockImplementation(() => new Promise((done) => { resolve = done; }));
  await open();
  await act(async () => rows()[1]!.click());
  if (change === 'hidden during open') localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ hidden: [saved.id] }));
  await act(async () => resolve(change === 'changed chat' ? { ...opened, session: { ...saved, created_at: NOW } } :
    change === 'missing message' ? { ...opened, messages: [prompt] } : opened));
  expect(load).toHaveBeenCalledTimes(1);
  expect(host.querySelector('.find-bar')).toBeNull();
});

it('checks live filters and keyboard choice, including silent changes before click and storage events', async () => {
  const hidden = 'cccccccc-cccc-4ccc-8ccc-cccccccccccc';
  const archived = 'dddddddd-dddd-4ddd-8ddd-dddddddddddd';
  const pending = 'eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee';
  localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ hidden: [hidden], archived: [archived] }));
  await render({ inventory: { ...inventory, hidden: [current.id], pending: [pending] }, pinnedIds: [saved.id] });
  await type('  riverstone ');
  expect(search).not.toHaveBeenCalled();
  await flush();
  expect(calls('search_sessions')).toEqual([{
    workspace: here, query: 'riverstone', limit: SEARCH_RESULT_LIMIT,
    request: { consumer: expect.stringMatching(/^[a-f0-9-]{36}$/), sequence: expect.any(Number) },
    visibility: { hidden: [hidden], archived: [archived], pinned: [saved.id], omitted: [current.id, pending],
      showArchived: false, showHidden: false },
  }]);
  await key('ArrowDown');
  await act(async () => {
    rows()[1]!.dispatchEvent(new MouseEvent('click', { bubbles: true, ctrlKey: true, cancelable: true }));
  });
  expect(pick).not.toHaveBeenCalled();
  await key('Enter');
  expect(pick).toHaveBeenCalledExactlyOnceWith({
    sessionId: saved.id, workspace: here, createdAt: saved.created_at, messageId: MESSAGE_ID_2, query: 'riverstone',
  }, overview);
  localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ hidden: [saved.id] }));
  await act(async () => rows()[1]!.click());
  expect(pick).toHaveBeenCalledTimes(1);
  expect(rows()).toHaveLength(0);
  await act(async () => { window.dispatchEvent(new StorageEvent('storage', { key: SESSION_STATE_STORAGE_KEY })); });
  expect(rows()).toHaveLength(0);
  await flush();
  // Reject even a host response that ignores the new exclusion.
  expect(rows()).toHaveLength(0);
  await key('Enter');
  expect(pick).toHaveBeenCalledTimes(1);
});

it('runs only for ordinary unprefixed All text in a verified project and suppresses IME', async () => {
  await render();
  for (const q of [' ', '🦀', '🦀'.repeat(201), '> riverstone', '@session:' + saved.id, saved.id,
    'riverstone.ts:4:2', 'riverstone.ts#L20', 'project:', 'riverstone Project:missing', 'project:river riverstone']) {
    await type(q);
    await flush();
  }
  await act(async () => { input().dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
  await type('riverstone');
  await flush();
  await key('Enter', { isComposing: true });
  expect(search).not.toHaveBeenCalled();
  await act(async () => { input().dispatchEvent(new CompositionEvent('compositionend', { bubbles: true })); });
  await flush();
  expect(rows()).toHaveLength(2);
  for (const id of ['sessions', 'projects', 'commands', 'archived']) {
    await act(async () => host.querySelector<HTMLButtonElement>('#quick-switch-' + id)!.click());
    await flush();
    expect(rows()).toHaveLength(0);
  }
  expect(search).toHaveBeenCalledTimes(1);
  expect(pick).not.toHaveBeenCalled();
});

it('withdraws outstanding file and message results when project scoping starts and does not search across projects', async () => {
  let resume!: (value: unknown) => void;
  search.mockImplementationOnce(() => new Promise((resolve) => { resume = resolve; }));
  const searchFiles = vi.fn(async () => [{ name: 'a.ts', path: 'a.ts', dir: '' }]);
  const target = { path: 'D:/work/marsh', name: 'Marsh', session_count: 1, updated_at: NOW };
  const remote = { ...saved, id: '10000000-9999-4999-8999-999999999999', workspace_path: target.path, title: 'riverstone' };
  const source = { ...overview, projects: [...overview.projects, target], sessions: [saved, remote] };
  const choose = vi.fn();
  await render({
    inventory: { ...inventory, source }, projects: source.projects.map((p) => ({
      path: p.path, name: p.name, isCurrent: p.path === here, sessionCount: p.session_count, updatedAt: p.updated_at,
    })), onPickProjectChat: choose, searchFiles,
  });
  await type('riverstone');
  await flush();
  expect(active()?.textContent).toContain('a.ts');
  await type('riverstone project:marsh');
  await flush();
  await key('Enter');
  await flush();
  await act(async () => resume(page()));
  expect(input().value).toBe('riverstone');
  expect(calls('cancel_session_search')).toEqual([{ request: calls('search_sessions')[0].request }]);
  expect(rows()).toHaveLength(0);
  expect(host.querySelector('.palette-file-row')).toBeNull();
  expect(searchFiles).toHaveBeenCalledOnce();
  expect(search).toHaveBeenCalledOnce();
  await key('Enter');
  expect(choose).toHaveBeenCalledWith(remote, source);
  expect(pick).not.toHaveBeenCalled();
});

it('labels matching message titles by distinct chat, leaving repeated excerpts from one chat alone', async () => {
  const other = { ...match, id: current.id, title: saved.title };
  const records = [saved, other];
  const source = { ...overview, sessions: records };
  const scope = { ...inventory, source, board: { ...inventory.board, sessions: records, activeSession: other } };
  search.mockResolvedValue(page([match, other]));
  await render({ inventory: scope, sessions: records });
  await type('riverstone');
  await flush();
  const ids = () => rows().map(el => el.querySelector('.palette-session-id')?.textContent);
  expect(ids()).toEqual(['#22222222', '#22222222', '#11111111', '#11111111']);
  expect(rows()[2]?.getAttribute('aria-label')).toContain('First riverstone');
  expect(rows()[2]?.getAttribute('aria-label')).toContain('#11111111');
  expect(rows()[2]?.textContent).not.toContain(here);
  expect(active()).toBe(rows()[0]);
  await key('ArrowDown');
  expect(active()).toBe(rows()[1]);
  await key('ArrowUp');
  expect(active()).toBe(rows()[0]);
  await key('Enter');
  expect(pick).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
    sessionId: saved.id, messageId: MESSAGE_ID,
  }), source);
  search.mockResolvedValue(page());
  await type('riverstones');
  await flush();
  expect(ids()).toEqual([undefined, undefined]);
});

it.each(['keyboard', 'pointer', 'scroll', 'untouched'])('keeps late files below a reviewed message (%s)', async action => {
  const files = Array.from({ length: 8 }, (_, index) => ({
    name: index + '.ts', path: 'src/' + index + '.ts', dir: 'src',
  }));
  let resolve!: (rows: typeof files) => void;
  const pending = new Promise<typeof files>(done => { resolve = done; });
  const openFile = vi.fn();
  await render({ searchFiles: () => pending, onOpenFile: openFile });
  await type('riverstone');
  await flush();
  const row = rows()[0]!;
  expect(active()).toBeNull();
  if (action === 'pointer') {
    act(() => { row.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true, button: 0 })); });
  } else if (action !== 'untouched') {
    await key('ArrowDown');
    expect(active()).toBe(row);
    if (action === 'scroll') {
      const list = row.closest('[role=listbox]')!;
      vi.spyOn(row, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, -60, 180, 50));
      act(() => { list.dispatchEvent(new Event('scroll')); });
      expect(active()).toBeNull();
    }
  }
  const scrolls = vi.mocked(Element.prototype.scrollIntoView).mock.calls.length;
  await act(async () => resolve(files));
  const first = host.querySelector('.palette-row');
  expect(host.querySelectorAll('.palette-file-row')).toHaveLength(8);
  if (action === 'untouched') {
    expect(first?.getAttribute('data-path')).toBe(files[0].path);
    expect(active()).toBe(first);
    return;
  }
  expect(first).toBe(row);
  expect(Element.prototype.scrollIntoView).toHaveBeenCalledTimes(scrolls);
  if (action === 'scroll') {
    await key('Enter');
    expect(active()).toBeNull();
    expect(pick).not.toHaveBeenCalled();
  } else {
    if (action === 'pointer') act(() => row.click());
    else await key('Enter');
    expect(pick).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ messageId: MESSAGE_ID }), overview);
  }
  expect(openFile).not.toHaveBeenCalled();
});

it('allocates a single consumer only at dispatch when randomUUID is absent', async () => {
  const fill = vi.fn((bytes: Uint8Array) => bytes.fill(0x42));
  vi.stubGlobal('crypto', { getRandomValues: fill });
  await render();
  await type('never dispatched');
  await type(' ');
  await flush();
  expect(fill).not.toHaveBeenCalled();
  await type('riverstone');
  await flush();
  await type('stone');
  await flush();
  expect(fill).toHaveBeenCalledOnce();
  expect(calls('search_sessions').map(({ request }) => request)).toEqual([1, 2].map((sequence) => ({
    sequence, consumer: '42424242-4242-4242-8242-424242424242',
  })));
});

it('cancels only the current consumer, ignores late hits and preserves a deliberate file selection', async () => {
  let resume!: (value: unknown) => void;
  search.mockImplementationOnce(() => new Promise((resolve) => { resume = resolve; }));
  let fresh!: (value: unknown) => void;
  search.mockImplementationOnce(() => new Promise((resolve) => { fresh = resolve; }));
  const file = vi.fn();
  await render({ onOpenFile: file, searchFiles: async () => ['a', 'b'].map((p) => ({
    name: p + '.ts', path: p + '.ts', dir: '',
  })) });
  await type('old riverstone');
  await flush();
  await type('riverstone');
  await flush();
  const [first, next] = calls('search_sessions');
  expect(first.request.consumer).toBe(next.request.consumer);
  expect(next.request.sequence).toBeGreaterThan(first.request.sequence);
  expect(calls('cancel_session_search')).toEqual([{ request: first.request }]);
  await key('ArrowDown');
  expect(active()?.textContent).toContain('b.ts');
  await act(async () => fresh(page()));
  expect(rows()).toHaveLength(2);
  await act(async () => resume(page([])));
  expect(rows()).toHaveLength(2);
  await key('Enter');
  expect(file).toHaveBeenCalledExactlyOnceWith('b.ts');
  expect(pick).not.toHaveBeenCalled();
});

it('withdraws the exact outstanding request when a project is replaced or the menu closes', async () => {
  let resume!: (value: unknown) => void;
  search.mockImplementation(() => new Promise((resolve) => { resume = resolve; }));
  await render();
  await type('riverstone');
  await flush();
  await render({ workspacePath: '/elsewhere' });
  expect(calls('cancel_session_search')).toEqual([{ request: calls('search_sessions')[0].request }]);
  await act(async () => resume(page()));
  await flush();
  expect(search).toHaveBeenCalledTimes(1);
  expect(rows()).toHaveLength(0);
  await render();
  await flush();
  await act(async () => root.render(null));
  expect(calls('cancel_session_search')).toHaveLength(2);
  await act(async () => resume(page()));
  expect(rows()).toHaveLength(0);
});

it('shows neither unfiltered results nor foreign, stale, hidden, malformed, tool or summary text', async () => {
  await render();
  const first = match.snippets[0]!;
  const forbidden = [
    [match],
    page([{ ...match, workspace_path: '/other' }]),
    page([{ ...match, created_at: 1 }]),
    page([{ ...match, updated_at: 1 }]),
    page([{ ...match, id: MESSAGE_ID }]),
    page([{ ...match, parent_id: current.id }]),
    page([{ ...match, archived: true }]),
    page([{ ...match, title_matches: 1 }]),
    page([{ ...match, snippets: [{ ...first, source: 'tool' }] }]),
    page([{ ...match, snippets: [{ ...first, message_id: undefined }] }]),
    page([{ ...match, snippets: [{ ...first, text: 'First riverstone'.repeat(16) }] }]),
    page([match, match]),
  ];
  for (const [index, invalid] of forbidden.entries()) {
    search.mockResolvedValueOnce(invalid);
    await type('riverstone' + index);
    await flush();
    expect(rows()).toEqual([]);
    expect(host.textContent).not.toContain('First riverstone');
  }
  expect(search).toHaveBeenCalledTimes(forbidden.length);
});

it('bounds live results, renders excerpts as text and never transfers a pick to another owner', async () => {
  const hits = Array.from({ length: 12 }, (_, i) => ({
    ...match, id: String(70000000 + i) + '-1111-4111-8111-111111111111', title: 'Saved ' + i,
    snippets: [{ ...match.snippets[0]!, text: '<b>🦀 riverstone</b>', highlights: [{ start: 6, end: 16 }] }],
  }));
  const options = (rows: typeof hits) => ({
    sessions: rows, inventory: { ...inventory, board: { ...inventory.board, sessions: rows },
      source: { ...overview, sessions: rows } },
  });
  search.mockResolvedValue(page(hits));
  await render(options(hits));
  await type('riverstone');
  await flush();
  expect(rows()).toHaveLength(8);
  expect(rows()[0]!.querySelector('b')).toBeNull();
  expect(rows()[0]!.textContent).toContain('<b>🦀 riverstone</b>');
  await key('ArrowDown');
  expect(active()).toBe(rows()[1]);
  const newer = hits.map((hit) => ({ ...hit, created_at: NOW + 1 }));
  search.mockResolvedValue(page(newer));
  await render(options(newer));
  await flush();
  expect(rows()).toHaveLength(8);
  expect(active()).toBeNull();
  await key('Enter');
  expect(pick).not.toHaveBeenCalled();
});

it('honors saved session match shortcuts while Find is open, including previews and unbound keys', async () => {
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
    findPreviews: true,
    keymapOverrides: { findNext: ['F3', 'F7'], findPrevious: [] },
  }));
  await open();
  await key('Enter');
  expect(status()).toBe('1 of 2');
  const query = host.querySelector<HTMLInputElement>('.find-input')!;
  expect(document.activeElement).toBe(query);
  const next = host.querySelector<HTMLButtonElement>('[aria-label="Next match"]')!;
  const prev = host.querySelector<HTMLButtonElement>('[aria-label="Previous match"]')!;
  expect(next.title).toBe('Next match (F3 / F7 / Enter)');
  expect(next.getAttribute('aria-keyshortcuts')).toBe('F3 F7');
  expect(prev.title).toBe('Previous match (Shift+Enter)');
  expect(prev.hasAttribute('aria-keyshortcuts')).toBe(false);
  await key('g', { ctrlKey: true, code: 'KeyG' });
  expect(status()).toBe('1 of 2');
  await key('G', { ctrlKey: true, shiftKey: true, code: 'KeyG' });
  expect(status()).toBe('1 of 2');
  await key('F3', { code: 'F3', isComposing: true });
  expect(status()).toBe('1 of 2');
  await key('ArrowDown');
  expect(query.getAttribute('aria-expanded')).toBe('true');
  await key('F3', { code: 'F3' });
  expect(query.getAttribute('aria-expanded')).toBe('false');
  expect(status()).toBe('2 of 2');
  await key('F7', { code: 'F7' });
  expect(status()).toBe('1 of 2');
  await key('Enter', { shiftKey: true });
  expect(status()).toBe('2 of 2');
  await key('Escape');
  expect(host.querySelector('.find-input')).toBeNull();
  await key('F3', { code: 'F3' });
  expect(host.querySelector('.find-input')).toBeNull();
});
