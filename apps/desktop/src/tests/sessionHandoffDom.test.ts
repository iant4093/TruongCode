// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent, WorkspaceSnapshot } from '../contract';
import { setFieldValue } from '../lib/fieldEdit';
import { saveAccessModes } from '../lib/accessMode';
import { draftStorageKey, loadDrafts, saveDrafts } from '../lib/drafts';
import { draftAt, loadWorkspaceDrafts } from '../lib/workspaceDrafts';
import { assistantMessage, session, snapshot, textPart, userMessage, SESSION_ID_2, MESSAGE_ID, MESSAGE_ID_2 } from './fixtures';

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
  expect(draftAt(loadWorkspaceDrafts(), '/work/demo')?.text).toBe('Unsaved work');
  expect(loadDrafts()[draftStorageKey(null)]).toBeUndefined();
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

it.each(['allow', 'deny'] as const)('resumes the live draft selection after permission %s', async decision => {
  await mount(admitted());
  await draft('Keep this selection');
  const editor = input();
  const direction = decision === 'allow' ? 'forward' : 'backward';
  editor.setSelectionRange(5, 9, direction);
  editor.scrollTop = 115;
  const request = { id: 'pause', session_id: receiver.id, action: 'read' as const, target: 'src/file' };
  await emit({ type: 'permission_requested', request });
  expect(get('[role=alertdialog]')).not.toBeNull();
  expect(document.activeElement).not.toBe(editor);
  await emit({ type: 'permission_resolved', request_id: request.id, decision });
  expect(document.activeElement).toBe(editor);
  expect([editor.selectionStart, editor.selectionEnd, editor.selectionDirection, editor.scrollTop])
    .toEqual([5, 9, direction, 115]);
  expect(editor.value).toBe('Keep this selection');
  expect(calls('send_prompt')).toHaveLength(0);
});

it.each(['allow', 'deny'] as const)('waits for explicit rename review under Accept all and applies remote %s', async (decision) => {
  saveAccessModes({ [sender.id]: 'acceptAll', [receiver.id]: 'acceptAll' });
  await mount(snapshot({
    sessions: [sender, receiver], session: sender,
    busy: true, running_session_ids: [sender.id], running_session_id: sender.id,
    messages: [userMessage('source', 'In progress', 1, sender.id)],
  }));
  await draft('Follow-up draft');
  const editor = input();
  const request = {
    id: 'pending-rename', action: 'subagent', session_id: sender.id, target: 'session://rename/' + receiver.id,
    description: 'Workspace /work/demo\nRename chat ' + receiver.id +
      '\nCurrent title: "Independent review"\nNew title: "Approved review"',
  } as const;
  await emit({ type: 'permission_requested', request });
  const modal = get('[role=alertdialog]');
  expect(document.activeElement).toBe(modal);
  expect(get('#permission-preview').textContent).toBe(request.description);
  for (const key of ['Enter', ' ', 'y', 'a', 'C']) {
    await act(async () => {
      modal.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }));
    });
  }
  expect(calls('reply_permission')).toHaveLength(0);
  expect(row().textContent).toContain(receiver.title);
  await emit({ type: 'permission_resolved', request_id: request.id, decision });
  expect(get('[role=alertdialog]')).toBeNull();
  // Resolution alone must not change the title. The host still has to
  // validate the reviewed chat and commit the rename.
  expect(row().textContent).toContain(receiver.title);
  if (decision === 'allow') {
    await emit({ type: 'session_updated', session_id: receiver.id, title: 'Approved review',
      updated_at: receiver.updated_at + 5 });
    expect(row().textContent).toContain('Approved review');
  }
  expect(input()).toBe(editor);
  expect(editor.value).toBe('Follow-up draft');
  expect(document.activeElement).toBe(editor);
  expect(calls('load_session')).toHaveLength(0);
  expect(calls('send_prompt')).toHaveLength(0);
});

