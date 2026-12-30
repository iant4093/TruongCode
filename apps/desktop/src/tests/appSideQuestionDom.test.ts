// @vitest-environment jsdom
import { act, createElement, StrictMode } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent } from '../contract';
import { draftStorageKey, loadDrafts, loadPromptHistory } from '../lib/drafts';
import { loadQueueStore } from '../lib/followups';
import { model, SESSION_ID, session, snapshot } from './fixtures';

const native = vi.hoisted(() => ({
  invoke: vi.fn(), receive: null as ((e: { payload: AgentEvent }) => void) | null,
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: native.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, receive: typeof native.receive) => {
    if (name === 'agent-event') native.receive = receive;
    return () => { if (receive === native.receive) native.receive = null; };
  },
}));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));

const oldScroll = Element.prototype.scrollIntoView;
const parked = 'Draft for this task';
const question = 'PRIVATE question\nsecond line';
const nonce = 'aaaaaaaa-bbbb-4444-8ddd-111111111111';
let host: HTMLDivElement;
let root: Root;
let instance = snapshot();
let unpriced = false;
let finish: ((answer: string) => void) | null;
const mount = () => act(async () => root.render(createElement(StrictMode, {}, createElement(App))));
const find = (selector: string) => host.querySelector<HTMLElement>(selector)!;
const modal = () => find('.side-question');
const field = () => host.querySelector<HTMLTextAreaElement>('.composer-input')!;
const calls = (cmd: string) => native.invoke.mock.calls.filter(([name]) => name === cmd).map(([, args]) => args);
const click = (text: string) => act(async () => {
  [...modal().querySelectorAll('button')].find((button) => button.textContent === text)!.click();
});
const type = (box: HTMLTextAreaElement | HTMLInputElement, text: string) => act(async () => {
  const proto = box instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
  box.focus();
  Object.getOwnPropertyDescriptor(proto, 'value')!.set!.call(box, text);
  box.dispatchEvent(new Event('input', { bubbles: true }));
});
const key = (target: EventTarget, key: string, init: KeyboardEventInit = {}) => act(async () => {
  target.dispatchEvent(new KeyboardEvent('keydown', { key, cancelable: true, bubbles: true, ...init }));
});
const emit = (payload: AgentEvent) => act(async () => native.receive!({ payload }));
const checkPrivate = () => {
  expect(JSON.stringify(localStorage)).not.toMatch(/PRIVATE|\/(?:btw|side)\b/i);
  expect(loadDrafts()[draftStorageKey(SESSION_ID)]).toBe(parked);
  expect(loadPromptHistory()).toEqual([]);
  expect(loadQueueStore()).toEqual({});
  expect(native.invoke.mock.calls.map(([name]) => name)).not.toContain('send_prompt');
  expect(native.invoke.mock.calls.map(([name]) => name)).not.toContain('cancel_turn');
  expect(native.invoke.mock.calls.map(([name]) => name)).not.toContain('steer_active_turn');
  for (const [name, args] of native.invoke.mock.calls) {
    if (name !== 'prepare_aside') expect(JSON.stringify(args ?? null)).not.toContain('PRIVATE');
  }
};

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  localStorage.clear();
  instance = snapshot();
  unpriced = false;
  finish = null;
  native.invoke.mockReset().mockImplementation(async (command, args) => {
    switch (command) {
      case 'bootstrap': case 'load_session': return instance;
      case 'get_composer_menu': return {
        files: [], skills: [], mcp_prompts: [], commands: [
          { name: 'btw', builtin: false, template: 'SHADOW $ARGUMENTS', hint: null, description: 'shadow' },
          { name: 'SiDe', builtin: false, template: 'SHADOW $ARGUMENTS', hint: null, description: 'shadow' },
        ],
      };
      case 'pending_questions': case 'pending_secret_requests': case 'list_projects': case 'list_empty_sessions':
        return [];
      case 'prepare_aside': return {
        session_id: SESSION_ID, review_id: nonce, provider: model().provider, model: model().id,
        output_limit: 128, input_cost_per_mtok: 3, output_cost_per_mtok: 15,
        ...(unpriced && { pricing_unknown: true, input_cost_per_mtok: 0, output_cost_per_mtok: 0 }),
        exchanges: args.thread?.kind === 'follow' ? 1 : 0, excerpts: 0,
        body: 'Side question: ' + JSON.stringify(args.question) + (args.thread?.kind === 'follow'
          ? '\n\nPrevious side exchanges, oldest first:\nuser: ' + JSON.stringify(question) + '\nassistant: "PRIVATE answer"'
          : ''),
      };
      case 'ask_aside': return new Promise<string>((resolve) => { finish = resolve; });
      case 'cancel_aside': return true;
      default: throw new Error('Unexpected request ' + command);
    }
  });
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  localStorage.clear();
  Element.prototype.scrollIntoView = oldScroll;
  vi.unstubAllGlobals();
});

