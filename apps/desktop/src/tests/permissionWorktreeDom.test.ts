// @vitest-environment jsdom
import { moveRequest, childId } from './moveReviewFixtures';
import { saveDrafts } from '../lib/drafts';
import { saveQueueStore } from '../lib/followups';
import { removals } from './worktreeRemovalFixtures';
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent, WorkspaceSnapshot } from '../contract';
import { saveAccessModes } from '../lib/accessMode';
import { session, snapshot, userMessage, SESSION_ID_2 } from './fixtures';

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

const owner = session();
const other = session({ id: SESSION_ID_2, title: 'Other chat' });
const sessions = [owner, other];
const initial = snapshot({
  sessions, session: owner, busy: true, running_session_id: owner.id,
  running_session_ids: [owner.id], messages: [userMessage('prompt', 'Create a worktree', 1)],
});
const switched = snapshot({
  sessions, session: other, running_session_id: owner.id, running_session_ids: [owner.id],
  messages: [userMessage('second', 'Different conversation', 1, other.id)],
});
const request = {
  id: 'checkout', action: 'subagent', session_id: owner.id, target: 'session://worktree_create/review',
  description: 'Workspace /work/demo\nCreate managed worktree review\nBranch tc/review\n' +
    'Destination /work/managed/review\nCommit ' + 'b'.repeat(40),
} as const;
const review = { type: 'permission_requested', request } as const;
const emit = (...events: AgentEvent[]) => act(async () => {
  for (const payload of events) host.event?.({ payload });
});
const originalScroll = Element.prototype.scrollIntoView;
let container: HTMLElement;
let root: Root;
const get = (selector: string) => container.querySelector<HTMLElement>(selector)!;
const calls = (command: string) => host.invoke.mock.calls.filter(([name]) => name === command);
const switchChat = () => act(async () => get('.session-row[data-session-id="' + other.id + '"]').click());
let relocated: boolean;
let finishSwitch: (result: WorkspaceSnapshot) => void;
let finishReply: (delivered: boolean) => void;

