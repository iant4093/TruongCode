// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from '../App';
import { setTaskbarAttention } from '../contract';
import { draftStorageKey, saveDrafts } from '../lib/drafts';
import { PREFS_STORAGE_KEY } from '../lib/preferences';
import { SESSION_STATE_STORAGE_KEY } from '../lib/sessionState';
import { MESSAGE_ID, NOW, session, snapshot, userMessage } from './fixtures';

const host = vi.hoisted(() => ({
  invoke: vi.fn(), listeners: new Map<string, (event: { payload: unknown }) => void>(),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, fn: (event: { payload: unknown }) => void) => {
    host.listeners.set(name, fn);
    return () => host.listeners.delete(name);
  },
}));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const first = session({ title: 'Current' });
const task = session({ title: 'Task', id: '22222222-2222-4222-8222-222222222222' });
const worker = session({ id: '33333333-3333-4333-8333-333333333333', parent_id: task.id });
const second = session({ title: 'Second job', id: '44444444-4444-4444-8444-444444444444' });
const nested = session({ id: '55555555-5555-4555-8555-555555555555', parent_id: worker.id });
const request = { id: 'request', session_id: nested.id, call_id: 'private-call', created_at: NOW };
const secret = { ...request, name: 'PRIVATE_VARIABLE', reason: 'private reason', scope: 'project' };
const ask = { ...request, questions: [{ question: 'private question', options: [{ label: 'private option' }] }] };
const permission = {
  type: 'permission_requested',
  request: { id: 'approval', session_id: worker.id, action: 'edit', target: 'private.txt', description: 'private diff' },
};
const emit = (payload: unknown, channel = 'agent-event') => act(async () => {
  host.listeners.get(channel)!({ payload });
});
const finish = (reason: string, id = task.id) => emit({ type: 'turn_finished', session_id: id, reason, steps: 1 });
const tab = (id: string) => document.querySelector<HTMLElement>('[role=tab][data-tab-id="' + id + '"]')!;
const marker = (id: string) => tab(id).querySelector<HTMLElement>('[data-tab-status]');
const composer = () => document.querySelector<HTMLTextAreaElement>('.composer-input')!;
const records = () => JSON.stringify(localStorage);

const scroll = Object.getOwnPropertyDescriptor(Element.prototype, 'scrollIntoView');
let root: Root;
let hostNode: HTMLElement;
let running: string[];
let displayed: typeof first;
let sessions: typeof first[];

beforeEach(() => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Object.defineProperty(Element.prototype, 'scrollIntoView', { value: vi.fn(), configurable: true });
  localStorage.clear();
  displayed = first;
  sessions = [first, task, worker, second, nested];
  running = [task.id, second.id];
  host.invoke.mockReset().mockImplementation(async (name: string, args?: { sessionId: string }) => {
    switch (name) {
      case 'get_session_archives': return {};
      case 'load_session':
      case 'bootstrap': {
        if (name === 'load_session') displayed = sessions.find((s) => s.id === args!.sessionId)!;
        return snapshot({ session: displayed, sessions, running_session_ids: running, running_session_id: running[0] ?? null,
          busy: running.includes(displayed.id), messages: [userMessage(MESSAGE_ID, 'Request', NOW, displayed.id)] });
      }
      case 'get_home_overview': return { workspace_path: '/work/demo', sessions: [], projects: [] };
      case 'set_close_to_tray': case 'set_taskbar_attention': return;
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_projects': case 'list_empty_sessions':
      case 'pending_questions': case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected command ' + name);
    }
  });
  hostNode = document.createElement('div');
  document.body.append(hostNode);
  root = createRoot(hostNode);
});
afterEach(() => {
  act(() => root.unmount());
  hostNode.remove();
  if (scroll) Object.defineProperty(Element.prototype, 'scrollIntoView', scroll);
  else Reflect.deleteProperty(Element.prototype, 'scrollIntoView');
  localStorage.clear();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  vi.useRealTimers();
  expect(host.invoke.mock.calls.filter(([name]) => /^(send_prompt|reply_permission|answer_question|answer_secret_request|cancel_turn|stop_turn|delete_session)$/.test(name))).toEqual([]);
});

