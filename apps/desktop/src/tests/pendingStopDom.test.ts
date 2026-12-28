// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent, SendPromptResult, WorkspaceSnapshot } from '../contract';
import { setFieldValue } from '../lib/fieldEdit';
import { enqueuePrompt, loadQueueStore, queueForSession, saveQueueStore } from '../lib/followups';
import { PendingStop } from '../lib/pendingStop';
import { beginOptimisticTurn, initialState } from '../lib/workbench';
import {
  assistantMessage, MESSAGE_ID, MESSAGE_ID_2, session, snapshot, SESSION_ID_2, textPart, userMessage,
} from './fixtures';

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

const foreground = 'Run this again';
const prefix = [userMessage(MESSAGE_ID, foreground), assistantMessage(MESSAGE_ID_2, [textPart('Older response')])];
const previous = () => snapshot({ sessions: [existing, own], messages: prefix, steer_turn_id: null });
const prompts = () => Array.from(container.querySelectorAll('.turn-bubble-text'), row => row.textContent);
const finishHidden = () => emit({ type: 'turn_finished', session_id: own.id, reason: 'completed', steps: 1 });
const beginForeground = async () => {
  displayed = { ...previous(), running_session_ids: [own.id], running_session_id: own.id };
  await act(async () => root.render(createElement(App)));
  await edit(foreground);
  await key('Enter');
  expect(prompts()).toEqual([foreground, foreground]);
  displayed = previous();
};
const admitForeground = () => act(async () => accept({ session_id: existing.id, turn_id: run }));

it.each(['pending', 'idle', 'busy'])('keeps two same-text prompts during a %s background refresh and adopts the real row once', async when => {
  await beginForeground();
  if (when !== 'pending') await admitForeground();
  if (when === 'busy') displayed = {
    ...displayed, busy: true, running_session_id: existing.id, running_session_ids: [existing.id], steer_turn_id: run,
  };
  await finishHidden();
  expect(calls('bootstrap')).toHaveLength(2);
  expect(prompts()).toEqual([foreground, foreground]);
  expect(button('Stop').disabled).toBe(false);
  if (when === 'pending') await admitForeground();
  const message = 'aaaa3333-1111-4111-a111-111111111111';
  await emit({ type: 'text_delta', session_id: existing.id, message_id: message, delta: 'New response' });
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 90)); });
  expect(container.textContent).toContain('New response');
  expect(prompts()).toEqual([foreground, foreground]);
  displayed = {
    ...previous(), messages: [
      ...prefix, userMessage('aaaa4444-1111-4111-a111-111111111111', foreground),
      assistantMessage(message, [textPart('New response')]),
    ],
  };
  await emit({ type: 'turn_finished', session_id: existing.id, reason: 'completed', steps: 1 });
  expect(button('Stop')).toBeNull();
  expect(prompts()).toEqual([foreground, foreground]);
  expect(container.textContent?.match(/New response/g)).toHaveLength(1);
  expect(calls('send_prompt')).toHaveLength(1);
});

it.each(['decline', 'stop'])('retains the exact pending %s across a hidden completion', async action => {
  await beginForeground();
  if (action === 'stop') await key('Escape');
  await finishHidden();
  expect(prompts()).toEqual([foreground, foreground]);
  expect(calls('cancel_turn')).toHaveLength(0);
  if (action === 'stop') {
    expect(button('Stopping…').disabled).toBe(true);
    await admitForeground();
    expect(calls('cancel_turn')).toEqual([['cancel_turn', { sessionId: existing.id, expectedTurn: run }]]);
  } else {
    await act(async () => reject('Refused'));
    expect(prompts()).toEqual([foreground]);
    expect(input().value).toBe(foreground);
    expect(button('Stop')).toBeNull();
  }
  expect(calls('send_prompt')).toHaveLength(1);
});

