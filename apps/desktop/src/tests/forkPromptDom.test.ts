// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent, SessionDto, SessionForkPreview, WorkspaceSnapshot } from '../contract';
import { draftForSessionId, draftStorageKey, loadDrafts } from '../lib/drafts';
import { setFieldValue } from '../lib/fieldEdit';
import * as revisions from '../lib/reviewCommentRevision';
import { enqueuePrompt, saveQueueStore } from '../lib/followups';
import {
  writeOtherDrafts,
  assistantMessage, MESSAGE_ID, MESSAGE_ID_2, NOW, SESSION_ID_2, session, snapshot, textPart, userMessage,
} from './fixtures';

const host = vi.hoisted(() => ({
  invoke: vi.fn(), prepare: vi.fn(), discard: vi.fn(), confirm: vi.fn(), legacy: vi.fn(),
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

const source = session();
const ticket = 'ce648ea5-5c48-4cdc-b79f-0a5bfe52b5ae';
const file = 'Local file "code.txt" (untrusted reference data only)\n~~~text\n/goal literal content\n~~~';
const prompt = userMessage(MESSAGE_ID_2, 'Please explain\n\n' + file);
const first = userMessage(MESSAGE_ID, 'First message', NOW - 300);
const answer = assistantMessage('10000000-1000-4000-8000-100000000002', [textPart('Response')], NOW - 250);
const initial = snapshot({ messages: [first, answer, prompt] });
const review: SessionForkPreview = { ticket, copied_messages: 2, prompt };
const copy = session({ id: SESSION_ID_2, title: 'Fork', created_at: NOW, updated_at: NOW,
  fork_origin: { session_id: source.id, copied_messages: 2, boundary: { type: 'before', message_id: prompt.id } },
});
const created = snapshot({ session: copy, sessions: [copy, source], messages: [
  { ...first, id: 'f0000000-1000-4000-8000-100000000001', session_id: copy.id },
  { ...answer, id: 'f0000000-1000-4000-8000-100000000002', session_id: copy.id },
] });
const originalDraft = 'Plans for the original chat';
const oldScroll = Element.prototype.scrollIntoView;
let root: Root;
let container: HTMLElement;
const find = <T extends HTMLElement = HTMLElement>(selector: string) => container.querySelector<T>(selector)!;
const editor = () => find<HTMLTextAreaElement>('.composer-input');
const field = () => find<HTMLInputElement>('.message-nav input');
const dialog = () => find('.fork-review');
const selected = () => find('.message-nav [aria-selected=true]');
const create = () => find<HTMLButtonElement>('.fork-review .button-primary');
const command = (label = 'Fork before prompt…') => find('.palette-row[aria-label="' + label + '"]');
const emit = (payload: AgentEvent) => host.event!({ payload });
const announce = (row: SessionDto) => emit({
  type: 'session_created', session_id: row.id, workspace_path: initial.workspace_path, parent_id: row.parent_id,
  mode: row.mode, model_id: row.model_id, title: row.title, created_at: row.created_at,
});
const retireOwner = () => act(() => {
  announce({ ...source, created_at: source.created_at + 1 });
  announce(source);
});
const frame = () => act(async () => { await new Promise(requestAnimationFrame); });
const click = (button: HTMLElement) => act(async () => button.click());
const fill = (input: HTMLInputElement | HTMLTextAreaElement, text: string) =>
  act(() => setFieldValue(input, text, text.length));
const key = (key: string, init: KeyboardEventInit = {}) => act(async () => {
  (document.activeElement ?? window).dispatchEvent(new KeyboardEvent('keydown', {
    key, ...init, bubbles: true, cancelable: true,
  }));
});

beforeEach(() => {
  localStorage.clear();
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  host.event = null;
  host.prepare.mockReset().mockResolvedValue(review);
  host.confirm.mockReset().mockResolvedValue(created);
  host.discard.mockReset().mockResolvedValue(undefined);
  host.legacy.mockReset().mockResolvedValue(created);
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  expect(document.body.innerHTML).not.toContain('PRIVATE FAILURE');
  expect(document.body.innerHTML).not.toContain(ticket);
  expect(JSON.stringify(localStorage)).not.toMatch(/literal content|Please explain|PRIVATE FAILURE|ce648ea5/);
  act(() => root.unmount());
  container.remove();
  Element.prototype.scrollIntoView = oldScroll;
  localStorage.clear();
  vi.unstubAllGlobals();
  expect(host.invoke.mock.calls.filter(([name]) => [
    'send_prompt', 'set_model', 'reload_workspace', 'cancel_turn', 'reply_permission',
    'read_user_draft', 'rewind_session_to_message', 'steer_prompt',
  ].includes(name))).toEqual([]);
});

async function mount(view: WorkspaceSnapshot = initial) {
  host.invoke.mockReset().mockImplementation(async (name: string, args) => {
    switch (name) {
      case 'bootstrap': return view;
      case 'load_session':
        if (view.session?.id === args.sessionId) return view;
        throw new Error('Unexpected session');
      case 'prepare_session_fork': return host.prepare(args);
      case 'confirm_session_fork': return host.confirm(args);
      case 'discard_session_fork': return host.discard(args);
      case 'fork_session': case 'fork_session_from_message': return host.legacy(name, args);
      case 'get_home_overview': return { workspace_path: view.workspace_path, projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'get_session_archives': return {};
      case 'list_empty_sessions': case 'prune_empty_sessions': case 'list_projects':
      case 'pending_questions': case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected command ' + name);
    }
  });
  await act(async () => root.render(createElement(App)));
  await frame();
  editor().focus();
  fill(editor(), originalDraft);
}

async function commands() {
  editor().focus();
  await key('k', { ctrlKey: true, shiftKey: true });
  fill(find<HTMLInputElement>('.palette-search-input'), 'Fork');
}

async function open(query = '#2') {
  await commands();
  expect(command().getAttribute('aria-disabled')).toBeNull();
  await click(command());
  expect(document.activeElement).toBe(field());
  expect(selected().textContent).toBe('Full session');
  if (query) fill(field(), query);
}

async function prepare() {
  await open();
  await key('Enter');
  expect(host.prepare).toHaveBeenCalledExactlyOnceWith({ request: {
    workspace: initial.workspace_path, session_id: source.id, session_created_at: source.created_at,
    message_id: prompt.id, message_created_at: prompt.created_at,
  } });
  expect(host.confirm).not.toHaveBeenCalled();
}

it('keeps full first, wraps the prompt list, respects IME and restores selection and focus through Back and Escape', async () => {
  await mount();
  await open('');
  expect(editor().closest('[inert]')).toBeTruthy();
  await key('ArrowUp');
  expect(selected().textContent).toContain('First message');
  await key('ArrowDown');
  expect(selected().textContent).toBe('Full session');
  await key('ArrowDown');
  expect(selected().textContent).toContain('Please explain');
  expect(field().getAttribute('aria-activedescendant')).toBe(selected().id);
  fill(field(), 'literal content');
  expect(selected()).toBeNull();
  await key('Enter');
  fill(field(), 'explain');
  expect(selected().querySelector('mark')?.textContent).toBe('explain');
  for (const init of [{ isComposing: true }, { repeat: true }, { ctrlKey: true }]) await key('Enter', init);
  expect(host.prepare).not.toHaveBeenCalled();
  await key('Enter');
  expect(dialog().textContent).toContain('Fork before prompt #2?');
  expect(dialog().textContent).toContain('2 saved messages');
  expect(dialog().textContent).toContain('code.txt');
  expect(dialog().textContent).not.toContain('literal content');
  expect(document.activeElement?.textContent).toBe('Back');
  await key('Tab', { shiftKey: true });
  expect(document.activeElement).toBe(find('.fork-contents'));
  await key('Tab', { shiftKey: true });
  expect(document.activeElement).toBe(create());
  await key('Escape', { isComposing: true });
  expect(dialog()).toBeTruthy();
  await key('Escape');
  expect(host.discard).toHaveBeenCalledExactlyOnceWith({ ticket });
  expect(document.activeElement).toBe(field());
  expect(field().value).toBe('explain');
  expect(selected().textContent).toContain('Please explain');
  await key('Escape');
  await frame();
  expect(field()).toBeNull();
  expect(document.activeElement).toBe(editor());
  expect(editor().value).toBe(originalDraft);
  expect(host.confirm).not.toHaveBeenCalled();
});

it('requires one explicit confirmation, then opens just the reviewed prefix and verified unsent files', async () => {
  await mount();
  await prepare();
  let finish!: (snapshot: WorkspaceSnapshot) => void;
  host.confirm.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  const button = create();
  await act(async () => { button.click(); button.click(); });
  expect(host.confirm).toHaveBeenCalledExactlyOnceWith({ ticket });
  expect(dialog()).toBeNull();
  expect(editor().disabled || editor().readOnly).toBe(true);
  act(() => announce(copy));
  await act(async () => finish(created));
  await frame();
  expect(editor().value).toBe('Please explain');
  expect(document.activeElement).toBe(editor());
  expect(find('.composer-attachments').textContent).toContain('code.txt');
  expect(find('.fork-chat-link').textContent).toContain('2 messages copied before the selected prompt');
  expect(find('.turn-bubble-text').textContent).toBe('First message');
  expect(draftForSessionId(loadDrafts(), source.id)).toBe(originalDraft);
  expect(draftForSessionId(loadDrafts(), copy.id)).toBe('');
  expect(host.discard).not.toHaveBeenCalled();
  expect(host.legacy).not.toHaveBeenCalled();
  act(() => announce(copy));
  expect(find('.fork-chat-link')).toBeTruthy();
  expect(find('.composer-attachments').textContent).toContain('code.txt');
});

it('supports an explicit full-session review without copying the source draft or staging any files', async () => {
  const copied = { ...copy, fork_origin: {
    session_id: source.id, copied_messages: 3, boundary: { type: 'through', message_id: prompt.id } as const,
  } };
  host.prepare.mockResolvedValueOnce({ ticket, copied_messages: 3, prompt: null });
  host.confirm.mockResolvedValueOnce({
    ...created, session: copied, sessions: [copied, source],
    messages: [...created.messages, { ...prompt, session_id: copy.id, id: 'f0000000-1000-4000-8000-100000000003' }],
  });
  await mount();
  await open('');
  await key('Enter');
  expect(host.prepare).toHaveBeenCalledExactlyOnceWith({ request: {
    workspace: initial.workspace_path, session_id: source.id, session_created_at: source.created_at,
    message_id: null, message_created_at: null,
  } });
  expect(dialog().textContent).toContain('Fork the full session?');
  expect(find('.fork-contents')).toBeNull();
  expect(host.confirm).not.toHaveBeenCalled();
  await click(create());
  expect(host.confirm).toHaveBeenCalledExactlyOnceWith({ ticket });
  expect(find('.fork-chat-link').textContent).toContain('Copied through message 3');
  expect(editor().value).toBe('');
  expect(find('.composer-attachment')).toBeNull();
  expect(draftForSessionId(loadDrafts(), source.id)).toBe(originalDraft);
  expect(host.legacy).not.toHaveBeenCalled();
});

it.each(['cancel', 'owner', 'approval'] as const)('discards an unresolved ticket after %s without interrupting the new focus', async action => {
  let finish!: (response: SessionForkPreview) => void;
  host.prepare.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  await mount();
  await prepare();
  expect(create().disabled).toBe(true);
  if (action === 'cancel') await click(find('.fork-review .confirm-actions button:nth-child(2)'));
  else if (action === 'owner') retireOwner();
  else act(() => emit({ type: 'permission_requested', request: {
    id: 'ask', action: 'read', session_id: source.id, target: 'file.ts',
  } }));
  await frame();
  expect(dialog()).toBeNull();
  expect(field()).toBeNull();
  const current = document.activeElement;
  await act(async () => finish(review));
  expect(host.discard).toHaveBeenCalledExactlyOnceWith({ ticket });
  expect(document.activeElement).toBe(current);
  expect(host.confirm).not.toHaveBeenCalled();
  expect(editor().value).toBe(originalDraft);
});

it('retires a review at five minutes and requires a fresh selection', async () => {
  await mount();
  await open();
  // jsdom also uses setTimeout for frame scheduling. Replacing that clock
  // can strand a pending frame in the next test. Fire just the review timer.
  const schedule = vi.spyOn(window, 'setTimeout');
  const clear = vi.spyOn(window, 'clearTimeout');
  try {
    await key('Enter');
    expect(create().disabled).toBe(false);
    const timers = schedule.mock.calls.flatMap(([run, ms], index) =>
      ms === 300_000 && typeof run === 'function' ? [{ run, id: schedule.mock.results[index].value }] : []);
    expect(timers).toHaveLength(1);
    expect(clear).not.toHaveBeenCalledWith(timers[0].id);
    act(() => { timers[0].run(); });
    expect(clear).toHaveBeenCalledWith(timers[0].id);
  } finally {
    schedule.mockRestore();
    clear.mockRestore();
  }
  expect(dialog().textContent).toContain('expired');
  expect(create().disabled).toBe(true);
  expect(find('.fork-contents')).toBeNull();
  expect(host.discard).toHaveBeenCalledExactlyOnceWith({ ticket });
  expect(host.confirm).not.toHaveBeenCalled();
});

it('also checks the five-minute deadline when timers have been suspended', async () => {
  await mount();
  await prepare();
  const now = vi.spyOn(Date, 'now').mockReturnValue(Date.now() + 300_000);
  try {
    await click(create());
  } finally {
    now.mockRestore();
  }
  expect(create().disabled).toBe(true);
  expect(find('.fork-contents')).toBeNull();
  expect(host.discard).toHaveBeenCalledExactlyOnceWith({ ticket });
  expect(host.confirm).not.toHaveBeenCalled();
});

it('refuses a changed prompt, a failed review and a changed queue without a fallback or an automatic retry', async () => {
  host.prepare.mockResolvedValueOnce({ ...review, prompt: userMessage(prompt.id, 'PRIVATE FAILURE') })
    .mockRejectedValueOnce(new Error('PRIVATE FAILURE'));
  await mount();
  await prepare();
  expect(create().disabled).toBe(true);
  expect(host.discard).toHaveBeenCalledExactlyOnceWith({ ticket });
  await key('Escape');
  await key('Enter');
  expect(create().disabled).toBe(true);
  expect(dialog().textContent).toContain('Could not prepare');
  await key('Escape');
  const fresh = '11111111-eeee-4111-8111-111111111111';
  host.prepare.mockResolvedValueOnce({ ...review, ticket: fresh });
  await key('Enter');
  expect(create().disabled).toBe(false);
  saveQueueStore(enqueuePrompt({}, source.id, 'Queued elsewhere').store);
  await click(create());
  expect(create().disabled).toBe(true);
  expect(host.prepare).toHaveBeenCalledTimes(3);
  expect(host.discard).toHaveBeenLastCalledWith({ ticket: fresh });
  expect(host.confirm).not.toHaveBeenCalled();
  expect(host.legacy).not.toHaveBeenCalled();
  expect(editor().value).toBe(originalDraft);
});

it.each(['owner', 'draft', 'provider', 'metadata', 'approval', 'error'] as const)('prevents a late %s change from routing the selected draft elsewhere', async cause => {
  let finish!: (result: WorkspaceSnapshot) => void;
  let fail!: (error: Error) => void;
  host.confirm.mockReturnValueOnce(new Promise((resolve, reject) => { finish = resolve; fail = reject; }));
  await mount();
  await prepare();
  await click(create());
  if (cause === 'owner') retireOwner();
  if (cause === 'approval') act(() => emit({ type: 'permission_requested', request: {
    id: 'other', action: 'read', session_id: source.id, target: 'other.ts',
  } }));
  if (cause === 'draft') writeOtherDrafts({ ...loadDrafts(), [draftStorageKey(copy.id)]: 'Existing saved draft' });
  await act(async () => {
    if (cause === 'error') fail(new Error('PRIVATE FAILURE'));
    else if (cause === 'metadata') finish({ ...created, session: { ...copy, fork_origin: null } });
    else if (cause === 'provider') finish({ ...created, model_id: 'other' });
    else finish(created);
  });
  expect(host.confirm).toHaveBeenCalledExactlyOnceWith({ ticket });
  expect(host.legacy).not.toHaveBeenCalled();
  expect(editor().value).toBe(originalDraft);
  expect(editor().disabled || editor().readOnly).toBe(false);
  if (cause === 'draft') expect(draftForSessionId(loadDrafts(), copy.id)).toBe('Existing saved draft');
  expect(find('.composer-attachment')).toBeNull();
});

it('protects a staged file against both palette actions and the existing through-turn action', async () => {
  await mount();
  const file = new File(['Unsent file'], 'working.md', { type: 'text/markdown' });
  Object.defineProperty(file, 'arrayBuffer', { value: async () => new TextEncoder().encode('Unsent file').buffer });
  const event = new Event('drop', { bubbles: true, cancelable: true });
  Object.defineProperty(event, 'dataTransfer', { value: { files: [file], types: ['Files'] } });
  await act(async () => { editor().dispatchEvent(event); });
  expect(find('.composer-attachments').textContent).toContain('working.md');
  await commands();
  expect(command().getAttribute('aria-disabled')).toBe('true');
  expect(command('Fork session').getAttribute('aria-disabled')).toBe('true');
  await click(command('Fork session'));
  await key('Escape');
  await frame();
  await act(async () => {
    find('.turn-bubble-text').dispatchEvent(new MouseEvent('contextmenu', {
      bubbles: true, cancelable: true, button: 2,
    }));
  });
  const fork = [...document.querySelectorAll<HTMLElement>('[role="menuitem"]')]
    .find(item => item.textContent?.includes('Fork from here'))!;
  expect(fork).toBeTruthy();
  await click(fork);
  expect(host.legacy).not.toHaveBeenCalled();
  expect(host.prepare).not.toHaveBeenCalled();
  expect(editor().value).toBe(originalDraft);
  expect(find('.composer-attachments').textContent).toContain('working.md');
});

it('keeps the existing whole-session action available for a saved plain draft', async () => {
  await mount();
  await commands();
  await click(command('Fork session'));
  expect(host.legacy).toHaveBeenCalledExactlyOnceWith('fork_session', { sessionId: source.id });
  expect(host.prepare).not.toHaveBeenCalled();
  expect(host.confirm).not.toHaveBeenCalled();
  expect(draftForSessionId(loadDrafts(), source.id)).toBe(originalDraft);
  expect(editor().value).toBe('');
});

it('restores the clicked row, including a first-prompt fork with an empty prefix', async () => {
  host.prepare.mockResolvedValueOnce({ ticket, copied_messages: 0, prompt: first });
  await mount();
  await open('');
  const options = find('.message-nav').querySelectorAll<HTMLElement>('[role=option]');
  expect(options).toHaveLength(3);
  await click(options[2]);
  expect(dialog().textContent).toContain('The new chat starts empty.');
  expect(dialog().textContent).toContain('First message');
  await click(find('.fork-review .button-quiet'));
  expect(selected()).toBe(options[2]);
  expect(host.discard).toHaveBeenCalledExactlyOnceWith({ ticket });
});

it('supports just the full-session review when the saved thread contains no prompts', async () => {
  await mount(snapshot());
  await open('');
  expect(find('.message-nav').textContent).toContain('no reusable prompts');
  expect(find('.message-nav').querySelectorAll('[role=option]')).toHaveLength(1);
});

it('still recognizes a typed /fork as a local whole-session action', async () => {
  await mount();
  fill(editor(), '/fork');
  await key('Enter');
  expect(host.legacy).toHaveBeenCalledExactlyOnceWith('fork_session', { sessionId: source.id });
  expect(host.prepare).not.toHaveBeenCalled();
  expect(editor().value).toBe('');
});

it('leaves a parked draft alone when /fork was chosen directly from the slash list', async () => {
  await mount();
  fill(editor(), '/');
  expect(draftForSessionId(loadDrafts(), source.id)).toBe(originalDraft);
  await click(find('.composer-popup-row[aria-label="/fork"]'));
  expect(host.legacy).toHaveBeenCalledExactlyOnceWith('fork_session', { sessionId: source.id });
  expect(draftForSessionId(loadDrafts(), source.id)).toBe(originalDraft);
  expect(editor().value).toBe('');
});

const neighbor = session({ id: '40000000-1000-4000-8000-100000000003', title: 'Other thread' });
const chats = { ...initial, sessions: [source, neighbor] };
const external = (row: SessionDto): AgentEvent => ({
  type: 'external_prompt', session_id: row.id, workspace_path: chats.workspace_path,
  message_id: '40000000-1000-4000-8000-100000000004', text: 'Started in another window',
});
const chatButton = (row: SessionDto) => find('.session-row[data-session-id="' + row.id + '"]');

it.each(['saved', 'failed', 'conflict', 'running', 'replaced'] as const)(
  'waits for a delayed editor write before copying the exact selected row (%s)', async result => {
    await mount(chats);
    let release!: () => void;
    const gate = new Promise<void>(resolve => { release = resolve; });
    vi.stubGlobal('indexedDB', {});
    const lock = vi.spyOn(revisions, 'withReviewRevision').mockImplementation(async (_signal, run, scope) => {
      expect(scope).toBe('draft');
      await gate;
      if (result === 'failed') throw new Error('PRIVATE FAILURE');
      run({ observed: undefined, advance: () => {} });
    });
    try {
      fill(editor(), 'Just typed');
      await commands();
      await click(command('Fork session'));
      expect(lock).toHaveBeenCalledTimes(1);
      expect(host.legacy).not.toHaveBeenCalled();
      expect(editor().disabled || editor().readOnly).toBe(true);
      if (result === 'replaced') retireOwner();
      if (result === 'running') await act(async () => emit(external(source)));
      if (result === 'conflict') writeOtherDrafts({ ...loadDrafts(), [draftStorageKey(source.id)]: 'Another edit' });
      await act(async () => release());
      expect(editor().disabled || editor().readOnly).toBe(false);
      if (result === 'saved') {
        expect(host.legacy).toHaveBeenCalledExactlyOnceWith('fork_session', { sessionId: source.id });
        expect(draftForSessionId(loadDrafts(), source.id)).toBe('Just typed');
        expect(editor().value).toBe('');
      } else {
        expect(host.legacy).not.toHaveBeenCalled();
        expect(editor().value).toBe('Just typed');
        if (result === 'conflict') expect(draftForSessionId(loadDrafts(), source.id)).toBe('Another edit');
      }
    } finally {
      release();
      lock.mockRestore();
    }
  },
);

it('keeps the editor when the durable draft does not match the visible one', async () => {
  await mount(chats);
  writeOtherDrafts({ ...loadDrafts(), [draftStorageKey(source.id)]: 'Newer text in another window' });
  await commands();
  await click(command('Fork session'));
  expect(host.legacy).not.toHaveBeenCalled();
  expect(editor().value).toBe(originalDraft);
  expect(draftForSessionId(loadDrafts(), source.id)).toBe('Newer text in another window');
});

it('retains a live reply and the source draft when deliberately forking an idle neighbor', async () => {
  let finish!: (result: WorkspaceSnapshot) => void;
  host.legacy.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  await mount({ ...chats, busy: true, running_session_id: source.id, running_session_ids: [source.id] });
  await click(await forkItem(neighbor));
  expect(host.legacy).toHaveBeenCalledExactlyOnceWith('fork_session', { sessionId: neighbor.id });
  const delta = { type: 'text_delta', session_id: source.id, message_id: 'in-flight', delta: 'In progress' } as const;
  expect(find('.composer-status').textContent).toContain('Creating the fork…');
  expect(editor().readOnly || editor().disabled).toBe(true);
  const owned = { ...copy, fork_origin: { ...copy.fork_origin!, session_id: neighbor.id } };
  await act(async () => {
    emit(delta);
    finish({ ...created, session: owned, sessions: [owned, ...chats.sessions],
      running_session_id: source.id, running_session_ids: [source.id] });
  });
  expect(chatButton(owned).classList.contains('is-active')).toBe(true);
  expect(chatButton(source).querySelector('.session-row-running')).toBeTruthy();
  expect(container.textContent).not.toContain(delta.delta);
  await act(async () => emit({ ...delta, delta: ' and still working' }));
  await click(chatButton(source));
  await frame();
  expect(editor().value).toBe(originalDraft);
  expect(find('.md-streaming').textContent).toContain('In progress and still working');
});

it.each(['start', 'finish'] as const)('retains a background %s that races a whole-chat copy', async action => {
  let finish!: (result: WorkspaceSnapshot) => void;
  const status = action === 'finish' ? { running_session_id: neighbor.id, running_session_ids: [neighbor.id] } : {};
  host.legacy.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  await mount({ ...chats, ...status });
  await commands();
  await click(command('Fork session'));
  await act(async () => {
    emit(action === 'start' ? external(neighbor)
      : { type: 'turn_finished', session_id: neighbor.id, steps: 1, reason: 'completed' });
    finish({ ...created, ...status, sessions: [copy, ...chats.sessions] });
  });
  expect(chatButton(copy).classList.contains('is-active')).toBe(true);
  expect(!!chatButton(neighbor).querySelector('.session-row-running')).toBe(action === 'start');
  expect(editor().value).toBe('');
});

async function forkItem(row: SessionDto) {
  await act(async () => {
    chatButton(row).dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, button: 2 }));
  });
  return [...document.querySelectorAll<HTMLButtonElement>('[role=menuitem]')]
    .find(item => item.textContent?.includes('Fork session'))!;
}

it('disables both fork commands for a running display and keeps its row reachable for Stop', async () => {
  await mount({ ...chats, busy: true, running_session_id: source.id, running_session_ids: [source.id] });
  await commands();
  expect(command('Fork session').getAttribute('aria-disabled')).toBe('true');
  expect(command().getAttribute('aria-disabled')).toBe('true');
  await key('Enter');
  await key('Escape');
  const item = await forkItem(source);
  expect(item.disabled).toBe(true);
  expect(document.querySelector('[role=menu]')?.textContent).toContain('Stop turn');
  await click(item);
  expect(host.legacy).not.toHaveBeenCalled();
  expect(host.prepare).not.toHaveBeenCalled();
  expect(editor().value).toBe(originalDraft);
});

it('rechecks the precise background row at click time, including a start before React commits', async () => {
  await mount(chats);
  const item = await forkItem(neighbor);
  expect(item.disabled).toBe(false);
  await act(async () => {
    emit(external(neighbor));
    item.click();
  });
  expect(host.legacy).not.toHaveBeenCalled();
  expect((await forkItem(neighbor)).disabled).toBe(true);
  await key('Escape');
  await commands();
  expect(command('Fork session').getAttribute('aria-disabled')).toBeNull();
  expect(editor().value).toBe(originalDraft);
});

it('requires the palette to reopen if the selected owner changes and returns', async () => {
  await mount(chats);
  await commands();
  const item = command('Fork session');
  retireOwner();
  await click(item);
  expect(host.legacy).not.toHaveBeenCalled();
  expect(editor().value).toBe(originalDraft);
});

it.each(['owner', 'target', 'workspace', 'provenance', 'original'] as const)(
  'does not adopt an invalid or superseded whole-chat fork after a late %s change', async cause => {
    let finish!: (result: WorkspaceSnapshot) => void;
    host.legacy.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
    await mount(chats);
    await click(await forkItem(neighbor));
    expect(host.legacy).toHaveBeenCalledExactlyOnceWith('fork_session', { sessionId: neighbor.id });
    expect(editor().disabled || editor().readOnly).toBe(true);
    if (cause === 'owner') retireOwner();
    if (cause === 'target') act(() => announce({ ...neighbor, created_at: neighbor.created_at + 1 }));
    const ownedCopy = { ...copy, fork_origin: { ...copy.fork_origin!, session_id: neighbor.id } };
    const result = { ...created, session: ownedCopy, sessions: [ownedCopy, ...chats.sessions] };
    await act(async () => {
      if (cause === 'original') finish(chats);
      else if (cause === 'workspace') finish({ ...result, workspace_path: '/somewhere/else' });
      else finish(cause === 'provenance' ? created : result);
    });
    expect(editor().disabled || editor().readOnly).toBe(false);
    expect(editor().value).toBe(originalDraft);
    expect(chatButton(source).classList.contains('is-active')).toBe(true);
  },
);
