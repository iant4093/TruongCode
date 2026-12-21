import { expect, it } from 'vitest';
import type { AgentEvent } from '../contract';
import { mergeHandoffTurns } from '../lib/sessionControl';
import {
  applyAgentEvent, beginOptimisticTurn, hiddenHandoffBoard,
  stateFromSessionDetail, stateFromSnapshot,
} from '../lib/workbench';
import {
  assistantMessage, session, snapshot, textPart, userMessage,
  CHILD_SESSION_ID, MESSAGE_ID, MESSAGE_ID_2, SESSION_ID_2,
} from './fixtures';

const here = session();
const other = session({ id: SESSION_ID_2, title: 'Parallel review' });
const child = session({ id: CHILD_SESSION_ID, parent_id: here.id, title: 'Worker' });
const sessions = [here, other, child];
const receipt = {
  type: 'external_prompt', session_id: here.id, message_id: MESSAGE_ID,
  workspace_path: '/work/demo', text: '  Compare the drafts.\n  Preserve both.  ',
} as const satisfies AgentEvent;
const finish = { type: 'turn_finished', session_id: here.id, reason: 'completed', steps: 1 } as const;
const delta = { type: 'text_delta', session_id: here.id, message_id: 'reply', delta: 'Working' } as const;

it('adopts exact durable ids for repeated human prompts without interpreting their contents', () => {
  const before = snapshot({ sessions, messages: [
    userMessage(MESSAGE_ID_2, receipt.text, 4),
    assistantMessage('old-response', [textPart('Earlier')], 5),
  ] });
  const state = stateFromSnapshot(before);
  const admitted = applyAgentEvent(state, receipt, 8);
  expect(admitted.turns.map((turn) => turn.request?.id)).toEqual([MESSAGE_ID_2, MESSAGE_ID]);
  expect(admitted.turns[1].request).toMatchObject({ text: receipt.text, createdAt: 8 });
  expect(admitted).toMatchObject({ busy: true, activeSessionId: here.id, runningSessionIds: [here.id] });
  expect(admitted.sessions).toBe(state.sessions);
  expect(admitted.announcement).not.toContain(receipt.text);
  const live = applyAgentEvent(admitted, delta);
  expect(applyAgentEvent(live, receipt)).toBe(live);
  expect(live.turns[1].blocks).toMatchObject([{ text: 'Working' }]);
  const hydrated = stateFromSnapshot({
    ...before, busy: true, running_session_ids: [here.id], running_session_id: here.id,
    messages: [...before.messages, userMessage(MESSAGE_ID, receipt.text, 8)],
  }, live);
  expect(hydrated.turns[1].blocks).toMatchObject([{ text: 'Working' }]);
  expect(applyAgentEvent(hydrated, receipt)).toBe(hydrated);
  const done = applyAgentEvent(hydrated, finish);
  expect(applyAgentEvent(done, receipt)).toBe(done);
  expect(applyAgentEvent(done, { ...receipt, text: 'Changed' })).toBe(done);
});

it('does not restart a hydrated or already running chat, including after switching sessions', () => {
  const state = stateFromSnapshot(snapshot({ sessions, messages: [userMessage(MESSAGE_ID, 'Persisted', 1)] }));
  expect(applyAgentEvent(state, receipt)).toBe(state);
  const hidden = stateFromSessionDetail(state, { ...snapshot(), session: other, messages: [] });
  expect(applyAgentEvent(hidden, receipt)).toBe(hidden);
  const local = beginOptimisticTurn(state, 'Local', 4);
  expect(applyAgentEvent(local, { ...receipt, message_id: MESSAGE_ID_2 })).toBe(local);
  const active = stateFromSnapshot(snapshot({
    session: other, sessions, running_session_id: here.id, running_session_ids: [here.id],
  }));
  expect(applyAgentEvent(active, receipt)).toBe(active);
});

