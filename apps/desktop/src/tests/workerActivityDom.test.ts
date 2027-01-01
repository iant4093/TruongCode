// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent, WorkerActivity, WorkspaceSnapshot } from '../contract';
import { checkedWorkerActivity, sameWorkerOwner, workerOwner } from '../lib/workerActivity';
import { observeTrayVisibility, windowVisible } from '../lib/visibility';
import { stateFromSnapshot } from '../lib/workbench';
import { CHILD_SESSION_ID, MESSAGE_ID, NOW, SESSION_ID_2, session, snapshot, userMessage } from './fixtures';

const host = vi.hoisted(() => ({ invoke: vi.fn(), event: null as null | ((event: { payload: AgentEvent }) => void) }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, fn: typeof host.event) => {
    if (name === 'agent-event') host.event = fn;
    return () => {};
  },
}));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const chat = session();
const target = {
  chat: { session_id: chat.id, workspace: '/work/demo', agent: 'build', model: chat.model_id },
  created_at: chat.created_at, model_id: chat.model_id, mode: chat.mode,
};
const ticket = 'c117d28c-9ee1-4422-82f1-bb32f4122084';
const reviewId = 'a1c6e2fc-2634-4392-9c21-4b7015994186';
const row = { id: CHILD_SESSION_ID, ticket, mode: 'explore' as const };
const activity: WorkerActivity = {
  review_id: reviewId, truncated: false, rows: [row, { id: SESSION_ID_2, mode: 'plan', ticket: null }],
};
const list = vi.fn();
const launches = vi.fn();
const stop = vi.fn();
const scroll = Object.getOwnPropertyDescriptor(Element.prototype, 'scrollIntoView');
let root: Root;
let container: HTMLElement;
let active: WorkspaceSnapshot;
const get = (selector: string) => container.querySelector<HTMLButtonElement>(selector)!;
const trigger = () => get('.worker-activity-trigger');
const dialog = () => get('.worker-activity');
const choose = () => get('[data-worker-stop]');
const confirm = () => get('.worker-activity-confirm .button-danger');
async function click(element: HTMLElement) {
  await act(async () => element.click());
  if (container.querySelector('[data-dialog-status="loading"]')) {
    await act(async () => { await vi.dynamicImportSettled(); });
  }
}
const key = (key: string, extra: KeyboardEventInit = {}) => act(async () => {
  (document.activeElement ?? window).dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...extra }));
});
const emit = (payload: AgentEvent) => act(async () => host.event?.({ payload }));
const mount = () => act(async () => root.render(createElement(App)));
const tick = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });

beforeEach(() => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'requestAnimationFrame', 'cancelAnimationFrame', 'setInterval', 'clearInterval'] });
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Object.defineProperty(Element.prototype, 'scrollIntoView', { value: vi.fn(), configurable: true });
  localStorage.clear();
  active = snapshot({ messages: [userMessage(MESSAGE_ID, 'Review this', NOW)],
    busy: true, running_session_id: chat.id, running_session_ids: [chat.id] });
  list.mockReset().mockResolvedValue(activity);
  launches.mockReset().mockResolvedValue([]);
  stop.mockReset().mockResolvedValue(true);
  host.invoke.mockReset().mockImplementation(async (name: string, args: unknown) => {
    switch (name) {
      case 'bootstrap': return active;
      case 'get_home_overview': return { workspace_path: active.workspace_path, sessions: [], projects: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_projects': case 'list_empty_sessions': case 'pending_questions': case 'pending_secret_requests': return [];
      case 'list_session_workers': return list(args);
      case 'session_worker_launches': return launches(args);
      case 'stop_session_worker': return stop(args);
      case 'dismiss_session_workers': return;
      default: throw new Error('Unexpected request ' + name);
    }
  });
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  if (scroll) Object.defineProperty(Element.prototype, 'scrollIntoView', scroll);
  else Reflect.deleteProperty(Element.prototype, 'scrollIntoView');
  vi.useRealTimers();
  vi.unstubAllGlobals();
  expect(JSON.stringify(localStorage)).not.toContain(ticket);
  expect(JSON.stringify(localStorage)).not.toContain(reviewId);
  localStorage.clear();
  expect(host.invoke.mock.calls.some(([name]) => [
    'cancel_turn', 'stop_session_turn', 'send_prompt', 'steer_prompt', 'load_session', 'send_prompt_to_session',
  ].includes(name))).toBe(false);
});

