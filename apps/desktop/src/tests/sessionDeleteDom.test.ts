// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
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
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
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
  invoke.mockReset().mockImplementation(async (name: string, args) => {
    switch (name) {
      case 'bootstrap': return current;
      case 'load_session': return { ...current, session: args.sessionId === chat.id ? chat : parent };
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
