// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent, SendPromptResult, WorkspaceSnapshot } from '../contract';
import { setFieldValue } from '../lib/fieldEdit';
import { loadQueueStore, queueForSession } from '../lib/followups';
import { PendingStop } from '../lib/pendingStop';
import { session, snapshot, SESSION_ID_2 } from './fixtures';

const host = vi.hoisted(() => ({
  invoke: vi.fn(),
  event: null as null | ((event: { payload: AgentEvent }) => void),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, receive: typeof host.event) => {
    if (name === 'agent-event') host.event = receive;
    return () => {};
  },
}));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const existing = session();
const own = session({ id: SESSION_ID_2, title: 'New conversation' });
const run = 'abcde123-abcd-4111-8111-fedcba654321';
const receipt = { session_id: own.id, created_workspace: '/work/demo', created_session_at: own.created_at, turn_id: run };
const originalScroll = Element.prototype.scrollIntoView;
let container: HTMLElement;
let root: Root;
let displayed: WorkspaceSnapshot;
let accept: (result: SendPromptResult) => void;
let reject: (reason: string) => void;
let stop: () => Promise<boolean>;
const input = () => container.querySelector<HTMLTextAreaElement>('.composer-input')!;
const button = (name: string) => container.querySelector<HTMLButtonElement>('button[aria-label="' + name + '"]')!;
const calls = (command: string) => host.invoke.mock.calls.filter(([name]) => name === command);
const emit = (payload: AgentEvent) => act(async () => { host.event?.({ payload }); });
const edit = (text: string) => act(async () => {
  input().focus();
  setFieldValue(input(), text, text.length);
});
const key = (key: string, ctrlKey = false) => act(async () => {
  input().dispatchEvent(new KeyboardEvent('keydown', { key, ctrlKey, bubbles: true, cancelable: true }));
});