describe('Active worker review', () => {
  it('retires a confirmation and pauses polls in the Windows tray even if the document stays visible', async () => {
    await mount();
    await click(trigger());
    await click(choose());
    const stale = confirm();
    const signals = new Map<boolean, () => void>();
    let visible = true;
    const unwatch = observeTrayVisibility(async (hidden, notify) => {
      signals.set(hidden, notify);
      return () => signals.delete(hidden);
    }, async () => visible);
    try {
      await act(async () => {
        visible = false;
        signals.get(true)!();
        stale.click();
      });
      expect(document.hidden).toBe(false);
      expect(windowVisible()).toBe(false);
      expect(stop).not.toHaveBeenCalled();
      expect(host.invoke).toHaveBeenCalledWith('dismiss_session_workers', { reviewId });
      expect(dialog()).toBeNull();
      await tick(15_000);
      expect(list).toHaveBeenCalledOnce();
      const review = { ...activity, review_id: '64cd7edd-4871-4656-84cf-6aed964f9f34' };
      list.mockResolvedValueOnce(review);
      await act(async () => {
        visible = true;
        signals.get(false)!();
      });
      expect(list).toHaveBeenCalledTimes(2);
      expect(confirm()).toBeNull();
      expect(document.activeElement).toBe(get('[aria-label="Close active workers"]'));
      await click(stale);
      expect(stop).not.toHaveBeenCalled();
      await click(choose());
      await click(confirm());
      expect(stop.mock.calls).toEqual([[{ target, id: row.id, ticket, reviewId: review.review_id }]]);
    } finally {
      await act(async () => unwatch());
    }
  });

  it('drops slow reviews on hide, even when both visibility notifications arrive in one frame', async () => {
    let finish!: (value: WorkerActivity) => void;
    list.mockReturnValueOnce(new Promise<WorkerActivity>(resolve => { finish = resolve; }));
    const replacement = { ...activity, review_id: '686f57cf-47fa-4bb6-8adf-c7fbfa23c52c', rows: [activity.rows[1]!] };
    list.mockResolvedValueOnce(replacement);
    await mount();
    await click(trigger());
    expect(list).toHaveBeenCalledOnce();
    const hidden = Object.getOwnPropertyDescriptor(document, 'hidden');
    const change = (value: boolean) => {
      Object.defineProperty(document, 'hidden', { configurable: true, value });
      document.dispatchEvent(new Event('visibilitychange'));
    };
    try {
      await act(async () => { change(true); change(false); });
      expect(list).toHaveBeenCalledTimes(2);
      await act(async () => finish(activity));
      expect(host.invoke).toHaveBeenCalledWith('dismiss_session_workers', { reviewId });
      expect(choose()).toBeNull();
      expect(dialog().textContent).toContain(SESSION_ID_2);
      expect(dialog().textContent).not.toContain(CHILD_SESSION_ID);
      await act(async () => change(true));
      await tick(10_000);
      expect(list).toHaveBeenCalledTimes(2);
      list.mockRejectedValueOnce(new Error('unavailable'));
      await act(async () => change(false));
      expect(dialog().textContent).toContain('Could not verify active workers');
      expect(choose()).toBeNull();
      expect(stop).not.toHaveBeenCalled();
    } finally {
      if (hidden) Object.defineProperty(document, 'hidden', hidden);
      else Reflect.deleteProperty(document, 'hidden');
    }
  });

  it('places live helpers directly after their owner and keeps stop controls on the original row only', async () => {
    const parent = { ...row, mode: 'build' as const };
    const helper = { id: '53551d85-5fb8-47ec-88aa-f57c6f9ccb55', parent_id: parent.id,
      mode: 'explore' as const, ticket: null, title: 'private child content' };
    const second = { ...helper, id: '285975fa-f7ff-4ea6-b792-450d94084e39' };
    const live = { ...activity, rows: [parent, activity.rows[1]!, helper, second] };
    const grouped = checkedWorkerActivity(target, live);
    expect(grouped.rows.map(r => r.id)).toEqual([parent.id, helper.id, second.id, SESSION_ID_2]);
    expect(grouped.rows[1]).toEqual({ id: helper.id, parent_id: parent.id, mode: 'explore', ticket: null });
    list.mockResolvedValueOnce(live);
    await mount();
    await click(trigger());
    const items = Array.from(dialog().querySelectorAll('li'));
    expect(items.map(item => item.querySelector('code')?.textContent)).toEqual(grouped.rows.map(r => r.id));
    expect(dialog().querySelectorAll('.worker-activity-helper')).toHaveLength(2);
    expect(items[1]!.textContent).toContain('for worker ' + parent.id);
    expect(dialog().textContent).not.toContain('private');
    expect(dialog().querySelectorAll('[data-worker-stop]')).toHaveLength(1);
    expect(choose().dataset.workerStop).toBe(parent.id);
    expect(dialog().querySelector('.worker-activity-helper button')).toBeNull();
    await tick(5000);
    expect(dialog().querySelector('.worker-activity-helper')).toBeNull();
    expect(dialog().textContent).not.toContain(helper.id);
    expect(stop).not.toHaveBeenCalled();
  });

  it('folds verified groups locally, preserving only unchanged helper identities on each poll', async () => {
    const parent = { ...row, mode: 'build' as const };
    const sibling = { id: SESSION_ID_2, mode: 'build' as const, ticket: null };
    const first = { id: '764953ec-bc2f-4aa7-9d8d-3b1e1f1c01b6', parent_id: parent.id,
      mode: 'explore' as const, ticket: null };
    const second = { ...first, id: 'b80b03de-511d-46e2-a7fa-51832e4c00dc' };
    const other = { ...first, id: '34941f21-f544-4442-b308-865e3596edd0', parent_id: sibling.id };
    const freshTicket = 'ea1c85f5-96c9-4c7e-8eb9-1e7f76148b36';
    const live = { ...activity, rows: [parent, sibling, first, other, second] };
    const replacement = { ...first, id: '99697786-aa40-4636-b417-b5beb7baf2f6' };
    list.mockResolvedValueOnce(live)
      .mockResolvedValueOnce({ ...live, rows: [sibling, other, { ...parent, ticket: freshTicket }, second, first] })
      .mockResolvedValueOnce({ ...live, rows: [parent, second, replacement, sibling, other] })
      .mockResolvedValueOnce(activity)
      .mockResolvedValueOnce({ ...live, truncated: true });
    await mount();
    await click(trigger());
    const fold = () => get('.worker-activity-fold[aria-label$="' + parent.id + '"]');
    const visibleIds = () => Array.from(dialog().querySelectorAll('li code'), code => code.textContent);
    await key('Tab');
    expect(document.activeElement).toBe(fold());
    expect(fold().getAttribute('aria-label')).toBe('Hide 2 helpers for worker ' + parent.id);
    expect(fold().getAttribute('aria-expanded')).toBe('true');
    await click(fold());
    expect(fold().getAttribute('aria-expanded')).toBe('false');
    expect(visibleIds()).toEqual([parent.id, sibling.id, other.id]);
    expect(list).toHaveBeenCalledOnce();
    await tick(5000);
    expect(visibleIds()).toEqual([sibling.id, other.id, parent.id]);
    expect(document.activeElement).toBe(fold());
    expect(fold().getAttribute('aria-label')).toBe('Show 2 helpers for worker ' + parent.id);
    await key('Tab');
    expect(document.activeElement).toBe(choose());
    await click(choose());
    expect(dialog().textContent).toContain('Any helpers this worker runs will also stop');
    expect(dialog().textContent).toContain('parent chat and independent workers');
    await tick(10_000);
    expect(list).toHaveBeenCalledTimes(2);
    await key('Escape');
    expect(document.activeElement).toBe(choose());
    expect(visibleIds()).toEqual([sibling.id, other.id, parent.id]);
    await tick(5000);
    expect(visibleIds()).toEqual([parent.id, second.id, replacement.id, sibling.id, other.id]);
    expect(fold().getAttribute('aria-expanded')).toBe('true');
    await click(fold());
    await tick(5000);
    expect(fold()).toBeNull();
    await tick(5000);
    expect(fold().getAttribute('aria-label')).toBe('Hide 2 listed helpers for worker ' + parent.id);
    expect(visibleIds()).toEqual([parent.id, first.id, second.id, sibling.id, other.id]);
    expect(stop).not.toHaveBeenCalled();
  });

  it('requests a stop only for the reviewed Build worker even with its helper folded', async () => {
    const parent = { ...row, mode: 'build' as const };
    const helper = { id: '53551d85-5fb8-47ec-88aa-f57c6f9ccb55', parent_id: parent.id,
      mode: 'explore' as const, ticket: null };
    list.mockResolvedValueOnce({ ...activity, rows: [parent, helper] });
    await mount();
    await click(trigger());
    const fold = get('.worker-activity-fold');
    expect(fold.textContent).toBe('1 helper');
    await click(fold);
    await click(choose());
    expect(dialog().textContent).toContain('Any helpers');
    expect(dialog().textContent).not.toContain(helper.id);
    expect(document.activeElement?.textContent).toBe('Keep running');
    await click(confirm());
    expect(stop.mock.calls).toEqual([[{ target, id: parent.id, ticket, reviewId }]]);
    expect(choose()).toBeNull();
    await click(get('.worker-activity-fold'));
    expect(dialog().querySelector('.worker-activity-helper code')?.textContent).toBe(helper.id);
    expect(dialog().querySelector('.worker-activity-helper button')).toBeNull();
  });

  it('rejects missing, stale or recursive worker parents and never accepts a helper ticket', () => {
    const parent = { ...row, mode: 'build' as const, ticket: null };
    const helper = { ...activity.rows[1]!, parent_id: parent.id, mode: 'explore' as const };
    for (const rows of [
      [helper], [helper, parent], [parent, { ...helper, parent_id: helper.id }],
      [parent, { ...helper, parent_id: target.chat.session_id }],
      [parent, { ...helper, ticket }], [row, helper],
      [{ ...parent, parent_id: helper.id }, helper], [parent, { ...helper, mode: 'build' as const }],
      [parent, helper, { ...helper, id: '7443fc37-8414-46cd-a618-8402dac90419', parent_id: helper.id }],
    ]) expect(() => checkedWorkerActivity(target, { ...activity, rows })).toThrow();
    expect(() => checkedWorkerActivity({ ...target, mode: 'plan' }, { ...activity, rows: [parent, helper] })).toThrow();
  });

  it('only refreshes an open review, keeps confirmation fixed and restores keyboard focus', async () => {
    await mount();
    trigger().focus();
    expect(list).not.toHaveBeenCalled();
    await click(trigger());
    expect(list.mock.calls).toEqual([[{ target }]]);
    expect(trigger().closest('[inert]')).not.toBeNull();
    expect(document.activeElement).toBe(get('[aria-label="Close active workers"]'));
    expect(dialog().textContent).toContain(SESSION_ID_2);
    expect(dialog().querySelectorAll('[data-worker-stop]')).toHaveLength(1);
    expect(dialog().textContent).not.toContain(ticket);
    await tick(5000);
    expect(list).toHaveBeenCalledTimes(2);
    await click(choose());
    expect(document.activeElement?.textContent).toBe('Keep running');
    await key('Tab');
    expect(document.activeElement).toBe(confirm());
    await key('Tab', { shiftKey: true });
    expect(document.activeElement?.textContent).toBe('Keep running');
    expect(dialog().textContent).toContain(row.id);
    expect(dialog().textContent).not.toContain(SESSION_ID_2);
    await tick(10_000);
    await key('F5');
    expect(list).toHaveBeenCalledTimes(2);
    await key('Escape');
    expect(document.activeElement).toBe(choose());
    await key('F5');
    expect(list).toHaveBeenCalledTimes(3);
    await key('Escape');
    await tick(10_000);
    expect(dialog()).toBeNull();
    expect(document.activeElement).toBe(trigger());
    expect(stop).not.toHaveBeenCalled();
    expect(list).toHaveBeenCalledTimes(3);
    expect(host.invoke).toHaveBeenCalledWith('dismiss_session_workers', { reviewId });
  });

  it('does not arm or confirm a worker stop with a repeated or composing key', async () => {
    await mount();
    await click(trigger());
    for (const item of [choose, confirm]) {
      const button = item();
      await act(async () => button.focus());
      for (const init of [{ repeat: true }, { isComposing: true }, { key: ' ', keyCode: 229 }]) {
        const event = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true, ...init });
        await act(async () => { button.dispatchEvent(event); });
        expect(event.defaultPrevented).toBe(true);
        expect(document.activeElement).toBe(button);
        expect(item()).toBe(button);
        expect(stop).not.toHaveBeenCalled();
      }
      await click(button);
    }
    expect(stop.mock.calls).toEqual([[{ target, id: row.id, ticket, reviewId }]]);
  });

  it('confirms explicitly and sends one stop for exactly the reviewed launch', async () => {
    let resolve!: (ok: boolean) => void;
    stop.mockReturnValueOnce(new Promise<boolean>((done) => { resolve = done; }));
    await mount();
    await click(trigger());
    await click(choose());
    await act(async () => { window.dispatchEvent(new Event('blur')); });
    expect(confirm()).toBeNull();
    await click(choose());
    expect(stop).not.toHaveBeenCalled();
    const yes = confirm();
    await act(async () => { yes.click(); yes.click(); });
    await tick(10_000);
    expect(list).toHaveBeenCalledTimes(1);
    expect(stop.mock.calls).toEqual([[{ target, id: row.id, ticket, reviewId }]]);
    await act(async () => resolve(true));
    expect(dialog().textContent).toContain('Stop requested');
    expect(choose()).toBeNull();
    list.mockResolvedValueOnce({ ...activity, rows: [] });
    await tick(5000);
    expect(dialog().textContent).toContain('No active workers');
  });

  it('retires the reviewed ticket when a decision takes priority', async () => {
    await mount();
    await click(trigger());
    await click(choose());
    const previous = confirm();
    await emit({ type: 'permission_requested', request: { id: 'request', session_id: chat.id, action: 'edit', target: 'example' } });
    expect(dialog()).toBeNull();
    expect(get('.permission-dialog')).not.toBeNull();
    await click(previous);
    expect(stop).not.toHaveBeenCalled();
    expect(host.invoke).toHaveBeenCalledWith('dismiss_session_workers', { reviewId });
  });

  it('drops a late response after dismissal without revoking the newer review', async () => {
    let finish!: (value: WorkerActivity) => void;
    list.mockReturnValueOnce(new Promise<WorkerActivity>((resolve) => { finish = resolve; }));
    await mount();
    await click(trigger());
    await key('Escape');
    await click(trigger());
    const old = '11b5cd80-9967-40b4-a1dc-aa3199600510';
    await act(async () => finish({ ...activity, review_id: old, rows: [] }));
    expect(choose()).not.toBeNull();
    expect(host.invoke).toHaveBeenCalledWith('dismiss_session_workers', { reviewId: old });
    expect(host.invoke).not.toHaveBeenCalledWith('dismiss_session_workers', { reviewId });
  });

  it('keeps the sibling list open after a child finish and starts a fresh review', async () => {
    active.sessions.push(session({ id: CHILD_SESSION_ID, parent_id: chat.id }));
    await mount();
    await click(trigger());
    await click(choose());
    const old = confirm();
    list.mockResolvedValue({ ...activity, review_id: '8c54ba75-cbe6-43c3-92b7-f2299149ec22',
      rows: activity.rows.slice(1) });
    await emit({ type: 'turn_finished', session_id: CHILD_SESSION_ID, reason: 'completed', steps: 3 });
    await tick(420);
    expect(dialog()).not.toBeNull();
    expect(confirm()).toBeNull();
    expect(dialog().textContent).toContain(SESSION_ID_2);
    expect(dialog().textContent).not.toContain(CHILD_SESSION_ID);
    await click(old);
    expect(stop).not.toHaveBeenCalled();
  });

  it('discards a confirmation immediately at turn end and ignores a stale click', async () => {
    await mount();
    await click(trigger());
    await click(choose());
    const old = confirm();
    active = snapshot();
    await emit({ type: 'turn_finished', session_id: chat.id, reason: 'completed', steps: 3 });
    await tick(48);
    expect(dialog()).toBeNull();
    await click(old);
    expect(stop).not.toHaveBeenCalled();
    expect(trigger()).toBeNull();
  });

  it('fails closed on ambiguous rows, unexpected fields and unverified stop receipts', async () => {
    for (const invalid of [
      { ...activity, rows: [row, row] }, { ...activity, rows: [{ ...row, id: chat.id }] },
      { ...activity, rows: [{ ...row, ticket: 'private' }] }, { ...activity, rows: [{ ...row, ticket: row.id }] },
      { ...activity, truncated: 'no' }, { ...activity, rows: Array(129).fill(row) },
    ]) expect(() => checkedWorkerActivity(target, invalid as WorkerActivity)).toThrow();
    expect(() => checkedWorkerActivity({ ...target, mode: 'plan' }, activity)).toThrow();
    list.mockResolvedValueOnce({ ...activity, rows: [{ ...row, title: 'private', output: 'private' }] });
    stop.mockRejectedValueOnce(new Error('private service failure'));
    await mount();
    await click(trigger());
    expect(dialog().textContent).not.toContain('private');
    await click(choose());
    await click(confirm());
    expect(dialog().textContent).not.toContain('private');
    expect(dialog().textContent).toContain('Could not verify');
    expect(choose()).toBeNull();
    await tick(10_000);
    expect(stop).toHaveBeenCalledTimes(1);
    expect(list).toHaveBeenCalledTimes(1);
  });

  it('binds activity to an exact primary, draft generation, tab, model, project and live stream', () => {
    const board = stateFromSnapshot(active);
    const owner = workerOwner(board, 1, 'tab')!;
    expect(sameWorkerOwner(owner, workerOwner(board, 1, 'tab'))).toBe(true);
    expect(sameWorkerOwner(owner, workerOwner(board, 2, 'tab'))).toBe(false);
    expect(sameWorkerOwner(owner, workerOwner(board, 1, 'new-tab'))).toBe(false);
    for (const change of [
      { busy: false }, { cancelling: true }, { agent: 'custom' }, { modelId: 'other' },
      { workspacePath: '/different' }, { streamingTurnId: 'next' }, { runningSessionIds: [SESSION_ID_2] },
      { activeSession: { ...chat, parent_id: SESSION_ID_2 } }, { activeSession: { ...chat, created_at: 0 } },
    ]) expect(sameWorkerOwner(owner, workerOwner({ ...board, ...change }, 1, 'tab'))).toBe(false);
  });
});