it('updates a hidden chat title without disturbing the focused draft or either live stream', async () => {
  await mount(snapshot({
    sessions: [sender, receiver], session: sender,
    busy: true, running_session_ids: [sender.id], running_session_id: sender.id,
    messages: [userMessage('source', 'In progress', 1, sender.id)],
  }));
  const current = { ...delta, session_id: sender.id, message_id: 'source-answer', delta: 'Part one' };
  await emit(handoff, delta, current);
  await frame();
  await draft('Draft for the original chat');
  const editor = input();
  editor.setSelectionRange(3, 8);
  const updated = {
    type: 'session_updated', session_id: receiver.id, title: 'Renamed review', updated_at: receiver.updated_at + 5,
  } as const;
  await emit(updated);
  // The next control event flushes both streams, including on a hidden window.
  await emit({ ...current, delta: ' and two' }, { ...delta, delta: ' background' },
    { ...updated, session_id: sender.id, title: 'New source title' });
  expect(get('.session-row[data-session-id="' + sender.id + '"]').textContent).toContain('New source title');
  expect(row().textContent).toContain(updated.title);
  expect(row().textContent).not.toContain(receiver.title);
  expect(row().querySelector('.session-row-running')).not.toBeNull();
  expect(get('.md-streaming').textContent).toContain('Part one and two');
  expect(get('.workbench-scroll').textContent).not.toContain(delta.delta);
  expect(input()).toBe(editor);
  expect(document.activeElement).toBe(editor);
  expect(editor.value).toBe('Draft for the original chat');
  expect([editor.selectionStart, editor.selectionEnd]).toEqual([3, 8]);
  expect(calls('bootstrap')).toHaveLength(1);
  for (const name of ['load_session', 'send_prompt', 'rename_session']) expect(calls(name)).toHaveLength(0);

  const renamed = { ...receiver, title: updated.title, updated_at: updated.updated_at };
  const original = host.invoke.getMockImplementation()!;
  host.invoke.mockImplementation(async (name: string, ...args: unknown[]) => name === 'load_session' ?
    { ...admitted(), sessions: [sender, renamed], session: renamed, running_session_ids: [sender.id, receiver.id] } :
    original(name, ...args));
  await act(async () => row().click());
  expect(row().textContent).toContain(updated.title);
  expect(get('.md-streaming').textContent).toContain('Still reviewing background');
  expect(loadDrafts()[draftStorageKey(sender.id)]).toBe('Draft for the original chat');
});

it('leaves a blank draft alone when a hidden session is renamed and ignores unknown titles', async () => {
  await mount(snapshot({ sessions: [sender, receiver], session: null }));
  await draft('New chat draft');
  const editor = input();
  const update = {
    type: 'session_updated', session_id: receiver.id, title: 'Approved title', updated_at: receiver.updated_at + 5,
  } as const;
  await emit(update, { ...update, session_id: own.id, title: 'Unknown title' });
  expect(row().textContent).toContain(update.title);
  expect(container.textContent).not.toContain('Unknown title');
  expect(input()).toBe(editor);
  expect(document.activeElement).toBe(editor);
  expect(editor.value).toBe('New chat draft');
  expect(calls('load_session')).toHaveLength(0);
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

async function foregroundRefresh(reject = false) {
  const settle = holdNextSync();
  if (reject) {
    const invoke = host.invoke.getMockImplementation()!;
    host.invoke.mockImplementation(async (name, ...args) => {
      const result = await invoke(name, ...args);
      if (name === 'bootstrap') throw Error('Could not refresh');
      return result;
    });
  }
  // Return to the window after the initial bootstrap's 1.5s cooldown.
  const afterLaunch = Date.now() + 2_000;
  const clock = vi.spyOn(Date, 'now').mockReturnValue(afterLaunch);
  try {
    await act(async () => {
      window.dispatchEvent(new Event('blur'));
      window.dispatchEvent(new Event('focus'));
    });
  } finally {
    clock.mockRestore();
  }
  expect(calls('bootstrap')).toHaveLength(2);
  return settle;
}

async function refreshEdit(editor: HTMLTextAreaElement, value: string, inputType = 'insertText') {
  await act(async () => {
    const event = new InputEvent('beforeinput', { inputType, bubbles: true, cancelable: true });
    editor.dispatchEvent(event);
    if (event.defaultPrevented) return;
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(editor, value);
    editor.dispatchEvent(new InputEvent('input', { inputType, bubbles: true }));
  });
}

it.each(['success', 'failure', 'storage', 'new chat'])('retains local typing through a passive refresh (%s)', async change => {
  const start = change === 'new chat' ? snapshot({ session: null }) : completed();
  await mount(start);
  await draft('New');
  const editor = input();
  const settle = await foregroundRefresh(change === 'failure');
  expect(editor.readOnly).toBe(false);
  expect(editor.hasAttribute('aria-disabled')).toBe(false);
  expect(document.activeElement).toBe(editor);
  const write = change === 'storage' ? vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => {
    throw Error('Storage unavailable');
  }) : undefined;
  try {
    await refreshEdit(editor, 'New a');
    await refreshEdit(editor, 'New ab');
    await refreshEdit(editor, 'New a', 'deleteContentBackward');
    expect(editor.value).toBe('New a');
    for (const options of [{}, { altKey: true }, { ctrlKey: true }]) {
      const key = new KeyboardEvent('keydown', { ...options, key: 'Enter', bubbles: true, cancelable: true });
      await act(async () => { editor.dispatchEvent(key); });
      expect(key.defaultPrevented).toBe(true);
    }
    await settle(start);
  } finally {
    write?.mockRestore();
  }
  expect(editor).toBe(input());
  expect(editor.readOnly).toBe(false);
  expect(editor.value).toBe('New a');
  if (change === 'new chat') expect(draftAt(loadWorkspaceDrafts(), start.workspace_path)?.text).toBe('New a');
  else if (!write) expect(loadDrafts()[draftStorageKey(receiver.id)]).toBe('New a');
  expect(send).not.toHaveBeenCalled();
});

it('keeps a composing edit local across passive refresh and a late composition end', async () => {
  await mount(completed());
  await draft('Draft ');
  const editor = input();
  await act(async () => { editor.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
  const settle = await foregroundRefresh();
  await refreshEdit(editor, 'Draft 猫', 'insertCompositionText');
  await key('Enter');
  await settle(completed());
  await key('Enter');
  await act(async () => { editor.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true })); });
  expect(input().value).toBe('Draft 猫');
  expect(send).not.toHaveBeenCalled();
});

