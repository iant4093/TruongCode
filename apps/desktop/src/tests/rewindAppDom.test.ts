// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent, SessionRewindPreview, WorkspaceSnapshot } from '../contract';
import { PROMPT_HISTORY_STORAGE_KEY } from '../lib/drafts';
import { FOLLOWUPS_STORAGE_KEY, loadQueueStore, queueStorageKey, saveQueueStore } from '../lib/followups';
import { REWIND_CHANGED, REWIND_QUEUE, REWIND_RECOVERY } from '../lib/messageHistory';
import { SESSION_ID, SESSION_ID_2, assistantMessage, session, snapshot, textPart, userMessage } from './fixtures';

const bridge = vi.hoisted(() => ({
  invoke: vi.fn(),
  agent: null as null | ((event: { payload: AgentEvent }) => void),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: bridge.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, receive: typeof bridge.agent) => {
    if (name === 'agent-event') bridge.agent = receive;
    return () => {};
  },
}));

const messageId = '55555555-5555-4555-8555-555555555555';
const review = (n = 1): SessionRewindPreview => ({
  ticket: '99999999-9999-4999-8999-' + String(n).padStart(12, '0'),
  removed_messages: 2, files: [{ action: 'remove', path: 'src/old.ts' }],
});
const queue = (id = SESSION_ID) => ({
  [queueStorageKey(id)]: [{ id: 'queued', text: 'A saved follow-up', createdAt: 15 }],
});
const original = Element.prototype.scrollIntoView;
const prepare = vi.fn();
const commit = vi.fn();
let root: Root;
let host: HTMLDivElement;
let board: WorkspaceSnapshot;
const get = (selector: string) => document.querySelector<HTMLElement>(selector);
const modal = '.rewind-dialog';
const confirm = modal + ' .button-danger';
const composer = () => get('.composer-input') as HTMLTextAreaElement;
const discarded = () => bridge.invoke.mock.calls.filter(([cmd]) => cmd === 'discard_session_rewind').map(([, args]) => args);
const click = async (selector: string) => {
  expect(get(selector), selector).not.toBeNull();
  await act(async () => get(selector)!.click());
};
const open = async () => {
  await act(async () => {
    get('.turn-bubble-text')!.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: 14, clientY: 14 }));
  });
  await click('[data-menu-item="rewind-message"]');
};
const retry = async () => {
  const action = Array.from(document.querySelectorAll('button')).find(button => button.textContent === 'Review again');
  expect(action).toBeDefined();
  await act(async () => action!.click());
};
const key = (key: string, element: EventTarget = window) => act(async () => {
  element.dispatchEvent(new KeyboardEvent('keydown', { key, code: key, bubbles: true, cancelable: true }));
});
const draft = (text: string) => act(async () => {
  const field = composer();
  field.focus();
  Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(field, text);
  field.dispatchEvent(new Event('input', { bubbles: true }));
});
const mount = () => act(async () => root.render(createElement(App)));

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  localStorage.clear();
  board = snapshot({ messages: [
    userMessage(messageId, 'What should I change?'),
    assistantMessage('reply', [textPart('A saved response')]),
  ] });
  prepare.mockReset().mockResolvedValue(review());
  commit.mockReset().mockResolvedValue(snapshot());
  bridge.agent = null;
  bridge.invoke.mockReset().mockImplementation(async (cmd: string, args: unknown) => {
    switch (cmd) {
      case 'bootstrap': return board;
      case 'prepare_session_rewind': return prepare(args);
      case 'rewind_session_to_message': return commit(args);
      case 'discard_session_rewind': return;
      case 'get_home_overview': return { workspace_path: board.workspace_path, projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_empty_sessions':
      case 'list_projects':
      case 'pending_questions':
      case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected native request ' + cmd);
    }
  });
  host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  expect(bridge.invoke.mock.calls.some(([cmd]) => cmd === 'send_prompt')).toBe(false);
  expect(JSON.stringify(localStorage)).not.toContain(review().ticket);
  localStorage.clear();
  Element.prototype.scrollIntoView = original;
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it('opens a metadata-only review and requires a single confirmation with that exact ticket', async () => {
  saveQueueStore(queue(SESSION_ID_2));
  await mount();
  await draft('Unsent composer');
  let finish!: (value: WorkspaceSnapshot) => void;
  commit.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  await open();
  expect(prepare).toHaveBeenCalledExactlyOnceWith({ sessionId: SESSION_ID, messageId, expectedWorkspace: board.workspace_path });
  expect(commit).not.toHaveBeenCalled();
  expect(document.activeElement?.textContent).toBe('Cancel');
  expect(get(modal)?.textContent).toContain('src/old.ts');
  const button = get(confirm)!;
  await act(async () => { button.click(); button.click(); });
  await key('Escape');
  expect(get(modal)).not.toBeNull();
  expect(commit).toHaveBeenCalledExactlyOnceWith({ sessionId: SESSION_ID, messageId, ticket: review().ticket });
  await act(async () => finish(snapshot()));
  expect(get(modal)).toBeNull();
  expect(get('.turn-bubble-text')).toBeNull();
  expect(composer().value).toBe('Unsent composer');
  expect(loadQueueStore()).toEqual(queue(SESSION_ID_2));
  expect(discarded()).toEqual([]);
});

it('keeps the parked draft and history cursor on success', async () => {
  localStorage.setItem(PROMPT_HISTORY_STORAGE_KEY, JSON.stringify({ version: 1, prompts: ['Previously sent'] }));
  await mount();
  await draft('Unsent composer');
  composer().setSelectionRange(0, 0);
  await key('ArrowUp', composer());
  expect(composer().value).toBe('Previously sent');
  await open();
  await click(confirm);
  expect(commit).toHaveBeenCalledOnce();
  expect(composer().value).toBe('Previously sent');
  composer().setSelectionRange(composer().value.length, composer().value.length);
  await key('ArrowDown', composer());
  expect(composer().value).toBe('Unsent composer');
});

it('refuses queued follow-ups on opening and preserves the entire queue', async () => {
  saveQueueStore(queue());
  await mount();
  await open();
  expect(get(modal)?.textContent).toContain(REWIND_QUEUE);
  await click(confirm);
  expect(prepare).not.toHaveBeenCalled();
  expect(commit).not.toHaveBeenCalled();
  await key('Escape');
  expect(loadQueueStore()).toEqual(queue());
});

it.each(['before prepare completes', 'before confirm', 'transient'])('revokes the review on a new queued item %s', async when => {
  let finish!: (value: SessionRewindPreview) => void;
  if (when === 'before prepare completes') prepare.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  await mount();
  await open();
  saveQueueStore(queue());
  if (when === 'transient') {
    const newValue = localStorage.getItem(FOLLOWUPS_STORAGE_KEY);
    saveQueueStore({});
    await act(async () => { window.dispatchEvent(new StorageEvent('storage', { key: FOLLOWUPS_STORAGE_KEY, newValue })); });
  }
  if (when === 'before prepare completes') await act(async () => finish(review()));
  await click(confirm);
  expect(commit).not.toHaveBeenCalled();
  expect(get(modal)?.textContent).toContain(REWIND_QUEUE);
  expect(discarded()).toEqual([{ ticket: review().ticket }]);
});

it('discards canceled replies even after reopening the same turn and releases each ticket once', async () => {
  let complete!: (value: SessionRewindPreview) => void;
  prepare.mockReturnValueOnce(new Promise(resolve => { complete = resolve; })).mockResolvedValueOnce(review(2));
  await mount();
  await open();
  expect((get(confirm) as HTMLButtonElement).disabled).toBe(true);
  await key('Escape');
  await open();
  await act(async () => complete(review()));
  expect(discarded()).toEqual([{ ticket: review().ticket }]);
  expect(get(modal)?.textContent).toContain('src/old.ts');
  await key('Escape');
  expect(discarded()).toEqual([{ ticket: review().ticket }, { ticket: review(2).ticket }]);
  expect(commit).not.toHaveBeenCalled();
});

it.each(['ready', 'loading'])('releases a %s review after unmount', async phase => {
  let complete!: (value: SessionRewindPreview) => void;
  if (phase === 'loading') prepare.mockReturnValueOnce(new Promise(resolve => { complete = resolve; }));
  await mount();
  await open();
  await act(async () => root.render(null));
  if (phase === 'loading') await act(async () => complete(review()));
  expect(discarded()).toEqual([{ ticket: review().ticket }]);
  expect(commit).not.toHaveBeenCalled();
});

it('refuses a stale proof and requires a new explicit review without an automatic retry', async () => {
  const clock = Date.now();
  prepare.mockResolvedValueOnce(review()).mockResolvedValueOnce(review(2));
  await mount();
  await open();
  vi.spyOn(Date, 'now').mockReturnValue(clock + 5 * 60_000 + 5000);
  await click(confirm);
  expect(commit).not.toHaveBeenCalled();
  expect(get(modal)?.textContent).toContain(REWIND_CHANGED);
  expect(prepare).toHaveBeenCalledOnce();
  expect(discarded()).toEqual([{ ticket: review().ticket }]);
  await retry();
  expect(commit).not.toHaveBeenCalled();
  await click(confirm);
  expect(commit).toHaveBeenCalledExactlyOnceWith({ sessionId: SESSION_ID, messageId, ticket: review(2).ticket });
});

it('revokes state behind an unrelated permission dialog without issuing a decision', async () => {
  await mount();
  await open();
  const request = { id: 'id', session_id: SESSION_ID, action: 'read', target: '/work/demo/project.rs' } as const;
  await act(async () => bridge.agent?.({ payload: { type: 'permission_requested', request } }));
  expect(get('.permission-dialog')).not.toBeNull();
  expect(get(modal)).toBeNull();
  expect(discarded()).toEqual([{ ticket: review().ticket }]);
  expect(commit).not.toHaveBeenCalled();
});

it('does not reveal malformed previews or raw host errors, and consumes a rejected approval once', async () => {
  prepare.mockResolvedValueOnce({ ...review(), files: [{ path: '.env', action: 'restore' }] })
    .mockRejectedValueOnce('/PRIVATE/preparation')
    .mockResolvedValueOnce(review(2));
  commit.mockRejectedValueOnce('/PRIVATE/commit');
  await mount();
  await open();
  expect(get(modal)?.textContent).not.toContain('.env');
  expect(discarded()).toEqual([{ ticket: review().ticket }]);
  await retry();
  expect(get(modal)?.textContent).not.toContain('PRIVATE');
  expect(commit).not.toHaveBeenCalled();
  await retry();
  await click(confirm);
  expect(get(modal)?.textContent).not.toContain('PRIVATE');
  expect(get(modal)?.textContent).not.toContain('src/old.ts');
  await click(confirm);
  expect(commit).toHaveBeenCalledExactlyOnceWith({ sessionId: SESSION_ID, messageId, ticket: review(2).ticket });
  expect(prepare).toHaveBeenCalledTimes(3);
});

it('requires manual recovery when restoring files failed', async () => {
  commit.mockRejectedValueOnce(REWIND_RECOVERY);
  await mount();
  await open();
  await click(confirm);
  expect(get(modal)?.textContent).toContain(REWIND_RECOVERY);
  expect(get(modal)?.textContent).not.toContain('Review again');
  expect((get(confirm) as HTMLButtonElement).disabled).toBe(true);
});

it.each([
  snapshot({ workspace_path: '/other' }),
  snapshot({ session: session({ created_at: 1 }) }),
  snapshot({ messages: [userMessage(messageId, 'unchanged')] }),
])('ignores a mismatched commit response %# without dropping the current draft', async result => {
  commit.mockResolvedValueOnce(result);
  await mount();
  await draft('Unsent composer');
  await open();
  await click(confirm);
  expect(get(modal)?.textContent).toContain(REWIND_CHANGED);
  expect(get('.turn-bubble-text')).not.toBeNull();
  expect(composer().value).toBe('Unsent composer');
});