it('routes a hidden response by id, retaining the real previous answer across a lagging load', () => {
  const state = stateFromSnapshot(snapshot({ session: other, sessions,
    messages: [userMessage('private', 'Different chat', 1, other.id)] }));
  const admitted = applyAgentEvent(state, receipt);
  expect(admitted.turns).toBe(state.turns);
  expect(admitted.busy).toBe(false);
  expect(admitted.runningSessionIds).toEqual([here.id]);
  expect(admitted.recentReceipts?.delivered).toEqual([MESSAGE_ID]);
  const live = applyAgentEvent(hiddenHandoffBoard(admitted, receipt, 8)!, delta);
  expect(live.turns).toHaveLength(1);
  expect(live.turns[0].request?.id).toBe(MESSAGE_ID);
  const messages = [
    userMessage(MESSAGE_ID_2, receipt.text, 1), assistantMessage('prior', [textPart('Previous')], 2),
  ];
  const stale = stateFromSnapshot(snapshot({ sessions, messages }));
  const merged = mergeHandoffTurns(messages, stale.turns, live);
  expect(merged.turns.map((turn) => turn.request?.id)).toEqual([MESSAGE_ID_2, MESSAGE_ID]);
  expect(merged.turns[0].blocks).toMatchObject([{ text: 'Previous' }]);
  expect(merged.turns[1].blocks).toMatchObject([{ text: 'Working' }]);
  const settled = applyAgentEvent(admitted, finish);
  expect(settled.runningSessionIds).toEqual([]);
  const synced = stateFromSnapshot(snapshot({ session: other, sessions }), settled);
  expect(applyAgentEvent(synced, receipt)).toBe(synced);
  expect(applyAgentEvent(synced, { ...receipt, message_id: MESSAGE_ID_2 }).runningSessionIds)
    .toEqual([here.id]);
});

it('rejects foreign workspaces, unknown or conflicting sessions, invalid ids and malformed text', () => {
  const state = stateFromSnapshot(snapshot({ sessions }));
  for (const patch of [
    { session_id: CHILD_SESSION_ID }, { session_id: MESSAGE_ID_2 }, { session_id: null },
    { session_id: ' ' + here.id }, { session_id: '../outside' },
    { message_id: '00000000-0000-0000-0000-000000000000' }, { message_id: MESSAGE_ID.toUpperCase() },
    { message_id: here.id }, { message_id: '' }, { message_id: 0 }, { message_id: null },
    { workspace_path: '/other' }, { workspace_path: '/work/demo/' }, { workspace_path: null },
    { text: '' }, { text: '\t\n' }, { text: 'a\0b' }, { text: null }, { text: '\ud800' },
    { text: '😀'.repeat(524_288) + 'a' }, { text: 'x'.repeat(2_097_153) },
  ]) {
    const event = { ...receipt, ...patch } as typeof receipt;
    expect(applyAgentEvent(state, event)).toBe(state);
    expect(hiddenHandoffBoard(state, event, 1)).toBeNull();
  }
  const conflict = { ...state, sessions: [...sessions, { ...here, parent_id: other.id }] };
  expect(applyAgentEvent(conflict, receipt)).toBe(conflict);
  expect(applyAgentEvent(state, { ...receipt, text: '😀'.repeat(524_288) }).turns[0].request?.id)
    .toBe(MESSAGE_ID);
  for (const root of ['C:/Users/test/project', '//host/share/project']) {
    const board = stateFromSnapshot(snapshot({ sessions, workspace_path: root }));
    expect(applyAgentEvent(board, { ...receipt, workspace_path: root }).busy).toBe(true);
    expect(applyAgentEvent(board, receipt)).toBe(board);
  }
});

it('bounds replay protection, retains no prompt data and drops identities at the workspace boundary', () => {
  const messages = Array.from({ length: 600 }, (_, index) =>
    userMessage('11111111-2222-4333-8444-' + String(index).padStart(12, '0'), 'Private text', index));
  const received = applyAgentEvent(stateFromSnapshot(snapshot({ sessions })), receipt);
  const state = stateFromSnapshot(snapshot({ sessions, messages }), received);
  expect(state.recentReceipts?.hydrated).toHaveLength(256);
  expect(state.recentReceipts?.delivered).toEqual([MESSAGE_ID]);
  expect(applyAgentEvent(state, receipt)).toBe(state);
  expect(JSON.stringify(state.recentReceipts)).not.toContain('Private text');
  const moved = stateFromSnapshot(snapshot({ workspace_path: '/work/other' }), state);
  expect(moved.recentReceipts).toBeUndefined();
});