async function mount(top = false) {
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
    openTabs: [
      { id: 'first', sessionId: first.id }, { id: 'task', sessionId: task.id },
      { id: 'copy', sessionId: task.id }, { id: 'second', sessionId: second.id },
    ],
    activeTabId: 'first', interfaceLayout: top ? 'top' : 'side',
  }));
  saveDrafts({ [draftStorageKey(first.id)]: 'Keep this draft' });
  await act(async () => root.render(createElement(App)));
  expect(tab('first').getAttribute('aria-selected')).toBe('true');
}

function status(label: string, kind?: string) {
  for (const id of ['task', 'copy']) {
    expect(tab(id).getAttribute('aria-label')).toBe('Task · ' + label);
    expect(marker(id)?.dataset.tabStatus).toBe(kind);
    expect(tab(id).outerHTML.toLowerCase()).not.toContain('private');
  }
  expect(records().toLowerCase()).not.toContain('private');
  expect(tab('second').getAttribute('aria-label')).toBe('Second job · Turn running');
  expect(marker('second')).toBeNull();
  expect(tab('first').getAttribute('aria-selected')).toBe('true');
  expect(composer().value).toBe('Keep this draft');
}

describe('live tab activity', () => {
  it('never transmits out-of-range or non-numeric indicators', async () => {
    for (const count of [-1, 0.5, 100, Number.NaN, Infinity, '1' as unknown as number]) {
      await setTaskbarAttention(count);
    }
    expect(host.invoke).not.toHaveBeenCalled();
    await setTaskbarAttention(99);
    await setTaskbarAttention(0);
    expect(host.invoke.mock.calls).toEqual([
      ['set_taskbar_attention', { count: 99 }], ['set_taskbar_attention', { count: 0 }],
    ]);
  });

  it.each([false, true])('sends only a distinct count for approved alert categories and clears on read (top=%s)', async (top) => {
    vi.stubGlobal('__TAURI_INTERNALS__', {});
    vi.spyOn(navigator, 'platform', 'get').mockReturnValue('Win32');
    const counts = () => host.invoke.mock.calls.filter(([name]) => name === 'set_taskbar_attention')
      .map(([, args]) => args);
    await mount(top);
    await emit(secret, 'secret-requested');
    expect(counts()).toEqual([]);
    await emit(ask, 'question-asked');
    await emit(permission);
    expect(counts()).toEqual([{ count: 1 }]);
    await emit({ type: 'permission_resolved', request_id: 'approval', decision: 'deny' });
    expect(counts()).toEqual([{ count: 1 }]);
    await emit({ id: request.id, status: 'skipped' }, 'question-resolved');
    await emit({ ...secret, status: 'skipped' }, 'secret-resolved');
    expect(counts()).toEqual([{ count: 1 }, { count: 0 }]);
    running = [second.id];
    await finish('completed');
    expect(counts().at(-1)).toEqual({ count: 1 });
    await act(async () => tab('copy').click());
    expect(counts().at(-1)).toEqual({ count: 0 });
  });

  it.each([false, true])('attributes nested waiting requests and clears them without disclosing content (top=%s)', async (top) => {
    await mount(top);
    status('Turn running');
    await emit(ask, 'question-asked');
    status('Needs input', 'question');
    expect(tab('copy').dataset.busy).toBe('true');
    await emit(permission);
    status('Needs approval', 'approval');
    await emit({ type: 'permission_resolved', request_id: 'approval', decision: 'deny' });
    status('Needs input', 'question');
    await emit({ id: request.id, status: 'skipped' }, 'question-resolved');
    status('Turn running');
    await emit(secret, 'secret-requested');
    status('Needs input', 'question');
    await emit({ ...secret, status: 'skipped' }, 'secret-resolved');
    status('Turn running');
  });

  it.each([false, true])('shows an unread failure in both views and the preview until the exact chat is read (top=%s)', async (top) => {
    await mount(top);
    running = [second.id];
    await finish('error');
    status('Turn failed · Unread', 'failed');
    expect(localStorage.getItem(SESSION_STATE_STORAGE_KEY)).not.toContain('failed');
    act(() => {
      tab('copy').dispatchEvent(new PointerEvent('pointerover', { bubbles: true, pointerType: 'mouse' }));
    });
    act(() => { vi.advanceTimersByTime(800); });
    expect(document.querySelector('.session-tab-preview')?.textContent).toContain('Task · Turn failed · Unread');
    await act(async () => tab('copy').click());
    expect(tab('copy').getAttribute('aria-selected')).toBe('true');
    expect(tab('copy').getAttribute('aria-label')).toBe('Task');
    expect(tab('task').getAttribute('aria-label')).toBe('Task');
    expect(marker('copy')).toBeNull();
    expect(marker('task')).toBeNull();
  });

  it.each(['cancelled', 'completed', 'max_steps'])('distinguishes %s without replacing another chat', async (reason) => {
    await mount();
    running = [second.id];
    await finish(reason);
    if (reason === 'max_steps') status('Turn failed · Unread', 'failed');
    else {
      expect(marker('task')).toBeNull();
      expect(tab('task').getAttribute('aria-label')).toBe(reason === 'completed' ? 'Task · Unread' : 'Task');
    }
    await finish('error'); // stale duplicate with no running owner
    if (reason !== 'max_steps') expect(marker('copy')).toBeNull();
  });

  it('keeps the failure through the first stale busy snapshot until the hidden finish settles', async () => {
    await mount();
    await finish('error');
    expect(tab('copy').getAttribute('aria-label')).toContain('Turn running');
    running = [second.id];
    await act(async () => { vi.advanceTimersByTime(180); });
    status('Turn failed · Unread', 'failed');
  });

  it('does not advertise a muted failure or persist a new result field', async () => {
    localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ muted: [task.id] }));
    await mount();
    running = [second.id];
    await finish('error');
    expect(marker('task')).toBeNull();
    expect(tab('task').getAttribute('aria-label')).toBe('Task');
    const saved = JSON.parse(localStorage.getItem(SESSION_STATE_STORAGE_KEY)!);
    expect(saved.unread).toContain(task.id);
    expect(saved).not.toHaveProperty('tabFailures');
  });

  it('avoids guessing at idle, unknown or unrelated worker requests', async () => {
    running = [second.id];
    await mount();
    await emit(ask, 'question-asked');
    await emit({ ...ask, id: 'other', session_id: 'unknown' }, 'question-asked');
    expect(marker('task')).toBeNull();
    expect(marker('second')).toBeNull();
    expect(tab('task').getAttribute('aria-label')).toBe('Task');
  });

  it('does not carry a failed outcome across later launches or replaced identities', async () => {
    await mount();
    running = [second.id];
    sessions = [first, { ...task, created_at: task.created_at + 1 }, second];
    await finish('error');
    status('Unread');
    await act(async () => root.render(null));
    await mount();
    status('Unread');
  });
});