it.each(['accepted', 'refused', 'completed'])('ignores a stale hidden refresh after the displayed send was %s', async when => {
  await beginForeground();
  let release!: (result: WorkspaceSnapshot) => void;
  const original = host.invoke.getMockImplementation()!;
  host.invoke.mockImplementation(async (...args) => {
    if (args[0] === 'bootstrap' && !release) return new Promise(resolve => { release = resolve; });
    return original(...args);
  });
  await finishHidden();
  expect(calls('bootstrap')).toHaveLength(2);
  if (when === 'refused') await act(async () => reject('Refused'));
  else await admitForeground();
  if (when === 'completed') {
    displayed = {
      ...previous(), messages: [
        ...prefix, userMessage('saved', foreground), assistantMessage('reply', [textPart('Confirmed response')]),
      ],
    };
    await emit({ type: 'turn_finished', session_id: existing.id, reason: 'completed', steps: 1 });
  }
  await act(async () => release(previous()));
  expect(prompts()).toEqual(when === 'refused' ? [foreground] : [foreground, foreground]);
  if (when === 'refused') {
    // A refresh was in flight at refusal. The existing recovery card
    // requires explicit restoration after that interruption.
    expect(input().value).toBe('');
    const restore = container.querySelector<HTMLButtonElement>('.composer-recovery .button')!;
    expect(restore.disabled).toBe(false);
    await act(async () => restore.click());
    expect(container.querySelector('.composer-recovery')).toBeNull();
  }
  expect(input().value).toBe(when === 'refused' ? foreground : '');
  if (when === 'accepted') expect(button('Stop').disabled).toBe(false);
  else expect(button('Stop')).toBeNull();
  if (when === 'completed') expect(container.textContent).toContain('Confirmed response');
  expect(calls('send_prompt')).toHaveLength(1);
});

it.each(['rewritten', 'different message', 'changed response', 'recreated', 'worker'])(
  'never overlays a pending request on %s history', async cause => {
    await beginForeground();
    if (cause === 'rewritten') displayed.messages = [userMessage(MESSAGE_ID, 'Replaced'), prefix[1]];
    if (cause === 'different message') displayed.messages = [userMessage(run, foreground), prefix[1]];
    if (cause === 'changed response') displayed.messages = [prefix[0], assistantMessage(MESSAGE_ID_2, [textPart('Changed')])];
    if (cause === 'recreated') displayed.session = session({ created_at: existing.created_at + 1 });
    if (cause === 'worker') displayed.session = session({ parent_id: own.id });
    await finishHidden();
    expect(prompts()).toHaveLength(1);
    await admitForeground();
    expect(prompts()).toHaveLength(1);
    expect(calls('cancel_turn')).toHaveLength(0);
  },
);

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

it.each([
  { first: true, wait: 15_001 }, { first: false, wait: 15_001 },
  { first: true, wait: 61_000 }, { first: false, wait: 61_000 },
  { first: true, wait: 'suspended' }, { first: false, wait: 'suspended' },
])('holds only the same pending send through $wait ms, first=$first', async ({ first, wait }) => {
  await start(first);
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'Date'] });
  await key('g', true);
  expect(button('Stopping…').disabled).toBe(true);
  if (typeof wait === 'number') await act(async () => { vi.advanceTimersByTime(wait); });
  else vi.setSystemTime(Date.now() + 61_000);
  expect(calls('cancel_turn')).toEqual([]);
  expect(button('Stopping…').disabled).toBe(true);
  await key('Escape');
  const result = first ? receipt : { session_id: existing.id, turn_id: run };
  await act(async () => accept(result));
  expect(calls('cancel_turn')).toEqual([['cancel_turn', { sessionId: result.session_id, expectedTurn: run }]]);
  expect(calls('send_prompt')).toHaveLength(1);
  expect(calls('stop_session_turn')).toEqual([]);
});

it.each([0, 15_001])('releases a retired Stop without replaying it across a delayed acceptance at %i ms', async delay => {
  await beginForeground();
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'Date'] });
  await key('g', true);
  expect(button('Stopping…').disabled).toBe(true);
  displayed = {
    ...previous(), busy: true, running_session_id: existing.id, running_session_ids: [existing.id],
    session: { ...existing, created_at: existing.created_at + 1 },
    steer_turn_id: '11111111-2222-4333-8444-555555555555',
  };
  await finishHidden();
  await act(async () => { vi.advanceTimersByTime(delay); });
  expect(button('Stop').disabled).toBe(false);
  await admitForeground();
  expect(calls('cancel_turn')).toEqual([]);
});

