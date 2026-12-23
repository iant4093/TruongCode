// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent, WorkspaceSnapshot } from '../contract';
import { setFieldValue } from '../lib/fieldEdit';
import { PREFS_STORAGE_KEY } from '../lib/preferences';
import { FOLLOWUPS_STORAGE_KEY, loadQueueStore, queueForSession } from '../lib/followups';
import { MESSAGE_ID, MESSAGE_ID_2, SESSION_ID, SESSION_ID_2, session, snapshot, userMessage } from './fixtures';

const bridge = vi.hoisted(() => ({
  invoke: vi.fn(), steer: vi.fn(), resolve: vi.fn(), run: vi.fn(), delivered: vi.fn(),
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
  bridge.delivered.mockReset().mockResolvedValue(null);
  bridge.run.mockReset().mockResolvedValue({ session_id: SESSION_ID, turn_id: run });
  bridge.invoke.mockReset().mockImplementation(async (name: string, args: unknown) => {
    switch (name) {
      case 'bootstrap': return displayed;
      case 'load_session': return displayed;
      case 'steer_active_turn': return bridge.steer(args);
      case 'current_steer_turn': return bridge.resolve(args);
      case 'queued_steer_delivered': return bridge.delivered(args);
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

const choose = (index: number) => get('[data-queue-index="' + index + '"] [data-queue-steer]') as HTMLButtonElement;
const confirm = () => get('.is-reviewing .button-primary') as HTMLButtonElement;
const take = async (text: string) => {
  await edit(text);
  await submit({ altKey: true });
  expect(field().value).toBe('');
};
const showReview = async (index = 0) => {
  expect(choose(index)).not.toBeNull();
  await act(async () => { choose(index).focus(); choose(index).click(); });
  expect(confirm()).not.toBeNull();
};
const inject = (text: string, id = MESSAGE_ID_2, chat = SESSION_ID) => emit({
  type: 'steer_injected', session_id: chat, message_id: id, text,
});
const finishRun = async () => {
  displayed = idle();
  await emit({ type: 'turn_finished', session_id: SESSION_ID, reason: 'completed', steps: 2 });
};

it('reviews the exact non-head prompt and keeps every item until matching injection, without touching the draft', async () => {
  await mount();
  const prompt = 'Check this\n' + 'γ'.repeat(240) + '\n  last line';
  await take('Later A');
  await take(prompt);
  await take('Later B');
  const before = queued();
  await edit('Unrelated editor');
  await showReview(1);
  const preview = get('.followup-steer-preview');
  expect(document.activeElement).toBe(preview);
  expect(preview.textContent).toBe(prompt);
  expect(get('.followup-steer-destination').textContent).toContain(session().title);
  expect(get('.followup-steer-destination').textContent).toContain(session().model_id);
  await act(async () => {
    preview.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, repeat: true }));
  });
  expect(sends()).toEqual([]);
  const click = confirm();
  await act(async () => { click.click(); click.click(); });
  expect(sends()).toEqual([['steer_active_turn', { request: { ...owner, turn_id: run, prompt } }]]);
  expect(queued()).toEqual(before);
  expect(get('.followup-queue-clear').hasAttribute('disabled')).toBe(true);
  await inject(prompt, MESSAGE_ID, SESSION_ID);
  await inject(prompt, MESSAGE_ID_2, SESSION_ID_2);
  await inject('Different text');
  expect(queued()).toEqual(before);
  await inject(prompt);
  expect(queued()).toEqual([before[0], before[2]]);
  expect(field().value).toBe('Unrelated editor');
  expect(bridge.delivered).not.toHaveBeenCalled();
  expect(bridge.resolve).not.toHaveBeenCalled();
});

it('matches a broadcast that beats the admission receipt without consuming an unrelated message', async () => {
  let resolve!: (value: typeof accepted) => void;
  bridge.steer.mockReturnValueOnce(new Promise(done => { resolve = done; }));
  await mount();
  await take('Release only me');
  await showReview();
  await act(async () => confirm().click());
  await inject('Release only me');
  expect(queued()).toHaveLength(1);
  await act(async () => resolve(accepted));
  expect(queued()).toHaveLength(0);
  expect(bridge.delivered).not.toHaveBeenCalled();
  expect(bridge.steer).toHaveBeenCalledOnce();
});

it.each([true, false, null])('checks a missing injection once after the turn ends and keeps uncertain delivery %s', async (persisted) => {
  bridge.delivered.mockResolvedValueOnce(persisted);
  await mount();
  await take('Hold me');
  await showReview();
  await act(async () => confirm().click());
  expect(bridge.delivered).not.toHaveBeenCalled();
  await finishRun();
  expect(bridge.delivered).toHaveBeenCalledExactlyOnceWith({
    request: { ...owner, message_id: MESSAGE_ID_2, prompt: 'Hold me' },
  });
  expect(queued().map(item => item.text)).toEqual(persisted ? [] : ['Hold me']);
  expect(sends().map(([name]) => name)).toEqual(['steer_active_turn']);
  if (!persisted) expect(get('.followup-queue-note').textContent).toContain('paused');
});

it.each(['escape', 'changed', 'stopped', 'permission', 'rejected', 'lookup-failed'])(
  'leaves a paused prompt on %s and never auto-sends a rejected or stale steer', async (kind) => {
    await mount();
    await take('Do not lose me');
    await showReview();
    const submitReview = confirm();
    const preview = get('.followup-steer-preview');
    if (kind === 'escape') {
      await act(async () => {
        preview.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
      });
      expect(document.activeElement).toBe(choose(0));
    } else if (kind === 'changed') {
      const saved = localStorage.getItem(FOLLOWUPS_STORAGE_KEY)!;
      localStorage.setItem(FOLLOWUPS_STORAGE_KEY, saved.replace('Do not lose me', 'Replacement'));
    } else if (kind === 'permission') {
      await emit({ type: 'permission_requested', request: {
        id: 'req', action: 'read', target: 'notes', session_id: SESSION_ID,
      } });
    } else if (kind === 'stopped') await finishRun();
    else if (kind === 'rejected') bridge.steer.mockRejectedValueOnce('No turn is running in this session.');
    else bridge.delivered.mockRejectedValueOnce('Lost response');
    await act(async () => submitReview.click());
    if (kind !== 'stopped') await finishRun();
    expect(sends().map(([name]) => name)).toEqual(
      kind === 'rejected' || kind === 'lookup-failed' ? ['steer_active_turn'] : [],
    );
    expect(queued().map(item => item.text)).toEqual([kind === 'changed' ? 'Replacement' : 'Do not lose me']);
    expect(bridge.resolve).not.toHaveBeenCalled();
    expect(get('.followup-queue-note').textContent).toContain('paused');
  },
);

it.each(['review', 'broadcast', 'lookup'])('tracks the exact hidden queue through a tab switch during %s', async source => {
  const other = session({ id: SESSION_ID_2, title: 'Other chat' });
  const sessions = [session(), other];
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
    openTabs: [{ id: 'First', sessionId: SESSION_ID }, { id: 'Second', sessionId: SESSION_ID_2 }],
    activeTabId: 'First',
  }));
  await mount(busy({ sessions }));
  await take('First of two');
  await take('Keep for later');
  await showReview();
  const submitReview = confirm();
  if (source !== 'review') await act(async () => submitReview.click());
  displayed = busy({ sessions, session: other, messages: [], steer_turn_id: null });
  await act(async () => get('[role=tab][data-tab-id="Second"]').click());
  expect(get('[role=tab][aria-selected=true]').dataset.tabId).toBe('Second');
  expect(confirm()).toBeNull();
  await edit('Do not overwrite this');
  if (source === 'review') await act(async () => submitReview.click());
  if (source === 'broadcast') await inject('First of two');
  displayed = { ...idle(), session: other, sessions };
  bridge.delivered.mockResolvedValueOnce(true);
  await emit({ type: 'turn_finished', session_id: SESSION_ID, reason: 'completed', steps: 2 });
  if (source === 'lookup') {
    expect(bridge.delivered).toHaveBeenCalledExactlyOnceWith({
      request: { ...owner, message_id: MESSAGE_ID_2, prompt: 'First of two' },
    });
  } else expect(bridge.delivered).not.toHaveBeenCalled();
  expect(queued().map(item => item.text)).toEqual(source === 'review'
    ? ['First of two', 'Keep for later'] : ['Keep for later']);
  expect(sends().map(([name]) => name)).toEqual(source === 'review' ? [] : ['steer_active_turn']);
  expect(field().value).toBe('Do not overwrite this');
});

