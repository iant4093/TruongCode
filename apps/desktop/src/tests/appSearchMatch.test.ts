// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { SessionSearchHit, WorkspaceSnapshot } from '../contract';
import { setFieldValue } from '../lib/fieldEdit';
import { SEARCH_DEBOUNCE_MS } from '../lib/search';
import { SESSION_STATE_STORAGE_KEY } from '../lib/sessionState';
import {
  assistantMessage, MESSAGE_ID, MESSAGE_ID_2, NOW, SESSION_ID, SESSION_ID_2, session, snapshot, textPart, userMessage,
} from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));

const away = 'C:/work/other';
const chat = session({ id: SESSION_ID_2, title: 'A saved chat' });
const result: SessionSearchHit = {
  ...chat, workspace_path: away, match_count: 2, title_matches: 0, message_matches: 2, tool_matches: 0, score: 20,
  snippets: [
    { source: 'message', message_id: MESSAGE_ID, text: 'First match', highlights: [{ start: 6, end: 11 }] },
    { source: 'message', message_id: MESSAGE_ID_2, text: 'Next match', highlights: [{ start: 5, end: 10 }] },
  ],
};
const prompt = userMessage(MESSAGE_ID, 'First match', NOW, chat.id);
const reply = assistantMessage(MESSAGE_ID_2, [textPart('Next **match**')], NOW + 1, chat.id);
const opened = (changes: Partial<WorkspaceSnapshot> = {}) => snapshot({
  workspace_path: away, session: chat, sessions: [chat], messages: [prompt, reply], ...changes,
});
const one = (selector: string) => document.querySelector<HTMLElement>(selector)!;
const query = () => one('.search-field-input') as HTMLInputElement;
const find = () => one('.find-input') as HTMLInputElement;
const status = () => one('[data-find-status]').textContent;
const row = () => one('.session-result-row');
const chooseReply = () => act(async () => one('.session-result-snippet:nth-child(2) mark').click());
const key = (key: string, init: KeyboardEventInit = {}) => act(async () => {
  (document.activeElement ?? window).dispatchEvent(new KeyboardEvent('keydown', {
    key, bubbles: true, cancelable: true, ...init,
  }));
});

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
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  localStorage.clear();
  Element.prototype.scrollIntoView = scroll;
  Element.prototype.scrollTo = scrollTo;
  vi.useRealTimers();
  vi.unstubAllGlobals();
  expect(invoke.mock.calls.filter(([name]) => ['send_prompt', 'new_session', 'reply_permission'].includes(name))).toEqual([]);
});

