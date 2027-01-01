// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { QueuedFollowUpsProps } from '../components/QueuedFollowUps';
import type { AgentEvent, DraftCheckout, NewThreadSelection, WorkspaceSnapshot, WorktreeCreateResult, WorktreeList } from '../contract';
import { CHECKOUT_CHOICES_KEY, checkoutChoices, saveCheckoutChoice } from '../lib/worktreeChoice';
import { PREFS_STORAGE_KEY } from '../lib/preferences';
import { ACCESS_MODE_STORAGE_KEY, loadAccessModes } from '../lib/accessMode';
import { DRAFTS_STORAGE_KEY, loadDrafts, loadPromptHistory, saveDrafts, savePromptHistory } from '../lib/drafts';
import { MAX_UNSENT_MESSAGES } from '../lib/sendRecovery';
import { FOLLOWUPS_STORAGE_KEY, loadQueueStore, markPromptRecall, MAX_QUEUE_ITEMS, type QueuedPrompt } from '../lib/followups';
import { setFieldValue } from '../lib/fieldEdit';
import * as revisions from '../lib/reviewCommentRevision';
import { NEW_THREAD_DRAFT_STORAGE_KEY } from '../lib/newThreadDraft';
import { WORKSPACE_DRAFTS_KEY, draftAt, loadWorkspaceDrafts, saveWorkspaceDrafts } from '../lib/workspaceDrafts';
import { writeOtherDrafts, model, session, snapshot, SESSION_ID, SESSION_ID_2 } from './fixtures';

const bridge = vi.hoisted(() => ({
  invoke: vi.fn(), send: vi.fn(), restore: vi.fn(),
  queue: null as QueuedFollowUpsProps | null,
  agent: null as null | ((event: { payload: AgentEvent }) => void),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: bridge.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, receive: typeof bridge.agent) => {
    if (name === 'agent-event') bridge.agent = receive;
    return () => {};
  },
}));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
vi.mock('../components/QueuedFollowUps', async (load) => {
  const actual = await load<typeof import('../components/QueuedFollowUps')>();
  return {
    QueuedFollowUps: (props: QueuedFollowUpsProps) => {
      bridge.queue = props;
      return createElement(actual.QueuedFollowUps, props);
    },
  };
});

const alpha = '/work/alpha';
const bravo = '/work/bravo';
const queue = [{ id: 'first', text: 'Review the notes', createdAt: 10 }];
const choice = {
  agent: 'coach', modelId: 'base', baselineModelId: 'base',
  effectiveModelId: 'special', effort: 'default' as const,
};

function pending(workspace = alpha, patch: Partial<WorkspaceSnapshot> = {}) {
  return snapshot({
    workspace_path: workspace, session: null, sessions: [], model_id: 'base', base_model_id: 'base',
    models: [model({ id: 'base' }), model({ id: 'special' })],
    agents: [{ name: 'coach', model: 'special', scope: 'global', tools: 'all', mode: 'primary', description: 'Coach' }],
    ...patch,
  });
}

let displayed: WorkspaceSnapshot;
let container: HTMLDivElement;
let root: Root;
const initialScroll = Element.prototype.scrollIntoView;
beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  localStorage.clear();
  displayed = pending();
  bridge.agent = null;
  bridge.queue = null;
  bridge.restore.mockReset().mockImplementation((selection: NewThreadSelection) => {
    displayed = {
      ...displayed,
      base_model_id: selection.model_id,
      agent: selection.agent,
      model_id: selection.agent === 'coach' ? 'special' : selection.model_id,
      reasoning_effort: selection.effort === 'default' ? null : selection.effort ?? null,
    };
    return displayed;
  });
  bridge.send.mockReset().mockResolvedValue({ session_id: SESSION_ID, created_workspace: alpha });
  bridge.invoke.mockReset().mockImplementation(async (name: string, args) => {
    switch (name) {
      case 'bootstrap': return displayed;
      case 'restore_new_thread_selection': return bridge.restore(args.selection);
      case 'set_reasoning_effort': return { ...displayed, reasoning_effort: args.effort };
      case 'send_prompt': return bridge.send();
      case 'open_workspace':
      case 'open_worktree':
        displayed = pending(args.path);
        return displayed;
      case 'begin_new_thread':
        displayed = pending(displayed.workspace_path);
        return displayed;
      case 'get_home_overview': return { workspace_path: displayed.workspace_path, sessions: [], projects: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_projects':
        return [alpha, bravo].map((path) => ({ path, name: path.split('/').at(-1), session_count: 2, updated_at: 33 }));
      case 'list_empty_sessions':
      case 'pending_questions':
      case 'pending_secret_requests': return [];
      default: throw Error('Unexpected native request ' + name);
    }
  });
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  Element.prototype.scrollIntoView = initialScroll;
  vi.unstubAllGlobals();
  localStorage.clear();
});

const input = () => container.querySelector<HTMLTextAreaElement>('.composer-input')!;
const queueView = () => container.querySelector('[data-testid="followup-queue"]');
const access = () => container.querySelector<HTMLElement>('.composer-access-trigger')?.dataset.accessMode;
const agent = () => container.querySelector<HTMLElement>('.composer-agent-trigger')?.dataset.agent;
const calls = (name: string) => bridge.invoke.mock.calls.filter(([cmd]) => name === cmd);
const mount = async () => act(async () => root.render(createElement(App)));
const click = async (selector: string) => act(async () => container.querySelector<HTMLElement>(selector)!.click());
const button = async (label: string) => act(async () =>
  Array.from(document.querySelectorAll('button')).find((entry) => entry.textContent === label)!.click());
async function project(workspace: string) {
  await act(async () => {
    window.dispatchEvent(new KeyboardEvent('keydown', {
      key: 'o', code: 'KeyO', ctrlKey: true, shiftKey: true, bubbles: true, cancelable: true,
    }));
  });
  await click('.palette-project-row[data-path="' + workspace + '"]');
  expect(bridge.invoke).toHaveBeenCalledWith('open_workspace', { path: workspace });
}
async function type(text: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(input(), text);
    input().dispatchEvent(new Event('input', { bubbles: true }));
  });
}
async function enter(altKey = false) {
  await act(async () => {
    input().dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true, altKey }));
  });
}
function expectNoSideEffects() {
  expect(bridge.invoke.mock.calls.filter(([cmd]) =>
    ['set_model', 'set_agent', 'send_prompt', 'send_prompt_to_session', 'steer_prompt', 'new_session', 'cancel_turn']
      .includes(cmd))).toEqual([]);
}

it.each(['Escape', 'Enter'])('returns to the project switcher without consuming the draft on %s', async key => {
  await mount();
  await type('keep the original draft');
  const field = input();
  const switcher = container.querySelector<HTMLButtonElement>('.sidebar-project-switcher')!;
  act(() => { field.focus(); field.setSelectionRange(3, 13, 'backward'); });
  await click('.sidebar-project-switcher');
  await act(async () => document.querySelector<HTMLButtonElement>('.project-menu-open')!.click());
  const cancel = container.querySelector<HTMLButtonElement>('.workspace-actions button[type="button"]')!;
  const press = async (name: string, repeat = false, type = 'keydown') => {
    const event = new KeyboardEvent(type, { key: name, repeat, bubbles: true, cancelable: true });
    await act(async () => { document.activeElement!.dispatchEvent(event); });
    return event.defaultPrevented;
  };
  if (key === 'Enter') act(() => cancel.focus());
  await press(key);
  if (key === 'Enter') await act(async () => cancel.click());
  await act(async () => new Promise<void>(resolve => requestAnimationFrame(() => resolve())));
  expect(container.querySelector('.workspace-dialog')).toBeNull();
  expect(document.activeElement).toBe(switcher);
  expect(await press('Enter', key === 'Enter')).toBe(true);
  await press(key, false, 'keyup');
  expect(await press('Enter')).toBe(false);
  expect(input()).toBe(field);
  expect([field.value, field.selectionStart, field.selectionEnd, field.selectionDirection])
    .toEqual(['keep the original draft', 3, 13, 'backward']);
  expect(calls('open_workspace')).toEqual([]);
  expectNoSideEffects();
});