it('holds clipboard, attachments, history and unpaired input while the prompt can accept typing', async () => {
  await mount(completed());
  await draft('Keep');
  const editor = input();
  const settle = await foregroundRefresh();
  const read = vi.fn();
  for (const type of ['paste', 'drop']) {
    const event = new Event(type, { bubbles: true, cancelable: true });
    Object.defineProperty(event, type === 'paste' ? 'clipboardData' : 'dataTransfer', { value: { getData: read } });
    await act(async () => { editor.dispatchEvent(event); });
    expect(event.defaultPrevented).toBe(true);
  }
  expect(read).not.toHaveBeenCalled();
  for (const type of ['insertFromPaste', 'insertFromDrop', 'historyUndo', 'historyRedo']) {
    const event = new InputEvent('beforeinput', { inputType: type, bubbles: true, cancelable: true });
    await act(async () => { editor.dispatchEvent(event); });
    expect(event.defaultPrevented).toBe(true);
  }
  await act(async () => { setFieldValue(editor, 'Unpaired script text', 20); });
  expect(editor.value).toBe('Keep');
  await settle(completed());
  expect(editor.value).toBe('Keep');
  expect(calls('read_workspace_file')).toHaveLength(0);
  expect(send).not.toHaveBeenCalled();
});

it.each(['!', '/'])('does not run a shortcut or adopt its arguments as plain text for %s', async character => {
  await mount(completed());
  await draft('');
  const editor = input();
  const settle = await foregroundRefresh();
  await refreshEdit(editor, character);
  expect(editor.readOnly).toBe(true);
  await refreshEdit(editor, 'arguments');
  await key('Enter');
  await settle(completed());
  expect(get('.shell-composer, .palette-search-input')).toBeNull();
  expect(editor.value).toBe('');
  expect(send).not.toHaveBeenCalled();
});