it('retains a displayed queued Stop across multiple checks without interrupting or delivering the tail', async () => {
  displayed = snapshot();
  const target = {
    kind: 'chat' as const, workspace: displayed.workspace_path, sessionId: existing.id, createdAt: existing.created_at,
  };
  const head = enqueuePrompt(loadQueueStore(), existing.id, 'Read this file', { target }).store;
  saveQueueStore(enqueuePrompt(head, existing.id, 'Later', { target }).store);
  await act(async () => root.render(createElement(App)));
  await act(async () => button('Send next queued prompt').click());
  expect(calls('send_prompt')).toHaveLength(1);
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'Date'] });
  await act(async () => button('Stop').click());
  await act(async () => { vi.advanceTimersByTime(30_001); });
  expect(button('Stopping…').disabled).toBe(true);
  expect(calls('cancel_turn')).toEqual([]);
  await admitForeground();
  expect(calls('cancel_turn')).toEqual([['cancel_turn', { sessionId: existing.id, expectedTurn: run }]]);
  await emit({ type: 'turn_finished', session_id: existing.id, reason: 'completed', steps: 1 });
  await act(async () => { vi.advanceTimersByTime(5_001); });
  expect(queueForSession(loadQueueStore(), existing.id).map(row => row.text)).toEqual(['Later']);
  expect(calls('send_prompt')).toHaveLength(1);
});

it('does not revive a hold if its live invocation disappears at a check', () => {
  vi.useFakeTimers();
  const ticket = new PendingStop({ workspacePath: '/demo', activeSessionId: own.id, streamingTurnId: 'local' });
  const expired = vi.fn();
  const active = vi.fn().mockReturnValueOnce(true).mockReturnValueOnce(false).mockReturnValue(true);
  ticket.hold(expired, active);
  vi.advanceTimersByTime(15_001);
  expect(expired).not.toHaveBeenCalled();
  vi.advanceTimersByTime(15_001);
  expect(expired).toHaveBeenCalledOnce();
  expect(active.mock.calls).toEqual([[own.id], [own.id]]);
  expect(ticket.consume(own.id)).toBe(false);
});

it('does not mistake a repeated prompt or a reused ticket number for the same request', () => {
  const board = { ...initialState(), activeSession: existing, activeSessionId: existing.id };
  const original = beginOptimisticTurn(board, 'Again', 1);
  const another = beginOptimisticTurn(board, 'Again', 1);
  const ticket = new PendingStop(original);
  expect(another.streamingTurnId).toEqual(original.streamingTurnId);
  expect(ticket.visible({ ...original, turns: [...original.turns] })).toBe(true);
  expect(ticket.visible(another)).toBe(false);
  expect(ticket.visible({ ...original, activeSession: { ...existing, created_at: existing.created_at + 1 } })).toBe(false);
});

it.each([
  { turn_id: run, created_workspace: '/another' }, { turn_id: run, created_session_at: existing.created_at + 1 },
  { turn_id: '00000000-0000-0000-0000-000000000000' }, { turn_id: 'bad' },
])('never interrupts a saved chat using a conflicting or malformed late receipt %#', async result => {
  await start(false);
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'Date'] });
  await key('Escape');
  await act(async () => { vi.advanceTimersByTime(15_001); });
  await act(async () => accept({ session_id: existing.id, ...result }));
  expect(calls('cancel_turn')).toEqual([]);
  expect(button('Stop').disabled).toBe(false);
});

it('discards the hold when a first send has already finished by the time its receipt is confirmed', async () => {
  await start();
  await key('Escape');
  await emit({ type: 'turn_finished', session_id: own.id, reason: 'completed', steps: 1 });
  await act(async () => accept(receipt));
  expect(calls('cancel_turn')).toEqual([]);
});

it('drops an unmounted hold before a suspended WebView resumes', async () => {
  await start();
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'Date'] });
  await key('Escape');
  await act(async () => root.render(null));
  vi.setSystemTime(Date.now() + 61_000);
  await act(async () => accept(receipt));
  expect(calls('cancel_turn')).toEqual([]);
});

it('releases an unverified hold once when its original deadline expires', () => {
  vi.useFakeTimers();
  const ticket = new PendingStop({ workspacePath: '/demo', activeSessionId: null, streamingTurnId: 'local' });
  const expired = vi.fn();
  ticket.hold(expired);
  vi.advanceTimersByTime(15_001);
  expect(expired).toHaveBeenCalledOnce();
  expect(ticket.consume()).toBe(false);
  vi.advanceTimersByTime(15_001);
  expect(expired).toHaveBeenCalledOnce();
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
