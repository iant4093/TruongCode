// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent, PendingQuestion, PendingSecretRequest, WorkspaceSnapshot } from '../contract';
import {
  assistantMessage, MESSAGE_ID, MESSAGE_ID_2, NOW, SESSION_ID, SESSION_ID_2, session, snapshot, textPart, userMessage,
} from './fixtures';

const host = vi.hoisted(() => ({
  invoke: vi.fn(), bootstrap: vi.fn(),
  listeners: new Map<string, (event: { payload: unknown }) => void>(),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, receive: (event: { payload: unknown }) => void) => {
    host.listeners.set(name, receive);
    return () => { if (host.listeners.get(name) === receive) host.listeners.delete(name); };
  },
}));

const scroll = Element.prototype.scrollIntoView;
const prompt = userMessage(MESSAGE_ID, 'Check this', NOW);
const visible = session();
const other = session({ id: SESSION_ID_2 });
const busy = snapshot({
  session: visible, sessions: [visible, other], busy: true, messages: [prompt],
  running_session_id: SESSION_ID, running_session_ids: [SESSION_ID, SESSION_ID_2],
});
const details = { session_id: SESSION_ID, message_id: MESSAGE_ID_2 };
const emit = (payload: AgentEvent) => host.listeners.get('agent-event')!({ payload });
const delta = (text: string) => emit({ type: 'text_delta', ...details, delta: text });
let root: Root;
let hostNode: HTMLDivElement;
let visibility: 'visible' | 'hidden' | undefined;
const switchTo = (next: typeof visibility) => {
  visibility = next;
  document.dispatchEvent(new Event('visibilitychange'));
};
const advance = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const feed = () => hostNode.querySelector('.turn-feed')?.textContent ?? '';

beforeEach(() => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'requestAnimationFrame', 'cancelAnimationFrame'] });
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  visibility = 'hidden';
  Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => visibility });
  Object.defineProperty(document, 'hidden', {
    configurable: true, get: () => visibility === undefined ? undefined : visibility === 'hidden',
  });
  Element.prototype.scrollIntoView = vi.fn();
  localStorage.clear();
  host.bootstrap.mockReset().mockResolvedValue(busy);
  host.invoke.mockReset().mockImplementation(async (name: string) => {
    switch (name) {
      case 'bootstrap': return host.bootstrap();
      case 'get_home_overview': return { workspace_path: busy.workspace_path, projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_empty_sessions': case 'prune_empty_sessions': case 'list_projects':
      case 'pending_questions': case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected native request');
    }
  });
  hostNode = document.createElement('div');
  document.body.append(hostNode);
  root = createRoot(hostNode);
});

afterEach(() => {
  act(() => root.unmount());
  expect(host.listeners.has('agent-event')).toBe(false);
  expect(JSON.stringify(localStorage)).not.toContain('only-live');
  expect(host.invoke.mock.calls.filter(([name]) => [
    'send_prompt', 'cancel_turn', 'reply_permission', 'answer_question', 'answer_secret_request',
  ].includes(name))).toEqual([]);
  hostNode.remove();
  localStorage.clear();
  Reflect.deleteProperty(document, 'visibilityState');
  Reflect.deleteProperty(document, 'hidden');
  Element.prototype.scrollIntoView = scroll;
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

async function mount() {
  await act(async () => root.render(createElement(App)));
  await advance(100);
  expect(host.listeners.has('agent-event')).toBe(true);
}

it('suspends pending frames on hide and immediately restores text and reasoning in order for only this chat', async () => {
  visibility = 'visible';
  await mount();
  act(() => {
    delta('only-live');
    switchTo('hidden');
    emit({ ...details, type: 'reasoning_delta', delta: 'notes' });
    emit({ ...details, type: 'text_delta', session_id: SESSION_ID_2, delta: 'other session' });
    delta('latest');
  });
  await advance(1200);
  expect(feed()).toBe('');
  act(() => switchTo('visible'));
  const blocks = hostNode.querySelectorAll('.turn-feed .md-body p, .turn-feed .reasoning-body, .turn-feed .md-streaming');
  expect(Array.from(blocks, (el) => el.textContent)).toEqual(['only-live', 'notes', 'latest']);
  expect(feed()).not.toContain('other session');
  act(() => delta(' suffix'));
  await advance(60);
  expect(feed()).toContain('latest suffix');
});

it('keeps the normal frame and fallback behavior on hosts without document visibility', async () => {
  visibility = undefined;
  await mount();
  act(() => delta('only-live'));
  await advance(60);
  expect(feed()).toBe('only-live');
});

it.each(['step', 'tool', 'permission', 'question', 'secret'] as const)(
  'flushes the hidden tail before a %s boundary without waiting for a frame', async (boundary) => {
    await mount();
    act(() => delta('only-live'));
    await advance(500);
    expect(feed()).toBe('');
    const request = { id: MESSAGE_ID, session_id: SESSION_ID, call_id: 'call', created_at: NOW };
    await act(async () => {
      switch (boundary) {
        case 'tool':
          emit({ type: 'tool_call_started', ...details, call_id: 'tool', name: 'read', arguments: { path: 'demo.rs' } });
          break;
        case 'step':
          emit({ type: 'step_finished', ...details, step: 1, model_id: visible.model_id, cost_usd: 0,
            usage: { input_tokens: 1, output_tokens: 2, cache_read_tokens: 0, cache_write_tokens: 0 } });
          break;
        case 'permission':
          emit({ type: 'permission_requested', request: { ...request, action: 'read', target: 'demo.rs' } });
          break;
        case 'question': {
          const payload: PendingQuestion = { ...request, questions: [
            { question: 'Which?', options: [{ label: 'One' }, { label: 'Two' }], custom: true, multiple: false },
          ] };
          host.listeners.get('question-asked')!({ payload });
          break;
        }
        case 'secret': {
          const payload: PendingSecretRequest = { ...request, name: 'DEMO_SAMPLE', scope: 'project' };
          host.listeners.get('secret-requested')!({ payload });
          break;
        }
      }
    });
    expect(feed()).toContain('only-live');
    act(() => switchTo('visible'));
    expect(feed().match(/only-live/g)).toHaveLength(1);
  },
);

it.each(['completed', 'cancelled', 'error'] as const)(
  'settles a hidden %s turn with its last delta before resync, ignoring late output', async (reason) => {
    await mount();
    let finish!: (data: WorkspaceSnapshot) => void;
    host.bootstrap.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
    act(() => {
      delta('only-live');
      delta(' last');
      emit({ type: 'turn_finished', session_id: SESSION_ID, steps: 1, reason });
    });
    expect(feed()).toContain('only-live last');
    expect(hostNode.querySelector('.turn.is-streaming')).toBeNull();
    act(() => { delta('late output'); switchTo('visible'); });
    expect(feed()).not.toContain('late output');
    await act(async () => finish(snapshot({
      messages: [prompt, assistantMessage(MESSAGE_ID_2, [textPart('only-live last')], NOW + 1)],
    })));
    expect(feed().match(/only-live last/g)).toHaveLength(1);
  },
);