beforeEach(async () => {
  localStorage.clear();
  saveAccessModes({ [owner.id]: 'acceptAll', [other.id]: 'acceptAll' });
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  relocated = false;
  host.event = null;
  const loading = new Promise<WorkspaceSnapshot>((resolve) => { finishSwitch = resolve; });
  const replying = new Promise<boolean>((resolve) => { finishReply = resolve; });
  host.invoke.mockReset().mockImplementation(async (name: string) => {
    switch (name) {
      case 'bootstrap': return initial;
      case 'load_session': return loading;
      case 'reply_permission': return replying;
      case 'get_home_overview': return { workspace_path: initial.workspace_path, projects: [],
        sessions: relocated ? [{ ...other, workspace_path: '/local data/managed/review', updated_at: other.updated_at + 1 }] : [] };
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
  await act(async () => root.render(createElement(App)));
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  Element.prototype.scrollIntoView = originalScroll;
  localStorage.clear();
  vi.unstubAllGlobals();
  for (const name of ['create_worktree', 'remove_worktree', 'run_session_shell', 'open_workspace',
    'send_prompt', 'cancel_turn', 'new_session']) expect(calls(name)).toHaveLength(0);
});

const continuation = {
  ...request, id: 'worker-route', target: 'session://worker_route/' + childId,
  description: [
    'Destination https://model.example',
    'Continue worker audit (' + childId + ') in the foreground.',
    'Previous agent explore · model local · explore',
    'New agent general · provider cloud · model spare · effort default',
    'Build · can change files',
    'This sends the worker’s saved conversation, including tool results, to the selected provider for a billed turn. Later follow-ups use the new destination.',
    'Task "Review the report"',
  ].join('\n'),
};

it('requires explicit worker approval even in accept-all mode and keeps the destination visible', async () => {
  await emit({ type: 'permission_requested', request: continuation });
  expect(calls('reply_permission')).toHaveLength(0);
  expect(get('#permission-title').textContent).toBe('Review worker destination');
  expect(get('#permission-preview').textContent).toBe(continuation.description);
  expect(document.activeElement).toBe(get('[role=alertdialog]'));
  expect(container.querySelector('[data-decision=allow_always], [data-decision=accept-all]')).toBeNull();
  await act(async () => get('[data-decision="allow"]').click());
  expect(calls('reply_permission')).toEqual([['reply_permission', { requestId: continuation.id, decision: 'allow' }]]);
  await act(async () => finishReply(true));
});

it.each([['newlines', '\n', '\\n'], ['owner', childId, other.id], ['origin', 'https://model.example', 'https://model.example/private'],
  ['access', 'Build · can change files', 'Unknown'], ['task', 'Task "Review the report"', 'Task ']])(
  'blocks worker approval with an invalid %s', async (_, from, to) => {
    await emit({ type: 'permission_requested', request: {
      ...continuation, description: continuation.description.replace(from, to),
    } });
    expect(container.textContent).toContain('Worker destination details are missing or inconsistent.');
    expect((get('[data-decision="allow"]') as HTMLButtonElement).disabled).toBe(true);
    expect(calls('reply_permission')).toHaveLength(0);
  },
);

it.each([request, continuation, { ...removals[0], session_id: owner.id }])(
  'blocks stale $target approval during a chat switch and requires a fresh click in the new view', async (pending) => {
    await switchChat();
    expect(calls('load_session')).toHaveLength(1);
    await emit({ type: 'permission_requested', request: pending });
    const previous = get('[data-decision="allow"]');
    await act(async () => previous.click());
    expect(calls('reply_permission')).toHaveLength(0);
    expect(container.textContent).toContain('after the chat finishes loading');
    await act(async () => finishSwitch(switched));
    expect(get('.turn-bubble-text').textContent).toBe('Different conversation');
    expect(get('#permission-preview').textContent).toBe(pending.description);
    expect(document.activeElement).toBe(get('[role=alertdialog]'));
    expect(previous.isConnected).toBe(false);
    await act(async () => previous.click());
    expect(calls('reply_permission')).toHaveLength(0);
    await act(async () => get('[data-decision="allow"]').click());
    expect(calls('reply_permission')).toEqual([['reply_permission', { requestId: pending.id, decision: 'allow' }]]);
    await act(async () => finishReply(true));
    await emit({ type: 'permission_resolved', request_id: pending.id, decision: 'allow' });
    expect(get('[role=alertdialog]')).toBeNull();
    expect(get('.turn-bubble-text').textContent).toBe('Different conversation');
    expect(calls('load_session')).toHaveLength(1);
  },
);

it('preserves the submission lock across a worktree review remount', async () => {
  await switchChat();
  await emit(review);
  const deny = get('[data-decision="deny"]');
  await act(async () => deny.click());
  await act(async () => finishSwitch(switched));
  expect(deny.isConnected).toBe(false);
  const current = get('[data-decision="allow"]') as HTMLButtonElement;
  expect(current.disabled).toBe(true);
  await act(async () => current.click());
  expect(calls('reply_permission')).toEqual([['reply_permission', { requestId: request.id, decision: 'deny' }]]);
  await act(async () => finishReply(true));
  expect(get('[role=alertdialog]')).toBeNull();
  expect(get('.turn-bubble-text').textContent).toBe('Different conversation');
});

it('keeps late worktree replies out of another chat and its next prompt', async () => {
  await emit(review);
  await act(async () => get('[data-decision="deny"]').click());
  expect(calls('reply_permission')).toEqual([['reply_permission', { requestId: request.id, decision: 'deny' }]]);
  await switchChat();
  await act(async () => finishSwitch(switched));
  const next = { ...request, id: 'list', target: 'session://worktree_list',
    description: 'Workspace /work/demo\nList managed worktrees in /work/demo\nNone' };
  await emit(
    { type: 'permission_resolved', request_id: request.id, decision: 'deny' },
    { type: 'permission_requested', request: next },
  );
  await act(async () => finishReply(false));
  expect(get('.turn-bubble-text').textContent).toBe('Different conversation');
  expect(get('#permission-preview').textContent).toBe(next.description);
  expect(document.activeElement).toBe(get('[role=alertdialog]'));
  expect(container.textContent).not.toContain('no longer pending');
  expect(calls('reply_permission')).toHaveLength(1);
});

it.each(['draft', 'queue', 'worker'])('refuses to move a chat with unsent work in its %s', async (kind) => {
  await act(async () => root.unmount());
  if (kind === 'draft') saveDrafts({ ['session:' + other.id]: 'My private draft' });
  else saveQueueStore({
    ['session:' + (kind === 'worker' ? childId : other.id)]: [{ id: 'queued', text: 'Private queue', createdAt: 1 }],
  });
  root = createRoot(container);
  await act(async () => root.render(createElement(App)));
  await emit({ type: 'permission_requested', request: moveRequest });
  expect(get('#permission-desc').textContent).toContain('has unsent work');
  expect(get('[role=alertdialog]').textContent).not.toContain('Private queue');
  const allow = get('[data-decision="allow"]') as HTMLButtonElement;
  expect(allow.disabled).toBe(true);
  await act(async () => allow.dispatchEvent(new MouseEvent('click', { bubbles: true })));
  expect(calls('reply_permission')).toHaveLength(0);
  await act(async () => get('[data-decision="deny"]').click());
  expect(calls('reply_permission')).toEqual([['reply_permission', { requestId: 'move', decision: 'deny' }]]);
  await act(async () => finishReply(true));
});

it('requires a fresh move decision and refreshes project lists after commit without reloading chat', async () => {
  await emit({ type: 'permission_requested', request: moveRequest });
  expect(get('#permission-title').textContent).toBe('Review chat move');
  expect(get('#permission-preview').textContent).toBe(moveRequest.description);
  expect(container.querySelector('[data-decision=allow_always], [data-decision=accept-all]')).toBeNull();
  expect(calls('reply_permission')).toHaveLength(0);
  await act(async () => get('[data-decision="allow"]').click());
  expect(calls('reply_permission')).toEqual([['reply_permission', { requestId: 'move', decision: 'allow' }]]);
  await act(async () => finishReply(true));
  await emit({ type: 'permission_resolved', request_id: 'move', decision: 'allow' });
  const before = calls('get_home_overview').length;
  relocated = true;
  await emit({ type: 'session_updated', session_id: other.id, updated_at: other.updated_at + 1 });
  expect(calls('get_home_overview')).toHaveLength(before + 1);
  expect(calls('bootstrap')).toHaveLength(1);
  expect(calls('load_session')).toHaveLength(0);
  expect(get('.turn-bubble-text').textContent).toBe('Create a worktree');
});
