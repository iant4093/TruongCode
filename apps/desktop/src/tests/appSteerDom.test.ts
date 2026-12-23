// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent, WorkspaceSnapshot } from '../contract';
import { setFieldValue } from '../lib/fieldEdit';
import { loadQueueStore, queueForSession } from '../lib/followups';
import { MESSAGE_ID, MESSAGE_ID_2, SESSION_ID, SESSION_ID_2, session, snapshot, userMessage } from './fixtures';

const bridge = vi.hoisted(() => ({
  invoke: vi.fn(), steer: vi.fn(), resolve: vi.fn(), run: vi.fn(),
  receive: null as null | ((event: { payload: AgentEvent }) => void),
}));
vi.mock('@tauri-apps/api/core', () => bridge);
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, callback: typeof bridge.receive) => {
    if (name === 'agent-event') bridge.receive = callback;
    return () => {};
  },
}));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));

const run = 'eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee';
const owner = { session_id: SESSION_ID, workspace_path: '/work/demo', created_at: session().created_at };
const accepted = { session_id: SESSION_ID, message_id: MESSAGE_ID_2 };
let displayed: WorkspaceSnapshot;
let root: Root;
let host: HTMLElement;
const originalScroll = Element.prototype.scrollIntoView;
const get = (selector: string) => host.querySelector<HTMLElement>(selector)!;
const field = () => get('.composer-input') as HTMLTextAreaElement;
const edit = (text: string) => act(async () => {
  field().focus();
  setFieldValue(field(), text, text.length);
});
const submit = (init: KeyboardEventInit = {}) => act(async () => {
  field().dispatchEvent(new KeyboardEvent('keydown', {
    key: 'Enter', code: 'Enter', cancelable: true, bubbles: true, ...init,
  }));
});
const emit = (payload: AgentEvent) => act(async () => bridge.receive!({ payload }));
const sends = () => bridge.invoke.mock.calls.filter(([name]) =>
  ['send_prompt', 'steer_prompt', 'steer_active_turn', 'steer_session_prompt', 'send_prompt_to_session'].includes(name));
