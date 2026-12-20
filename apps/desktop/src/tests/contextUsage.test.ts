import { describe, expect, it } from 'vitest';
import { afterCompaction, contextDetails, emptyContext, measureStep, restoreContext } from '../lib/contextUsage';
import { emptyTotals, totalUsage } from '../lib/ledger';
import { applyAgentEvent, stateFromSessionDetail, stateFromSnapshot } from '../lib/workbench';
import type { AgentEvent, SessionDetail } from '../contract';
import { assistantMessage, compactionPart, model, session, snapshot, stepMetaPart, userMessage,
  SESSION_ID, SESSION_ID_2, MESSAGE_ID } from './fixtures';

const direct = model({ cache_in_input: false });
const chat = model({ id: 'chat', provider: 'example', context_window: 1000, cache_in_input: true });
const models = [direct, chat];
const sample = { input_tokens: 100, output_tokens: 20, cache_read_tokens: 10, cache_write_tokens: 5 };
const policy = { model_id: chat.id, working_window: 800, trigger_tokens: 640 };
const finished: AgentEvent = { type: 'step_finished', session_id: SESSION_ID,
  message_id: MESSAGE_ID, step: 1, model_id: chat.id, cost_usd: 0.02, usage: sample };

describe('last reported context and session totals', () => {
  it('counts disjoint cache buckets once and trusts the reported chat total', () => {
    const tally = (modelId: string, input: number) => measureStep(emptyContext(), modelId,
      { ...sample, input_tokens: input }, models);
    expect(tally(direct.id, 100).measurement).toMatchObject({ used: 135 });
    expect(tally(chat.id, 100).measurement).toMatchObject({ used: 120 });
    expect(tally(chat.id, 1).measurement).toMatchObject({ used: 21 });
    expect(tally(chat.id, 0).measurement).toMatchObject({ used: 35 });
    expect(tally('unknown', 100).measurement).toMatchObject({ used: 120 });
    expect(tally(direct.id, 100).additionalInput).toBe(15);
  });

  it('keeps cumulative session counts distinct from the most recent request through summaries', () => {
    const earlier = assistantMessage('old', [stepMetaPart()]);
    const summary = { ...userMessage('compact', ''), parts: [compactionPart('condensed')] };
    const previous = stateFromSnapshot(snapshot({
      model_id: chat.id, messages: [userMessage('q', 'hello'), earlier, summary], models,
      context_policy: policy,
    }));
    expect(previous.contextHistory.measurement.status).toBe('compacted');
    const current = stateFromSnapshot(snapshot({
      model_id: chat.id, messages: [userMessage('q', 'hello'), earlier, summary,
        assistantMessage('a', [stepMetaPart({ model_id: chat.id })])], models, context_policy: policy,
    }));
    const details = contextDetails(current.contextHistory, totalUsage(current.turns), chat.id, models);
    expect(details).toMatchObject({
      used: 120, limit: 1000, fraction: 0.12, policy, total: 255, input: 215, output: 40,
      read: 20, written: 10, cost: 0.002,
    });
    expect(contextDetails(afterCompaction(current.contextHistory), totalUsage(current.turns), chat.id, models))
      .toMatchObject({ used: null, fraction: null, total: 255 });
  });

  it('filters other sessions, stale model limits and non-assistant telemetry', () => {
    const history = restoreContext(SESSION_ID, [
      assistantMessage('chat', [stepMetaPart({ model_id: chat.id })]),
      { ...userMessage('meta', ''), parts: [stepMetaPart()] },
      assistantMessage('foreign', [stepMetaPart()], 2, SESSION_ID_2),
    ], models, policy);
    expect(history.measurement).toEqual({ status: 'measured', model: chat.id, used: 120 });
    expect(contextDetails(history, emptyTotals(), direct.id, models)).toMatchObject({
      used: null, changed: true, fraction: null, policy: undefined,
    });
    expect(restoreContext(null, [assistantMessage('a', [stepMetaPart()])], models, policy))
      .toEqual(emptyContext());
    expect(contextDetails(history, emptyTotals(), chat.id, [])).toMatchObject({ limit: 0, fraction: null });
  });

  it('applies live step and compaction events only to the current chat, then resets on switch', () => {
    const board = stateFromSnapshot(snapshot({ busy: true, running_session_id: SESSION_ID,
      messages: [userMessage('question', 'inspect')], models, model_id: chat.id, context_policy: policy }));
    const shown = applyAgentEvent(board, finished);
    expect(shown.contextHistory.measurement).toMatchObject({ status: 'measured', used: 120 });
    const compact = { type: 'context_compacted' as const, session_id: SESSION_ID,
      summary: 'short', compacted_up_to_message_id: MESSAGE_ID };
    expect(applyAgentEvent(shown, { ...compact, session_id: SESSION_ID_2 }).contextHistory)
      .toBe(shown.contextHistory);
    const reduced = applyAgentEvent(shown, compact);
    expect(reduced.contextHistory.measurement.status).toBe('compacted');
    const other: SessionDetail = {
      session: session({ id: SESSION_ID_2 }), mode: 'build', agent: 'build', messages: [],
      reasoning_effort: null, reasoning_variants: [], busy: false,
      running_session_id: SESSION_ID, model_id: direct.id,
    };
    const switched = stateFromSessionDetail(reduced, other);
    expect(switched.contextHistory).toEqual(emptyContext());
    expect(applyAgentEvent(switched, finished).contextHistory).toEqual(emptyContext());
  });

  it('counts only a single assistant report and ignores duplicate delivery around a reload', () => {
    const meta = stepMetaPart({ model_id: chat.id });
    const start = snapshot({ model_id: chat.id, models, busy: true, running_session_id: SESSION_ID });
    const board = stateFromSnapshot({ ...start, messages: [
      { ...userMessage('question', 'inspect'), parts: [meta] },
      userMessage('q', 'inspect'), assistantMessage(MESSAGE_ID, [meta, meta]),
      { ...assistantMessage('tool', [meta]), role: 'tool' },
    ] });
    expect(totalUsage(board.turns).inputTokens).toBe(100);
    expect(applyAgentEvent(board, finished)).toBe(board);
    const live = applyAgentEvent(stateFromSnapshot({ ...start, messages: [userMessage('q', 'inspect')] }), finished);
    expect(applyAgentEvent(live, finished)).toBe(live);
    expect(totalUsage(live.turns).inputTokens).toBe(100);
  });

  it('hides IDs from unknown routes and clears stale telemetry after an unreported reply', () => {
    const suspect = 'private.example/path?key=secret';
    const history = measureStep(emptyContext(), suspect, sample, models);
    const unknown = contextDetails(history, emptyTotals(), suspect, models);
    expect(unknown).toMatchObject({ active: 'Current model', previousLabel: null, used: null });
    expect(contextDetails(history, emptyTotals(), chat.id, models).previousLabel).toBeNull();
    const incomplete = restoreContext(SESSION_ID,
      [assistantMessage('complete', [stepMetaPart()]), assistantMessage('next', [])], models);
    expect(incomplete.measurement.status).toBe('unreported');
  });

  it('does not treat missing token counts as an empty context or overflow the displayed fraction', () => {
    const unknown = measureStep(emptyContext(), chat.id,
      { input_tokens: 0, output_tokens: 0, cache_read_tokens: 0, cache_write_tokens: 0 }, models);
    expect(unknown.measurement.status).toBe('unreported');
    expect(contextDetails(unknown, emptyTotals(), chat.id, models).used).toBeNull();
    const over = measureStep(unknown, chat.id, { ...sample, input_tokens: 1234 }, models);
    expect(contextDetails(over, emptyTotals(), chat.id, models)).toMatchObject({ used: 1254, fraction: 1 });
  });
});
