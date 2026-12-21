// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from '../App';
import { hideContextMenu } from '../components/ContextMenu';
import { draftStorageKey, loadDrafts, saveDrafts } from '../lib/drafts';
import { loadQueueStore, saveQueueStore } from '../lib/followups';
import { loadPreferences, PREFS_STORAGE_KEY } from '../lib/preferences';
import { SEARCH_DEBOUNCE_MS } from '../lib/search';
import { SESSION_STATE_STORAGE_KEY } from '../lib/sessionState';
import { TAB_SECTIONS_KEY } from '../lib/tabSections';
import { HARD_MAX_OPEN_TABS } from '../lib/tabs';
import { MESSAGE_ID, NOW, session, snapshot, userMessage } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const here = '/work/local';
const away = '/other/local';
const first = session({ title: 'Current' });
const second = session({ title: 'Local target', id: '22222222-2222-4222-8222-222222222222' });
const third = session({ title: 'Remote target', id: '33333333-3333-4333-8333-333333333333' });
const older = session({ title: 'Older chat', id: '44444444-4444-4444-8444-444444444444' });
const rows = [first, second, third, older].map((row, i) => ({ ...row, workspace_path: i < 2 ? here : away }));
const owner = (id: string) => rows.filter((row) => row.id === id)
  .map(({ workspace_path, created_at }) => ({ id, workspace_path, created_at }));
const lookup = vi.fn(async (id: string): Promise<unknown> => owner(id));
const base = { sessionId: first.id, id: 'a', lastUsedAt: NOW - 1 };
const pending = { [draftStorageKey(second.id)]: [{ id: 'waiting', text: 'A queued message', createdAt: NOW }] };
const drafts = { [draftStorageKey(first.id)]: 'Keep this draft', [draftStorageKey(second.id)]: 'Other draft' };
const composer = () => document.querySelector<HTMLTextAreaElement>('.composer-input')!;
const input = () => document.querySelector<HTMLInputElement>('.search-field-input,.home-search-input')!;
const tab = (id: string) => document.querySelector<HTMLElement>('[role=tab][data-tab-id="' + id + '"]');
const action = () => document.querySelector<HTMLElement>('[data-session-action="background-tab"]');
const result = (row: typeof first) => [...document.querySelectorAll<HTMLButtonElement>('.session-result-row')]
  .find((button) => button.querySelector('.session-result-title')?.textContent === row.title)!;
const calls = (command: string) => invoke.mock.calls.filter(([name]) => name === command);
const key = (target: EventTarget, key: string, opts: KeyboardEventInit = {}) => act(async () => {
  target.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key, ...opts }));
});
const home = () => key(window, 'b', { ctrlKey: true });
const search = () => key(window, 'f', { ctrlKey: true, shiftKey: true });
const saved = () => loadPreferences().openTabs.map((tab) => tab.id);
const click = (el: HTMLElement) => act(async () => el.click());

function gesture(el: HTMLElement, middle = false) {
  return act(async () => {
    for (const type of ['mousedown', middle ? 'auxclick' : 'click']) {
      const event = new MouseEvent(type, {
        bubbles: true, cancelable: true, button: middle ? 1 : 0, ctrlKey: !middle,
      });
      el.dispatchEvent(event);
      expect(event.defaultPrevented).toBe(true);
    }
  });
}

async function type(value: string) {
  const field = input();
  await act(async () => {
    field.focus();
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set?.call(field, value);
    field.dispatchEvent(new Event('input', { bubbles: true }));
    field.setSelectionRange(1, 3);
  });
  await act(async () => { await vi.advanceTimersByTimeAsync(SEARCH_DEBOUNCE_MS + 1); });
}

function hold() {
  let resolve!: (value: unknown) => void;
  lookup.mockImplementationOnce(() => new Promise((done) => { resolve = done; }));
  return (id: string) => act(async () => resolve(owner(id)));
}

