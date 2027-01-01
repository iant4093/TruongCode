// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent } from '../contract';
import { loadDrafts, saveDrafts } from '../lib/drafts';
import { loadQueueStore, saveQueueStore } from '../lib/followups';
import { DELETE_UNDO_MS } from '../lib/pendingDelete';
import { defaultPreferences, loadPreferences, savePreferences } from '../lib/preferences';
import { loadSessionState } from '../lib/sessionState';
import { loadWorkspaceDrafts, saveWorkspaceDrafts } from '../lib/workspaceDrafts';
import { CHILD_SESSION_ID, SESSION_ID_2, session, snapshot } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
let receive: ((event: { payload: AgentEvent }) => void) | null = null;
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, listener: typeof receive) => {
    if (name === 'agent-event') receive = listener;
    return () => {};
  },
}));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));

const chat = session();
const parent = session({ id: SESSION_ID_2, title: 'Remove' });
const child = session({ id: CHILD_SESSION_ID, parent_id: parent.id });
const current = snapshot({ session: chat, sessions: [chat, parent, child] });
const primary = 'session:' + chat.id;
const other = 'session:' + parent.id;
const worker = 'session:' + child.id;
const drafts = { [primary]: 'Keep this', [other]: 'Remove this', [worker]: 'Child', 'session:elsewhere': 'Elsewhere' };
const queues = { [worker]: [{ id: 'task', text: 'Follow-up', createdAt: 20 }] };
const book = { entries: [{ workspace: '/work/other', text: 'New draft' }] };
const remove = vi.fn();
const prepare = vi.fn();
const scroll = Element.prototype.scrollIntoView;
let host: HTMLDivElement;
let root: Root;

beforeEach(async () => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  localStorage.clear();
  saveDrafts(drafts);
  saveQueueStore(queues);
  saveWorkspaceDrafts(book);
  savePreferences({ ...defaultPreferences(), activeTabId: 'active', openTabs: [
    { id: 'active', sessionId: chat.id }, { id: 'other', sessionId: parent.id },
  ] });
  remove.mockReset().mockResolvedValue(snapshot());
  prepare.mockReset().mockResolvedValue('review');
  invoke.mockReset().mockImplementation(async (name: string, args) => {
    switch (name) {
      case 'bootstrap': return current;
      case 'load_session': return { ...current, session: current.sessions.find((row) => row.id === args.sessionId)! };
      case 'prepare_session_delete': return prepare(args);
      case 'discard_session_delete': return;
      case 'delete_session': return remove(args.sessionId);
      case 'get_session_archives': return {};
      case 'set_session_archived': return;
      case 'get_home_overview': return { workspace_path: current.workspace_path, projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_empty_sessions': case 'prune_empty_sessions': case 'list_projects':
      case 'pending_questions': case 'pending_secret_requests': return [];
      default: throw Error('Unexpected native request ' + name);
    }
  });
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  await act(async () => root.render(createElement(App)));
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.useRealTimers();
  Element.prototype.scrollIntoView = scroll;
  vi.unstubAllGlobals();
  localStorage.clear();
  expect(invoke.mock.calls.filter(([cmd]) => ['send_prompt', 'new_session', 'cancel_turn'].includes(cmd))).toEqual([]);
});

const click = (selector: string) => act(async () => document.querySelector<HTMLButtonElement>(selector)!.click());

async function action(id: string) {
  await click('.session-row-wrap[data-session-id="' + parent.id + '"] .session-row-actions');
  await click('[data-session-action="' + id + '"]');
}

async function arm() {
  await action('delete');
  vi.useFakeTimers();
  await click('.delete-dialog .button-danger');
  expect(document.querySelector('[aria-label="Undo delete session"]')).not.toBeNull();
  expect(remove).not.toHaveBeenCalled();
  expect(loadDrafts()).toEqual(drafts);
  expect(loadQueueStore()).toEqual(queues);
}

const expire = () => act(async () => { await vi.advanceTimersByTimeAsync(DELETE_UNDO_MS); });

