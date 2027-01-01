// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent, ComposerCommand, WorkspaceSnapshot } from '../contract';
import { setFieldValue } from '../lib/fieldEdit';
import { saveAccessModes } from '../lib/accessMode';
import { PREFS_STORAGE_KEY } from '../lib/preferences';
import {
  allSessionPrompts, enqueuePrompt, FOLLOWUPS_STORAGE_KEY, loadQueueStore, MAX_QUEUE_ITEMS,
  pauseForDraft, queueForSession, queueStorageKey, saveQueueStore,
} from '../lib/followups';
import { DRAFTS_STORAGE_KEY, draftStorageKey, loadDrafts, loadPromptHistory, saveDrafts } from '../lib/drafts';
import {
  writeOtherDrafts,
  CHILD_SESSION_ID, MESSAGE_ID, MESSAGE_ID_2, SESSION_ID, SESSION_ID_2, assistantMessage, session,
  snapshot, textPart, toolCallPart, toolMessage, toolResultPart, userMessage,
} from './fixtures';

const bridge = vi.hoisted(() => ({
  invoke: vi.fn(), steer: vi.fn(), withdraw: vi.fn(), resolve: vi.fn(), run: vi.fn(), delivered: vi.fn(),
  receive: null as null | ((event: { payload: AgentEvent }) => void),
  question: null as null | ((event: { payload: unknown }) => void),
  register: vi.fn<(name: string) => Promise<void> | undefined>(),
}));
vi.mock('@tauri-apps/api/core', () => bridge);
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, callback: typeof bridge.question) => {
    if (name === 'agent-event') bridge.receive = callback;
    if (name === 'question-asked') bridge.question = callback;
    const wait = bridge.register(name);
    if (wait) await wait;
    return () => {};
  },
}));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));

const run = 'eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee';
const owner = { session_id: SESSION_ID, workspace_path: '/work/demo', created_at: session().created_at };
const accepted = { session_id: SESSION_ID, message_id: MESSAGE_ID_2 };
let displayed: WorkspaceSnapshot;
let commands: ComposerCommand[];
let root: Root;
let host: HTMLElement;
const originalScroll = Element.prototype.scrollIntoView;
const get = (selector: string) => host.querySelector<HTMLElement>(selector)!;
const field = () => get('.composer-input') as HTMLTextAreaElement;
const edit = (text: string) => act(async () => {
  field().focus();
  setFieldValue(field(), text, text.length);
});
const submit = (init: KeyboardEventInit = {}) => act(async () => {
  field().dispatchEvent(new KeyboardEvent('keydown', {
    key: 'Enter', code: 'Enter', cancelable: true, bubbles: true, ...init,
  }));
});
const emit = (payload: AgentEvent) => act(async () => bridge.receive!({ payload }));
const sends = () => bridge.invoke.mock.calls.filter(([name]) =>
  ['send_prompt', 'steer_prompt', 'steer_active_turn', 'steer_session_prompt', 'send_prompt_to_session'].includes(name));
const queued = () => queueForSession(loadQueueStore(), SESSION_ID);
const busy = (overrides: Partial<WorkspaceSnapshot> = {}) => snapshot({
  busy: true, running_session_id: SESSION_ID, running_session_ids: [SESSION_ID],
  steer_turn_id: run, messages: [userMessage(MESSAGE_ID, 'Original request')], ...overrides,
});
const idle = () => snapshot({ steer_turn_id: null });

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  localStorage.clear();
  Element.prototype.scrollIntoView = vi.fn();
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  bridge.receive = null;
  bridge.register.mockReset();
  commands = [];
  bridge.steer.mockReset().mockResolvedValue(accepted);
  bridge.withdraw.mockReset().mockResolvedValue(true);
  bridge.resolve.mockReset().mockResolvedValue(run);
  bridge.delivered.mockReset().mockResolvedValue(null);
  bridge.run.mockReset().mockResolvedValue({ session_id: SESSION_ID, turn_id: run });
  bridge.invoke.mockReset().mockImplementation(async (name: string, args: unknown) => {
    switch (name) {
      case 'get_session_archives': return {};
      case 'bootstrap': return displayed;
      case 'load_session': return displayed;
      case 'steer_active_turn': return bridge.steer(args);
      case 'withdraw_active_steer': return bridge.withdraw(args);
      case 'current_steer_turn': return bridge.resolve(args);
      case 'queued_steer_delivered': return bridge.delivered(args);
      case 'steer_prompt': return accepted;
      case 'send_prompt': return bridge.run(args);
      case 'get_home_overview': return { workspace_path: '/work/demo', sessions: [], projects: [] };
      case 'get_composer_menu': return { files: [], commands, skills: [], mcp_prompts: [] };
      case 'list_empty_sessions':
      case 'list_projects':
      case 'pending_questions':
      case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected host command');
    }
  });
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  Element.prototype.scrollIntoView = originalScroll;
  localStorage.clear();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function mount(source = busy()) {
  displayed = source;
  await act(async () => root.render(createElement(App)));
}

it('targets the exact displayed run and admits one direct steer, preserving a newer composer edit', async () => {
  await mount();
  let finish!: (value: typeof accepted) => void;
  bridge.steer.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  await edit('Original steer');
  await submit();
  await submit();
  expect(sends()).toEqual([['steer_active_turn', { request: { ...owner, turn_id: run, prompt: 'Original steer' } }]]);
  await edit('A later edit');
  await act(async () => finish(accepted));
  expect(field().value).toBe('A later edit');
  expect(host.textContent).toContain('Original steer');
  expect(bridge.resolve).not.toHaveBeenCalled();
  expect(queued()).toEqual([]);
});

it.each(['rejected', 'mismatch', 'invalid', 'null', 'malformed'])('keeps the original text without queue fallback after a %s target', async kind => {
  await mount(busy({ steer_turn_id: kind === 'null' ? null : kind === 'invalid' ? 'bad' : run }));
  if (kind === 'mismatch') bridge.steer.mockResolvedValueOnce({ ...accepted, session_id: SESSION_ID_2 });
  if (kind === 'malformed') bridge.steer.mockResolvedValueOnce({ ...accepted, message_id: '' });
  if (kind === 'rejected') bridge.steer.mockRejectedValueOnce('No turn is running in this session.');
  await edit('Keep my draft');
  await submit();
  expect(sends().map(([name]) => name)).toEqual(['null', 'invalid'].includes(kind) ? [] : ['steer_active_turn']);
  expect(field().value).toBe('Keep my draft');
  expect(queued()).toEqual([]);
  expect(bridge.resolve).not.toHaveBeenCalled();
});

it('uses an accepted local send receipt for the next steer, without resolving an ambient run', async () => {
  await mount(idle());
  await edit('Start a turn');
  await submit();
  expect(bridge.run).toHaveBeenCalledOnce();
  await edit('Follow the receipt');
  await submit();
  expect(bridge.steer).toHaveBeenCalledExactlyOnceWith({ request: {
    ...owner, turn_id: run, prompt: 'Follow the receipt',
  } });
  expect(field().value).toBe('');
  expect(bridge.resolve).not.toHaveBeenCalled();
});

it('recovers an event-started run before submission and ignores later synthetic events in that run', async () => {
  await mount(idle());
  await emit({ type: 'steer_injected', session_id: SESSION_ID, message_id: MESSAGE_ID, text: 'Job started' });
  expect(bridge.resolve).toHaveBeenCalledExactlyOnceWith({ request: owner });
  await emit({ type: 'steer_injected', session_id: SESSION_ID, message_id: SESSION_ID_2, text: 'Job progressed' });
  await edit('Follow that job');
  await submit();
  expect(bridge.steer).toHaveBeenCalledExactlyOnceWith({ request: {
    ...owner, turn_id: run, prompt: 'Follow that job',
  } });
  expect(bridge.resolve).toHaveBeenCalledOnce();
});

it('does not bind a late event recovery to a subsequent turn or refresh its ID on rejection', async () => {
  let finish!: (id: string) => void;
  bridge.resolve.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  await mount(idle());
  await emit({ type: 'steer_injected', session_id: SESSION_ID, message_id: MESSAGE_ID, text: 'Started' });
  expect(bridge.resolve).toHaveBeenCalledOnce();
  displayed = busy({ steer_turn_id: null });
  await emit({ type: 'turn_finished', session_id: SESSION_ID, steps: 1, reason: 'completed' });
  await act(async () => finish(run));
  await edit('Keep the next request');
  await submit();
  expect(sends()).toEqual([]);
  expect(bridge.resolve).toHaveBeenCalledOnce();
  expect(field().value).toBe('Keep the next request');
});

it('keeps the original direct command only for a host without the field', async () => {
  const old = busy();
  delete old.steer_turn_id;
  await mount(old);
  await edit('Legacy prompt');
  await submit();
  expect(sends()).toEqual([['steer_prompt', { prompt: 'Legacy prompt' }]]);
  expect(bridge.resolve).not.toHaveBeenCalled();
});

it('binds a first-turn steer only after the workspace and new owner have been confirmed', async () => {
  bridge.run.mockResolvedValueOnce({
    session_id: SESSION_ID, turn_id: run,
    created_workspace: owner.workspace_path, created_session_at: owner.created_at,
  });
  await mount({ ...idle(), sessions: [], session: null });
  await edit('Create a chat');
  await submit();
  expect(bridge.run).toHaveBeenCalledOnce();
  await edit('Use the same turn');
  await submit();
  expect(bridge.steer).toHaveBeenCalledExactlyOnceWith({ request: {
    ...owner, turn_id: run, prompt: 'Use the same turn',
  } });
  expect(bridge.resolve).not.toHaveBeenCalled();
});

it('does not retarget a submit when the displayed turn ends before command expansion settles', async () => {
  await mount();
  await edit('Left in place');
  displayed = busy({ steer_turn_id: MESSAGE_ID_2 });
  await act(async () => {
    field().dispatchEvent(new KeyboardEvent('keydown', {
      key: 'Enter', code: 'Enter', cancelable: true, bubbles: true,
    }));
    bridge.receive!({ payload: { type: 'turn_finished', session_id: SESSION_ID, steps: 1, reason: 'completed' } });
  });
  expect(sends()).toEqual([]);
  expect(queued()).toEqual([]);
  expect(field().value).toBe('Left in place');
});

const choose = (index: number) => get('[data-queue-index="' + index + '"] [data-queue-steer]') as HTMLButtonElement;
const confirm = () => get('.is-reviewing .button-primary') as HTMLButtonElement;
const take = async (text: string) => {
  await edit(text);
  await submit({ altKey: true });
  expect(field().value).toBe('');
};
const showReview = async (index = 0) => {
  expect(choose(index)).not.toBeNull();
  await act(async () => { choose(index).focus(); choose(index).click(); });
  expect(confirm()).not.toBeNull();
};
const inject = (text: string, id = MESSAGE_ID_2, chat = SESSION_ID) => emit({
  type: 'steer_injected', session_id: chat, message_id: id, text,
});
it.each(['direct', 'queue', 'command', 'sensitive'])(
  'recalls only confirmed plain text after a %s steer', async kind => {
    commands = [{ name: 'inspect', template: 'expanded $ARGUMENTS', hint: null, description: 'Inspect', builtin: false }];
    await mount();
    const question = kind === 'command' ? '/inspect example' : kind === 'sensitive' ? 'token=example' : 'Please test this';
    const prompt = kind === 'command' ? 'expanded example' : question;
    if (kind === 'queue') {
      await take(question);
      await showReview();
      await act(async () => confirm().click());
    } else {
      await edit(question);
      await submit();
    }
    expect(sends()).toEqual([['steer_active_turn', { request: { ...owner, turn_id: run, prompt } }]]);
    expect(loadPromptHistory()).toEqual([]);
    await inject('Changed text');
    expect(loadPromptHistory()).toEqual([]);
    await inject(prompt);
    expect(loadPromptHistory()).toEqual(kind === 'direct' || kind === 'queue' ? [question] : []);
  });

const finishRun = async () => {
  displayed = idle();
  await emit({ type: 'turn_finished', session_id: SESSION_ID, reason: 'completed', steps: 2 });
};

const pendingChat = (sessionId = SESSION_ID) => ({
  kind: 'chat' as const, workspace: owner.workspace_path, sessionId, createdAt: owner.created_at,
});
function restoreQueue(...texts: string[]) {
  let store = loadQueueStore();
  for (const text of texts) store = enqueuePrompt(store, SESSION_ID, text, { target: pendingChat() }).store;
  saveQueueStore(store);
  return queued();
}

const picker = () => get('.queue-picker input') as HTMLInputElement | null;
const pickerKey = (key: string, init: KeyboardEventInit = {}) => act(async () => {
  document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key, ...init }));
});
const searchQueue = async (query = '') => {
  const trigger = get('.followup-queue-search');
  await act(async () => { trigger.focus(); trigger.click(); });
  const input = picker();
  expect(input).toBeTruthy();
  expect(document.activeElement).toBe(input);
  if (query) await act(async () => { setFieldValue(input!, query, query.length); });
  return trigger;
};

it('opens the queue from Commands during live output, restores focus and drops a stale command', async () => {
  await mount();
  await take('First');
  await take('Second');
  await edit('Another draft');
  const commands = async () => {
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', {
        key: 'k', code: 'KeyK', ctrlKey: true, shiftKey: true, bubbles: true, cancelable: true,
      }));
    });
    const input = get('.palette-search-input') as HTMLInputElement;
    const name = 'Search queued prompts';
    await act(async () => { setFieldValue(input, name, name.length); });
    expect(get('.palette-command-row[aria-label="Search queued prompts"]')).toBeTruthy();
  };
  await commands();
  await emit({ type: 'text_delta', session_id: SESSION_ID, message_id: MESSAGE_ID_2, delta: 'Continuing' });
  await pickerKey('Enter', { repeat: true });
  expect(picker()).toBeNull();
  await pickerKey('Enter');
  expect(picker()).toBeTruthy();
  await pickerKey('Escape');
  expect(document.activeElement).toBe(field());
  await commands();
  await act(async () => { window.dispatchEvent(new StorageEvent('storage', { key: FOLLOWUPS_STORAGE_KEY })); });
  await pickerKey('Enter');
  expect(picker()).toBeNull();
  expect(field().value).toBe('Another draft');
  expect(sends()).toEqual([]);
});

it('keeps the exact queued duplicate through refinement, excluding hidden rows and leaving the draft alone', async () => {
  await mount();
  await take('Queued one');
  await take('Queued review 東京');
  await take('token=example');
  await take('Queued review 東京');
  const before = queued();
  await edit('Pending draft');
  await searchQueue('Queued');
  await pickerKey('ArrowDown');
  await pickerKey('ArrowDown');
  const selected = get('.queue-picker [aria-selected=true]');
  expect(selected.textContent).toContain('#4');
  await act(async () => { setFieldValue(picker()!, 'Queued review', 13); });
  expect(get('.queue-picker [aria-selected=true]')).toBe(selected);
  expect(selected.id).toBe(picker()!.getAttribute('aria-activedescendant'));
  expect(get('.queue-picker').textContent).not.toContain('token=example');
  await pickerKey('Enter', { shiftKey: true });
  expect(get('.followup-queue-edit-input').closest('[data-queue-item]')?.getAttribute('data-queue-item'))
    .toBe(before[3]!.id);
  expect(confirm()).toBeNull();
  expect(field().value).toBe('Pending draft');
  expect(queued()).toEqual(before);
  expect(sends()).toEqual([]);
});

it('refines a queued review without activating a replacement after storage reorder', async () => {
  await mount();
  await take('Review item one');
  await take('Review item two');
  await searchQueue('review');
  await pickerKey('ArrowDown');
  await act(async () => { setFieldValue(picker()!, 'Review item', 11); });
  expect(get('.queue-picker [aria-selected=true]').textContent).toContain('two');
  const updated = queued().reverse();
  expect(saveQueueStore({ ...loadQueueStore(), [queueStorageKey(SESSION_ID)]: updated })).toBe(true);
  await pickerKey('Enter');
  expect(queued()).toEqual(updated);
  expect(confirm()).toBeNull();
  expect(get('.followup-queue-edit-input')).toBeNull();
  expect(sends()).toEqual([]);
});

it('rejects hidden activation and a changed stored row before steering', async () => {
  await mount();
  await take('First');
  await take('Second');
  await searchQueue();
  const list = get('.queue-picker [role=listbox]');
  const first = get('.queue-picker [role=option]');
  first.getBoundingClientRect = () => new DOMRect(0, -28, 100, 28);
  await act(async () => { list.dispatchEvent(new Event('scroll')); });
  expect(picker()!.hasAttribute('aria-activedescendant')).toBe(false);
  await pickerKey('Enter');
  await act(async () => first.click());
  expect(confirm()).toBeNull();
  await pickerKey('ArrowDown');
  expect(get('.queue-picker [aria-selected=true]').textContent).toContain('Second');
  const store = loadQueueStore();
  expect(saveQueueStore({ ...store, [queueStorageKey(SESSION_ID)]: [...queued()].reverse() })).toBe(true);
  expect(queued().map(row => row.text)).toEqual(['Second', 'First']);
  await pickerKey('Enter');
  expect(confirm()).toBeNull();
  expect(get('.followup-queue-edit-input')).toBeNull();
  expect(queued().map(row => row.text)).toEqual(['Second', 'First']);
  expect(sends()).toEqual([]);
});

it('requires a separate preview press after a saved queue change, leaving the draft and rows intact', async () => {
  await mount();
  await take('First');
  await take('Second');
  const before = queued();
  await edit('My separate draft');
  field().setSelectionRange(2, 7, 'backward');
  const label = get('[data-queue-index="1"] [data-queue-text]');
  const dispatch = (type: string) => {
    const event = new MouseEvent(type, { bubbles: true, cancelable: true, detail: 1 });
    Object.defineProperties(event, { pointerId: { value: 2 }, isPrimary: { value: true } });
    label.dispatchEvent(event);
  };
  await act(async () => dispatch('pointerdown'));
  await act(async () => { window.dispatchEvent(new StorageEvent('storage', { key: FOLLOWUPS_STORAGE_KEY })); });
  await act(async () => { dispatch('pointerup'); dispatch('click'); });
  expect(queueText()).toBeNull();
  expect(document.activeElement).toBe(field());
  await act(async () => { dispatch('pointerdown'); dispatch('pointerup'); dispatch('click'); });
  expect(document.activeElement).toBe(queueText());
  expect(queueText().value).toBe('Second');
  await pickerKey('Escape');
  expect(document.activeElement).toBe(get('[data-queue-index="1"] [data-queue-edit]'));
  expect(field().value).toBe('My separate draft');
  expect([field().selectionStart, field().selectionEnd, field().selectionDirection]).toEqual([2, 7, 'backward']);
  expect(queued()).toEqual(before);
  expect(sends()).toEqual([]);
});

