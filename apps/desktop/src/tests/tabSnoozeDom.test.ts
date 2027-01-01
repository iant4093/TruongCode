// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from '../App';
import { hideContextMenu } from '../components/ContextMenu';
import { CLOSED_TABS_KEY } from '../lib/closedTabHistory';
import { PREFS_STORAGE_KEY, loadPreferences } from '../lib/preferences';
import { HARD_MAX_OPEN_TABS } from '../lib/tabs';
import { SESSION_STATE_STORAGE_KEY } from '../lib/sessionState';
import { MESSAGE_ID, NOW, session, snapshot, userMessage } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
const listeners = vi.hoisted(() => new Map<string, (event: { payload: unknown }) => void>());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async (name: string, fn: (event: { payload: unknown }) => void) => {
  listeners.set(name, fn);
  return () => listeners.delete(name);
} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const workspace = '/work/private';
const sessions = ['Original title', 'Local changes', 'A third chat'].map((title, n) =>
  session({ title, id: String(n + 1).repeat(8) + '-1111-4111-8111-111111111111' }));
const tabs = sessions.map((row) => ({ id: 'tab:' + row.id, sessionId: row.id }));
const first = tabs[0]!, second = tabs[1]!;
const duplicate = { ...second, id: second.id + '~2' };
const ownerRows = (ids: string[]) => sessions.filter((row) => ids.includes(row.id))
  .map((row) => ({ id: row.id, workspace_path: workspace, created_at: row.created_at }));
const lookup = vi.fn(async (ids: string[]): Promise<unknown> => ownerRows(ids));
const names = () => [...document.querySelectorAll<HTMLElement>('[role=tab][data-tab-id]')].map((el) => el.dataset.tabId);
const tab = (row: typeof first) => document.querySelector<HTMLElement>('[data-tab-id="' + row.id + '"]')!;
const composer = () => document.querySelector<HTMLTextAreaElement>('.composer-input')!;
const dialog = () => document.querySelector<HTMLElement>('.tab-snooze-dialog');
const saved = () => loadPreferences().snoozedTabs;
const byText = (label: string) => Array.from(document.querySelectorAll('button'))
  .find((button) => button.textContent?.trim() === label)!;
const click = (element: HTMLElement) => act(async () => element.click());
const key = (target: EventTarget, key: string, options?: KeyboardEventInit) => act(async () => {
  target.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key, ...options }));
});
const switchCalls = () => invoke.mock.calls.filter(([name]) =>
  ['load_session', 'open_session_anywhere', 'new_session'].includes(name));

let root: Root;
let host: HTMLDivElement;
let focused: boolean;
let settle: () => Promise<void>;
let running: string[];
const worker = session({ id: '44444444-1111-4111-8111-111111111111', parent_id: second.sessionId });

beforeEach(() => {
  running = [];
  listeners.clear();
  localStorage.clear();
  vi.useFakeTimers({ toFake: ['Date', 'setTimeout', 'clearTimeout'] });
  vi.setSystemTime(NOW);
  focused = true;
  vi.spyOn(document, 'hasFocus').mockImplementation(() => focused);
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  const digests = vi.spyOn(crypto.subtle, 'digest');
  let observed = 0;
  settle = async () => {
    while (observed < digests.mock.results.length) {
      const pending = digests.mock.results.slice(observed);
      observed += pending.length;
      await act(async () => { await Promise.all(pending.map((result) => result.value)); });
    }
  };
  lookup.mockReset().mockImplementation(async (ids) => ownerRows(ids));
  invoke.mockReset().mockImplementation(async (name: string, args?: { sessionId?: string; sessionIds: string[] }) => {
    switch (name) {
      case 'bootstrap':
      case 'load_session': {
        const current = sessions.find((row) => row.id === args?.sessionId) ?? sessions[0]!;
        return snapshot({ workspace_path: workspace, session: current, sessions: running.length ? [...sessions, worker] : sessions,
          busy: running.includes(current.id), running_session_ids: running, running_session_id: running[0] ?? null,
          messages: [userMessage(MESSAGE_ID, 'Private message', NOW, current.id)] });
      }
      case 'closed_chat_owners': return lookup(args!.sessionIds);
      case 'get_home_overview': return { workspace_path: workspace, projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_projects': case 'list_empty_sessions':
      case 'pending_questions': case 'pending_secret_requests': return [];
      case 'get_session_archives': return {};
      default: throw new Error('Unexpected command ' + name);
    }
  });
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => { hideContextMenu(); root.unmount(); });
  host.remove();
  localStorage.clear();
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  expect(invoke.mock.calls.filter(([name]) => [
    'send_prompt', 'cancel_turn', 'stop_session_turn', 'delete_session', 'open_session_anywhere',
    'answer_secret_request', 'answer_question', 'reply_permission',
  ].includes(name))).toEqual([]);
});

