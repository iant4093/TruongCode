// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import { setFieldValue } from '../lib/fieldEdit';
import { MESSAGE_ID, NOW, SESSION_ID, SESSION_ID_2, session, snapshot, userMessage } from './fixtures';

const home = vi.hoisted(() => vi.fn(async () => '/Users/demo'));
vi.mock('@tauri-apps/api/path', () => ({ homeDir: home }));
const host = vi.hoisted(() => ({
  invoke: vi.fn(), open: vi.fn(), reopen: vi.fn(), create: vi.fn(),
  agent: null as ((event: { payload: unknown }) => void) | null,
  closed: null as ((event: { payload: unknown }) => void) | null,
  consumed: null as ((event: { payload: unknown }) => void) | null,
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, receive: typeof host.agent, options?: { target?: string }) => {
    if (name.startsWith('chat-window-') && options?.target !== 'main') throw new Error('Unscoped listener');
    if (name === 'chat-window-reopened') host.consumed = receive;
    if (name === 'agent-event') host.agent = receive;
    if (name === 'chat-window-closed') host.closed = receive;
    return () => {
      if (host.agent === receive) host.agent = null;
      if (host.closed === receive) host.closed = null;
      if (host.consumed === receive) host.consumed = null;
    };
  },
}));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));

let root: Root;
let container: HTMLDivElement;
const scroll = Element.prototype.scrollIntoView;
const one = (selector: string) => document.querySelector<HTMLElement>(selector)!;
const menuEntry = '[data-session-action="chat-window"]';
const paletteEntry = '.palette-command-row[aria-label="Open chat in a new window"]';
const freshEntry = '.palette-command-row[aria-label="New chat window"]';
const created = session({
  id: 'aaaa0000-0000-4000-8000-000000000088', title: '', created_at: NOW, updated_at: NOW,
});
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
  home.mockClear();
  host.create.mockReset().mockResolvedValue(created);
  host.open.mockReset().mockResolvedValue(undefined);
  host.reopen.mockReset().mockResolvedValue(undefined);
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  expect(host.closed).toBeNull();
  expect(host.consumed).toBeNull();
  vi.useRealTimers();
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
      case 'new_chat_window': return host.create(args);
      case 'open_chat_window': return host.open(args);
      case 'reopen_chat_window': return host.reopen(args);
      case 'get_home_overview': return { workspace_path: '/work/demo', projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_empty_sessions': case 'list_projects': case 'pending_questions': case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected native request ' + name);
    }
  });
  await act(async () => root.render(createElement(App)));
}

it.each(['blank', 'primary', 'busy'])('starts a separate window without sharing or taking over a %s chat', async kind => {
  await mount({ busy: kind === 'busy', newChat: kind === 'blank' });
  const field = one('.composer-input') as HTMLTextAreaElement;
  const draft = 'Keep this here';
  await act(async () => setFieldValue(field, draft, draft.length));
  await palette();
  expect(one(freshEntry).getAttribute('aria-disabled')).not.toBe('true');
  await click(freshEntry);
  const source = kind === 'blank' ? { kind: 'draft', workspace: '/work/demo' } : {
    kind: 'chat', workspace: '/work/demo', sessionId: primary.id, createdAt: primary.created_at,
  };
  expect(host.create).toHaveBeenCalledExactlyOnceWith({ source, mode: 'build' });
  expect(host.open).not.toHaveBeenCalled();
  expect(one('.palette-panel')).toBeNull();
  expect(one('.composer-input')).toBe(field);
  expect(field.value).toBe(draft);
  expect(document.querySelector('[data-session-id="' + created.id + '"]')).toBeNull();
  await act(async () => host.agent?.({ payload: {
    type: 'external_prompt', session_id: created.id, message_id: 'bbbb0000-0000-4000-8000-000000000089',
    text: 'Background prompt must not replace this conversation', workspace_path: '/work/demo',
  } }));
  expect(field.value).toBe(draft);
  expect(document.querySelector('.session-row[data-session-id="' + created.id + '"]')).not.toBeNull();
  expect(document.body.textContent).not.toContain('Background prompt must not replace this conversation');
  if (kind !== 'blank') expect(document.body.textContent).toContain('Original text');
});

it('keeps the private command unavailable to a worker', async () => {
  await mount({ worker: true });
  await palette();
  expect(one(freshEntry).getAttribute('aria-disabled')).toBe('true');
  await click(freshEntry);
  expect(host.create).not.toHaveBeenCalled();
});