it('keeps the selected draft on queue presses and reorders, but focuses a requested review', async () => {
  await mount();
  await take('First');
  await take('Second');
  const press = (button: HTMLElement) => {
    const event = new MouseEvent('mousedown', { bubbles: true, cancelable: true });
    act(() => { button.dispatchEvent(event); });
    return event.defaultPrevented;
  };
  choose(0).focus();
  expect(press(get('.followup-queue-edit'))).toBe(false);
  await edit('Hello world');
  const draft = field();
  draft.setSelectionRange(2, 7, 'backward');
  for (const action of ['move-down', 'move-up', 'edit', 'steer']) {
    const button = get('.followup-queue-' + action + ':enabled');
    expect(press(button), action).toBe(true);
    if (action.startsWith('move-')) await act(async () => button.click());
    expect(queued().map(item => item.text)).toEqual(action === 'move-down' ? ['Second', 'First'] : ['First', 'Second']);
    expect(confirm()).toBeNull();
    expect(document.activeElement).toBe(draft);
    expect([draft.selectionStart, draft.selectionEnd, draft.selectionDirection]).toEqual([2, 7, 'backward']);
  }
  await act(async () => choose(0).click());
  expect(document.activeElement).toBe(get('.followup-steer-preview'));
  expect(field().value).toBe('Hello world');
  expect(sends()).toEqual([]);
});

it('reviews the matching live row beyond a clipped prefix and sends only on separate confirmation', async () => {
  await mount();
  const prefix = 'Repeated introduction. '.repeat(24);
  await take(prefix + 'first');
  const question = prefix + '今日 Selected change';
  await take(question);
  await take(prefix + 'last');
  const queue = queued();
  await edit('Working on another draft');
  await searchQueue('selected');
  expect(get('.queue-picker mark').textContent).toBe('Selected');
  expect(get('.queue-picker [role=option]').textContent).toContain('#2');
  for (const extra of [{ repeat: true }, { isComposing: true }, { keyCode: 229 }, { ctrlKey: true }]) {
    await pickerKey('Enter', extra);
    expect(picker()).toBeTruthy();
    expect(confirm()).toBeNull();
  }
  await pickerKey('Enter');
  expect(picker()).toBeNull();
  const preview = get('.followup-steer-preview');
  expect(document.activeElement).toBe(preview);
  expect(preview.textContent).toBe(question);
  await pickerKey('Enter', { repeat: true });
  expect(queued()).toEqual(queue);
  expect(sends()).toEqual([]);
  expect(field().value).toBe('Working on another draft');
  await act(async () => confirm().click());
  expect(sends()).toEqual([['steer_active_turn', { request: { ...owner, turn_id: run, prompt: question } }]]);
});

it('edits without sending, including held Enter and masked command or sensitive rows', async () => {
  commands = [{ name: 'inspect', template: 'Expanded $ARGUMENTS', hint: null, description: 'Inspect', builtin: false }];
  await mount();
  await take('Top');
  await take('token=sample');
  await take('/inspect hidden');
  await take('Bottom');
  const before = queued();
  const trigger = await searchQueue();
  expect(get('.queue-picker').textContent).toContain('2 excluded from search');
  expect(get('.queue-picker').textContent).not.toMatch(/token|sample|inspect|Expanded|hidden/i);
  await pickerKey('Escape');
  expect(document.activeElement).toBe(trigger);
  await searchQueue();
  await pickerKey('ArrowDown');
  await pickerKey('Enter', { shiftKey: true });
  const editor = get('.followup-queue-edit-input') as HTMLTextAreaElement;
  expect(editor.value).toBe('Bottom');
  expect(document.activeElement).toBe(editor);
  await pickerKey('Enter', { repeat: true });
  expect(document.activeElement).toBe(editor);
  await pickerKey('Escape');
  expect(queued()).toEqual(before);
  expect(sends()).toEqual([]);
});

it('keeps a restored prompt paused and opens only its editor, including a zero-match query', async () => {
  const before = restoreQueue('Plain restored', 'Inspect restored');
  await mount(idle());
  await searchQueue('not present');
  expect(get('.queue-picker').textContent).toContain('No matching');
  await pickerKey('Enter');
  await act(async () => { setFieldValue(picker()!, 'inspect', 7); });
  const result = get('.queue-picker [role=option]');
  expect(result.textContent).toContain('Edit');
  await act(async () => result.click());
  expect((get('.followup-queue-edit-input') as HTMLTextAreaElement).value).toBe('Inspect restored');
  await pickerKey('Escape');
  expect(queued()).toEqual(before);
  expect(sends()).toEqual([]);
});

it.each(['storage', 'cancel', 'approval'] as const)('retires an open queue search on %s', async reason => {
  await mount();
  await take('Original prompt');
  await take('Second prompt');
  const saved = queued();
  await searchQueue('second');
  const original = get('.queue-picker [role=option]');
  if (reason === 'storage') {
    await act(async () => { window.dispatchEvent(new StorageEvent('storage', { key: FOLLOWUPS_STORAGE_KEY })); });
  } else if (reason === 'cancel') {
    displayed = idle();
    await emit({ type: 'turn_finished', session_id: SESSION_ID, reason: 'cancelled', steps: 1 });
  } else {
    await emit({ type: 'permission_requested', request: {
      id: MESSAGE_ID_2, action: 'read', session_id: SESSION_ID, target: 'src/file.ts',
    } });
  }
  expect(picker()).toBeNull();
  await act(async () => original.click());
  expect(sends()).toEqual([]);
  expect(queued()).toEqual(saved);
  expect(confirm()).toBeNull();
  expect(get('.followup-queue-edit-input')).toBeNull();
});

it('reviews the first queued prompt from empty Enter only after opting in and needs a separate confirmation', async () => {
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ reviewQueuedOnEnter: true }));
  await mount();
  const first = 'Review only\n' + 'long text '.repeat(48) + 'tail';
  await take(first);
  await take('Also queued');
  const before = queued();
  expect(document.activeElement).toBe(field());
  expect(field().title).toContain('Enter reviews the first queued prompt');
  await submit();
  const prompt = get('[aria-label="Full queued prompt 1"]');
  expect(prompt?.textContent).toBe(first);
  expect(document.activeElement).toBe(prompt);
  expect(queued()).toEqual(before);
  expect(sends()).toEqual([]);
  await act(async () => {
    for (const repeat of [true, false]) prompt.dispatchEvent(new KeyboardEvent('keydown', {
      key: 'Enter', code: 'Enter', repeat, bubbles: true, cancelable: true,
    }));
  });
  expect(sends()).toEqual([]);
  await act(async () => { const button = confirm(); button.click(); button.click(); });
  expect(sends()).toEqual([['steer_active_turn', { request: { ...owner, turn_id: run, prompt: first } }]]);
  expect(queued()).toEqual(before);
  await inject(first);
  expect(queued()).toEqual([before[1]]);
});
it('keeps the empty composer inert by default, with the ordinary queue control available', async () => {
  await mount();
  await take('Use the queue controls');
  await submit();
  expect(confirm()).toBeNull();
  expect(document.activeElement).toBe(field());
  expect(sends()).toEqual([]);
  await showReview();
  expect(get('.followup-steer-preview').textContent).toBe('Use the queue controls');
});

it('never borrows Enter from an unbound composer or another shortcut', async () => {
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
    reviewQueuedOnEnter: true, keymapOverrides: { composerSend: ['F2'] },
  }));
  await mount();
  await take('Still waiting');
  await submit();
  await submit({ code: 'F2', key: 'F2' });
  expect(confirm()).toBeNull();
  expect(sends()).toEqual([]);
});

it('requires an empty visible editor with a fresh unmodified key and lets Escape return to it', async () => {
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ reviewQueuedOnEnter: true }));
  await mount();
  await take('Still waiting');
  for (const key of [
    { repeat: true }, { isComposing: true }, { altKey: true }, { ctrlKey: true }, { metaKey: true },
    { shiftKey: true }, { code: 'KeyY' }, { code: '' },
  ]) {
    await submit(key);
    expect(confirm()).toBeNull();
  }
  await edit('  ');
  await submit();
  expect(confirm()).toBeNull();
  await edit('');
  field().value = 'DOM changed before edit reached React';
  await submit();
  expect(confirm()).toBeNull();
  field().value = '';
  field().setAttribute('inert', '');
  await submit();
  expect(confirm()).toBeNull();
  field().removeAttribute('inert');
  field().blur();
  await submit();
  expect(confirm()).toBeNull();
  field().focus();
  await submit();
  expect(document.activeElement).toBe(get('.followup-steer-preview'));
  await act(async () => {
    document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
  });
  expect(confirm()).toBeNull();
  expect(document.activeElement).toBe(field());
  expect(sends()).toEqual([]);
  expect(queued().map(row => row.text)).toEqual(['Still waiting']);
});

it('never skips an ineligible first prompt for another queued item', async () => {
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ reviewQueuedOnEnter: true }));
  restoreQueue('Restored prompt');
  await mount();
  await take('Second, newly typed');
  expect(choose(0)).toBeNull();
  expect(choose(1)).not.toBeNull();
  expect(field().title).not.toContain('Enter reviews');
  await submit();
  expect(confirm()).toBeNull();
  expect(sends()).toEqual([]);
  expect(queued().map(row => row.text)).toEqual(['Restored prompt', 'Second, newly typed']);
});

it('refuses a covered or hidden editor and keeps a held confirmation from reaching a new review', async () => {
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ reviewQueuedOnEnter: true }));
  await mount();
  await take('Needs a fresh review');
  const hidden = vi.spyOn(document, 'hidden', 'get').mockReturnValue(true);
  await submit();
  expect(confirm()).toBeNull();
  hidden.mockRestore();
  const cover = document.createElement('section');
  cover.setAttribute('aria-modal', 'true');
  host.append(cover);
  await submit();
  expect(confirm()).toBeNull();
  cover.remove();
  await submit();
  const first = confirm();
  const press = (button: HTMLButtonElement, repeat: boolean) => act(async () => {
    button.focus();
    const down = new KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', repeat, cancelable: true, bubbles: true });
    if (button.dispatchEvent(down)) button.click();
  });
  await click(get('.is-reviewing .button-quiet'));
  expect(confirm()).toBeNull();
  expect(first.isConnected).toBe(false);
  expect(document.activeElement).toBe(field());
  await submit();
  expect(confirm()).not.toBe(first);
  await press(first, false);
  await press(confirm(), true);
  expect(sends()).toEqual([]);
  await press(confirm(), false);
  expect(sends().map(([name]) => name)).toEqual(['steer_active_turn']);
});

it.each(['open', 'confirm'])('revalidates the saved queue before %s for an empty Enter review', async (phase) => {
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ reviewQueuedOnEnter: true }));
  await mount();
  await take('Exact prompt');
  if (phase === 'confirm') await submit();
  const changed = localStorage.getItem(FOLLOWUPS_STORAGE_KEY)!.replace('Exact prompt', 'Different');
  localStorage.setItem(FOLLOWUPS_STORAGE_KEY, changed);
  if (phase === 'confirm') await click(confirm());
  else await submit();
  expect(sends()).toEqual([]);
  expect(localStorage.getItem(FOLLOWUPS_STORAGE_KEY)).toBe(changed);
  expect(confirm()).toBeNull();
});

it('keeps queue mode for text and stops an old empty-Enter review from acting in another chat', async () => {
  const other = session({ id: SESSION_ID_2, title: 'Other chat' });
  const sessions = [session(), other];
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
    reviewQueuedOnEnter: true, followUpBehavior: 'queue',
    openTabs: [{ id: 'First', sessionId: SESSION_ID }, { id: 'Second', sessionId: SESSION_ID_2 }],
    activeTabId: 'First',
  }));
  await mount(busy({ sessions }));
  await edit('Text uses regular queue mode');
  await submit();
  expect(field().value).toBe('');
  expect(confirm()).toBeNull();
  await submit();
  const old = confirm();
  expect(old).not.toBeNull();
  displayed = busy({ sessions, session: other, messages: [], steer_turn_id: null });
  await act(async () => get('[role=tab][data-tab-id="Second"]').click());
  await edit('New draft');
  await act(async () => old.click());
  expect(sends()).toEqual([]);
  expect(field().value).toBe('New draft');
  expect(queued().map(row => row.text)).toEqual(['Text uses regular queue mode']);
});

it('does not reopen a queue review during active delivery or after the turn ends', async () => {
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ reviewQueuedOnEnter: true }));
  await mount();
  await take('First');
  await take('Second');
  await submit();
  let finish!: (result: typeof accepted) => void;
  bridge.steer.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  await click(confirm());
  field().focus();
  await submit();
  expect(confirm()).toBeNull();
  expect(field().title).not.toContain('Enter reviews');
  await act(async () => finish(accepted));
  await inject('First');
  await submit();
  const old = confirm();
  expect(get('.followup-steer-preview').textContent).toBe('Second');
  await finishRun();
  await click(old);
  await submit();
  expect(confirm()).toBeNull();
  expect(queued().map(row => row.text)).toEqual(['Second']);
  expect(sends().map(([name]) => name)).toEqual(['steer_active_turn']);
});

const sendNext = () => click(get('[aria-label="Send next queued prompt"]'));

it.each(['idle', 'other', 'inconsistent'])('does not let an %s display drain on an unowned finish', async state => {
  const rows = restoreQueue('Waiting for a real turn');
  const source = state === 'idle' ? idle() : busy({
    busy: state === 'inconsistent', running_session_ids: [SESSION_ID_2], running_session_id: SESSION_ID_2,
  });
  await mount(source);
  await finishRun();
  await finishRun();
  expect(sends()).toEqual([]);
  expect(queued()).toEqual(rows);
  await sendNext();
  expect(sends()).toEqual([['send_prompt', { prompt: rows[0].text, queueTarget: pendingChat() }]]);
  expect(queued()).toEqual([]);
});

it.each(['manual', 'automatic', 'restart'])('pauses a refused %s attempt until explicitly resumed', async how => {
  const rows = restoreQueue('Refused first', 'Next remains queued');
  bridge.run.mockRejectedValueOnce('A denied attempt');
  await mount(how === 'manual' ? idle() : busy());
  if (how === 'manual') await sendNext();
  else await finishRun();
  expect(get('.followup-queue-note').textContent).toBe('Queue paused');
  expect(get('.turn-bubble-text')).toBeNull();
  const attempt = ['send_prompt', { prompt: rows[0].text, queueTarget: pendingChat() }];
  await finishRun();
  if (how === 'restart') {
    act(() => root.unmount());
    root = createRoot(host);
    await mount(idle());
    expect(get('.followup-queue-note').textContent).toBe('Queue paused');
  }
  await emit({ type: 'steer_injected', session_id: SESSION_ID, message_id: MESSAGE_ID, text: 'Other run' });
  await finishRun();
  expect(sends()).toEqual([attempt]);
  expect(queued()).toEqual([pauseForDraft(rows[0]), rows[1]]);
  expect(queued()[0].heldOnRestore).toBe(true);
  await sendNext();
  expect(sends()).toEqual([attempt, attempt]);
  expect(queued()).toEqual([rows[1]]);
  await finishRun();
  expect(sends()).toEqual([attempt, attempt, ['send_prompt', { prompt: rows[1].text, queueTarget: pendingChat() }]]);
  expect(queued()).toEqual([]);
});

it('sends the displayed run’s exact head once and retires stale removal actions during admission', async () => {
  const rows = restoreQueue('Visible turn follow-up', 'Wait for the next turn');
  let accept!: (result: { session_id: string; turn_id: string }) => void;
  bridge.run.mockReturnValueOnce(new Promise(resolve => { accept = resolve; }));
  await mount();
  const remove = get('[aria-label="Remove queued prompt 1"]');
  await finishRun();
  await click(remove);
  await finishRun();
  expect(allSessionPrompts(loadQueueStore(), SESSION_ID)[0].delivery?.destination).toEqual(pendingChat());
  await act(async () => accept({ session_id: SESSION_ID, turn_id: run }));
  // An unowned finish must not have armed a drain on the next resync.
  await act(async () => { await new Promise<void>(resolve => window.setTimeout(resolve, 0)); });
  await click(remove);
  expect(sends()).toEqual([['send_prompt', { prompt: rows[0].text, queueTarget: pendingChat() }]]);
  expect(queued()).toEqual([rows[1]]);
});

it('drains an early finish only after the first send adopts its verified chat', async () => {
  let accept!: () => void;
  bridge.run.mockReturnValueOnce(new Promise(resolve => {
    accept = () => resolve({
      session_id: SESSION_ID, turn_id: run,
      created_workspace: owner.workspace_path, created_session_at: owner.created_at,
    });
  }));
  await mount({ ...idle(), session: null, sessions: [] });
  await edit('Create this chat');
  await submit();
  await take('After adoption');
  await finishRun();
  expect(sends()).toHaveLength(1);
  expect(queued()).toEqual([]);
  await act(async () => accept());
  await act(async () => { await new Promise<void>(resolve => window.setTimeout(resolve, 0)); });
  expect(sends()).toHaveLength(2);
  expect(sends()[1]).toEqual(['send_prompt', { prompt: 'After adoption', queueTarget: pendingChat() }]);
  expect(queued()).toEqual([]);
});

it('keeps a partially streamed second step when a different running chat finishes', async () => {
  const sessions = [session(), session({ id: SESSION_ID_2, title: 'Second chat' })];
  const messages = [
    userMessage(MESSAGE_ID, 'Check this'),
    assistantMessage(MESSAGE_ID_2, [textPart('First step'), toolCallPart('r', 'read', { path: 'a.ts' })]),
    toolMessage('cccccccc-cccc-4ccc-8ccc-cccccccccccc', [toolResultPart('r', 'read', 'Result')]),
  ];
  const message_id = 'dddddddd-dddd-4ddd-8ddd-dddddddddddd';
  const stream = async (delta: string) => {
    await emit({ type: 'text_delta', session_id: SESSION_ID, message_id, delta });
    // Flush the coalescer deterministically, even on a throttled host.
    await emit({ type: 'session_updated', session_id: SESSION_ID, updated_at: session().updated_at });
  };
  await mount(busy({ sessions, messages, running_session_ids: [SESSION_ID, SESSION_ID_2] }));
  await edit('Unsent draft');
  await emit({ type: 'text_delta', session_id: SESSION_ID_2, message_id, delta: 'Private second chat' });
  await stream('Visible prefix');
  expect(host.textContent).toContain('Visible prefix');
  displayed = busy({ sessions, messages });
  await emit({ type: 'turn_finished', session_id: SESSION_ID_2, reason: 'completed', steps: 1 });
  expect(bridge.invoke.mock.calls.filter(([name]) => name === 'bootstrap')).toHaveLength(2);
  expect(host.textContent).toContain('Visible prefix');
  await stream(' plus suffix');
  expect(host.textContent?.match(/Visible prefix plus suffix/g)).toHaveLength(1);
  expect(host.textContent?.match(/First step/g)).toHaveLength(1);
  expect(host.textContent).not.toContain('Private second chat');
  expect(field().value).toBe('Unsent draft');
  expect(sends()).toHaveLength(0);
});

