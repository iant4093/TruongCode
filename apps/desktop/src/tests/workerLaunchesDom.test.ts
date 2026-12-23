// @vitest-environment jsdom
import { act, createElement, StrictMode } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { workerOwner } from '../lib/workerActivity';
import { useWorkerLaunches } from '../lib/workerLaunches';
import { observeTrayVisibility } from '../lib/visibility';
import { stateFromSnapshot, type WorkbenchState } from '../lib/workbench';
import {
  assistantMessage, MESSAGE_ID, MESSAGE_ID_2, SESSION_ID, SESSION_ID_2, snapshot,
  toolCallPart, toolMessage, toolResultPart, userMessage,
} from './fixtures';

const host = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke: host }));

const launch = { message_id: MESSAGE_ID, call_id: 'Mixed:Case' };
function active(turnId = SESSION_ID_2) {
  return stateFromSnapshot(snapshot({
    busy: true, running_session_id: SESSION_ID, running_session_ids: [SESSION_ID], steer_turn_id: turnId,
    messages: [userMessage('request', 'Look here'),
      assistantMessage(MESSAGE_ID, [toolCallPart(launch.call_id, 'subagent', { background: true })]),
      toolMessage('answer', [toolResultPart(launch.call_id, 'subagent', 'Launched')])],
  }));
}