it('ignores a late lost-event lookup when exact delivery already arrived', async () => {
  let resolve!: (persisted: boolean) => void;
  bridge.delivered.mockReturnValueOnce(new Promise(done => { resolve = done; }));
  await mount();
  await take('Once');
  await showReview();
  await act(async () => confirm().click());
  await finishRun();
  expect(bridge.delivered).toHaveBeenCalledOnce();
  await inject('Once');
  expect(queued()).toEqual([]);
  await act(async () => resolve(false));
  expect(queued()).toEqual([]);
  expect(host.textContent).not.toContain('The turn did not apply');
  expect(sends()).toHaveLength(1);
});

it('does not overwrite a newer saved queue on an admitted steer delivery', async () => {
  await mount();
  await take('Now');
  await take('Later');
  await showReview();
  await act(async () => confirm().click());
  const before = localStorage.getItem(FOLLOWUPS_STORAGE_KEY)!.replace('Later', 'Updated elsewhere');
  localStorage.setItem(FOLLOWUPS_STORAGE_KEY, before);
  await inject('Now');
  expect(localStorage.getItem(FOLLOWUPS_STORAGE_KEY)).toBe(before);
  expect(get('.followup-queue-note').textContent).toContain('paused');
  expect(choose(1)).toBeNull();
  expect(sends()).toHaveLength(1);
});

it('prevents a pending storage result from removing an item after unmount', async () => {
  let resolve!: (persisted: boolean) => void;
  bridge.delivered.mockReturnValueOnce(new Promise(done => { resolve = done; }));
  await mount();
  await take('Stay paused');
  await showReview();
  await act(async () => confirm().click());
  await finishRun();
  expect(bridge.delivered).toHaveBeenCalledOnce();
  await act(async () => root.render(null));
  await act(async () => resolve(true));
  expect(queued().map(item => item.text)).toEqual(['Stay paused']);
});
