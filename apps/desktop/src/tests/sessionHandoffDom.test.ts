// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent, WorkspaceSnapshot } from '../contract';
import { setFieldValue } from '../lib/fieldEdit';
import { draftStorageKey, loadDrafts, saveDrafts } from '../lib/drafts';
import { assistantMessage, session, snapshot, textPart, userMessage, SESSION_ID_2 } from './fixtures';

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

const sender = session();
const receiver = session({ id: SESSION_ID_2, title: 'Independent review' });
const own = session({ id: 'aaaabbbb-cccc-4111-8111-ccccaaaabbbb', title: 'My new chat' });
const prompt = 'From the first chat\nReview the changes';
const handoff = {
  type: 'session_handoff', session_id: receiver.id, source_session_id: sender.id,
  title: receiver.title, workspace_path: '/work/demo', mode: 'build', model_id: receiver.model_id,
  created_at: receiver.created_at, prompt,
} as const;
const delta = {
  type: 'text_delta', session_id: receiver.id, message_id: 'answer', delta: 'Still reviewing',
} as const;
const finish = { type: 'turn_finished', session_id: receiver.id, reason: 'completed', steps: 1 } as const;
const admitted = () => snapshot({
  sessions: [sender, receiver], session: receiver,
  busy: true, running_session_ids: [receiver.id], running_session_id: receiver.id,
  messages: [userMessage('received', prompt, 1, receiver.id)],
});
const completed = () => snapshot({
  sessions: [sender, receiver], session: receiver,
  messages: [...admitted().messages, assistantMessage(delta.message_id, [textPart('Reviewed')], 2, receiver.id)],
});
let container: HTMLElement;
let root: Root;
let displayed: WorkspaceSnapshot;
const originalScroll = Element.prototype.scrollIntoView;
const get = (selector: string) => container.querySelector<HTMLElement>(selector)!;
const input = () => get('.composer-input') as HTMLTextAreaElement;
const row = () => get('.session-row[data-session-id="' + receiver.id + '"]');
const calls = (command: string) => host.invoke.mock.calls.filter(([name]) => name === command);
const emit = (...events: AgentEvent[]) => act(async () => {
  for (const payload of events) host.event?.({ payload });
});
const frame = () => act(async () => new Promise<void>((done) => requestAnimationFrame(() => done())));
const draft = (text: string) => act(async () => {
  input().focus();
  setFieldValue(input(), text, text.length);
});
const key = (key: string) => act(async () => {
  input().dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }));
});
const send = vi.fn();