it.each(['change chat', 'change project'])('parks pending edits with the old owner on %s', async change => {
  await mount(completed());
  await draft('Before');
  const editor = input();
  const settle = await foregroundRefresh();
  await refreshEdit(editor, 'Before edited');
  const next = change === 'change chat' ? snapshot({ session: sender, sessions: [receiver, sender] }) :
    snapshot({ session: null, workspace_path: '/work/other', sessions: [] });
  await settle(next);
  expect(input()).not.toBe(editor);
  expect(input().value).toBe('');
  expect(loadDrafts()[draftStorageKey(receiver.id)]).toBe('Before edited');
  await refreshEdit(editor, 'Stale');
  expect(input().value).toBe('');
  expect(send).not.toHaveBeenCalled();
});

it.each(['blur', 'permission', 'completion'])('retires pending typing on %s', async change => {
  await mount(completed());
  await draft('Before');
  const editor = input();
  const settle = await foregroundRefresh();
  await refreshEdit(editor, 'Before edited');
  expect(editor.value).toBe('Before edited');
  if (change === 'blur') await act(async () => { window.dispatchEvent(new Event('blur')); });
  if (change === 'permission') await emit({
    type: 'permission_requested', request: { id: 'late', action: 'read', session_id: receiver.id, target: 'file' },
  });
  if (change === 'completion') await emit(finish);
  expect(editor.readOnly).toBe(true);
  await refreshEdit(editor, 'Stale');
  expect(editor.value).toBe('Before edited');
  await settle(completed());
  expect(input().value).toBe('Before edited');
  expect(send).not.toHaveBeenCalled();
});

it('holds a conflicting creation stamp through failure and unlocks only for the verified chat', async () => {
  await mount(completed());
  await draft('Local');
  const editor = input();
  const settle = await foregroundRefresh();
  await refreshEdit(editor, 'Local text');
  const replacement = { ...receiver, title: 'Replacement', created_at: receiver.created_at + 1 };
  await settle(snapshot({ session: replacement, sessions: [replacement] }));
  expect(editor.value).toBe('Local text');
  expect(editor.readOnly).toBe(true);
  expect(get('.workbench-scroll').textContent).toContain('Reviewed');
  await key('Enter');
  expect(send).not.toHaveBeenCalled();
  const invoke = host.invoke.getMockImplementation()!;
  host.invoke.mockImplementation(async (name, ...args) => {
    if (name === 'bootstrap') throw Error('Offline');
    return invoke(name, ...args);
  });
  await act(async () => { window.dispatchEvent(new Event('focus')); });
  expect(calls('bootstrap')).toHaveLength(3);
  expect(editor.readOnly).toBe(true);
  await key('Enter');
  expect(send).not.toHaveBeenCalled();
  host.invoke.mockImplementation(invoke);
  await act(async () => { window.dispatchEvent(new Event('focus')); });
  expect(calls('bootstrap')).toHaveLength(4);
  expect(editor.value).toBe('Local text');
  expect(editor.readOnly).toBe(false);
  expect(send).not.toHaveBeenCalled();
});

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


const external = {
  type: 'external_prompt', session_id: receiver.id, workspace_path: '/work/demo',
  message_id: MESSAGE_ID, text: '/review human request',
} as const satisfies AgentEvent;

const externalAdmission = () => ({
  ...admitted(), messages: [userMessage(MESSAGE_ID, external.text, 1, receiver.id)],
});

it('renders a human receipt literally, preserves focus and selection, and ignores duplicates before and after sync', async () => {
  await mount(snapshot({ session: receiver, sessions: [sender, receiver] }));
  await draft('Local draft in progress');
  const editor = input();
  editor.setSelectionRange(3, 8, 'backward');
  await emit(external, delta, external, { ...external, text: 'Never replace a received request' });
  await frame();
  expect(get('.turn-bubble-text').textContent).toBe(external.text);
  expect(container.querySelectorAll('.turn-bubble-text')).toHaveLength(1);
  expect(get('.md-streaming').textContent).toContain(delta.delta);
  expect(input()).toBe(editor);
  expect(document.activeElement).toBe(editor);
  expect([editor.selectionStart, editor.selectionEnd, editor.selectionDirection]).toEqual([3, 8, 'backward']);
  displayed = { ...completed(), messages: [
    ...externalAdmission().messages, assistantMessage(delta.message_id, [textPart('Reviewed')], 2, receiver.id),
  ] };
  await emit(finish);
  await emit(external);
  expect(get('.workbench-scroll').textContent).toContain('Reviewed');
  expect(container.querySelectorAll('.turn-bubble-text')).toHaveLength(1);
  expect(row().querySelector('.session-row-running')).toBeNull();
  expect(document.activeElement).toBe(editor);
  expect(editor.value).toBe('Local draft in progress');
  expect(loadDrafts()[draftStorageKey(receiver.id)]).toBe(editor.value);
  expect(calls('send_prompt')).toHaveLength(0);
  expect(calls('load_session')).toHaveLength(0);
});