it('drains only the genuine hidden owner when the displayed chat has a restored queue too', async () => {
  const visible = restoreQueue('Visible and idle');
  const target = pendingChat(SESSION_ID_2);
  const other = session({ id: SESSION_ID_2, title: 'Hidden' });
  const sessions = [session(), other];
  saveQueueStore(enqueuePrompt(loadQueueStore(), SESSION_ID_2, 'Hidden follow-up', { target }).store);
  const invoke = bridge.invoke.getMockImplementation()!;
  bridge.invoke.mockImplementation(async (name, args) => name === 'send_prompt_to_session'
    ? { session_id: SESSION_ID_2, turn_id: run } : invoke(name, args));
  await mount(snapshot({ sessions, running_session_id: SESSION_ID_2, running_session_ids: [SESSION_ID_2] }));
  displayed = snapshot({ sessions });
  await emit({ type: 'turn_finished', session_id: SESSION_ID_2, reason: 'completed', steps: 2 });
  await finishRun();
  expect(sends()).toHaveLength(1);
  expect(sends()[0]).toMatchObject(['send_prompt_to_session', {
    sessionId: SESSION_ID_2, prompt: 'Hidden follow-up', queueTarget: target,
  }]);
  expect(queued()).toEqual(visible);
  expect(queueForSession(loadQueueStore(), SESSION_ID_2)).toEqual([]);
});

it.each(['pending', 'refused', 'accepted'])('holds only the worker owner’s queue when Stop is %s at completion', async status => {
  const visible = restoreQueue('Visible follow-up');
  const target = pendingChat(SESSION_ID_2);
  const sessions = [session(), session({ id: SESSION_ID_2, title: 'Hidden' }),
    session({ id: CHILD_SESSION_ID, parent_id: SESSION_ID_2, title: 'Worker' })];
  saveQueueStore(enqueuePrompt(loadQueueStore(), SESSION_ID_2, 'Hidden follow-up', { target }).store);
  const hidden = queueForSession(loadQueueStore(), SESSION_ID_2);
  const request = {
    id: 'request', call_id: 'call', session_id: CHILD_SESSION_ID, name: 'DEMO', scope: 'project', created_at: 1,
  };
  let waiting = true;
  let release!: (ok: boolean) => void;
  const stop = new Promise<boolean>(resolve => { release = resolve; });
  const invoke = bridge.invoke.getMockImplementation()!;
  bridge.invoke.mockImplementation(async (name, args) => {
    if (name === 'pending_secret_requests') return waiting ? [request] : [];
    if (name === 'send_prompt_to_session') return { session_id: SESSION_ID_2, turn_id: run };
    if (name === 'stop_session_turn') {
      if (status === 'refused') throw new Error('Stop declined');
      return status === 'pending' ? stop : true;
    }
    return invoke(name, args);
  });
  await mount(busy({ sessions, running_session_ids: [SESSION_ID, SESSION_ID_2] }));
  await act(async () => get('.secret-prompt-cancel').click());
  expect(bridge.invoke.mock.calls.filter(([cmd]) => cmd === 'stop_session_turn')).toEqual([
    ['stop_session_turn', { sessionId: SESSION_ID_2 }],
  ]);
  waiting = false;
  displayed = busy({ sessions });
  await emit({ type: 'turn_finished', session_id: SESSION_ID_2, reason: 'completed', steps: 2 });
  await act(async () => release(true));
  expect(sends()).toEqual([]);
  expect(queued()).toEqual(visible);
  await finishRun();
  expect(sends()).toEqual([['send_prompt', { prompt: 'Visible follow-up', queueTarget: pendingChat() }]]);
  expect(queueForSession(loadQueueStore(), SESSION_ID_2)).toEqual(hidden);
  expect(queued()).toEqual([]);
});

const recovery = [
  { event: 'question-asked', command: 'pending_questions', visible: '.question-dock',
    body: { questions: [{ header: 'Choose', question: 'Proceed?', custom: false, multiple: false,
      options: [{ label: 'Continue' }, { label: 'Decline' }] }] } },
  { event: 'secret-requested', command: 'pending_secret_requests', visible: '.secret-prompt-cancel',
    body: { name: 'SAMPLE_METADATA', scope: 'project' } },
];

it.each(recovery)('recovers $event after its resolution listener, independently of the other queue', async row => {
  let release!: () => void;
  let live = true;
  const registered = new Promise<void>(resolve => { release = resolve; });
  bridge.register.mockImplementation(event => event === row.event ? registered : undefined);
  const request = { ...row.body, id: 'request', call_id: 'call', session_id: SESSION_ID, created_at: 1 };
  const invoke = bridge.invoke.getMockImplementation()!;
  bridge.invoke.mockImplementation(async (name, args) =>
    name === row.command ? (live ? [request] : []) : invoke(name, args));
  await mount();
  const reads = () => bridge.invoke.mock.calls.map(([name]) => name).filter(name => name.startsWith('pending_'));
  expect(host.querySelector('.composer-input')).toBeTruthy();
  expect(reads()).toEqual(recovery.filter(other => other !== row).map(other => other.command));
  // The host withdrew the request before subscription to its resolution completed.
  live = false;
  await act(async () => release());
  expect(reads()).toHaveLength(2);
  expect(reads().at(-1)).toBe(row.command);
  expect(host.querySelector(row.visible)).toBeNull();
  expect(bridge.invoke.mock.calls.filter(([name]) => /reply|answer|set_secret|skip_/.test(name))).toEqual([]);
});

it.each(recovery)('retains queue recovery if the $event subscription fails', async row => {
  bridge.register.mockImplementation(event =>
    event === row.event ? Promise.reject(new Error('Listener unavailable')) : undefined);
  const request = { ...row.body, id: 'request', call_id: 'call', session_id: SESSION_ID, created_at: 1 };
  const invoke = bridge.invoke.getMockImplementation()!;
  bridge.invoke.mockImplementation(async (name, args) => name === row.command ? [request] : invoke(name, args));
  await mount();
  expect(bridge.invoke.mock.calls.filter(([name]) => name === row.command)).toHaveLength(1);
  expect(host.querySelector(row.visible)).toBeTruthy();
});

it('drops pending queue recovery when a starting window unmounts before listeners finish', async () => {
  let release!: () => void;
  const registered = new Promise<void>(resolve => { release = resolve; });
  bridge.register.mockImplementation(event => recovery.some(row => row.event === event) ? registered : undefined);
  await mount();
  await act(async () => root.render(null));
  await act(async () => release());
  expect(bridge.invoke.mock.calls.filter(([name]) => name.startsWith('pending_'))).toEqual([]);
});

async function mountQuestion(session_id: string, mcp = false, running = [SESSION_ID, SESSION_ID_2]) {
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  const sessions = [session(), session({ id: SESSION_ID_2, title: 'Other' }),
    session({ id: CHILD_SESSION_ID, parent_id: SESSION_ID_2, title: 'Worker' }),
    session({ id: nestedSession, parent_id: CHILD_SESSION_ID, title: 'Nested' })];
  const question = {
    id: 'request', session_id, call_id: 'call', created_at: 1,
    questions: [{
      header: 'Choose', question: 'Continue?', custom: false, multiple: false,
      options: [{ label: 'Decline' }, { label: mcp ? 'Send to Demo' : 'Continue' }],
    }],
    ...(mcp ? { mcp: { server: 'Demo', tool: 'sample.tool', transport: 'streamable_http' } } : {}),
  };
  const invoke = bridge.invoke.getMockImplementation()!;
  bridge.invoke.mockImplementation(async (name, args) => {
    if (name === 'pending_questions') return [question];
    if (name === 'stop_session_turn') return true;
    return invoke(name, args);
  });
  await mount(busy({ sessions, running_session_ids: running }));
  return question;
}

it.each([true, false])('scopes Back to the current question only when still bound (default %s)', async bound => {
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  if (!bound) localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ keymapOverrides: { goBack: [] } }));
  const invoke = bridge.invoke.getMockImplementation()!;
  bridge.invoke.mockImplementation(async (name, args) => {
    if (name === 'pending_questions') return [{
      id: 'several', session_id: SESSION_ID, call_id: 'ask', created_at: 1,
      questions: ['First?', 'Second?'].map(question => ({
        question, custom: false, multiple: false, options: [{ label: 'Yes' }, { label: 'No' }],
      })),
    }];
    return invoke(name, args);
  });
  await mount();
  const pane = () => get('.question-dock [role="tabpanel"]:not([hidden])');
  await act(async () => {
    pane().querySelector('input')!.click();
  });
  await act(async () => get('.question-next').click());
  expect(pane().textContent).toContain('Second?');
  expect(get('.question-back').hasAttribute('aria-keyshortcuts')).toBe(bound);
  await act(async () => {
    const input = pane().querySelector('input')!;
    input.focus();
    input.dispatchEvent(new KeyboardEvent('keydown', {
      key: '[', code: 'BracketLeft', ctrlKey: true, cancelable: true, bubbles: true,
    }));
  });
  expect(pane().textContent).toContain(bound ? 'First?' : 'Second?');
  expect(questionActions()).toEqual([]);
  expect(bridge.invoke.mock.calls.some(([name]) => name === 'load_session')).toBe(false);
});

const questionActions = () => bridge.invoke.mock.calls.filter(([name]) =>
  ['answer_question', 'skip_question', 'stop_session_turn', 'cancel_turn'].includes(name));

it.each([
  [SESSION_ID, SESSION_ID, 'mcp'],
  [SESSION_ID_2, SESSION_ID_2, 'button'],
  [CHILD_SESSION_ID, SESSION_ID_2, 'keyboard'],
])('stops only the owner of the question from %s', async (source, owner, action) => {
  await mountQuestion(source, action === 'mcp');
  const option = get('.question-dock input');
  const stop = get('.question-stop');
  expect(stop.getAttribute('aria-keyshortcuts')).toBe('Control+G');
  const press = (init: KeyboardEventInit = {}) => option.dispatchEvent(new KeyboardEvent('keydown', {
    key: 'g', ctrlKey: true, bubbles: true, cancelable: true, ...init,
  }));
  await act(async () => {
    option.focus();
    press({ isComposing: true });
    press({ repeat: true });
    stop.dispatchEvent(new MouseEvent('click', { bubbles: true, shiftKey: true }));
    for (const init of [{ key: 'Enter', repeat: true }, { key: ' ', isComposing: true }]) {
      expect(stop.dispatchEvent(new KeyboardEvent('keydown', { ...init, bubbles: true, cancelable: true }))).toBe(false);
    }
  });
  expect(questionActions()).toEqual([]);
  await act(async () => {
    if (action === 'button') stop.click();
    else press();
    stop.click();
    get('.question-skip').click();
  });
  expect(questionActions()).toEqual([['stop_session_turn', { sessionId: owner }]]);
  if (action === 'mcp') {
    // Cancelling retires the active launch. Even the entered fields must
    // be shielded until the same host receipt can be verified again.
    expect(get('.mcp-form-notice')).not.toBeNull();
    expect(get('.question-dock')).toBeNull();
  } else {
    expect(get('.question-dock').getAttribute('aria-busy')).toBe('true');
    expect(get('.question-submit')).toHaveProperty('disabled', true);
  }
  expect(sends()).toEqual([]);
});

it('never falls back to the active run when a question owner is unknown', async () => {
  await mountQuestion('unknown');
  expect(get('.question-stop')).toBeNull();
  const option = get('.question-dock input');
  await act(async () => {
    option.focus();
    option.dispatchEvent(new KeyboardEvent('keydown', { key: 'g', ctrlKey: true, bubbles: true }));
  });
  expect(questionActions()).toEqual([]);
});

it('rejects the old Stop button when its question owner is retired before React commits', async () => {
  await mountQuestion(CHILD_SESSION_ID);
  const stop = get('.question-stop');
  const option = get('.question-dock input');
  displayed = busy();
  await act(async () => {
    option.focus();
    bridge.receive!({ payload: { type: 'turn_finished', session_id: SESSION_ID_2, reason: 'completed', steps: 2 } });
    stop.click();
    option.dispatchEvent(new KeyboardEvent('keydown', { key: 'g', ctrlKey: true, bubbles: true }));
  });
  expect(questionActions()).toEqual([]);
});

it.each([true, false])('allows a deliberate retry on refusal without publishing an answer (MCP %s)', async mcp => {
  await mountQuestion(SESSION_ID, mcp);
  const option = get('.question-dock input');
  await act(async () => option.click());
  const invoke = bridge.invoke.getMockImplementation()!;
  let refused = false;
  bridge.invoke.mockImplementation(async (name, args) => {
    if (name === 'stop_session_turn' && !refused) {
      refused = true;
      throw new Error('private refusal');
    }
    return invoke(name, args);
  });
  await act(async () => get('.question-stop').click());
  expect(host.textContent).not.toContain('private refusal');
  expect(get('.question-stop')).toHaveProperty('disabled', false);
  expect(get('.question-dock input')).toHaveProperty('checked', !mcp);
  await act(async () => get('.question-stop').click());
  expect(questionActions()).toEqual(Array(2).fill(['stop_session_turn', { sessionId: SESSION_ID }]));
});

const nestedSession = '44444444-4444-4444-8444-444444444444';

it.each(['child', 'nested'])('retains a %s question across parent completion and only stops its live command child', async kind => {
  await mountQuestion(kind === 'child' ? CHILD_SESSION_ID : nestedSession, false, [SESSION_ID, CHILD_SESSION_ID]);
  const selected = get('.question-dock input');
  await act(async () => { selected.click(); selected.focus(); });
  await emit({ type: 'turn_finished', session_id: SESSION_ID_2, reason: 'completed', steps: 1 });
  expect(get('.question-dock input')).toBe(selected);
  expect(selected).toHaveProperty('checked', true);
  await act(async () => {
    for (const repeat of [true, false, true]) {
      selected.dispatchEvent(new KeyboardEvent('keydown', { key: 'g', ctrlKey: true, repeat, bubbles: true }));
    }
  });
  expect(questionActions()).toEqual([['stop_session_turn', { sessionId: CHILD_SESSION_ID }]]);
});

it.each(['accepted', 'refused', 'pending'])('holds an independent command child’s queue without consuming its siblings (%s)', async status => {
  const visible = restoreQueue('Visible follow-up');
  const save = (id: string) => saveQueueStore(enqueuePrompt(loadQueueStore(), id, 'Other follow-up', {
    target: pendingChat(id),
  }).store);
  save(SESSION_ID_2);
  save(CHILD_SESSION_ID);
  const before = loadQueueStore();
  await mountQuestion(CHILD_SESSION_ID, false, [SESSION_ID, CHILD_SESSION_ID]);
  const invoke = bridge.invoke.getMockImplementation()!;
  let release!: (ok: boolean) => void;
  const pending = new Promise<boolean>(resolve => { release = resolve; });
  bridge.invoke.mockImplementation(async (name, args) => {
    if (name === 'stop_session_turn' && status === 'pending') return pending;
    if (name === 'stop_session_turn' && status === 'refused') throw new Error('private refusal');
    if (name === 'pending_questions') return [];
    return invoke(name, args);
  });
  await act(async () => get('.question-stop').click());
  expect(questionActions()).toEqual([['stop_session_turn', { sessionId: CHILD_SESSION_ID }]]);
  if (status === 'refused') expect(get('.question-stop')).toHaveProperty('disabled', false);
  displayed = busy({ sessions: displayed.sessions });
  await emit({ type: 'turn_finished', session_id: CHILD_SESSION_ID, reason: 'completed', steps: 2 });
  await act(async () => release(true));
  expect(sends()).toEqual([]);
  expect(queued()).toEqual(visible);
  for (const id of [SESSION_ID_2, CHILD_SESSION_ID]) {
    expect(queueForSession(before, id)).toHaveLength(1);
    expect(queueForSession(loadQueueStore(), id)).toEqual(queueForSession(before, id));
  }
  await finishRun();
  expect(sends()).toEqual([['send_prompt', { prompt: 'Visible follow-up', queueTarget: pendingChat() }]]);
});

it.each(['parent-only', 'different stamp', 'conflicting request', 'malformed request'])(
  'never redirects a reviewed child question to another run (%s)', async kind => {
    const question = await mountQuestion(CHILD_SESSION_ID, false, [SESSION_ID, CHILD_SESSION_ID]);
    const stale = get('.question-stop');
    expect(stale).not.toBeNull();
    if (kind.endsWith('request')) {
      const payload = kind === 'malformed request' ? { id: question.id } : { ...question, session_id: SESSION_ID };
      await act(async () => bridge.question!({ payload }));
    } else {
      const runner = kind === 'parent-only' ? SESSION_ID_2 : CHILD_SESSION_ID;
      displayed = snapshot({
        sessions: displayed.sessions.map(item => kind === 'different stamp' && item.id === CHILD_SESSION_ID
          ? { ...item, created_at: item.created_at + 1 } : item),
        running_session_ids: [runner], running_session_id: runner, busy: false,
      });
      await emit({ type: 'turn_finished', session_id: SESSION_ID, reason: 'completed', steps: 1 });
    }
    expect(get('.question-stop')).toBeNull();
    const option = get('.question-dock input');
    expect(option).not.toBeNull();
    await act(async () => {
      stale.click();
      option.focus();
      option.dispatchEvent(new KeyboardEvent('keydown', { key: 'g', ctrlKey: true, bubbles: true }));
    });
    expect(questionActions()).toEqual([]);
  },
);

const livePermission = { id: MESSAGE_ID, action: 'read' as const, target: 'src/full.ts', session_id: SESSION_ID };
const permissionActions = () => bridge.invoke.mock.calls.filter(([name]) =>
  ['stop_session_turn', 'cancel_turn', 'reply_permission', 'deny_permission_with_feedback'].includes(name));
const permissionStopKey = (target: HTMLElement, init: KeyboardEventInit = {}) =>
  target.dispatchEvent(new KeyboardEvent('keydown', { key: 'g', ctrlKey: true, bubbles: true, cancelable: true, ...init }));

async function mountPermission(session_id: string, independentlyRunning = false, bothRunning = false) {
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  const sessions = [session(), session({ id: SESSION_ID_2, title: 'Other' }),
    session({ id: CHILD_SESSION_ID, parent_id: SESSION_ID_2, title: 'Worker' }),
    session({ id: nestedSession, parent_id: CHILD_SESSION_ID, title: 'Nested' })];
  const invoke = bridge.invoke.getMockImplementation()!;
  bridge.invoke.mockImplementation(async (name, args) => {
    if (name === 'stop_session_turn') return true;
    if (name === 'can_deny_permission_with_feedback') return true;
    return invoke(name, args);
  });
  await mount(busy({ sessions, running_session_ids: bothRunning ? [SESSION_ID, SESSION_ID_2, CHILD_SESSION_ID] :
    [SESSION_ID, independentlyRunning ? CHILD_SESSION_ID : SESSION_ID_2] }));
  await emit({ type: 'permission_requested', request: { ...livePermission, session_id } });
}