describe('unsent draft edits across saved tabs', () => {
  const row = (id: string) => '.session-row[data-session-id="' + id + '"]';
  async function open() {
    const first = session();
    const second = session({ id: SESSION_ID_2, title: 'Second' });
    displayed = pending(alpha, { session: first, sessions: [first, second] });
    const base = bridge.invoke.getMockImplementation()!;
    bridge.invoke.mockImplementation(async (name: string, args) => {
      if (name !== 'load_session') return base(name, args);
      return { ...displayed, session: args.sessionId === second.id ? second : first };
    });
    await mount();
    return first;
  }

  async function edit(text: string, start = input().value.length, inputType = 'insertText') {
    await act(async () => {
      const field = input();
      field.focus();
      field.setSelectionRange(start, field.value.length, 'backward');
      field.dispatchEvent(new InputEvent('beforeinput', { bubbles: true, inputType }));
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(field, text);
      field.setSelectionRange(text.length, text.length, 'forward');
      field.dispatchEvent(new InputEvent('input', { bubbles: true, inputType }));
    });
  }

  async function key(redo = false, options: KeyboardEventInit = {}) {
    const event = new KeyboardEvent('keydown', {
      key: 'z', code: 'KeyZ', ctrlKey: true, shiftKey: redo, cancelable: true, bubbles: true, ...options,
    });
    await act(async () => { input().focus(); input().dispatchEvent(event); });
    return event.defaultPrevented;
  }

  it.each([false, true])('keeps unrelated saved, changed and removed drafts with a storage event %s', async notify => {
    const current = 'session:' + SESSION_ID;
    const peer = 'session:' + SESSION_ID_2;
    saveDrafts({ [peer]: 'Before deletion', 'session:third': 'Before edit' });
    await open();
    await type('Local');
    const field = input();
    const foreign = { 'session:third': 'Newer words', 'session:fourth': 'New chat' };
    writeOtherDrafts({ [current]: 'Local', ...foreign });
    if (notify) await act(async () => {
      window.dispatchEvent(new StorageEvent('storage', {
        key: DRAFTS_STORAGE_KEY, newValue: localStorage.getItem(DRAFTS_STORAGE_KEY),
      }));
    });
    expect(input()).toBe(field);
    await edit('Local change');
    expect(loadDrafts()).toEqual({ ...foreign, [current]: 'Local change' });
    await edit('', 0);
    expect(loadDrafts()).toEqual(foreign);
    expect(input().value).toBe('');
    expectNoSideEffects();
  });

  it('preserves a newer saved version of the active draft without installing it over local typing', async () => {
    await open();
    await type('Initial');
    const field = input();
    const changed = { ['session:' + SESSION_ID]: 'Other window', ['session:' + SESSION_ID_2]: 'Other chat' };
    writeOtherDrafts(changed);
    await edit('Local text', 0);
    await edit('Local text continued');
    expect(input()).toBe(field);
    expect(input().value).toBe('Local text continued');
    expect(loadDrafts()).toEqual(changed);
    expect(container.textContent?.match(/The saved chat draft changed/g)).toHaveLength(1);
    await edit('', 0);
    expect(loadDrafts()).toEqual(changed);
    expectNoSideEffects();
  });

  it('preserves the last acknowledgement after a quota failure while another draft changes', async () => {
    await open();
    await type('Saved');
    const original = Storage.prototype.setItem;
    const spy = vi.spyOn(Storage.prototype, 'setItem').mockImplementation(function(this: Storage, key, value) {
      if (key === DRAFTS_STORAGE_KEY) throw new Error('quota');
      original.call(this, key, value);
    });
    try {
      await edit('In memory');
      expect(input().value).toBe('In memory');
      expect(loadDrafts()['session:' + SESSION_ID]).toBe('Saved');
    } finally {
      spy.mockRestore();
    }
    const peer = { ['session:' + SESSION_ID_2]: 'Revised' };
    writeOtherDrafts({ ...peer, ['session:' + SESSION_ID]: 'Saved' });
    await edit('In memory and on disk');
    expect(loadDrafts()).toEqual({ ...peer, ['session:' + SESSION_ID]: 'In memory and on disk' });
    expectNoSideEffects();
  });

  it.each(['send', 'queue', 'changed', 'switch', 'send conflict', 'queue conflict'])(
    'keeps typing immediate while a pending named write precedes %s', async action => {
      await open();
      vi.stubGlobal('indexedDB', {});
      let release!: () => void;
      const gate = new Promise<void>(resolve => { release = resolve; });
      let revision: string | undefined;
      const history: string[] = [];
      const spy = vi.spyOn(revisions, 'withReviewRevision').mockImplementation(async (_signal, visit) => {
        await gate;
        visit({ observed: revision, advance: value => { revision = value; } });
        history.push(loadDrafts()['session:' + SESSION_ID] ?? '');
      });
      try {
        await type('First');
        await edit('Second', 0);
        await edit('Third', 0);
        expect(input().value).toBe('Third');
        expect(loadDrafts()).toEqual({});
        if (action === 'switch') await click(row(SESSION_ID_2));
        else await enter(action.startsWith('queue'));
        if (action === 'changed') await edit('Newer', 0);
        if (action.endsWith('conflict')) saveDrafts({ ['session:' + SESSION_ID]: 'Peer text' });
        expect(bridge.send).not.toHaveBeenCalled();
        expect(loadQueueStore()).toEqual({});
        await act(async () => release());
        if (action === 'switch') {
          expect(loadDrafts()).toEqual({ ['session:' + SESSION_ID]: 'Third' });
          expect(input().value).toBe('');
          expectNoSideEffects();
        } else if (action.endsWith('conflict')) {
          expect(input().value).toBe('Third');
          expect(loadDrafts()).toEqual({ ['session:' + SESSION_ID]: 'Peer text' });
          expect(loadQueueStore()).toEqual({});
          expectNoSideEffects();
        } else if (action === 'changed') {
          expect(input().value).toBe('Newer');
          expect(loadDrafts()).toEqual({ ['session:' + SESSION_ID]: 'Newer' });
          expectNoSideEffects();
        } else {
          expect(history.slice(0, 2)).toEqual(['First', 'Third']);
          expect(bridge.send).toHaveBeenCalledTimes(1);
          expect(input().value).toBe('');
          expect(loadDrafts()).toEqual({});
        }
      } finally {
        release();
        spy.mockRestore();
      }
    },
  );

  it('keeps native typing, restores the exact prior backward selection and scopes redo to the editor', async () => {
    await open();
    await type('plan safely');
    await edit('plan carefully', 5);
    const old = input();
    expect(await key()).toBe(false);
    await click(row(SESSION_ID_2));
    expect(old.isConnected).toBe(false);
    await type('second only');
    await edit('plan carefully', 0);
    await click(row(SESSION_ID));
    expect(input().value).toBe('plan carefully');
    expect(JSON.stringify(localStorage)).not.toContain('plan safely');
    expect(await key(false, { repeat: true })).toBe(false);
    expect(await key(false, { isComposing: true })).toBe(false);
    expect(await key()).toBe(true);
    expect([input().value, input().selectionStart, input().selectionEnd, input().selectionDirection])
      .toEqual(['plan safely', 5, 11, 'backward']);
    expect(loadDrafts()['session:' + SESSION_ID]).toBe('plan safely');
    await click(row(SESSION_ID_2));
    expect(await key()).toBe(true);
    expect(input().value).toBe('second only');
    await click(row(SESSION_ID));
    expect(await key(true)).toBe(true);
    expect(input().value).toBe('plan carefully');
    expectNoSideEffects();
  });

  it('redoes a first word in the active empty editor only', async () => {
    await open();
    await edit('hello');
    await click(row(SESSION_ID_2));
    await click(row(SESSION_ID));
    expect(await key()).toBe(true);
    expect(input().value).toBe('');
    expect(await key(true)).toBe(true);
    expect(input().value).toBe('hello');
    expect(await key()).toBe(true);
    await click(row(SESSION_ID_2));
    await click(row(SESSION_ID));
    expect(await key(true)).toBe(false);
    expect(input().value).toBe('');
    expectNoSideEffects();
  });

  it.each(['storage', 'disk', 'composition', 'owner', 'clear', 'remount', 'command', 'recall',
    'access', 'external access', 'attachment'])(
    'retires on %s without sending a draft or changing the current field', async reason => {
      if (reason === 'recall') savePromptHistory(['A previous prompt']);
      const active = await open();
      await type('prior value');
      await edit('current', 0);
      if (reason === 'attachment') {
        const paste = new Event('paste', { bubbles: true, cancelable: true });
        Object.defineProperty(paste, 'clipboardData', {
          value: { files: [], types: ['text/plain'], getData: () => 'long fixture\n'.repeat(6000) },
        });
        await act(async () => { input().dispatchEvent(paste); });
        expect(paste.defaultPrevented).toBe(true);
        await click('.composer-attachment-remove');
        expect(input().value).toBe('current');
      }
      if (reason === 'access') {
        await click('.composer-access-trigger');
        await click('[data-access-option="acceptEdits"]');
        expect(access()).toBe('acceptEdits');
        await click('.composer-access-trigger');
        await click('[data-access-option="ask"]');
        expect(access()).toBe('ask');
      }
      if (reason === 'recall') {
        input().setSelectionRange(0, 0);
        await key(false, { key: 'ArrowUp', ctrlKey: false, code: 'ArrowUp' });
        expect(input().value).toBe('A previous prompt');
        input().setSelectionRange(input().value.length, input().value.length);
        await key(false, { key: 'ArrowDown', ctrlKey: false, code: 'ArrowDown' });
        expect(input().value).toBe('current');
      }
      if (reason === 'composition') {
        await act(async () => { input().dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
        await act(async () => { input().dispatchEvent(new CompositionEvent('compositionend', { bubbles: true })); });
      }
      if (reason === 'clear' || reason === 'command') {
        await edit(reason === 'clear' ? '' : '/compact', 0);
        await type('current');
      }
      await click(row(SESSION_ID_2));
      if (reason === 'storage') window.dispatchEvent(new StorageEvent('storage', { key: DRAFTS_STORAGE_KEY }));
      if (reason === 'external access') window.dispatchEvent(new StorageEvent('storage', { key: ACCESS_MODE_STORAGE_KEY }));
      if (reason === 'owner') active.created_at++;
      await click(row(SESSION_ID));
      if (reason === 'disk') localStorage.removeItem(DRAFTS_STORAGE_KEY);
      if (reason === 'remount') {
        act(() => root.unmount());
        root = createRoot(container);
        await mount();
      }
      if (reason === 'owner') {
        // Block native undo from inserting the other chat's edit too.
        expect(await key()).toBe(true);
        expect(input().value).toBe('');
        expect(input().readOnly || input().disabled).toBe(true);
        expect(container.textContent).not.toContain('current');
        await click('.steer-recovery summary');
        expect(container.querySelector('[aria-label="Saved draft"]')?.textContent).toBe('current');
        expect(loadDrafts()['session:' + SESSION_ID]).toBe('current');
      } else {
        expect(await key()).toBe(false);
        expect(input().value).toBe('current');
      }
      expect(JSON.stringify(localStorage)).not.toContain('prior value');
      expectNoSideEffects();
    });
});

describe('first message delivery', () => {
  const stored = () => draftAt(loadWorkspaceDrafts(), alpha);
  const receipt = { session_id: SESSION_ID, created_workspace: alpha, created_session_at: 100 };
  const review = '[aria-label="Review unconfirmed queued prompt"]';
  const defer = () => {
    let accept!: (result: object) => void;
    bridge.send.mockImplementationOnce(() => new Promise(resolve => { accept = resolve; }));
    return async (result: object) => act(async () => accept(result));
  };
  async function restart() {
    act(() => root.unmount());
    root = createRoot(container);
    await mount();
  }

  it.each([false, true])('reserves the submitted row before IPC, requires deliberate review after a restart (queued %s)', async alt => {
    saveWorkspaceDrafts({ entries: [{ workspace: alpha, choice }] });
    const original = defer();
    await mount();
    const text = alt ? 'First' : '  First \n  keep spacing\n';
    await type(text);
    await enter(alt);
    expect(bridge.send).toHaveBeenCalledTimes(1);
    const first = stored()!.queue![0];
    expect(first).toMatchObject({ text, delivery: { destination: { kind: 'draft', workspace: alpha } } });
    expect(first.target).toBeUndefined();
    expect(stored()!.choice).toEqual(choice);
    expect(queueView()).toBeNull();
    await type('Second');
    await enter(true);
    await type('Unsubmitted tail');
    expect(stored()!.queue?.map(row => row.text)).toEqual([text, 'Second']);
    expect(stored()!.text).toBe('Unsubmitted tail');
    expect(loadPromptHistory()).toEqual([]);
    await restart();
    expect(bridge.send).toHaveBeenCalledTimes(1);
    expect(input().value).toBe('Unsubmitted tail');
    await click(review);
    expect(queueView()?.querySelector('pre')?.textContent).toBe(text);
    await click('.followup-queue-row.is-reviewing .button-quiet');
    expect(bridge.send).toHaveBeenCalledTimes(1);
    const retry = defer();
    await click(review);
    await click('.followup-queue-row.is-reviewing .button-primary');
    const pending = stored()!;
    expect(bridge.send).toHaveBeenCalledTimes(2);
    expect(pending.queue![0].delivery!.attempt).not.toBe(first.delivery!.attempt);
    expect(calls('send_prompt')[1]?.[1]).toMatchObject({ prompt: text, queueTarget: { kind: 'draft', workspace: alpha } });
    await original(receipt);
    expect(stored()).toEqual(pending);
    expect(loadPromptHistory()).toEqual([]);
    await retry(receipt);
    expect(stored()).toBeUndefined();
    expect(loadDrafts()['session:' + SESSION_ID]).toBe('Unsubmitted tail');
    expect(loadPromptHistory()).toEqual([text.trim()]);
    expect(loadQueueStore()['session:' + SESSION_ID]).toEqual([
      expect.objectContaining({ text: 'Second', target: { workspace: alpha, kind: 'chat', sessionId: SESSION_ID, createdAt: 100 } }),
    ]);
  });

  it.each([{ ...receipt, created_workspace: bravo }, { ...receipt, session_id: '  ' }, { ...receipt, turn_id: '' }])(
    'holds both messages on an ambiguous creation receipt %#', async result => {
      const accept = defer();
      await mount();
      await type('Only in Alpha');
      await enter(true);
      await type('Still waiting');
      await enter(true);
      await accept(result);
      expect(stored()?.queue?.map(row => row.text)).toEqual(['Only in Alpha', 'Still waiting']);
      expect(stored()?.queue?.[0]?.delivery).toBeDefined();
      expect(stored()?.held).toBe(true);
      expect(loadQueueStore()).toEqual({});
      expect(loadPromptHistory()).toEqual([]);
      expect(bridge.send).toHaveBeenCalledTimes(1);
    });

  it.each(['same', 'attempt', 'changed text'])(
    'checks the exact pending delivery on queue Save without overwriting a %s value', async kind => {
      defer();
      await mount();
      await type('Pending first message');
      await enter();
      await type('Next');
      await enter(true);
      expect(bridge.send).toHaveBeenCalledTimes(1);
      expect(stored()?.queue?.map(item => item.text)).toEqual(['Pending first message', 'Next']);
      await click('[data-queue-edit]');
      const editor = () => container.querySelector<HTMLTextAreaElement>('.followup-queue-edit-input');
      const edit = kind === 'changed text' ? 'Private edit' : '  Next  ';
      act(() => { setFieldValue(editor()!, edit, edit.length); });
      const value = localStorage.getItem(WORKSPACE_DRAFTS_KEY)!;
      const book = JSON.parse(value);
      if (kind !== 'same') {
        const delivery = book.entries[0].queue[0].delivery;
        expect(delivery.attempt.length).toBeGreaterThan(0);
        delivery.attempt = delivery.attempt.replace(/^./, (first: string) => first === 'f' ? 'e' : 'f');
        localStorage.setItem(WORKSPACE_DRAFTS_KEY, JSON.stringify(book));
      }
      const written = vi.spyOn(Storage.prototype, 'setItem');
      await click('.followup-queue-edit-save');
      expect(written.mock.calls.filter(([key]) => key === WORKSPACE_DRAFTS_KEY)).toEqual([]);
      expect(localStorage.getItem(WORKSPACE_DRAFTS_KEY)).toBe(JSON.stringify(book));
      expect(bridge.send).toHaveBeenCalledTimes(1);
      if (kind === 'same') {
        expect(editor()).toBeNull();
        expect(queueView()?.textContent).not.toContain('Copy edit');
      } else {
        expect(editor()?.value).toBe(edit);
        expect(queueView()?.textContent).toContain('Copy edit');
        expect(container.textContent).not.toContain('Reload before trying again');
      }
    },
  );

  it.each([false, true])('never clobbers a replacement project during pending acceptance (queued %s)', async alt => {
    const accept = defer();
    await mount();
    await type('In flight');
    await enter(alt);
    await type('Follow up');
    await enter(true);
    const changed = { workspace: alpha, text: 'Newer window', queue };
    saveWorkspaceDrafts({ entries: [changed] });
    await accept(receipt);
    expect(stored()).toEqual(changed);
    expect(loadQueueStore()).toEqual({});
    expect(loadPromptHistory()).toEqual([]);
    expect(bridge.send).toHaveBeenCalledTimes(1);
  });

  it.each([false, true])('refuses stale initial storage without erasing the visible text (queued %s)', async alt => {
    await mount();
    await type('My draft');
    const changed = { workspace: alpha, text: 'Another window', queue };
    saveWorkspaceDrafts({ entries: [changed] });
    await enter(alt);
    expect(bridge.send).not.toHaveBeenCalled();
    expect(stored()).toEqual(changed);
    expect(input().value).toBe('My draft');
  });

  it('does not displace another waiting prompt or clear the editor when the queue is full', async () => {
    const full = Array.from({ length: MAX_QUEUE_ITEMS }, (_, i) => ({ ...queue[0], id: 'slot-' + i }));
    saveWorkspaceDrafts({ entries: [{ workspace: alpha, queue: full, text: 'Leave here' }] });
    await mount();
    await enter();
    expect(input().value).toBe('Leave here');
    expect(container.textContent).toContain('Queue full');
    expect(stored()?.queue).toEqual(full);
    expectNoSideEffects();
  });

  it('keeps a rejected queue entry and newer text without a duplicate or an automatic retry', async () => {
    let reject!: () => void;
    bridge.send.mockImplementationOnce(() => new Promise((_, fail) => { reject = () => fail(Error('Rejected')); }));
    await mount();
    await type('Send me first');
    await enter(true);
    const row = stored()!.queue![0];
    await type('Afterwards');
    await enter(true);
    await type('Still typing');
    await act(async () => reject());
    expect(stored()?.text).toBe('Still typing');
    expect(stored()?.queue?.map(item => item.text)).toEqual(['Send me first', 'Afterwards']);
    const restored: QueuedPrompt = {
      id: row.id, text: row.text, createdAt: row.createdAt, target: { kind: 'draft', workspace: alpha },
    };
    markPromptRecall(restored);
    expect(restored.recall).toBeTypeOf('number');
    expect(restored.recall).not.toBe(row.recall);
    expect(stored()?.queue?.[0]).toEqual(restored);
    expect(stored()?.held).toBe(true);
    expect(loadPromptHistory()).toEqual([]);
    await restart();
    expect(bridge.send).toHaveBeenCalledTimes(1);
    expect(input().value).toBe('Still typing');
  });

  it('pauses the queued tail on a cancellation buffered before assignment and accepts manual resume', async () => {
    const finish = defer();
    await mount();
    await type('First message');
    await enter();
    await type('Wait for me');
    await enter(true);
    const active = session({ id: SESSION_ID, created_at: 100 });
    displayed = pending(alpha, { session: active, sessions: [active] });
    await act(async () => bridge.agent!({ payload: {
      type: 'turn_finished', session_id: SESSION_ID, reason: 'cancelled', steps: 1,
    } }));
    await finish(receipt);
    expect(bridge.send).toHaveBeenCalledTimes(1);
    expect(loadQueueStore()['session:' + SESSION_ID]?.[0]?.text).toBe('Wait for me');
    expect(loadPromptHistory()).toEqual(['First message']);
    bridge.send.mockResolvedValueOnce({ session_id: SESSION_ID });
    await click('[aria-label="Send next queued prompt"]');
    expect(bridge.send).toHaveBeenCalledTimes(2);
    expect(loadQueueStore()).toEqual({});
    expect(loadPromptHistory()).toEqual(['Wait for me', 'First message']);
  });
});

describe('completed move proposals in an active chat', () => {
  const offer = { request_id: 'proposal-1', session_id: SESSION_ID, destination: bravo };
  const finish = () => act(async () => {
    bridge.agent!({ payload: { type: 'turn_finished', session_id: SESSION_ID, reason: 'completed', steps: 1 } });
  });
  const dialog = () => document.querySelector<HTMLElement>('[data-testid="move-session-dialog"]');

  async function start() {
    const base = bridge.invoke.getMockImplementation()!;
    bridge.invoke.mockImplementation(async (cmd: string, args) => {
      if (cmd === 'move_session_targets') return {
        session_id: SESSION_ID, workspace_path: alpha,
        groups: [{ project_path: alpha, project_name: 'alpha', is_active: true, is_current: true,
          locations: [{ path: bravo, name: 'bravo', kind: 'worktree', is_current: false, is_active: false, branch: 'review' }],
        }], warnings: [],
      };
      if (cmd === 'prepare_session_move') return {
        session_id: SESSION_ID, source: alpha, destination: bravo, review_id: 'confirmed',
        title: 'Active chat', branch: 'review', workers: 2, snapshots: 1,
      };
      if (cmd === 'discard_session_move') return;
      return base(cmd, args);
    });
    displayed = pending(alpha, { session: session(), sessions: [session()], busy: true,
      running_session_id: SESSION_ID, running_session_ids: [SESSION_ID] });
    await mount();
    await act(async () => { window.dispatchEvent(new Event('focus')); });
    displayed = pending(alpha, { session: session(), sessions: [session()], proposed_move: offer });
  }

  it('opens exactly one post-turn move dialog and discards both tokens after cancellation', async () => {
    await start();
    expect(dialog()).toBeNull();
    await finish();
    expect(dialog()?.textContent).toContain('Your agent suggested moving');
    expect(bridge.invoke).toHaveBeenCalledWith('prepare_session_move', {
      sessionId: SESSION_ID, workspacePath: bravo, proposalId: offer.request_id,
    });
    await act(async () => dialog()!.querySelector<HTMLButtonElement>('[data-testid="move-session-cancel"]')!.click());
    expect(dialog()).toBeNull();
    for (const reviewId of ['confirmed', offer.request_id]) {
      expect(bridge.invoke).toHaveBeenCalledWith('discard_session_move', { reviewId });
    }
    await finish();
    expect(dialog()).toBeNull();
    expect(calls('prepare_session_move')).toHaveLength(1);
    expect(calls('move_session')).toEqual([]);
    expectNoSideEffects();
  });

  it.each(['draft', 'blur', 'wrong owner', 'untrusted text', 'switch'] as const)(
    'does not replace the composer for %s', async (reason) => {
      await start();
      if (reason === 'draft') await type('Keep writing here');
      if (reason === 'blur') await act(async () => { window.dispatchEvent(new Event('blur')); });
      if (reason === 'wrong owner') displayed.proposed_move = { ...offer, session_id: SESSION_ID_2 };
      if (reason === 'switch') displayed.workspace_path = '/different';
      if (reason === 'untrusted text') {
        delete displayed.proposed_move;
        displayed.warnings = [JSON.stringify(offer)];
      }
      await finish();
      expect(dialog()).toBeNull();
      if (reason === 'draft') expect(input().value).toBe('Keep writing here');
      expect(calls('move_session_targets')).toEqual([]);
      expect(calls('move_session')).toEqual([]);
      expectNoSideEffects();
    });
});

describe('locating a draft outside Recent projects', () => {
  const parked = '/private/location/notes';
  const dialog = () => container.querySelector<HTMLElement>('.workspace-dialog')!;
  const path = () => dialog().querySelector<HTMLInputElement>('#workspace-path-input')!;
  const open = () => dialog().querySelector<HTMLButtonElement>('button[type=submit]')!;
  const folders = () => Array.from(dialog().querySelectorAll<HTMLButtonElement>('.workspace-draft-folder'));
  async function chooser() {
    await click('.sidebar-project-switcher');
    await act(async () => document.querySelector<HTMLButtonElement>('.project-menu-open')!.click());
  }

  beforeEach(() => localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
    interfaceLayout: 'side', sidebarVisible: true,
  })));

  it('fills only the reviewed path and restores the exact blank-chat draft on a separate open', async () => {
    const text = '  First line\n  Private note in 青  ';
    displayed = pending(parked);
    await mount();
    await type(text);
    input().setSelectionRange(5, 11, 'backward');
    await project(bravo);
    await type('Unrelated draft');
    await chooser();
    expect(folders().map(row => row.textContent)).toEqual(['notes']);
    expect(dialog().innerHTML).not.toContain('Private note');
    expect(dialog().innerHTML).not.toContain(parked);
    const stored = localStorage.getItem(WORKSPACE_DRAFTS_KEY);
    const requests = bridge.invoke.mock.calls.length;
    await click('.workspace-draft-folder');
    expect(document.activeElement).toBe(path());
    expect(path().value).toBe(parked);
    const enter = new KeyboardEvent('keydown', { key: 'Enter', cancelable: true, bubbles: true });
    act(() => { path().dispatchEvent(enter); });
    expect(enter.defaultPrevented).toBe(true);
    act(() => { dialog().querySelector('form')!.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true })); });
    expect(bridge.invoke.mock.calls.length).toBe(requests);
    expect(localStorage.getItem(WORKSPACE_DRAFTS_KEY)).toBe(stored);
    await act(async () => open().click());
    expect(calls('open_workspace')).toEqual([
      ['open_workspace', { path: bravo }], ['open_workspace', { path: parked }],
    ]);
    expect(dialog()).toBeNull();
    expect(input().value).toBe(text);
    expect([input().selectionStart, input().selectionEnd, input().selectionDirection]).toEqual([5, 11, 'backward']);
    expect(draftAt(loadWorkspaceDrafts(), bravo)?.text).toBe('Unrelated draft');
    expectNoSideEffects();
  });

  it('offers an unlisted queue without revealing it, opening on selection or sending after confirmation', async () => {
    saveWorkspaceDrafts({ entries: [
      { workspace: parked, queue, held: true }, { workspace: bravo, text: 'Listed already' },
      { workspace: '/other/choice', choice }, { workspace: '/other/locked', access: 'ask' },
    ] });
    await mount();
    await chooser();
    expect(folders().map(row => row.textContent)).toEqual(['notes']);
    expect(dialog().innerHTML).not.toContain(queue[0].text);
    await click('.workspace-draft-folder');
    expect(calls('open_workspace')).toHaveLength(0);
    await act(async () => open().click());
    expect(calls('open_workspace')).toEqual([['open_workspace', { path: parked }]]);
    expect(queueView()?.textContent).toContain(queue[0].text);
    expectNoSideEffects();
  });

  it.each([WORKSPACE_DRAFTS_KEY, null])('retires a picked folder on an external draft change (%s)', async key => {
    saveWorkspaceDrafts({ entries: [{ workspace: parked, text: 'Other draft' }] });
    await mount();
    await chooser();
    await click('.workspace-draft-folder');
    const stale = folders()[0];
    act(() => {
      localStorage.removeItem(WORKSPACE_DRAFTS_KEY);
      window.dispatchEvent(new StorageEvent('storage', { key }));
    });
    expect(folders()).toHaveLength(0);
    expect(open().disabled).toBe(true);
    expect(dialog().textContent).toContain('no longer available');
    act(() => { stale.click(); open().click(); });
    expect(calls('open_workspace')).toHaveLength(0);
    await click('.workspace-actions .button');
    await chooser();
    expect(folders()).toHaveLength(0);
    expect(path().value).toBe(alpha);
    expectNoSideEffects();
  });

  it('leaves a refused path editable without replacing the active draft or sending anything', async () => {
    saveWorkspaceDrafts({ entries: [{ workspace: parked, text: 'Other draft' }] });
    await mount();
    await type('Active here');
    await chooser();
    await click('.workspace-draft-folder');
    const previous = bridge.invoke.getMockImplementation()!;
    bridge.invoke.mockImplementation(async (name, args) => {
      if (name === 'open_workspace') throw Error('Folder unavailable');
      return previous(name, args);
    });
    await act(async () => open().click());
    expect(dialog().textContent).toContain('Folder unavailable');
    expect(path().value).toBe(parked);
    expect(open().disabled).toBe(false);
    expect(calls('open_workspace')).toEqual([['open_workspace', { path: parked }]]);
    await click('.workspace-actions .button');
    expect(input().value).toBe('Active here');
    expect(draftAt(loadWorkspaceDrafts(), parked)?.text).toBe('Other draft');
    expectNoSideEffects();
  });

  it('keeps pending draft locations out of an active turn review', async () => {
    saveWorkspaceDrafts({ entries: [{ workspace: parked, text: 'Private notes' }] });
    displayed = pending(alpha, { session: session(), sessions: [session()], busy: true,
      running_session_id: SESSION_ID, running_session_ids: [SESSION_ID], steer_turn_id: SESSION_ID_2 });
    await mount();
    await chooser();
    expect(folders()).toHaveLength(0);
    expect(dialog().textContent).toContain('will stop the current turn');
    expect(calls('open_workspace')).toHaveLength(0);
    expectNoSideEffects();
  });
});