it('retires only the confirmed deleted tree and preserves drafts edited during the undo window', async () => {
  await arm();
  saveDrafts({ ...drafts, 'session:elsewhere': 'Edited elsewhere' });
  await expire();
  expect(remove).toHaveBeenCalledExactlyOnceWith(parent.id);
  expect(loadDrafts()).toEqual({ [primary]: 'Keep this', 'session:elsewhere': 'Edited elsewhere' });
  expect(loadWorkspaceDrafts()).toEqual(book);
  expect(loadQueueStore()).toEqual({});
  expect(loadPreferences().openTabs.map((tab) => tab.id)).toEqual(['active']);
  expect(host.querySelector<HTMLTextAreaElement>('.composer-input')!.value).toBe('Keep this');
});

it('restores the active editor and its selection if the pending deletion is undone', async () => {
  await click('.session-row[data-session-id="' + parent.id + '"]');
  const editor = () => host.querySelector<HTMLTextAreaElement>('.composer-input')!;
  expect(editor().value).toBe('Remove this');
  editor().setSelectionRange(2, 4, 'backward');
  await arm();
  expect(editor().value).toBe('Keep this');
  await click('[aria-label="Undo delete session"]');
  await expire();
  expect(remove).not.toHaveBeenCalled();
  expect([editor().value, editor().selectionStart, editor().selectionEnd, editor().selectionDirection])
    .toEqual(['Remove this', 2, 4, 'backward']);
  expect(loadDrafts()).toEqual(drafts);
});

it('retains any child still present in the returned snapshot', async () => {
  remove.mockResolvedValue(snapshot({ sessions: [chat, { ...child, parent_id: null }] }));
  await arm();
  await expire();
  expect(loadDrafts()).toEqual({ [primary]: 'Keep this', [worker]: 'Child', 'session:elsewhere': 'Elsewhere' });
  expect(loadQueueStore()).toEqual(queues);
});

it.each(['undo', 'failure', 'stale', 'wrong workspace'])('keeps parked drafts and queues after %s', async (reason) => {
  if (reason === 'failure') remove.mockRejectedValue(new Error('Session in use'));
  if (reason === 'stale') remove.mockResolvedValue(current);
  if (reason === 'wrong workspace') remove.mockResolvedValue(snapshot({ workspace_path: '/work/other' }));
  await arm();
  if (reason === 'undo') await click('[aria-label="Undo delete session"]');
  await expire();
  expect(remove).toHaveBeenCalledTimes(reason === 'undo' ? 0 : 1);
  expect(loadDrafts()).toEqual(drafts);
  expect(loadQueueStore()).toEqual(queues);
  expect(loadWorkspaceDrafts()).toEqual(book);
});

it.each(['archive', 'hide'])('keeps drafts and queues on %s', async (name) => {
  await action(name);
  expect(loadSessionState()[name === 'archive' ? 'archived' : 'hidden']).toContain(parent.id);
  expect(remove).not.toHaveBeenCalled();
  expect(loadDrafts()).toEqual(drafts);
  expect(loadQueueStore()).toEqual(queues);
});


const confirmButton = () => document.querySelector<HTMLButtonElement>('.delete-dialog .button-danger')!;
const discarded = () => invoke.mock.calls.filter(([cmd]) => cmd === 'discard_session_delete').map(([, args]) => args.reviewId);
const renameChild = () => act(async () => {
  receive?.({ payload: {
    type: 'session_updated', session_id: child.id, title: 'Changed worker', updated_at: child.updated_at + 1,
  } });
});

it('shows the full worker count, sends metadata only and commits with the exact opaque ticket', async () => {
  await arm();
  const identity = ({ id, title, created_at, updated_at, parent_id }: typeof parent) =>
    ({ id, title, created_at, updated_at, parent_id });
  expect(prepare).toHaveBeenCalledExactlyOnceWith({
    sessionId: parent.id, pendingReviewId: null,
    review: { workspace: current.workspace_path, members: [identity(parent), identity(child)], parents: [] },
  });
  await expire();
  expect(invoke.mock.calls.filter(([cmd]) => cmd === 'delete_session'))
    .toEqual([['delete_session', { sessionId: parent.id, reviewId: 'review' }]]);
  expect(discarded()).toEqual([]);
});