it.each([
  [SESSION_ID, SESSION_ID, 'primary'],
  [SESSION_ID_2, SESSION_ID_2, 'other'],
  [CHILD_SESSION_ID, SESSION_ID_2, 'synchronous child'],
  [CHILD_SESSION_ID, CHILD_SESSION_ID, 'independent worker'],
  [nestedSession, CHILD_SESSION_ID, 'nested worker'],
])('stops only the permission source %s on runner %s (%s)', async (source, runner, kind) => {
  await mountPermission(source, runner === CHILD_SESSION_ID);
  const stop = get('.permission-stop');
  const allow = get('[data-decision=allow]');
  expect(stop.getAttribute('aria-keyshortcuts')).toBe('Control+G');
  expect(document.activeElement).toBe(allow);
  await act(async () => {
    permissionStopKey(allow, { isComposing: true });
    permissionStopKey(allow, { repeat: true });
    permissionStopKey(allow, { shiftKey: true });
    stop.focus();
    expect(permissionStopKey(stop, { ctrlKey: false, key: 'Enter', repeat: true })).toBe(false);
    expect(permissionStopKey(stop, { ctrlKey: false, key: ' ', isComposing: true })).toBe(false);
  });
  expect(permissionActions()).toEqual([]);
  await act(async () => {
    if (kind === 'other') stop.click();
    else permissionStopKey(stop);
    stop.click();
    allow.click();
    get('[data-decision=deny]').click();
  });
  expect(permissionActions()).toEqual([['stop_session_turn', { sessionId: runner }]]);
  expect(allow).toHaveProperty('disabled', true);
  expect(stop).toHaveProperty('disabled', true);
  expect(sends()).toEqual([]);
});

it.each([CHILD_SESSION_ID, nestedSession])(
  'keeps the focused permission prompt of independent worker %s across parent completion', async source => {
    await mountPermission(source, true, true);
    const allow = get('[data-decision=allow]');
    expect(document.activeElement).toBe(allow);
    displayed = { ...displayed, running_session_ids: [SESSION_ID, CHILD_SESSION_ID] };
    await emit({ type: 'turn_finished', session_id: SESSION_ID_2, reason: 'completed', steps: 2 });
    await emit({ type: 'turn_finished', session_id: SESSION_ID_2, reason: 'completed', steps: 2 });
    // Resync briefly withholds Stop. The reviewed prompt stays mounted.
    expect(get('[data-decision=allow]')).toBe(allow);
    expect(get('.permission-stop')).not.toBeNull();
    expect(document.activeElement).toBe(allow);
    expect(permissionActions()).toEqual([]);
    await act(async () => { permissionStopKey(allow); });
    expect(permissionActions()).toEqual([['stop_session_turn', { sessionId: CHILD_SESSION_ID }]]);
    displayed = { ...displayed, running_session_ids: [SESSION_ID] };
    await emit({ type: 'turn_finished', session_id: CHILD_SESSION_ID, reason: 'cancelled', steps: 2 });
    expect(get('.permission-stop')).toBeNull();
    expect(get('[data-decision=allow]')).toBeNull();
    await emit({ type: 'permission_requested', request: { ...livePermission, session_id: source } });
    expect(get('.permission-stop')).toBeNull();
    expect(permissionActions()).toHaveLength(1);
  },
);

it('does not give an existing prompt or its Stop to a newly independent child', async () => {
  await mountPermission(nestedSession);
  const stop = get('.permission-stop');
  expect(stop).not.toBeNull();
  displayed = { ...displayed, busy: false, running_session_id: SESSION_ID_2,
    running_session_ids: [SESSION_ID_2, CHILD_SESSION_ID] };
  await emit({ type: 'turn_finished', session_id: SESSION_ID, reason: 'completed', steps: 1 });
  expect(get('.permission-stop')).toBeNull();
  displayed = { ...displayed, running_session_id: CHILD_SESSION_ID, running_session_ids: [CHILD_SESSION_ID] };
  await emit({ type: 'turn_finished', session_id: SESSION_ID_2, reason: 'completed', steps: 1 });
  await act(async () => stop.click());
  expect(get('.permission-dialog')).toBeNull();
  expect(permissionActions()).toEqual([]);
});

it.each(['parent', 'child', 'replaced'])(
  'resolves a refused automatic decision against the original nested runner after %s completion', async kind => {
    saveAccessModes({ [SESSION_ID_2]: 'acceptEdits' });
    await mountPermission(CHILD_SESSION_ID, true);
    await emit({ type: 'permission_resolved', request_id: livePermission.id, decision: 'deny' });
    const invoke = bridge.invoke.getMockImplementation()!;
    let settle!: (receipt: boolean) => void;
    const delivery = new Promise<boolean>(resolve => { settle = resolve; });
    bridge.invoke.mockImplementation(async (name, args) => {
      if (name === 'reply_permission') return args.automatic ? delivery : true;
      if (name === 'check_permission_pending') return true;
      return invoke(name, args);
    });
    const request = { ...livePermission, id: MESSAGE_ID_2, session_id: nestedSession, action: 'edit' as const };
    const auto = ['reply_permission', { requestId: request.id, decision: 'allow', automatic: true }];
    await emit({ type: 'permission_requested', request });
    expect(permissionActions()).toEqual([auto]);
    expect(get('.permission-dialog')).toBeNull();
    if (kind === 'child') displayed = { ...displayed, running_session_ids: [SESSION_ID] };
    if (kind === 'replaced') displayed = {
      ...displayed, sessions: displayed.sessions.map(item =>
        item.id === CHILD_SESSION_ID ? { ...item, created_at: item.created_at + 1 } : item),
    };
    await emit({ type: 'turn_finished', session_id: kind === 'child' ? CHILD_SESSION_ID : SESSION_ID_2,
      reason: 'completed', steps: 1 });
    await act(async () => settle(false));
    expect(permissionActions()).toEqual([auto]);
    if (kind === 'parent') {
      expect(get('.permission-stop').getAttribute('aria-label')).toBe('Stop the requesting turn');
      expect(get('.permission-dialog').textContent).toContain(request.target);
      await emit({ type: 'permission_requested', request });
      await act(async () => get('[data-decision=deny]').click());
      expect(permissionActions()).toEqual([auto, ['reply_permission', { requestId: request.id, decision: 'deny' }]]);
    } else {
      if (kind === 'child') expect(bridge.invoke.mock.calls.some(([name]) => name === 'check_permission_pending')).toBe(false);
      await emit({ type: 'permission_requested', request });
      expect(permissionActions()).toEqual([auto]);
    }
    expect(get('.permission-dialog')).toBeNull();
    expect(sends()).toEqual([]);
  },
);

async function reviewQuery(options: {
  request?: Partial<Extract<AgentEvent, { type: 'permission_requested' }>['request']>;
  capability?: boolean | Promise<boolean>; batch?: boolean | Promise<boolean>; label?: string; confirmed?: boolean;
} = {}) {
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  const metadata = { currentWindow: { label: 'main' }, currentWebview: { label: options.label ?? 'main' } };
  vi.stubGlobal('__TAURI_INTERNALS__', { metadata });
  const invoke = bridge.invoke.getMockImplementation()!;
  bridge.invoke.mockImplementation(async (name, args) => {
    if (name === 'can_deny_permission_with_feedback') {
      return args.reviewedBatch ? options.batch ?? options.capability ?? true : options.capability ?? true;
    }
    if (name === 'reply_permission') return options.confirmed ?? true;
    if (name === 'check_permission_pending') return true;
    if (name === 'deny_permission_with_feedback') return true;
    return invoke(name, args);
  });
  await mount(busy({ sessions: [session(), session({ id: SESSION_ID_2 }),
    session({ id: CHILD_SESSION_ID, parent_id: SESSION_ID_2 })],
    running_session_ids: [SESSION_ID, SESSION_ID_2, CHILD_SESSION_ID] }));
  await emit({ type: 'permission_requested', request: { ...livePermission, ...options.request } });
  return metadata;
}

const plainDeny = { requestId: livePermission.id, decision: 'deny' };
const reviewedDeny = { ...plainDeny, reviewedSessionId: SESSION_ID };
const denyQuery = () => get('[data-decision=deny]');
const batchCopy = 'identical checks waiting in this batch';
const stepDeny = { ...reviewedDeny, denyStepReads: true };
const stepButton = () => get('.permission-step-reads');

it.each(['read', 'glob', 'grep'] as const)(
  'only the separate step action expands an explicit %s refusal to other waiting queries', async action => {
    await reviewQuery({ request: { action } });
    expect(denyQuery().textContent).toContain(batchCopy);
    const button = stepButton();
    expect(button.textContent).toContain('Deny reads in this step');
    expect(button.title).toContain('queued file reads and searches');
    await act(async () => {
      button.click();
      button.click();
      denyQuery().click();
    });
    expect(permissionActions()).toEqual([['reply_permission', stepDeny]]);
    expect(get('.permission-dialog')).toBeNull();
    expect(sends()).toEqual([]);
  },
);

it('refuses a stale step action without substituting a plain denial', async () => {
  const source = await reviewQuery();
  const button = stepButton();
  expect(button).not.toBeNull();
  source.currentWindow.label = 'settings';
  await act(async () => button.click());
  expect(permissionActions()).toEqual([]);
  expect(get('.permission-error').textContent).toContain('Review the current request');
  expect(denyQuery()).toBe(document.activeElement);
  expect(stepButton()).toBeNull();
});

it('keeps a refused step action pending and requires a fresh ordinary decision', async () => {
  await reviewQuery({ confirmed: false });
  await act(async () => stepButton().click());
  expect(permissionActions()).toEqual([['reply_permission', stepDeny]]);
  expect(bridge.invoke.mock.calls).toContainEqual(['check_permission_pending', { requestId: livePermission.id }]);
  expect(stepButton()).toBeNull();
  expect(denyQuery()).toBe(document.activeElement);
  expect(denyQuery().textContent).not.toContain(batchCopy);
  await act(async () => denyQuery().click());
  expect(permissionActions()).toEqual([['reply_permission', stepDeny], ['reply_permission', plainDeny]]);
});

it.each([['read', 'click'], ['glob', 'n'], ['grep', 'Escape']] as const)(
  'marks an explicit %s denial via %s as reviewed only once', async (action, key) => {
    await reviewQuery({ request: { action } });
    const deny = denyQuery();
    expect(deny.textContent).toContain(batchCopy);
    expect(bridge.invoke.mock.calls.filter(([name, args]) =>
      name === 'can_deny_permission_with_feedback' && args.reviewedBatch)).toEqual([
      ['can_deny_permission_with_feedback', { requestId: livePermission.id, sessionId: SESSION_ID, reviewedBatch: true }],
    ]);
    await act(async () => {
      deny.focus();
      for (const flags of [{ repeat: true }, { isComposing: true }]) {
        deny.dispatchEvent(new KeyboardEvent('keydown', { key: 'n', bubbles: true, ...flags }));
      }
    });
    expect(permissionActions()).toEqual([]);
    await act(async () => {
      if (key === 'click') deny.click();
      else deny.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true }));
      deny.click();
    });
    expect(permissionActions()).toEqual([['reply_permission', reviewedDeny]]);
    expect(denyQuery()).toBeNull();
    expect(sends()).toEqual([]);
  },
);

it.each([
  ['secondary view', { label: 'settings' }], ['unverified tool', { capability: false }],
  ['feedback-only tool', { batch: false }],
  ['background chat', { request: { session_id: SESSION_ID_2 } }],
  ['independent child', { request: { session_id: CHILD_SESSION_ID } }],
  ['hidden target', { request: { target: '[hidden]' } }],
  ['one time read', { request: { target: 'history://calls/example' } }],
  ['MCP', { request: { target: 'mcp-skill://load/demo:example' } }],
  ['manual preview', { request: { description: 'Preview the selected workspace file for a chat attachment.' } }],
  ['edit', { request: { action: 'edit' } }],
  ['oversized', { request: { target: '界'.repeat(1366) } }],
] as const)('sends an ordinary single refusal for a %s', async (_label, options) => {
  await reviewQuery(options);
  const deny = denyQuery();
  expect(stepButton()).toBeNull();
  expect(deny.textContent).not.toContain(batchCopy);
  await act(async () => deny.click());
  expect(permissionActions()).toEqual([['reply_permission', plainDeny]]);
});

it('does not promote an early denial while the host is still identifying the tool', async () => {
  let resolve!: (result: boolean) => void;
  await reviewQuery({ capability: new Promise<boolean>(done => { resolve = done; }) });
  expect(stepButton()).toBeNull();
  expect(denyQuery().textContent).not.toContain(batchCopy);
  await act(async () => denyQuery().click());
  await act(async () => resolve(true));
  expect(permissionActions()).toEqual([['reply_permission', plainDeny]]);
});

it('discards late query capability after a conflicting owner without disabling ordinary feedback', async () => {
  let resolve!: (allowed: boolean) => void;
  await reviewQuery({ batch: new Promise<boolean>(done => { resolve = done; }) });
  expect(get('.permission-note-trigger')).not.toBeNull();
  await emit({ type: 'permission_requested', request: { ...livePermission, session_id: CHILD_SESSION_ID } });
  await act(async () => resolve(true));
  expect(stepButton()).toBeNull();
  expect(denyQuery().textContent).not.toContain(batchCopy);
  expect(get('.permission-note-trigger')).not.toBeNull();
  await act(async () => denyQuery().click());
  expect(permissionActions()).toEqual([['reply_permission', plainDeny]]);
});

it('rechecks the reviewed surface between presentation and activation', async () => {
  const source = await reviewQuery();
  expect(denyQuery().textContent).toContain(batchCopy);
  source.currentWindow.label = 'settings';
  await act(async () => denyQuery().click());
  expect(permissionActions()).toEqual([['reply_permission', plainDeny]]);
});

it('never silently retries a refused decline and reverts to ordinary Deny for a deliberate retry', async () => {
  await reviewQuery({ confirmed: false });
  expect(denyQuery().textContent).toContain(batchCopy);
  await act(async () => denyQuery().click());
  expect(permissionActions()).toEqual([['reply_permission', reviewedDeny]]);
  expect(bridge.invoke.mock.calls).toContainEqual(['check_permission_pending', { requestId: livePermission.id }]);
  expect(denyQuery()).toHaveProperty('disabled', false);
  expect(denyQuery().textContent).not.toContain(batchCopy);
  await act(async () => denyQuery().click());
  expect(permissionActions()).toEqual([['reply_permission', reviewedDeny], ['reply_permission', plainDeny]]);
});

it.each([['Escape', false], ['Tab', false], ['Tab', true]] as const)(
  'returns %s (shift %s) from the permission note menu to its selection before Enter', async (key, shiftKey) => {
    await reviewQuery();
    await act(async () => get('.permission-note-trigger').click());
    const note = get('#permission-note-input') as HTMLTextAreaElement;
    const text = 'Review only the fixture file';
    await act(async () => setFieldValue(note, text, text.length));
    note.setSelectionRange(7, 11, 'backward');
    const press = (key: string, shiftKey = false) => act(async () => {
      document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key, shiftKey, bubbles: true, cancelable: true }));
    });
    await press('F10', true);
    expect(document.activeElement?.closest('#edit-context-menu')).toBeTruthy();
    await press(key, shiftKey);
    expect(document.querySelector('#edit-context-menu')).toBeNull();
    expect(document.activeElement).toBe(note);
    expect([note.value, note.selectionStart, note.selectionEnd, note.selectionDirection])
      .toEqual([text, 7, 11, 'backward']);
    await press('Enter');
    expect(permissionActions()).toEqual([]);
    await press('Tab');
    expect(document.activeElement).toBe(get('.permission-note-actions .button-quiet'));
    await press('Tab', true);
    expect(document.activeElement).toBe(note);
    await press('Escape');
    expect(document.activeElement).toBe(get('.permission-note-trigger'));
    expect(permissionActions()).toEqual([]);
  },
);

it('keeps the reviewed marker off approvals and notes on a query', async () => {
  await reviewQuery();
  expect(denyQuery().textContent).toContain(batchCopy);
  await act(async () => get('[data-decision=allow]').click());
  expect(permissionActions()).toEqual([['reply_permission', { requestId: livePermission.id, decision: 'allow' }]]);
  await emit({ type: 'permission_requested', request: { ...livePermission, id: MESSAGE_ID_2 } });
  await act(async () => get('.permission-note-trigger').click());
  const note = get('#permission-note-input') as HTMLTextAreaElement;
  await act(async () => setFieldValue(note, 'Skip this query', 15));
  await act(async () => get('.permission-note-actions .button-danger').click());
  expect(permissionActions().slice(1)).toEqual([['deny_permission_with_feedback', {
    requestId: MESSAGE_ID_2, sessionId: SESSION_ID, feedback: 'Skip this query',
  }]]);
});

it('withholds automatic decisions only from the stopped turn when another request races its cancellation', async () => {
  saveAccessModes({ [SESSION_ID]: 'acceptEdits', [SESSION_ID_2]: 'acceptEdits' });
  await mountPermission(CHILD_SESSION_ID);
  await act(async () => get('.permission-stop').click());
  await emit({ type: 'permission_resolved', request_id: livePermission.id, decision: 'deny' });
  await emit({ type: 'permission_requested', request: {
    ...livePermission, id: MESSAGE_ID_2, session_id: CHILD_SESSION_ID, action: 'edit',
  } });
  const independent = 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbc';
  bridge.invoke.mockResolvedValueOnce(true);
  await emit({ type: 'permission_requested', request: {
    ...livePermission, id: independent, action: 'edit',
  } });
  expect(permissionActions()).toEqual([
    ['stop_session_turn', { sessionId: SESSION_ID_2 }],
    ['reply_permission', { requestId: independent, decision: 'allow', automatic: true }],
  ]);
});

it('returns focus to Stop after a private refusal and permits only a fresh request', async () => {
  await mountPermission(CHILD_SESSION_ID);
  const stop = get('.permission-stop');
  bridge.invoke.mockRejectedValueOnce(new Error('private failure'));
  await act(async () => stop.click());
  expect(document.activeElement).toBe(stop);
  expect(host.textContent).not.toContain('private failure');
  expect(get('[data-decision=deny]')).toHaveProperty('disabled', false);
  await act(async () => stop.click());
  expect(permissionActions()).toEqual(Array(2).fill(['stop_session_turn', { sessionId: SESSION_ID_2 }]));
});

it('keeps Ctrl+G local to a focused permission choice and out of denial notes', async () => {
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  await mountPermission(SESSION_ID);
  const allow = get('[data-decision=allow]');
  await act(async () => {
    field().focus();
    permissionStopKey(allow);
    permissionStopKey(field());
    allow.focus();
    get('.permission-note-trigger').click();
  });
  const note = get('#permission-note-input');
  expect(document.activeElement).toBe(note);
  expect(get('.permission-stop')).toBeNull();
  await act(async () => {
    permissionStopKey(note);
    note.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
  });
  expect(permissionActions()).toEqual([]);
  expect(document.activeElement).toBe(get('.permission-note-trigger'));
  await act(async () => { permissionStopKey(get('.permission-note-trigger')); });
  expect(permissionActions()).toEqual([['stop_session_turn', { sessionId: SESSION_ID }]]);
});