describe('pending project drafts', () => {
  it('leaves the trusted primary untouched on the blank composer and scopes it to this workspace', async () => {
    displayed = pending(alpha, { agent: 'coach', default_agent: 'coach', model_id: 'special' });
    await mount();
    expect(agent()).toBe('coach');
    expect(container.querySelector('[data-testid="sidebar-new-thread-draft-row"]')).toBeNull();
    expect(draftAt(loadWorkspaceDrafts(), alpha)).toBeUndefined();
    await project(bravo);
    expect(agent()).toBe('build');
    expect(draftAt(loadWorkspaceDrafts(), alpha)).toBeUndefined();
    expect(draftAt(loadWorkspaceDrafts(), bravo)).toBeUndefined();
    expect(bridge.restore).not.toHaveBeenCalled();
    expect(bridge.send).not.toHaveBeenCalled();
  });

  it('retains an explicit Build selection against the automatic custom primary', async () => {
    displayed = pending(alpha, { agent: 'build', default_agent: 'coach' });
    await mount();
    expect(agent()).toBe('build');
    expect(container.querySelector('[data-testid="sidebar-new-thread-draft-row"]')).not.toBeNull();
    expect(draftAt(loadWorkspaceDrafts(), alpha)?.choice).toMatchObject({
      agent: 'build', modelId: 'base', baselineModelId: 'base',
    });
    expect(bridge.send).not.toHaveBeenCalled();
  });

  it('returns to the original draft position when switching projects during a history preview', async () => {
    const text = 'Private draft here. '.repeat(48);
    saveWorkspaceDrafts({ entries: [alpha, bravo].map(workspace => ({ workspace, text })) });
    savePromptHistory(['Recalled entry']);
    await mount();
    const arrow = (key: string) => act(async () => {
      input().focus();
      input().dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }));
    });
    input().setSelectionRange(0, 0);
    input().scrollTop = 78;
    await arrow('ArrowUp');
    expect(input().value).toBe('Recalled entry');
    await project(bravo);
    expect(input().value).toBe(text);
    expect([input().selectionStart, input().scrollTop]).toEqual([text.length, 0]);
    await arrow('ArrowDown');
    expect(input().value).toBe(text);
    await project(alpha);
    expect(input().value).toBe(text);
    expect([input().selectionStart, input().scrollTop]).toEqual([0, 78]);
    await arrow('ArrowDown');
    expect(input().value).toBe(text);
    expectNoSideEffects();
  });

  it('restores each blank project’s offsets and selection even with identical text', async () => {
    const multiline = 'draft line\n'.repeat(40);
    const original = { entries: [alpha, bravo].map((workspace) => ({ workspace, text: multiline })) };
    saveWorkspaceDrafts(original);
    await mount();
    input().setSelectionRange(12, 25, 'backward');
    input().scrollTop = 90;
    await project(bravo);
    expect(input().value).toBe(multiline);
    expect(input().scrollTop).toBe(0);
    expect(input().selectionStart).toBe(multiline.length);
    input().setSelectionRange(31, 45, 'forward');
    input().scrollTop = 160;
    await project(alpha);
    expect([input().scrollTop, input().selectionStart, input().selectionEnd, input().selectionDirection])
      .toEqual([90, 12, 25, 'backward']);
    await project(bravo);
    expect([input().scrollTop, input().selectionStart, input().selectionEnd, input().selectionDirection])
      .toEqual([160, 31, 45, 'forward']);
    expect(loadWorkspaceDrafts()).toEqual({ entries: original.entries.map((entry) => ({
      ...entry, choice: { agent: 'build', baselineModelId: 'base', modelId: 'base' },
    })) });
    expect(loadDrafts()).toEqual({});
    expectNoSideEffects();
  });

  it('retires the native undo stack when changing projects and ignores a detached field’s late edit', async () => {
    saveWorkspaceDrafts({ entries: [alpha, bravo].map(workspace => ({ workspace, text: 'Same draft' })) });
    await mount();
    const original = input();
    await project(bravo);
    const second = input();
    expect(original.isConnected).toBe(false);
    expect(second).not.toBe(original);
    await act(async () => {
      original.dispatchEvent(new InputEvent('beforeinput', { inputType: 'historyUndo', bubbles: true }));
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(original, 'Stale project edit');
      original.dispatchEvent(new InputEvent('input', { inputType: 'historyUndo', bubbles: true }));
    });
    expect(second.value).toBe('Same draft');
    await project(alpha);
    expect(second.isConnected).toBe(false);
    expect(input()).not.toBe(original);
    expect(input().value).toBe('Same draft');
    expect(JSON.stringify(localStorage)).not.toContain('Stale project edit');
    expectNoSideEffects();
  });

  it('keeps the current editor location until the delayed session actually opens', async () => {
    const first = session();
    const second = session({ id: SESSION_ID_2, title: 'Second' });
    displayed = pending(alpha, { session: first, sessions: [first, second] });
    const base = bridge.invoke.getMockImplementation()!;
    let resume!: () => void;
    bridge.invoke.mockImplementation(async (name: string, args) => {
      if (name !== 'load_session') return base(name, args);
      if (args.sessionId === second.id) await new Promise<void>((done) => { resume = done; });
      return { ...displayed, session: args.sessionId === second.id ? second : first };
    });
    await mount();
    const text = 'wrapped\n'.repeat(50);
    await type(text);
    const row = (id: string) => '.session-row[data-session-id="' + id + '"]';
    const leaving = input();
    input().scrollTop = 14;
    await click(row(second.id));
    expect(input()).toBe(leaving);
    expect(input().value).toBe(text);
    input().setSelectionRange(36, 48, 'backward');
    input().scrollTop = 119;
    await act(async () => resume());
    expect(leaving.isConnected).toBe(false);
    expect(input().value).toBe('');
    await type('short');
    input().setSelectionRange(1, 3, 'forward');
    input().scrollTop = 0;
    await click(row(first.id));
    expect(input().value).toBe(text);
    expect([input().scrollTop, input().selectionStart, input().selectionEnd, input().selectionDirection])
      .toEqual([119, 36, 48, 'backward']);
    await type('');
    await click(row(second.id));
    await act(async () => resume());
    expect([input().value, input().scrollTop, input().selectionStart, input().selectionEnd])
      .toEqual(['short', 0, 1, 3]);
    await click(row(first.id));
    expect(input().value).toBe('');
    expect(loadDrafts()).toEqual({ ['session:' + second.id]: 'short' });
    expectNoSideEffects();
  });

  it('scopes inline edits and captured queue actions across Alpha and Bravo with matching local IDs', async () => {
    const items = (prefix: string) => ['first', 'second'].map((id, i) => ({
      id, text: prefix + ' ' + id, createdAt: 10 + i,
    }));
    saveWorkspaceDrafts({ entries: [
      { workspace: alpha, queue: items('Alpha') },
      { workspace: bravo, queue: items('Bravo') },
    ] });
    await mount();
    const fromAlpha = bridge.queue!;
    await click('[data-queue-edit="first"]');
    const field = container.querySelector<HTMLTextAreaElement>('.followup-queue-edit-input')!;
    act(() => { setFieldValue(field, 'Only for Alpha', 14); });
    expect(field.value).toBe('Only for Alpha');
    await type('Other composer text for Alpha');
    await project(bravo);
    expect(field.isConnected).toBe(false);
    expect(container.querySelector('.followup-queue-edit-input')).toBeNull();
    expect(queueView()?.textContent).toContain('Bravo first');
    const staleActions = () => {
      expect(fromAlpha.onEdit('first', 'Unexpected')).toContain('queue changed');
      fromAlpha.onMove('first', 'down');
      fromAlpha.onRemove('second');
      fromAlpha.onSendNext();
      fromAlpha.onClear();
    };
    act(staleActions);
    expect(bridge.queue!.items).toEqual(items('Bravo'));
    await project(alpha);
    act(staleActions);
    expect(input().value).toBe('Other composer text for Alpha');
    const resumed = () => container.querySelector<HTMLTextAreaElement>('.followup-queue-edit-input');
    expect(resumed()?.value).toBe('Only for Alpha');
    expect(bridge.queue!.items).toEqual(items('Alpha'));
    const beforeReorder = bridge.queue!;
    act(() => {
      beforeReorder.onMove('first', 'down');
      beforeReorder.onClear();
      beforeReorder.onSendNext();
      expect(beforeReorder.onEdit('second', 'Stale')).toContain('queue changed');
    });
    expect(bridge.queue!.items).toEqual(items('Alpha').reverse());
    expect(resumed()?.value).toBe('Only for Alpha');
    expect(resumed()?.getAttribute('aria-label')).toBe('Edit queued prompt 2');
    expect(draftAt(loadWorkspaceDrafts(), bravo)?.queue).toEqual(items('Bravo'));
    expect(JSON.stringify(localStorage)).not.toMatch(/Only for Alpha|Unexpected|Stale/);
    expectNoSideEffects();
  });

  it('restores a cleared queue to this draft without replacing newer text or touching saved chat queues', async () => {
    saveWorkspaceDrafts({ entries: [{ workspace: alpha, text: 'Initial draft', queue }, { workspace: bravo, queue }] });
    await mount();
    const foreign = JSON.stringify({ version: 1, queues: { ['session:' + SESSION_ID]: queue } });
    localStorage.setItem(FOLLOWUPS_STORAGE_KEY, foreign);
    await click('.followup-queue-clear');
    expect(draftAt(loadWorkspaceDrafts(), alpha)?.queue).toBeUndefined();
    await type('More recent words');
    await click('[data-queue-undo]');
    expect(draftAt(loadWorkspaceDrafts(), alpha)).toMatchObject({ text: 'More recent words', queue, held: true });
    expect(input().value).toBe('More recent words');
    await click('.followup-queue-remove');
    await project(bravo);
    expect(container.querySelector('[data-queue-undo]')).toBeNull();
    expect(draftAt(loadWorkspaceDrafts(), bravo)?.queue).toEqual(queue);
    await project(alpha);
    expect(input().value).toBe('More recent words');
    expect(queueView()).toBeNull();
    expect(localStorage.getItem(FOLLOWUPS_STORAGE_KEY)).toBe(foreign);
    expectNoSideEffects();
  });

  it('refuses a queue removal or undo over changed workspace draft storage', async () => {
    saveWorkspaceDrafts({ entries: [{ workspace: alpha, queue }] });
    await mount();
    await click('.followup-queue-clear');
    const newer = { workspace: alpha, text: 'Changed elsewhere' };
    saveWorkspaceDrafts({ entries: [newer] });
    await click('[data-queue-undo]');
    expect(draftAt(loadWorkspaceDrafts(), alpha)).toEqual(newer);
    expect(queueView()).toBeNull();
    expectNoSideEffects();
  });

  it('swaps text, queue, access and effort before painting another blank project', async () => {
    saveWorkspaceDrafts({ entries: [
      { workspace: alpha, text: 'Alpha only', queue, choice, access: 'acceptEdits' },
      { workspace: bravo, text: 'Bravo only' },
    ] });
    await mount();
    expect(input().value).toBe('Alpha only');
    expect(access()).toBe('acceptEdits');
    expect(agent()).toBe('coach');
    expect(queueView()?.textContent).toContain(queue[0]!.text);
    const expected = ['restore_new_thread_selection', {
      target: { workspace: alpha, session_id: null, agent: 'build', model: 'base' },
      selection: { agent: 'coach', model_id: 'base', effective_model_id: 'special', effort: 'default' },
    }];
    expect(calls('restore_new_thread_selection')).toEqual([expected]);
    await type('Alpha edited');
    await project(bravo);
    expect(input().value).toBe('Bravo only');
    expect(queueView()).toBeNull();
    expect(agent()).toBe('build');
    expect(access()).toBe('ask');
    expect(container.textContent).not.toContain('Alpha edited');
    await type('Bravo edited');
    await project(alpha);
    expect(input().value).toBe('Alpha edited');
    expect(access()).toBe('acceptEdits');
    expect(queueView()?.textContent).toContain(queue[0]!.text);
    expect(calls('restore_new_thread_selection')).toEqual([expected, expected]);
    expect(draftAt(loadWorkspaceDrafts(), bravo)?.text).toBe('Bravo edited');
    expect(loadDrafts().new).toBeUndefined();
    expect(loadQueueStore().new).toBeUndefined();
    expect(loadAccessModes().new).toBeUndefined();
    expectNoSideEffects();
  });

  it('requires a destination confirmation for old text and strips overrides, access and provider choices', async () => {
    localStorage.setItem(DRAFTS_STORAGE_KEY, JSON.stringify({ version: 1, drafts: { new: 'Private note' } }));
    localStorage.setItem(FOLLOWUPS_STORAGE_KEY, JSON.stringify({
      version: 1, queues: { new: [{ ...queue[0], overrides: { agent: 'coach', subtask: true } }] },
    }));
    localStorage.setItem(ACCESS_MODE_STORAGE_KEY, JSON.stringify({ new: 'acceptAll' }));
    localStorage.setItem(NEW_THREAD_DRAFT_STORAGE_KEY, JSON.stringify({ ...choice, version: 1, accessMode: 'acceptAll' }));
    await mount();
    expect(input().value).toBe('');
    expect(container.textContent).not.toContain('Private note');
    expect(queueView()).toBeNull();
    expect(access()).toBe('ask');
    await button('Review recovery');
    expect(container.querySelector('.draft-recovery')?.textContent).toContain(alpha);
    await project(bravo);
    expect(container.textContent).not.toContain('Recover here');
    await button('Review recovery');
    await button('Cancel');
    expect(input().value).toBe('');
    await button('Review recovery');
    expect(container.querySelector('.draft-recovery')?.textContent).toContain(bravo);
    await button('Recover here');
    expect(input().value).toBe('Private note');
    expect(queueView()?.textContent).toContain(queue[0]!.text);
    expect(draftAt(loadWorkspaceDrafts(), bravo)?.queue).toEqual(queue);
    expect(access()).toBe('ask');
    expect(agent()).toBe('build');
    expect(loadWorkspaceDrafts().unassigned).toBeUndefined();
    await project(alpha);
    expect(input().value).toBe('');
    expect(queueView()).toBeNull();
    expect(bridge.restore).not.toHaveBeenCalled();
    expectNoSideEffects();
  });

  it('reopens a queued-only draft from the sidebar and locks submission during restoration', async () => {
    const active = session({ model_id: 'base' });
    displayed = pending(alpha, { session: active, sessions: [active] });
    saveWorkspaceDrafts({ entries: [{ workspace: alpha, queue, choice }] });
    let finish!: (result: WorkspaceSnapshot) => void;
    bridge.restore.mockImplementationOnce(() => new Promise((resolve) => { finish = resolve; }));
    await mount();
    await click('[data-testid="sidebar-new-thread-draft-row"]');
    expect(calls('begin_new_thread')).toHaveLength(1);
    expect(queueView()?.textContent).toContain(queue[0]!.text);
    await type('Keep my text');
    await enter();
    await enter(true);
    expect(bridge.restore).toHaveBeenCalledTimes(1);
    expect(bridge.send).not.toHaveBeenCalled();
    await act(async () => finish(pending(alpha, { agent: 'coach', model_id: 'special' })));
    expect(input().value).toBe('Keep my text');
    expect(agent()).toBe('coach');
    expectNoSideEffects();
  });

  it('restores the unsent draft alongside an unrelated background turn', async () => {
    displayed = pending(alpha, { busy: true, running_session_id: SESSION_ID_2, running_session_ids: [SESSION_ID_2] });
    saveWorkspaceDrafts({ entries: [{ workspace: alpha, choice }] });
    await mount();
    expect(agent()).toBe('coach');
    expect(bridge.restore).toHaveBeenCalledTimes(1);
    expectNoSideEffects();
  });

  it('adopts only the confirmed project and leaves another waiting draft untouched', async () => {
    saveWorkspaceDrafts({ entries: [
      { workspace: alpha, text: 'Start', access: 'acceptEdits', choice },
      { workspace: bravo, text: 'Other project', queue },
    ] });
    await mount();
    await enter();
    expect(bridge.send).toHaveBeenCalledTimes(1);
    expect(loadAccessModes()).toEqual({ [SESSION_ID]: 'acceptEdits' });
    expect(draftAt(loadWorkspaceDrafts(), alpha)).toBeUndefined();
    expect(draftAt(loadWorkspaceDrafts(), bravo)).toEqual({ workspace: bravo, text: 'Other project', queue });
  });

  it.each([false, true])('migrates only the confirmed draft, guarding a late same-chat writer %s', async conflict => {
    let admit!: () => void;
    bridge.send.mockImplementationOnce(() => new Promise(resolve => {
      admit = () => resolve({ session_id: SESSION_ID, created_workspace: alpha, created_session_at: 100 });
    }));
    await mount();
    await type('First prompt');
    await enter();
    await type('Keep this follow-up');
    const peer = { ['session:' + SESSION_ID_2]: 'Changed during send', new: 'Pending elsewhere' };
    const key = 'session:' + SESSION_ID;
    saveDrafts(conflict ? { ...peer, [key]: 'Other writer' } : peer);
    await act(async () => admit());
    expect(input().value).toBe('Keep this follow-up');
    expect(loadDrafts()).toEqual({ ...peer, [key]: conflict ? 'Other writer' : 'Keep this follow-up' });
    expect(bridge.send).toHaveBeenCalledTimes(1);
  });

  it('keeps the focused follow-up editor, composition and selection through a verified first send', async () => {
    let admit!: () => void;
    bridge.send.mockImplementationOnce(() => new Promise(resolve => {
      admit = () => resolve({ session_id: SESSION_ID, created_workspace: alpha, created_session_at: 100 });
    }));
    await mount();
    await type('First prompt');
    await enter();
    const field = input();
    await act(async () => {
      field.focus();
      field.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
    });
    await type('Follow up 漢字');
    field.setSelectionRange(2, 7, 'backward');
    expect(field.dataset.composing).toBe('true');
    await act(async () => admit());
    expect(input()).toBe(field);
    expect(document.activeElement).toBe(field);
    expect(field.value).toBe('Follow up 漢字');
    expect(field.dataset.composing).toBe('true');
    expect([field.selectionStart, field.selectionEnd, field.selectionDirection]).toEqual([2, 7, 'backward']);
    await act(async () => { field.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true })); });
    expect(field.dataset.composing).toBeUndefined();
    expect(bridge.send).toHaveBeenCalledTimes(1);
  });

  it('clears a retained first prompt before adoption and never migrates private recovery rows', async () => {
    await mount();
    for (let i = 0; i < MAX_UNSENT_MESSAGES; i++) {
      let fail!: () => void;
      bridge.send.mockImplementationOnce(() => new Promise((_, reject) => {
        fail = () => reject(new Error('Not admitted'));
      }));
      await type('Failed private prompt ' + i);
      await enter();
      await type('New unsent draft');
      await act(async () => fail());
    }
    const list = () => container.querySelector<HTMLSelectElement>('.unsent-card select');
    expect(list()?.options).toHaveLength(MAX_UNSENT_MESSAGES);
    expect(container.querySelector('.unsent-card')?.textContent).toContain('Until you leave this draft');
    expect(JSON.stringify(localStorage)).not.toContain('Failed private prompt');
    let admit!: () => void;
    bridge.send.mockImplementationOnce(() => new Promise(resolve => {
      admit = () => resolve({ session_id: SESSION_ID, created_workspace: alpha, created_session_at: 100 });
    }));
    await enter();
    expect(input().value).toBe('New unsent draft');
    expect(input().readOnly).toBe(true);
    expect(draftAt(loadWorkspaceDrafts(), alpha)?.text).toBe('New unsent draft');
    await act(async () => admit());
    expect(input().value).toBe('');
    expect(input().readOnly).toBe(false);
    expect(list()).toBeNull();
    expect(container.querySelector('.unsent-card')).toBeNull();
    expect(loadDrafts()).toEqual({});
    expect(draftAt(loadWorkspaceDrafts(), alpha)?.text).toBeUndefined();
    expect(bridge.send).toHaveBeenCalledTimes(MAX_UNSENT_MESSAGES + 1);
  });

  it('restores a rejected send to its project without changing the chosen primary', async () => {
    saveWorkspaceDrafts({ entries: [{ workspace: alpha, text: 'Retry this', choice }] });
    bridge.send.mockRejectedValueOnce(new Error('Try again'));
    await mount();
    await enter();
    expect(bridge.send).toHaveBeenCalledTimes(1);
    expect(input().value).toBe('Retry this');
    expect(agent()).toBe('coach');
    expect(draftAt(loadWorkspaceDrafts(), alpha)?.text).toBe('Retry this');
    expect(draftAt(loadWorkspaceDrafts(), alpha)?.choice).toEqual(choice);
  });

  it('binds an effort-only draft to the exact chosen model, including explicit Default', async () => {
    displayed = pending(alpha, { reasoning_effort: 'low' });
    await mount();
    await click('[aria-label="Reasoning variant"]');
    const options = Array.from(document.querySelectorAll<HTMLElement>('[role="option"]'));
    await act(async () => options.find((entry) => entry.textContent === 'Default')!.click());
    expect(draftAt(loadWorkspaceDrafts(), alpha)?.choice).toEqual({
      modelId: 'base', baselineModelId: 'base', agent: 'build', effectiveModelId: 'base', effort: 'default',
    });
    await project(bravo);
    expect(bridge.restore).not.toHaveBeenCalled();
    await project(alpha);
    expect(bridge.restore).toHaveBeenCalledWith({
      model_id: 'base', agent: 'build', effective_model_id: 'base', effort: 'default',
    });
    expectNoSideEffects();
  });

  it('retires a legacy queue review when switching projects without moving or sending the message', async () => {
    saveWorkspaceDrafts({ entries: [{ workspace: alpha, queue, held: true }] });
    await mount();
    await click('[aria-label="Send next queued prompt"]');
    const selector = '[aria-label="Send the reviewed queued message in a new chat in this project"]';
    expect(container.querySelector(selector)).toBeTruthy();
    await click('[aria-label="Send next queued prompt"]');
    expect(container.querySelectorAll(selector)).toHaveLength(1);
    await project(bravo);
    expect(container.querySelector(selector)).toBeNull();
    expect(queueView()).toBeNull();
    await project(alpha);
    expect(container.querySelector(selector)).toBeNull();
    expect(draftAt(loadWorkspaceDrafts(), alpha)?.queue).toEqual(queue);
    expect(bridge.send).not.toHaveBeenCalled();
  });

  it.each(['admitted', 'rejected'])('keeps a late %s command in its original queue after switching projects', async (outcome) => {
    const command = { id: 'before', text: 'Review the fixture', createdAt: 1,
      overrides: { agent: 'general', subtask: true, model: null } };
    const elsewhere = { ...queue[0]!, text: 'Only in Bravo' };
    saveWorkspaceDrafts({ entries: [
      { workspace: alpha, queue: [command, ...queue], access: 'acceptEdits' },
      { workspace: bravo, text: 'Other project', queue: [elsewhere], access: 'ask' },
    ] });
    let finish!: (result: { session_id: string; created_workspace: string }) => void;
    let reject!: (error: Error) => void;
    bridge.send.mockImplementation(() => new Promise((resolve, fail) => { finish = resolve; reject = fail; }));
    await mount();
    await click('[aria-label="Send next queued prompt"]');
    expect(bridge.send).not.toHaveBeenCalled();
    expect(container.textContent).toContain('This queued message has no verified destination.');
    await click('[aria-label="Send the reviewed queued message in a new chat in this project"]');
    expect(bridge.send).toHaveBeenCalledTimes(1);
    expect(bridge.invoke).toHaveBeenCalledWith('send_prompt', {
      prompt: command.text, overrides: command.overrides, queueTarget: { kind: 'draft', workspace: alpha },
    });
    const held = draftAt(loadWorkspaceDrafts(), alpha)?.queue;
    expect(held).toEqual([{ ...command, delivery: expect.any(Object) }, ...queue]);
    expect(held?.[0].target).toBeUndefined();
    await project(bravo);
    await act(async () => {
      if (outcome === 'admitted') finish({ session_id: SESSION_ID, created_workspace: alpha });
      else reject(new Error('Rejected'));
    });
    expect(input().value).toBe('Other project');
    expect(queueView()?.textContent).toContain('Only in Bravo');
    expect(access()).toBe('ask');
    expect(draftAt(loadWorkspaceDrafts(), bravo)?.queue).toEqual([elsewhere]);
    if (outcome === 'admitted') {
      expect(loadAccessModes()).toEqual({ [SESSION_ID]: 'acceptEdits' });
      expect(loadQueueStore()['session:' + SESSION_ID]).toEqual(queue);
      expect(draftAt(loadWorkspaceDrafts(), alpha)).toBeUndefined();
    } else {
      expect(draftAt(loadWorkspaceDrafts(), alpha)?.queue).toEqual([command, ...queue]);
      expect(draftAt(loadWorkspaceDrafts(), alpha)?.held).toBe(true);
      expect(loadAccessModes()).toEqual({});
    }
    expect(bridge.send).toHaveBeenCalledTimes(1);
  });
});