async function search(load: () => WorkspaceSnapshot | Promise<WorkspaceSnapshot> = opened, hit: SessionSearchHit | SessionSearchHit[] = result) {
  invoke.mockReset().mockImplementation(async (name) => {
    switch (name) {
      case 'bootstrap': return snapshot({ session: session({ id: SESSION_ID }) });
      case 'get_home_overview': return { workspace_path: '/work/demo', projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_empty_sessions': case 'prune_empty_sessions': case 'list_projects':
      case 'pending_questions': case 'pending_secret_requests': return [];
      case 'search_sessions': return Array.isArray(hit) ? hit : [hit];
      case 'open_session_anywhere': return load();
      default: throw new Error('Unexpected native request ' + name);
    }
  });
  await act(async () => root.render(createElement(App)));
  await key('F', { ctrlKey: true, shiftKey: true, code: 'KeyF' });
  await act(async () => setFieldValue(query(), 'match', 5));
  await act(async () => { await vi.advanceTimersByTimeAsync(SEARCH_DEBOUNCE_MS + 10); });
  expect(row().textContent).toContain(chat.title);
}

it('opens the chosen prompt or reply on the exact project, with normal Find movement and Escape', async () => {
  await search();
  await chooseReply();
  expect(invoke).toHaveBeenCalledWith('open_session_anywhere', {
    sessionId: chat.id, expectedWorkspace: away, expectedCreatedAt: chat.created_at,
  });
  expect(find().value).toBe('match');
  expect(document.activeElement).toBe(find());
  expect(status()).toBe('2 of 2');
  await key('Enter');
  expect(status()).toBe('1 of 2');
  await key('Escape');
  expect(find()).toBeNull();
  expect(one('.workbench-scroll').textContent).toContain('First match');
});

it('resolves keyboard selection to the first snippet and shows folded prompts', async () => {
  const long = userMessage(MESSAGE_ID, 'A long line.\n'.repeat(300) + 'First match', NOW, chat.id);
  await search(() => opened({ messages: [long, reply] }));
  await key('ArrowDown');
  expect(document.activeElement).toBe(row());
  await act(async () => row().click());
  expect(status()).toBe('1 of 2');
  expect(one('.turn-bubble-text').textContent).toContain('First match');
  expect(one('.turn-bubble-text').classList.contains('is-folded')).toBe(false);
});

it('keeps title hits on the regular session-only path', async () => {
  await search(opened, { ...result, title_matches: 1 });
  await act(async () => row().click());
  expect(invoke).toHaveBeenCalledWith('open_session_anywhere', {
    sessionId: chat.id, expectedWorkspace: away, expectedCreatedAt: chat.created_at,
  });
  expect(find()).toBeNull();
});

it.each(['hidden', 'removed', 'ambiguous'])('never moves to an unrelated match when a reply is %s', async (kind) => {
  const edited = assistantMessage(MESSAGE_ID_2, [textPart('[Link](https://example.test/match)')], NOW, chat.id);
  await search(() => opened({ messages: kind === 'removed' ? [prompt] :
    kind === 'hidden' ? [prompt, edited] : [prompt, reply, reply] }));
  await chooseReply();
  expect(find()).toBeNull();
  expect(one('.workbench-scroll').textContent).toContain('First match');
});

it('discards the Find jump if Search changed during a pending open', async () => {
  let complete!: (snapshot: WorkspaceSnapshot) => void;
  await search(() => new Promise((resolve) => { complete = resolve; }));
  await chooseReply();
  await act(async () => setFieldValue(query(), 'replacement', 11));
  await act(async () => complete(opened()));
  expect(find()).toBeNull();
  expect(one('.workbench-scroll').textContent).toContain('First match');
});

it('never searches a replacement session returned under the same ID', async () => {
  await search(() => opened({ session: { ...chat, created_at: NOW + 1 } }));
  await chooseReply();
  expect(find()).toBeNull();
  expect(query().value).toBe('match');
  expect(one('.workbench-scroll')).toBeNull();
});

it('keeps concurrent row activation bound to the first pending load', async () => {
  let complete!: (snapshot: WorkspaceSnapshot) => void;
  await search(() => new Promise((resolve) => { complete = resolve; }), [
    result, { ...result, id: SESSION_ID, title: 'Something else' },
  ]);
  await chooseReply();
  const other = document.querySelectorAll<HTMLButtonElement>('.session-result-row')[1]!;
  await act(async () => other.click());
  expect(invoke.mock.calls.filter(([name]) => name === 'open_session_anywhere')).toHaveLength(1);
  await act(async () => complete(opened()));
  expect(status()).toBe('2 of 2');
  expect(find().value).toBe('match');
});

it('does not foreground or search a modified-click result', async () => {
  await search();
  const metadata = one('.session-result-snippet-text');
  await act(async () => {
    metadata.dispatchEvent(new MouseEvent('click', { ctrlKey: true, bubbles: true, cancelable: true }));
    metadata.dispatchEvent(new MouseEvent('auxclick', { button: 1, bubbles: true, cancelable: true }));
  });
  expect(invoke.mock.calls.filter(([name]) => name === 'open_session_anywhere')).toEqual([]);
  expect(find()).toBeNull();
  expect(query().value).toBe('match');
});

it('withdraws the jump if another window hides this session before delivery', async () => {
  let complete!: (snapshot: WorkspaceSnapshot) => void;
  await search(() => new Promise((resolve) => { complete = resolve; }));
  await chooseReply();
  localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ hidden: [chat.id] }));
  await act(async () => complete(opened()));
  expect(find()).toBeNull();
  expect(one('.workbench-scroll').textContent).toContain('First match');
});