it.each(['changed owner', 'retired command child', 'answered', 'pending'])(
  'does not stop an obsolete permission before React catches up (%s)', async change => {
    await mountPermission(CHILD_SESSION_ID, true);
    const stop = get('.permission-stop');
    const allow = get('[data-decision=allow]');
    await act(async () => {
      stop.focus();
      if (change === 'answered') {
        bridge.receive!({ payload: { type: 'permission_resolved', request_id: livePermission.id, decision: 'deny' } });
      } else if (change === 'retired command child') {
        displayed = busy();
        bridge.receive!({ payload: { type: 'turn_finished', session_id: CHILD_SESSION_ID, reason: 'completed', steps: 2 } });
      } else if (change === 'changed owner') {
        bridge.receive!({ payload: { type: 'permission_requested', request: livePermission } });
      } else {
        bridge.invoke.mockResolvedValueOnce(true);
        allow.click();
      }
      stop.click();
      permissionStopKey(stop);
    });
    expect(permissionActions()).toEqual(change === 'pending'
      ? [['reply_permission', { requestId: livePermission.id, decision: 'allow' }]] : []);
    expect(get('.permission-stop')).toBeNull();
  },
);

it.each(['idle', 'unverified', 'local source', 'local destination', 'local attachment'])(
  'does not expose a turn Stop for %s permission requests', async kind => {
    await mount(kind === 'idle' ? idle() : busy());
    await emit({ type: 'permission_requested', request: {
      ...livePermission, session_id: kind === 'unverified' ? CHILD_SESSION_ID : SESSION_ID,
      description: kind === 'local source' ? 'Send the displayed source to its configured local language server to list symbols.'
        : kind === 'local destination' ? 'Read a local definition returned by the configured language server.'
        : kind === 'local attachment' ? 'Preview the selected workspace file for a chat attachment.' : undefined,
    } });
    const allow = get('[data-decision=allow]');
    expect(allow).not.toBeNull();
    expect(get('.permission-stop')).toBeNull();
    await act(async () => { permissionStopKey(allow); });
    expect(permissionActions()).toEqual([]);
  },
);

it('holds a refused background row without holding the displayed chat', async () => {
  const visible = restoreQueue('Visible follow-up');
  const target = pendingChat(SESSION_ID_2);
  const other = session({ id: SESSION_ID_2, title: 'Hidden' });
  const sessions = [session(), other];
  saveQueueStore(enqueuePrompt(loadQueueStore(), SESSION_ID_2, 'Hidden follow-up', { target }).store);
  const hidden = queueForSession(loadQueueStore(), SESSION_ID_2)[0];
  const invoke = bridge.invoke.getMockImplementation()!;
  bridge.invoke.mockImplementation(async (name, args) => {
    if (name === 'send_prompt_to_session') throw new Error('Too many turns are running');
    return invoke(name, args);
  });
  await mount(busy({ sessions, running_session_ids: [SESSION_ID, SESSION_ID_2] }));
  displayed = busy({ sessions });
  await emit({ type: 'turn_finished', session_id: SESSION_ID_2, reason: 'completed', steps: 2 });
  expect(queued()).toEqual(visible);
  await finishRun();
  expect(sends().map(([name, args]) => [name, args.prompt])).toEqual([
    ['send_prompt_to_session', 'Hidden follow-up'], ['send_prompt', 'Visible follow-up'],
  ]);
  const waiting = queueForSession(loadQueueStore(), SESSION_ID_2);
  expect(waiting).toEqual([pauseForDraft(hidden)]);
  expect(waiting[0].heldOnRestore).toBe(true);
  expect(queued()).toEqual([]);
});

const returnToDraft = (index = 0) =>
  get('[data-queue-index="' + index + '"] .followup-queue-draft') as HTMLButtonElement;
const activateReturn = (button: HTMLButtonElement, init: KeyboardEventInit = {}) => act(async () => {
  button.focus();
  button.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true, ...init }));
});

it('withdraws only the requested follow-up into an ordinary draft and keeps the queue parked after restart', async () => {
  await mount();
  await take('Remaining A');
  await take('Append\n  test 🔍');
  await take('Remaining B');
  await edit('Earlier notes  ');
  const target = returnToDraft(1);
  expect(target.getAttribute('aria-label')).toBe('Move queued prompt 2 to draft');
  await activateReturn(target);
  const joined = 'Earlier notes  \nAppend\n  test 🔍';
  expect(field().value).toBe(joined);
  expect([field().selectionStart, field().selectionEnd]).toEqual([joined.length, joined.length]);
  expect(document.activeElement).toBe(field());
  expect(loadDrafts()[draftStorageKey(SESSION_ID)]).toBe(joined);
  expect(queued().map(row => row.text)).toEqual(['Remaining A', 'Remaining B']);
  expect(queued().every(row => row.heldOnRestore)).toBe(true);
  expect(get('.followup-queue-count').textContent).toContain('Paused');
  await submit({ repeat: true });
  await finishRun();
  expect(sends()).toEqual([]);
  expect(loadPromptHistory()).toEqual([]);
  act(() => root.unmount());
  root = createRoot(host);
  await mount(idle());
  expect(field().value).toBe(joined);
  expect(returnToDraft()).toBeNull();
  expect(get('.followup-queue-count').textContent).toContain('Paused');
  expect(sends()).toEqual([]);
});

it('uses explicit keyboard actions without accepting key repeat, modifiers, composition or an obsolete click', async () => {
  await mount();
  await take('Waiting');
  const target = returnToDraft();
  for (const options of [
    { isComposing: true }, { repeat: true }, { altKey: true }, { ctrlKey: true }, { shiftKey: true }, { metaKey: true },
  ]) await activateReturn(target, options);
  field().dataset.composing = 'true';
  await act(async () => target.click());
  delete field().dataset.composing;
  expect(queued()).toHaveLength(1);
  await act(async () => target.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true, button: 0 })));
  await edit('New text');
  await act(async () => target.dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 1 })));
  expect(field().value).toBe('New text');
  expect(queued()).toHaveLength(1);
  await activateReturn(returnToDraft(), { key: ' ' });
  expect(field().value).toBe('New text\nWaiting');
  expect(sends()).toEqual([]);
});

it('never moves unverified, generated or masked text, or a queue under active steering review', async () => {
  commands = [{ name: 'inspect', template: 'Inspect $ARGUMENTS', hint: null, description: 'Inspect', builtin: false }];
  await mount();
  await take('/inspect only');
  await take('TOKEN=example');
  await take('Regular');
  expect(returnToDraft(0)).toBeNull();
  expect(returnToDraft(1)).toBeNull();
  expect(returnToDraft(2)).not.toBeNull();
  await edit('!do not replace');
  expect(returnToDraft(2)).toBeNull();
  await edit('');
  await showReview(2);
  expect(returnToDraft(2)).toBeNull();
  expect(queued()).toHaveLength(3);
  expect(sends()).toEqual([]);
});

it.each([DRAFTS_STORAGE_KEY, FOLLOWUPS_STORAGE_KEY])('does not overwrite a newer %s', async storageKey => {
  await mount();
  await take('Remain queued');
  await edit('Prior notes');
  const snapshot = localStorage.getItem(storageKey)! + ' ';
  localStorage.setItem(storageKey, snapshot);
  await activateReturn(returnToDraft());
  expect(field().value).toBe('Prior notes');
  expect(localStorage.getItem(storageKey)).toBe(snapshot);
  expect(queued().map(row => row.text)).toEqual(['Remain queued']);
  expect(sends()).toEqual([]);
});

const editReviewButton = () => get('.followup-queue-edit-review') as HTMLButtonElement;
const queueText = () => get('.followup-queue-edit-input') as HTMLTextAreaElement;
const editRow = async (text: string, index = 0) => {
  await act(async () => get('[data-queue-index="' + index + '"] [data-queue-edit]').click());
  const textarea = queueText();
  expect(document.activeElement).toBe(textarea);
  await act(async () => setFieldValue(textarea, text, text.length));
  return textarea;
};

async function tryQueueMove(id: string) {
  await act(async () => {
    get('.session-row[data-session-id="' + id + '"]')
      .dispatchEvent(new MouseEvent('contextmenu', { button: 2, bubbles: true }));
  });
  const move = document.querySelector<HTMLButtonElement>('[data-session-action="move"]')!;
  await act(async () => { move.focus(); move.click(); });
  await act(async () => { await new Promise(requestAnimationFrame); });
}

it.each(['save', 'cancel', 'parked', 'unrelated'])(
  'protects a queued prompt edit before Move and permits %s', async mode => {
    vi.spyOn(document, 'hasFocus').mockReturnValue(true);
    const chats = [session(), session({ id: SESSION_ID_2, title: 'Other' })];
    await mount(busy({ sessions: chats }));
    await take('First prompt');
    await take('Second prompt');
    const text = 'Private unfinished revision';
    const editing = await editRow(text, 1);
    editing.setSelectionRange(2, 9, 'backward');
    displayed = { ...idle(), sessions: chats };
    await emit({ type: 'turn_finished', session_id: SESSION_ID, reason: 'completed', steps: 1 });
    const select = async (row: typeof chats[number]) => {
      displayed = { ...displayed, session: row };
      await act(async () => get('.session-row[data-session-id="' + row.id + '"]').click());
    };
    const targets = () => bridge.invoke.mock.calls.filter(([command]) => command === 'move_session_targets');
    if (mode === 'parked') await select(chats[1]);
    const id = mode === 'unrelated' ? SESSION_ID_2 : SESSION_ID;
    if (mode !== 'unrelated') {
      await tryQueueMove(id);
      expect(targets()).toEqual([]);
      expect(host.textContent).toContain('queued prompt edit before moving');
      expect(host.querySelector('.toast-stack')?.textContent).not.toContain(text);
      if (mode === 'parked') {
        expect(queueText()).toBeNull();
        await select(chats[0]);
      } else expect(document.activeElement).toBe(queueText());
      expect(queueText().value).toBe(text);
      expect([queueText().selectionStart, queueText().selectionEnd, queueText().selectionDirection])
        .toEqual([2, 9, 'backward']);
      expect(queued().map(item => item.text)).toEqual(['First prompt', 'Second prompt']);
      await act(async () => get(mode === 'save' ? '.followup-queue-edit-save' : '.followup-queue-edit-cancel').click());
      expect(queueText()).toBeNull();
    }
    await tryQueueMove(id);
    expect(targets()).toEqual([['move_session_targets', { sessionId: id }]]);
    expect(queued().map(item => item.text)).toEqual(['First prompt', mode === 'save' ? text : 'Second prompt']);
    expect(sends()).toEqual([]);
  },
);

it.each(['keyboard', 'button'])('saves exactly one edit for separate steering review by %s', async method => {
  await mount();
  await take('Before');
  await take('Edit this');
  await take('After');
  await edit('Separate draft');
  const before = queued();
  const text = 'Revised 🦉\n  Keep this spacing';
  const textarea = await editRow(text, 1);
  expect(textarea.getAttribute('aria-keyshortcuts')).toBe('Alt+Enter');
  expect(editReviewButton().textContent).toBe('Save and review');
  for (const extra of [{ repeat: true }, { isComposing: true }, { keyCode: 229 }, { shiftKey: true },
    { ctrlKey: true }, { metaKey: true }, { altKey: false, ctrlKey: true }]) {
    await pickerKey('Enter', { altKey: true, ...extra });
    expect(document.activeElement).toBe(textarea);
    expect(queued()).toEqual(before);
    expect(sends()).toEqual([]);
  }
  if (method === 'keyboard') await pickerKey('Enter', { altKey: true });
  else await act(async () => { editReviewButton().focus(); editReviewButton().click(); });
  const preview = get('.followup-steer-preview');
  expect(document.activeElement).toBe(preview);
  expect(preview.textContent).toBe(text);
  expect(queued().map(row => row.id)).toEqual(before.map(row => row.id));
  expect(queued().map(row => row.text)).toEqual(['Before', text, 'After']);
  expect(field().value).toBe('Separate draft');
  const saved = queued();
  await pickerKey('Enter');
  await pickerKey('Enter', { altKey: true, repeat: true });
  expect(sends()).toEqual([]);
  if (method === 'keyboard') {
    await pickerKey('Escape');
    expect(confirm()).toBeNull();
    expect(document.activeElement).toBe(choose(1));
    expect(get('.followup-queue-note').textContent).toMatch(/paused/i);
    displayed = idle();
    await emit({ type: 'turn_finished', session_id: SESSION_ID, reason: 'completed', steps: 1 });
    expect(queued()).toEqual(saved);
    expect(get('.followup-queue-note').textContent).toMatch(/paused/i);
    expect(sends()).toEqual([]);
  } else {
    await act(async () => confirm().click());
    expect(sends()).toEqual([['steer_active_turn', { request: { ...owner, turn_id: run, prompt: text } }]]);
    expect(queued()).toEqual(saved);
    await inject(text);
    expect(queued()).toEqual([before[0], before[2]]);
  }
  expect(field().value).toBe('Separate draft');
});

it.each(['turn', 'revision', 'write', 'changed', 'unchanged', 'review'] as const)(
  'retains an edited prompt through a %s race without steering or falling through to Save', async kind => {
    await mount();
    await take('Original');
    const before = queued();
    const text = kind === 'unchanged' ? 'Original' : 'Still mine';
    const textarea = await editRow(text);
    expect(editReviewButton()).toBeTruthy();
    const external = () => window.dispatchEvent(new StorageEvent('storage', { key: FOLLOWUPS_STORAGE_KEY }));
    if (kind === 'turn') {
      displayed = busy({ steer_turn_id: MESSAGE_ID_2 });
      await emit({ type: 'turn_finished', session_id: SESSION_ID, reason: 'completed', steps: 1 });
    }
    if (kind === 'revision') await act(async () => { external(); });
    if (kind === 'write') {
      const set = Storage.prototype.setItem;
      vi.spyOn(Storage.prototype, 'setItem').mockImplementation(function (this: Storage, key, value) {
        if (key === FOLLOWUPS_STORAGE_KEY) throw new Error('unavailable');
        set.call(this, key, value);
      });
    }
    const changed = kind === 'changed' || kind === 'unchanged';
    if (changed) saveQueueStore({});
    await pickerKey('Enter', { altKey: true });
    if (kind === 'review') {
      const stale = confirm();
      expect(stale).toBeTruthy();
      await act(async () => { external(); stale.click(); });
      expect(queued().map(row => row.text)).toEqual([text]);
      expect(get('.followup-queue-note').textContent).toMatch(/paused/i);
    } else {
      expect(queueText()).toBe(textarea);
      expect(document.activeElement).toBe(textarea);
      expect(textarea.value).toBe(text);
      expect(queued()).toEqual(changed ? [] : before);
      if (kind === 'turn' || kind === 'revision') expect(editReviewButton()).toBeNull();
      else expect(get('.followup-queue-error')).toBeTruthy();
    }
    expect(confirm()).toBeNull();
    expect(sends()).toEqual([]);
  },
);

it.each(['edit', 'unchanged', 'remove', 'other chat', 'write', 'review'])(
  'keeps the exact unsaved queue edit available for explicit copy after a %s conflict', async kind => {
    const copy = vi.fn(async (_text: string) => {});
    const original = Object.getOwnPropertyDescriptor(navigator, 'clipboard');
    Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText: copy } });
    const focused = vi.spyOn(document, 'hasFocus').mockReturnValue(true);
    try {
      await mount();
      await take('Original');
      await take('Second');
      await edit('Newer composer text');
      const text = kind === 'unchanged' ? '   Original  ' : '   My edit\nテスト  ';
      const input = await editRow(text);
      const button = () => get('.followup-queue-edit-copy');
      expect(button()).toBeNull();
      const before = queued();
      const write = Storage.prototype.setItem;
      const fail = vi.spyOn(Storage.prototype, 'setItem');
      if (kind === 'write') {
        fail.mockImplementation(function (this: Storage, key, value) {
          if (key === FOLLOWUPS_STORAGE_KEY) throw new Error('unavailable');
          write.call(this, key, value);
        });
      } else {
        const next = kind === 'other chat'
          ? enqueuePrompt(loadQueueStore(), SESSION_ID_2, 'Peer', { target: pendingChat(SESSION_ID_2) }).store
          : { [queueStorageKey(SESSION_ID)]: kind === 'remove' ? before.slice(1)
            : [{ ...before[0], text: 'Peer edit' }, before[1]] };
        expect(saveQueueStore(next)).toBe(true);
        if (kind !== 'review') await act(async () => {
          window.dispatchEvent(new StorageEvent('storage', { key: FOLLOWUPS_STORAGE_KEY }));
        });
      }
      const changed = loadQueueStore();
      await pickerKey('Enter', { altKey: kind === 'review' });
      fail.mockRestore();
      expect(queueText()).toBe(input);
      expect(input.value).toBe(text);
      expect(document.activeElement).toBe(input);
      expect(get('.followup-queue-error').textContent).toMatch(/copy your edit before reloading/i);
      expect(host.textContent).not.toContain('Reload before trying again');
      expect(host.querySelector('.toast-stack')?.textContent).not.toContain('My edit');
      expect(field().value).toBe('Newer composer text');
      expect(confirm()).toBeNull();
      expect(copy).not.toHaveBeenCalled();
      await pickerKey('Tab');
      expect(document.activeElement).toBe(button());
      focused.mockReturnValue(false);
      await click(button());
      expect(copy).not.toHaveBeenCalled();
      focused.mockReturnValue(true);
      await click(button());
      expect(copy.mock.calls).toEqual([[text]]);
      expect(get('.followup-queue-error').textContent).toMatch(/edit copied/i);
      expect(document.activeElement).toBe(button());
      expect(loadQueueStore()).toEqual(changed);
      expect(input.value).toBe(text);
      expect(field().value).toBe('Newer composer text');
      await finishRun();
      expect(sends()).toEqual([]);
      expect(queueText().value).toBe(text);
      if (kind === 'write') {
        await click(get('.followup-queue-edit-save'));
        expect(queueText()).toBeNull();
        expect(button()).toBeNull();
        expect(queued().map(row => row.text)).toEqual([text.trim(), 'Second']);
      } else {
        await click(get('.followup-queue-edit-cancel'));
        expect(button()).toBeNull();
        expect(loadQueueStore()).toEqual(changed);
      }
      expect(sends()).toEqual([]);
    } finally {
      if (original) Object.defineProperty(navigator, 'clipboard', original);
      else Reflect.deleteProperty(navigator, 'clipboard');
    }
  },
);

