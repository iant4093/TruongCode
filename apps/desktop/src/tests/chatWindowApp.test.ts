// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import { setFieldValue } from '../lib/fieldEdit';
import { MESSAGE_ID, NOW, SESSION_ID, SESSION_ID_2, session, snapshot, userMessage } from './fixtures';

const host = vi.hoisted(() => ({
  invoke: vi.fn(), open: vi.fn(), agent: null as ((event: { payload: unknown }) => void) | null,
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, receive: typeof host.agent) => {
    if (name === 'agent-event') host.agent = receive;
    return () => { if (host.agent === receive) host.agent = null; };
  },
}));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));

let root: Root;
let container: HTMLDivElement;
const scroll = Element.prototype.scrollIntoView;
const one = (selector: string) => document.querySelector<HTMLElement>(selector)!;
const menuEntry = '[data-session-action="chat-window"]';
const paletteEntry = '.palette-command-row[aria-label="Open chat in a new window"]';
const click = (selector: string) => act(async () => one(selector).click());
const palette = () => act(async () => {
  window.dispatchEvent(new KeyboardEvent('keydown', {
    key: 'k', code: 'KeyK', bubbles: true, cancelable: true, ctrlKey: true, shiftKey: true,
  }));
});
const primary = session({ title: 'Original' });
const other = session({ id: SESSION_ID_2, title: 'Background' });
const target = { sessionId: primary.id, workspacePath: '/work/demo', createdAt: primary.created_at };

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  localStorage.clear();
  host.open.mockReset().mockResolvedValue(undefined);
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  localStorage.clear();
  Element.prototype.scrollIntoView = scroll;
  vi.unstubAllGlobals();
  const forbidden = ['send_prompt', 'cancel_turn', 'new_session', 'load_session', 'open_session_anywhere',
    'subscribe_chat_window', 'read_chat_window', 'chat_window_control', 'reply_permission'];
  expect(host.invoke.mock.calls.filter(([name]) => forbidden.includes(name))).toEqual([]);
});

async function mount(options: { worker?: boolean; busy?: boolean; newChat?: boolean } = {}) {
  const selected = options.newChat ? null : options.worker ? { ...other, parent_id: SESSION_ID } : primary;
  host.invoke.mockReset().mockImplementation(async (name: string, args) => {
    switch (name) {
      case 'bootstrap': return snapshot({
        session: selected, sessions: [primary, options.worker ? selected! : other], busy: !!options.busy,
        running_session_id: options.busy ? SESSION_ID : null, running_session_ids: options.busy ? [SESSION_ID] : [],
        messages: selected ? [userMessage(MESSAGE_ID, 'Original text', NOW, selected.id)] : [],
      });
      case 'open_chat_window': return host.open(args);
      case 'get_home_overview': return { workspace_path: '/work/demo', projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_empty_sessions': case 'list_projects': case 'pending_questions': case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected native request ' + name);
    }
  });
  await act(async () => root.render(createElement(App)));
}

it.each([false, true])('opens the displayed chat through the menu and palette without changing the draft or turn (busy=%s)', async (busy) => {
  await mount({ busy });
  const draft = 'Keep this private draft';
  const field = one('.composer-input') as HTMLTextAreaElement;
  await act(async () => setFieldValue(field, draft, draft.length));
  await click('.session-header-actions');
  expect(one(menuEntry).textContent).toContain('Open chat in a new window');
  await click(menuEntry);
  expect(host.open).toHaveBeenCalledExactlyOnceWith(target);
  expect(one(menuEntry)).toBeNull();
  await palette();
  expect(one(paletteEntry).getAttribute('aria-disabled')).not.toBe('true');
  await click(paletteEntry);
  expect(host.open.mock.calls).toEqual([[target], [target]]);
  expect(field.value).toBe(draft);
  expect(one('.palette-panel')).toBeNull();
});

it('does not offer a background chat or use the action to switch owners', async () => {
  await mount();
  const background = one('.session-row[data-session-id="' + SESSION_ID_2 + '"]');
  await act(async () => {
    background.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
  });
  expect(one('[data-session-action="fork"]')).not.toBeNull();
  expect(one(menuEntry)).toBeNull();
  expect(host.open).not.toHaveBeenCalled();
});

it.each(['worker', 'new chat'])('cannot open a detached transcript for a %s', async (kind) => {
  await mount({ worker: kind === 'worker', newChat: kind === 'new chat' });
  await palette();
  expect(one(paletteEntry).getAttribute('aria-disabled')).toBe('true');
  await click(paletteEntry);
  expect(host.open).not.toHaveBeenCalled();
});

it('avoids double opens, sanitizes errors and releases the action for retry', async () => {
  await mount();
  let reject!: (reason: string) => void;
  host.open.mockReturnValueOnce(new Promise((_, fail) => { reject = fail; }));
  await palette();
  await click(paletteEntry);
  await palette();
  expect(one(paletteEntry).getAttribute('aria-disabled')).toBe('true');
  await click(paletteEntry);
  expect(host.open).toHaveBeenCalledTimes(1);
  await act(async () => reject('Secret host data'));
  expect(container.textContent).not.toContain('Secret host data');
  expect(container.textContent).toContain('Could not open the chat window');
  await click(paletteEntry);
  expect(host.open.mock.calls).toEqual([[target], [target]]);
});

it('discards a stale menu action when permission interrupts the displayed turn', async () => {
  await mount({ busy: true });
  await click('.session-header-actions');
  const action = one(menuEntry);
  expect(action).not.toBeNull();
  await act(async () => host.agent?.({ payload: {
    type: 'permission_requested',
    request: { id: 'pending', session_id: SESSION_ID, action: 'edit', target: 'main.rs' },
  } }));
  await act(async () => action.click());
  expect(one('.permission-dialog')).not.toBeNull();
  expect(host.open).not.toHaveBeenCalled();
});
