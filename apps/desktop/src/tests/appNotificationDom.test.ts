// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent, PendingQuestion } from '../contract';
import { setFieldValue } from '../lib/fieldEdit';
import { currentPreferences, defaultPreferences, savePreferences } from '../lib/preferences';
import { emptySessionUiState, readSessionState, saveSessionState } from '../lib/sessionState';
import { MESSAGE_ID, MESSAGE_ID_2, NOW, SESSION_ID, SESSION_ID_2, session, snapshot, userMessage } from './fixtures';

const host = vi.hoisted(() => ({
  invoke: vi.fn(), restore: vi.fn(), notify: vi.fn(), onAction: vi.fn(), unregister: vi.fn(),
  permission: vi.fn(), sound: vi.fn(),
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
  isPermissionGranted: host.permission, sendNotification: host.notify, onAction: host.onAction,
}));
vi.mock('../lib/sounds', async original => ({
  ...await original<typeof import('../lib/sounds')>(), playSoundForPreferences: host.sound,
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
const question = (id: string, session_id = SESSION_ID) => {
  const payload: PendingQuestion = { id, session_id, call_id: 'ask', created_at: NOW, questions: [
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
  host.permission.mockReset().mockResolvedValue(true);
  host.sound.mockReset().mockReturnValue(true);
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

async function reopen(sessions: typeof rows, archived: string[] = []) {
  act(() => root.unmount());
  root = createRoot(container);
  const invoke = host.invoke.getMockImplementation()!;
  host.invoke.mockImplementation(async (name, args) => {
    if (name === 'get_session_archives') return Object.fromEntries(archived.map(id => [id, true]));
    const reply = await invoke(name, args);
    if (name !== 'bootstrap') return reply;
    return { ...reply, sessions, session: sessions[0] };
  });
  await act(async () => root.render(createElement(App)));
  await act(async () => { await vi.advanceTimersByTimeAsync(100); });
}
const quiet = () => {
  expect(host.sound).not.toHaveBeenCalled();
  expect(host.notify).not.toHaveBeenCalled();
  expect(host.onAction).not.toHaveBeenCalled();
  expect(call('set_taskbar_attention').filter(([, args]) => args.count > 0)).toEqual([]);
  expect(readSessionState()?.unread).toEqual([]);
};

it.each(['local', 'stored', 'fatal', 'failure', 'fallback'])(
  'suppresses an archived primary before alerts and unread state (%s)', async kind => {
    if (kind === 'local') {
      await reopen(rows, [SESSION_ID]);
      expect(readSessionState()?.archived).toEqual([SESSION_ID]);
      saveSessionState(emptySessionUiState());
    } else saveSessionState({ ...emptySessionUiState(), archived: [SESSION_ID] });
    if (kind === 'fallback') vi.spyOn(navigator, 'platform', 'get').mockReturnValue('Linux');
    if (kind === 'fatal') {
      await act(async () => emit({ type: 'error', fatal: true, message: 'Routine failure', session_id: SESSION_ID }));
    } else {
      running = false;
      await act(async () => emit({
        type: 'turn_finished', session_id: SESSION_ID, reason: kind === 'failure' ? 'error' : 'completed', steps: 1,
      }));
    }
    quiet();
  });

it.each(['archived', 'worker', 'worker failure'])('cleans up a background %s without revealing its title', async kind => {
  if (kind === 'archived') saveSessionState({ ...emptySessionUiState(), archived: [SESSION_ID_2] });
  else await reopen([rows[0], { ...rows[1], parent_id: SESSION_ID }]);
  const calls = call('bootstrap').length;
  running = false;
  await act(async () => emit({
    type: 'turn_finished', session_id: SESSION_ID_2, reason: kind === 'worker failure' ? 'error' : 'completed', steps: 1,
  }));
  expect(call('bootstrap')).toHaveLength(calls + 1);
  const notices = Array.from(container.querySelectorAll('[role=status],[role=alert]'), node => node.textContent);
  expect(notices.join(' ')).not.toContain('Second chat');
  quiet();
});

it.each(['visible', 'archived', 'parent', 'ancestor'])('honours the selected worker and its archive chain (%s)', async kind => {
  const worker = { ...rows[0], parent_id: SESSION_ID_2 };
  const parent = { ...rows[1], parent_id: MESSAGE_ID };
  const chain = [worker, parent, session({ id: MESSAGE_ID })];
  await reopen(chain);
  if (kind !== 'visible') saveSessionState({ ...emptySessionUiState(),
    archived: [kind === 'archived' ? SESSION_ID : kind === 'parent' ? SESSION_ID_2 : MESSAGE_ID] });
  await act(async () => finish());
  if (kind === 'visible') {
    expect(host.sound).toHaveBeenCalledExactlyOnceWith('agent', expect.anything());
    expect(host.notify).toHaveBeenCalledExactlyOnceWith({ title: 'TruongCode', body: 'Turn complete — Fix the failing test' });
    expect(host.onAction).not.toHaveBeenCalled();
  } else quiet();
});

it('does not reserve the error cooldown for an archived run after unarchive', async () => {
  saveSessionState({ ...emptySessionUiState(), archived: [SESSION_ID] });
  await act(async () => emit({ type: 'error', fatal: true, message: 'Private failure', session_id: SESSION_ID }));
  quiet();
  saveSessionState(emptySessionUiState());
  running = false;
  await act(async () => emit({ type: 'turn_finished', session_id: SESSION_ID, reason: 'error', steps: 1 }));
  expect(host.sound).toHaveBeenCalledExactlyOnceWith('errors', expect.anything());
  expect(host.notify).toHaveBeenCalledOnce();
  expect(readSessionState()?.unread).toEqual([SESSION_ID]);
});

it.each(['primary', 'fallback', 'worker'])('rechecks the archive when OS permission for a %s arrives late', async mode => {
  if (mode === 'worker') await reopen([{ ...rows[0], parent_id: SESSION_ID_2 }, rows[1]]);
  if (mode === 'fallback') vi.spyOn(navigator, 'platform', 'get').mockReturnValue('Linux');
  let allow!: () => void;
  host.permission.mockImplementationOnce(() => new Promise(resolve => { allow = () => resolve(true); }));
  await act(async () => finish());
  expect(host.notify).not.toHaveBeenCalled();
  saveSessionState({ ...emptySessionUiState(), archived: [mode === 'worker' ? SESSION_ID_2 : SESSION_ID] });
  await act(async () => allow());
  expect(host.notify).not.toHaveBeenCalled();
  expect(host.onAction).not.toHaveBeenCalled();
});

it('drops the generic notification if the workspace changed during the permission check', async () => {
  vi.spyOn(navigator, 'platform', 'get').mockReturnValue('Linux');
  let allow!: () => void;
  host.permission.mockImplementationOnce(() => new Promise(resolve => { allow = () => resolve(true); }));
  const invoke = host.invoke.getMockImplementation()!;
  const next = session({ title: 'Different project' });
  host.invoke.mockImplementation(async (name, args) => name === 'bootstrap' ?
    snapshot({ workspace_path: '/work/elsewhere', session: next, sessions: [next] }) : invoke(name, args));
  // No new unread stamp is needed for an already unread chat.
  saveSessionState({ ...emptySessionUiState(), unread: [SESSION_ID] });
  await act(async () => finish());
  expect(container.textContent).toContain('Different project');
  await act(async () => allow());
  expect(host.notify).not.toHaveBeenCalled();
  expect(host.onAction).not.toHaveBeenCalled();
});

it('keeps an unrelated primary completion visible when another chat is archived', async () => {
  saveSessionState({ ...emptySessionUiState(), archived: [SESSION_ID] });
  await act(async () => emit({ type: 'turn_finished', session_id: SESSION_ID_2, reason: 'completed', steps: 1 }));
  expect(container.textContent).toContain('Turn finished in “Second chat”.');
  expect(readSessionState()?.unread).toEqual([SESSION_ID_2]);
});

it.each(['permissions', 'questions'])('keeps %s available while suppressing an archived completion', async kind => {
  saveSessionState({ ...emptySessionUiState(), archived: [SESSION_ID] });
  await act(async () => kind === 'permissions' ? approval(MESSAGE_ID) : question(MESSAGE_ID));
  expect(host.sound).toHaveBeenCalledExactlyOnceWith(kind, expect.anything());
  expect(container.textContent).toContain(kind === 'permissions' ? 'private-file' : 'Private choice?');
  expect(host.notify).not.toHaveBeenCalled();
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
  expect(call('load_session')).toEqual([['load_session', { sessionId: SESSION_ID_2, target: { workspace: '/work/demo', created_at: rows[1].created_at, parent_id: null } }]]);
  expect(host.notify).not.toHaveBeenCalled();
  expect(host.restore).not.toHaveBeenCalled();
});

it.each(['hidden', 'archived', 'muted', 'preference', 'switch', 'prompt'] as const)(
  'ignores a once-valid notification after a %s change', async (cause) => {
    await act(async () => finish());
    if (cause === 'preference') savePreferences({ ...currentPreferences()!, notifyAgent: false });
    else if (cause === 'switch') {
      await act(async () => document.querySelector<HTMLElement>('.session-row[data-session-id="' + SESSION_ID_2 + '"]')!.click());
      expect(call('load_session')).toEqual([['load_session', { sessionId: SESSION_ID_2, target: { workspace: '/work/demo', created_at: rows[1].created_at, parent_id: null } }]]);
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

function holdAuthorization() {
  let release!: () => void;
  host.permission.mockImplementationOnce(() => new Promise(resolve => { release = () => resolve(true); }));
  return async () => {
    expect(host.notify).not.toHaveBeenCalled();
    await act(async () => release());
  };
}

it.each(['permission', 'question'])('only reports a still-pending background %s after authorization', async kind => {
  const release = holdAuthorization();
  await act(async () => (kind === 'permission' ? approval : question)(MESSAGE_ID, SESSION_ID_2));
  await release();
  expect(host.notify).toHaveBeenCalledExactlyOnceWith({
    title: 'TruongCode',
    body: kind === 'permission' ? 'Permission required — Read' : 'The agent has a question.',
  });
  expect(host.onAction).not.toHaveBeenCalled();
});

it.each(['permission', 'question', 'worker', 'fallback'])('drops a resolved generic %s before authorization', async kind => {
  if (kind === 'worker') await reopen([...rows, session({ id: MESSAGE_ID_2, parent_id: SESSION_ID_2 })]);
  if (kind === 'fallback') vi.spyOn(navigator, 'platform', 'get').mockReturnValue('Linux');
  const source = kind === 'worker' ? MESSAGE_ID_2 : kind === 'fallback' ? SESSION_ID : SESSION_ID_2;
  const release = holdAuthorization();
  await act(async () => (kind === 'question' ? question : approval)(MESSAGE_ID, source));
  expect(host.sound).toHaveBeenCalledOnce();
  await act(async () => {
    if (kind === 'question') {
      host.listeners.get('question-resolved')!({ payload: { id: MESSAGE_ID, status: 'cancelled' } });
    } else {
      emit({ type: 'permission_resolved', request_id: MESSAGE_ID, decision: 'deny' });
    }
  });
  await release();
  expect(host.notify).not.toHaveBeenCalled();
  expect(host.onAction).not.toHaveBeenCalled();
});

it.each(['refocus', 'muted', 'preference', 'unmount'])('checks the background request again after %s', async change => {
  const release = holdAuthorization();
  await act(async () => approval(MESSAGE_ID, SESSION_ID_2));
  if (change === 'refocus') {
    vi.spyOn(document, 'hidden', 'get').mockReturnValue(false);
    act(() => { window.dispatchEvent(new Event('focus')); });
  } else if (change === 'unmount') await reopen(rows);
  else if (change === 'preference') savePreferences({ ...currentPreferences()!, notifyPermissions: false });
  else saveSessionState({ ...emptySessionUiState(), muted: [SESSION_ID_2] });
  await release();
  expect(host.notify).not.toHaveBeenCalled();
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

async function attachRunningTabs(sessions = rows) {
  savePreferences({
    ...currentPreferences()!,
    openTabs: [{ id: 'one', sessionId: SESSION_ID }, { id: 'two', sessionId: SESSION_ID_2 }],
    activeTabId: 'one',
  });
  await reopen(sessions);
}

function finishSecond(reason: 'completed' | 'error' | 'max_steps' | 'cancelled' = 'completed') {
  emit({ type: 'turn_finished', session_id: SESSION_ID_2, reason, steps: 1 });
}

it.each(['completed', 'error', 'max_steps'] as const)(
  'reports a running background tab once after cold attach, even with a stale busy refresh (%s)', async reason => {
    await attachRunningTabs([rows[0], { ...rows[1], title: 'Second   chat\nsk-abcdefghij' }]);
    // The first bootstrap still lists both runs, as it can before native cleanup.
    await act(async () => finishSecond(reason));
    await act(async () => finishSecond(reason));
    expect(host.notify).toHaveBeenCalledExactlyOnceWith({
      title: 'TruongCode',
      body: (reason === 'completed' ? 'Turn complete' : 'Turn failed') + ' — Second chat [redacted]',
    });
    expect(host.onAction).not.toHaveBeenCalled();
    expect(host.sound).not.toHaveBeenCalled();
    expect(readSessionState()?.unread).toEqual([SESSION_ID_2]);
    expect(call('load_session')).toEqual([]);
  },
);

it.each(['hidden', 'muted', 'archived', 'disabled', 'replaced tab', 'renamed', 'focused', 'unmounted'])(
  'checks the original background tab after permission when %s', async change => {
    await attachRunningTabs();
    const release = holdAuthorization();
    await act(async () => finishSecond());
    if (change === 'disabled') savePreferences({ ...currentPreferences()!, notifyAgent: false });
    else if (change === 'replaced tab') {
      const prefs = currentPreferences()!;
      savePreferences({ ...prefs, openTabs: prefs.openTabs.map(tab =>
        tab.sessionId === SESSION_ID_2 ? { ...tab, id: 'replacement' } : tab) });
    } else if (change === 'renamed') {
      await act(async () => emit({ type: 'session_updated', session_id: SESSION_ID_2, title: 'Revised', updated_at: NOW + 100 }));
    } else if (change === 'unmounted') await reopen(rows);
    else if (change === 'focused') {
      vi.spyOn(document, 'hidden', 'get').mockReturnValue(false);
      act(() => { window.dispatchEvent(new Event('focus')); });
    } else saveSessionState({ ...readSessionState()!, [change]: [SESSION_ID_2] });
    await release();
    expect(host.notify).not.toHaveBeenCalled();
    expect(host.onAction).not.toHaveBeenCalled();
  },
);

it.each(['closed', 'worker', 'muted', 'off', 'cancelled'])(
  'keeps a %s background completion off the desktop', async mode => {
    if (mode !== 'closed') {
      if (mode === 'off') savePreferences({ ...currentPreferences()!, notifyErrors: false });
      await attachRunningTabs(mode === 'worker' ? [rows[0], { ...rows[1], parent_id: SESSION_ID }] : rows);
    }
    if (mode === 'muted') saveSessionState({ ...emptySessionUiState(), muted: [SESSION_ID_2] });
    await act(async () => finishSecond(mode === 'cancelled' ? 'cancelled' : mode === 'off' ? 'error' : 'completed'));
    expect(host.notify).not.toHaveBeenCalled();
    expect(host.permission).not.toHaveBeenCalled();
    expect(host.onAction).not.toHaveBeenCalled();
  },
);

it('keeps concurrent failures distinct without repeating the fatal error on finish', async () => {
  await attachRunningTabs();
  await act(async () => emit({ type: 'error', fatal: true, session_id: SESSION_ID, message: 'Internal error' }));
  await act(async () => finishSecond('error'));
  await act(async () => emit({ type: 'turn_finished', session_id: SESSION_ID, reason: 'error', steps: 1 }));
  expect(host.notify.mock.calls.map(([message]) => message.body)).toEqual([
    'Turn failed — Fix the failing test', 'Turn failed — Second chat',
  ]);
  expect(host.sound).toHaveBeenCalledExactlyOnceWith('errors', expect.anything());
});

it('does not repeat an active notice on a busy replay or a late idle finish', async () => {
  const receipt = () => emit({ type: 'turn_finished', session_id: SESSION_ID, reason: 'completed', steps: 1 });
  await act(async () => receipt());
  await act(async () => finish());
  await act(async () => receipt());
  expect(host.notify).toHaveBeenCalledOnce();
  expect(host.sound).toHaveBeenCalledOnce();
});

it('drops a delayed background completion if the owner changed under the same id', async () => {
  await attachRunningTabs();
  const invoke = host.invoke.getMockImplementation()!;
  host.invoke.mockImplementation(async (name, args) => {
    const data = await invoke(name, args);
    return name === 'bootstrap'
      ? { ...data, sessions: [rows[0], { ...rows[1], created_at: rows[1].created_at + 1 }] }
      : data;
  });
  const release = holdAuthorization();
  await act(async () => finishSecond());
  await release();
  expect(host.notify).not.toHaveBeenCalled();
});

it('allows another distinct admission in the same background chat after cleanup', async () => {
  await attachRunningTabs();
  running = false;
  await act(async () => finishSecond());
  await act(async () => emit({
    type: 'external_prompt', session_id: SESSION_ID_2, message_id: MESSAGE_ID_2,
    workspace_path: '/work/demo', text: 'Next independent prompt',
  }));
  await act(async () => finishSecond());
  expect(host.notify).toHaveBeenCalledTimes(2);
  expect(host.onAction).not.toHaveBeenCalled();
});
