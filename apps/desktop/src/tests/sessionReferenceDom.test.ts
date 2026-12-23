// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import { SESSION_STATE_STORAGE_KEY } from '../lib/sessionState';
import { MESSAGE_ID, NOW, session, SESSION_ID_2, snapshot, userMessage } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const path = '/work/local';
const current = session();
const target = session({ id: SESSION_ID_2, title: 'Source chat' });
const token = '@session:' + target.id;
const other = session({ id: '91111111-1111-4111-8111-111111111111', title: token });
const sessions = [current, target, other];
let host: HTMLDivElement;
let root: Root;
const field = () => host.querySelector<HTMLTextAreaElement>('.composer-input')!;
const choices = () => host.querySelectorAll<HTMLElement>('.composer-popup [role=option]');

async function key(name: string, options: KeyboardEventInit = {}) {
  const event = new KeyboardEvent('keydown', { key: name, bubbles: true, cancelable: true, ...options });
  await act(async () => { field().dispatchEvent(event); });
  return event.defaultPrevented;
}

beforeEach(async () => {
  localStorage.clear();
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  invoke.mockReset().mockImplementation(async (cmd: string) => {
    switch (cmd) {
      case 'bootstrap': return snapshot({
        workspace_path: path, session: current, sessions, messages: [userMessage(MESSAGE_ID, 'Visible')],
      });
      case 'get_home_overview': return {
        workspace_path: path, projects: [{ path, name: 'local', session_count: 3, updated_at: NOW }],
        sessions: sessions.map(row => ({ ...row, workspace_path: path })),
      };
      case 'get_session_archives': return {};
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_projects': case 'list_empty_sessions': case 'pending_questions': case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected command ' + cmd);
    }
  });
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  await act(async () => root.render(createElement(App)));
  await act(async () => {
    field().focus();
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(field(), token);
    field().dispatchEvent(new InputEvent('input', { bubbles: true, inputType: 'insertFromPaste' }));
  });
  expect(choices()).toHaveLength(1);
  expect(choices()[0]?.textContent).toContain(target.title);
  expect(field().getAttribute('aria-activedescendant')).toBe(choices()[0]?.id);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.unstubAllGlobals();
  localStorage.clear();
  expect(invoke.mock.calls.filter(([cmd]) => [
    'send_prompt', 'steer_prompt', 'search_workspace_files', 'closed_chat_owners',
    'search_sessions', 'open_session_anywhere', 'load_session', 'begin_new_thread',
  ].includes(cmd))).toEqual([]);
});

it('accepts a session token once without routing or sending the prompt', async () => {
  expect(await key('Enter')).toBe(true);
  expect(field().value).toBe(token + ' ');
  expect(await key('Enter', { repeat: true })).toBe(true);
  expect(document.activeElement).toBe(field());
});

it.each(['Enter', 'Tab', 'click', 'storage', 'IME', 'unavailable'])(
  'retires a cross-window stale session choice on %s and keeps repeated submit keys local', async action => {
    const value = action === 'unavailable' ? '{' : JSON.stringify({ [action === 'Tab' ? 'archived' : 'hidden']: [target.id] });
    localStorage.setItem(SESSION_STATE_STORAGE_KEY, value);
    if (action === 'storage') {
      await act(async () => { window.dispatchEvent(new StorageEvent('storage', { key: SESSION_STATE_STORAGE_KEY })); });
    } else if (action === 'click') {
      await act(async () => { choices()[0]!.click(); });
    } else if (action === 'IME') {
      await act(async () => { field().dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
      expect(await key('Enter', { isComposing: true })).toBe(false);
      await act(async () => { field().dispatchEvent(new CompositionEvent('compositionend', { bubbles: true })); });
    } else {
      expect(await key(action === 'Tab' ? 'Tab' : 'Enter')).toBe(true);
    }
    expect(choices()).toHaveLength(0);
    expect(field().getAttribute('aria-activedescendant')).toBeNull();
    expect(field().value).toBe(token);
    localStorage.removeItem(SESSION_STATE_STORAGE_KEY);
    expect(await key('Enter', { repeat: true })).toBe(true);
    expect(await key('Enter', { altKey: true })).toBe(true);
    expect(await key('Tab')).toBe(true);
    expect(await key('Enter')).toBe(true);
    expect(field().value).toBe(token);
    expect(document.activeElement).toBe(field());
    expect(await key('Escape')).toBe(true);
    expect(field().getAttribute('aria-expanded')).toBe('false');
    expect(field().value).toBe(token);
  },
);