it('does not replace an already hydrated streamed message with a late external delivery', async () => {
  await mount(externalAdmission());
  await emit({ ...external, text: 'Stale duplicate' }, delta);
  await frame();
  expect(get('.turn-bubble-text').textContent).toBe(external.text);
  expect(get('.md-streaming').textContent).toContain(delta.delta);
  expect(container.querySelectorAll('.turn-bubble-text')).toHaveLength(1);
  expect(get('.workbench-scroll').textContent).not.toContain('Stale duplicate');
  expect(calls('send_prompt')).toHaveLength(0);
});

it('merges a hidden human reply only with its durable prompt, even with equal text and an older snapshot', async () => {
  saveDrafts({ [draftStorageKey(receiver.id)]: 'Receiver notes' });
  await mount(snapshot({ session: sender, sessions: [sender, receiver],
    messages: [userMessage('private', 'Only in the main chat', 1, sender.id)] }));
  await draft('Sender notes');
  const editor = input();
  await emit(external, delta, external, { ...external, message_id: MESSAGE_ID_2, text: 'Wrong live prompt' });
  await frame();
  expect(document.activeElement).toBe(editor);
  expect(editor.value).toBe('Sender notes');
  expect(row().querySelector('.session-row-running')).not.toBeNull();
  for (const hidden of [external.text, delta.delta, 'Wrong live prompt']) {
    expect(container.textContent).not.toContain(hidden);
    expect(JSON.stringify(localStorage)).not.toContain(hidden);
  }
  const invoke = host.invoke.getMockImplementation()!;
  host.invoke.mockImplementation(async (name: string, ...args: unknown[]) => {
    if (name === 'load_session') return displayed = {
      ...admitted(), messages: [
        userMessage(MESSAGE_ID_2, external.text, 1, receiver.id),
        assistantMessage('old', [textPart('First answer')], 2, receiver.id),
      ],
    };
    return invoke(name, ...args);
  });
  await act(async () => row().click());
  const timeline = get('.workbench-scroll');
  expect(timeline.textContent).not.toContain('Only in the main chat');
  expect(timeline.textContent).toContain('First answer');
  expect(timeline.querySelectorAll('.turn-bubble-text')).toHaveLength(2);
  expect(timeline.querySelector('.md-streaming')?.textContent).toContain(delta.delta);
  expect(input().value).toBe('Receiver notes');
  expect(loadDrafts()[draftStorageKey(sender.id)]).toBe('Sender notes');
  expect(calls('send_prompt')).toHaveLength(0);
});

it('ignores a late hidden receipt while a local first-send reply is still outstanding', async () => {
  await mount(snapshot({ session: null, sessions: [sender, receiver] }));
  let reply!: (value: unknown) => void;
  send.mockReturnValueOnce(new Promise((resolve) => { reply = resolve; }));
  await draft('My first message');
  await key('Enter');
  await draft('Next local message');
  await emit(external, delta, finish, external, delta);
  await frame();
  expect(calls('bootstrap')).toHaveLength(1);
  expect(get('.turn-bubble-text').textContent).toBe('My first message');
  expect(row().querySelector('.session-row-running')).toBeNull();
  expect(row().querySelector('.session-row-unread-dot')).not.toBeNull();
  displayed = snapshot({ session: own, sessions: [own, receiver, sender],
    busy: true, running_session_id: own.id, running_session_ids: [own.id],
    messages: [userMessage('mine', 'My first message', 1, own.id)] });
  await act(async () => reply({ session_id: own.id, created_workspace: '/work/demo' }));
  expect(input().value).toBe('Next local message');
  expect(loadDrafts()[draftStorageKey(own.id)]).toBe('Next local message');
  expect(loadDrafts()[draftStorageKey(receiver.id)]).toBeUndefined();
  expect(container.textContent).not.toContain(external.text);
  expect(get('.workbench-scroll').textContent).not.toContain(delta.delta);
  expect(calls('send_prompt')).toHaveLength(1);
});

