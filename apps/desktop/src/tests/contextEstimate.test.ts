import { expect, it } from 'vitest';
import type { AgentEvent, ContextEstimate, WorkspaceSnapshot } from '../contract';
import { checkedEstimate } from '../lib/contextEstimate';
import { CONTEXT_HISTORY_LIMIT } from '../lib/contextHistory';
import { contextDetails } from '../lib/contextUsage';
import { totalUsage } from '../lib/ledger';
import {
  adoptSentSession, applyAgentEvent, beginOptimisticTurn, liveContextReducer, setCancelling,
  stateFromSessionDetail, stateFromSnapshot, streamingLabel, type WorkbenchState,
} from '../lib/workbench';
import {
  SESSION_ID, SESSION_ID_2, MESSAGE_ID, MESSAGE_ID_2, NOW, assistantMessage, model, session,
  snapshot, stepMetaPart, textPart, userMessage,
} from './fixtures';

const buckets: ContextEstimate = {
  instructions: 503, tool_definitions: 730, conversation: 4030, tool_inputs: 98, file_results: 23008,
  worker_results: 601, tool_results: 875, media: 6013, summaries: 500,
};
const estimate: Extract<AgentEvent, { type: 'context_estimated' }> = {
  type: 'context_estimated', session_id: SESSION_ID, message_id: MESSAGE_ID, estimate: buckets,
};
const step: Extract<AgentEvent, { type: 'step_finished' }> = {
  type: 'step_finished', session_id: SESSION_ID, message_id: MESSAGE_ID, step: 1,
  model_id: model().id, cost_usd: 0.001,
  usage: { input_tokens: 100, cache_read_tokens: 10, cache_write_tokens: 5, output_tokens: 20 },
};
const compact: AgentEvent = {
  type: 'context_compacted', session_id: SESSION_ID, compacted_up_to_message_id: MESSAGE_ID, summary: 'PRIVATE',
};
const done: AgentEvent = { type: 'turn_finished', session_id: SESSION_ID, reason: 'completed', steps: 1 };
const request = userMessage('q', 'PRIVATE');
const answer = assistantMessage(MESSAGE_ID, [textPart('PRIVATE'), stepMetaPart()]);
const running = (options?: Partial<WorkspaceSnapshot>) => stateFromSnapshot(snapshot({
  models: [model({ cache_in_input: false })], busy: true, running_session_id: SESSION_ID,
  running_session_ids: [SESSION_ID], messages: [request], ...options,
}));
const live = (state = running()) => applyAgentEvent(applyAgentEvent(state, estimate), step, NOW);
const last = (state: WorkbenchState) => state.contextHistory.entries.at(-1)?.estimate;
const details = (state: WorkbenchState) =>
  contextDetails(state.contextHistory, totalUsage(state.turns), state.modelId, state.models);

it('keeps pending counts out of measured context, ledger, retries, tool status and announcements', () => {
  const initial = { ...running(), retryStatus: 'Retry', announcement: 'Retry',
    toolInput: { messageId: MESSAGE_ID, label: 'Preparing tool calls' } };
  const pending = applyAgentEvent(initial, estimate, NOW);
  expect(pending.pendingEstimate).toBeTruthy();
  expect({ ...pending, pendingEstimate: undefined }).toEqual(initial);
  expect(pending.contextHistory).toBe(initial.contextHistory);
  expect(pending.turns).toBe(initial.turns);
  expect(streamingLabel(pending)).toEqual(streamingLabel(initial));
  const finished = applyAgentEvent(pending, step, NOW);
  const without = applyAgentEvent(initial, step, NOW);
  expect(finished.pendingEstimate).toBeUndefined();
  expect(last(finished)?.values).toEqual(buckets);
  expect(finished.turns).toEqual(without.turns);
  expect(details(finished)).toEqual(details(without));
  expect(details(finished)).toMatchObject({ input: 115, output: 20, read: 10, written: 5, total: 135, cost: 0.001 });
  expect(JSON.stringify(finished.contextHistory)).not.toContain('PRIVATE');
  expect(applyAgentEvent(finished, step)).toBe(finished);
  expect(applyAgentEvent(finished, estimate)).toBe(finished);
});