let root: Root;
let hostNode: HTMLElement;
let hidden: boolean;
let visibility: PropertyDescriptor | undefined;
function Probe({ board, tab }: { board: WorkbenchState; tab: string }) {
  const live = useWorkerLaunches(board, workerOwner(board, 1, tab));
  return createElement('output', null, live?.count ?? 0);
}
const render = (board: WorkbenchState, tab = 'first') => act(async () => {
  root.render(createElement(StrictMode, null, createElement(Probe, { board, tab })));
});
const tick = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const hide = (value: boolean) => act(async () => {
  hidden = value;
  document.dispatchEvent(new Event('visibilitychange'));
});
function pending() {
  let deliver!: () => void;
  host.mockImplementationOnce(() => new Promise((resolve) => { deliver = () => resolve([launch]); }));
  return () => act(async () => deliver());
}

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
  host.mockReset().mockResolvedValue([launch]);
  hidden = false;
  visibility = Object.getOwnPropertyDescriptor(document, 'hidden');
  Object.defineProperty(document, 'hidden', { configurable: true, get: () => hidden });
  hostNode = document.createElement('div');
  root = createRoot(hostNode);
});
afterEach(() => {
  act(() => root.unmount());
  if (visibility) Object.defineProperty(document, 'hidden', visibility);
  else Reflect.deleteProperty(document, 'hidden');
  expect(vi.getTimerCount()).toBe(0);
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

it('ignores stale reads after a tab round trip and turn replacement, including reused assistant ids', async () => {
  const board = active();
  const old = pending();
  await render(board);
  expect(host).toHaveBeenCalledTimes(1);
  const other = pending();
  await render(board, 'second');
  host.mockResolvedValueOnce([]);
  await render(board);
  await old();
  await other();
  expect(hostNode.textContent).toBe('0');
  const earlierTurn = pending();
  await render(active(MESSAGE_ID_2));
  host.mockResolvedValueOnce([]);
  await render(board);
  await earlierTurn();
  await tick(8000);
  expect(hostNode.textContent).toBe('0');
  expect(host).toHaveBeenCalledTimes(5);
  expect(host.mock.calls.map(([, args]) => args.turnId))
    .toEqual([SESSION_ID_2, SESSION_ID_2, SESSION_ID_2, MESSAGE_ID_2, SESSION_ID_2]);
});

it('observes the visible page only and ignores the late response from its previous lifetime', async () => {
  hidden = true;
  await render(active());
  expect(host).not.toHaveBeenCalled();
  await hide(false);
  expect(hostNode.textContent).toBe('1');
  const old = pending();
  await tick(1200);
  await hide(true);
  expect(hostNode.textContent).toBe('0');
  await tick(8000);
  expect(host).toHaveBeenCalledTimes(2);
  host.mockResolvedValueOnce([]);
  await hide(false);
  await old();
  expect(hostNode.textContent).toBe('0');
  await hide(true);
  await hide(false);
  await tick(4000);
  expect(host).toHaveBeenCalledTimes(3);
});

it('expires an unresponsive lookup, with no concurrent calls or stale restoration', async () => {
  await render(active());
  const old = pending();
  await tick(1400);
  expect(hostNode.textContent).toBe('1');
  await tick(6000);
  expect(hostNode.textContent).toBe('0');
  await old();
  await tick(4000);
  expect(hostNode.textContent).toBe('0');
  expect(host).toHaveBeenCalledTimes(2);
});

it('does not keep probing after a mismatched, ambiguous or rejected response', async () => {
  for (const [i, reply] of [
    [{ ...launch, call_id: launch.call_id.toLowerCase() }],
    [{ ...launch, message_id: MESSAGE_ID_2 }], [launch, launch], undefined,
  ].entries()) {
    host.mockResolvedValueOnce([launch]);
    await render(active(), 'tab-' + i);
    expect(hostNode.textContent).toBe('1');
    if (!reply) host.mockRejectedValueOnce(new Error('private error'));
    else host.mockResolvedValueOnce(reply);
    await tick(8000);
    expect(hostNode.textContent).toBe('0');
    expect(host).toHaveBeenCalledTimes((i + 1) * 2);
  }
});

it('invalidates on changed workspace, busy, cancellation and owner boundaries without a fallback read', async () => {
  const board = active();
  for (const stale of [
    { ...board, workspacePath: '/other' },
    { ...board, cancelling: true },
    { ...board, busy: false },
    { ...board, activeSession: { ...board.activeSession!, created_at: 20 } },
    { ...board, activeSession: { ...board.activeSession!, parent_id: SESSION_ID_2 } },
    { ...board, runningSessionIds: [SESSION_ID_2] },
    { ...board, agent: 'other' },
    { ...board, steering: undefined },
  ]) {
    await render(board);
    expect(hostNode.textContent).toBe('1');
    const before = host.mock.calls.length;
    await render(stale);
    expect(hostNode.textContent).toBe('0');
    await tick(8000);
    expect(host).toHaveBeenCalledTimes(before);
  }
});

it('uses only native ownership for a titled worker, including a completed steer with the same sessionID', async () => {
  const board = active();
  const request = board.turns.at(-1)!.tools[0];
  const args = { agent: 'explore', description: 'Read changes', prompt: 'inspect' };
  request.arguments = args;
  board.turns.at(-1)!.tools.push({ ...request, callId: 'followup', arguments: { ...args, sessionID: SESSION_ID_2 } });
  const confirm = pending();
  await render(board);
  expect(hostNode.textContent).toBe('0');
  await confirm();
  expect(hostNode.textContent).toBe('1');
  host.mockResolvedValue([]);
  await tick(1200);
  expect(hostNode.textContent).toBe('0');
  expect(host).toHaveBeenCalledTimes(2);
});

it('suspends live worker polling in the tray even without a document visibility change', async () => {
  const callbacks = new Map<boolean, () => void>();
  let visible = true;
  const close = observeTrayVisibility(async (hidden, callback) => {
    callbacks.set(hidden, callback);
    return () => callbacks.delete(hidden);
  }, async () => visible);
  try {
    await render(active());
    expect(host).toHaveBeenCalledTimes(1);
    expect(hostNode.textContent).toBe('1');
    visible = false;
    await act(async () => callbacks.get(true)!());
    expect(document.hidden).toBe(false);
    expect(hostNode.textContent).toBe('0');
    await tick(12000);
    expect(host).toHaveBeenCalledTimes(1);
    visible = true;
    await act(async () => callbacks.get(false)!());
    expect(host).toHaveBeenCalledTimes(2);
    expect(hostNode.textContent).toBe('1');
  } finally {
    close();
  }
});