async function mount(openTabs = tabs, top = false, optIn = true) {
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
    openTabs, activeTabId: first.id, interfaceLayout: top ? 'top' : 'side', snoozeTabs: optIn,
  }));
  await act(async () => root.render(createElement(App)));
  await settle();
}

async function restart() {
  await act(async () => root.unmount());
  root = createRoot(host);
  await act(async () => root.render(createElement(App)));
  await settle();
}

async function choose(target = second) {
  await key(tab(target), 'F10', { shiftKey: true });
  await click(document.querySelector<HTMLElement>('[data-menu-item="snooze-tab"]')!);
  expect(dialog()?.textContent).toContain('Tomorrow at 9 AM');
  expect(document.activeElement).toBe(byText('Cancel'));
}

async function snooze(target = second) {
  await choose(target);
  await click(byText('30 minutes'));
  await settle();
}

async function advance(ms: number) {
  await act(async () => { await vi.advanceTimersByTimeAsync(ms); });
  await settle();
}

async function focus(value: boolean) {
  focused = value;
  await act(async () => { window.dispatchEvent(new Event(value ? 'focus' : 'blur')); });
  await settle();
}

async function writeDraft() {
  const field = composer();
  await act(async () => {
    field.focus();
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(field, 'Keep my draft');
    field.dispatchEvent(new Event('input', { bubbles: true }));
  });
}

describe('Middle click in the sidebar', () => {
  const row = (target: typeof first) =>
    document.querySelector<HTMLElement>('.session-row[data-session-id="' + target.sessionId + '"]');
  const middle = async (node: HTMLElement) => {
    for (const type of ['mousedown', 'auxclick']) {
      const event = new MouseEvent(type, { bubbles: true, cancelable: true, button: 1, detail: 1 });
      await act(async () => { node.dispatchEvent(event); });
      expect(event.defaultPrevented).toBe(true);
    }
    await settle();
  };
  const hidden = () => JSON.parse(localStorage.getItem(SESSION_STATE_STORAGE_KEY) ?? '{}').hidden ?? [];

  it('closes the open view first without losing draft text, hiding the row or switching sessions', async () => {
    await mount([first, second]);
    await writeDraft();
    await middle(row(second)!);
    expect(names()).toEqual([first.id]);
    expect(row(second)).not.toBeNull();
    expect(hidden()).toEqual([]);
    expect(composer().value).toBe('Keep my draft');
    expect(switchCalls()).toEqual([]);
    expect(invoke.mock.calls.some(([name]) => name === 'set_session_archived')).toBe(false);
  });

  it('honors the active tab editor guard, then selects the same neighbor as the close button', async () => {
    await mount([first, second]);
    const editor = document.createElement('textarea');
    editor.setAttribute('data-source-editor', '');
    host.append(editor);
    await middle(row(first)!);
    expect(names()).toEqual([first.id, second.id]);
    expect(host.textContent).toContain('Save or cancel the comment first');
    expect(switchCalls()).toEqual([]);
    editor.remove();
    await middle(row(first)!);
    expect(names()).toEqual([second.id]);
    expect(switchCalls()).toEqual([['load_session', { sessionId: second.sessionId, target: { workspace, created_at: sessions[1]!.created_at, parent_id: null } }]]);
    expect(hidden()).toEqual([]);
  });

  it('does not hide a running worker family when it has no open tab', async () => {
    const previous = invoke.getMockImplementation()!;
    const child = { ...sessions[2]!, parent_id: second.sessionId };
    invoke.mockImplementation((name, args) => name === 'bootstrap'
      ? Promise.resolve(snapshot({ workspace_path: workspace, sessions: [sessions[0]!, sessions[1]!, child],
          session: sessions[0]!, running_session_ids: [child.id], running_session_id: child.id,
          busy: true, messages: [userMessage(MESSAGE_ID, 'Draft', NOW, first.sessionId)] }))
      : previous(name, args));
    await mount([first]);
    await middle(row(second)!);
    expect(row(second)).not.toBeNull();
    expect(hidden()).toEqual([]);
    expect(switchCalls()).toEqual([]);
  });

  it('refuses an ambiguous background duplicate and a failed persistence write without changing the view', async () => {
    await mount([first, second, duplicate]);
    await middle(row(second)!);
    expect(names()).toEqual([first.id, second.id, duplicate.id]);
    const write = Storage.prototype.setItem;
    vi.spyOn(Storage.prototype, 'setItem').mockImplementation(function (this: Storage, name, value) {
      if (name === SESSION_STATE_STORAGE_KEY) throw new Error('Full disk');
      write.call(this, name, value);
    });
    await middle(row(tabs[2]!)!);
    expect(row(tabs[2]!)).not.toBeNull();
    expect(host.textContent).toContain('Could not update hidden sessions.');
    expect(hidden()).toEqual([]);
    expect(switchCalls()).toEqual([]);
  });

  it('hides a closed session locally, provides Undo, and leaves newer storage untouched', async () => {
    await mount([first]);
    await middle(row(second)!);
    expect(row(second)).toBeNull();
    expect(hidden()).toEqual([second.sessionId]);
    const undo = host.querySelector<HTMLButtonElement>('[aria-label="Undo hiding session"]')!;
    expect(undo.parentElement!.textContent).toContain('Show hidden');
    await click(undo);
    expect(row(second)).not.toBeNull();
    expect(hidden()).toEqual([]);
    localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ hidden: [tabs[2]!.sessionId] }));
    await middle(row(second)!);
    expect(row(second)).not.toBeNull();
    expect(hidden()).toEqual([tabs[2]!.sessionId]);
    expect(switchCalls()).toEqual([]);
    expect(invoke.mock.calls.some(([name]) => name === 'set_session_archived')).toBe(false);
  });

  it('parks the displayed draft on Home and restores the same unsent text without creating a session', async () => {
    const previous = invoke.getMockImplementation()!;
    invoke.mockImplementation((name, args) => name === 'bootstrap'
      ? Promise.resolve(snapshot({ workspace_path: workspace, sessions, session: null, messages: [] }))
      : previous(name, args));
    await mount([]);
    await writeDraft();
    const draft = () => host.querySelector<HTMLButtonElement>('[data-testid=sidebar-new-thread-draft-row]')!;
    expect(draft().getAttribute('aria-current')).toBe('true');
    await middle(draft());
    expect(draft().hasAttribute('aria-current')).toBe(false);
    await click(draft());
    expect(draft().getAttribute('aria-current')).toBe('true');
    expect(composer().value).toBe('Keep my draft');
    expect(switchCalls()).toEqual([]);
    expect(hidden()).toEqual([]);
  });
});