it('rechecks a failed save on a storage notice without reading peer text while typing', async () => {
  await mount();
  await take('Original');
  const input = await editRow('Local edit');
  const original = queued()[0];
  const key = queueStorageKey(SESSION_ID);
  const peer = 'Quoted context:\n> [Review comment] Private peer material\n\nOther question';
  const replacement = { ...original, text: peer };
  expect(saveQueueStore({ [key]: [replacement] })).toBe(true);
  await pickerKey('Enter');
  const message = () => get('.followup-queue-error').textContent;
  expect(message()).toContain('The saved prompt changed.');
  expect(host.textContent).not.toContain('Private peer material');
  const reads = vi.spyOn(Storage.prototype, 'getItem');
  for (const change of ['Editing', 'Editing again', 'Final local text']) {
    await act(async () => setFieldValue(input, change, change.length));
  }
  expect(reads.mock.calls.filter(([name]) => name === FOLLOWUPS_STORAGE_KEY)).toHaveLength(0);
  reads.mockRestore();
  const recheck = async () => {
    const before = localStorage.getItem(FOLLOWUPS_STORAGE_KEY);
    await act(async () => { window.dispatchEvent(new StorageEvent('storage', { key: FOLLOWUPS_STORAGE_KEY })); });
    expect(localStorage.getItem(FOLLOWUPS_STORAGE_KEY)).toBe(before);
    expect(host.textContent).not.toContain('Private peer material');
    expect(document.activeElement).toBe(input);
    expect(input.value).toBe('Final local text');
  };
  expect(saveQueueStore({})).toBe(true);
  await recheck();
  expect(message()).toContain('no longer in the saved queue');
  expect(saveQueueStore({ [key]: [original, { ...replacement, id: 'other' }] })).toBe(true);
  await recheck();
  expect(message()).toContain('This queue changed.');
  expect(saveQueueStore({ [key]: [original],
    [queueStorageKey(SESSION_ID_2)]: [{ ...replacement, target: pendingChat(SESSION_ID_2) }] })).toBe(true);
  await recheck();
  expect(message()).toContain('Another queue changed.');
  expect(saveQueueStore({ [key]: [{ ...replacement, target: { ...pendingChat(), createdAt: 12 } }] })).toBe(true);
  await recheck();
  expect(message()).toBe('Could not save. Copy your edit before reloading.');
  expect(sends()).toEqual([]);
});

it('shows a failed save again only on returning to the same parked queue edit', async () => {
  const chats = [session(), session({ id: SESSION_ID_2, title: 'Other' })];
  await mount(busy({ sessions: chats }));
  await take('Original');
  await editRow('Pending edit');
  expect(saveQueueStore({})).toBe(true);
  await pickerKey('Enter');
  const copy = get('.followup-queue-edit-copy');
  expect(copy).toBeTruthy();
  expect(get('.followup-queue-error').textContent).toContain('no longer in the saved queue');
  displayed = { ...idle(), sessions: chats };
  await emit({ type: 'turn_finished', session_id: SESSION_ID, reason: 'completed', steps: 1 });
  const select = async (row: typeof chats[number]) => {
    displayed = { ...displayed, session: row };
    await click(get('.session-row[data-session-id="' + row.id + '"]'));
  };
  await select(chats[1]);
  expect(copy.isConnected).toBe(false);
  expect(get('.followup-queue-edit-copy')).toBeNull();
  expect(host.textContent).not.toContain('Copy your edit');
  expect(queueText()).toBeNull();
  await select(chats[0]);
  expect(queueText().value).toBe('Pending edit');
  expect(get('.followup-queue-edit-copy')).toBeTruthy();
  expect(get('.followup-queue-error').textContent).toContain('Copy your edit');
  expect(get('.followup-queue-error').textContent).toContain('no longer in the saved queue');
  expect(sends()).toEqual([]);
  expect(loadQueueStore()).toEqual({});
});

it('keeps a saved edit paused and selected when a storage notification races the review handoff', async () => {
  await mount();
  await take('Original');
  const textarea = await editRow('Save despite a race');
  await act(async () => {
    textarea.setSelectionRange(2, 7, 'backward');
    textarea.dispatchEvent(new Event('select'));
  });
  const set = Storage.prototype.setItem;
  vi.spyOn(Storage.prototype, 'setItem').mockImplementation(function (this: Storage, key, value) {
    set.call(this, key, value);
    if (key === FOLLOWUPS_STORAGE_KEY) window.dispatchEvent(new StorageEvent('storage', { key }));
  });
  await pickerKey('Enter', { altKey: true });
  expect(queued().map(row => row.text)).toEqual(['Save despite a race']);
  expect(document.activeElement).toBe(queueText());
  expect([queueText().selectionStart, queueText().selectionEnd, queueText().selectionDirection]).toEqual([2, 7, 'backward']);
  expect(get('.followup-queue-error').textContent).toMatch(/paused/i);
  expect(editReviewButton()).toBeNull();
  await pickerKey('Escape');
  expect(get('.followup-queue-note').textContent).toMatch(/paused/i);
  expect(sends()).toEqual([]);
});

it('leaves plain Save available but does not transfer an edit review to an expanded queue', async () => {
  await mount();
  await take('Original');
  const textarea = await editRow('Edited');
  expect(editReviewButton()).toBeTruthy();
  await take('Additional prompt');
  expect(editReviewButton()).toBeNull();
  await act(async () => textarea.focus());
  await pickerKey('Enter', { altKey: true });
  expect(queued().map(row => row.text)).toEqual(['Original', 'Additional prompt']);
  expect(queueText().value).toBe('Edited');
  await pickerKey('Enter');
  expect(queued().map(row => row.text)).toEqual(['Edited', 'Additional prompt']);
  expect(sends()).toEqual([]);
});

it('rejects a changed input during a review press and preserves plain Save for a protected edit', async () => {
  await mount();
  await take('Original');
  const textarea = await editRow('New version');
  const button = editReviewButton();
  await act(async () => { button.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true })); });
  await act(async () => setFieldValue(textarea, 'Later', 5));
  await act(async () => { button.dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 1 })); });
  expect(queued()[0].text).toBe('Original');
  expect(queueText().value).toBe('Later');
  await act(async () => setFieldValue(textarea, 'token=example', 3));
  expect(editReviewButton()).toBeNull();
  await pickerKey('Enter', { altKey: true });
  expect(queued()[0].text).toBe('Original');
  expect(document.activeElement).toBe(textarea);
  await pickerKey('Enter');
  expect(queued()[0].text).toBe('token=example');
  expect(queueText()).toBeNull();
  expect(confirm()).toBeNull();
  expect(sends()).toEqual([]);
});

it('reviews the exact non-head prompt and keeps every item until matching injection, without touching the draft', async () => {
  await mount();
  const prompt = 'Check this\n' + 'γ'.repeat(240) + '\n  last line';
  await take('Later A');
  await take(prompt);
  await take('Later B');
  const before = queued();
  await edit('Unrelated editor');
  await showReview(1);
  const preview = get('.followup-steer-preview');
  expect(document.activeElement).toBe(preview);
  expect(preview.textContent).toBe(prompt);
  expect(get('.followup-steer-destination').textContent).toContain(session().title);
  expect(get('.followup-steer-destination').textContent).toContain(session().model_id);
  await act(async () => {
    preview.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, repeat: true }));
  });
  expect(sends()).toEqual([]);
  const click = confirm();
  await act(async () => { click.click(); click.click(); });
  expect(sends()).toEqual([['steer_active_turn', { request: { ...owner, turn_id: run, prompt } }]]);
  expect(queued()).toEqual(before);
  expect(get('.followup-queue-clear').hasAttribute('disabled')).toBe(true);
  await inject(prompt, MESSAGE_ID, SESSION_ID);
  await inject(prompt, MESSAGE_ID_2, SESSION_ID_2);
  await inject('Different text');
  expect(queued()).toEqual(before);
  await inject(prompt);
  expect(queued()).toEqual([before[0], before[2]]);
  expect(field().value).toBe('Unrelated editor');
  expect(bridge.delivered).not.toHaveBeenCalled();
  expect(bridge.resolve).not.toHaveBeenCalled();
});

it('matches a broadcast that beats the admission receipt without consuming an unrelated message', async () => {
  let resolve!: (value: typeof accepted) => void;
  bridge.steer.mockReturnValueOnce(new Promise(done => { resolve = done; }));
  await mount();
  await take('Release only me');
  await showReview();
  await act(async () => confirm().click());
  await inject('Release only me');
  expect(queued()).toHaveLength(1);
  await act(async () => resolve(accepted));
  expect(queued()).toHaveLength(0);
  expect(bridge.delivered).not.toHaveBeenCalled();
  expect(bridge.steer).toHaveBeenCalledOnce();
});

it.each([true, false, null])('checks a missing injection once after the turn ends and keeps uncertain delivery %s', async (persisted) => {
  bridge.delivered.mockResolvedValueOnce(persisted);
  await mount();
  await take('Hold me');
  await showReview();
  await act(async () => confirm().click());
  expect(bridge.delivered).not.toHaveBeenCalled();
  await finishRun();
  expect(bridge.delivered).toHaveBeenCalledExactlyOnceWith({
    request: { ...owner, message_id: MESSAGE_ID_2, prompt: 'Hold me' },
  });
  expect(queued().map(item => item.text)).toEqual(persisted ? [] : ['Hold me']);
  expect(sends().map(([name]) => name)).toEqual(['steer_active_turn']);
  if (!persisted) expect(get('.followup-queue-note').textContent).toContain('paused');
});

it.each(['escape', 'changed', 'stopped', 'permission', 'rejected', 'lookup-failed'])(
  'leaves a paused prompt on %s and never auto-sends a rejected or stale steer', async (kind) => {
    await mount();
    await take('Do not lose me');
    await showReview();
    const submitReview = confirm();
    const preview = get('.followup-steer-preview');
    if (kind === 'escape') {
      await act(async () => {
        preview.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
      });
      expect(document.activeElement).toBe(choose(0));
    } else if (kind === 'changed') {
      const saved = localStorage.getItem(FOLLOWUPS_STORAGE_KEY)!;
      localStorage.setItem(FOLLOWUPS_STORAGE_KEY, saved.replace('Do not lose me', 'Replacement'));
    } else if (kind === 'permission') {
      await emit({ type: 'permission_requested', request: {
        id: 'req', action: 'read', target: 'notes', session_id: SESSION_ID,
      } });
    } else if (kind === 'stopped') await finishRun();
    else if (kind === 'rejected') bridge.steer.mockRejectedValueOnce('No turn is running in this session.');
    else bridge.delivered.mockRejectedValueOnce('Lost response');
    await act(async () => submitReview.click());
    if (kind !== 'stopped') await finishRun();
    expect(sends().map(([name]) => name)).toEqual(
      kind === 'rejected' || kind === 'lookup-failed' ? ['steer_active_turn'] : [],
    );
    expect(queued().map(item => item.text)).toEqual([kind === 'changed' ? 'Replacement' : 'Do not lose me']);
    expect(bridge.resolve).not.toHaveBeenCalled();
    expect(get('.followup-queue-note').textContent).toContain('paused');
  },
);

it.each(['review', 'broadcast', 'lookup'])('tracks the exact hidden queue through a tab switch during %s', async source => {
  const other = session({ id: SESSION_ID_2, title: 'Other chat' });
  const sessions = [session(), other];
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
    openTabs: [{ id: 'First', sessionId: SESSION_ID }, { id: 'Second', sessionId: SESSION_ID_2 }],
    activeTabId: 'First',
  }));
  await mount(busy({ sessions }));
  await take('First of two');
  await take('Keep for later');
  await showReview();
  const submitReview = confirm();
  if (source !== 'review') await act(async () => submitReview.click());
  displayed = busy({ sessions, session: other, messages: [], steer_turn_id: null });
  await act(async () => get('[role=tab][data-tab-id="Second"]').click());
  expect(get('[role=tab][aria-selected=true]').dataset.tabId).toBe('Second');
  expect(confirm()).toBeNull();
  await edit('Do not overwrite this');
  if (source === 'review') await act(async () => submitReview.click());
  if (source === 'broadcast') await inject('First of two');
  displayed = { ...idle(), session: other, sessions };
  bridge.delivered.mockResolvedValueOnce(true);
  await emit({ type: 'turn_finished', session_id: SESSION_ID, reason: 'completed', steps: 2 });
  if (source === 'lookup') {
    expect(bridge.delivered).toHaveBeenCalledExactlyOnceWith({
      request: { ...owner, message_id: MESSAGE_ID_2, prompt: 'First of two' },
    });
  } else expect(bridge.delivered).not.toHaveBeenCalled();
  expect(queued().map(item => item.text)).toEqual(source === 'review'
    ? ['First of two', 'Keep for later'] : ['Keep for later']);
  expect(sends().map(([name]) => name)).toEqual(source === 'review' ? [] : ['steer_active_turn']);
  expect(field().value).toBe('Do not overwrite this');
});

it('ignores a late lost-event lookup when exact delivery already arrived', async () => {
  let resolve!: (persisted: boolean) => void;
  bridge.delivered.mockReturnValueOnce(new Promise(done => { resolve = done; }));
  await mount();
  await take('Once');
  await showReview();
  await act(async () => confirm().click());
  await finishRun();
  expect(bridge.delivered).toHaveBeenCalledOnce();
  await inject('Once');
  expect(queued()).toEqual([]);
  await act(async () => resolve(false));
  expect(queued()).toEqual([]);
  expect(host.textContent).not.toContain('The turn did not apply');
  expect(sends()).toHaveLength(1);
});

it('does not overwrite a newer saved queue on an admitted steer delivery', async () => {
  await mount();
  await take('Now');
  await take('Later');
  await showReview();
  await act(async () => confirm().click());
  const before = localStorage.getItem(FOLLOWUPS_STORAGE_KEY)!.replace('Later', 'Updated elsewhere');
  localStorage.setItem(FOLLOWUPS_STORAGE_KEY, before);
  await inject('Now');
  expect(localStorage.getItem(FOLLOWUPS_STORAGE_KEY)).toBe(before);
  expect(get('.followup-queue-note').textContent).toContain('paused');
  expect(choose(1)).toBeNull();
  expect(sends()).toHaveLength(1);
});

it('prevents a pending storage result from removing an item after unmount', async () => {
  let resolve!: (persisted: boolean) => void;
  bridge.delivered.mockReturnValueOnce(new Promise(done => { resolve = done; }));
  await mount();
  await take('Stay paused');
  await showReview();
  await act(async () => confirm().click());
  await finishRun();
  expect(bridge.delivered).toHaveBeenCalledOnce();
  await act(async () => root.render(null));
  await act(async () => resolve(true));
  expect(queued().map(item => item.text)).toEqual(['Stay paused']);
});

const review = () => get('.steer-recovery');
const restoreSteer = () => get('.steer-recovery .button:not(.button-quiet)') as HTMLButtonElement;
const discardSteer = () => get('[aria-label="Discard saved steer"]');
const click = (element: HTMLElement) => act(async () => element.click());
const steer = async (prompt: string) => { await edit(prompt); await submit(); };

const withdrawal = (position = 1) => get('[aria-label="Withdraw steer ' + position + '"]');
const withdrawQueued = () => get('[aria-label="Withdraw steer to paused queue"]');
const addWithdrawn = () => Array.from(host.querySelectorAll<HTMLButtonElement>('.steer-recovery button'))
  .find((button) => button.textContent === 'Add to paused queue');
const openPending = () => act(async () => {
  const list = get('.pending-steers') as HTMLDetailsElement;
  list.open = true;
  list.dispatchEvent(new Event('toggle'));
});
const receipt = { request: { ...owner, turn_id: run, message_id: MESSAGE_ID_2 } };
function stallWithdrawal() {
  let finish!: (ack: unknown) => void;
  bridge.withdraw.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  return (ack: unknown) => act(async () => finish(ack));
}

const grip = () => get('.steer-queue-grip');
const saveMove = () => get('.steer-move-review button:last-child');
const moveKey = (key: string, init: KeyboardEventInit = {}) => act(async () => {
  document.activeElement?.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init }));
});

async function prepareMove(text: string) {
  await steer(text);
  await edit('A newer draft');
  await openPending();
  grip().focus();
  await moveKey(' ');
  await moveKey('Home');
  await moveKey('ArrowDown');
  await moveKey('Enter');
  expect(get('.steer-move-review').textContent).toContain('paused queue');
  expect(document.activeElement).toBe(get('.steer-move-review [tabindex]'));
  expect(bridge.withdraw).not.toHaveBeenCalled();
}

it('puts a live steer between the exact saved neighbors only after review and confirmed withdrawal', async () => {
  await mount();
  await take('First');
  await take('Last');
  const before = queued();
  await prepareMove('Inspect ☃\n  cleanup');
  expect((get('.steer-move-review select') as HTMLSelectElement).value).toBe('1');
  await moveKey('Enter', { repeat: true });
  expect(bridge.withdraw).not.toHaveBeenCalled();
  const finish = stallWithdrawal();
  const button = saveMove();
  await act(async () => { button.focus(); button.click(); button.click(); });
  expect(bridge.withdraw).toHaveBeenCalledExactlyOnceWith(receipt);
  expect(queued()).toEqual(before);
  await finish(true);
  expect(queued()).toEqual([before[0], expect.objectContaining({ text: 'Inspect ☃\n  cleanup' }), before[1]]);
  expect(review()).toBeNull();
  expect(field().value).toBe('A newer draft');
  expect(get('.pending-steers')).toBeNull();
  await finishRun();
  expect(get('.followup-queue-note').textContent).toContain('paused');
  expect(sends().map(([name]) => name)).toEqual(['steer_active_turn']);
});

it.each(['queued', 'direct'])('holds through a reload, resumes via explicit %s send, and stays resumed across restart', async kind => {
  await mount();
  await take('First');
  await prepareMove('Second');
  await click(saveMove());
  expect(queued()[1].heldOnRestore).toBe(true);
  const raw = localStorage.getItem(FOLLOWUPS_STORAGE_KEY);
  for (let i = 0; i < 2; i++) {
    await act(async () => root.render(null));
    await mount();
    expect(get('.followup-queue-count').textContent).toContain('Paused');
    expect(choose(1)).toBeNull();
    await finishRun();
    expect(localStorage.getItem(FOLLOWUPS_STORAGE_KEY)).toBe(raw);
    expect(get('.followup-queue-count').textContent).toContain('Paused');
    expect(sends()).toHaveLength(1);
  }
  if (kind === 'queued') await click(get('.followup-queue-send-next'));
  else {
    await edit('Manual resume');
    await submit();
  }
  expect(sends().map(([name]) => name)).toEqual(['steer_active_turn', 'send_prompt']);
  expect(queued().at(-1)?.text).toBe('Second');
  expect(queued().some(row => row.heldOnRestore)).toBe(false);
  await act(async () => root.render(null));
  await mount(idle());
  expect(get('.followup-queue-count').textContent).toContain('Queued');
  expect(queued().at(-1)?.text).toBe('Second');
  expect(sends()).toHaveLength(2);
});

it('does not release later withdrawals when an explicit send fails', async () => {
  await mount();
  await take('First');
  await prepareMove('Second');
  await click(saveMove());
  await finishRun();
  bridge.run.mockRejectedValueOnce(new Error('offline'));
  await click(get('.followup-queue-send-next'));
  expect(queued().map(item => item.text)).toEqual(['First', 'Second']);
  expect(queued()[1].heldOnRestore).toBe(true);
  await act(async () => root.render(null));
  await mount(idle());
  expect(get('.followup-queue-count').textContent).toContain('Paused');
});

it('cancels both pending gestures and review without withdrawing, sending or writing an empty bucket', async () => {
  await mount();
  await prepareMove('Keep pending');
  await moveKey('Escape');
  expect(document.activeElement).toBe(grip());
  for (const init of [{ repeat: true }, { isComposing: true }, { shiftKey: true }]) await moveKey('Enter', init);
  expect(grip().getAttribute('aria-pressed')).toBe('false');
  await moveKey('Enter');
  await moveKey('Escape');
  expect(grip().getAttribute('aria-pressed')).toBe('false');
  await moveKey('Enter');
  await act(async () => { window.dispatchEvent(new Event('blur')); });
  expect(grip().getAttribute('aria-pressed')).toBe('false');
  expect(bridge.withdraw).not.toHaveBeenCalled();
  expect(queued()).toEqual([]);
  expect(field().value).toBe('A newer draft');
  expect(sends()).toHaveLength(1);
});

