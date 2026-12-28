import { expect, it } from 'vitest';
import type { AgentEvent } from '../contract';
import { mergeHandoffTurns } from '../lib/sessionControl';
import { sameHandoffTarget } from '../lib/sessionHandoff';
import { mergeLiveTurns } from '../lib/backgroundSessions';
import {
  adoptSentSession, applyAgentEvent, beginOptimisticTurn, hiddenHandoffBoard,
  stateFromSessionDetail, stateFromSnapshot,
} from '../lib/workbench';
import {
  assistantMessage, session, snapshot, textPart, userMessage, SESSION_ID_2, CHILD_SESSION_ID,
} from './fixtures';

const source = session();
const receiver = session({ id: SESSION_ID_2, title: 'Newer name', updated_at: 885 });
const request = 'From the first chat\nReview the pending changes';
const handoff = {
  type: 'session_handoff', session_id: receiver.id, source_session_id: source.id,
  title: 'Review chat', workspace_path: '/work/demo', mode: 'build', model_id: receiver.model_id,
  created_at: 123, prompt: request,
} as const;
const delta = {
  type: 'text_delta', session_id: receiver.id, message_id: 'reply', delta: 'In progress',
} as const;
const finish = { type: 'turn_finished', session_id: receiver.id, reason: 'completed', steps: 1 } as const;
const earlier = [
  userMessage('first', request, 1, receiver.id),
  assistantMessage('initial', [textPart('Earlier')], 2, receiver.id),
];

it('accepts only a still-empty native draft in the same workspace after a review', () => {
  const creation = snapshot({ session: null, messages: [] });
  expect(sameHandoffTarget(creation, { ...creation, sessions: [source], running_session_ids: [source.id] }, null)).toBe(true);
  for (const stale of [
    { ...creation, session: source },
    { ...creation, messages: earlier },
    { ...creation, workspace_path: '/other' },
  ]) {
    expect(sameHandoffTarget(creation, stale, null)).toBe(false);
    expect(sameHandoffTarget(stale, creation, null)).toBe(false);
  }
});

it('lists blank receivers and keeps a first send, its cancellation and a concurrent chat independent', () => {
  const draft = stateFromSnapshot(snapshot({ session: null, running_session_id: source.id, running_session_ids: [source.id] }));
  const sending = { ...beginOptimisticTurn(draft, 'Mine', 10), cancelling: true };
  const listed = applyAgentEvent(sending, { ...handoff, prompt: null }, 11);
  expect(listed.activeSessionId).toBeNull();
  expect(listed.sessions.find((s) => s.id === receiver.id)).toEqual({
    id: receiver.id, parent_id: null, title: handoff.title, mode: handoff.mode,
    model_id: handoff.model_id, created_at: 123, updated_at: 123,
  });
  expect(listed.runningSessionIds).toEqual([source.id]);
  expect(applyAgentEvent(listed, { ...handoff, prompt: null })).toBe(listed);
  const running = applyAgentEvent(listed, handoff, 12);
  expect(running.runningSessionIds).toEqual([source.id, receiver.id]);
  expect(running.turns).toBe(sending.turns);
  expect(applyAgentEvent(running, handoff, 13)).toBe(running);
  expect(applyAgentEvent(running, delta, 14)).toBe(running);
  const settled = applyAgentEvent(running, finish, 15);
  expect(settled).toMatchObject({
    busy: true, cancelling: true, activeSessionId: null, runningSessionIds: [source.id],
    streamingTurnId: sending.streamingTurnId,
  });
  expect(adoptSentSession(settled, 'own-new-id').runningSessionIds).toEqual([source.id, 'own-new-id']);
});

it('opens a receiving turn on the displayed chat, preserving previous replies and order across a racing sync', () => {
  const base = snapshot({ session: receiver, sessions: [source, receiver], messages: earlier });
  const idle = stateFromSnapshot(base);
  const running = applyAgentEvent(idle, handoff, 57);
  expect(running.activeSession).toBe(idle.activeSession);
  expect(running.sessions).toBe(idle.sessions);
  expect(running.turns).toHaveLength(2);
  expect(running.turns[1].request).toMatchObject({ text: request, id: null, createdAt: 57 });
  expect(running).toMatchObject({ runningSessionId: receiver.id, busy: true });
  expect(applyAgentEvent(running, handoff)).toBe(running);
  const streaming = applyAgentEvent(running, delta, 58);
  const sync = stateFromSnapshot({ ...base, busy: true, running_session_id: receiver.id,
    running_session_ids: [receiver.id] }, streaming);
  expect(sync.turns[1]).toEqual(streaming.turns[1]);
  expect(sync.turns[1].blocks).toMatchObject([{ text: delta.delta }]);
  const done = applyAgentEvent(sync, finish, 59);
  expect(done.busy).toBe(false);
  expect(done.turns[1].status).toBe('completed');
  const hydrated = stateFromSnapshot({ ...base, messages: [
    ...earlier, userMessage('received', request, 57, receiver.id),
    assistantMessage(delta.message_id, [textPart(delta.delta)], 58, receiver.id),
  ] }, done);
  expect(hydrated.turns).toHaveLength(2);
  expect(hydrated.turns[1].request?.id).toBe('received');
  expect(hydrated.turns[1].blocks).toHaveLength(1);
});