function stable() {
  expect(loadPreferences().activeTabId).toBe(base.id);
  expect(loadDrafts()).toEqual(drafts);
  expect(loadQueueStore()).toEqual(pending);
  expect(calls('open_session_anywhere')).toEqual([]);
  expect(calls('load_session')).toEqual([]);
}

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  localStorage.clear();
  vi.useFakeTimers({ toFake: ['Date', 'setTimeout', 'clearTimeout'] });
  vi.setSystemTime(NOW);
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  saveDrafts(drafts);
  saveQueueStore(pending);
  lookup.mockReset().mockImplementation(async (id) => owner(id));
  invoke.mockReset().mockImplementation(async (name: string, args?: { sessionIds: string[]; sessionId: string }) => {
    switch (name) {
      case 'bootstrap': return snapshot({ session: first, workspace_path: here, sessions: [first, second],
        messages: [userMessage(MESSAGE_ID, 'Private', NOW, first.id)] });
      case 'open_session_anywhere': {
        const target = rows.find((row) => row.id === args?.sessionId)!;
        return snapshot({ session: target, workspace_path: target.workspace_path, sessions: [target],
          messages: [userMessage(MESSAGE_ID, 'Remote', NOW, target.id)] });
      }
      case 'get_home_overview': return {
        workspace_path: here, sessions: rows.slice(0, 3),
        projects: [here, away].map((path) => ({ name: 'local', path, session_count: 2, updated_at: NOW })),
      };
      case 'search_sessions': return rows.map((row) => ({
        ...row, match_count: 1, snippets: [{ source: 'message', text: 'Private snippet', highlights: [] }],
      }));
      case 'closed_chat_owners': return lookup(args!.sessionIds[0]!);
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
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  expect(invoke.mock.calls.filter(([name]) => [
    'new_session', 'send_prompt', 'cancel_turn', 'stop_session_turn', 'delete_session', 'open_workspace',
  ].includes(name))).toEqual([]);
});

async function mount(openTabs = [base], interfaceLayout = 'side') {
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ openTabs, activeTabId: base.id, interfaceLayout }));
  await act(async () => root.render(createElement(App)));
  expect(composer().value).toBe(drafts[draftStorageKey(first.id)]);
}

