// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from '../App';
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
      case 'load_session':
      case 'bootstrap': {
        if (name === 'load_session') displayed = sessions.find((s) => s.id === args!.sessionId)!;
        return snapshot({ session: displayed, sessions, running_session_ids: running, running_session_id: running[0] ?? null,
          busy: running.includes(displayed.id), messages: [userMessage(MESSAGE_ID, 'Request', NOW, displayed.id)] });
      }
      case 'get_home_overview': return { workspace_path: '/work/demo', sessions: [], projects: [] };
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