it('joins live receiver deltas to the latest matching prompt without copying sender history or controls', () => {
  const board = stateFromSnapshot(snapshot({ messages: [userMessage('sender', 'Private sender history', 1)] }));
  const next = applyAgentEvent(board, handoff, 100);
  const live = hiddenHandoffBoard(next, handoff, 100)!;
  expect(live.activeSessionId).toBe(receiver.id);
  expect(live.turns).toHaveLength(1);
  expect(live.turns[0].request?.text).toBe(request);
  expect(next.turns).toBe(board.turns);
  expect(next.busy).toBe(false);
  const messages = [...earlier, userMessage('new', request, 100, receiver.id)];
  const loaded = stateFromSessionDetail(next, {
    ...snapshot(), session: receiver, busy: true, messages,
    running_session_id: receiver.id, running_session_ids: [receiver.id],
  });
  const merged = mergeHandoffTurns(messages, loaded.turns, applyAgentEvent(live, delta, 101));
  expect(merged.turns.map((t) => t.request?.id)).toEqual(['first', 'new']);
  expect(merged.streamingTurnId).toBe(merged.turns[1].id);
  expect(merged.turns[0].blocks).toMatchObject([{ text: 'Earlier' }]);
  expect(merged.turns[1].blocks).toMatchObject([{ text: delta.delta }]);
});

it('ignores foreign workspaces, child sessions, self-targets and unusable prompts', () => {
  const child = session({ id: CHILD_SESSION_ID, parent_id: source.id });
  const state = stateFromSnapshot(snapshot({ sessions: [source, child] }));
  const invalid: AgentEvent[] = [
    { ...handoff, workspace_path: '/work/elsewhere' }, { ...handoff, workspace_path: '' },
    { ...handoff, session_id: source.id }, { ...handoff, session_id: child.id },
    { ...handoff, source_session_id: child.id }, { ...handoff, source_session_id: '' },
    { ...handoff, prompt: '   ' },
  ];
  for (const event of invalid) expect(applyAgentEvent(state, event)).toBe(state);
});

it('keeps an identical stale prompt separate until the exact receiver message is available', () => {
  const receipt = { ...handoff, message_id: 'received-again' };
  const sourceBoard = applyAgentEvent(stateFromSnapshot(snapshot()), receipt, 100);
  const live = applyAgentEvent(hiddenHandoffBoard(sourceBoard, receipt, 100)!, delta, 101);
  const stale = stateFromSnapshot(snapshot({ session: receiver, sessions: [source, receiver], messages: earlier }));
  expect(live.turns[0].request?.id).toBe(receipt.message_id);
  const background = mergeLiveTurns(earlier, stale.turns, live);
  expect(background.turns.map((turn) => turn.request?.id)).toEqual(['first', receipt.message_id]);
  const pending = mergeHandoffTurns(earlier, stale.turns, live);
  expect(pending.turns.map((turn) => turn.request?.id)).toEqual(['first', receipt.message_id]);
  expect(pending.turns[0].blocks).toMatchObject([{ text: 'Earlier' }]);
  expect(pending.turns[1].blocks).toMatchObject([{ text: delta.delta }]);
  expect(pending.streamingTurnId).toBe(pending.turns[1].id);

  const messages = [...earlier, userMessage(receipt.message_id, request, 100, receiver.id)];
  const hydrated = stateFromSnapshot(snapshot({ session: receiver, sessions: [source, receiver], messages }));
  const joined = mergeHandoffTurns(messages, hydrated.turns, live);
  expect(joined.turns.map((turn) => turn.request?.id)).toEqual(['first', receipt.message_id]);
  expect(joined.turns[1].blocks).toMatchObject([{ text: delta.delta }]);
  expect(applyAgentEvent(hydrated, receipt)).toBe(hydrated);
  const displayed = applyAgentEvent(stale, receipt);
  expect(displayed.turns[1].request?.id).toBe(receipt.message_id);
  expect(applyAgentEvent(displayed, receipt)).toBe(displayed);
});
