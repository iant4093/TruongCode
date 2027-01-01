// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent, HomeSession } from '../contract';
import { SESSION_MENU_ID } from '../components/SessionMenu';
import { loadSessionState, MAX_SESSION_STATE_IDS, SESSION_STATE_STORAGE_KEY } from '../lib/sessionState';
import { MESSAGE_ID, NOW, SESSION_ID, SESSION_ID_2, session, snapshot, userMessage } from './fixtures';

const host = vi.hoisted(() => ({
  invoke: vi.fn(), receive: null as ((event: { payload: AgentEvent }) => void) | null,
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, receive: typeof host.receive) => {
    if (name === 'agent-event') host.receive = receive;
    return () => { if (host.receive === receive) host.receive = null; };
  },
}));

const scroll = Element.prototype.scrollIntoView;
const clipboard = Object.getOwnPropertyDescriptor(navigator, 'clipboard');
const command = Object.getOwnPropertyDescriptor(document, 'execCommand');
const writeText = vi.fn<(value: string) => Promise<void>>();
const fallback = vi.fn<(command: string) => boolean>();
const local = '/work/demo';
const other: HomeSession = {
  ...session({ id: SESSION_ID_2, title: 'Other project' }), workspace_path: '/work/other',
};
let rows: HomeSession[];
let root: Root;
let container: HTMLDivElement;
const menu = () => document.getElementById(SESSION_MENU_ID);
const trigger = () => document.querySelector<HTMLButtonElement>(
  '.session-row-wrap[data-session-id="' + SESSION_ID_2 + '"] .session-row-actions',
)!;
const unread = () => menu()!.querySelector<HTMLButtonElement>('[data-session-action="unread"]')!;
const tick = () => act(async () => { await vi.advanceTimersByTimeAsync(60); });

beforeEach(async () => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'requestAnimationFrame', 'cancelAnimationFrame'] });
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  writeText.mockReset().mockResolvedValue(undefined);
  fallback.mockReset().mockReturnValue(true);
  Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText } });
  Object.defineProperty(document, 'execCommand', { configurable: true, value: fallback });
  host.invoke.mockReset();
  localStorage.clear();
  rows = [other];
  const projects = [local, other.workspace_path].map((path) => ({
    path, name: path.split('/').at(-1), updated_at: NOW, session_count: 1,
  }));
  host.invoke.mockImplementation(async (name: string) => {
    switch (name) {
      case 'bootstrap': return snapshot({ messages: [userMessage(MESSAGE_ID, 'Current request', NOW, SESSION_ID)] });
      case 'list_projects': return projects;
      case 'get_home_overview': return { workspace_path: local, projects, sessions: rows };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_empty_sessions': case 'prune_empty_sessions': case 'pending_questions':
      case 'pending_secret_requests': return [];
      case 'get_session_archives': return {};
      default: throw new Error('Unexpected request ' + name);
    }
  });
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
  await act(async () => root.render(createElement(App)));
  await tick();
  act(() => trigger().click());
  expect(menu()?.querySelector('.session-menu-title')?.textContent).toBe(other.title);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  localStorage.clear();
  Element.prototype.scrollIntoView = scroll;
  if (clipboard) Object.defineProperty(navigator, 'clipboard', clipboard);
  else Reflect.deleteProperty(navigator, 'clipboard');
  if (command) Object.defineProperty(document, 'execCommand', command);
  else Reflect.deleteProperty(document, 'execCommand');
  vi.unstubAllGlobals();
  vi.useRealTimers();
  expect(host.invoke.mock.calls.filter(([name]) =>
    ['send_prompt', 'open_session_anywhere', 'delete_session', 'cancel_turn'].includes(name))).toEqual([]);
});

async function refresh(chats: HomeSession[]) {
  rows = chats;
  await act(async () => {
    host.receive!({ payload: { type: 'session_updated', session_id: SESSION_ID, title: 'Renamed local', updated_at: NOW + 1 } });
    await vi.advanceTimersByTimeAsync(60);
  });
}