it.each(['denied', 'injected', 'stale', 'competing save', 'storage event', 'blur', 'changed', 'no storage', 'finished', 'permission'])(
  'preserves the pending text and competing queue when a move is %s', async kind => {
    await mount();
    await take('First');
    const before = queued();
    await prepareMove('Pending text');
    const finish = stallWithdrawal();
    if (kind === 'stale') localStorage.setItem(FOLLOWUPS_STORAGE_KEY, 'unreviewed');
    await click(saveMove());
    if (kind === 'stale') {
      expect(bridge.withdraw).not.toHaveBeenCalled();
      expect(localStorage.getItem(FOLLOWUPS_STORAGE_KEY)).toBe('unreviewed');
      expect(get('.pending-steer pre').textContent).toBe('Pending text');
      return;
    }
    if (kind === 'injected') await inject('Pending text');
    if (kind === 'storage event') await act(async () => {
      window.dispatchEvent(new StorageEvent('storage', { key: FOLLOWUPS_STORAGE_KEY }));
    });
    if (kind === 'blur') await act(async () => {
      window.dispatchEvent(new Event('blur'));
      window.dispatchEvent(new Event('focus'));
    });
    if (kind === 'changed') await take('Keep this too');
    if (kind === 'finished') await finishRun();
    if (kind === 'permission') await emit({ type: 'permission_requested', request: {
      id: 'permission', action: 'read', target: 'Read project', session_id: SESSION_ID,
    } });
    if (kind === 'competing save') {
      const saved = localStorage.getItem(FOLLOWUPS_STORAGE_KEY)!;
      localStorage.setItem(FOLLOWUPS_STORAGE_KEY, saved.replace('First', 'Elsewhere'));
    }
    if (kind === 'no storage') vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => { throw Error('Denied'); });
    await finish(kind !== 'denied');
    expect(bridge.withdraw).toHaveBeenCalledExactlyOnceWith(receipt);
    if (kind === 'changed') expect(queued().map(item => item.text)).toEqual(['First', 'Keep this too']);
    else if (kind === 'competing save') expect(queued()[0].text).toBe('Elsewhere');
    else expect(queued()).toEqual(before);
    if (kind === 'denied') expect(get('.pending-steer pre').textContent).toBe('Pending text');
    else if (kind === 'injected') expect(review()).toBeNull();
    else expect(get('.steer-recovery pre').textContent).toBe('Pending text');
    expect(sends()).toHaveLength(1);
  });

it('does not restore queue consent on a round trip to another tab before acknowledgment', async () => {
  const other = session({ id: SESSION_ID_2, title: 'Another chat' });
  const sessions = [session(), other];
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
    openTabs: [{ id: 'First', sessionId: SESSION_ID }, { id: 'Second', sessionId: SESSION_ID_2 }],
    activeTabId: 'First',
  }));
  await mount(busy({ sessions }));
  await take('Wait here');
  const before = queued();
  await prepareMove('Remain private');
  const finish = stallWithdrawal();
  await click(saveMove());
  displayed = busy({ sessions, session: other, messages: [], steer_turn_id: null });
  await click(get('[role=tab][data-tab-id="Second"]'));
  expect(get('.pending-steers')).toBeNull();
  displayed = busy({ sessions });
  await click(get('[role=tab][data-tab-id="First"]'));
  await finish(true);
  expect(queued()).toEqual(before);
  expect(get('.steer-recovery pre').textContent).toBe('Remain private');
  expect(queueForSession(loadQueueStore(), SESSION_ID_2)).toEqual([]);
  expect(sends()).toHaveLength(1);
});

it.each([1, 3])('reviews only the lifted queued item with %i queued, even on repeated keys', async count => {
  await mount();
  for (let i = 0; i < count; i++) await take('Queued ' + i);
  const before = queued();
  await edit('Newer draft');
  const anchor = get('[data-queue-index="' + (count - 1) + '"] [data-queue-handle]');
  anchor.focus();
  await moveKey('Enter');
  await moveKey('Home');
  await moveKey('ArrowUp');
  expect(get('[data-steer-drop="selected"]')).not.toBeNull();
  await moveKey('Enter', { repeat: true });
  expect(confirm()).toBeNull();
  await moveKey(' ');
  expect(document.activeElement).toBe(get('.followup-steer-preview'));
  expect(document.activeElement?.textContent).toBe('Queued ' + (count - 1));
  expect(queued()).toEqual(before);
  await moveKey('Escape');
  expect(field().value).toBe('Newer draft');
  expect(sends()).toEqual([]);
  expect(bridge.withdraw).not.toHaveBeenCalled();
});

it('withdraws one admitted direct steer, keeps its original text and never overwrites a later draft', async () => {
  await mount();
  const text = '  stop here\n  another line  ';
  await steer(text);
  await edit('My next draft');
  expect(get('.pending-steers').textContent).not.toContain('another line');
  expect(review()).toBeNull();
  await openPending();
  expect(get('.pending-steer pre').textContent).toBe(text.trim());
  const button = withdrawal();
  const finish = stallWithdrawal();
  await act(async () => {
    button.focus();
    for (const init of [{ repeat: true }, { isComposing: true }, { shiftKey: true }]) {
      const event = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true, ...init });
      button.dispatchEvent(event);
      expect(event.defaultPrevented).toBe(true);
    }
    button.click();
    button.click();
  });
  expect(bridge.withdraw).toHaveBeenCalledExactlyOnceWith(receipt);
  expect(button.getAttribute('aria-disabled')).toBe('true');
  expect(get('[data-turn-id="turn-' + MESSAGE_ID_2 + '"]')).not.toBeNull();
  expect(review()).toBeNull();
  await finish(true);
  expect(get('.pending-steers')).toBeNull();
  expect(get('[data-turn-id="turn-' + MESSAGE_ID_2 + '"]')).toBeNull();
  expect(get('[data-turn-id="turn-' + MESSAGE_ID + '"]')).not.toBeNull();
  expect(review().textContent).toContain('Steer withdrawn');
  expect(document.activeElement).toBe(get('.steer-recovery summary'));
  expect(restoreSteer().disabled).toBe(true);
  expect(field().value).toBe('My next draft');
  expect(queued()).toEqual([]);
  await finishRun();
  expect(bridge.delivered).not.toHaveBeenCalled();
  expect(field().value).toBe('My next draft');
  await edit('');
  await click(restoreSteer());
  expect(field().value).toBe(text);
  expect(sends()).toHaveLength(1);
});

it('moves a confirmed withdrawal only by explicit choice to the unchanged, paused queue', async () => {
  await mount();
  await take('Remains first');
  await steer('Move me');
  await edit('Keep editing');
  expect(host.querySelectorAll('.pending-steers')).toHaveLength(1);
  expect(host.querySelectorAll('.followup-queue')).toHaveLength(1);
  await openPending();
  await click(withdrawal());
  expect(queued().map((item) => item.text)).toEqual(['Remains first']);
  await edit('Keep editing');
  const add = addWithdrawn()!;
  await act(async () => { add.click(); add.click(); });
  expect(queued().map((item) => item.text)).toEqual(['Remains first', 'Move me']);
  expect(queued()[1].heldOnRestore).toBe(true);
  expect(review()).toBeNull();
  expect(field().value).toBe('Keep editing');
  await finishRun();
  expect(get('.followup-queue-note').textContent).toContain('paused');
  expect(queued()).toHaveLength(2);
  expect(sends()).toHaveLength(1);
});

it.each(['changed', 'unavailable', 'full'])('retains a withdrawal when the queue is %s', async (reason) => {
  await mount();
  if (reason === 'full') for (let i = 0; i < MAX_QUEUE_ITEMS; i++) await take('Stay ' + i);
  await steer('Hold this here');
  await openPending();
  await click(withdrawal());
  if (reason === 'changed') localStorage.setItem(FOLLOWUPS_STORAGE_KEY, '{bad');
  if (reason === 'unavailable') vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => { throw Error('Denied'); });
  const previous = localStorage.getItem(FOLLOWUPS_STORAGE_KEY);
  await click(addWithdrawn()!);
  expect(localStorage.getItem(FOLLOWUPS_STORAGE_KEY)).toBe(previous);
  expect(get('.steer-recovery-preview').textContent).toBe('Hold this here');
  expect(bridge.withdraw).toHaveBeenCalledOnce();
  expect(sends()).toHaveLength(1);
});

it('withdraws a non-head queued steer without replacing, removing or auto-draining any item', async () => {
  await mount();
  await take('First');
  await take('Withdraw me');
  const original = queued();
  const raw = localStorage.getItem(FOLLOWUPS_STORAGE_KEY);
  await edit('Another draft');
  await showReview(1);
  await click(confirm());
  await act(async () => { withdrawQueued().focus(); withdrawQueued().click(); });
  expect(bridge.withdraw).toHaveBeenCalledExactlyOnceWith(receipt);
  expect(withdrawQueued()).toBeNull();
  expect(review()).toBeNull();
  expect(field().value).toBe('Another draft');
  expect(document.activeElement).toBe(choose(1));
  expect(get('.followup-queue-note').textContent).toContain('paused');
  expect(localStorage.getItem(FOLLOWUPS_STORAGE_KEY)).toBe(raw);
  await finishRun();
  expect(queued()).toEqual(original);
  expect(bridge.delivered).not.toHaveBeenCalled();
  expect(sends()).toHaveLength(1);
});

it.each(['direct', 'queued'])('gives injection precedence over a late %s withdrawal reply', async (kind) => {
  await mount();
  const finish = stallWithdrawal();
  if (kind === 'direct') {
    await steer('Claimed');
    await openPending();
    await click(withdrawal());
  } else {
    await take('Claimed');
    await showReview();
    await click(confirm());
    await click(withdrawQueued());
  }
  expect(bridge.withdraw).toHaveBeenCalledExactlyOnceWith(receipt);
  await inject('Claimed');
  await finish(true);
  expect(queued()).toEqual([]);
  expect(review()).toBeNull();
  expect(get('.pending-steers')).toBeNull();
  expect(get('[data-turn-id="turn-' + MESSAGE_ID_2 + '"]')).not.toBeNull();
  await finishRun();
  expect(bridge.delivered).not.toHaveBeenCalled();
  expect(sends()).toHaveLength(1);
});

it.each([true, false])('waits through turn completion for the pending withdrawal result %s', async (ack) => {
  await mount();
  const finish = stallWithdrawal();
  bridge.delivered.mockResolvedValueOnce(false);
  await steer('Wait for the receipt');
  await openPending();
  await click(withdrawal());
  await finishRun();
  expect(bridge.delivered).not.toHaveBeenCalled();
  expect(review()).toBeNull();
  await finish(ack);
  expect(bridge.delivered).toHaveBeenCalledTimes(ack ? 0 : 1);
  expect(review().textContent).toContain(ack ? 'Steer withdrawn' : 'Steer not applied');
  expect(!!addWithdrawn()).toBe(ack);
  expect(sends()).toHaveLength(1);
});

it.each(['refused', 'legacy', 'malformed'])('does not discard, retry or requeue a %s withdrawal', async (reason) => {
  await mount();
  if (reason === 'legacy') bridge.withdraw.mockRejectedValueOnce('PRIVATE unknown method');
  else bridge.withdraw.mockResolvedValueOnce(reason === 'refused' ? false : 'true');
  await steer('Still pending');
  await openPending();
  await click(withdrawal());
  expect(withdrawal().getAttribute('aria-disabled')).toBe('true');
  await click(withdrawal());
  expect(bridge.withdraw).toHaveBeenCalledExactlyOnceWith(receipt);
  expect(host.textContent).not.toContain('PRIVATE');
  expect(review()).toBeNull();
  expect(queued()).toEqual([]);
  await finishRun();
  expect(bridge.delivered).toHaveBeenCalledOnce();
  expect(review().textContent).toContain('Steer delivery unconfirmed');
  expect(addWithdrawn()).toBeUndefined();
  expect(sends()).toHaveLength(1);
});

it('releases verification after a lost withdrawal response and ignores a later acknowledgement', async () => {
  await mount();
  const finish = stallWithdrawal();
  await steer('One verification only');
  await openPending();
  vi.useFakeTimers();
  try {
    await click(withdrawal());
    await act(async () => { await vi.advanceTimersByTimeAsync(10_001); });
    expect(withdrawal().getAttribute('aria-disabled')).toBe('true');
    expect(bridge.delivered).not.toHaveBeenCalled();
  } finally {
    vi.useRealTimers();
  }
  await finish(true);
  await finishRun();
  expect(bridge.delivered).toHaveBeenCalledOnce();
  expect(review().textContent).toContain('Steer delivery unconfirmed');
  expect(addWithdrawn()).toBeUndefined();
  expect(queued()).toEqual([]);
  expect(sends()).toHaveLength(1);
});

it('keeps withdrawn expanded command text in memory only', async () => {
  commands = [{ name: 'inspect', template: 'expanded $ARGUMENTS', hint: null, description: 'Inspect', builtin: false }];
  await mount();
  await steer('/inspect once');
  await openPending();
  expect(grip()).toBeNull();
  await click(withdrawal());
  expect(restoreSteer()).toBeNull();
  expect(addWithdrawn()).toBeUndefined();
  expect(get('.steer-recovery-preview').textContent).toBe('expanded once');
  expect(JSON.stringify(localStorage)).not.toContain('expanded once');
  await click(discardSteer());
  await finishRun();
  expect(review()).toBeNull();
  expect(queued()).toEqual([]);
  expect(sends()).toHaveLength(1);
});

it('rejects stale receipt buttons and keeps late withdrawal only in its original chat', async () => {
  const other = session({ id: SESSION_ID_2, title: 'Other chat' });
  const sessions = [session(), other];
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
    openTabs: [{ id: 'First', sessionId: SESSION_ID }, { id: 'Second', sessionId: SESSION_ID_2 }],
    activeTabId: 'First',
  }));
  await mount(busy({ sessions }));
  await steer('Only in the first chat');
  await openPending();
  const button = withdrawal();
  const finish = stallWithdrawal();
  await click(button);
  displayed = busy({ sessions, session: other, messages: [], steer_turn_id: null });
  await click(get('[role=tab][data-tab-id="Second"]'));
  await edit('Only in the second chat');
  await click(button);
  await finish(true);
  expect(review()).toBeNull();
  expect(get('.pending-steers')).toBeNull();
  expect(field().value).toBe('Only in the second chat');
  expect(document.activeElement).toBe(field());
  expect(bridge.withdraw).toHaveBeenCalledExactlyOnceWith(receipt);
  displayed = busy({ sessions });
  await click(get('[role=tab][data-tab-id="First"]'));
  expect(review().textContent).toContain('Steer withdrawn');
  expect(get('.steer-recovery-preview').textContent).toBe('Only in the first chat');
  expect(sends()).toHaveLength(1);
});

it('keeps a missed direct steer outside a full queue and restores it only on an explicit choice', async () => {
  await mount();
  for (let i = 0; i < MAX_QUEUE_ITEMS; i++) await take('Unrelated ' + i);
  const prior = queued();
  expect(prior).toHaveLength(MAX_QUEUE_ITEMS);
  const text = '  Recover me  \n second line  ';
  await steer(text);
  expect(field().value).toBe('');
  expect(review()).toBeNull();
  bridge.delivered.mockResolvedValueOnce(false);
  await finishRun();
  expect(bridge.delivered).toHaveBeenCalledExactlyOnceWith({
    request: { ...owner, message_id: MESSAGE_ID_2, prompt: text.trim() },
  });
  expect(queued()).toEqual(prior);
  expect(get('.followup-queue-note').textContent).toContain('paused');
  expect(review().textContent).toContain('Steer not applied');
  await click(get('.steer-recovery summary'));
  expect(get('.steer-recovery-preview').textContent).toBe(text.trim());
  expect(field().value).toBe('');
  expect(restoreSteer().disabled).toBe(false);
  const repeat = new KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', repeat: true, bubbles: true, cancelable: true });
  await act(async () => { restoreSteer().dispatchEvent(repeat); });
  expect(repeat.defaultPrevented).toBe(true);
  await click(restoreSteer());
  expect(review()).toBeNull();
  expect(field().value).toBe(text);
  expect(loadDrafts()[draftStorageKey(SESSION_ID)]).toBe(text);
  await submit({ repeat: true });
  expect(field().value).toBe(text);
  expect(queued()).toEqual(prior);
  expect(sends().map(([name]) => name)).toEqual(['steer_active_turn']);
});

it.each(['saved', 'unknown', 'offline', 'cancelled'])('checks direct receipt once without replay on %s', async result => {
  await mount();
  const prompt = 'Verify delivery';
  await steer(prompt);
  const external = localStorage.getItem(FOLLOWUPS_STORAGE_KEY);
  if (result === 'offline') bridge.delivered.mockRejectedValueOnce('Unavailable');
  else bridge.delivered.mockResolvedValueOnce(result === 'saved' ? true : result === 'unknown' ? null : false);
  displayed = idle();
  await emit({ type: 'turn_finished', session_id: SESSION_ID, reason: result === 'cancelled' ? 'cancelled' : 'completed', steps: 2 });
  expect(bridge.delivered).toHaveBeenCalledExactlyOnceWith({
    request: { ...owner, message_id: MESSAGE_ID_2, prompt },
  });
  expect(localStorage.getItem(FOLLOWUPS_STORAGE_KEY)).toBe(external);
  expect(sends()).toHaveLength(1);
  expect(field().value).toBe('');
  if (result === 'saved') expect(review()).toBeNull();
  else {
    expect(review().textContent).toContain(result === 'cancelled' ? 'Steer not applied' : 'Steer delivery unconfirmed');
    expect(get('.steer-recovery-preview').textContent).toBe(prompt);
    await click(discardSteer());
    expect(review()).toBeNull();
  }
  expect(sends()).toHaveLength(1);
});

it('accepts an exact early injection and ignores unrelated session IDs or mismatched text', async () => {
  let resolve!: (receipt: typeof accepted) => void;
  bridge.steer.mockReturnValueOnce(new Promise(done => { resolve = done; }));
  await mount();
  await steer('early');
  await inject('early');
  await act(async () => resolve(accepted));
  await finishRun();
  expect(review()).toBeNull();
  expect(bridge.delivered).not.toHaveBeenCalled();
  expect(queued()).toEqual([]);
});

it('does not treat wrong message, text or chat as proof or let a late event restart a completed run', async () => {
  await mount();
  await steer('literal');
  await inject('literal', MESSAGE_ID);
  await inject('literal', MESSAGE_ID_2, SESSION_ID_2);
  await inject('similar');
  await finishRun();
  expect(bridge.delivered).toHaveBeenCalledOnce();
  expect(review()).not.toBeNull();
  await inject('literal');
  expect(review()).toBeNull();
  expect(bridge.resolve).not.toHaveBeenCalled();
  expect(queued()).toEqual([]);
  expect(sends()).toHaveLength(1);
});

