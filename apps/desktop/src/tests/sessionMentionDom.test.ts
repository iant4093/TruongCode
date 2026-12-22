// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import { assistantMessage, MESSAGE_ID, MESSAGE_ID_2, NOW, session, SESSION_ID_2, snapshot, userMessage } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const here = '/work/local';
const away = '/work/other';
const current = session({ title: 'Current' });
const next = session({ id: SESSION_ID_2, title: 'New label', updated_at: NOW });
const recent = { ...next, workspace_path: here, title: 'Stale label', updated_at: NOW - 1 };
const projects = [here, away].map((path) => ({ path, name: path.slice(6), session_count: 2, updated_at: NOW }));
const remote = { ...recent, workspace_path: away, title: 'Remote label' };
const rows = () => [...document.querySelectorAll<HTMLElement>('[data-mention-kind="session"]')];
const chips = () => [...document.querySelectorAll<HTMLButtonElement>('.turn-session-link,.md-session-link')];
const prompt = () => document.querySelector<HTMLTextAreaElement>('.composer-input')!;
const calls = (cmd: string) => invoke.mock.calls.filter(([name]) => cmd === name).map(([, args]) => args);
const type = (value: string) => act(async () => {
  prompt().focus();
  Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(prompt(), value);
  prompt().dispatchEvent(new Event('input', { bubbles: true }));
});

let root: Root;
let host: HTMLDivElement;
const lookup = vi.fn();
const opened = vi.fn();
async function render(rows = [current, next], sessions = [recent]) {
  const token = '@session:' + next.id;
  invoke.mockImplementation(async (name: string) => {
    switch (name) {
      case 'bootstrap': return snapshot({
        workspace_path: here, session: current, sessions: rows,
        messages: [
          userMessage(MESSAGE_ID, 'Review ' + token),
          assistantMessage(MESSAGE_ID_2, [{ type: 'text', text: 'See **' + token + '**' }]),
        ],
      });
      case 'get_home_overview': return { workspace_path: here, projects, sessions };
      case 'get_session_archives': return {};
      case 'closed_chat_owners': return lookup();
      case 'open_session_anywhere': return opened();
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_projects': case 'pending_questions': case 'pending_secret_requests':
      case 'list_empty_sessions': return [];
      default: throw new Error('Unexpected IPC ' + name);
    }
  });
  await act(async () => root.render(createElement(App)));
  expect(chips()).toHaveLength(2);
  expect(calls('closed_chat_owners')).toEqual([]);
}

beforeEach(() => {
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  localStorage.clear();
  invoke.mockReset();
  lookup.mockReset();
  opened.mockReset();
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.unstubAllGlobals();
  localStorage.clear();
  expect(invoke.mock.calls.filter(([name]) => ['send_prompt', 'new_session', 'delete_session'].includes(name))).toEqual([]);
});

it('shows one current mention in the picker, names the overflow control and connects the empty state', async () => {
  await render([current, next], [recent, recent]);
  expect(chips().map((node) => node.textContent)).toEqual([next.title, next.title]);
  expect(chips()[0].getAttribute('aria-label')).toContain('local');
  expect(document.querySelector('.session-row-actions[aria-label="Session actions for New label"]')).not.toBeNull();
  await type('@');
  expect(rows()).toHaveLength(1);
  const row = rows()[0];
  expect(row.textContent).toContain(next.title);
  expect([row.getAttribute('aria-posinset'), row.getAttribute('aria-setsize')]).toEqual(['1', '1']);
  expect(prompt().getAttribute('aria-activedescendant')).toBe(row.id);
  await type('@zzzzzz');
  expect(rows()).toHaveLength(0);
  expect(prompt().getAttribute('aria-activedescendant')).toBeNull();
  expect(document.getElementById(prompt().getAttribute('aria-describedby')!)?.textContent).toMatch(/No matching/);
  await type('@new');
  expect(prompt().getAttribute('aria-describedby')).toBeNull();
  await act(async () => { rows()[0].click(); });
  expect(prompt().value).toBe('@session:' + next.id + ' ');
  expect(calls('open_session_anywhere')).toEqual([]);
});

it('binds both the destination workspace and creation time when opening a rendered chip', async () => {
  await render([current], [remote]);
  expect(chips().map((node) => node.textContent)).toEqual([remote.title, remote.title]);
  opened.mockReturnValueOnce(snapshot({ workspace_path: away, session: remote, sessions: [remote] }));
  await act(async () => chips()[1].click());
  expect(calls('closed_chat_owners')).toEqual([]);
  expect(calls('open_session_anywhere')).toEqual([{
    sessionId: next.id, expectedWorkspace: away, expectedCreatedAt: next.created_at,
  }]);
});

it('never exposes a conflicting project title or opens an ambiguous session', async () => {
  await render([current, next], [remote]);
  expect(chips().map((node) => node.textContent)).toEqual(['Session 22222222', 'Session 22222222']);
  await type('@');
  expect(rows()).toHaveLength(0);
  await type('Keep this prompt');
  await act(async () => chips()[0].click());
  expect(calls('closed_chat_owners')).toEqual([]);
  expect(calls('open_session_anywhere')).toEqual([]);
  expect(prompt().value).toBe('Keep this prompt');
});

it('resolves only an activated unknown ID and refuses an invalid receipt or a moved destination', async () => {
  await render([current], []);
  await type('Preserve this draft');
  const receipt = { id: next.id, created_at: next.created_at, workspace_path: away };
  lookup.mockReturnValueOnce([receipt, receipt]).mockReturnValueOnce([receipt]);
  await act(async () => chips()[0].click());
  expect(calls('closed_chat_owners')).toEqual([{ sessionIds: [next.id] }]);
  expect(calls('open_session_anywhere')).toEqual([]);
  opened.mockReturnValueOnce(snapshot({ workspace_path: here, session: next, sessions: [next] }));
  await act(async () => chips()[1].click());
  expect(calls('open_session_anywhere')).toEqual([{
    sessionId: next.id, expectedWorkspace: away, expectedCreatedAt: next.created_at,
  }]);
  expect(chips()).toHaveLength(2);
  expect(prompt().value).toBe('Preserve this draft');
});

it('does not switch chats when a deferred owner lookup outlives the window', async () => {
  let finish!: (value: unknown) => void;
  lookup.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
  await render([current], []);
  await act(async () => chips()[1].click());
  expect(calls('closed_chat_owners')).toEqual([{ sessionIds: [next.id] }]);
  act(() => root.unmount());
  root = createRoot(host);
  await act(async () => finish([{ id: next.id, created_at: next.created_at, workspace_path: away }]));
  expect(calls('open_session_anywhere')).toEqual([]);
});