it.each(['hidden', 'archived'])('rejects a newly %s title, snippet and menu before the storage event', async (field) => {
  await search(opened, { ...result, title_matches: 1 });
  localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ [field]: [chat.id.toUpperCase()] }));
  await key('ArrowDown');
  expect(document.activeElement).toBe(row());
  await act(async () => row().click());
  await chooseReply();
  await key('F10', { shiftKey: true });
  expect(one('[role=menu]')).toBeNull();
  expect(invoke.mock.calls.some(([name]) => name === 'open_session_anywhere')).toBe(false);
  expect(query().value).toBe('match');
});

it('checks the displayed query on the actual input before opening a result', async () => {
  await search(opened, { ...result, title_matches: 1 });
  query().value = 'changed';
  await act(async () => row().click());
  await chooseReply();
  expect(invoke.mock.calls.some(([name]) => name === 'open_session_anywhere')).toBe(false);
});

it.each(['project', 'reused', 'duplicate'])('rejects a %s mismatch in a regular title activation', async (change) => {
  const load = () => opened(change === 'project' ? { workspace_path: away + '-changed' } :
    change === 'reused' ? { session: { ...chat, created_at: NOW + 1 } } : { sessions: [chat, chat] });
  await search(load, { ...result, title_matches: 1 });
  await act(async () => row().click());
  expect(invoke).toHaveBeenCalledWith('open_session_anywhere', {
    sessionId: chat.id, expectedWorkspace: away, expectedCreatedAt: chat.created_at,
  });
  expect(query().value).toBe('match');
  expect(one('.workbench-scroll')).toBeNull();
});

it('opens a deliberate transcript hit on a namesake as text, scoped to its real owner', async () => {
  const token = '@session:' + SESSION_ID;
  const linked = userMessage(MESSAGE_ID, 'Referenced ' + token, NOW, chat.id);
  const hits = [result];
  await search(() => opened({ messages: [linked] }), hits);
  hits[0] = {
    ...result, title: token, title_matches: 1, message_matches: 1,
    snippets: [
      { source: 'title', text: token, highlights: [] },
      { source: 'message', message_id: MESSAGE_ID, text: 'Referenced ' + token, highlights: [] },
    ],
  };
  await act(async () => setFieldValue(query(), token, token.length));
  await act(async () => { await vi.advanceTimersByTimeAsync(SEARCH_DEBOUNCE_MS + 10); });
  expect(row().getAttribute('aria-label')).toContain('Text match');
  expect(one('[data-source=title]')).toBeNull();
  expect(one('[data-source=message]').textContent).toContain('Referenced');
  await act(async () => one('[data-source=message]').click());
  expect(invoke).toHaveBeenCalledWith('open_session_anywhere', {
    sessionId: chat.id, expectedWorkspace: away, expectedCreatedAt: chat.created_at,
  });
  expect(one('.workbench-scroll')).not.toBeNull();
});

