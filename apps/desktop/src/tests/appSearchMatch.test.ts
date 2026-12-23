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
