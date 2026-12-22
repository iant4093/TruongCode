// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent, HomeSession } from '../contract';
import { SESSION_MENU_ID } from '../components/SessionMenu';
import { loadSessionState } from '../lib/sessionState';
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