it.each(['missing', 'moved', 'reused', 'duplicate'])('dismisses a %s cross-project owner before any action', async (kind) => {
  const oldAction = unread();
  const incoming = kind === 'missing' ? [] : kind === 'duplicate' ? [other, other] : [{
    ...other, title: 'Different owner', workspace_path: kind === 'moved' ? '/moved' : other.workspace_path,
    created_at: kind === 'reused' ? other.created_at + 1 : other.created_at,
  }];
  await refresh(incoming);
  expect(menu()).toBeNull();
  expect(trigger()?.getAttribute('aria-expanded')).not.toBe('true');
  act(() => oldAction.click());
  expect(loadSessionState().unread).not.toContain(SESSION_ID_2);
});

it('refreshes the title on the same menu and preserves its keyboard anchor', async () => {
  const anchor = trigger();
  const control = unread();
  control.focus();
  await refresh([{ ...other, title: 'Renamed in place', updated_at: NOW + 2 }]);
  expect(menu()?.querySelector('.session-menu-title')?.textContent).toBe('Renamed in place');
  expect(document.activeElement).toBe(control);
  act(() => {
    control.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
  });
  expect(menu()).toBeNull();
  expect(document.activeElement).toBe(anchor);
  act(() => anchor.click());
  act(() => unread().click());
  expect(loadSessionState().unread).toContain(SESSION_ID_2);
});

const copyAction = (id: string) => menu()!.querySelector<HTMLButtonElement>('[data-session-action="copy-' + id + '"]')!;

it('keeps menu navigation when the title vanishes, ignoring a held button until a new selection', async () => {
  const removed = copyAction('title');
  removed.focus();
  await refresh([{ ...other, title: '', updated_at: NOW + 2 }]);
  expect(copyAction('title')).toBeNull();
  expect(document.activeElement).toBe(menu());
  act(() => removed.click());
  expect(writeText).not.toHaveBeenCalled();
  const event = new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true, cancelable: true });
  act(() => { menu()!.dispatchEvent(event); });
  expect(event.defaultPrevented).toBe(true);
  expect(document.activeElement).toBe(menu()!.querySelector('[data-session-action="open"]'));
  // A duplicate local update is ignored. Announce the remote rename itself.
  rows = [{ ...other, title: 'Untitled', updated_at: NOW + 3 }];
  await act(async () => {
    host.receive!({ payload: { type: 'session_updated', session_id: other.id, title: 'Untitled', updated_at: NOW + 3 } });
    await vi.advanceTimersByTimeAsync(60);
  });
  await act(async () => copyAction('title').click());
  expect(writeText).toHaveBeenCalledExactlyOnceWith('Untitled');
});

it('uses the latest valid saved title after a live update on a retained row', async () => {
  const retained = copyAction('title');
  retained.focus();
  await refresh([{ ...other, title: '  Revised  ·  名称  ', updated_at: NOW + 2 }]);
  expect(document.activeElement).toBe(retained);
  await act(async () => retained.click());
  expect(writeText).toHaveBeenCalledExactlyOnceWith('Revised  ·  名称');
});

it.each([['id', SESSION_ID_2], ['project', other.workspace_path], ['title', other.title]])(
  'copies the reviewed cross-project %s and restores the initiating button', async (id, value) => {
    const anchor = trigger();
    const item = copyAction(id);
    item.focus();
    await act(async () => item.click());
    expect(menu()).toBeNull();
    expect(document.activeElement).toBe(anchor);
    expect(writeText).toHaveBeenCalledExactlyOnceWith(value);
    expect(fallback).not.toHaveBeenCalled();
  },
);

it('allows the guarded selection fallback for the focused owner and restores that same button', async () => {
  const anchor = trigger();
  writeText.mockRejectedValueOnce(new Error('Unavailable'));
  let selected: string | undefined;
  fallback.mockImplementationOnce(() => {
    const area = document.activeElement as HTMLTextAreaElement;
    selected = area.value.slice(area.selectionStart, area.selectionEnd);
    area.dispatchEvent(new Event('copy', { bubbles: true }));
    return true;
  });
  await act(async () => copyAction('title').click());
  expect(selected).toBe(other.title);
  expect(fallback).toHaveBeenCalledExactlyOnceWith('copy');
  expect(document.querySelector('body > textarea')).toBeNull();
  expect(document.activeElement).toBe(anchor);
  expect(document.body.textContent).toContain('Session title copied.');
});