it('protects the primary draft while Escape is still down after closing a side question', async () => {
  await mount();
  await type(field(), parked);
  await type(field(), '/btw ' + question);
  await key(field(), 'Enter');
  const side = find('#aside-question');
  act(() => side.focus());
  await key(side, 'Escape');
  await act(async () => new Promise<void>(resolve => requestAnimationFrame(() => resolve())));
  expect(modal()).toBeNull();
  expect(document.activeElement).toBe(field());
  await key(field(), 'Enter');
  await key(field(), 'Enter', { repeat: true });
  field().dispatchEvent(new KeyboardEvent('keyup', { key: 'Escape', bubbles: true }));
  expect(field().value).toBe(parked);
  expect(calls('prepare_aside')).toHaveLength(0);
  expect(calls('ask_aside')).toHaveLength(0);
  checkPrivate();
});

it('shows an unpublished side question rate before asking for consent and sends nothing on dismissal', async () => {
  unpriced = true;
  await mount();
  await type(field(), parked);
  await type(field(), '/btw ' + question);
  await key(field(), 'Enter');
  await click('Review request');
  expect(modal().textContent).toContain('Catalog pricing is unavailable');
  expect(modal().textContent).toContain('128 output tokens');
  expect(modal().textContent).not.toMatch(/\$0|free/i);
  await key(window, 'Escape');
  expect(calls('prepare_aside')).toHaveLength(1);
  expect(calls('ask_aside')).toHaveLength(0);
  expect(field().value).toBe(parked);
  checkPrivate();
});

it.each([
  ['/btw', false], ['/btw', true], ['/side', false], ['/SiDe', true],
] as const)('opens %s without sending, steering, cancelling or recording a prompt (busy %s)', async (command, busy) => {
  if (busy) instance = snapshot({ busy, running_session_id: SESSION_ID, running_session_ids: [SESSION_ID] });
  await mount();
  await type(field(), parked);
  await type(field(), command + ' ' + question);
  expect(find('[aria-label="Review side question"]')).toBeTruthy();
  checkPrivate();
  await key(field(), 'Enter', { altKey: busy });
  expect(modal().dataset.aside).toBe('edit');
  expect(field().value).toBe(parked);
  expect(host.querySelector<HTMLTextAreaElement>('#aside-question')!.value).toBe(question);
  expect(calls('prepare_aside')).toHaveLength(0);
  await click('Review request');
  const [review] = calls('prepare_aside');
  expect(review).toMatchObject({
    question, includeContext: false, thread: { kind: 'new' }, target: {
      created_at: session().created_at, base_model: session().model_id, mode: 'build', provider: model().provider,
      chat: { session_id: SESSION_ID, workspace: '/work/demo', model: model().id, agent: 'build' },
    },
  });
  expect(calls('ask_aside')).toHaveLength(0);
  await click('Ask once');
  expect(calls('ask_aside')).toEqual([{ requestId: review.requestId, reviewId: nonce }]);
  expect(modal().dataset.aside).toBe('asking');
  if (busy) {
    instance = snapshot({ session: session({ updated_at: session().updated_at + 1 }) });
    await emit({ type: 'turn_finished', session_id: SESSION_ID, reason: 'completed', steps: 1 });
    expect(modal().dataset.aside).toBe('asking');
  }
  await act(async () => finish!('PRIVATE answer'));
  expect(modal().textContent).toContain('PRIVATE answer');
  await key(window, 'Escape');
  expect(modal()).toBeNull();
  expect(field().value).toBe(parked);
  expect(host.textContent).not.toMatch(/PRIVATE|SHADOW/);
  checkPrivate();
});