const queued = () => queueForSession(loadQueueStore(), SESSION_ID);
const busy = (overrides: Partial<WorkspaceSnapshot> = {}) => snapshot({
  busy: true, running_session_id: SESSION_ID, running_session_ids: [SESSION_ID],
  steer_turn_id: run, messages: [userMessage(MESSAGE_ID, 'Original request')], ...overrides,
});
const idle = () => snapshot({ steer_turn_id: null });

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  localStorage.clear();
  Element.prototype.scrollIntoView = vi.fn();
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  bridge.receive = null;
  bridge.steer.mockReset().mockResolvedValue(accepted);
  bridge.resolve.mockReset().mockResolvedValue(run);
  bridge.run.mockReset().mockResolvedValue({ session_id: SESSION_ID, turn_id: run });
  bridge.invoke.mockReset().mockImplementation(async (name: string, args: unknown) => {
    switch (name) {
      case 'bootstrap': return displayed;
      case 'steer_active_turn': return bridge.steer(args);
      case 'current_steer_turn': return bridge.resolve(args);
      case 'steer_prompt': return accepted;
      case 'send_prompt': return bridge.run(args);
      case 'get_home_overview': return { workspace_path: '/work/demo', sessions: [], projects: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_empty_sessions':
      case 'list_projects':
      case 'pending_questions':
      case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected host command');
    }
  });
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  Element.prototype.scrollIntoView = originalScroll;
  localStorage.clear();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function mount(source = busy()) {
  displayed = source;
  await act(async () => root.render(createElement(App)));
}

it('targets the exact displayed run and admits one direct steer, preserving a newer composer edit', async () => {
  await mount();
  let finish!: (value: typeof accepted) => void;
  bridge.steer.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  await edit('Original steer');
  await submit();
  await submit();
  expect(sends()).toEqual([['steer_active_turn', { request: { ...owner, turn_id: run, prompt: 'Original steer' } }]]);
  await edit('A later edit');
  await act(async () => finish(accepted));
  expect(field().value).toBe('A later edit');
  expect(host.textContent).toContain('Original steer');
  expect(bridge.resolve).not.toHaveBeenCalled();
  expect(queued()).toEqual([]);
});

it.each(['rejected', 'mismatch', 'invalid', 'null', 'malformed'])('keeps the original text without queue fallback after a %s target', async kind => {
  await mount(busy({ steer_turn_id: kind === 'null' ? null : kind === 'invalid' ? 'bad' : run }));
  if (kind === 'mismatch') bridge.steer.mockResolvedValueOnce({ ...accepted, session_id: SESSION_ID_2 });
  if (kind === 'malformed') bridge.steer.mockResolvedValueOnce({ ...accepted, message_id: '' });
  if (kind === 'rejected') bridge.steer.mockRejectedValueOnce('No turn is running in this session.');
  await edit('Keep my draft');
  await submit();
  expect(sends().map(([name]) => name)).toEqual(['null', 'invalid'].includes(kind) ? [] : ['steer_active_turn']);
  expect(field().value).toBe('Keep my draft');
  expect(queued()).toEqual([]);
  expect(bridge.resolve).not.toHaveBeenCalled();
});

it('uses an accepted local send receipt for the next steer, without resolving an ambient run', async () => {
  await mount(idle());
  await edit('Start a turn');
  await submit();
  expect(bridge.run).toHaveBeenCalledOnce();
  await edit('Follow the receipt');
  await submit();
  expect(bridge.steer).toHaveBeenCalledExactlyOnceWith({ request: {
    ...owner, turn_id: run, prompt: 'Follow the receipt',
  } });
  expect(field().value).toBe('');
  expect(bridge.resolve).not.toHaveBeenCalled();
});

it('recovers an event-started run before submission and ignores later synthetic events in that run', async () => {
  await mount(idle());
  await emit({ type: 'steer_injected', session_id: SESSION_ID, message_id: MESSAGE_ID, text: 'Job started' });
  expect(bridge.resolve).toHaveBeenCalledExactlyOnceWith({ request: owner });
  await emit({ type: 'steer_injected', session_id: SESSION_ID, message_id: SESSION_ID_2, text: 'Job progressed' });
  await edit('Follow that job');
  await submit();
  expect(bridge.steer).toHaveBeenCalledExactlyOnceWith({ request: {
    ...owner, turn_id: run, prompt: 'Follow that job',
  } });
  expect(bridge.resolve).toHaveBeenCalledOnce();
});

it('does not bind a late event recovery to a subsequent turn or refresh its ID on rejection', async () => {
  let finish!: (id: string) => void;
  bridge.resolve.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  await mount(idle());
  await emit({ type: 'steer_injected', session_id: SESSION_ID, message_id: MESSAGE_ID, text: 'Started' });
  expect(bridge.resolve).toHaveBeenCalledOnce();
  displayed = busy({ steer_turn_id: null });
  await emit({ type: 'turn_finished', session_id: SESSION_ID, steps: 1, reason: 'completed' });
  await act(async () => finish(run));
  await edit('Keep the next request');
  await submit();
  expect(sends()).toEqual([]);
  expect(bridge.resolve).toHaveBeenCalledOnce();
  expect(field().value).toBe('Keep the next request');
});

it('keeps the original direct command only for a host without the field', async () => {
  const old = busy();
  delete old.steer_turn_id;
  await mount(old);
  await edit('Legacy prompt');
  await submit();
  expect(sends()).toEqual([['steer_prompt', { prompt: 'Legacy prompt' }]]);
  expect(bridge.resolve).not.toHaveBeenCalled();
});

it('binds a first-turn steer only after the workspace and new owner have been confirmed', async () => {
  bridge.run.mockResolvedValueOnce({
    session_id: SESSION_ID, turn_id: run,
    created_workspace: owner.workspace_path, created_session_at: owner.created_at,
  });
  await mount({ ...idle(), sessions: [], session: null });
  await edit('Create a chat');
  await submit();
  expect(bridge.run).toHaveBeenCalledOnce();
  await edit('Use the same turn');
  await submit();
  expect(bridge.steer).toHaveBeenCalledExactlyOnceWith({ request: {
    ...owner, turn_id: run, prompt: 'Use the same turn',
  } });
  expect(bridge.resolve).not.toHaveBeenCalled();
});

it('does not retarget a submit when the displayed turn ends before command expansion settles', async () => {
  await mount();
  await edit('Left in place');
  displayed = busy({ steer_turn_id: MESSAGE_ID_2 });
  await act(async () => {
    field().dispatchEvent(new KeyboardEvent('keydown', {
      key: 'Enter', code: 'Enter', cancelable: true, bubbles: true,
    }));
    bridge.receive!({ payload: { type: 'turn_finished', session_id: SESSION_ID, steps: 1, reason: 'completed' } });
  });
  expect(sends()).toEqual([]);
  expect(queued()).toEqual([]);
  expect(field().value).toBe('Left in place');
});