function deferredReply() {
  let resolve!: (rows: unknown) => void;
  const promise = new Promise<unknown>((done) => { resolve = done; });
  return { promise, resolve };
}

const delay = 30 * 60_000;

describe('snooze until this reply', () => {
  const option = () => dialog()?.querySelector<HTMLButtonElement>('.snooze-reply');
  async function arm(target = second) {
    await choose(target);
    expect(option()?.textContent).toContain('1 hour');
    await click(option()!);
    await settle();
    expect(tab(target)).toBeNull();
    expect(saved()).toContainEqual(expect.objectContaining({ id: target.id, wakeAt: NOW + 2 * delay }));
  }
  const emit = (payload: unknown, channel = 'agent-event') =>
    act(async () => listeners.get(channel)!({ payload }));
  const finish = async (session_id = second.sessionId, reason = 'completed') => {
    running = running.filter(id => id !== session_id);
    await emit({ type: 'turn_finished', session_id, steps: 1, reason });
    await settle();
  };

  it('never offers it for idle sessions or inferred worker activity', async () => {
    running = [worker.id];
    await mount();
    await choose();
    expect(option()).toBeNull();
    await click(byText('30 minutes'));
    await settle();
    await finish(worker.id);
    expect(tab(second)).toBeNull();
    expect(saved()).toMatchObject([{ id: second.id, wakeAt: NOW + delay }]);
  });

  it.each([false, true])('returns only the matching view, preserving focus and drafts (top=%s)', async top => {
    running = [second.sessionId, tabs[2].sessionId];
    await mount([...tabs, duplicate], top);
    await arm(duplicate);
    await snooze(second);
    await writeDraft();
    composer().setSelectionRange(2, 7);
    await finish(tabs[2].sessionId);
    await finish(worker.id);
    expect(names()).toEqual([first.id, tabs[2].id]);
    await finish(second.sessionId, 'cancelled');
    expect(names()).toEqual([first.id, tabs[2].id, duplicate.id]);
    expect(saved().map(row => row.id)).toEqual([second.id]);
    expect(document.activeElement).toBe(composer());
    expect(composer().value).toBe('Keep my draft');
    expect([composer().selectionStart, composer().selectionEnd]).toEqual([2, 7]);
    expect(switchCalls()).toEqual([]);
    await finish();
    expect(names()).toEqual([first.id, tabs[2].id, duplicate.id]);
  });

  it('checks the active transition and never switches back on a return', async () => {
    running = [first.sessionId];
    await mount();
    await arm(first);
    expect(tab(second).getAttribute('aria-selected')).toBe('true');
    await finish(first.sessionId);
    expect(tab(first)).toBeTruthy();
    expect(tab(second).getAttribute('aria-selected')).toBe('true');
    expect(switchCalls()).toEqual([['load_session', { sessionId: second.sessionId, target: { workspace, created_at: sessions[1]!.created_at, parent_id: null } }]]);
  });

  it.each(['approval', 'question', 'secret'])('brings back a chat needing %s without answering or stealing focus', async kind => {
    running = [second.sessionId];
    await mount();
    await arm();
    const reply = deferredReply();
    lookup.mockImplementationOnce(() => reply.promise);
    const request = { session_id: worker.id, id: 'owner', call_id: 'private', created_at: NOW };
    if (kind === 'approval') {
      await emit({ type: 'permission_requested', request: { ...request, action: 'edit', target: 'private.txt' } });
    } else if (kind === 'question') {
      await emit({ ...request, questions: [{ question: 'private', options: [{ label: 'private' }] }] }, 'question-asked');
    } else {
      await emit({ ...request, name: 'PRIVATE_KEY', reason: 'private reason', scope: 'project' }, 'secret-requested');
    }
    const before = document.activeElement;
    expect(tab(second)).toBeNull();
    await act(async () => reply.resolve(ownerRows([second.sessionId])));
    await settle();
    expect(tab(second)?.getAttribute('aria-label')).toBe('Local changes · Needs ' + (kind === 'approval' ? 'approval' : 'input'));
    expect(tab(first).getAttribute('aria-selected')).toBe('true');
    expect(document.activeElement).toBe(before);
    expect(saved()).toEqual([]);
    expect(switchCalls()).toEqual([]);
    expect(localStorage.getItem(PREFS_STORAGE_KEY)).not.toMatch(/private|needs|replySnoozes/i);
  });

  it('waits for foreground while retaining the original time if the window restarts', async () => {
    running = [second.sessionId, tabs[2].sessionId];
    await mount();
    await arm();
    await arm(tabs[2]);
    const record = localStorage.getItem(PREFS_STORAGE_KEY)!;
    expect(record).not.toMatch(/replySnoozes|private|running|reply|Local changes/);
    await focus(false);
    await finish();
    expect(tab(second)).toBeNull();
    await focus(true);
    expect(tab(second)).toBeTruthy();
    await restart();
    await finish(tabs[2].sessionId);
    expect(tab(tabs[2])).toBeNull();
    await advance(2 * delay);
    expect(tab(tabs[2])).toBeTruthy();
    expect(switchCalls()).toEqual([]);
  });

  it('invalidates the pending choice on completion before native ownership arrives', async () => {
    running = [second.sessionId];
    await mount();
    await choose();
    const reply = deferredReply();
    lookup.mockImplementationOnce(() => reply.promise);
    await click(option()!);
    await finish();
    await act(async () => reply.resolve(ownerRows([second.sessionId])));
    await settle();
    expect(tab(second)).toBeTruthy();
    expect(saved()).toEqual([]);
    expect(dialog()).toBeNull();
  });

  it('honors a hide from another window before the reply lookup resolves', async () => {
    running = [second.sessionId];
    await mount();
    await arm();
    const reply = deferredReply();
    lookup.mockImplementationOnce(() => reply.promise);
    await emit({ type: 'permission_requested', request: {
      session_id: worker.id, id: 'pending', action: 'edit', target: 'private.txt',
    } });
    expect(lookup).toHaveBeenCalledTimes(2);
    localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ hidden: [second.sessionId] }));
    await act(async () => reply.resolve(ownerRows([second.sessionId])));
    await settle();
    expect(tab(second)).toBeNull();
    expect(saved()).toEqual([]);
    expect(switchCalls()).toEqual([]);
  });

  it('respects undo and a later explicit close or replacement of the owner', async () => {
    running = [second.sessionId, tabs[2].sessionId];
    await mount();
    await arm();
    await click(byText('Undo snooze'));
    await settle();
    expect(tab(second)).toBeTruthy();
    await act(async () => { tab(second).dispatchEvent(new MouseEvent('auxclick', { bubbles: true, button: 1 })); });
    await finish();
    expect(tab(second)).toBeNull();
    await arm(tabs[2]);
    lookup.mockImplementation(async ids => ownerRows(ids).map(row => ({ ...row, created_at: row.created_at + 1 })));
    await finish(tabs[2].sessionId);
    expect(tab(tabs[2])).toBeNull();
    expect(saved()).toEqual([]);
  });
});