it('refuses malformed, unsafe or extraneous data and holds a private numeric copy', () => {
  const initial = running();
  const { media: _media, ...missing } = buckets;
  for (const bad of [
    undefined, null, 'PRIVATE', [], Object.values(buckets), missing, { ...buckets, extra: 1 },
    ...[null, NaN, -1, Infinity, 0.05, Number.MAX_SAFE_INTEGER, Number.MAX_SAFE_INTEGER + 1, true, '42', {}]
      .map((media) => ({ ...buckets, media })),
  ]) {
    const event = { ...estimate, estimate: bad } as typeof estimate;
    expect(checkedEstimate(event)).toBeNull();
    expect(applyAgentEvent(initial, event)).toBe(initial);
  }
  for (const event of [
    { ...estimate, extra: 'PRIVATE' }, { ...estimate, session_id: '' }, { ...estimate, message_id: 'PRIVATE' },
    { ...estimate, message_id: '00000000-0000-0000-0000-000000000000' },
  ]) expect(checkedEstimate(event)).toBeNull();
  const values = { ...buckets };
  const pending = applyAgentEvent(initial, { ...estimate, estimate: values });
  values.instructions = 0;
  expect(last(applyAgentEvent(pending, step))?.values.instructions).toBe(503);
});

it('joins one adjacent step only, discarding gaps, conflicts, cancellation and compaction', () => {
  const pending = applyAgentEvent(running(), estimate);
  expect(last(applyAgentEvent(pending, { ...step, message_id: MESSAGE_ID_2 }))).toBeUndefined();
  const mismatch = applyAgentEvent(pending, { ...step, message_id: MESSAGE_ID_2 });
  expect(last(applyAgentEvent(mismatch, step))).toBeUndefined();
  for (const first of [
    applyAgentEvent(pending, estimate), applyAgentEvent(pending, compact),
    applyAgentEvent(pending, { ...done, reason: 'cancelled' }), setCancelling(pending, true),
    { ...pending, streamingTurnId: 'replaced' }, { ...pending, workspacePath: '/other' },
    { ...pending, activeSession: session({ created_at: NOW }), sessions: [session({ created_at: NOW })] },
  ]) expect(last(applyAgentEvent(first, step))).toBeUndefined();
  expect(last(applyAgentEvent(pending, { ...step, step: 0 }))).toBeUndefined();
  const completed = applyAgentEvent(live(), compact);
  expect(last(completed)).toBeUndefined();
  expect(completed.contextHistory.entries[0].estimate?.values).toEqual(buckets);
  expect(details(completed).last.status).toBe('compacted');
});

it('rejects stale owners and workers without claiming a draft, while accepting the first adopted primary', () => {
  const draft = beginOptimisticTurn(stateFromSnapshot(snapshot({ session: null, sessions: [] })), 'Hello', NOW);
  for (const state of [
    draft, running({ busy: false }), running({ running_session_ids: [SESSION_ID_2] }),
    running({ session: session({ id: SESSION_ID_2 }) }),
    running({ session: session({ parent_id: SESSION_ID_2 }) }),
    running({ sessions: [session({ parent_id: SESSION_ID_2 })] }),
    running({ messages: [request, answer] }), setCancelling(running(), true),
  ]) expect(applyAgentEvent(state, estimate)).toBe(state);
  const first = adoptSentSession(draft, SESSION_ID, NOW);
  expect(last(live(first))?.values).toEqual(buckets);
});

it('isolates pending events per live history and window without requesting an intermediate render', () => {
  const fold = liveContextReducer();
  const front = running();
  const back = running({ session: session({ id: SESSION_ID_2 }), messages: [],
    sessions: [session({ id: SESSION_ID_2 })], running_session_ids: [SESSION_ID_2] });
  expect(fold(front, estimate)).toBe(front);
  const other = { ...estimate, session_id: SESSION_ID_2, estimate: { ...buckets, conversation: 33 } };
  expect(fold(back, other)).toBe(back);
  expect(fold(front, other)).toBe(front);
  expect(last(liveContextReducer()(front, step))).toBeUndefined();
  expect(last(fold(back, { ...step, session_id: SESSION_ID_2 }))?.values.conversation).toBe(33);
  expect(last(fold(front, step))?.values).toEqual(buckets);
  expect(last(fold(front, step))).toBeUndefined();
  fold(front, estimate);
  expect(last(fold(running(), step))).toBeUndefined();
  fold(front, compact);
  expect(last(fold(front, step))).toBeUndefined();
});