it('opens via the palette and yields a pending answer to an unrelated permission request', async () => {
  await mount();
  await type(field(), parked);
  await key(field(), 'k', { ctrlKey: true });
  const palette = host.querySelector<HTMLInputElement>('.palette-search-input')!;
  await type(palette, 'btw');
  const entry = [...host.querySelectorAll<HTMLElement>('.palette-row')].find((row) =>
    row.textContent?.includes('Ask a side question'))!;
  await act(async () => entry.click());
  expect(modal().dataset.aside).toBe('edit');
  const box = host.querySelector<HTMLTextAreaElement>('#aside-question')!;
  expect(box.value).toBe('');
  await type(box, question);
  await click('Review request');
  await click('Ask once');
  await emit({ type: 'permission_requested', request: {
    id: 'permission', session_id: SESSION_ID, action: 'read', target: 'Review this request first',
  } });
  expect(modal()).toBeNull();
  expect(calls('cancel_aside')).toEqual([{ requestId: calls('prepare_aside')[0].requestId }]);
  expect(find('[role=alertdialog] .permission-target').textContent).toBe('Review this request first');
  await act(async () => finish!('PRIVATE late reply'));
  expect(host.textContent).not.toContain('PRIVATE');
  checkPrivate();
});

it('consumes an unavailable /btw in place without dispatching the question as an ordinary prompt', async () => {
  instance = snapshot({ models: [] });
  await mount();
  await type(field(), parked);
  await type(field(), '/BtW ' + question);
  await key(field(), 'Enter');
  expect(modal()).toBeNull();
  expect(calls('prepare_aside')).toHaveLength(0);
  expect(field().value).toBe('/BtW ' + question);
  checkPrivate();
});

it('keeps an entire side thread outside the main draft, history, queue and interrupted turn', async () => {
  await mount();
  await type(field(), parked);
  await type(field(), '/side ' + question);
  await key(field(), 'Enter');
  await click('Review request');
  await click('Ask once');
  await act(async () => finish!('PRIVATE answer'));
  await click('Follow up');
  const next = 'PRIVATE follow-up';
  await type(host.querySelector<HTMLTextAreaElement>('#aside-question')!, next);
  checkPrivate();
  await click('Review request');
  const [first, second] = calls('prepare_aside');
  expect(second).toEqual({
    requestId: expect.any(String), target: first.target, question: next, includeContext: false,
    thread: { kind: 'follow', request_id: first.requestId, review_id: nonce },
  });
  expect(second.requestId).not.toBe(first.requestId);
  expect(modal().textContent).toContain('PRIVATE answer');
  expect(calls('ask_aside')).toHaveLength(1);
  await click('Ask once');
  await act(async () => finish!('PRIVATE second answer'));
  expect(modal().textContent).toContain('PRIVATE second answer');
  await key(window, 'Escape');
  expect(calls('cancel_aside')).toEqual([{ requestId: second.requestId }]);
  expect(modal()).toBeNull();
  expect(field().value).toBe(parked);
  expect(host.textContent).not.toContain('PRIVATE');
  checkPrivate();
});