it('protects a new human stream from a snapshot taken before its admission', async () => {
  const original = snapshot({ session: receiver, sessions: [receiver, sender],
    running_session_id: sender.id, running_session_ids: [sender.id] });
  await mount(original);
  await draft('Unsubmitted');
  const settle = holdNextSync();
  await emit({ ...finish, session_id: sender.id });
  await emit(external, delta);
  displayed = externalAdmission();
  await settle(snapshot({ session: sender, sessions: [sender, receiver] }));
  await frame();
  expect(input().value).toBe('Unsubmitted');
  expect(get('.md-streaming').textContent).toContain(delta.delta);
  expect(get('.turn-bubble-text').textContent).toBe(external.text);
  expect(calls('send_prompt')).toHaveLength(0);
});

it('ignores malformed and unowned external events on a blank draft without changing the roster', async () => {
  await mount(snapshot({ session: null, sessions: [sender, receiver] }));
  await draft('Unsent');
  await emit(
    { ...external, workspace_path: '/other/project' }, { ...external, session_id: own.id },
    { ...external, message_id: 'wrong' }, { ...external, text: 'not\0valid' },
  );
  expect(row().querySelector('.session-row-running')).toBeNull();
  expect(container.textContent).not.toContain(external.text);
  expect(get('.turn-bubble-text')).toBeNull();
  expect(input().value).toBe('Unsent');
  expect(document.activeElement).toBe(input());
  expect(calls('send_prompt')).toHaveLength(0);
  expect(calls('load_session')).toHaveLength(0);
  expect(calls('bootstrap')).toHaveLength(1);
});


it('retains both admitted streams when an older idle session load completes after the receipts', async () => {
  saveDrafts({ [draftStorageKey(receiver.id)]: 'Saved receiver draft' });
  await mount(snapshot({ session: sender, sessions: [sender, receiver] }));
  await draft('Keep sender draft');
  const invoke = host.invoke.getMockImplementation()!;
  let resolve!: (value: WorkspaceSnapshot) => void;
  const loading = new Promise<WorkspaceSnapshot>((finish) => { resolve = finish; });
  let firstLoad = true;
  const outgoing = { ...external, session_id: sender.id, message_id: MESSAGE_ID_2, text: 'Outgoing window prompt' };
  host.invoke.mockImplementation(async (name: string, ...args: unknown[]) => {
    if (name !== 'load_session') return invoke(name, ...args);
    if (firstLoad) {
      firstLoad = false;
      return loading;
    }
    return displayed = snapshot({ sessions: [sender, receiver], session: sender,
      messages: [userMessage(outgoing.message_id, outgoing.text, 5, sender.id)],
      busy: true, running_session_id: sender.id, running_session_ids: [sender.id, receiver.id] });
  });
  await act(async () => row().click());
  expect(calls('load_session')).toHaveLength(1);
  await emit(external, delta, outgoing, {
    ...delta, session_id: sender.id, message_id: 'sender-answer', delta: 'Sender response',
  });
  await act(async () => resolve(displayed = snapshot({
    sessions: [sender, receiver], session: receiver, busy: false, running_session_ids: [],
  })));
  await frame();
  expect(input().value).toBe('Saved receiver draft');
  expect(get('.turn-bubble-text').textContent).toBe(external.text);
  expect(get('.md-streaming').textContent).toContain(delta.delta);
  expect(get('.workbench-scroll').textContent).not.toContain('Sender response');
  const senderRow = get('.session-row[data-session-id="' + sender.id + '"]');
  expect(senderRow.querySelector('.session-row-running')).not.toBeNull();
  await act(async () => senderRow.click());
  expect(input().value).toBe('Keep sender draft');
  expect(get('.turn-bubble-text').textContent).toBe(outgoing.text);
  expect(get('.md-streaming').textContent).toContain('Sender response');
  expect(get('.workbench-scroll').textContent).not.toContain(delta.delta);
  expect(calls('send_prompt')).toHaveLength(0);
});