it.each(['reused', 'renamed', 'focus', 'copy', 'blur', 'replaced'])(
  'retires a deferred title fallback and its notices on %s', async change => {
    let reject!: (error: Error) => void;
    writeText.mockReturnValueOnce(new Promise((_, fail) => { reject = fail; }));
    await act(async () => copyAction('title').click());
    expect(writeText).toHaveBeenCalledExactlyOnceWith(other.title);
    if (change === 'reused') await refresh([{ ...other, created_at: other.created_at + 1 }]);
    if (change === 'renamed') await refresh([{ ...other, title: 'Revised title' }]);
    if (change === 'focus') {
      const editor = container.querySelector<HTMLTextAreaElement>('textarea.composer-input')!;
      act(() => editor.focus());
      expect(document.activeElement).toBe(editor);
    }
    if (change === 'copy') document.dispatchEvent(new Event('copy', { bubbles: true }));
    if (change === 'blur') act(() => { window.dispatchEvent(new Event('blur')); });
    if (change === 'replaced') {
      await act(async () => trigger().click());
      await act(async () => copyAction('id').click());
      expect(writeText).toHaveBeenLastCalledWith(other.id);
    }
    await act(async () => reject(new Error('Unavailable')));
    expect(fallback).not.toHaveBeenCalled();
    expect(document.body.textContent).not.toContain('Session title copied.');
    expect(document.body.textContent).not.toContain('Could not copy');
  },
);

const preferences = [
  ['unread', 'unread', 'Marked as unread.'],
  ['mute', 'muted', 'Session muted.'],
  ['hide', 'hidden', 'Session hidden.'],
] as const;
const preference = (name: string) => menu()!.querySelector<HTMLButtonElement>('[data-session-action="' + name + '"]')!;
function peerEdit(next: string) {
  const key = SESSION_STATE_STORAGE_KEY;
  const oldValue = localStorage.getItem(key);
  localStorage.setItem(key, next);
  act(() => { window.dispatchEvent(new StorageEvent('storage', { key, oldValue, newValue: next, storageArea: localStorage })); });
}

it.each(preferences)('merges %s alongside a peer and preserves a focused unrelated row', (action, field, success) => {
  const held = preference(action);
  held.focus();
  const peer = { [field]: ['previous'], archived: ['elsewhere'], unknown: { kept: true } };
  peerEdit(JSON.stringify(peer));
  expect(document.activeElement).toBe(held);
  expect(preference(action)).toBe(held);
  // Another change can land before delivery of its storage event.
  localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ ...peer, [field]: ['peer'] }));
  act(() => held.click());
  expect(JSON.parse(localStorage.getItem(SESSION_STATE_STORAGE_KEY)!)).toEqual({
    ...peer, [field]: ['peer', other.id],
  });
  expect(document.body.textContent).toContain(success);
  expect(host.invoke.mock.calls.filter(([cmd]) => cmd === 'set_session_archived')).toEqual([]);
});

it.each(preferences)('does not invert a newer %s before delivery of its event', (action, field, success) => {
  const latest = JSON.stringify({ [field]: [other.id], future: 'retained' });
  localStorage.setItem(SESSION_STATE_STORAGE_KEY, latest);
  act(() => preference(action).click());
  expect(localStorage.getItem(SESSION_STATE_STORAGE_KEY)).toBe(latest);
  expect(document.body.textContent).toContain('Session preferences changed.');
  expect(document.body.textContent).not.toContain(success);
  if (action === 'hide') expect(trigger()).toBeNull();
  else {
    act(() => trigger().click());
    expect(preference(action).textContent).toContain(action === 'mute' ? 'Unmute' : 'Mark as read');
  }
});