beforeEach(() => {
  localStorage.clear();
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  host.event = null;
  send.mockReset();
  host.invoke.mockReset().mockImplementation(async (name: string) => {
    switch (name) {
      case 'bootstrap': return displayed;
      case 'load_session': return displayed = admitted();
      case 'send_prompt': return send();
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

async function mount(initial: WorkspaceSnapshot) {
  displayed = initial;
  await act(async () => root.render(createElement(App)));
}

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  Element.prototype.scrollIntoView = originalScroll;
  localStorage.clear();
  vi.unstubAllGlobals();
  for (const name of ['reply_permission', 'run_session_shell', 'send_prompt_to_session',
    'steer_prompt', 'cancel_turn', 'new_session']) expect(calls(name)).toHaveLength(0);
});

it('does not activate a blank receiver or adopt an unrelated first-send reply into a draft', async () => {
  await mount(snapshot({ session: null }));
  await draft('Unsaved work');
  const editor = input();
  expect(get('.new-thread-stage .new-thread-inner .composer-dock')).not.toBeNull();
  await emit({ ...handoff, prompt: null });
  expect(row()?.textContent).toContain(receiver.title);
  expect(row().querySelector('.session-row-running')).toBeNull();
  await emit(handoff, delta);
  await frame();
  expect(row().querySelector('.session-row-running')).not.toBeNull();
  expect(input()).toBe(editor);
  expect(document.activeElement).toBe(editor);
  expect(editor.value).toBe('Unsaved work');
  expect(container.textContent).not.toContain(delta.delta);
  expect(get('.turn-bubble-text')).toBeNull();
  displayed = snapshot({ session: null, sessions: [sender, receiver] });
  await emit(finish);
  expect(row().querySelector('.session-row-running')).toBeNull();
  expect(row().querySelector('.session-row-unread-dot')).not.toBeNull();
  expect(input()).toBe(editor);
  expect(editor.value).toBe('Unsaved work');
  expect(loadDrafts()[draftStorageKey(null)]).toBe('Unsaved work');
  expect(calls('load_session')).toHaveLength(0);
  expect(calls('send_prompt')).toHaveLength(0);
});

it('preserves the editor and selection across the first received prompt, streaming and finish sync', async () => {
  await mount(snapshot({ session: receiver, sessions: [sender, receiver] }));
  await draft('Still editing');
  const editor = input();
  editor.setSelectionRange(2, 5);
  await emit(handoff, handoff, delta);
  await frame();
  expect(input()).toBe(editor);
  expect(document.activeElement).toBe(editor);
  expect([editor.selectionStart, editor.selectionEnd]).toEqual([2, 5]);
  expect(get('.new-thread-stage')).toBeNull();
  expect(get('.composer-stage .composer-dock')).not.toBeNull();
  expect(get('.turn-bubble-text').textContent).toBe(prompt);
  expect(get('.md-streaming')?.textContent).toContain(delta.delta);
  displayed = completed();
  await emit(finish);
  expect(container.querySelectorAll('.turn-bubble-text')).toHaveLength(1);
  expect(get('.workbench-scroll').textContent).toContain('Reviewed');
  expect(input().value).toBe('Still editing');
  expect(loadDrafts()[draftStorageKey(receiver.id)]).toBe('Still editing');
  expect(calls('send_prompt')).toHaveLength(0);
});

it('keeps shell text unsent and intact if a first prompt arrives while editing it', async () => {
  await mount(snapshot({ session: receiver, sessions: [sender, receiver] }));
  await key('!');
  const field = get('[aria-label="Local shell command"]');
  expect(field).not.toBeNull();
  await draft('unfinished local command');
  await emit(handoff);
  expect(input()).toBe(field);
  expect(input().value).toBe('unfinished local command');
  expect(get('.turn-bubble-text').textContent).toBe(prompt);
});

it('buffers only the receiving stream and reconciles it when the user opens the receiver', async () => {
  saveDrafts({ [draftStorageKey(receiver.id)]: 'Receiver draft' });
  await mount(snapshot({ sessions: [sender, receiver], messages: [userMessage('old', 'Sender history', 1)] }));
  await draft('Sender draft');
  await emit(handoff, delta);
  await frame();
  expect(get('.workbench-scroll').textContent).not.toContain(delta.delta);
  expect(input().value).toBe('Sender draft');
  expect(calls('load_session')).toHaveLength(0);
  await act(async () => row().click());
  expect(get('.workbench-scroll').textContent).not.toContain('Sender history');
  expect(get('.md-streaming').textContent).toContain(delta.delta);
  expect(container.querySelectorAll('.turn-bubble-text')).toHaveLength(1);
  expect(input().value).toBe('Receiver draft');
  expect(loadDrafts()[draftStorageKey(sender.id)]).toBe('Sender draft');
  expect(calls('send_prompt')).toHaveLength(0);
});

it('keeps an unrelated handoff out of the first-send buffer and waits for the matching reply', async () => {
  await mount(snapshot({ session: null }));
  let finishSend!: (value: unknown) => void;
  send.mockReturnValueOnce(new Promise((resolve) => { finishSend = resolve; }));
  await draft('My message');
  await key('Enter');
  expect(send).toHaveBeenCalledOnce();
  await draft('Follow-up draft');
  await emit({ ...handoff, prompt: null }, handoff, delta, finish);
  expect(calls('bootstrap')).toHaveLength(1);
  expect(get('.turn-bubble-text').textContent).toBe('My message');
  expect(input().value).toBe('Follow-up draft');
  displayed = snapshot({ session: own, sessions: [own, sender, receiver], busy: true,
    running_session_id: own.id, running_session_ids: [own.id],
    messages: [userMessage('mine', 'My message', 1, own.id)] });
  await act(async () => finishSend({ session_id: own.id, created_workspace: displayed.workspace_path }));
  expect(input().value).toBe('Follow-up draft');
  expect(loadDrafts()[draftStorageKey(own.id)]).toBe('Follow-up draft');
  expect(loadDrafts()[draftStorageKey(receiver.id)]).toBeUndefined();
  expect(get('.workbench-scroll').textContent).not.toContain(delta.delta);
  expect(calls('load_session')).toHaveLength(0);
});

it('never surfaces a foreign project title, draft or assistant content in this workspace', async () => {
  await mount(snapshot({ session: null }));
  const listCount = calls('get_home_overview').length;
  await emit({ ...handoff, workspace_path: '/other', prompt: null },
    { ...handoff, workspace_path: '/other' }, delta);
  await frame();
  expect(row()).toBeNull();
  expect(container.textContent).not.toContain(receiver.title);
  expect(container.textContent).not.toContain(delta.delta);
  expect(calls('get_home_overview')).toHaveLength(listCount);
  expect(input().value).toBe('');
});

function holdNextSync() {
  const original = host.invoke.getMockImplementation()!;
  let resolve!: (result: WorkspaceSnapshot) => void;
  const pending = new Promise<WorkspaceSnapshot>((done) => { resolve = done; });
  let claimed = false;
  host.invoke.mockImplementation(async (name: string, ...args: unknown[]) => {
    if (name === 'bootstrap' && !claimed) {
      claimed = true;
      return pending;
    }
    return original(name, ...args);
  });
  return (result: WorkspaceSnapshot) => act(async () => resolve(result));
}

it('holds the focused prompt read-only through a slow finish refresh without admitting input or shortcuts', async () => {
  await mount(snapshot({ session: receiver, sessions: [sender, receiver] }));
  await draft('Keep the caret');
  const editor = input();
  editor.setSelectionRange(1, 4);
  await emit(handoff);
  const settle = holdNextSync();
  await emit(finish);
  expect(editor.disabled).toBe(false);
  expect(editor.readOnly).toBe(true);
  expect(editor.getAttribute('aria-disabled')).toBe('true');
  expect(document.activeElement).toBe(editor);
  await act(async () => {
    for (const [key, ctrlKey] of [['Enter', false], ['k', true], ['p', true], ['!', false]] as const) {
      const event = new KeyboardEvent('keydown', { key, ctrlKey, bubbles: true, cancelable: true });
      editor.dispatchEvent(event);
      expect(event.defaultPrevented).toBe(true);
    }
    const paste = new Event('paste', { bubbles: true, cancelable: true });
    const read = vi.fn();
    Object.defineProperty(paste, 'clipboardData', { value: { getData: read } });
    editor.dispatchEvent(paste);
    expect(paste.defaultPrevented).toBe(true);
    expect(read).not.toHaveBeenCalled();
  });
  expect(get('.palette-search-input, .quick-open, .shell-composer')).toBeNull();
  expect(send).not.toHaveBeenCalled();
  await settle(completed());
  expect(editor.readOnly).toBe(false);
  expect(document.activeElement).toBe(editor);
  expect(editor.value).toBe('Keep the caret');
  expect([editor.selectionStart, editor.selectionEnd]).toEqual([1, 4]);
});

it('does not let a slow sender refresh replace a newer receiving stream', async () => {
  const initial = snapshot({ session: receiver, sessions: [sender, receiver],
    running_session_id: sender.id, running_session_ids: [sender.id] });
  await mount(initial);
  await draft('Keep me');
  const settle = holdNextSync();
  await emit({ ...finish, session_id: sender.id });
  await emit(handoff, delta);
  displayed = admitted();
  await settle({ ...initial, running_session_id: null, running_session_ids: [] });
  await frame();
  expect(get('.md-streaming').textContent).toContain(delta.delta);
  expect(get('.turn-bubble-text').textContent).toBe(prompt);
  expect(container.querySelectorAll('.turn-bubble-text')).toHaveLength(1);
  expect(input().value).toBe('Keep me');
});

it('ignores a background completion snapshot pointing at a different active session', async () => {
  await mount(snapshot({ session: null }));
  await draft('My draft');
  await emit(handoff);
  displayed = completed();
  await emit(finish);
  expect(get('.new-thread-stage')).not.toBeNull();
  expect(input().value).toBe('My draft');
  expect(get('.turn-bubble-text')).toBeNull();
  expect(document.activeElement).toBe(input());
});