describe('Background status in the transcript', () => {
  const turnId = '8b173e9d-4433-4755-8d1a-702075694d21';
  const first = { message_id: '30f31289-f6c6-444e-93fd-52cd500ba00b', call_id: 'a"] + demo' };
  const second = { ...first, message_id: '30f31289-f6c6-444e-93fd-52cd500ba00c' };
  const begin = (id = first) => emit({ type: 'tool_call_started', session_id: chat.id, ...id, name: 'subagent',
    arguments: { thread: 'review', background: true, description: 'Check references', prompt: 'private' } });
  const complete = (id = first) => emit({ type: 'tool_call_completed', session_id: chat.id, ...id, name: 'subagent',
    output: 'Started background Explore thread review. sessionID=' + CHILD_SESSION_ID, is_error: false, truncated: false });
  const summary = () => get('.tool-summary-toggle');

  it('tracks the exact launch while preserving the parent result, manual review, selection and focus', async () => {
    active.steer_turn_id = turnId;
    launches.mockResolvedValue([first]);
    await mount();
    await begin();
    expect(launches).not.toHaveBeenCalled();
    await complete();
    expect(launches.mock.calls).toEqual([[{ target, turnId }]]);
    expect(summary().textContent).toBe('1 agent running');
    expect(get('.composer-status').textContent).toBe('1 agent running');
    expect(summary().querySelector('.tool-summary-spinner')).not.toBeNull();
    expect(container.textContent).not.toContain(first.call_id);
    await click(summary());
    const selected = get('.tool-step-main');
    expect(selected.querySelector('.tool-status-running')).not.toBeNull();
    expect(selected.querySelector('.tool-worker-running')?.textContent).toBe('Agent running');
    expect(selected.querySelector('.tool-duration')).toBeNull();
    expect(list).not.toHaveBeenCalled();
    selected.focus();
    await emit({ type: 'text_delta', session_id: chat.id, message_id: second.message_id, delta: 'Checking' });
    await tick(48);
    expect(get('.composer-status').textContent).toBe('Responding…');
    expect(launches).toHaveBeenCalledTimes(1);
    launches.mockResolvedValue([]);
    await tick(1300);
    expect(summary().textContent).toBe('Used 1 tool · Background Explore');
    expect(get('.tool-step-main')).toBe(selected);
    expect(document.activeElement).toBe(selected);
    expect(selected.querySelector('.tool-status-completed')).not.toBeNull();
    expect(selected.querySelector('.tool-duration')).not.toBeNull();
    await tick(10_000);
    expect(launches).toHaveBeenCalledTimes(2);
    expect(list).not.toHaveBeenCalled();
    expect(stop).not.toHaveBeenCalled();
  });

  it('distinguishes repeated call ids and never replaces an open stop confirmation with a passive poll', async () => {
    active.steer_turn_id = turnId;
    launches.mockResolvedValueOnce([first]).mockResolvedValueOnce([second, first]).mockResolvedValue([second]);
    await mount();
    await begin();
    await complete();
    await begin(second);
    await complete(second);
    expect(summary().textContent).toBe('2 agents running');
    await click(summary());
    const rows = [...container.querySelectorAll('.tool-step-main')];
    expect(rows).toHaveLength(2);
    await click(trigger());
    await click(choose());
    const prior = confirm();
    await tick(1300);
    expect(launches).toHaveBeenCalledTimes(3);
    expect(summary().textContent).toBe('1 agent running');
    expect(rows[0].querySelector('.tool-worker-running')).toBeNull();
    expect(rows[1].querySelector('.tool-worker-running')).not.toBeNull();
    expect(confirm()).toBe(prior);
    expect(list).toHaveBeenCalledTimes(1);
    expect(stop).not.toHaveBeenCalled();
    expect(host.invoke).not.toHaveBeenCalledWith('dismiss_session_workers', expect.anything());
  });

  it('preserves a still-live background launch across a delivered steer and releases it on turn finish', async () => {
    active.steer_turn_id = turnId;
    launches.mockResolvedValue([first]);
    await mount();
    await begin();
    await complete();
    await emit({ type: 'steer_injected', session_id: chat.id, message_id: second.message_id, text: 'While here' });
    expect(summary().textContent).toBe('1 agent running');
    active = snapshot();
    await emit({ type: 'turn_finished', session_id: chat.id, reason: 'completed', steps: 3 });
    expect(get('[data-active-workers]')).toBeNull();
    const count = launches.mock.calls.length;
    await tick(10_000);
    expect(launches).toHaveBeenCalledTimes(count);
    expect(get('[data-active-workers]')).toBeNull();
  });

  it('uses neither textual output nor a worker review as a substitute for missing native turn identity', async () => {
    await mount();
    await begin();
    await complete();
    await tick(6000);
    expect(summary().textContent).toBe('Used 1 tool · Background Explore');
    expect(launches).not.toHaveBeenCalled();
    expect(list).not.toHaveBeenCalled();
  });
});