const byId = () => one('.search-reference button');
const owner = { id: chat.id, workspace_path: away, created_at: chat.created_at };
const lookups = () => invoke.mock.calls.filter(([name]) => name === 'closed_chat_owners');
const opens = () => invoke.mock.calls.filter(([name]) => name === 'open_session_anywhere');
async function searchId(options: {
  value?: string;
  resolve?: () => unknown;
  open?: () => WorkspaceSnapshot;
  hits?: SessionSearchHit[];
} = {}) {
  const local = '/work/demo';
  const projects = [local, away].map((path, i) => ({ path, name: 'Project ' + i, session_count: 220, updated_at: NOW }));
  invoke.mockReset().mockImplementation(async (name) => {
    switch (name) {
      case 'bootstrap': return snapshot({ session: session({ id: SESSION_ID }) });
      case 'get_home_overview': return { workspace_path: local, projects, sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_empty_sessions': case 'prune_empty_sessions': case 'list_projects':
      case 'pending_questions': case 'pending_secret_requests': return [];
      case 'search_sessions': return options.hits ?? [];
      case 'closed_chat_owners': return options.resolve ? options.resolve() : [owner];
      case 'open_session_anywhere': return (options.open ?? opened)();
      default: throw new Error('Unexpected native request ' + name);
    }
  });
  await act(async () => root.render(createElement(App)));
  await key('F', { ctrlKey: true, shiftKey: true, code: 'KeyF' });
  const value = options.value ?? '@session:' + chat.id;
  await act(async () => setFieldValue(query(), value, value.length));
  expect(byId()).toBeNull();
  await act(async () => { await vi.advanceTimersByTimeAsync(SEARCH_DEBOUNCE_MS + 10); });
  expect(lookups()).toEqual([]);
  expect(opens()).toEqual([]);
}

it.each([chat.id, '@session:' + chat.id])('opens only the checked owner after explicit activation of %s', async value => {
  await searchId({ value });
  expect(byId().textContent).toContain('Open chat by ID');
  expect(row()).toBeNull();
  await key('ArrowDown');
  expect(document.activeElement).toBe(byId());
  await key('ArrowUp');
  expect(document.activeElement).toBe(query());
  await act(async () => { byId().dispatchEvent(new MouseEvent('click', { bubbles: true, metaKey: true })); });
  expect(lookups()).toEqual([]);
  await act(async () => byId().click());
  expect(lookups()).toEqual([['closed_chat_owners', { sessionIds: [chat.id] }]]);
  expect(opens()).toEqual([['open_session_anywhere', {
    sessionId: chat.id, expectedWorkspace: away, expectedCreatedAt: chat.created_at,
  }]]);
  expect(one('.workbench-scroll').textContent).toContain('First match');
  expect(find()).toBeNull();
});

it.each(['hidden', 'archived', 'focus', 'visibility', 'project', 'query', 'criteria', 'overlay'])(
  'cancels a pasted ID resolution on a stale %s without opening or retrying', async change => {
    let complete!: (value: unknown) => void;
    await searchId({ resolve: () => new Promise((resolve) => { complete = resolve; }) });
    const action = byId();
    await act(async () => {
      action.click();
      const down = new MouseEvent('mousedown', { button: 0, bubbles: true, cancelable: true });
      action.dispatchEvent(down);
      expect(down.defaultPrevented).toBe(true);
      action.click();
    });
    expect(lookups()).toHaveLength(1);
    expect(action.getAttribute('aria-busy')).toBe('true');
    await act(async () => {
      if (change === 'focus') { query().focus(); action.focus(); }
      if (change === 'visibility') document.dispatchEvent(new Event('visibilitychange'));
      if (change === 'project') (one('.search-project-select') as HTMLSelectElement).value = '/work/demo';
      if (change === 'query') query().value = SESSION_ID;
      if (change === 'criteria') (one('[name=since]') as HTMLInputElement).value = '2025-01-01';
      if (change === 'overlay') host.setAttribute('inert', '');
      if (change === 'hidden' || change === 'archived') {
        localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ [change]: [chat.id] }));
      }
      complete([owner]);
    });
    expect(lookups()).toHaveLength(1);
    expect(opens()).toEqual([]);
    expect(one('.workbench-scroll')).toBeNull();
  },
);

