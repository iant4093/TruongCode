// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent, PendingQuestion } from '../contract';
import { setFieldValue } from '../lib/fieldEdit';
import { currentPreferences, defaultPreferences, savePreferences } from '../lib/preferences';
import { emptySessionUiState, saveSessionState } from '../lib/sessionState';
import { MESSAGE_ID, MESSAGE_ID_2, NOW, SESSION_ID, SESSION_ID_2, session, snapshot, userMessage } from './fixtures';

const host = vi.hoisted(() => ({
  invoke: vi.fn(), restore: vi.fn(), notify: vi.fn(), onAction: vi.fn(), unregister: vi.fn(),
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
vi.mock('@tauri-apps/plugin-notification', () => ({
  isPermissionGranted: async () => true, sendNotification: host.notify, onAction: host.onAction,
}));

const scroll = Element.prototype.scrollIntoView;
const rows = [session(), session({ id: SESSION_ID_2, title: 'Second chat' })];
const field = () => document.querySelector<HTMLTextAreaElement>('.composer-input');
const call = (name: string) => host.invoke.mock.calls.filter(([command]) => command === name);
const emit = (payload: AgentEvent) => host.listeners.get('agent-event')!({ payload });
let running = true;
const finish = () => {
  running = false;
  emit({ type: 'turn_finished', session_id: SESSION_ID, reason: 'completed', steps: 1 });
};
const approval = (id: string, session_id = SESSION_ID) =>
  emit({ type: 'permission_requested', request: { id, session_id, action: 'read', target: 'private-file' } });
const tap = async (index = 0) => act(async () => {
  host.onAction.mock.calls[0][0]({ actionId: 'tap', notification: host.notify.mock.calls[index][0] });
});
const question = (id: string) => {
  const payload: PendingQuestion = { id, session_id: SESSION_ID, call_id: 'ask', created_at: NOW, questions: [
    { question: 'Private choice?', options: [{ label: 'One' }, { label: 'Two' }], custom: true, multiple: false },
  ] };
  host.listeners.get('question-asked')!({ payload });
};
let root: Root;
let container: HTMLElement;

beforeEach(async () => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'requestAnimationFrame', 'cancelAnimationFrame'] });
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('Notification', class {});
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  vi.spyOn(navigator, 'platform', 'get').mockReturnValue('Win32');
  vi.spyOn(document, 'hidden', 'get').mockReturnValue(true);
  Element.prototype.scrollIntoView = vi.fn();
  localStorage.clear();
  running = true;
  savePreferences({ ...defaultPreferences(), interfaceLayout: 'side', notifyErrors: true });
  host.notify.mockReset();
  host.restore.mockReset();
  host.onAction.mockReset().mockResolvedValue({ unregister: host.unregister.mockReset().mockResolvedValue(undefined) });
  host.invoke.mockReset().mockImplementation(async (name, args) => {
    switch (name) {
      case 'bootstrap':
      case 'load_session': {
        const current = rows.find((row) => row.id === args?.sessionId) ?? rows[0];
        const busy = running && name === 'bootstrap';
        return snapshot({ session: current, sessions: rows, busy,
          running_session_id: busy ? current.id : null,
          running_session_ids: busy ? [SESSION_ID, SESSION_ID_2] : [],
          messages: [userMessage(MESSAGE_ID, 'Private message', NOW, current.id)] });
      }
      case 'get_home_overview': return { workspace_path: '/work/demo', projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'pending_questions': case 'pending_secret_requests': case 'list_projects':
      case 'prune_empty_sessions': case 'list_empty_sessions': return [];
      case 'reveal_notified_workbench': return host.restore();
      default: throw new Error('Unexpected request ' + name);
    }
  });
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
  await act(async () => root.render(createElement(App)));
  await act(async () => { await vi.advanceTimersByTimeAsync(100); });
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.restoreAllMocks();
  vi.useRealTimers();
  Element.prototype.scrollIntoView = scroll;
  localStorage.clear();
  vi.unstubAllGlobals();
  expect(host.invoke.mock.calls.filter(([name]) => [
    'open_session_anywhere', 'send_prompt', 'send_prompt_to_session', 'reply_permission', 'answer_question',
    'skip_question', 'cancel_turn', 'new_session',
  ].includes(name))).toEqual([]);
});

it('restores the current workbench once without replacing the editor or copying private data', async () => {
  const editor = field()!;
  await act(async () => setFieldValue(editor, 'My unsent draft', 15));
  editor.setSelectionRange(3, 9);
  await act(async () => finish());
  expect(host.notify).toHaveBeenCalledOnce();
  expect(host.notify.mock.calls[0][0]).toEqual({
    title: 'TruongCode', body: 'Turn complete — Fix the failing test',
    id: expect.any(Number), extra: { truongcodeTap: expect.any(String) },
  });
  await tap();
  await tap();
  expect(call('reveal_notified_workbench')).toEqual([['reveal_notified_workbench']]);
  expect(call('load_session')).toEqual([]);
  expect(field()).toBe(editor);
  expect([editor.value, editor.selectionStart, editor.selectionEnd]).toEqual(['My unsent draft', 3, 9]);
});