it('retains live counts only for the exact stored StepMeta on same-owner refresh', () => {
  const previous = applyAgentEvent(live(), done, NOW + 1);
  const saved = snapshot({ messages: [request, answer] });
  const confirmed = stateFromSnapshot(saved, previous);
  expect(last(confirmed)?.values).toEqual(buckets);
  expect(last(stateFromSnapshot(saved, confirmed))?.values).toEqual(buckets);
  expect(last(stateFromSnapshot(saved))).toBeUndefined();
  expect(last(stateFromSnapshot(saved, previous, { fresh: true }))).toBeUndefined();
  expect(last(stateFromSessionDetail(previous, {
    ...saved, session: session(), running_session_id: null, reasoning_effort: null, reasoning_variants: [],
  }))).toBeUndefined();
  for (const overrides of [
    { cost_usd: 0.002 }, { model_id: 'other' }, { input_tokens: 99 }, { output_tokens: 19 },
    { cache_read_tokens: 7 }, { cache_write_tokens: 7 },
  ]) {
    const messages = [request, assistantMessage(MESSAGE_ID, [stepMetaPart(overrides)])];
    expect(last(stateFromSnapshot({ ...saved, messages }, previous))).toBeUndefined();
  }
  for (const changes of [
    { workspace_path: '/changed' }, { session: session({ created_at: NOW }) },
    { sessions: [session({ created_at: NOW })] }, { session: session({ parent_id: SESSION_ID_2 }) },
    { messages: [request, answer, answer] }, { messages: [request, answer, userMessage(MESSAGE_ID, '')] },
    { messages: [request, assistantMessage(MESSAGE_ID, [stepMetaPart(), stepMetaPart()])] },
    { messages: [request, assistantMessage(MESSAGE_ID, [])] },
  ]) {
    const refreshed = stateFromSnapshot({ ...saved, ...changes }, previous);
    expect(refreshed.contextHistory.entries.every((entry) => !entry.estimate)).toBe(true);
  }
});

it('keeps unknown usage unknown and bounds numeric history without synthesizing totals', () => {
  const zero = { input_tokens: 0, output_tokens: 0, cache_read_tokens: 0, cache_write_tokens: 0 };
  let state = applyAgentEvent(applyAgentEvent(running(), estimate), { ...step, usage: zero, cost_usd: 0 });
  expect(details(state)).toMatchObject({ used: null, fraction: null, total: 0, last: { status: 'unreported' } });
  expect(last(state)?.values).toEqual(buckets);
  for (let i = 1; i <= CONTEXT_HISTORY_LIMIT; i++) {
    const message_id = '1f001afe-9999-4001-b777-' + String(i).padStart(12, '0');
    state = applyAgentEvent(applyAgentEvent(state, { ...estimate, message_id }), { ...step, step: i + 1, message_id });
  }
  expect(state.contextHistory.entries).toHaveLength(CONTEXT_HISTORY_LIMIT);
  expect(state.contextHistory.entries.every((entry) => entry.estimate && entry.estimate.message !== MESSAGE_ID)).toBe(true);
});

it('accepts only known numeric optional source counts and keeps them scoped to a single report', () => {
  const original = running();
  const additions = { reasoning: 1, shell_results: 2, web_results: 3, skill_results: 4, resource_results: 5 };
  for (const [name, value] of Object.entries(additions)) {
    for (const bad of [-1, 1.5, Number.MAX_SAFE_INTEGER, Infinity, undefined, null, 'secret', [], { value }]) {
      const badEvent = { ...estimate, estimate: { ...buckets, [name]: bad } };
      expect(checkedEstimate(badEvent)).toBeNull();
      expect(applyAgentEvent(original, badEvent)).toBe(original);
    }
    const event = { ...estimate, estimate: { ...buckets, [name]: value } };
    expect(checkedEstimate(event)).toEqual(event);
    const after = applyAgentEvent(applyAgentEvent(original, event), step);
    expect(last(after)?.values).toEqual(event.estimate);
    expect(totalUsage(after.turns)).toEqual(totalUsage(applyAgentEvent(original, step).turns));
  }
  const bad = { ...buckets, ...additions, constructor: 5 };
  expect(checkedEstimate({ ...estimate, estimate: bad })).toBeNull();
  const stale = { ...buckets, shell_results: 1 };
  Reflect.deleteProperty(stale, 'tool_results');
  expect(checkedEstimate({ ...estimate, estimate: stale })).toBeNull();
});