it('cycles Delete review actions only after approval and never confirms on Tab or Escape', async () => {
  let finish!: (ticket: string) => void;
  prepare.mockReturnValueOnce(new Promise<string>((done) => { finish = done; }));
  await action('delete');
  const cancel = document.querySelector('.delete-dialog .button:not(.button-danger)')!;
  const press = async (key: string, options: KeyboardEventInit = {}) => {
    const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...options });
    await act(async () => { document.activeElement!.dispatchEvent(event); });
    return event.defaultPrevented;
  };
  expect(document.activeElement).toBe(cancel);
  expect(await press('Tab')).toBe(true);
  expect(document.activeElement).toBe(cancel);
  await act(async () => { finish('checked'); });
  expect(document.activeElement).toBe(cancel);
  for (const options of [{ ctrlKey: true }, { metaKey: true }, { altKey: true }, { isComposing: true }, { keyCode: 229 }]) {
    expect(await press('Tab', options)).toBe(false);
    expect(document.activeElement).toBe(cancel);
  }
  for (const shiftKey of [false, true]) {
    for (const target of [confirmButton(), cancel]) {
      expect(await press('Tab', { shiftKey })).toBe(true);
      expect(document.activeElement).toBe(target);
    }
  }
  await press('Escape', { isComposing: true });
  await press('Escape', { repeat: true });
  expect(document.activeElement).toBe(cancel);
  expect(await press('Escape')).toBe(true);
  expect(discarded()).toEqual(['checked']);
  expect(document.querySelector('.delete-dialog')).toBeNull();
  expect(document.querySelector('[aria-label="Undo delete session"]')).toBeNull();
  expect(remove).not.toHaveBeenCalled();
});

it('keeps Cancel available while checking, discards a late ticket and leaves the new dialog alone', async () => {
  let finish!: (ticket: string) => void;
  prepare.mockReturnValueOnce(new Promise<string>((done) => { finish = done; }));
  await action('delete');
  expect(confirmButton().disabled).toBe(true);
  expect(document.activeElement?.textContent).toBe('Cancel');
  expect(document.querySelector('.delete-dialog')?.textContent).toContain('Checking');
  await click('.delete-dialog .button-danger');
  await act(async () => { window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' })); });
  expect(document.querySelector('.delete-dialog')).toBeNull();
  await action('delete');
  expect(confirmButton().disabled).toBe(false);
  expect(document.querySelector('.delete-dialog')?.textContent).toContain('1 worker chat');
  await act(async () => { finish('cancelled'); });
  expect(discarded()).toEqual(['cancelled']);
  await click('.delete-dialog .button:not(.button-danger)');
  expect(discarded()).toEqual(['cancelled', 'review']);
  expect(remove).not.toHaveBeenCalled();
});

it('can close and recheck after a native refusal and discards a confirmed ticket on Undo', async () => {
  prepare.mockRejectedValueOnce(new Error('Worker is busy'));
  await action('delete');
  expect(confirmButton().disabled).toBe(true);
  expect(document.querySelector('.delete-inline-error')?.textContent).toContain('Worker is busy');
  await click('.delete-dialog .button:not(.button-danger)');
  await arm();
  await click('[aria-label="Undo delete session"]');
  expect(discarded()).toEqual(['review']);
  expect(loadDrafts()).toEqual(drafts);
});

it.each(['preparing', 'confirming', 'undoing'])('rejects a late worker change while %s', async (phase) => {
  let finish!: (ticket: string) => void;
  if (phase === 'preparing') prepare.mockReturnValueOnce(new Promise<string>((done) => { finish = done; }));
  if (phase === 'undoing') await arm();
  else await action('delete');
  await renameChild();
  if (phase === 'preparing') await act(async () => { finish('review'); });
  if (phase === 'undoing') await expire();
  else {
    await click('.delete-dialog .button-danger');
    expect(document.querySelector('.delete-inline-error')?.textContent).toContain('changed');
    await click('.delete-dialog .button:not(.button-danger)');
  }
  expect(discarded()).toEqual(['review']);
  expect(remove).not.toHaveBeenCalled();
  expect(loadDrafts()).toEqual(drafts);
  expect(loadQueueStore()).toEqual(queues);
});


it('restores the exact active worker when undoing a parent deletion', async () => {
  await click('.session-row[data-session-id="' + child.id + '"]');
  expect(invoke.mock.calls.filter(([cmd]) => cmd === 'load_session').at(-1)?.[1]).toMatchObject({ sessionId: child.id });
  await arm();
  expect(document.querySelector('.session-row.is-active')?.getAttribute('data-session-id')).toBe(chat.id);
  await click('[aria-label="Undo delete session"]');
  expect(document.querySelector('.session-row.is-active')?.getAttribute('data-session-id')).toBe(child.id);
  expect(loadDrafts()).toEqual(drafts);
  expect(remove).not.toHaveBeenCalled();
});