describe('completion while the displayed chat is inactive', () => {
  const windowFocus = (focused: boolean) => act(async () => {
    vi.mocked(document.hasFocus).mockReturnValue(focused);
    window.dispatchEvent(new FocusEvent(focused ? 'focus' : 'blur'));
  });
  const current = () => tab('first');
  const unread = () => JSON.parse(localStorage.getItem(SESSION_STATE_STORAGE_KEY) ?? '{}').unread ?? [];
  const boots = () => host.invoke.mock.calls.filter(([name]) => name === 'bootstrap').length;

  const fullPanel = async () => {
    await act(async () => {
      document.querySelector('[data-dock-toggle]')!.dispatchEvent(
        new MouseEvent('click', { bubbles: true, cancelable: true, altKey: true }),
      );
    });
    expect(document.querySelector('.has-full-panel')).not.toBeNull();
  };
  const showTranscript = () => act(async () => document.querySelector<HTMLButtonElement>('.dock-chat-toggle')!.click());

  it.each(['completed', 'error', 'max_steps', 'cancelled'])(
    'keeps a covered %s receipt through foreground return until Show chat', async reason => {
      running = [first.id];
      await mount();
      await fullPanel();
      await windowFocus(false);
      running = [];
      await finish(reason, first.id);
      await windowFocus(true);
      await act(async () => { vi.advanceTimersByTime(8100); });
      const cancelled = reason === 'cancelled';
      expect(unread()).toEqual(cancelled ? [] : [first.id]);
      expect(current().dataset.unread).toBe(cancelled ? undefined : 'true');
      expect(current().getAttribute('aria-label')).toBe(cancelled ? 'Current' :
        reason === 'completed' ? 'Current · Unread' : 'Current · Turn failed · Unread');
      expect(marker('first')?.dataset.tabStatus).toBe(cancelled || reason === 'completed' ? undefined : 'failed');
      await showTranscript();
      expect(document.querySelector('.has-panel-chat')).not.toBeNull();
      expect(unread()).toEqual([]);
      expect(marker('first')).toBeNull();
      expect(composer().value).toBe('Keep this draft');
    },
  );

  it.each(['manual', 'peer', 'replacement'])('does not claim a %s mark when exposing covered chat', async mode => {
    running = [first.id];
    await mount();
    if (mode === 'manual') {
      act(() => document.querySelector<HTMLButtonElement>('.session-header-actions')!.click());
      act(() => document.querySelector<HTMLButtonElement>('[data-session-action="unread"]')!.click());
    }
    await fullPanel();
    if (mode === 'replacement') {
      displayed = { ...first, created_at: first.created_at + 10 };
      sessions = [displayed, task, second];
    }
    running = [];
    await finish('error', first.id);
    expect(unread()).toEqual([first.id]);
    if (mode === 'peer') {
      const key = SESSION_STATE_STORAGE_KEY;
      const raw = localStorage.getItem(key)!;
      act(() => {
        for (const newValue of ['{"unread":[]}', raw]) {
          const oldValue = localStorage.getItem(key);
          localStorage.setItem(key, newValue);
          window.dispatchEvent(new StorageEvent('storage', { key, oldValue, newValue, storageArea: localStorage }));
        }
      });
    }
    if (mode === 'replacement') expect(document.querySelector('.has-full-panel')).toBeNull();
    else await showTranscript();
    expect(unread()).toEqual([first.id]);
  });

  it('retains a covered failure on a different tab until its own chat opens', async () => {
    running = [first.id];
    await mount();
    await fullPanel();
    running = [];
    await finish('error', first.id);
    await act(async () => tab('task').click());
    expect(tab('task').getAttribute('aria-selected')).toBe('true');
    expect(unread()).toEqual([first.id]);
    expect(marker('first')?.dataset.tabStatus).toBe('failed');
    await act(async () => current().click());
    expect(unread()).toEqual([]);
    expect(marker('first')).toBeNull();
  });

  it('releases a covered mark after the next confirmed turn on the same hidden chat', async () => {
    running = [first.id];
    await mount();
    await fullPanel();
    running = [];
    await finish('completed', first.id);
    expect(unread()).toEqual([first.id]);
    running = [first.id];
    await emit({
      type: 'external_prompt', session_id: first.id, workspace_path: '/work/demo',
      message_id: '77777777-1111-4010-8010-888888888888', text: 'Another request',
    });
    expect(current().dataset.busy).toBe('true');
    running = [];
    await finish('error', first.id);
    expect(unread()).toEqual([first.id]);
    expect(marker('first')?.dataset.tabStatus).toBe('failed');
    await showTranscript();
    expect(unread()).toEqual([]);
  });

  it.each(['reselect', 'background'])('waits for a visible foreground transcript after %s', async mode => {
    running = [first.id];
    await mount();
    await fullPanel();
    running = [];
    await finish('completed', first.id);
    if (mode === 'reselect') await act(async () => current().click());
    else await windowFocus(false);
    expect(unread()).toEqual([first.id]);
    await showTranscript();
    expect(document.querySelector('.has-panel-chat')).not.toBeNull();
    if (mode === 'background') {
      expect(unread()).toEqual([first.id]);
      await windowFocus(true);
    }
    expect(unread()).toEqual([]);
  });

  it.each(['late blur', 'stale focus', 'hidden without blur'])(
    'keeps an active reply unread after %s until the page is actually in front', async cause => {
      const hidden = vi.spyOn(document, 'hidden', 'get').mockReturnValue(false);
      running = [first.id];
      await mount();
      if (cause === 'hidden without blur') {
        hidden.mockReturnValue(true);
      } else {
        vi.mocked(document.hasFocus).mockReturnValue(false);
        if (cause === 'stale focus') {
          await act(async () => { window.dispatchEvent(new FocusEvent('focus')); });
        }
      }
      running = [];
      await finish('completed', first.id);
      expect(unread()).toEqual([first.id]);
      expect(current().dataset.unread).toBe('true');
      if (cause === 'hidden without blur') {
        hidden.mockReturnValue(false);
        await act(async () => { document.dispatchEvent(new Event('visibilitychange')); });
      } else {
        await windowFocus(true);
      }
      expect(unread()).toEqual([]);
    });

  it.each(['hidden', 'unfocused'])('does not acknowledge a tab whose load finishes %s', async cause => {
    localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ unread: [task.id, second.id] }));
    const hidden = vi.spyOn(document, 'hidden', 'get').mockReturnValue(false);
    running = [];
    await mount();
    let release!: () => void;
    const opening = new Promise<void>((resolve) => { release = resolve; });
    const dispatch = host.invoke.getMockImplementation()!;
    host.invoke.mockImplementation(async (name: string, args?: unknown) => {
      if (name === 'load_session') await opening;
      return dispatch(name, args);
    });
    await act(async () => tab('task').click());
    expect(host.invoke.mock.calls.filter(([name]) => name === 'load_session')).toHaveLength(1);
    if (cause === 'hidden') hidden.mockReturnValue(true);
    else vi.mocked(document.hasFocus).mockReturnValue(false);
    await act(async () => release());
    expect(tab('task').getAttribute('aria-selected')).toBe('true');
    expect(unread()).toEqual([task.id, second.id]);
    hidden.mockReturnValue(false);
    await windowFocus(true);
    // Returning alone must not claim a mark that predates this view.
    expect(unread()).toEqual([task.id, second.id]);
    await act(async () => tab('task').click());
    expect(unread()).toEqual([second.id]);
  });

  it.each([false, true])('never claims a prior unread mark on an unfocused restore (hidden=%s)', async (hidden) => {
    localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ unread: [first.id, second.id] }));
    vi.mocked(document.hasFocus).mockReturnValue(false);
    const visibility = vi.spyOn(document, 'hidden', 'get').mockReturnValue(hidden);
    await mount();
    expect(unread()).toEqual([first.id, second.id]);
    visibility.mockReturnValue(false);
    await windowFocus(true);
    expect(unread()).toEqual([first.id, second.id]);
    expect(current().dataset.unread).toBe('true');
    await act(async () => current().click());
    expect(unread()).toEqual([second.id]);
  });

  it.each(['error', 'max_steps', 'cancelled'])('rechecks a late %s receipt once, preserving the outcome', async (reason) => {
    running = [first.id, task.id];
    await mount();
    await windowFocus(false);
    const initial = boots();
    await finish(reason, first.id);
    expect(current().dataset.busy).toBe('true');
    expect(boots()).toBe(initial + 1);
    running = [task.id];
    await act(async () => { vi.advanceTimersByTime(200); });
    expect(current().getAttribute('aria-label')).toBe(reason === 'cancelled' ? 'Current' : 'Current · Turn failed · Unread');
    expect(current().dataset.busy).toBeUndefined();
    await act(async () => { vi.advanceTimersByTime(500); });
    expect(boots()).toBe(initial + 2);
    await windowFocus(true);
    expect(current().getAttribute('aria-label')).toBe('Current');
    expect(boots()).toBe(initial + 2);
  });

  it('leaves the user’s explicit Mark as unread in place after focus returns', async () => {
    running = [first.id];
    await mount();
    act(() => document.querySelector<HTMLButtonElement>('.session-header-actions')!.click());
    act(() => document.querySelector<HTMLButtonElement>('[data-session-action="unread"]')!.click());
    expect(unread()).toEqual([first.id]);
    await windowFocus(false);
    running = [];
    await finish('completed', first.id);
    await windowFocus(true);
    expect(unread()).toEqual([first.id]);
    expect(current().dataset.unread).toBe('true');
  });

  it('does not erase an intervening manual mark in another window even when it has the same ID', async () => {
    running = [first.id];
    await mount(true);
    await windowFocus(false);
    running = [];
    await finish('error', first.id);
    expect(unread()).toEqual([first.id]);
    const key = SESSION_STATE_STORAGE_KEY;
    const raw = localStorage.getItem(key)!;
    act(() => {
      for (const newValue of ['{"unread":[]}', raw]) {
        const oldValue = localStorage.getItem(key);
        localStorage.setItem(key, newValue);
        window.dispatchEvent(new StorageEvent('storage', { key, oldValue, newValue, storageArea: localStorage }));
      }
    });
    await windowFocus(true);
    expect(localStorage.getItem(key)).toBe(raw);
    expect(current().dataset.unread).toBe('true');
  });

  it('keeps other chats unread and respects hidden state even if focus arrives first', async () => {
    const hidden = vi.spyOn(document, 'hidden', 'get').mockReturnValue(false);
    running = [first.id, task.id];
    await mount();
    await windowFocus(false);
    hidden.mockReturnValue(true);
    act(() => { document.dispatchEvent(new Event('visibilitychange')); });
    running = [task.id];
    await finish('completed', first.id);
    running = [];
    await finish('error', task.id);
    await windowFocus(true);
    expect(unread()).toEqual([first.id, task.id]);
    hidden.mockReturnValue(false);
    await act(async () => { document.dispatchEvent(new Event('visibilitychange')); });
    expect(unread()).toEqual([task.id]);
    expect(current().dataset.unread).toBeUndefined();
    expect(marker('copy')?.dataset.tabStatus).toBe('failed');
  });

  it('keeps a muted chat quiet before and after a verified return', async () => {
    localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ muted: [first.id] }));
    running = [first.id];
    await mount();
    await windowFocus(false);
    running = [];
    await finish('error', first.id);
    expect(unread()).toEqual([first.id]);
    expect(current().getAttribute('aria-label')).toBe('Current');
    await windowFocus(true);
    expect(unread()).toEqual([]);
    expect(current().getAttribute('aria-label')).toBe('Current');
  });

  it('cannot clear or recheck a replacement chat with the same id', async () => {
    running = [first.id];
    await mount();
    await windowFocus(false);
    const initial = boots();
    displayed = { ...first, created_at: first.created_at + 1 };
    sessions = [displayed, task, second];
    await finish('error', first.id);
    await act(async () => { vi.advanceTimersByTime(360); });
    await windowFocus(true);
    expect(boots()).toBe(initial + 1);
    expect(unread()).toEqual([first.id]);
    expect(marker('first')?.dataset.tabStatus).not.toBe('failed');
  });

  it('does not refresh the chat selected after a stale snapshot', async () => {
    running = [first.id];
    await mount();
    await finish('cancelled', first.id);
    expect(current().dataset.busy).toBe('true');
    running = [];
    await act(async () => tab('copy').click());
    const before = boots();
    expect(tab('copy').getAttribute('aria-selected')).toBe('true');
    await act(async () => { vi.advanceTimersByTime(220); });
    expect(boots()).toBe(before);
    expect(tab('copy').getAttribute('aria-selected')).toBe('true');
  });

  it('does not refresh or acknowledge a newer request discovered in the same chat', async () => {
    running = [first.id];
    await mount();
    const dispatch = host.invoke.getMockImplementation()!;
    host.invoke.mockImplementation((name: string, args?: unknown) => {
      if (name !== 'bootstrap') return dispatch(name, args);
      return snapshot({ session: first, sessions, busy: true, running_session_ids: running, running_session_id: first.id,
        messages: [userMessage('fresh-id', 'The newer request', NOW + 100, first.id)] });
    });
    await windowFocus(false);
    const initial = boots();
    await finish('error', first.id);
    await act(async () => { vi.advanceTimersByTime(360); });
    await windowFocus(true);
    expect(boots()).toBe(initial + 1);
    expect(current().dataset.busy).toBe('true');
    expect(unread()).toEqual([first.id]);
    expect(document.querySelector('.transcript-content')!.textContent).toContain('The newer request');
  });

  it('does not call an unverified snapshot a view when refresh fails', async () => {
    running = [first.id];
    await mount();
    await windowFocus(false);
    const dispatch = host.invoke.getMockImplementation()!;
    host.invoke.mockImplementation((name: string, args?: unknown) =>
      name === 'bootstrap' ? Promise.reject(new Error('Unavailable')) : dispatch(name, args));
    running = [];
    await finish('error', first.id);
    await windowFocus(true);
    expect(unread()).toEqual([first.id]);
    expect(current().getAttribute('aria-label')).toBe('Current · Turn failed · Unread');
  });

  it('does not mark an old idle finish in a blurred window', async () => {
    running = [];
    await mount();
    await windowFocus(false);
    await finish('error', first.id);
    expect(unread()).toEqual([]);
    expect(current().dataset.unread).toBeUndefined();
  });

  it.each(['completed', 'error', 'cancelled'])('shows %s only until the same chat is seen', async (reason) => {
    running = [first.id, task.id];
    await mount();
    const field = composer();
    act(() => { field.focus(); field.setSelectionRange(2, 6); });
    expect(document.hidden).toBe(false);
    await windowFocus(false);
    running = [task.id];
    await finish(reason, first.id);
    const label = reason === 'error' ? ' · Turn failed · Unread' : reason === 'completed' ? ' · Unread' : '';
    expect(current().getAttribute('aria-label')).toBe('Current' + label);
    expect(unread()).toEqual(reason === 'cancelled' ? [] : [first.id]);
    await windowFocus(true);
    expect(current().getAttribute('aria-label')).toBe('Current');
    expect(unread()).toEqual([]);
    expect(document.activeElement).toBe(field);
    expect([field.value, field.selectionStart, field.selectionEnd]).toEqual(['Keep this draft', 2, 6]);
    expect(tab('task').dataset.busy).toBe('true');
  });
});