it.each(['missing', 'duplicate', 'mismatch', 'unlisted', 'foreign', 'forged', 'denied'])(
  'does not disclose details for a %s ID and accepts a fresh retry', async failure => {
    await searchId({ resolve: () => {
      if (lookups().length > 1) return [owner];
      switch (failure) {
        case 'missing': return [];
        case 'duplicate': return [owner, owner];
        case 'mismatch': return [{ ...owner, id: SESSION_ID }];
        case 'unlisted': return [{ ...owner, workspace_path: '/work/private' }];
        case 'foreign': return [{ ...owner, workspace_path: '/work/demo' }];
        case 'forged': return [{ ...owner, parent_id: SESSION_ID }];
        default: throw new Error('sensitive error details');
      }
    } });
    await act(async () => byId().click());
    expect(opens()).toEqual([]);
    expect(one('.search-reference').textContent).toContain('Chat unavailable');
    expect(host.textContent).not.toMatch(/private|sensitive error details/u);
    await act(async () => byId().click());
    expect(lookups()).toHaveLength(2);
    expect(opens()).toHaveLength(1);
  },
);

it('rejects duplicate root rows on a checked ID open without displaying the transcript', async () => {
  await searchId({ open: () => opened({ sessions: [chat, chat] }) });
  await act(async () => byId().click());
  expect(opens()).toHaveLength(1);
  expect(host.textContent).not.toContain('First match');
  expect(query().value).toBe('@session:' + chat.id);
});

it.each([chat.id.slice(0, -1), 'See @session:' + chat.id, '00000000-0000-0000-0000-000000000000'])(
  'leaves %s as ordinary full-text search', async value => {
    await searchId({ value });
    expect(byId()).toBeNull();
    expect(one('.search-no-results')).not.toBeNull();
  },
);

it('keeps text hits separate and suppresses the ID action for a filtered search', async () => {
  const note = { ...result, id: SESSION_ID, workspace_path: '/work/demo', title: 'A related note' };
  await searchId({ hits: [note] });
  expect(row().getAttribute('aria-label')).toContain('Text match');
  expect(byId()).not.toBeNull();
  await act(async () => one('.search-hidden-toggle').click());
  expect(byId()).toBeNull();
  expect(lookups()).toEqual([]);
});

it('avoids duplicate controls for a text hit whose owner is the requested chat', async () => {
  await searchId({ hits: [result] });
  expect(byId()).toBeNull();
  expect(row().textContent).toContain(chat.title);
});

it.each(['hidden', 'archived'])('does not resolve a %s ID during a storage-event race', async field => {
  await searchId();
  localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ [field]: [chat.id] }));
  await act(async () => byId().click());
  expect(lookups()).toEqual([]);
  expect(opens()).toEqual([]);
});

it.each(['since', 'until', 'sort'])('does not bypass a %s criterion with an ID lookup', async field => {
  await searchId();
  expect(byId()).not.toBeNull();
  await act(async () => {
    if (field === 'sort') {
      const sort = one('[name=sort]') as HTMLSelectElement;
      sort.value = 'updated';
      sort.dispatchEvent(new Event('change', { bubbles: true }));
    } else setFieldValue(one('[name=' + field + ']') as HTMLInputElement, '2026-01-01', 10);
  });
  await act(async () => { await vi.advanceTimersByTimeAsync(SEARCH_DEBOUNCE_MS + 10); });
  expect(byId()).toBeNull();
  expect(lookups()).toEqual([]);
});

it.each(['/work/demo', away])('keeps a copied ID within the chosen project %s', async project => {
  await searchId();
  await act(async () => {
    const scope = one('.search-project-select') as HTMLSelectElement;
    scope.value = project;
    scope.dispatchEvent(new Event('change', { bubbles: true }));
  });
  await act(async () => { await vi.advanceTimersByTimeAsync(SEARCH_DEBOUNCE_MS + 10); });
  await act(async () => byId().click());
  expect(lookups()).toHaveLength(1);
  expect(opens()).toHaveLength(project === away ? 1 : 0);
});
