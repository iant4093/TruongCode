import { expect, it } from 'vitest';
import type { WorkspaceSnapshot } from '../contract';
import { activeSteer, acceptedSteer, resolveSteer, sameSteerTurn, steerOwner } from '../lib/steering';
import {
  applyAgentEvent, beginOptimisticTurn, beginSteerTurn, removePendingSteer, rollbackOptimisticTurn, stateFromSessionDetail,
  stateFromSnapshot,
} from '../lib/workbench';
import { NOW, SESSION_ID, SESSION_ID_2, session, snapshot, userMessage } from './fixtures';

const run = 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa';
const other = 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb';
const message = 'cccccccc-cccc-4ccc-8ccc-cccccccccccc';
const owner = { session_id: SESSION_ID, workspace_path: '/work/demo', created_at: session().created_at };
const running = (extra: Partial<WorkspaceSnapshot> = {}) => snapshot({
  busy: true, steer_turn_id: run, running_session_ids: [SESSION_ID], running_session_id: SESSION_ID,
  messages: [userMessage('first', 'First request')], ...extra,
});
it('withdraws only the exact empty pending card without disturbing the active stream', () => {
  const original = stateFromSnapshot(running());
  const target = activeSteer(original)!;
  expect(sameSteerTurn(activeSteer(stateFromSnapshot(running())), target)).toBe(true);
  expect(sameSteerTurn(null, target)).toBe(false);
  expect(sameSteerTurn({ ...target, model: 'other' }, target)).toBe(false);
  expect(sameSteerTurn({ ...target, turn: { ...target.turn, turn_id: other } }, target)).toBe(false);
  const a = beginSteerTurn(original, { messageId: message, text: 'identify' });
  const b = beginSteerTurn(a, { messageId: other, text: 'identify' });
  const cleaned = removePendingSteer(b, message, 'identify');
  expect(cleaned.turns).toEqual([...original.turns, b.turns.at(-1)]);
  expect(cleaned.streamingTurnId).toBe(original.streamingTurnId);
  expect(removePendingSteer(a, message, 'changed')).toBe(a);
  const selected = { ...a, streamingTurnId: a.turns.at(-1)!.id };
  expect(removePendingSteer(selected, message, 'identify')).toBe(selected);
  const started = { ...a, turns: a.turns.map((turn) => ({ ...turn, steps: 1 })) };
  expect(removePendingSteer(started, message, 'identify')).toBe(started);
  const delivered = applyAgentEvent(a, {
    type: 'steer_injected', message_id: message, session_id: SESSION_ID, text: 'identify',
  }, NOW);
  expect(removePendingSteer(delivered, message, 'identify')).toBe(delivered);
});

const done = { type: 'turn_finished', session_id: SESSION_ID, reason: 'completed', steps: 2 } as const;

it('adopts only a displayed primary from a live snapshot or session detail and keeps capability on partial replies', () => {
  const older = running();
  delete older.steer_turn_id;
  expect(stateFromSnapshot(older).steering).toBeUndefined();
  const live = stateFromSnapshot(running());
  expect(activeSteer(live)?.turn).toEqual({ ...owner, turn_id: run });
  expect(stateFromSnapshot(older, live).steering).toBeNull();
  const loaded = stateFromSessionDetail(live, { ...running(), session: session(), steer_turn_id: other });
  expect(activeSteer(loaded)?.turn.turn_id).toBe(other);
  expect(stateFromSessionDetail(loaded, { ...older, session: session() }).steering).toBeNull();
  for (const invalid of [
    { session: null }, { session: session({ parent_id: SESSION_ID_2 }) },
    { sessions: [session({ created_at: 1 })] }, { sessions: [session({ parent_id: SESSION_ID_2 })] },
    { running_session_ids: [SESSION_ID_2] }, { busy: false }, { steer_turn_id: null },
    { steer_turn_id: 'broken' }, { steer_turn_id: '00000000-0000-0000-0000-000000000000' },
  ]) expect(stateFromSnapshot(running(invalid)).steering).toBeNull();
  for (const change of [
    { cancelling: true }, { workspacePath: '/moved' }, { modelId: 'changed' }, { agent: 'different' },
    { activeSession: session({ created_at: 1 }) }, { runningSessionIds: [] },
  ]) expect(activeSteer({ ...live, ...change })).toBeNull();
  expect(acceptedSteer({ session_id: SESSION_ID, message_id: message }, activeSteer(live)!)).toBe(true);
  expect(acceptedSteer({ session_id: SESSION_ID_2, message_id: message }, activeSteer(live)!)).toBe(false);
  expect(acceptedSteer({ session_id: SESSION_ID, message_id: 'bad' }, activeSteer(live)!)).toBe(false);
});

it('matches receipts against the original admission even after a second send to the same chat', () => {
  const blank = stateFromSnapshot(snapshot({ steer_turn_id: null }));
  const first = beginOptimisticTurn(blank, 'First', NOW);
  expect(first.steering?.kind).toBe('sending');
  expect(steerOwner(first)).toEqual(owner);
  const live = resolveSteer(first, first.steering!, owner, run);
  expect(activeSteer(live)?.turn.turn_id).toBe(run);
  expect(applyAgentEvent(live, done).steering).toBeNull();
  const failed = rollbackOptimisticTurn(first, first.streamingTurnId!);
  expect(failed.steering).toBeNull();
  const second = beginOptimisticTurn(failed, 'Second', NOW + 5);
  expect(resolveSteer(second, first.steering!, owner, run)).toBe(second);
  expect(resolveSteer(second, second.steering!, { ...owner, created_at: 8 }, run)).toBe(second);
  expect(resolveSteer(second, second.steering!, owner, 'bad').steering).toBeNull();
  expect(activeSteer(resolveSteer(second, second.steering!, owner, other))?.turn.turn_id).toBe(other);
});

it('retains an accepted yet unwritten steer across refresh only for the same run, deduplicating live injection', () => {
  const live = stateFromSnapshot(running());
  const optimistic = beginSteerTurn(live, { messageId: message, text: 'Second' });
  const refreshed = stateFromSnapshot(running(), optimistic);
  expect(activeSteer(refreshed)).toBe(activeSteer(live));
  expect(refreshed.turns.at(-1)?.steerPending).toBe(true);
  expect(stateFromSnapshot(running({ steer_turn_id: other }), optimistic).turns).toHaveLength(1);
  const injected = applyAgentEvent(refreshed, { type: 'steer_injected', session_id: SESSION_ID,
    message_id: message, text: 'Second' });
  expect(activeSteer(injected)).toBe(activeSteer(live));
  expect(injected.turns).toHaveLength(2);
  expect(injected.turns.at(-1)?.steerPending).toBe(false);
  const hydrated = stateFromSnapshot(running({
    messages: [userMessage('first', 'First request'), userMessage(message, 'Second')],
  }), optimistic);
  expect(hydrated.turns).toHaveLength(2);
  expect(hydrated.turns.some(turn => turn.steerPending)).toBe(false);
});