describe('Git draft workspace commands', () => {
  const reviewId = 'aaaaaaaa-1111-4111-8111-111111111111';
  const createdReview = 'bbbbbbbb-1111-4111-8111-111111111111';
  const creationId = 'cccccccc-1111-4111-8111-111111111111';
  const head = 'a'.repeat(40);
  const release = 'b'.repeat(40);
  const checkout = (name: string, current = false) => ({
    name, path: '/work/' + name, is_main: current, is_current: current, head: current ? head : release,
    branch: current ? 'main' : 'truongcode/' + name, detached: false, prunable: false, locked: false,
  });
  function inventory(branches = ['main', 'release']): WorktreeList {
    return {
      review_id: reviewId, repo_root: alpha, repo_name: 'alpha', worktrees_dir: '/work', branches,
      creation: { id: creationId, head, startup: 'echo configured',
        branches: branches.map(name => [name, name === 'main' ? head : release]) },
      worktrees: [checkout('alpha', true), { ...checkout('missing'), prunable: true }, checkout('bravo')],
    };
  }
  const created: WorktreeCreateResult = {
    worktree: checkout('ticket'),
    startup: { status: 'ok', output: '', exit_code: 0, duration_ms: 15, truncated: false },
  };
  function git(list = inventory()) {
    const app = bridge.invoke.getMockImplementation()!;
    const host = {
      list: vi.fn(async () => list),
      settings: vi.fn(async () => ({ startup: 'echo configured', config_path: alpha + '/opencode.toml' })),
      create: vi.fn(async () => {
        list.worktrees.push(created.worktree);
        list.review_id = createdReview;
        return created;
      }),
    };
    bridge.invoke.mockImplementation(async (cmd: string, args) => {
      if (cmd === 'list_worktrees') return host.list();
      if (cmd === 'get_worktree_settings') return host.settings();
      if (cmd === 'create_worktree') return host.create();
      return app(cmd, args);
    });
    return host;
  }
  const menu = () => document.getElementById('worktree-menu');
  const field = (name: string) => menu()!.querySelector<HTMLElement>('[name="worktree-' + name + '"]')!;
  const row = (name: string) => container.querySelector<HTMLElement>('.palette-command-row[aria-label="' + name + '…"]');
  const create = () => menu()!.querySelector<HTMLButtonElement>('.worktree-menu-create')!;
  const optIn = () => menu()?.querySelector<HTMLInputElement>('.worktree-menu-draft input');
  const draftOffer = () => container.querySelector<HTMLElement>('[data-worktree-draft]');
  const location = { key: 'o', code: 'KeyO', ctrlKey: true, altKey: true };
  const branch = { key: 'B', code: 'KeyB', ctrlKey: true, altKey: true, shiftKey: true };
  const palette = { key: 'k', code: 'KeyK', ctrlKey: true, shiftKey: true };

  async function key(init: KeyboardEventInit, target: EventTarget = document.activeElement ?? window) {
    const event = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, ...init });
    await act(async () => { target.dispatchEvent(event); });
    return event.defaultPrevented;
  }
  async function prepare() {
    await key(branch, input());
    const base = field('base') as HTMLSelectElement;
    expect(document.activeElement).toBe(base);
    expect(base.size).toBe(3);
    await act(async () => {
      base.value = 'release';
      base.dispatchEvent(new Event('change', { bubbles: true }));
    });
    expect(await key({ key: 'Enter' })).toBe(true);
    expect(document.activeElement).toBe(field('name'));
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(field('name'), 'ticket');
      field('name').dispatchEvent(new Event('input', { bubbles: true }));
    });
    expect(menu()?.textContent).toContain('from release');
    expect(menu()?.textContent).toContain('startup script');
    expect(await key({ key: 'Enter' })).toBe(true);
    expect(calls('create_worktree')).toEqual([]);
  }
  function noWrites() {
    expectNoSideEffects();
    for (const command of ['open_workspace', 'open_worktree', 'create_worktree', 'save_worktree_settings', 'remove_worktree']) {
      expect(calls(command)).toEqual([]);
    }
  }

  it('cycles draft worktree choices without acting on them or dropping a typed name', async () => {
    const cycle = { key: 'l', code: 'KeyL', ctrlKey: true, altKey: true };
    git();
    await mount();
    await type('Alpha only');
    expect(await key({ ...cycle, isComposing: true }, input())).toBe(false);
    expect(await key({ ...cycle, repeat: true }, input())).toBe(false);
    expect(menu()).toBeNull();
    expect(await key(cycle, input())).toBe(true);
    const name = field('name') as HTMLInputElement;
    expect(document.activeElement).toBe(name);
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(name, 'topic');
      name.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await key({ ...cycle, repeat: true });
    expect(document.activeElement).toBe(name);
    expect(await key(cycle)).toBe(true);
    expect(document.activeElement?.getAttribute('data-worktree')).toBe('bravo');
    await key(cycle);
    expect(document.activeElement).toBe(menu()!.querySelector('.worktree-menu-list'));
    await key(cycle);
    expect(document.activeElement).toBe(name);
    expect(name.value).toBe('topic');
    await key({ key: 'Escape' });
    expect(menu()).toBeNull();
    expect(input().value).toBe('Alpha only');
    noWrites();
  });

  it('offers the configured cycle action in the palette and respects it inside the picker', async () => {
    git();
    localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ keymapOverrides: { cycleDraftWorkspace: ['F7'] } }));
    await mount();
    await key(palette);
    expect(row('Cycle draft workspace')?.textContent).toContain('F7');
    await act(async () => row('Cycle draft workspace')!.click());
    expect(document.activeElement).toBe(field('name'));
    expect(menu()?.getAttribute('aria-keyshortcuts')).toBe('F7');
    expect(await key({ key: 'F7', code: 'F7' })).toBe(true);
    expect(document.activeElement?.getAttribute('data-worktree')).toBe('bravo');
    noWrites();
  });

  it('opens a neutral checkout group, skips invalid rows and restores focus on Escape', async () => {
    git();
    await mount();
    await type('Alpha only');
    expect(await key(location, input())).toBe(true);
    expect(menu()?.querySelector('.worktree-menu-list')).toBe(document.activeElement);
    await key({ key: 'Enter', repeat: true });
    expect(await key({ key: 'ArrowDown' })).toBe(true);
    expect(document.activeElement?.getAttribute('data-worktree')).toBe('bravo');
    await key({ key: 'Escape', isComposing: true });
    expect(menu()).not.toBeNull();
    expect(await key({ key: 'Escape' })).toBe(true);
    expect(menu()).toBeNull();
    expect(document.activeElement).toBe(container.querySelector('.composer-worktree-switcher'));
    expect(input().value).toBe('Alpha only');
    noWrites();
  });

  it('uses configured bindings in the palette and switches only after an explicit checkout choice', async () => {
    git();
    localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
      keymapOverrides: { selectDraftWorkspace: ['F7'], chooseDraftBranch: ['F8'] },
    }));
    saveWorkspaceDrafts({ entries: [{ workspace: bravo, text: 'Bravo only' }] });
    await mount();
    await type('Alpha only');
    expect(container.querySelector('.composer-worktree-switcher')?.getAttribute('aria-keyshortcuts')).toBe('F7 F8');
    expect(await key(location, input())).toBe(false);
    expect(await key(branch, input())).toBe(false);
    await key(palette);
    expect(row('Choose base branch')?.textContent).toContain('F8');
    expect(row('Choose draft workspace')?.textContent).toContain('F7');
    await act(async () => row('Choose base branch')!.click());
    expect(document.activeElement).toBe(field('base'));
    await key({ key: 'Escape' });
    expect(await key({ key: 'F8', code: 'F8' }, input())).toBe(true);
    expect(document.activeElement).toBe(field('base'));
    await key({ key: 'Escape' });
    await key(palette);
    await act(async () => row('Choose draft workspace')!.click());
    expect(document.activeElement).toBe(menu()!.querySelector('.worktree-menu-list'));
    noWrites();
    await act(async () => menu()!.querySelector<HTMLElement>('[data-worktree="bravo"]')!.click());
    expect(calls('open_workspace')).toEqual([]);
    expect(calls('open_worktree')).toEqual([['open_worktree', { path: bravo, expectedWorkspace: alpha, reviewId }]]);
    expect(input().value).toBe('Bravo only');
    expect(draftAt(loadWorkspaceDrafts(), alpha)?.text).toBe('Alpha only');
    expectNoSideEffects();
  });

  it('creates once from the chosen base only through Create and opens a clean draft', async () => {
    git();
    await mount();
    await type('Alpha only');
    await prepare();
    expect(optIn()?.checked).toBe(false);
    noWrites();
    await act(async () => create().click());
    expect(calls('create_worktree')).toEqual([['create_worktree', {
      expectedWorkspace: alpha, name: 'ticket', base: 'release', creationId, commit: release,
    }]]);
    expect(calls('open_workspace')).toEqual([]);
    expect(calls('open_worktree')).toEqual([['open_worktree',
      { path: created.worktree.path, expectedWorkspace: alpha, reviewId: createdReview }]]);
    expect(input().value).toBe('');
    expect(draftAt(loadWorkspaceDrafts(), alpha)?.text).toBe('Alpha only');
    expect(draftOffer()).toBeNull();
    expectNoSideEffects();
  });

  it.each(['missing', 'id', 'tip', 'startup', 'branch'])(
    'keeps the name and base but blocks creation on a %s receipt mismatch', async reason => {
      const host = git();
      await mount();
      await prepare();
      const review = () => menu()?.querySelector('.worktree-create-review');
      expect(create().getAttribute('aria-describedby')).toBe(review()?.id);
      expect(review()?.querySelector('summary')?.textContent).toContain(release.slice(0, 12));
      expect(review()?.querySelector('details > code')?.textContent).toBe(release);
      expect(review()?.querySelector('pre')?.textContent).toBe('echo configured');
      const next = inventory();
      if (reason === 'missing') delete next.creation;
      if (reason === 'id') next.creation!.id = 'bad';
      if (reason === 'tip') next.creation!.head = release;
      if (reason === 'startup') next.creation!.startup = 'PRIVATE_SCRIPT';
      if (reason === 'branch') next.creation!.branches[1][0] = 'Release';
      host.list.mockResolvedValueOnce(next);
      await act(async () => menu()!.querySelector<HTMLButtonElement>('.worktree-menu-refresh')!.click());
      expect((field('name') as HTMLInputElement).value).toBe('ticket');
      expect((field('base') as HTMLSelectElement).value).toBe('release');
      expect(review()).toBeNull();
      expect(menu()?.textContent).not.toContain('PRIVATE_SCRIPT');
      expect(create().disabled).toBe(true);
      await act(async () => create().form!.requestSubmit(create()));
      noWrites();
    },
  );

  it('does not replay a failed create and requires a new deliberate click on a refreshed commit', async () => {
    const host = git();
    await mount();
    await prepare();
    const form = create().form!;
    await act(async () => form.requestSubmit());
    noWrites();
    const before = host.list.mock.calls.length;
    let fail!: (error: Error) => void;
    host.create.mockImplementationOnce(() => new Promise((_resolve, reject) => { fail = reject; }));
    await act(async () => { create().click(); create().click(); });
    expect(create().disabled).toBe(true);
    expect(host.create).toHaveBeenCalledTimes(1);
    await act(async () => fail(new Error('Review the commit again.')));
    expect(host.list.mock.calls.length).toBe(before + 1);
    expect(menu()?.textContent).toContain('Review the commit again.');
    expect(create().disabled).toBe(true);
    expect((field('name') as HTMLInputElement).value).toBe('ticket');
    const next = inventory();
    const commit = 'c'.repeat(40);
    next.creation!.id = 'dddddddd-1111-4111-8111-111111111111';
    next.creation!.branches[1][1] = commit;
    host.list.mockResolvedValueOnce(next);
    await act(async () => menu()!.querySelector<HTMLButtonElement>('.worktree-menu-refresh')!.click());
    expect((field('base') as HTMLSelectElement).value).toBe('release');
    expect(menu()?.querySelector('details > code')?.textContent).toBe(commit);
    expect(host.create).toHaveBeenCalledTimes(1);
    await act(async () => create().click());
    expect(calls('create_worktree')[1]).toEqual(['create_worktree', {
      expectedWorkspace: alpha, name: 'ticket', base: 'release', creationId: next.creation!.id, commit,
    }]);
    expectNoSideEffects();
  });

  const plain = '  Fix the sorting issue.\nKeep 日本語 labels.  ';
  async function askForDraft() {
    await mount();
    await type(plain);
    await prepare();
    expect(optIn()?.disabled).toBe(false);
    await act(async () => optIn()!.click());
    expect(optIn()?.checked).toBe(true);
    noWrites();
    await act(async () => create().click());
  }

  it('copies only plain text on explicit acceptance after a successful creation and checkout', async () => {
    git();
    displayed = pending(alpha, { model_id: 'special', base_model_id: 'special' });
    await askForDraft();
    expect(input().value).toBe('');
    expect(draftAt(loadWorkspaceDrafts(), created.worktree.path)).toBeUndefined();
    expect(draftOffer()?.textContent).toContain('Copy draft');
    expect(draftOffer()?.textContent).not.toContain('sorting');
    await click('[data-worktree-draft] .button');
    expect(input().value).toBe(plain);
    expect(draftAt(loadWorkspaceDrafts(), alpha)?.text).toBe(plain);
    expect(draftAt(loadWorkspaceDrafts(), alpha)?.choice?.modelId).toBe('special');
    // The ordinary draft saver attaches the destination model, never the source model.
    expect(draftAt(loadWorkspaceDrafts(), created.worktree.path)).toEqual({
      workspace: created.worktree.path, text: plain,
      choice: { modelId: 'base', baselineModelId: 'base', agent: 'build' },
    });
    expect(draftOffer()).toBeNull();
    expectNoSideEffects();
  });

  it('accepts the first new checkout only after native issues its review ticket', async () => {
    const list = inventory();
    list.worktrees = [list.worktrees[0]];
    delete list.review_id;
    git(list);
    await askForDraft();
    expect(calls('open_worktree')).toEqual([['open_worktree',
      { path: created.worktree.path, expectedWorkspace: alpha, reviewId: createdReview }]]);
    expect(draftOffer()?.textContent).toContain('Copy draft');
    expect(input().value).toBe('');
    expectNoSideEffects();
  });

  it('preserves an explicit draft choice only across writes belonging to another history', async () => {
    git();
    await mount();
    await type(plain);
    await prepare();
    await act(async () => optIn()!.click());
    expect(optIn()?.checked).toBe(true);
    const storage = async (key: string | null) => {
      await act(async () => { window.dispatchEvent(new StorageEvent('storage', { key })); });
    };
    await storage('truongcode.history.v1.' + 'f'.repeat(64) + '.' + WORKSPACE_DRAFTS_KEY);
    expect(optIn()?.checked).toBe(true);
    await storage(WORKSPACE_DRAFTS_KEY);
    expect(optIn()?.checked).toBe(false);
    await act(async () => optIn()!.click());
    expect(optIn()?.checked).toBe(true);
    await storage(null);
    expect(optIn()?.checked).toBe(false);
    noWrites();
  });

  it('invalidates the optional draft choice on name and branch changes', async () => {
    git();
    await mount();
    await type(plain);
    await prepare();
    await act(async () => optIn()!.click());
    expect(optIn()?.checked).toBe(true);
    for (const name of ['other', 'ticket']) {
      await act(async () => {
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(field('name'), name);
        field('name').dispatchEvent(new Event('input', { bubbles: true }));
      });
      expect(optIn()?.checked).toBe(false);
    }
    await act(async () => optIn()!.click());
    await act(async () => {
      (field('base') as HTMLSelectElement).value = 'main';
      field('base').dispatchEvent(new Event('change', { bubbles: true }));
    });
    expect(optIn()?.checked).toBe(false);
    noWrites();
  });

  it.each(['dismiss', 'escape', 'blur', 'storage', 'edit', 'permission', 'remount'])(
    'retires a draft suggestion permanently after %s', async (reason) => {
      git();
      await askForDraft();
      const button = draftOffer()!.querySelector<HTMLButtonElement>('.button')!;
      if (reason === 'dismiss') await click('[data-worktree-draft] .icon-button');
      if (reason === 'escape') await key({ key: 'Escape' }, button);
      if (reason === 'blur') await act(async () => { window.dispatchEvent(new Event('blur')); });
      if (reason === 'storage') await act(async () => {
        window.dispatchEvent(new StorageEvent('storage', { key: WORKSPACE_DRAFTS_KEY }));
      });
      if (reason === 'edit') {
        await type('Replace');
        await type('');
      }
      if (reason === 'permission') await act(async () => {
        bridge.agent!({ payload: { type: 'permission_requested', request: {
          id: 'ask', session_id: SESSION_ID, action: 'read', target: 'Review permission first',
        } } });
      });
      if (reason === 'remount') {
        await act(async () => root.unmount());
        root = createRoot(container);
        await mount();
      }
      expect(draftOffer()).toBeNull();
      await act(async () => button.click());
      expect(input().value).toBe('');
      expect(draftAt(loadWorkspaceDrafts(), created.worktree.path)).toBeUndefined();
      expect(draftAt(loadWorkspaceDrafts(), alpha)?.text).toBe(plain);
      expectNoSideEffects();
    },
  );

  it('keeps a pre-existing destination draft intact', async () => {
    saveWorkspaceDrafts({ entries: [{ workspace: created.worktree.path, text: 'Existing text' }] });
    git();
    await askForDraft();
    expect(draftOffer()).toBeNull();
    expect(input().value).toBe('Existing text');
    expect(draftAt(loadWorkspaceDrafts(), alpha)?.text).toBe(plain);
    expectNoSideEffects();
  });

  it.each(['source', 'destination'])('refuses a changed %s draft on disk without a storage event', async (where) => {
    git();
    await askForDraft();
    const book = loadWorkspaceDrafts();
    if (where === 'source') book.entries[0].text = 'Changed';
    else book.entries.push({ workspace: created.worktree.path, text: 'Other chat' });
    expect(saveWorkspaceDrafts(book)).toBe(true);
    await click('[data-worktree-draft] .button');
    expect(draftOffer()).toBeNull();
    expect(input().value).toBe('');
    expect(loadWorkspaceDrafts()).toEqual(book);
    expectNoSideEffects();
  });

  it.each(['startup', 'settings', 'replacement', 'interrupted'])(
    'does not copy after a changed or failed %s during creation', async (why) => {
      const list = inventory();
      const host = git(list);
      host.create.mockImplementationOnce(async () => {
        list.worktrees.push(why === 'replacement' ? { ...created.worktree, head: 'changed' } : created.worktree);
        list.review_id = createdReview;
        if (why === 'settings') host.settings.mockResolvedValue({ startup: 'changed', config_path: alpha + '/opencode.toml' });
        if (why === 'interrupted') window.dispatchEvent(new Event('blur'));
        return why === 'startup' ? {
          ...created, startup: { ...created.startup, status: 'failed', exit_code: 1 },
        } : created;
      });
      await askForDraft();
      expect(draftOffer()).toBeNull();
      expect(draftAt(loadWorkspaceDrafts(), created.worktree.path)).toBeUndefined();
      expect(draftAt(loadWorkspaceDrafts(), alpha)?.text).toBe(plain);
      expectNoSideEffects();
    },
  );

  it('does not open a checkout after the user dismisses a pending creation', async () => {
    const list = inventory();
    const host = git(list);
    let finish!: (value: WorktreeCreateResult) => void;
    host.create.mockImplementationOnce(() => new Promise((resolve) => { finish = resolve; }));
    await mount();
    await prepare();
    await act(async () => create().click());
    expect(host.create).toHaveBeenCalledTimes(1);
    await key({ key: 'Escape' });
    await type('Still here');
    list.worktrees.push(created.worktree);
    await act(async () => finish(created));
    expect(calls('open_workspace')).toEqual([]);
    expect(calls('open_worktree')).toEqual([]);
    expect(input().value).toBe('Still here');
    expect(menu()).toBeNull();
    expectNoSideEffects();
  });

  async function openSettings() {
    await key(palette);
    await click('.palette-command-row[aria-label="Settings"]');
    await act(async () => { await vi.dynamicImportSettled(); });
    await click('#settings-tab-worktrees');
  }

  it('uses the same reviewed checkout route in Settings and preserves the originating draft', async () => {
    git();
    await mount();
    await type('Unsaved in the primary');
    await openSettings();
    noWrites();
    await click('.settings-worktree-action[aria-label="Open worktree bravo"]');
    expect(calls('open_workspace')).toEqual([]);
    expect(calls('open_worktree')).toEqual([['open_worktree', { path: bravo, expectedWorkspace: alpha, reviewId }]]);
    expect(draftAt(loadWorkspaceDrafts(), alpha)?.text).toBe('Unsaved in the primary');
    expect(displayed.workspace_path).toBe(bravo);
  });

  it('labels namesake checkouts by branch and path and returns to the same draft from Settings', async () => {
    const list = inventory();
    list.worktrees.push({ ...checkout('alpha'), path: '/révision/alpha', branch: 'topic/second' });
    git(list);
    await mount();
    await type('Still composing');
    await key(location, input());
    const locationButton = menu()!.querySelector<HTMLButtonElement>('[data-worktree-path="/révision/alpha"]')!;
    expect(locationButton.getAttribute('aria-label')).toBe('Open worktree alpha · topic/second · /révision/alpha');
    expect(locationButton.textContent).toContain('révision/alpha');
    await key({ key: 'Escape' });
    await openSettings();
    const actions = [...container.querySelectorAll<HTMLButtonElement>('.settings-worktree-action[aria-label^="Open worktree alpha"]')];
    expect(actions.map(button => button.getAttribute('aria-label'))).toEqual([
      'Open worktree alpha · main · ' + alpha, 'Open worktree alpha · topic/second · /révision/alpha',
    ]);
    await act(async () => actions[0].click());
    expect(container.querySelector('#settings-panel-worktrees')).toBeNull();
    expect(input().value).toBe('Still composing');
    expect(displayed.workspace_path).toBe(alpha);
    noWrites();
  });

  it('preserves the active chat on opening the current checkout in Settings', async () => {
    displayed = pending(alpha, { session: session(), sessions: [session()] });
    git();
    await mount();
    await openSettings();
    await click('.settings-worktree-action[aria-label="Open worktree alpha"]');
    expect(container.querySelector('#settings-panel-worktrees')).toBeNull();
    expect(displayed.session?.id).toBe(SESSION_ID);
    noWrites();
  });

  it.each([undefined, 'not-a-ticket'])('never falls back to arbitrary open with receipt %s', async ticket => {
    git({ ...inventory(), review_id: ticket });
    await mount();
    await type('Stay in this checkout');
    await key(location, input());
    await act(async () => menu()!.querySelector<HTMLElement>('[data-worktree="bravo"]')!.click());
    noWrites();
    expect(displayed.workspace_path).toBe(alpha);
    expect(input().value).toBe('Stay in this checkout');
  });

  describe('remembered checkout for new chats', () => {
    const first = { repo_root: alpha, path: alpha, project_id: '1-2', checkout_id: '1-2' };
    const second = { ...first, path: bravo, checkout_id: '3-4' };
    const ask = () => key({ key: 'n', code: 'KeyN', ctrlKey: true }, window);
    const save = (value = second) => saveCheckoutChoice(alpha, undefined, value);
    const noImplicitActions = () => {
      expectNoSideEffects();
      for (const name of ['open_workspace', 'open_worktree', 'create_worktree', 'remove_worktree', 'move_session']) {
        expect(calls(name)).toEqual([]);
      }
    };
    function checked() {
      const host = git();
      host.list.mockImplementation(async () => {
        const list = inventory();
        for (const row of list.worktrees) row.is_current = row.path === displayed.workspace_path;
        return list;
      });
      const app = bridge.invoke.getMockImplementation()!;
      const identify = vi.fn(async (path: string) => path === alpha ? first : second);
      const recall = vi.fn(async (target: DraftCheckout) => {
        displayed = pending(target.path);
        return displayed;
      });
      bridge.invoke.mockImplementation(async (command, args) => {
        if (command === 'draft_checkout') return identify(args.expectedWorkspace);
        if (command === 'restore_draft_checkout') return recall(args.target);
        return app(command, args);
      });
      return { ...host, identify, recall };
    }

    const fresh = { repo_root: alpha, project_id: first.project_id, create: true as const };
    const preset = () => container.querySelector<HTMLElement>('[data-worktree-preset]');
    const keep = () => menu()!.querySelector<HTMLButtonElement>('.worktree-menu-keep')!;
    const review = () => click('[data-worktree-preset] .button');
    async function keepChoice() {
      const host = checked();
      await mount();
      await type(plain);
      await prepare();
      expect(optIn()?.checked).toBe(false);
      await act(async () => optIn()!.click());
      expect(host.identify).not.toHaveBeenCalled();
      expect(keep().disabled).toBe(false);
      await act(async () => keep().click());
      expect(menu()).toBeNull();
      expect(preset()?.textContent).toContain('ticket from release');
      expect(preset()?.textContent).toContain('Send still uses the current checkout.');
      expect(host.identify).toHaveBeenCalledExactlyOnceWith(alpha);
      expect(host.recall).not.toHaveBeenCalled();
      expect(input().value).toBe(plain);
      expect(checkoutChoices()).toEqual([]);
      expect(JSON.stringify(localStorage)).not.toMatch(/ticket|release|echo configured/);
      noImplicitActions();
      return host;
    }

    it('keeps one draft choice through typing and prefills only on a fresh explicit review', async () => {
      const host = await keepChoice();
      await type('Updated draft');
      const callsBefore = host.list.mock.calls.length;
      await review();
      expect(host.list).toHaveBeenCalledTimes(callsBefore + 1);
      expect(host.identify).toHaveBeenCalledTimes(2);
      expect(menu()?.textContent).toContain('Review worktree');
      expect((field('name') as HTMLInputElement).value).toBe('ticket');
      expect((field('base') as HTMLSelectElement).value).toBe('release');
      expect(document.activeElement).toBe(field('name'));
      expect(optIn()?.checked).toBe(false);
      expect(await key({ key: 'Enter' })).toBe(true);
      expect(input().value).toBe('Updated draft');
      noImplicitActions();
      const next = inventory();
      host.create.mockImplementationOnce(async () => {
        next.worktrees.push(created.worktree);
        next.review_id = createdReview;
        host.list.mockResolvedValue(next);
        return created;
      });
      await act(async () => create().click());
      expect(calls('create_worktree')).toEqual([['create_worktree', {
        expectedWorkspace: alpha, name: 'ticket', base: 'release', creationId, commit: release,
      }]]);
      expect(calls('open_worktree')).toEqual([['open_worktree',
        { path: created.worktree.path, expectedWorkspace: alpha, reviewId: createdReview }]]);
      expect(draftAt(loadWorkspaceDrafts(), alpha)?.text).toBe('Updated draft');
      expect(input().value).toBe('');
      expect(draftOffer()).toBeNull();
      expect(preset()).toBeNull();
      expectNoSideEffects();
    });

    it.each(['owner', 'config', 'script', 'inventory', 'tip', 'branch', 'directory', 'conflict', 'taken'])(
      'retires an unavailable or changed worktree choice on review of %s', async reason => {
        const host = await keepChoice();
        const list = inventory();
        if (reason === 'owner') host.identify.mockResolvedValueOnce({ ...first, project_id: '9-7', checkout_id: '9-7' });
        if (reason === 'config') host.settings.mockResolvedValueOnce({ startup: 'echo configured', config_path: '/other/opencode.toml' });
        if (reason === 'script') host.settings.mockResolvedValueOnce({ startup: 'PRIVATE_SCRIPT', config_path: alpha + '/opencode.toml' });
        if (reason === 'tip') list.worktrees[0].head = 'new head';
        if (reason === 'branch') list.branches = ['main'];
        if (reason === 'directory') list.worktrees_dir = '/elsewhere';
        if (reason === 'conflict') list.worktrees.push(created.worktree);
        if (reason === 'taken') list.branches.push('TruongCode/Ticket');
        if (reason === 'inventory') host.list.mockRejectedValueOnce(new Error('Unavailable'));
        else host.list.mockResolvedValueOnce(list);
        await review();
        expect(menu()).toBeNull();
        expect(preset()).toBeNull();
        expect(container.textContent).not.toContain('PRIVATE_SCRIPT');
        expect(input().value).toBe(plain);
        expect(host.recall).not.toHaveBeenCalled();
        noImplicitActions();
      },
    );

    it.each(['edit', 'blur', 'permission', 'dismiss', 'remount', 'escape', 'reopen'])(
      'never opens the preset after an interruption by %s', async reason => {
        const host = await keepChoice();
        let finish!: (value: DraftCheckout) => void;
        host.identify.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
        await review();
        expect(preset()?.textContent).toContain('Checking');
        if (reason === 'edit') await type('Edited while waiting');
        if (reason === 'blur') await act(async () => { window.dispatchEvent(new Event('blur')); });
        if (reason === 'dismiss') await click('[aria-label="Forget worktree choice"]');
        if (reason === 'escape') await key({ key: 'Escape' }, preset()!.querySelector('.button')!);
        if (reason === 'reopen') await key(branch, input());
        if (reason === 'permission') await act(async () => {
          bridge.agent!({ payload: { type: 'permission_requested', request: {
            id: 'notice', session_id: SESSION_ID, action: 'read', target: 'Review first',
          } } });
        });
        if (reason === 'remount') {
          await act(async () => root.unmount());
          root = createRoot(container);
          await mount();
        }
        await act(async () => finish(first));
        expect(preset()).toBeNull();
        if (reason === 'reopen') {
          expect((field('name') as HTMLInputElement).value).toBe('');
          expect((field('base') as HTMLSelectElement).value).toBe('');
        } else expect(menu()).toBeNull();
        expect(input().value).toBe(reason === 'edit' ? 'Edited while waiting' : plain);
        noImplicitActions();
      },
    );

    it('expires the old approval without discarding the reviewed form or automatically creating', async () => {
      const host = await keepChoice();
      await review();
      const next = inventory();
      next.creation!.id = 'dddddddd-1111-4111-8111-111111111111';
      next.creation!.branches[1][1] = 'e'.repeat(40);
      host.list.mockResolvedValueOnce(next);
      const later = Date.now() + 16 * 60_000;
      const clock = vi.spyOn(Date, 'now').mockReturnValue(later);
      try {
        await act(async () => create().click());
        expect(menu()?.textContent).toContain('Check the refreshed commit');
        expect(menu()?.querySelector('details > code')?.textContent).toBe('e'.repeat(40));
        expect((field('name') as HTMLInputElement).value).toBe('ticket');
        expect((field('base') as HTMLSelectElement).value).toBe('release');
        expect(create().disabled).toBe(false);
        noImplicitActions();
      } finally {
        clock.mockRestore();
      }
    });

    it('drops the kept form before an ordinary send and keeps this checkout active', async () => {
      await keepChoice();
      await enter();
      expect(preset()).toBeNull();
      expect(menu()).toBeNull();
      expect(calls('send_prompt')).toHaveLength(1);
      expect(calls('create_worktree')).toEqual([]);
      expect(calls('open_worktree')).toEqual([]);
      expect(displayed.workspace_path).toBe(alpha);
    });

    it('keeps HEAD for an empty draft, allows edits and forgets the choice when the picker closes', async () => {
      checked();
      await mount();
      await key(branch, input());
      await act(async () => {
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(field('name'), 'ticket');
        field('name').dispatchEvent(new Event('input', { bubbles: true }));
      });
      await act(async () => keep().click());
      expect(preset()?.textContent).toContain('current HEAD');
      await review();
      expect(menu()?.textContent).toContain('Review worktree');
      expect(optIn()).toBeNull();
      await act(async () => {
        (field('base') as HTMLSelectElement).value = 'release';
        field('base').dispatchEvent(new Event('change', { bubbles: true }));
      });
      expect(menu()?.textContent).toContain('New worktree');
      expect(menu()?.textContent).toContain('from release');
      await key({ key: 'Escape' });
      expect(menu()).toBeNull();
      expect(preset()).toBeNull();
      expect(checkoutChoices()).toEqual([]);
      noImplicitActions();
    });
    const frame = () => act(async () => new Promise<void>((resolve) => requestAnimationFrame(() => resolve())));
    const choose = async (label: string) => {
      const buttons = container.querySelectorAll<HTMLElement>('[data-checkout-preference] button');
      await act(async () => Array.from(buttons).find((item) => item.textContent === label)!.click());
    };
    const active = () => container.querySelector('[data-checkout-preference] [aria-pressed="true"]')?.textContent;

    it('offers a worktree name and base branch on a blank new chat without creating or switching', async () => {
      const host = checked();
      await mount();
      await openSettings();
      await choose('New worktree');
      expect(active()).toBe('New worktree');
      expect(checkoutChoices()).toEqual([fresh]);
      await click('.settings-back-link');
      expect(menu()).toBeNull();
      await ask();
      await frame();
      expect(menu()).toBeTruthy();
      expect(document.activeElement).toBe(field('name'));
      expect(field('base')).toBeTruthy();
      expect((field('name') as HTMLInputElement).value).toBe('');
      expect(menu()?.getAttribute('data-target')).toBe('create');
      expect(menu()!.querySelector('.worktree-menu-form, .worktree-menu-list')?.tagName).toBe('FORM');
      expect(await key({ key: 'Enter' }, field('name'))).toBe(true);
      expect(await key({ key: 'Enter', repeat: true }, field('name'))).toBe(true);
      await act(async () => create().click());
      expect(menu()?.textContent).toContain('Enter a worktree name.');
      expect(document.activeElement).toBe(field('name'));
      expect(calls('create_worktree')).toEqual([]);
      expect(await key({ key: 'Escape' })).toBe(true);
      expect(menu()).toBeNull();
      expect(input().value).toBe('');
      expect(host.recall).not.toHaveBeenCalled();
      noImplicitActions();
      await openSettings();
      await choose('Last used');
      expect(active()).toBe('Last used');
      expect(checkoutChoices()).toEqual([first]);
      await choose('New worktree');
      expect(checkoutChoices()).toEqual([fresh]);
      await choose('Current checkout');
      expect(active()).toBe('Current checkout');
      expect(checkoutChoices()).toEqual([]);
      noImplicitActions();
    });

    const offer = () => container.querySelector<HTMLElement>('[data-checkout-offer]');
    const notifyPreference = () => act(async () => {
      window.dispatchEvent(new StorageEvent('storage', { key: CHECKOUT_CHOICES_KEY }));
    });

    it('applies a changed preference to the existing empty chat with explicit setup and no focus theft', async () => {
      const host = checked();
      await mount();
      await openSettings();
      await choose('New worktree');
      expect(offer()).toBeNull();
      await click('.settings-back-link');
      expect(offer()?.textContent).toContain('New worktree for this chat?');
      expect(menu()).toBeNull();
      expect(offer()?.contains(document.activeElement)).toBe(false);
      await click('[data-checkout-offer] .button');
      expect(offer()).toBeNull();
      expect(menu()?.getAttribute('data-target')).toBe('create');
      expect(document.activeElement).toBe(field('name'));
      expect(host.recall).not.toHaveBeenCalled();
      expect(await key({ key: 'Escape' })).toBe(true);
      expect(offer()).toBeNull();
      expect(input().value).toBe('');
      expect(checkoutChoices()).toEqual([fresh]);
      noImplicitActions();
    });

    it('updates the open blank chat on storage changes and checks the target again before switching', async () => {
      const host = checked();
      await mount();
      input().focus();
      save();
      await notifyPreference();
      expect(offer()?.textContent).toContain(bravo);
      expect(document.activeElement).toBe(input());
      expect(host.recall).not.toHaveBeenCalled();
      noImplicitActions();
      saveCheckoutChoice(alpha, second, fresh);
      await click('[data-checkout-offer] .button');
      expect(host.recall).not.toHaveBeenCalled();
      expect(offer()).toBeNull();
      await notifyPreference();
      expect(offer()?.textContent).toContain('New worktree');
      saveCheckoutChoice(alpha, fresh, second);
      await notifyPreference();
      expect(offer()?.textContent).toContain(bravo);
      await click('[data-checkout-offer] .button');
      expect(host.recall).toHaveBeenCalledExactlyOnceWith(second);
      expect(displayed.workspace_path).toBe(bravo);
      expect(offer()).toBeNull();
      noImplicitActions();
    });

    it('withdraws the option when restored content arrives in another window or the mode turns off', async () => {
      const host = checked();
      await mount();
      saveCheckoutChoice(alpha, undefined, fresh);
      await notifyPreference();
      expect(offer()).toBeTruthy();
      saveCheckoutChoice(alpha, fresh, undefined);
      await notifyPreference();
      expect(offer()).toBeNull();
      saveCheckoutChoice(alpha, undefined, fresh);
      await notifyPreference();
      expect(offer()).toBeTruthy();
      saveWorkspaceDrafts({ entries: [{ workspace: alpha, text: 'Elsewhere' }] });
      await act(async () => {
        window.dispatchEvent(new StorageEvent('storage', { key: WORKSPACE_DRAFTS_KEY }));
      });
      expect(offer()).toBeNull();
      expect(host.recall).not.toHaveBeenCalled();
      noImplicitActions();
    });

    it('never revives dismissed suggestions or takes over an edited draft', async () => {
      const host = checked();
      await mount();
      saveCheckoutChoice(alpha, undefined, fresh);
      await notifyPreference();
      expect(offer()).toBeTruthy();
      await click('[aria-label="Keep current checkout"]');
      await notifyPreference();
      expect(offer()).toBeNull();
      saveCheckoutChoice(alpha, fresh, second);
      await notifyPreference();
      expect(offer()).toBeTruthy();
      await type('Keep my work');
      expect(offer()).toBeNull();
      saveCheckoutChoice(alpha, second, fresh);
      await notifyPreference();
      expect(input().value).toBe('Keep my work');
      await type('');
      expect(offer()).toBeNull();
      expect(menu()).toBeNull();
      expect(host.recall).not.toHaveBeenCalled();
      noImplicitActions();
    });

    it('waits for the new composer when a frame runs before the project commit', async () => {
      saveCheckoutChoice(alpha, undefined, fresh);
      const host = checked();
      await mount();
      const identify = host.identify.getMockImplementation()!;
      host.identify.mockImplementationOnce((workspace: string) => {
        // A frame can precede React's pending project commit on a busy host.
        vi.stubGlobal('requestAnimationFrame', (callback: FrameRequestCallback) => {
          queueMicrotask(() => callback(performance.now()));
          return 1;
        });
        return identify(workspace);
      });
      await project(bravo);
      await frame();
      expect(displayed.workspace_path).toBe(bravo);
      expect(host.identify).toHaveBeenCalledWith(bravo);
      expect(menu()).toBeTruthy();
      expect(document.activeElement).toBe(field('name'));
      expect(calls('create_worktree')).toEqual([]);
    });

    it('applies the fresh project setting after opening a blank project and leaves explicit worktree choices alone', async () => {
      saveCheckoutChoice(alpha, undefined, fresh);
      const host = checked();
      await mount();
      expect(menu()).toBeNull();
      await project(bravo);
      await frame();
      expect(menu()).toBeTruthy();
      expect(document.activeElement).toBe(field('name'));
      expect(host.recall).not.toHaveBeenCalled();
      expect(calls('create_worktree')).toEqual([]);
      expect(calls('open_workspace')).toHaveLength(1);
      await act(async () => menu()!.querySelector<HTMLButtonElement>('[aria-label="Open worktree alpha"]')!.click());
      await frame();
      expect(displayed.workspace_path).toBe(alpha);
      expect(menu()).toBeNull();
      expect(checkoutChoices()).toEqual([fresh]);
      expectNoSideEffects();
    });

    it.each(['draft', 'edited', 'storage', 'project changed', 'stale root', 'cancelled'] as const)(
      'does not show a fresh-worktree form for %s', async (reason) => {
        saveCheckoutChoice(alpha, undefined, fresh);
        const host = checked();
        await mount();
        if (reason === 'draft') await type('Keep this draft');
        let finish: ((receipt: DraftCheckout) => void) | undefined;
        host.identify.mockImplementationOnce(() => new Promise((resolve) => { finish = resolve; }));
        await ask();
        if (reason === 'draft') {
          expect(host.identify).not.toHaveBeenCalled();
        } else {
          expect(finish).toBeDefined();
          if (reason === 'edited') { await type('editing'); await type(''); }
          if (reason === 'cancelled') await key({ key: 'Escape' });
          if (reason === 'storage') saveCheckoutChoice(alpha, fresh, first);
          if (reason === 'project changed') await project(bravo);
          const receipt = reason === 'stale root' ? { ...first, checkout_id: '72-8', project_id: '72-8' } : first;
          await act(async () => finish!(receipt));
        }
        await frame();
        // An intervening explicit project selection has its own request.
        if (reason === 'project changed') {
          expect(displayed.workspace_path).toBe(bravo);
          expect(host.identify).toHaveBeenCalledWith(bravo);
          expect(menu()).toBeTruthy();
        } else {
          expect(menu()).toBeNull();
          expect(input().value).toBe(reason === 'draft' ? 'Keep this draft' : '');
          noImplicitActions();
        }
        expect(calls('create_worktree')).toEqual([]);
        expect(host.recall).not.toHaveBeenCalled();
      },
    );

    it('keeps the selected Settings tab focused through narrow layout, rapid navigation and resize', async () => {
      checked();
      await mount();
      await openSettings();
      const view = container.querySelector<HTMLElement>('.settings-view')!;
      const rail = view.querySelector('[role="tablist"]')!;
      const tab = view.querySelector<HTMLElement>('#settings-tab-worktrees')!;
      tab.focus();
      const resize = async (width: number) => {
        Object.defineProperty(view, 'clientWidth', { configurable: true, value: width });
        await act(async () => { window.dispatchEvent(new Event('resize')); });
      };
      await resize(295);
      expect(rail.getAttribute('aria-orientation')).toBe('horizontal');
      expect(document.activeElement).toBe(tab);
      await key({ key: 'ArrowLeft' });
      expect(document.activeElement?.id).toBe('settings-tab-projects');
      await key({ key: 'ArrowRight' });
      expect(document.activeElement).toBe(tab);
      expect(tab.getAttribute('aria-selected')).toBe('true');
      await resize(730);
      expect(rail.getAttribute('aria-orientation')).toBe('vertical');
      expect(document.activeElement).toBe(tab);
      noImplicitActions();
    });

    it('opts in explicitly, remembers linked and main choices, and returns to Current checkout', async () => {
      const host = checked();
      await mount();
      await ask();
      expect(host.identify).not.toHaveBeenCalled();
      await openSettings();
      const mode = () => container.querySelector('[data-checkout-preference] [aria-pressed="true"]')?.textContent;
      expect(mode()).toBe('Current checkout');
      await button('Last used');
      expect(mode()).toBe('Last used');
      expect(checkoutChoices()).toEqual([first]);
      await click('[aria-label="Open worktree bravo"]');
      expect(checkoutChoices()).toEqual([second]);
      await key(location, input());
      await act(async () => menu()!.querySelector<HTMLButtonElement>('[aria-label="Open worktree alpha"]')!.click());
      expect(checkoutChoices()).toEqual([first]);
      await openSettings();
      await button('Current checkout');
      expect(mode()).toBe('Current checkout');
      expect(checkoutChoices()).toEqual([]);
      expect(host.recall).not.toHaveBeenCalled();
      expectNoSideEffects();
    });

    it('replaces a stale default with the current checkout without opening it or losing the draft', async () => {
      save();
      const host = checked();
      await mount();
      await type('Stay here');
      await key(location, input());
      await button('Use this checkout for new chats');
      expect(checkoutChoices()).toEqual([first]);
      expect(input().value).toBe('Stay here');
      expect(menu()).toBeNull();
      expect(host.recall).not.toHaveBeenCalled();
      noImplicitActions();
    });

    it.each([true, false])('restores an existing checkout only on an untouched New session (main=%s)', async (main) => {
      const from = main ? second : first;
      const to = main ? first : second;
      displayed = pending(from.path, { session: session(), sessions: [session()] });
      save(to);
      const host = checked();
      await mount();
      expect(host.recall).not.toHaveBeenCalled();
      expect(await ask()).toBe(true);
      expect(calls('begin_new_thread')).toHaveLength(1);
      expect(calls('restore_draft_checkout')).toEqual([['restore_draft_checkout', { source: from, target: to }]]);
      expect(displayed.workspace_path).toBe(to.path);
      expect(input().value).toBe('');
      expect(checkoutChoices()).toEqual([to]);
      await ask();
      expect(host.recall).toHaveBeenCalledTimes(1);
      noImplicitActions();
    });

    it.each(['absent', 'prunable', 'replaced', 'refused'] as const)('falls back to the focused checkout for a %s target', async (reason) => {
      const host = checked();
      save();
      await mount();
      const list = inventory();
      if (reason === 'absent') list.worktrees.pop();
      if (reason === 'prunable') list.worktrees.at(-1)!.prunable = true;
      if (reason === 'replaced') host.identify.mockResolvedValueOnce({ ...first, checkout_id: '71-8', project_id: '71-8' });
      if (reason === 'refused') host.recall.mockRejectedValueOnce(new Error('changed'));
      host.list.mockResolvedValueOnce(list);
      await ask();
      expect(host.recall).toHaveBeenCalledTimes(reason === 'refused' ? 1 : 0);
      expect(displayed.workspace_path).toBe(alpha);
      expect(input().disabled).toBe(false);
      expect(checkoutChoices()).toEqual([second]);
      noImplicitActions();
    });

    it.each(['typed', 'erased', 'escape', 'other window', 'new destination draft', 'other project'] as const)(
      'ignores a late checkout check after %s', async (interaction) => {
        save();
        const host = checked();
        await mount();
        let finish!: (value: DraftCheckout) => void;
        host.identify.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
        await ask();
        expect(host.identify).toHaveBeenCalledTimes(1);
        if (interaction === 'typed' || interaction === 'erased') await type('My new draft');
        if (interaction === 'erased') await type('');
        if (interaction === 'escape') await key({ key: 'Escape' });
        if (interaction === 'other window') {
          saveCheckoutChoice(alpha, second, first);
          await act(async () => window.dispatchEvent(new StorageEvent('storage', { key: CHECKOUT_CHOICES_KEY })));
        }
        if (interaction === 'new destination draft') saveWorkspaceDrafts({ entries: [{ workspace: bravo, text: 'Mine' }] });
        if (interaction === 'other project') await project(bravo);
        await act(async () => finish(first));
        expect(host.recall).not.toHaveBeenCalled();
        expect(displayed.workspace_path).toBe(interaction === 'other project' ? bravo : alpha);
        expect(input().value).toBe(interaction === 'typed' ? 'My new draft' : '');
        expectNoSideEffects();
      },
    );

    it('lets the newest New session request win when two inventories return out of order', async () => {
      save();
      const host = checked();
      await mount();
      let finish!: (value: WorktreeList) => void;
      host.list.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
      await ask();
      await ask();
      expect(displayed.workspace_path).toBe(bravo);
      await act(async () => finish(inventory()));
      expect(host.recall).toHaveBeenCalledTimes(1);
      expect(displayed.workspace_path).toBe(bravo);
      noImplicitActions();
    });

    it.each([alpha, bravo])('leaves saved prompts and queued turns in %s untouched', async (workspace) => {
      save();
      saveWorkspaceDrafts({ entries: [{ workspace, text: 'Keep draft', queue, held: true }] });
      const host = checked();
      await mount();
      await ask();
      expect(input().value).toBe(workspace === alpha ? 'Keep draft' : '');
      expect(host.recall).not.toHaveBeenCalled();
      expect(draftAt(loadWorkspaceDrafts(), workspace)?.queue).toEqual(queue);
      noImplicitActions();
    });

    it.each(['confirmed', 'failed', 'switched'] as const)('records only the confirmed first chat owner after send (%s)', async (result) => {
      save();
      const host = checked();
      if (result === 'switched') {
        // A queued command allows a project switch while admission is pending.
        const command = { id: 'before', text: 'Send in alpha', createdAt: 1,
          overrides: { agent: 'general', subtask: true, model: null } };
        saveWorkspaceDrafts({ entries: [{ workspace: alpha, queue: [command], held: true }] });
      }
      await mount();
      let finish!: (result: object) => void;
      bridge.send.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
      if (result === 'switched') {
        await click('[aria-label="Send next queued prompt"]');
        expect(bridge.send).not.toHaveBeenCalled();
        await click('[aria-label="Send the reviewed queued message in a new chat in this project"]');
        expect(bridge.invoke).toHaveBeenCalledWith('send_prompt', {
          prompt: 'Send in alpha', overrides: { agent: 'general', subtask: true, model: null },
          queueTarget: { kind: 'draft', workspace: alpha },
        });
      } else {
        await type('Send in alpha');
        await enter();
      }
      expect(checkoutChoices()).toEqual([second]);
      if (result === 'switched') await project(bravo);
      await act(async () => finish({ session_id: SESSION_ID, created_workspace: result === 'failed' ? '/elsewhere' : alpha }));
      expect(checkoutChoices()).toEqual([result === 'confirmed' ? first : second]);
      expect(host.recall).not.toHaveBeenCalled();
      expect(bridge.send).toHaveBeenCalledTimes(1);
    });
  });

  it('drops the old Settings form across an external workspace switch even with the same branch names', async () => {
    displayed = pending(alpha, { session: session(), sessions: [session()] });
    const host = git();
    await mount();
    await openSettings();
    const name = () => container.querySelector<HTMLInputElement>('[name="worktree-name"]')!;
    const select = () => container.querySelector<HTMLSelectElement>('[name="worktree-base"]')!;
    const startup = () => container.querySelector<HTMLTextAreaElement>('[aria-label="Startup script"]')!;
    const original = name();
    act(() => {
      setFieldValue(name(), 'work', 4);
      setFieldValue(startup(), 'echo unsaved', 12);
      select().value = 'release';
      select().dispatchEvent(new Event('change', { bubbles: true }));
    });
    expect(name().value).toBe('work');
    expect(select().value).toBe('release');
    expect(startup().value).toBe('echo unsaved');
    displayed = pending(bravo, { session: session(), sessions: [session()] });
    host.list.mockResolvedValue({
      ...inventory(), repo_name: 'bravo', repo_root: bravo, worktrees: [checkout('bravo', true)],
    });
    host.settings.mockResolvedValue({ startup: 'echo configured', config_path: bravo + '/opencode.toml' });
    await act(async () => { bridge.agent!({ payload: {
      type: 'turn_finished', session_id: SESSION_ID, reason: 'completed', steps: 1,
    } }); });
    expect(name()).not.toBe(original);
    expect(name().value).toBe('');
    expect(select().value).toBe('');
    expect(startup().value).toBe('echo configured');
    noWrites();
  });

  it('creates from Settings only with the displayed base and verified startup settings', async () => {
    const host = git();
    await mount();
    await openSettings();
    const fill = () => act(() => {
      const name = container.querySelector<HTMLInputElement>('[name="worktree-name"]')!;
      const select = container.querySelector<HTMLSelectElement>('[name="worktree-base"]')!;
      setFieldValue(name, 'ticket', 6);
      select.value = 'release';
      select.dispatchEvent(new Event('change', { bubbles: true }));
    });
    const submit = () => container.querySelector<HTMLButtonElement>('.settings-worktree-create-button')!;
    fill();
    host.settings.mockResolvedValueOnce({ startup: 'other', config_path: bravo + '/opencode.toml' });
    await click('#settings-panel-worktrees .settings-page-actions button');
    expect(submit().disabled).toBe(true);
    await act(async () => { submit().form!.requestSubmit(); });
    noWrites();
    await click('#settings-panel-worktrees .settings-page-actions button');
    expect(submit().disabled).toBe(false);
    await act(async () => submit().click());
    expect(calls('create_worktree')).toEqual([['create_worktree', {
      expectedWorkspace: alpha, name: 'ticket', base: 'release', creationId, commit: release,
    }]]);
    expect(calls('open_workspace')).toEqual([]);
    expect(calls('open_worktree')).toEqual([]);
  });

  it('blocks unsaved startup edits, then requires review of the saved script with the same branch draft', async () => {
    const host = git();
    const startup = 'echo "<strong>sample</strong>"\necho 比較';
    const saved = { startup, config_path: alpha + '/opencode.toml' };
    const next = inventory();
    next.creation!.id = 'dddddddd-1111-4111-8111-111111111111';
    next.creation!.startup = startup;
    const app = bridge.invoke.getMockImplementation()!;
    bridge.invoke.mockImplementation(async (cmd, args) => {
      if (cmd !== 'set_worktree_startup') return app(cmd, args);
      host.list.mockResolvedValueOnce(next);
      host.settings.mockResolvedValueOnce(saved);
      return saved;
    });
    await mount();
    await openSettings();
    const name = container.querySelector<HTMLInputElement>('[name="worktree-name"]')!;
    const select = container.querySelector<HTMLSelectElement>('[name="worktree-base"]')!;
    const editor = container.querySelector<HTMLTextAreaElement>('[aria-label="Startup script"]')!;
    const submit = () => container.querySelector<HTMLButtonElement>('.settings-worktree-create-button')!;
    act(() => {
      setFieldValue(name, 'ticket', 6);
      select.value = 'release';
      select.dispatchEvent(new Event('change', { bubbles: true }));
      setFieldValue(editor, startup, startup.length);
    });
    expect(submit().disabled).toBe(true);
    expect(container.querySelector('.worktree-create-review')).toBeNull();
    const before = host.list.mock.calls.length;
    await click('[data-worktree-startup-save]');
    expect(calls('set_worktree_startup')).toEqual([['set_worktree_startup', { script: startup }]]);
    expect(host.list.mock.calls.length).toBe(before + 1);
    expect(name.value).toBe('ticket');
    expect(select.value).toBe('release');
    const preview = container.querySelector('.worktree-create-review pre');
    expect(preview?.textContent).toBe(startup);
    expect(preview?.children).toHaveLength(0);
    expect(submit().disabled).toBe(false);
    expect(host.create).not.toHaveBeenCalled();
    await act(async () => submit().click());
    expect(calls('create_worktree')).toEqual([['create_worktree', {
      expectedWorkspace: alpha, name: 'ticket', base: 'release', creationId: next.creation!.id, commit: release,
    }]]);
    expect(calls('open_worktree')).toEqual([]);
  });

  it('filters long branch lists in the menu and preserves the current selection on Escape', async () => {
    git(inventory(['main', ...Array.from({ length: 95 }, (_, i) => 'feature/test-' + i)]));
    await mount();
    await key(branch, input());
    const filter = menu()!.querySelector<HTMLInputElement>('[aria-label="Filter base branches"]')!;
    act(() => {
      const base = field('base') as HTMLSelectElement;
      base.value = 'main';
      base.dispatchEvent(new Event('change', { bubbles: true }));
      filter.focus();
      setFieldValue(filter, 'test-94', 7);
    });
    expect(create().disabled).toBe(true);
    expect((field('base') as HTMLSelectElement).options[1]?.value).toBe('feature/test-94');
    await key({ key: 'Escape' }, filter);
    expect(filter.value).toBe('');
    expect((field('base') as HTMLSelectElement).value).toBe('main');
    expect(create().disabled).toBe(false);
    noWrites();
  });

  it('blocks a missing selected branch and an unreadable startup setting after refresh', async () => {
    const host = git();
    await mount();
    await prepare();
    host.list.mockResolvedValueOnce({ ...inventory(), branches: ['main'] });
    const refresh = () => act(async () => menu()!.querySelector<HTMLButtonElement>('.worktree-menu-refresh')!.click());
    await refresh();
    expect(menu()?.textContent).toContain('This branch is no longer available');
    expect((field('base') as HTMLSelectElement).value).toBe('release');
    expect(field('base').getAttribute('aria-invalid')).toBe('true');
    expect(field('name').hasAttribute('aria-invalid')).toBe(false);
    expect(create().disabled).toBe(true);
    host.settings.mockRejectedValueOnce(new Error('unreadable'));
    await refresh();
    expect(menu()?.textContent).toContain('verify the startup settings');
    expect(create().disabled).toBe(true);
    await act(async () => create().click());
    noWrites();
  });

  it('does not steal protected input or revive a dismissed picker on a late refresh', async () => {
    const host = git();
    await mount();
    const other = document.createElement('input');
    container.appendChild(other);
    expect(await key(location, other)).toBe(false);
    expect(await key({ ...location, isComposing: true }, input())).toBe(false);
    expect(await key({ ...location, repeat: true }, input())).toBe(false);
    expect(await key({ ...location, modifierAltGraph: true }, input())).toBe(false);
    expect(menu()).toBeNull();
    let finish!: (value: WorktreeList) => void;
    host.list.mockImplementationOnce(() => new Promise((resolve) => { finish = resolve; }));
    await key(location, input());
    expect(document.activeElement).toBe(menu());
    await key({ key: 'Escape' });
    other.focus();
    await act(async () => finish(inventory()));
    expect(menu()).toBeNull();
    expect(document.activeElement).toBe(other);
    noWrites();
  });

  it.each(['not Git', 'wrong checkout', 'existing chat', 'busy'] as const)(
    'keeps draft commands inactive for %s', async (reason) => {
      const host = git();
      if (reason === 'not Git') host.list.mockRejectedValue(new Error('Not a git repository.'));
      if (reason === 'wrong checkout') host.list.mockResolvedValue({ ...inventory(), worktrees: [checkout('other', true)] });
      if (reason === 'existing chat') displayed = pending(alpha, { session: session(), sessions: [session()] });
      if (reason === 'busy') displayed = pending(alpha, { busy: true, running_session_id: SESSION_ID, sessions: [session()] });
      await mount();
      expect(await key(location, input())).toBe(false);
      expect(await key(branch, input())).toBe(false);
      expect(menu()).toBeNull();
      await key(palette);
      if (reason === 'existing chat') expect(row('Choose draft workspace')).toBeNull();
      else expect(row('Choose draft workspace')?.getAttribute('aria-disabled')).toBe('true');
      noWrites();
    },
  );
});