describe('Home and Search background tabs', () => {
  it.each(['side', 'top'])('keeps Home and its caret, avoids duplicate views, preserves draft and queue in %s', async (layout) => {
    const duplicate = { ...base, id: 'a2' };
    await mount([base, duplicate], layout);
    await home();
    await type('query');
    const field = input();
    expect(result(second).getAttribute('aria-description')).toContain('Shift+F10');
    await gesture(result(first));
    await gesture(result(second));
    await gesture(result(second), true);
    await gesture(result(third), true);
    expect(calls('closed_chat_owners').map(([, args]) => args)).toEqual([
      { sessionIds: [second.id] }, { sessionIds: [third.id] },
    ]);
    expect(saved()).toEqual([base.id, duplicate.id, 'tab:' + second.id, 'tab:' + third.id]);
    expect([field.value, field.selectionStart, field.selectionEnd]).toEqual(['query', 1, 3]);
    expect(document.activeElement).toBe(field);
    stable();
    await home();
    expect(composer().value).toBe('Keep this draft');
    expect(tab('a')?.getAttribute('aria-selected')).toBe('true');
    expect(tab('tab:' + third.id)?.textContent).toContain(third.title);
  });

  it('supports keyboard menu opening on search recents and older matches without persisting content', async () => {
    await mount();
    await search();
    await key(result(second), 'F10', { shiftKey: true });
    expect(action()?.textContent).toContain('Open in background tab');
    await click(action()!);
    expect(document.activeElement).toBe(result(second));
    await type('private');
    const button = result(older);
    const viewport = document.querySelector<HTMLElement>('.search-viewport')!;
    viewport.scrollTop = 220;
    await gesture(button.querySelector<HTMLElement>('.session-result-snippet-text')!, true);
    expect(viewport.scrollTop).toBe(220);
    expect(input().value).toBe('private');
    expect(document.activeElement).toBe(input());
    expect(saved()).toEqual([base.id, 'tab:' + second.id, 'tab:' + older.id]);
    expect(localStorage.getItem(PREFS_STORAGE_KEY)).not.toMatch(/Remote target|Older chat|Private snippet|\/other/);
    stable();
    await home();
    await home();
    const opened = tab('tab:' + older.id)!;
    expect(opened.textContent).toContain(older.title);
    await click(opened);
    expect(calls('open_session_anywhere')).toEqual([['open_session_anywhere', {
      sessionId: older.id, expectedCreatedAt: older.created_at, expectedWorkspace: away,
    }]]);
  });

  it('discards a delayed check on a changed query or view, even when the next query matches the same ID', async () => {
    await mount();
    await search();
    await type('original');
    const finish = hold();
    await gesture(result(second));
    await gesture(result(second), true);
    expect(lookup).toHaveBeenCalledTimes(1);
    await type('changed');
    expect(result(second)).toBeTruthy();
    await finish(second.id);
    const leave = hold();
    await gesture(result(third));
    await home();
    await leave(third.id);
    expect(saved()).toEqual([base.id]);
    stable();
  });

  it('rejects moved, recreated, unavailable and hidden-during-lookup targets without showing payloads', async () => {
    await mount();
    await home();
    await type('query');
    for (const change of [{ workspace_path: '/moved' }, { created_at: NOW }]) {
      lookup.mockResolvedValueOnce([{ ...owner(second.id)[0], ...change }]);
      await gesture(result(second));
    }
    lookup.mockRejectedValueOnce(new Error('Private metadata error'));
    await gesture(result(second));
    expect(document.body.textContent).not.toContain('Private metadata error');
    const finish = hold();
    await gesture(result(second));
    localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ hidden: [second.id] }));
    await finish(second.id);
    expect(saved()).toEqual([base.id]);
    expect(document.activeElement).toBe(input());
    expect([input().value, input().selectionStart, input().selectionEnd]).toEqual(['query', 1, 3]);
    stable();
  });

  it('keeps the original strip on save failure and allows a subsequent retry', async () => {
    await mount();
    await home();
    const writer = vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => { throw new Error('Full'); });
    await gesture(result(second));
    expect(saved()).toEqual([base.id]);
    expect(document.body.textContent).toContain('Could not save the background tab.');
    writer.mockRestore();
    await gesture(result(second), true);
    expect(saved()).toEqual([base.id, 'tab:' + second.id]);
    stable();
  });

  it('does not unhide, unarchive, open or expose the keyboard action on excluded search rows', async () => {
    localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ hidden: [second.id], archived: [third.id] }));
    await mount();
    await search();
    await type('private');
    await click(document.querySelector<HTMLElement>('.search-hidden-toggle')!);
    await click(document.querySelector<HTMLElement>('.search-archived-toggle:not(.search-hidden-toggle)')!);
    for (const row of [second, third]) {
      const button = result(row);
      expect(button.hasAttribute('aria-description')).toBe(false);
      await gesture(button);
      await key(button, 'F10', { shiftKey: true });
      expect(action()).toBeNull();
      await key(document, 'Escape');
    }
    expect(lookup).not.toHaveBeenCalled();
    expect(saved()).toEqual([base.id]);
    stable();
  });

  it('respects folded sections and leaves their structure untouched', async () => {
    const raw = JSON.stringify([{ id: 'folder', workspace: here, members: [first.id, second.id],
      name: 'Review later', folded: true, recentFolded: false }]);
    localStorage.setItem(TAB_SECTIONS_KEY, raw);
    await mount();
    await home();
    await gesture(result(second));
    expect(document.body.textContent).toContain('Opened in a collapsed tab section.');
    expect(saved()).toEqual([base.id, 'tab:' + second.id]);
    expect(localStorage.getItem(TAB_SECTIONS_KEY)).toBe(raw);
    stable();
  });

  it('never silently evicts a tab, including when racing for the last available slot', async () => {
    const open = Array.from({ length: HARD_MAX_OPEN_TABS - 1 }, (_, i) => ({ ...base, id: i ? 'view' + i : base.id }));
    await mount(open);
    await home();
    const slower = hold();
    await gesture(result(second));
    await gesture(result(third));
    await slower(second.id);
    await gesture(result(second));
    expect(saved()).toEqual([...open.map((tab) => tab.id), 'tab:' + third.id]);
    expect(lookup).toHaveBeenCalledTimes(2);
    expect(document.body.textContent).toContain('Close a tab before opening another.');
    stable();
  });

  it('explains the unavailable strip in Inbox and leaves ordinary clicks unchanged', async () => {
    await mount([base], 'inbox');
    await home();
    await gesture(result(second));
    expect(document.body.textContent).toContain('Choose Side or Top tabs');
    expect(lookup).not.toHaveBeenCalled();
    stable();
    await click(result(third));
    expect(calls('open_session_anywhere')).toEqual([['open_session_anywhere', { sessionId: third.id }]]);
  });
});