it('coalesces an outstanding new window and never displays a native error or invalid title', async () => {
  await mount();
  let reject!: (reason: Error) => void;
  host.create.mockReturnValueOnce(new Promise((_, fail) => { reject = fail; }));
  await palette();
  await click(freshEntry);
  await palette();
  expect(one(freshEntry).getAttribute('aria-disabled')).toBe('true');
  expect(one(paletteEntry).getAttribute('aria-disabled')).toBe('true');
  await click(freshEntry);
  expect(host.create).toHaveBeenCalledOnce();
  await act(async () => reject(new Error('private error path')));
  expect(document.body.textContent).not.toContain('private error path');
  expect(document.body.textContent).toContain('Could not open a new chat window');
  host.create.mockResolvedValueOnce({ ...created, title: 'unrelated transcript' });
  await click(freshEntry);
  expect(host.create).toHaveBeenCalledTimes(2);
  expect(document.body.textContent).not.toContain('unrelated transcript');
});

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

const first = 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa1';
const next = 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbb2';
const reopen = '.palette-command-row[aria-label="Reopen closed window"]';
const undo = () => [...container.querySelectorAll<HTMLButtonElement>('[aria-label="Undo closing this chat window"]')];
const closed = (payload: unknown) => act(async () => host.closed!({ payload }));
const undoClick = (button: HTMLButtonElement) => act(async () => button.click());

it('sends only the exact receipt on Undo and keeps newer closes, replay attempts and private text separate', async () => {
  await mount({ busy: true });
  const field = one('.composer-input') as HTMLTextAreaElement;
  await act(async () => setFieldValue(field, 'Private draft', 13));
  const before = JSON.stringify(localStorage);
  await closed({ receipt: first });
  await closed({ receipt: first });
  await closed({ receipt: next });
  expect(undo()).toHaveLength(2);
  expect(one('.toast-stack').outerHTML).not.toContain(first);
  expect(one('.toast-stack').outerHTML).not.toContain(next);
  expect(one('.toast-stack').outerHTML).not.toContain('Private draft');
  const original = undo()[0]!;
  await undoClick(original);
  expect(host.reopen).toHaveBeenCalledExactlyOnceWith({ receipt: first });
  expect(undo()).toHaveLength(1);
  await closed({ receipt: first });
  expect(undo()).toHaveLength(1);
  await undoClick(original);
  await undoClick(undo()[0]!);
  expect(host.reopen.mock.calls).toEqual([[{ receipt: first }], [{ receipt: next }]]);
  expect(undo()).toHaveLength(0);
  expect(host.open).not.toHaveBeenCalled();
  expect(field.value).toBe('Private draft');
  expect(JSON.stringify(localStorage)).toBe(before);
});

it('keeps a pending new-chat draft while restoring latest and does not dismiss a window closed mid-flight', async () => {
  await mount({ newChat: true });
  const field = one('.composer-input') as HTMLTextAreaElement;
  await act(async () => setFieldValue(field, 'Not yet sent', 12));
  await closed({ receipt: first });
  let finish!: () => void;
  host.reopen.mockReturnValueOnce(new Promise<void>((resolve) => { finish = resolve; }));
  await palette();
  expect(one(reopen).getAttribute('aria-disabled')).not.toBe('true');
  await click(reopen);
  expect(host.reopen).toHaveBeenCalledExactlyOnceWith({});
  await closed({ receipt: next });
  expect(undo()).toHaveLength(2);
  expect(undo().every((button) => button.disabled)).toBe(true);
  await undoClick(undo()[0]!);
  await palette();
  expect(one(reopen).getAttribute('aria-disabled')).toBe('true');
  await click(reopen);
  await act(async () => finish());
  expect(undo()).toHaveLength(2);
  await act(async () => host.consumed!({ payload: { receipt: first } }));
  await act(async () => {
    one('.palette-search-input').dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
  });
  expect(undo()).toHaveLength(1);
  await undoClick(undo()[0]!);
  expect(host.reopen.mock.calls).toEqual([[{}], [{ receipt: next }]]);
  expect(field.value).toBe('Not yet sent');
});

it('rejects invalid events and expires Undo without triggering the generic recovery path', async () => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
  await mount();
  for (const payload of [
    null, first, [], {}, { receipt: 22 }, { receipt: first, title: 'Private title' },
    { receipt: first.toUpperCase() }, { receipt: '00000000-0000-0000-0000-000000000000' },
    Object.create({ receipt: first }), { session_id: SESSION_ID }, { receipt: first + '/trailing' },
  ]) await closed(payload);
  expect(undo()).toHaveLength(0);
  await closed({ receipt: first });
  const stale = undo()[0]!;
  await act(async () => { await vi.advanceTimersByTimeAsync(8001); });
  expect(undo()).toHaveLength(0);
  await undoClick(stale);
  await closed({ receipt: first });
  expect(undo()).toHaveLength(0);
  expect(host.reopen).not.toHaveBeenCalled();
});