it('returns from Home only to the existing chat, without a session read', async () => {
  await act(async () => document.querySelector<HTMLButtonElement>('button[title$="— Home"]')!.click());
  expect(document.querySelector('.home-columns')).toBeTruthy();
  await act(async () => finish());
  await tap();
  expect(host.restore).toHaveBeenCalledOnce();
  expect(field()).toBeTruthy();
  expect(call('load_session')).toEqual([]);
});

it('preserves a Home search typed while restoration was pending', async () => {
  await act(async () => document.querySelector<HTMLButtonElement>('button[title$="— Home"]')!.click());
  await act(async () => finish());
  let release!: () => void;
  host.restore.mockImplementationOnce(() => new Promise<void>((resolve) => { release = resolve; }));
  await tap();
  const search = document.querySelector<HTMLInputElement>('.home-search-input')!;
  await act(async () => setFieldValue(search, 'Retain', 6));
  await act(async () => release());
  expect(document.querySelector('.home-search-input')).toBe(search);
  expect(search.value).toBe('Retain');
  expect(call('load_session')).toEqual([]);
});

it('ignores a completion whose listener was still starting when the chat changed', async () => {
  let release!: () => void;
  host.onAction.mockImplementationOnce(() => new Promise((resolve) => {
    release = () => resolve({ unregister: host.unregister });
  }));
  await act(async () => finish());
  expect(host.notify).not.toHaveBeenCalled();
  await act(async () => document.querySelector<HTMLElement>('.session-row[data-session-id="' + SESSION_ID_2 + '"]')!.click());
  await act(async () => release());
  expect(call('load_session')).toEqual([['load_session', { sessionId: SESSION_ID_2 }]]);
  expect(host.notify).not.toHaveBeenCalled();
  expect(host.restore).not.toHaveBeenCalled();
});

it.each(['hidden', 'archived', 'muted', 'preference', 'switch', 'prompt'] as const)(
  'ignores a once-valid notification after a %s change', async (cause) => {
    await act(async () => finish());
    if (cause === 'preference') savePreferences({ ...currentPreferences()!, notifyAgent: false });
    else if (cause === 'switch') {
      await act(async () => document.querySelector<HTMLElement>('.session-row[data-session-id="' + SESSION_ID_2 + '"]')!.click());
      expect(call('load_session')).toEqual([['load_session', { sessionId: SESSION_ID_2 }]]);
    } else if (cause === 'prompt') await act(async () => approval(MESSAGE_ID));
    else saveSessionState({ ...emptySessionUiState(), [cause]: [SESSION_ID] });
    await tap();
    expect(host.restore).not.toHaveBeenCalled();
  },
);

it('refuses a second queued request and a resolved request, restores only the current approval', async () => {
  await act(async () => {
    approval(MESSAGE_ID);
    approval(MESSAGE_ID_2);
  });
  expect(host.notify).toHaveBeenCalledTimes(2);
  expect(JSON.stringify(host.notify.mock.calls)).not.toContain('private-file');
  await tap(1);
  expect(host.restore).not.toHaveBeenCalled();
  await tap(0);
  expect(host.restore).toHaveBeenCalledOnce();
  expect(document.querySelector('[role=alertdialog] .permission-target')?.textContent).toBe('private-file');
  await act(async () => emit({ type: 'permission_resolved', request_id: MESSAGE_ID, decision: 'deny' }));
  await tap(1);
  expect(host.restore).toHaveBeenCalledOnce();
});

it('keeps generic alerts for another running session without issuing a navigation receipt', async () => {
  await act(async () => approval(MESSAGE_ID, SESSION_ID_2));
  expect(host.notify).toHaveBeenCalledOnce();
  expect(host.notify.mock.calls[0][0]).not.toHaveProperty('extra');
  expect(host.onAction).not.toHaveBeenCalled();
});

it('a resolved approval cannot restore the new queue head', async () => {
  await act(async () => approval(MESSAGE_ID));
  await act(async () => emit({ type: 'permission_resolved', request_id: MESSAGE_ID, decision: 'deny' }));
  await act(async () => approval(MESSAGE_ID_2));
  await tap(0);
  expect(host.restore).not.toHaveBeenCalled();
  await tap(1);
  expect(host.restore).toHaveBeenCalledOnce();
});

it('keeps the exact displayed question and never selects an answer', async () => {
  await act(async () => question(MESSAGE_ID));
  expect(JSON.stringify(host.notify.mock.calls)).not.toContain('Private choice');
  await tap();
  expect(host.restore).toHaveBeenCalledOnce();
  await act(async () => host.listeners.get('question-resolved')!({ payload: { id: MESSAGE_ID, status: 'skipped' } }));
  await act(async () => question(MESSAGE_ID_2));
  await act(async () => host.listeners.get('question-resolved')!({ payload: { id: MESSAGE_ID_2, status: 'cancelled' } }));
  await tap(1);
  expect(host.restore).toHaveBeenCalledOnce();
});