it('reserves before expansion and never evicts older direct steers to admit another', async () => {
  await mount();
  for (let i = 0; i < 5; i++) {
    bridge.steer.mockResolvedValueOnce({ ...accepted, message_id: '11111111-1111-4111-8111-11111111111' + i });
    await steer('Message ' + i);
  }
  await steer('/secret TEST_LOCAL');
  expect(field().value).toBe('/secret TEST_LOCAL');
  expect(bridge.steer).toHaveBeenCalledTimes(5);
  await steer('Do not consume');
  expect(field().value).toBe('Do not consume');
  expect(bridge.steer).toHaveBeenCalledTimes(5);
  await finishRun();
  expect(bridge.delivered).toHaveBeenCalledTimes(5);
  expect(review().textContent).toContain('Review (5)');
  expect(get('.steer-recovery-preview').textContent).toBe('Message 0');
  expect(restoreSteer().disabled).toBe(true);
  await click(discardSteer());
  expect(get('.steer-recovery-preview').textContent).toBe('Message 1');
  expect(field().value).toBe('Do not consume');
  expect(sends()).toHaveLength(5);
});

it('retires the optimistic direct card even while the final transcript is still loading', async () => {
  await mount();
  await steer('Not confirmed');
  const pending = () => get('[data-turn-id="turn-' + MESSAGE_ID_2 + '"]');
  expect(pending()).not.toBeNull();
  const invoke = bridge.invoke.getMockImplementation()!;
  let finish!: (value: WorkspaceSnapshot) => void;
  bridge.invoke.mockImplementation((name: string, payload: unknown) =>
    name === 'bootstrap' ? new Promise(resolve => { finish = resolve; }) : invoke(name, payload));
  bridge.delivered.mockResolvedValueOnce(false);
  await finishRun();
  expect(pending()).toBeNull();
  expect(queued()).toEqual([]);
  await act(async () => finish(displayed));
  expect(get('.steer-recovery-preview').textContent).toBe('Not confirmed');
  expect(sends()).toHaveLength(1);
});

it('does not overwrite a draft edited after admission, including editing back to empty', async () => {
  let resolve!: (receipt: typeof accepted) => void;
  bridge.steer.mockReturnValueOnce(new Promise(done => { resolve = done; }));
  await mount();
  await steer('Keep this');
  await edit('A newer draft');
  field().setSelectionRange(2, 7);
  await act(async () => resolve(accepted));
  bridge.delivered.mockResolvedValueOnce(false);
  await finishRun();
  expect(field().value).toBe('A newer draft');
  expect(restoreSteer().disabled).toBe(true);
  await click(restoreSteer());
  expect(field().value).toBe('A newer draft');
  expect(field().value.substring(field().selectionStart, field().selectionEnd)).toBe('newer');
  await edit('');
  expect(field().value).toBe('');
  expect(restoreSteer().disabled).toBe(false);
  await click(restoreSteer());
  expect(field().value).toBe('Keep this');
});

it('does not replace another window’s saved draft during a delayed admission', async () => {
  let resolve!: (receipt: typeof accepted) => void;
  bridge.steer.mockReturnValueOnce(new Promise(done => { resolve = done; }));
  await mount();
  await steer('First window');
  const newer = { [draftStorageKey(SESSION_ID)]: 'Second window', [draftStorageKey(SESSION_ID_2)]: 'Do not change' };
  writeOtherDrafts(newer);
  expect(loadDrafts()).toEqual(newer);
  await act(async () => resolve(accepted));
  expect(loadDrafts()).toEqual(newer);
  expect(field().value).toBe('First window');
  expect(queued()).toEqual([]);
});

it('keeps a recovery on a write failure or external edit and preserves other saved drafts on success', async () => {
  await mount();
  await steer('My request');
  bridge.delivered.mockResolvedValueOnce(false);
  await finishRun();
  const other = { [draftStorageKey(SESSION_ID_2)]: 'Elsewhere' };
  saveDrafts({ ...other, [draftStorageKey(SESSION_ID)]: 'Someone else' });
  await click(restoreSteer());
  expect(loadDrafts()[draftStorageKey(SESSION_ID)]).toBe('Someone else');
  expect(field().value).toBe('');
  saveDrafts(other);
  const set = Storage.prototype.setItem;
  const fail = vi.spyOn(Storage.prototype, 'setItem').mockImplementation(function (this: Storage, key, value) {
    if (key === DRAFTS_STORAGE_KEY) throw Error('Quota exceeded');
    return set.call(this, key, value);
  });
  await click(restoreSteer());
  expect(field().value).toBe('');
  expect(review()).not.toBeNull();
  fail.mockRestore();
  await click(restoreSteer());
  expect(field().value).toBe('My request');
  expect(loadDrafts()).toEqual({ ...other, [draftStorageKey(SESSION_ID)]: 'My request' });
  expect(review()).toBeNull();
});

it('keeps expanded templates inert and never reruns them through a draft or queue', async () => {
  commands = [{ name: 'inspect', template: 'expanded $ARGUMENTS', hint: null, description: 'Inspect', builtin: false }];
  await mount();
  await steer('/inspect hello');
  expect(bridge.steer).toHaveBeenCalledExactlyOnceWith({
    request: { ...owner, turn_id: run, prompt: 'expanded hello' },
  });
  await finishRun();
  expect(restoreSteer()).toBeNull();
  expect(get('.steer-recovery-preview').textContent).toBe('expanded hello');
  expect(get('[aria-label="Copy steer text"]')).not.toBeNull();
  expect(field().value).toBe('');
  expect(queued()).toEqual([]);
  expect(sends()).toHaveLength(1);
});

it('keeps legacy cancellation fallback for a host without direct receipts', async () => {
  const old = busy();
  delete old.steer_turn_id;
  await mount(old);
  await steer('Legacy retained');
  displayed = snapshot();
  await emit({ type: 'turn_finished', session_id: SESSION_ID, reason: 'cancelled', steps: 1 });
  expect(queued().map(item => item.text)).toEqual(['Legacy retained']);
  expect(bridge.delivered).not.toHaveBeenCalled();
  expect(sends().map(([name]) => name)).toEqual(['steer_prompt']);
});

it.each(['same', 'replaced', 'running'])('keeps a hidden direct steer with its exact owner on return to a %s chat', async kind => {
  const other = session({ id: SESSION_ID_2, title: 'Second chat' });
  const sessions = [session(), other];
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
    openTabs: [{ id: 'First', sessionId: SESSION_ID }, { id: 'Second', sessionId: SESSION_ID_2 }],
    activeTabId: 'First',
  }));
  await mount(busy({ sessions }));
  await steer('Recover only here');
  displayed = busy({ sessions, session: other, messages: [], steer_turn_id: null });
  await click(get('[role=tab][data-tab-id="Second"]'));
  expect(get('[role=tab][aria-selected=true]').dataset.tabId).toBe('Second');
  await edit('Other draft');
  displayed = { ...idle(), session: other, sessions };
  bridge.delivered.mockResolvedValueOnce(false);
  await emit({ type: 'turn_finished', session_id: SESSION_ID, reason: 'cancelled', steps: 2 });
  expect(bridge.delivered).toHaveBeenCalledExactlyOnceWith({
    request: { ...owner, message_id: MESSAGE_ID_2, prompt: 'Recover only here' },
  });
  expect(field().value).toBe('Other draft');
  expect(review()).toBeNull();
  expect(host.textContent).not.toContain('Recover only here');
  const first = kind === 'replaced' ? session({ created_at: owner.created_at + 1 }) : session();
  displayed = {
    ...(kind === 'running' ? busy({ steer_turn_id: MESSAGE_ID }) : idle()),
    session: first, sessions: [first, other],
  };
  const latestLoad = () => bridge.invoke.mock.calls.filter(([name]) => name === 'load_session').at(-1);
  if (kind === 'replaced') {
    await click(get('[role=tab][data-tab-id="First"]'));
    expect(latestLoad()).toEqual(['load_session', {
      sessionId: SESSION_ID, target: { workspace: owner.workspace_path, created_at: owner.created_at, parent_id: null },
    }]);
    expect(get('[role=tab][aria-selected=true]').dataset.tabId).toBe('Second');
    expect(field().value).toBe('Other draft');
    expect(review()).toBeNull();
    expect(host.textContent).not.toContain('Recover only here');
    // Let the native inventory confirm the changed creation while the
    // second tab still owns the display. Only a fresh click may open it.
    const refreshed = displayed;
    displayed = { ...refreshed, session: other };
    const clock = vi.spyOn(Date, 'now').mockReturnValue(Date.now() + 2_000);
    try {
      await act(async () => { window.dispatchEvent(new Event('focus')); });
    } finally {
      clock.mockRestore();
    }
    displayed = refreshed;
  }
  await click(get('[role=tab][data-tab-id="First"]'));
  expect(latestLoad()).toEqual(['load_session', {
    sessionId: SESSION_ID, target: { workspace: owner.workspace_path, created_at: first.created_at, parent_id: null },
  }]);
  expect(get('[role=tab][aria-selected=true]').dataset.tabId).toBe('First');
  expect(field().value).toBe('');
  if (kind === 'replaced') {
    expect(review()).toBeNull();
    expect(host.textContent).not.toContain('Recover only here');
  } else {
    expect(get('.steer-recovery-preview').textContent).toBe('Recover only here');
    if (kind === 'running') {
      expect(restoreSteer().disabled).toBe(true);
      await click(restoreSteer());
      expect(field().value).toBe('');
      await finishRun();
    }
    expect(restoreSteer().disabled).toBe(false);
    await click(restoreSteer());
    expect(field().value).toBe('Recover only here');
  }
  expect(loadDrafts()[draftStorageKey(SESSION_ID_2)]).toBe('Other draft');
  expect(bridge.delivered).toHaveBeenCalledOnce();
  expect(sends()).toHaveLength(1);
  expect(queued()).toEqual([]);
});

it('checks only once for a late direct receipt after cancellation and ignores a stale lookup after proof', async () => {
  let admit!: (receipt: typeof accepted) => void;
  let checked!: (result: boolean) => void;
  bridge.steer.mockReturnValueOnce(new Promise(resolve => { admit = resolve; }));
  bridge.delivered.mockReturnValueOnce(new Promise(resolve => { checked = resolve; }));
  await mount();
  await steer('Admission pending');
  await edit('Keep the edit');
  await finishRun();
  expect(bridge.delivered).not.toHaveBeenCalled();
  await act(async () => admit(accepted));
  expect(bridge.delivered).toHaveBeenCalledExactlyOnceWith({
    request: { ...owner, message_id: MESSAGE_ID_2, prompt: 'Admission pending' },
  });
  await inject('Admission pending');
  await act(async () => checked(false));
  expect(bridge.resolve).not.toHaveBeenCalled();
  expect(review()).toBeNull();
  expect(field().value).toBe('Keep the edit');
  expect(queued()).toEqual([]);
  expect(sends()).toHaveLength(1);
});

it('preserves the submitted text as uncertain if admission failed after the user made a new draft', async () => {
  let reject!: () => void;
  bridge.steer.mockReturnValueOnce(new Promise((_, fail) => { reject = () => fail(Error('Failed')); }));
  await mount();
  await steer('Original');
  await edit('Replacement');
  await act(async () => reject());
  expect(review().textContent).toContain('Steer delivery unconfirmed');
  expect(get('.steer-recovery-preview').textContent).toBe('Original');
  expect(restoreSteer().disabled).toBe(true);
  await finishRun();
  expect(field().value).toBe('Replacement');
  expect(restoreSteer().disabled).toBe(true);
  expect(queued()).toEqual([]);
  expect(sends()).toHaveLength(1);
});

it('drops window-local receipts on unmount without writing history or replaying', async () => {
  let resolve!: (saved: boolean) => void;
  bridge.delivered.mockReturnValueOnce(new Promise(done => { resolve = done; }));
  await mount();
  await steer('Window-local');
  await finishRun();
  expect(bridge.delivered).toHaveBeenCalledOnce();
  await act(async () => root.render(null));
  const prior = { ...localStorage };
  await act(async () => resolve(true));
  expect({ ...localStorage }).toEqual(prior);
  expect(sends()).toHaveLength(1);
});

it('refines a multilingual queue phrase without changing either the row or the active draft', async () => {
  await mount();
  const phrase = 'İstanbul\n\tCafe\u0301';
  await take('First İstanbul café');
  await take('token=sample ' + phrase);
  await take('Second ' + phrase);
  const before = queued();
  await edit('Working 🪴');
  await searchQueue('i\u0307stan');
  await pickerKey('ArrowDown');
  const query = 'i\u0307stanbul café';
  await act(async () => { setFieldValue(picker()!, query, query.length); });
  const match = get('.queue-picker [aria-selected=true]');
  expect(match.textContent).toContain('#3');
  expect(match.querySelector('mark')?.textContent).toBe(phrase);
  expect(get('.queue-picker').textContent).not.toContain('token=sample');
  await pickerKey('Enter', { shiftKey: true });
  expect((get('.followup-queue-edit-input') as HTMLTextAreaElement).value).toBe('Second ' + phrase);
  expect(queued()).toEqual(before);
  expect(field().value).toBe('Working 🪴');
  expect(sends()).toEqual([]);
});

const copyRemoved = () => get('[aria-label="Copy removed text"]');
const restoreRemoved = () => get('[aria-label="Restore to composer"]');
const activateRemoved = (button: HTMLElement) => act(async () => { button.focus(); button.click(); });

async function failQueueUndo(clear = false, typed = '') {
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  await mount();
  await take('Original queued');
  await take('Second queued');
  await click(get(clear ? '[aria-label="Clear queued prompts"]' : '[aria-label="Remove queued prompt 1"]'));
  if (typed) await edit(typed);
  const set = Storage.prototype.setItem;
  const fail = vi.spyOn(Storage.prototype, 'setItem').mockImplementation(function (this: Storage, key, value) {
    if (key === FOLLOWUPS_STORAGE_KEY) throw new DOMException('Synthetic quota', 'QuotaExceededError');
    return set.call(this, key, value);
  });
  await activateRemoved(get('[data-queue-undo]'));
  fail.mockRestore();
  expect(queued().map(row => row.text)).toEqual(clear ? [] : ['Second queued']);
  expect(sends()).toEqual([]);
  expect(field().value).toBe(typed);
  expect(host.textContent).not.toContain('Original queued');
  expect(Object.values(localStorage).some(value => value.includes('Original queued'))).toBe(false);
  expect(document.activeElement).toBe(copyRemoved());
}

it('keeps ordinary Undo exact and paused without offering removed text recovery', async () => {
  await mount();
  await take('Original queued');
  await take('Second queued');
  await click(get('[aria-label="Remove queued prompt 1"]'));
  await click(get('[data-queue-undo]'));
  expect(queued().map(row => row.text)).toEqual(['Original queued', 'Second queued']);
  expect(host.textContent).toContain('Queue restored and paused');
  expect(restoreRemoved()).toBeNull();
  expect(copyRemoved()).toBeNull();
  expect(sends()).toEqual([]);
});

it('offers explicit composer recovery after failed Undo without sending the remaining row', async () => {
  await failQueueUndo();
  const oldCopy = copyRemoved();
  await activateRemoved(restoreRemoved());
  expect(field().value).toBe('Original queued');
  expect(loadDrafts()[draftStorageKey(SESSION_ID)]).toBe('Original queued');
  expect(document.activeElement).toBe(field());
  expect(copyRemoved()).toBeNull();
  expect(restoreRemoved()).toBeNull();
  expect(oldCopy.isConnected).toBe(false);
  await finishRun();
  expect(queued().map(row => row.text)).toEqual(['Second queued']);
  expect(sends()).toEqual([]);
});

it.each([true, false])('copies removed text only on request after failed Undo, clear all %s', async clear => {
  const copy = vi.fn(async (_text: string) => {});
  const original = Object.getOwnPropertyDescriptor(navigator, 'clipboard');
  Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText: copy } });
  try {
    await failQueueUndo(clear, clear ? '' : 'New draft');
    expect(restoreRemoved()).toBeNull();
    expect(copy).not.toHaveBeenCalled();
    const button = copyRemoved();
    await activateRemoved(button);
    await activateRemoved(button);
    expect(copy.mock.calls).toEqual([[clear ? 'Original queued\n\nSecond queued' : 'Original queued']]);
    expect(copyRemoved()).toBeNull();
    expect(field().value).toBe(clear ? '' : 'New draft');
    await finishRun();
    expect(queued().map(row => row.text)).toEqual(clear ? [] : ['Second queued']);
    expect(sends()).toEqual([]);
  } finally {
    if (original) Object.defineProperty(navigator, 'clipboard', original);
    else Reflect.deleteProperty(navigator, 'clipboard');
  }
});

it.each(['composer', 'peer draft', 'peer queue', 'expired', 'hidden', 'unavailable'])(
  'refuses a stale restore of removed text after failed Undo and a %s change', async kind => {
    await failQueueUndo();
    const restore = restoreRemoved();
    expect(restore).not.toBeNull();
    if (kind === 'composer') await edit('New local draft');
    if (kind === 'peer draft') writeOtherDrafts({ [draftStorageKey(SESSION_ID)]: 'Other window' });
    if (kind === 'peer queue') {
      const current = loadQueueStore();
      const target = queued()[0].target;
      saveQueueStore(enqueuePrompt(current, SESSION_ID, 'Peer queue', { typed: true, target }).store);
      await act(async () => { window.dispatchEvent(new StorageEvent('storage', { key: FOLLOWUPS_STORAGE_KEY })); });
    }
    if (kind === 'expired') vi.spyOn(Date, 'now').mockReturnValue(Date.now() + 8_001);
    if (kind === 'hidden') vi.spyOn(document, 'hasFocus').mockReturnValue(false);
    if (kind === 'unavailable') vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => { throw Error('Quota'); });
    await activateRemoved(restore);
    expect(field().value).toBe(kind === 'composer' ? 'New local draft' : '');
    expect(loadDrafts()[draftStorageKey(SESSION_ID)]).toBe(
      kind === 'peer draft' ? 'Other window' : kind === 'composer' ? 'New local draft' : undefined,
    );
    expect(queued().map(row => row.text)).toEqual(
      kind === 'peer queue' ? ['Second queued', 'Peer queue'] : ['Second queued'],
    );
    if (kind === 'peer queue') expect(copyRemoved()).toBeNull();
    if (kind === 'unavailable') expect(copyRemoved()).not.toBeNull();
    expect(sends()).toEqual([]);
  },
);

it('keeps removed text recovery inert during a permission request after failed Undo', async () => {
  await failQueueUndo();
  const restore = restoreRemoved();
  await emit({ type: 'permission_requested', request: livePermission });
  expect(get('[data-decision=allow]')).not.toBeNull();
  await activateRemoved(restore);
  expect(permissionActions()).toEqual([]);
  expect(field().value).toBe('');
  expect(loadDrafts()[draftStorageKey(SESSION_ID)]).toBeUndefined();
  expect(queued().map(row => row.text)).toEqual(['Second queued']);
  expect(sends()).toEqual([]);
});