describe('tab snoozes in the workbench', () => {
  it('leaves opted-out users without actions, storage work or timers', async () => {
    await mount(tabs, false, false);
    await key(tab(second), 'ContextMenu');
    expect(document.querySelector('[data-menu-item="snooze-tab"]')).toBeNull();
    await advance(delay);
    expect(lookup).not.toHaveBeenCalled();
    expect(saved()).toEqual([]);
  });

  it.each([false, true])('returns the exact duplicate in the foreground without navigation (top=%s)', async (top) => {
    await mount([...tabs, duplicate], top);
    await writeDraft();
    await snooze(duplicate);
    expect(names()).toEqual(tabs.map((row) => row.id));
    expect(lookup).toHaveBeenCalledWith([second.sessionId]);
    expect(localStorage.getItem(CLOSED_TABS_KEY)).toBeNull();
    expect(saved()).toMatchObject([{ id: duplicate.id, wakeAt: NOW + delay }]);
    const raw = localStorage.getItem(PREFS_STORAGE_KEY)!;
    expect(raw).not.toMatch(/private|Local changes|Keep my draft|Original title/i);
    await act(async () => { composer().focus(); composer().setSelectionRange(2, 6); });
    await advance(delay - 1);
    expect(tab(duplicate)).toBeNull();
    await advance(1);
    expect(tab(duplicate)).toBeTruthy();
    expect(lookup).toHaveBeenCalledTimes(2);
    expect(saved()).toEqual([]);
    expect(tab(first).getAttribute('aria-selected')).toBe('true');
    expect(document.activeElement).toBe(composer());
    expect(composer().value).toBe('Keep my draft');
    expect([composer().selectionStart, composer().selectionEnd]).toEqual([2, 6]);
    expect(switchCalls()).toEqual([]);
  });

  it('defers on blur, then checks native ownership on focus and again on a later launch', async () => {
    await mount();
    await snooze();
    await focus(false);
    await advance(delay);
    expect(tab(second)).toBeNull();
    expect(lookup).toHaveBeenCalledTimes(1);
    await focus(true);
    expect(tab(second)).toBeTruthy();
    await snooze();
    await act(async () => root.render(null));
    await advance(delay);
    await restart();
    expect(tab(second)).toBeTruthy();
    expect(saved()).toEqual([]);
    expect(switchCalls()).toEqual([]);
  });

  it('offers Undo, an ordered list and a cancel-return action without adding history', async () => {
    await mount();
    await snooze();
    await click(byText('Undo snooze'));
    await settle();
    expect(names()).toEqual(tabs.map((row) => row.id));
    await choose();
    await click(byText('3 hours'));
    await settle();
    await snooze(tabs[2]);
    await click(document.querySelector<HTMLElement>('[aria-label="Tab actions"]')!);
    await click(byText('Snoozed tabs…'));
    const rows = [...dialog()!.querySelectorAll('li')];
    expect(rows[0]?.textContent).toContain('A third chat');
    expect(rows[1]?.textContent).toContain('Local changes');
    await click(rows[0]!.querySelectorAll('button')[1]!);
    expect(saved().map((tab) => tab.id)).toEqual([second.id]);
    await advance(3 * 3_600_000);
    expect(tab(second)).toBeTruthy();
    expect(tab(tabs[2]!)).toBeNull();
    expect(localStorage.getItem(CLOSED_TABS_KEY)).toBeNull();
    expect(switchCalls()).toEqual([]);
  });

  it('closes the active view explicitly, retains its draft, and never switches on Undo', async () => {
    await mount();
    await writeDraft();
    await snooze(first);
    expect(tab(first)).toBeNull();
    expect(tab(second).getAttribute('aria-selected')).toBe('true');
    expect(switchCalls()).toEqual([['load_session', { sessionId: second.sessionId, target: { workspace, created_at: sessions[1]!.created_at, parent_id: null } }]]);
    await click(byText('Undo snooze'));
    await settle();
    expect(tab(first)).toBeTruthy();
    expect(tab(second).getAttribute('aria-selected')).toBe('true');
    expect(switchCalls()).toHaveLength(1);
    await click(tab(first));
    expect(composer().value).toBe('Keep my draft');
  });

  it('keeps the last tab loaded on Home and leaves Home displayed on a timed return', async () => {
    await mount([first], true);
    await snooze(first);
    expect(tab(first)).toBeNull();
    expect(document.querySelector('[aria-label=Home][aria-current=page]')).toBeTruthy();
    await advance(delay);
    expect(tab(first)).toBeTruthy();
    expect(document.querySelector('[aria-label=Home][aria-current=page]')).toBeTruthy();
    expect(switchCalls()).toEqual([]);
  });

  it('honors an explicit manual reopen followed by a close, even past the original deadline', async () => {
    await mount();
    await snooze();
    await click(document.querySelector<HTMLElement>('.session-row[data-session-id="' + second.sessionId + '"]')!);
    expect(saved()).toEqual([]);
    expect(tab(second).getAttribute('aria-selected')).toBe('true');
    await click(tab(first));
    await act(async () => { tab(second).dispatchEvent(new MouseEvent('auxclick', { bubbles: true, button: 1 })); });
    await advance(delay);
    expect(tab(second)).toBeNull();
    expect(saved()).toEqual([]);
    expect(lookup).toHaveBeenCalledTimes(1);
  });

  it('admits two overdue tabs in order as space becomes available without LRU eviction', async () => {
    await mount();
    await snooze(second);
    await snooze(tabs[2]);
    await act(async () => root.render(null));
    const openTabs = [first, ...Array.from({ length: HARD_MAX_OPEN_TABS - 2 }, (_, index) =>
      ({ ...first, id: first.id + '~' + (index + 2) }))];
    localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ ...loadPreferences(), openTabs }));
    await advance(delay);
    await restart();
    expect(names()).toEqual([...openTabs.map((row) => row.id), second.id]);
    expect(saved().map((row) => row.id)).toEqual([tabs[2]!.id]);
    await click(document.querySelector<HTMLElement>('[aria-label="Tab actions"]')!);
    await click(byText('Snoozed tabs…'));
    expect(dialog()?.textContent).toContain('Waiting for space');
    expect(byText('Return now').disabled).toBe(true);
    await click(byText('Done'));
    await act(async () => {
      tab(openTabs[1]!).dispatchEvent(new MouseEvent('auxclick', { bubbles: true, button: 1 }));
    });
    await settle();
    expect(saved()).toEqual([]);
    expect(names()).toEqual([
      first.id, ...openTabs.slice(2).map((row) => row.id), second.id, tabs[2]!.id,
    ]);
    expect(switchCalls()).toEqual([]);
  });

  it('allows Escape during verification and keeps the tab open on failed persistence', async () => {
    await mount();
    const result = deferredReply();
    lookup.mockImplementationOnce(() => result.promise);
    await choose();
    await click(byText('30 minutes'));
    await key(window, 'Escape');
    await act(async () => result.resolve(ownerRows([second.sessionId])));
    await settle();
    expect(tab(second)).toBeTruthy();
    const writer = vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => { throw new Error('Quota'); });
    try { await snooze(); } finally { writer.mockRestore(); }
    expect(tab(second)).toBeTruthy();
    expect(saved()).toEqual([]);
    expect(document.body.textContent).toContain('The tab stayed open');
  });

  it('drops moved and hidden chats and never restores a return consumed in another window', async () => {
    await mount();
    await snooze();
    lookup.mockResolvedValueOnce([{ ...ownerRows([second.sessionId])[0]!, workspace_path: '/other' }]);
    await advance(delay);
    expect(tab(second)).toBeNull();
    expect(saved()).toEqual([]);
    await snooze(tabs[2]);
    localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ hidden: [tabs[2]!.sessionId] }));
    await restart();
    expect(saved()).toEqual([]);
    expect(tab(tabs[2]!)).toBeNull();
    await snooze(first);
    const result = deferredReply();
    lookup.mockImplementationOnce(() => result.promise);
    await advance(delay);
    const prefs = loadPreferences();
    localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ ...prefs, snoozedTabs: [] }));
    await act(async () => { result.resolve(ownerRows([first.sessionId])); });
    await settle();
    expect(tab(first)).toBeNull();
    expect(saved()).toEqual([]);
  });
});