it('announces a generic empty history and strips private native errors, retrying only explicitly', async () => {
  await mount({ worker: true });
  host.reopen.mockRejectedValueOnce('No recent chat windows to reopen.');
  await palette();
  await click(reopen);
  expect(one('.toast[role=status]').textContent).toContain('No recent window to reopen');
  await closed({ receipt: next });
  host.reopen.mockRejectedValueOnce(new Error('Private token. Three archived windows.'));
  await undoClick(undo()[0]!);
  expect(one('.toast[role=alert]').textContent).toContain('Could not reopen the chat window');
  expect(container.textContent).not.toMatch(/Private token|Three archived/);
  expect(host.reopen.mock.calls).toEqual([[{}], [{ receipt: next }]]);
  await undoClick(undo()[0]!);
  expect(host.reopen.mock.calls).toEqual([[{}], [{ receipt: next }], [{ receipt: next }]]);
});

it('rejects a pending permission, dismissed toast and delayed native callback after unmount', async () => {
  await mount({ busy: true });
  await closed({ receipt: first });
  const stale = undo()[0]!;
  await click('.toast-close');
  await undoClick(stale);
  await closed({ receipt: next });
  await act(async () => host.agent?.({ payload: {
    type: 'permission_requested',
    request: { id: 'pending', session_id: SESSION_ID, action: 'edit', target: 'main.rs' },
  } }));
  expect(undo()[0]?.disabled).toBe(true);
  await undoClick(undo()[0]!);
  const late = host.closed!;
  await act(async () => root.unmount());
  await act(async () => late({ payload: { receipt: SESSION_ID } }));
  expect(host.reopen).not.toHaveBeenCalled();
  expect(host.closed).toBeNull();
  root = createRoot(container);
});

it('retires only the exact native receipt after an ordinary open and ignores stale or malformed notices', async () => {
  await mount();
  await closed({ receipt: first });
  await closed({ receipt: next });
  const previous = undo()[0];
  const last = undo()[1];
  await act(async () => host.consumed!({ payload: { receipt: first, message: 'mixed' } }));
  await act(async () => host.consumed!({ payload: { receipt: SESSION_ID } }));
  expect(undo()).toEqual([previous, last]);
  await act(async () => host.consumed!({ payload: { receipt: next } }));
  await act(async () => host.consumed!({ payload: { receipt: next } }));
  expect(undo()).toEqual([previous]);
  await undoClick(last!);
  expect(host.reopen).not.toHaveBeenCalled();
  await undoClick(previous!);
  expect(host.reopen).toHaveBeenCalledExactlyOnceWith({ receipt: first });
});

it.each([false, true])('reviews the home path without a switch or draft loss and respects busy=%s', async busy => {
  await mount({ busy });
  const field = one('.composer-input') as HTMLTextAreaElement;
  await act(async () => setFieldValue(field, 'my draft', 8));
  await act(async () => window.dispatchEvent(new KeyboardEvent('keydown', {
    key: 'o', code: 'KeyO', bubbles: true, cancelable: true, ctrlKey: true, shiftKey: true,
  })));
  const row = '.palette-command-row[aria-label="Open home folder…"]';
  expect(one(row).getAttribute('aria-disabled') === 'true').toBe(busy);
  expect(home).not.toHaveBeenCalled();
  await click(row);
  if (busy) {
    expect(one('.workspace-dialog')).toBeNull();
    expect(home).not.toHaveBeenCalled();
  } else {
    expect(one('.palette-panel')).toBeNull();
    expect(home).toHaveBeenCalledOnce();
    expect((one('#workspace-path-input') as HTMLInputElement).value).toBe('/Users/demo');
    expect(one('.workspace-current').textContent).toContain('/work/demo');
    await act(async () => window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' })));
    expect(one('.workspace-dialog')).toBeNull();
  }
  expect(field.value).toBe('my draft');
  expect(host.invoke.mock.calls.filter(([name]) => name === 'open_workspace')).toEqual([]);
});

it('opens the folder dialog from Projects without browsing or abandoning the active draft', async () => {
  await mount();
  const field = one('.composer-input') as HTMLTextAreaElement;
  await act(async () => setFieldValue(field, 'Keep this draft', 15));
  await act(async () => window.dispatchEvent(new KeyboardEvent('keydown', {
    key: 'o', code: 'KeyO', bubbles: true, cancelable: true, ctrlKey: true, shiftKey: true,
  })));
  const row = one('.palette-command-row[aria-label="Open folder…"]');
  expect(row.querySelector('kbd')?.textContent).toBe('Ctrl+O');
  const input = one('.palette-search-input');
  await act(async () => {
    input.focus();
    input.dispatchEvent(new KeyboardEvent('keydown', {
      key: 'o', code: 'KeyO', bubbles: true, cancelable: true, ctrlKey: true,
    }));
  });
  expect(one('.palette-panel')).toBeNull();
  expect((one('#workspace-path-input') as HTMLInputElement).value).toBe('/work/demo');
  expect(home).not.toHaveBeenCalled();
  await act(async () => window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' })));
  expect(field.value).toBe('Keep this draft');
  expect(host.invoke.mock.calls.filter(([name]) => ['open_workspace', 'plugin:dialog|open'].includes(name))).toEqual([]);
});
