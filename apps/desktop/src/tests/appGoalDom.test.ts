// @vitest-environment jsdom
import { act, createElement, StrictMode } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent, GoalStatus } from '../contract';
import { draftStorageKey, loadDrafts, loadPromptHistory } from '../lib/drafts';
import { saveAccessModes } from '../lib/accessMode';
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
const objective = 'PRIVATE objective\nsecond line';
const nonce = 'aaaaaaaa-bbbb-4444-8ddd-111111111111';
let host: HTMLDivElement;
let root: Root;
let instance = snapshot();
let saved: GoalStatus | null;
let active: string | null;
let hold: boolean;
let deferred: (() => void) | null;
let malformed: boolean;
let unpriced = false;
const mount = () => act(async () => root.render(createElement(StrictMode, {}, createElement(App))));
const find = (selector: string) => host.querySelector<HTMLElement>(selector)!;
const modal = () => find('.goal-dialog');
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
  expect(JSON.stringify(localStorage)).not.toMatch(/PRIVATE|\/goal/i);
  expect(loadDrafts()[draftStorageKey(SESSION_ID)]).toBe(parked);
  expect(loadPromptHistory()).toEqual([]);
  expect(loadQueueStore()).toEqual({});
  expect(native.invoke.mock.calls.map(([name]) => name)).not.toContain('send_prompt');
  expect(native.invoke.mock.calls.map(([name]) => name)).not.toContain('cancel_turn');
  expect(native.invoke.mock.calls.map(([name]) => name)).not.toContain('steer_active_turn');
  for (const [name, args] of native.invoke.mock.calls) {
    if (name !== 'prepare_goal') expect(JSON.stringify(args ?? null)).not.toContain('PRIVATE');
  }
};

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  localStorage.clear();
  instance = snapshot();
  saved = null;
  active = null;
  deferred = null;
  hold = false;
  malformed = false;
  unpriced = false;
  native.invoke.mockReset().mockImplementation(async (command, args) => {
    switch (command) {
      case 'bootstrap': case 'load_session': return instance;
      case 'get_composer_menu': return {
        files: [], skills: [], mcp_prompts: [], commands: [
          { name: 'goal', builtin: false, template: 'SHADOW $ARGUMENTS', hint: null, description: 'shadow' },
        ],
      };
      case 'pending_questions': case 'pending_secret_requests': case 'list_projects': case 'list_empty_sessions':
        return [];
      case 'read_goal': return {
        session_id: SESSION_ID, workspace: '/work/demo', created_at: session().created_at,
        goal: saved, active_turn: active,
      };
      case 'prepare_goal': {
        if (hold) await new Promise<void>((resolve) => { deferred = resolve; });
        const { action } = args.request;
        return {
          session_id: SESSION_ID, review_id: nonce, provider: model().provider, model: model().id,
          ...(!instance.session ? { created_at: session().created_at } : {}),
          max_checks: action.kind === 'clear' ? 0 : 43, input_cost_per_mtok: 3, output_cost_per_mtok: 15,
          ...(unpriced && { pricing_unknown: true, input_cost_per_mtok: 0, output_cost_per_mtok: 0 }),
          objective: malformed ? 'PRIVATE unapproved' : action.objective ?? saved?.objective,
          action: action.kind === 'set' ? (saved ? 'replace' : 'start') : action.kind,
        };
      }
      case 'cancel_goal_review': return true;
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

const goalField = () => host.querySelector<HTMLTextAreaElement>('#goal-text')!;
const progress = { revision: nonce, rounds: 3, stalls: 1, objective, reason: 'Review evidence.', complete: false };

it('retains the scrollable goal details in the Tab order and skips a disabled review', async () => {
  await mount();
  await type(field(), parked);
  await type(field(), '/goal ' + objective);
  await key(field(), 'Enter');
  const editor = goalField();
  const details = modal().querySelector('.goal-body')!;
  const close = modal().querySelector('[aria-label="Close goal"]')!;
  editor.focus();
  await key(editor, 'Tab', { shiftKey: true });
  expect(document.activeElement).toBe(details);
  await key(details, 'Tab');
  expect(document.activeElement).toBe(editor);
  await type(editor, '');
  await key(editor, 'Tab');
  expect(document.activeElement).toBe(close);
  expect(calls('prepare_goal')).toEqual([]);
  checkPrivate();
});

it('keeps the current goal editor and its selection through repeated or composing Escape', async () => {
  await mount();
  await type(field(), parked);
  await type(field(), '/goal ' + objective);
  await key(field(), 'Enter');
  const editor = goalField();
  editor.setSelectionRange(0, 3, 'backward');
  await key(editor, 'Escape', { repeat: true });
  await key(editor, 'Escape', { isComposing: true });
  expect(goalField()).toBe(editor);
  expect([editor.value, editor.selectionStart, editor.selectionEnd, editor.selectionDirection])
    .toEqual([objective, 0, 3, 'backward']);
  expect(calls('prepare_goal')).toEqual([]);
  await key(editor, 'Escape');
  expect(modal()).toBeNull();
  checkPrivate();
});

it('warns about unpriced goal checks without changing the approval or consuming the draft', async () => {
  unpriced = true;
  await mount();
  await type(field(), parked);
  await type(field(), '/goal ' + objective);
  await key(field(), 'Enter');
  await click('Review goal');
  expect(modal().textContent).toContain('43 extra checks');
  expect(modal().textContent).toContain('Catalog pricing is unavailable');
  expect(modal().textContent).not.toMatch(/\$0|free/i);
  await click('Back');
  expect(goalField().value).toBe(objective);
  expect(calls('prepare_goal')).toHaveLength(1);
  expect(calls('approve_goal')).toEqual([]);
  checkPrivate();
});

it('parks the draft until an exact, painted, explicit approval and never records the slash text', async () => {
  await mount();
  await type(field(), parked);
  await type(field(), '/goal ' + objective);
  expect(find('[aria-label="Manage goal"]')).toBeTruthy();
  await key(field(), 'Enter', { repeat: true });
  await key(field(), 'Enter', { altKey: true });
  expect(modal()).toBeNull();
  checkPrivate();
  await key(field(), 'Enter');
  expect(goalField().value).toBe(objective);
  expect(field().value).toBe('/goal ' + objective);
  expect(calls('prepare_goal')).toHaveLength(0);
  await click('Review goal');
  const [{ request }] = calls('prepare_goal');
  expect(request).toEqual({
    request_id: expect.any(String), expected_revision: null, action: { kind: 'set', objective },
    context: { access: 'ask', fast: false, attachment_count: 0 },
    target: {
      created_at: session().created_at, base_model: session().model_id, mode: 'build', provider: model().provider,
      chat: { session_id: SESSION_ID, workspace: '/work/demo', model: model().id, agent: 'build' },
    },
  });
  expect(modal().querySelector('pre')?.textContent).toBe(objective);
  expect(modal().textContent).toContain('43 extra checks');
  expect(modal().textContent).toContain('$3 input');
  expect(modal().textContent).not.toContain('SHADOW');
  const approve = modal().querySelector<HTMLButtonElement>('footer .button-primary')!;
  expect(approve.disabled).toBe(true);
  await key(approve, 'Enter', { repeat: true });
  await act(async () => approve.click());
  expect(calls('approve_goal')).toEqual([]);
  await click('Back');
  expect(calls('cancel_goal_review')).toEqual([{ requestId: request.request_id }]);
  expect(goalField().value).toBe(objective);
  await type(goalField(), 'PRIVATE edited objective');
  await key(window, 'Escape');
  expect(modal()).toBeNull();
  expect(field().value).toBe('/goal ' + objective);
  await key(field(), 'Enter');
  expect(goalField().value).toBe('PRIVATE edited objective');
  checkPrivate();
});

it('opens via the palette, preserves the current prompt and yields a delayed review to permission UI', async () => {
  hold = true;
  await mount();
  await type(field(), parked);
  await key(field(), 'k', { ctrlKey: true });
  const palette = host.querySelector<HTMLInputElement>('.palette-search-input')!;
  await type(palette, '/goal');
  const row = [...host.querySelectorAll<HTMLElement>('.palette-row')].find((node) => node.textContent?.includes('Manage goal'))!;
  await act(async () => row.click());
  await type(goalField(), objective);
  await click('Review goal');
  expect(modal().textContent).toContain('Preparing review');
  await emit({ type: 'permission_requested', request: {
    id: 'permission', session_id: SESSION_ID, action: 'read', target: 'Review permission first',
  } });
  expect(modal()).toBeNull();
  expect(find('[role=alertdialog] .permission-target').textContent).toBe('Review permission first');
  expect(calls('cancel_goal_review')).toEqual([{ requestId: calls('prepare_goal')[0].request.request_id }]);
  await act(async () => deferred!());
  expect(modal()).toBeNull();
  expect(calls('approve_goal')).toHaveLength(0);
  expect(field().value).toBe(parked);
  expect(host.textContent).not.toContain('PRIVATE');
  checkPrivate();
});

it.each(['resume', 'clear'])('requires deliberate review of the exact saved revision for /goal %s', async (kind) => {
  saved = progress;
  await mount();
  expect(find('.goal-indicator').textContent).toContain('Paused');
  await type(field(), parked);
  await type(field(), '/goal ' + kind);
  await key(field(), 'Enter');
  expect(modal().querySelector('pre')?.textContent).toBe(objective);
  const button = modal().querySelector<HTMLButtonElement>('[data-intent=' + kind + ']')!;
  expect(document.activeElement).toBe(button);
  expect(calls('prepare_goal')).toEqual([]);
  await act(async () => button.click());
  expect(calls('prepare_goal')[0].request).toMatchObject({ expected_revision: nonce, action: { kind } });
  expect(modal().textContent).toContain(kind === 'resume' ? 'fresh budget' : 'Remove this saved goal');
  expect(calls('approve_goal')).toHaveLength(0);
  await key(window, 'Escape');
  expect(calls('cancel_goal_review')).toHaveLength(1);
  checkPrivate();
});

it('shows a running goal only for the verified turn and never pauses it from a synthetic action', async () => {
  instance = snapshot({ busy: true, running_session_id: SESSION_ID, running_session_ids: [SESSION_ID] });
  saved = progress;
  active = nonce;
  await mount();
  expect(find('.goal-indicator').textContent).toContain('Running');
  await type(field(), parked);
  await type(field(), '/goal pause');
  await key(field(), 'Enter');
  await click('Pause goal');
  expect(calls('pause_goal')).toEqual([]);
  expect(calls('prepare_goal')).toEqual([]);
  expect(goalField()).toBeNull();
  checkPrivate();
});

it.each(['acceptAll', 'acceptEdits'] as const)('requires Ask access instead of %s', async (mode) => {
  saveAccessModes({ [SESSION_ID]: mode });
  await mount();
  await type(field(), parked);
  await type(field(), '/goal ' + objective);
  await key(field(), 'Enter');
  expect(modal().textContent).toContain('Choose Ask access');
  await click('Review goal');
  expect(calls('prepare_goal')).toEqual([]);
  checkPrivate();
});

it('rejects a mismatched approval body without disclosing the replacement and preserves the edit', async () => {
  malformed = true;
  await mount();
  await type(field(), parked);
  await type(field(), '/goal ' + objective);
  await key(field(), 'Enter');
  await click('Review goal');
  expect(modal().querySelector('[role=alert]')).toBeTruthy();
  expect(modal().textContent).not.toContain('unapproved');
  expect(goalField().value).toBe(objective);
  expect(calls('cancel_goal_review')).toHaveLength(1);
  expect(calls('approve_goal')).toHaveLength(0);
  checkPrivate();
});

it('keeps unavailable commands local in new chats and during stale model selection', async () => {
  instance = snapshot({ models: [] });
  await mount();
  await type(field(), parked);
  await type(field(), '/GoAl ' + objective);
  await key(field(), 'Enter');
  expect(modal()).toBeNull();
  expect(field().value).toBe('/GoAl ' + objective);
  expect(calls('prepare_goal')).toHaveLength(0);
  checkPrivate();
});

const draft = () => snapshot({
  session: null, sessions: [], messages: [], reasoning_effort: 'high', base_model_id: 'base',
});

it('waits for an explicit review in the empty thread and revokes the whole reservation on Back or Escape', async () => {
  instance = draft();
  await mount();
  await type(field(), parked);
  await type(field(), '/goal ' + objective);
  await key(field(), 'Enter');
  expect(goalField().value).toBe(objective);
  expect(document.activeElement).toBe(goalField());
  expect(modal().textContent).toContain('new chat');
  expect(calls('read_goal')).toEqual([]);
  expect(calls('prepare_goal')).toEqual([]);
  await click('Review goal');
  const [{ request }] = calls('prepare_goal');
  expect(request).toEqual({
    request_id: expect.any(String), expected_revision: null, action: { kind: 'set', objective },
    context: { access: 'ask', fast: false, attachment_count: 0 },
    target: {
      base_model: 'base', mode: 'build', provider: model().provider, effort: 'high',
      chat: { session_id: null, workspace: '/work/demo', model: model().id, agent: 'build' },
    },
  });
  expect(document.activeElement).toBe(find('.goal-body'));
  for (const detail of ['/work/demo', 'build mode', 'Agent build', 'high effort', 'Ask access', model().id, model().provider]) {
    expect(modal().textContent).toContain(detail);
  }
  expect(modal().querySelector('pre')?.textContent).toBe(objective);
  await click('Back');
  expect(calls('cancel_goal_review')).toEqual([{ requestId: request.request_id }]);
  expect(document.activeElement).toBe(goalField());
  await click('Review goal');
  await key(window, 'Escape');
  expect(modal()).toBeNull();
  expect(calls('cancel_goal_review')).toHaveLength(2);
  expect(field().value).toBe('/goal ' + objective);
  for (const name of ['send_prompt', 'new_session', 'approve_goal', 'read_goal']) expect(calls(name)).toEqual([]);
  expect(JSON.stringify(localStorage)).not.toMatch(/PRIVATE|\/goal/i);
  expect(loadPromptHistory()).toEqual([]);
});

it.each(['status', 'resume', 'pause', 'clear'])('keeps /goal %s local in an empty thread', async (action) => {
  instance = draft();
  await mount();
  await type(field(), '/goal ' + action);
  await key(field(), 'Enter');
  expect(goalField().value).toBe('');
  await key(window, 'Escape');
  expect(field().value).toBe('/goal ' + action);
  for (const name of ['read_goal', 'prepare_goal', 'approve_goal', 'pause_goal', 'new_session', 'send_prompt']) {
    expect(calls(name)).toEqual([]);
  }
});

it('drops a late first-chat preview after a palette dismissal and keeps the existing draft intact', async () => {
  instance = draft();
  hold = true;
  await mount();
  await type(field(), parked);
  await key(field(), 'k', { ctrlKey: true });
  await type(host.querySelector<HTMLInputElement>('.palette-search-input')!, '/goal');
  const row = [...host.querySelectorAll<HTMLElement>('.palette-row')].find((node) => node.textContent?.includes('Manage goal'))!;
  await act(async () => row.click());
  await type(goalField(), objective);
  await click('Review goal');
  await key(window, 'Escape');
  expect(calls('cancel_goal_review')).toEqual([{ requestId: calls('prepare_goal')[0].request.request_id }]);
  await act(async () => deferred!());
  expect(modal()).toBeNull();
  expect(field().value).toBe(parked);
  expect(JSON.stringify(localStorage)).not.toMatch(/PRIVATE|\/goal/i);
  expect(calls('approve_goal')).toEqual([]);
  expect(calls('new_session')).toEqual([]);
});

async function goalActionInPalette(kind: string) {
  await type(field(), parked);
  await key(field(), 'k', { ctrlKey: true });
  const input = host.querySelector<HTMLInputElement>('.palette-search-input')!;
  await type(input, '/goal ' + kind);
  const row = host.querySelector<HTMLElement>('.palette-row')!;
  expect(row.textContent?.toLowerCase()).toContain(kind + ' goal');
  expect(host.textContent).not.toContain('PRIVATE');
  return row;
}

it.each(['resume', 'clear', 'pause'])('opens %s from Commands without submitting or consuming a draft', async (kind) => {
  saved = progress;
  if (kind === 'pause') {
    instance = snapshot({ busy: true, running_session_id: SESSION_ID, running_session_ids: [SESSION_ID] });
    active = nonce;
  }
  await mount();
  const row = await goalActionInPalette(kind);
  await act(async () => row.click());
  const action = modal().querySelector<HTMLButtonElement>('[data-intent=' + kind + ']')!;
  expect(action).toBeTruthy();
  expect(document.activeElement).toBe(action);
  const held = new KeyboardEvent('keydown', { key: 'Enter', repeat: true, bubbles: true, cancelable: true });
  await act(async () => { action.dispatchEvent(held); });
  expect(held.defaultPrevented).toBe(true);
  expect(calls('prepare_goal')).toEqual([]);
  expect(calls('approve_goal')).toEqual([]);
  expect(calls('pause_goal')).toEqual([]);
  expect(calls('read_goal').length).toBeGreaterThan(1);
  await key(action, 'Escape');
  expect(modal()).toBeNull();
  expect(field().value).toBe(parked);
  checkPrivate();
});

it('rechecks a completed goal that disappeared while the command palette was open', async () => {
  saved = { ...progress, complete: true };
  await mount();
  const row = await goalActionInPalette('clear');
  saved = null;
  await act(async () => row.click());
  expect(modal().textContent).toContain('No goal is saved');
  expect(modal().querySelector('[data-intent=clear]')).toBeNull();
  expect(calls('prepare_goal')).toEqual([]);
  expect(calls('approve_goal')).toEqual([]);
  expect(field().value).toBe(parked);
  checkPrivate();
});

it.each(['resume', 'clear'])('checks the visible last line before enabling a zoomed %s review', async (kind) => {
  saved = progress;
  await mount();
  await type(field(), parked);
  await type(field(), '/goal ' + kind);
  await key(field(), 'Enter');
  const frames = new Map<number, FrameRequestCallback>();
  let next = 0;
  vi.stubGlobal('requestAnimationFrame', (cb: FrameRequestCallback) => {
    frames.set(++next, cb);
    return next;
  });
  vi.stubGlobal('cancelAnimationFrame', (handle: number) => frames.delete(handle));
  const paint = () => act(async () => {
    const callbacks = [...frames.values()];
    frames.clear();
    callbacks.forEach(fn => fn(performance.now()));
  });
  const trigger = modal().querySelector<HTMLButtonElement>('[data-intent=' + kind + ']')!;
  await act(async () => trigger.click());
  const button = modal().querySelector<HTMLButtonElement>('footer .button-primary')!;
  const node = find('.goal-body');
  const tail = node.lastElementChild as HTMLElement;
  Object.defineProperties(node, {
    currentCSSZoom: { value: 1.2 }, clientHeight: { value: 160 }, scrollHeight: { value: 610 },
  });
  node.getBoundingClientRect = () => new DOMRect(80, 50, 420, 192);
  tail.getBoundingClientRect = () => new DOMRect(93, 208, 385, 22);
  const scroll = (value: number) => act(async () => {
    node.scrollTop = value;
    node.dispatchEvent(new Event('scroll'));
  });
  await scroll(448.5);
  expect(button.disabled).toBe(true);
  await paint();
  expect(button.disabled).toBe(true);
  await paint();
  expect(button.disabled).toBe(false);
  await scroll(448);
  expect(button.disabled).toBe(true);
  tail.getBoundingClientRect = () => new DOMRect(93, 208, 385, 35);
  await scroll(448.5);
  expect(button.disabled).toBe(true);
  expect(calls('approve_goal')).toHaveLength(0);
  await key(node, 'Escape');
  expect(calls('cancel_goal_review')).toHaveLength(1);
  checkPrivate();
});