beforeEach(() => {
  localStorage.clear();
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  host.event = null;
  stop = async () => true;
  host.invoke.mockReset().mockImplementation(async (name: string) => {
    switch (name) {
      case 'bootstrap': return displayed;
      case 'load_session': return displayed = snapshot();
      case 'send_prompt': return new Promise<SendPromptResult>((resolve, fail) => { accept = resolve; reject = fail; });
      case 'cancel_turn': return stop();
      case 'get_home_overview': return { workspace_path: displayed.workspace_path, projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_empty_sessions':
      case 'list_projects':
      case 'pending_questions':
      case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected host command');
    }
  });
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

async function start(first = true) {
  displayed = snapshot({ session: first ? null : existing });
  await act(async () => root.render(createElement(App)));
  await edit('Investigate a slow test');
  await key('Enter');
  expect(calls('send_prompt')).toHaveLength(1);
  expect(button('Stop').disabled).toBe(false);
}

afterEach(() => {
  vi.useRealTimers();
  act(() => root.unmount());
  container.remove();
  Element.prototype.scrollIntoView = originalScroll;
  localStorage.clear();
  vi.unstubAllGlobals();
  for (const name of ['reply_permission', 'run_session_shell', 'send_prompt_to_session',
    'steer_prompt', 'stop_session_turn', 'new_session']) expect(calls(name)).toHaveLength(0);
});

function dismiss(name: 'g' | 'Escape', repeat = false) {
  const event = new KeyboardEvent('keydown', {
    key: name, code: name === 'g' ? 'KeyG' : 'Escape', ctrlKey: name === 'g',
    bubbles: true, cancelable: true, repeat,
  });
  return act(async () => { document.activeElement!.dispatchEvent(event); });
}

it.each(['composer', 'worker'])('requires fresh keyboard activation on the %s Stop button', async surface => {
  const chat = surface === 'worker' ? { ...own, parent_id: existing.id } : own;
  displayed = snapshot({ session: chat, sessions: [existing, chat], busy: true,
    running_session_id: chat.id, running_session_ids: [chat.id] });
  await act(async () => root.render(createElement(App)));
  const target = container.querySelector<HTMLButtonElement>(surface === 'worker'
    ? '.worker-transcript .worker-transcript-actions button' : '.composer-stop')!;
  await act(async () => target.focus());
  for (const name of ['Enter', ' ']) {
    for (const init of [{ repeat: true }, { isComposing: true }, { keyCode: 229 }, {}]) {
      const event = new KeyboardEvent('keydown', { key: name, bubbles: true, cancelable: true, ...init });
      await act(async () => { target.dispatchEvent(event); });
      expect(event.defaultPrevented).toBe(Object.keys(init).length > 0);
      expect(document.activeElement).toBe(target);
    }
  }
  expect(calls('cancel_turn')).toHaveLength(0);
  await act(async () => target.click());
  expect(calls('cancel_turn')).toEqual([['cancel_turn', { sessionId: chat.id }]]);
  expect(calls('send_prompt')).toHaveLength(0);
});

it.each(['Escape', 'g'] as const)('requires a fresh %s after dismissing a suggestion during admission', async name => {
  await start(false);
  await edit('@unlisted');
  expect(container.querySelector('.composer-popup')).not.toBeNull();
  await dismiss(name);
  expect(container.querySelector('.composer-popup')).toBeNull();
  await dismiss(name, true);
  expect(input().value).toBe('@unlisted');
  expect(button('Stop').disabled).toBe(false);
  await act(async () => accept({ session_id: existing.id, turn_id: run }));
  expect(calls('cancel_turn')).toEqual([]);
  await dismiss(name, true);
  expect(calls('cancel_turn')).toEqual([]);
  await dismiss(name);
  expect(calls('cancel_turn')).toEqual([['cancel_turn', { sessionId: existing.id }]]);
  expect(calls('send_prompt')).toHaveLength(1);
});

it.each([true, false])('keeps dismissals local during IME and protects other running chats (active %s)', async active => {
  const running = active ? existing.id : own.id;
  displayed = snapshot({ sessions: [existing, own], session: existing, busy: true,
    running_session_id: running, running_session_ids: [running] });
  await act(async () => root.render(createElement(App)));
  await edit('/');
  await act(async () => { input().dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
  await dismiss('Escape');
  await dismiss('g');
  expect(calls('cancel_turn')).toEqual([]);
  await act(async () => { input().dispatchEvent(new CompositionEvent('compositionend', { bubbles: true })); });
  expect(container.querySelector('.composer-popup')).not.toBeNull();
  await dismiss('g');
  expect(container.querySelector('.composer-popup')).toBeNull();
  await dismiss('g', true);
  await dismiss('Escape', true);
  expect(calls('cancel_turn')).toEqual([]);
  await dismiss('Escape');
  expect(calls('cancel_turn')).toEqual(active ? [['cancel_turn', { sessionId: existing.id }]] : []);
  expect(calls('send_prompt')).toEqual([]);
  expect(input().value).toBe('/');
});

it.each(['click', 'shortcut'])('holds %s through first admission and keeps the migrated queue paused on a finish race', async (kind) => {
  localStorage.setItem('truongcode.ui.preferences.v2', JSON.stringify({ followUpBehavior: 'queue' }));
  await start();
  await edit('Keep this for later');
  await act(async () => button('Queue follow-up').click());
  const item = container.querySelector('[data-queue-item]')!;
  expect(item).not.toBeNull();
  await act(async () => {
    item.dispatchEvent(new KeyboardEvent('keydown', { key: 'g', ctrlKey: true, bubbles: true }));
  });
  expect(button('Stop').disabled).toBe(false);
  if (kind === 'click') await act(async () => button('Stop').click());
  else await key('g', true);
  expect(button('Stopping…').disabled).toBe(true);
  await key('g', true);
  await emit({ type: 'session_created', session_id: own.id, parent_id: null, workspace_path: '/work/demo',
    created_at: own.created_at, title: own.title, mode: own.mode, model_id: own.model_id });
  expect(calls('cancel_turn')).toEqual([]);
  await act(async () => accept(receipt));
  expect(calls('cancel_turn')).toEqual([['cancel_turn', { sessionId: own.id, expectedTurn: run }]]);
  displayed = snapshot({ sessions: [own, existing], session: own });
  await emit({ type: 'turn_finished', session_id: own.id, reason: 'completed', steps: 1 });
  await act(async () => new Promise<void>((resolve) => setTimeout(resolve, 180)));
  expect(queueForSession(loadQueueStore(), own.id).map((item) => item.text)).toEqual(['Keep this for later']);
  expect(calls('send_prompt')).toHaveLength(1);
});

it.each(['Escape', 'g'])('holds %s on an existing chat until its receipt, once', async (name) => {
  await start(false);
  await key(name, name === 'g');
  await key(name, name === 'g');
  expect(button('Stopping…').disabled).toBe(true);
  expect(calls('cancel_turn')).toEqual([]);
  await act(async () => accept({ session_id: existing.id, turn_id: run }));
  expect(calls('cancel_turn')).toEqual([['cancel_turn', { sessionId: existing.id, expectedTurn: run }]]);
});

it('restores a rejected optimistic first prompt without targeting another session', async () => {
  await start();
  await act(async () => button('Stop').click());
  await act(async () => reject('server refused the prompt'));
  expect(input().value).toBe('Investigate a slow test');
  expect(button('Stopping…')).toBeNull();
  expect(calls('cancel_turn')).toHaveLength(0);
});

it.each([
  { ...receipt, turn_id: undefined }, { ...receipt, created_workspace: '/elsewhere' },
  { ...receipt, session_id: existing.id }, { ...receipt, created_session_at: -1 },
])('never falls back to the displayed turn for an unverified receipt %#', async (result) => {
  await start();
  await key('Escape');
  await act(async () => accept(result));
  expect(calls('cancel_turn')).toHaveLength(0);
  expect(button('Stopping…')).toBeNull();
});

it('releases an expired Stop and does not replay it across a delayed acceptance', async () => {
  await start();
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'Date'] });
  await key('g', true);
  expect(button('Stopping…').disabled).toBe(true);
  await act(async () => vi.advanceTimersByTime(15_001));
  expect(button('Stop').disabled).toBe(false);
  await act(async () => accept(receipt));
  expect(calls('cancel_turn')).toEqual([]);
});

it('does not expose a failed cancel payload or lock out a fresh Stop', async () => {
  await start(false);
  stop = async () => { throw new Error('sensitive runtime detail'); };
  await key('Escape');
  await act(async () => accept({ session_id: existing.id, turn_id: run }));
  expect(container.textContent).not.toContain('sensitive runtime detail');
  expect(button('Stop').disabled).toBe(false);
  expect(calls('cancel_turn')).toHaveLength(1);
});

it('checks both clocks and session ownership even when WebView timers are suspended', () => {
  vi.useFakeTimers();
  const owner = { workspacePath: '/demo', activeSessionId: null, streamingTurnId: 'local' };
  const ticket = new PendingStop(owner);
  const expired = vi.fn();
  ticket.hold(expired);
  expect(ticket.visible({ ...owner, workspacePath: '/other' })).toBe(false);
  expect(ticket.visible({ ...owner, streamingTurnId: 'newer' })).toBe(false);
  expect(ticket.visible({ ...owner, activeSessionId: own.id })).toBe(false);
  expect(ticket.visible({ ...owner, activeSessionId: own.id }, own.id)).toBe(true);
  vi.setSystemTime(Date.now() + 16_000);
  expect(ticket.consume()).toBe(false);
  expect(expired).not.toHaveBeenCalled();
});

it('refreshes a lost confirmation once without sending another Stop', async () => {
  await start(false);
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'Date'] });
  let answer!: (value: boolean) => void;
  stop = () => new Promise<boolean>((resolve) => { answer = resolve; });
  await key('Escape');
  await act(async () => accept({ session_id: existing.id, turn_id: run }));
  expect(button('Stopping…').disabled).toBe(true);
  const count = calls('bootstrap').length;
  await act(async () => vi.advanceTimersByTime(5_001));
  expect(button('Stopping…')).toBeNull();
  expect(calls('bootstrap')).toHaveLength(count + 1);
  await act(async () => answer(false));
  expect(calls('bootstrap')).toHaveLength(count + 1);
  expect(calls('cancel_turn')).toHaveLength(1);
});

it('rejects an existing-session receipt for a different chat', async () => {
  await start(false);
  await key('Escape');
  await act(async () => accept({ session_id: own.id, turn_id: run }));
  expect(calls('cancel_turn')).toHaveLength(0);
  expect(button('Stopping…')).toBeNull();
});