const folderToggle = () => document.querySelector<HTMLButtonElement>('.pin-folder-heading button')!;
const folderSignal = () => document.querySelector<HTMLElement>('.pin-folder-heading [data-pin-status]')?.dataset.pinStatus;
const groupedSessions = [first, task, second];
async function mountFolder(options: { muted?: string[]; unread?: string[]; closed?: boolean } = {}) {
  const members = groupedSessions.map((row) => ({ id: row.id, createdAt: row.created_at }));
  localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({
    pinned: groupedSessions.map((row) => row.id), muted: options.muted, unread: options.unread,
    pinFolders: [{ id: 'group', workspace: '/work/demo', name: 'Build', color: 'green', collapsed: true, members }],
  }));
  if (!options.closed) return mount();
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
    openTabs: [{ id: 'first', sessionId: first.id }, { id: 'second', sessionId: second.id }],
    activeTabId: 'first', interfaceLayout: 'side',
  }));
  saveDrafts({ [draftStorageKey(first.id)]: 'Keep this draft' });
  await act(async () => root.render(createElement(App)));
  expect(tab('task')).toBeNull();
}
const checkFolderPrivacy = () => {
  expect(folderToggle().outerHTML.toLowerCase()).not.toContain('private');
  expect(folderToggle().outerHTML).not.toContain(task.id);
  expect(folderToggle().outerHTML).not.toContain(worker.id);
  expect(folderToggle().outerHTML).not.toContain(nested.id);
  expect(records().toLowerCase()).not.toContain('private');
  expect(records()).not.toContain('tabFailures');
  expect(records()).not.toContain('failure');
  expect(composer().value).toBe('Keep this draft');
  expect(tab('first').getAttribute('aria-selected')).toBe('true');
};