it('retires the stale action on a peer change, preserving the anchor and ignoring older queued events', () => {
  const oldButton = preference('mute');
  oldButton.focus();
  const anchor = trigger();
  peerEdit(JSON.stringify({ muted: [other.id] }));
  expect(menu()).toBeNull();
  expect(document.activeElement).toBe(anchor);
  act(() => oldButton.click());
  expect(loadSessionState().muted).toEqual([other.id]);
  act(() => {
    window.dispatchEvent(new StorageEvent('storage', { key: SESSION_STATE_STORAGE_KEY, newValue: '{"muted":[]}' }));
    anchor.click();
  });
  expect(preference('mute').textContent).toContain('Unmute');
  peerEdit('{');
  expect(preference('mute').textContent).toContain('Unmute');
  act(() => preference('mute').click());
  expect(localStorage.getItem(SESSION_STATE_STORAGE_KEY)).toBe('{');
  expect(document.body.textContent).toContain('Could not update muted sessions.');
});

it.each(preferences)('preserves displayed and persisted %s when the write fails', (action, field, success) => {
  const set = Storage.prototype.setItem;
  const fail = vi.spyOn(Storage.prototype, 'setItem').mockImplementation(function (this: Storage, key, value) {
    if (key === SESSION_STATE_STORAGE_KEY) throw new Error('quota');
    return set.call(this, key, value);
  });
  try {
    const previous = localStorage.getItem(SESSION_STATE_STORAGE_KEY);
    act(() => preference(action).click());
    expect(localStorage.getItem(SESSION_STATE_STORAGE_KEY)).toBe(previous);
    expect(document.body.textContent).toContain('Could not update ' + field + ' sessions.');
    expect(document.body.textContent).not.toContain(success);
    act(() => trigger().click());
    expect(preference(action).textContent).toBe(action === 'mute' ? 'Mute' : action === 'hide' ? 'Hide' : 'Mark as unread');
  } finally {
    fail.mockRestore();
  }
});

it('explains a full list and allows removal without evicting the oldest session', () => {
  const muted = Array.from({ length: MAX_SESSION_STATE_IDS }, (_, i) => 'chat-' + i);
  peerEdit(JSON.stringify({ muted }));
  act(() => preference('mute').click());
  expect(document.body.textContent).toContain('The list of muted sessions is full.');
  expect(loadSessionState().muted).toEqual(muted);
  peerEdit(JSON.stringify({ muted: [...muted.slice(1), other.id] }));
  act(() => trigger().click());
  expect(preference('mute').textContent).toBe('Unmute');
  act(() => preference('mute').click());
  expect(loadSessionState().muted).toEqual(muted.slice(1));
});

it('keeps a peer mark when viewing the already active chat clears only its own unread mark', async () => {
  const focused = vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  try {
    act(() => { window.dispatchEvent(new Event('focus')); });
    await tick();
    const active = document.querySelector<HTMLButtonElement>('.session-row-wrap[data-session-id="' + SESSION_ID + '"] .session-row')!;
    act(() => active.focus());
    peerEdit(JSON.stringify({ unread: [SESSION_ID] }));
    const newer = { unread: [SESSION_ID, other.id], muted: ['retained'], future: { held: true } };
    localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify(newer));
    await act(async () => active.click());
    expect(JSON.parse(localStorage.getItem(SESSION_STATE_STORAGE_KEY)!)).toEqual({ ...newer, unread: [other.id] });
    expect(host.invoke.mock.calls.filter(([cmd]) => cmd === 'load_session')).toEqual([]);
  } finally {
    focused.mockRestore();
  }
});

it('keeps a second hidden chat when explicitly restoring the selected search result', async () => {
  act(() => preference('hide').click());
  expect(loadSessionState().hidden).toEqual([other.id]);
  const search = document.querySelector<HTMLButtonElement>('.sidebar-nav-item[title^="Search sessions"]')!;
  await act(async () => search.click());
  await tick();
  act(() => document.querySelector<HTMLButtonElement>('.search-hidden-toggle')!.click());
  const restore = document.querySelector<HTMLButtonElement>('.session-result-unhide[aria-label="Unhide Other project"]')!;
  expect(restore).toBeTruthy();
  const newer = { hidden: [other.id, 'peer'], unread: ['retained'], future: true };
  localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify(newer));
  await act(async () => restore.click());
  expect(JSON.parse(localStorage.getItem(SESSION_STATE_STORAGE_KEY)!)).toEqual({ ...newer, hidden: ['peer'] });
  expect(document.body.textContent).toContain('Session unhidden.');
  expect(host.invoke.mock.calls.filter(([cmd]) => cmd === 'load_session')).toEqual([]);
});