describe('pin folder activity in the workbench', () => {
  it.each([false, true])('aggregates worker questions, approvals and masked requests for muted pins without leaking details (closed=%s)', async (closed) => {
    running = [task.id];
    await mountFolder({ closed, muted: [task.id], unread: [second.id] });
    expect(folderSignal()).toBe('unread');
    expect(folderToggle().getAttribute('aria-description')).toContain('Green folder');
    await emit(ask, 'question-asked');
    expect(folderSignal()).toBe('question');
    expect(folderToggle().getAttribute('aria-description')).toContain('Needs input');
    checkFolderPrivacy();
    await emit(permission);
    expect(folderSignal()).toBe('approval');
    expect(folderToggle().getAttribute('aria-description')).toContain('Needs approval');
    expect(folderToggle().querySelector('.tab-unread-dot')).toBeNull();
    checkFolderPrivacy();
    await emit({ type: 'permission_resolved', request_id: 'approval', decision: 'deny' });
    expect(folderSignal()).toBe('question');
    await emit({ id: request.id, status: 'skipped' }, 'question-resolved');
    expect(folderSignal()).toBe('unread');
    await emit(secret, 'secret-requested');
    expect(folderSignal()).toBe('question');
    checkFolderPrivacy();
    await emit({ ...secret, status: 'skipped' }, 'secret-resolved');
    expect(folderSignal()).toBe('unread');
    running = [];
    await finish('error');
    expect(folderSignal()).toBe('unread');
    expect(folderToggle().title).not.toContain('Turn failed');
    checkFolderPrivacy();
  });

  it.each([false, true])('keeps only a generic failure until read and returns to the ordinary unread mark across reload (closed=%s)', async (closed) => {
    running = [task.id];
    await mountFolder({ closed, unread: [second.id] });
    running = [];
    await finish('error');
    expect(folderSignal()).toBe('failed');
    expect(folderToggle().getAttribute('aria-description')).toContain('Turn failed');
    expect(folderToggle().getAttribute('aria-description')).toContain('2 unread');
    expect(records()).not.toContain('failed');
    checkFolderPrivacy();
    await act(async () => folderToggle().click());
    expect(folderSignal()).toBeUndefined();
    expect(folderToggle().title).not.toContain('Turn failed');
    await act(async () => folderToggle().click());
    expect(folderSignal()).toBe('failed');
    await act(async () => root.render(null));
    await mount();
    expect(folderSignal()).toBe('unread');
    expect(folderToggle().getAttribute('aria-description')).toContain('2 unread');
    expect(folderToggle().title).not.toContain('Turn failed');
    checkFolderPrivacy();
  });

  it('removes a failure when the exact chat opens and never promotes a duplicate to a separate owner', async () => {
    await mountFolder();
    running = [second.id];
    await finish('error');
    expect(folderSignal()).toBe('failed');
    expect(folderToggle().title).toContain('1 unread');
    expect(folderToggle().title).toContain('3 pinned chats');
    await act(async () => tab('copy').click());
    expect(folderSignal()).toBeUndefined();
    expect(folderToggle().title).not.toContain('unread');
    expect(folderToggle().title).not.toContain('Turn failed');
    expect(marker('task')).toBeNull();
    expect(marker('copy')).toBeNull();
  });

  it('drops unverified membership after replacement even if the prior chat finishes late', async () => {
    await mountFolder();
    running = [second.id];
    sessions = [first, { ...task, created_at: task.created_at + 1 }, second];
    await finish('error');
    expect(folderToggle().title).toContain('2 pinned chats');
    expect(folderSignal()).toBeUndefined();
    checkFolderPrivacy();
  });
});
