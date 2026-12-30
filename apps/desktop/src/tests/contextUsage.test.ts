import { describe, expect, it } from 'vitest';
import { afterCompaction, contextDetails, emptyContext, measureStep, restoreContext } from '../lib/contextUsage';
import { CONTEXT_HISTORY_LIMIT } from '../lib/contextHistory';
import { emptyTotals, totalUsage } from '../lib/ledger';
import { applyAgentEvent, stateFromSessionDetail, stateFromSnapshot } from '../lib/workbench';
import type { AgentEvent, SessionDetail } from '../contract';
import { assistantMessage, compactionPart, model, session, snapshot, stepMetaPart, userMessage,
  SESSION_ID, SESSION_ID_2, MESSAGE_ID } from './fixtures';

const direct = model({ cache_in_input: false });
const chat = model({ id: 'chat', provider: 'example', context_window: 1000, cache_in_input: true });
const models = [direct, chat];
const sample = { input_tokens: 100, output_tokens: 20, cache_read_tokens: 10, cache_write_tokens: 5 };
const noCounts = { input_tokens: 0, output_tokens: 0, cache_read_tokens: 0, cache_write_tokens: 0 };
const policy = { model_id: chat.id, working_window: 800, trigger_tokens: 640 };
const finished: AgentEvent = { type: 'step_finished', session_id: SESSION_ID,
  message_id: MESSAGE_ID, step: 1, model_id: chat.id, cost_usd: 0.02, usage: sample };

describe('last reported context and session totals', () => {
  it('separates current catalog limits from previous steps after a route or profile change', () => {
    const first = { ...direct, context_window: 400_000, max_input: 272_000, max_output: 128_000 };
    const second = { ...chat, context_window: 128_000, max_input: 96_000, max_output: 32_000 };
    const history = measureStep(emptyContext(), first.id, sample, [first, second]);
    const details = contextDetails(history, emptyTotals(), second.id, [first, second]);
    expect(details).toMatchObject({ limit: 128_000, used: null, changed: true,
      limits: { input: 96_000, output: 32_000 } });
    expect(history.entries[0]).toMatchObject({ limit: 400_000, used: 135,
      limits: { input: 272_000, output: 128_000 } });
    const replacement = { ...second, id: first.id };
    expect(contextDetails(history, emptyTotals(), first.id, [replacement]).limits)
      .toEqual({ input: 96_000, output: 32_000 });
    expect(contextDetails(history, emptyTotals(), first.id, [first, replacement]).limits).toBeUndefined();
    expect(contextDetails(history, emptyTotals(), first.id, [direct]).limits).toBeUndefined();
  });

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

  it('never attributes a foreign saved step to the displayed chat', () => {
    const board = stateFromSnapshot(snapshot({ model_id: chat.id, models, messages: [
      userMessage('q', 'hello'), assistantMessage('mine', [stepMetaPart({ model_id: chat.id, cost_usd: 0 })]),
      assistantMessage('other', [stepMetaPart({ model_id: chat.id, cost_usd: 10 })], 20, SESSION_ID_2),
    ] }));
    const details = contextDetails(board.contextHistory, totalUsage(board.turns), chat.id, models);
    expect(details).toMatchObject({ total: 120, cost: 0, price: { status: 'unpriced', unpriced: 1 } });
    const next = stateFromSessionDetail(board, {
      session: session({ id: SESSION_ID_2 }), agent: 'build', mode: 'build', model_id: chat.id, busy: false,
      reasoning_effort: null, reasoning_variants: [], running_session_id: null,
      messages: [
        assistantMessage('same-id', [stepMetaPart({ model_id: chat.id, cost_usd: 0 })]),
        assistantMessage('same-id', [stepMetaPart({ model_id: chat.id, cost_usd: 0.25 })], 1, SESSION_ID_2),
      ],
    });
    expect(contextDetails(next.contextHistory, totalUsage(next.turns), chat.id, models)).toMatchObject({
      total: 120, cost: 0.25, price: { status: 'reported', unpriced: 0 },
    });
    const blank = stateFromSnapshot(snapshot({
      model_id: chat.id, models, session: null, messages: [assistantMessage('old', [stepMetaPart()])],
    }));
    expect(contextDetails(blank.contextHistory, totalUsage(blank.turns), chat.id, models)).toMatchObject({
      total: 0, cost: 0, price: { status: 'empty' },
    });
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

  it('does not count a repeated live report after receiving another step', () => {
    const board = stateFromSnapshot(snapshot({
      model_id: chat.id, models, busy: true, running_session_id: SESSION_ID, messages: [userMessage('q', 'inspect')],
    }));
    const first = applyAgentEvent(board, finished);
    const second = applyAgentEvent(first, { ...finished, message_id: 'second', step: 2 });
    const duplicate = applyAgentEvent(second, finished);
    expect(totalUsage(duplicate.turns)).toEqual(totalUsage(second.turns));
    expect(duplicate.contextHistory).toBe(second.contextHistory);
    expect(duplicate.contextHistory.prices).toEqual({ priced: 2, unpriced: 0, missing: 0, invalid: false });

    // Some hosts reuse the same message ID on separate steps. Repeating
    // the number on a different message is also a distinct receipt.
    const third = applyAgentEvent(second, { ...finished, step: 2, cost_usd: 0 });
    expect(third.contextHistory.prices).toMatchObject({ priced: 2, unpriced: 1 });
    const other = applyAgentEvent(third, { ...finished, session_id: SESSION_ID_2, cost_usd: 0 });
    expect(other.contextHistory).toBe(third.contextHistory);
    const newBoard = stateFromSnapshot(snapshot({
      model_id: chat.id, models, busy: true, running_session_id: SESSION_ID_2,
      session: session({ id: SESSION_ID_2 }), messages: [],
    }));
    const fresh = applyAgentEvent(newBoard, { ...finished, session_id: SESSION_ID_2, cost_usd: 0 });
    expect(fresh.contextHistory.prices).toMatchObject({ priced: 0, unpriced: 1 });
  });

  it('keeps paid steps without counts distinct from missing prices and rejects a delayed duplicate', () => {
    const initial = stateFromSnapshot(snapshot({ model_id: chat.id, models, busy: true,
      running_session_id: SESSION_ID, messages: [userMessage('q', 'Inspect')] }));
    const noTokens = { ...finished, usage: noCounts, cost_usd: 0.25 };
    const paid = applyAgentEvent(initial, noTokens);
    expect(contextDetails(paid.contextHistory, totalUsage(paid.turns), chat.id, models)).toMatchObject({
      used: null, total: 0, counts: { missing: 1 }, cost: 0.25, price: { status: 'reported' },
    });
    const measured = applyAgentEvent(paid, { ...finished, message_id: 'next', step: 2, cost_usd: 0.125 });
    const repeated = applyAgentEvent(measured, noTokens);
    expect(repeated).toBe(measured);
    const details = contextDetails(repeated.contextHistory, totalUsage(repeated.turns), chat.id, models);
    expect(details).toMatchObject({
      total: 120, used: 120, counts: { missing: 1 }, cost: 0.375, price: { priced: 2, status: 'reported' },
    });
    expect(repeated.contextHistory.entries[0]).toEqual({ kind: 'unreported', order: 1, cost: 0.25 });
    const distinct = applyAgentEvent(measured, { ...noTokens, step: 3 });
    expect(distinct.contextHistory.counts.missing).toBe(2);
    expect(distinct.contextHistory.prices.priced).toBe(3);
  });

  it('preserves missing and ambiguous count coverage on reload and beyond the chart while respecting ownership', () => {
    const measures = Array.from({ length: CONTEXT_HISTORY_LIMIT }, (_, i) =>
      assistantMessage('reply-' + i, [stepMetaPart({ model_id: chat.id })]));
    const rows = [
      assistantMessage('missing', []), assistantMessage('missing', []),
      assistantMessage('recovered', []), assistantMessage('recovered', [stepMetaPart()]),
      assistantMessage('absent', [stepMetaPart(noCounts)]),
      assistantMessage('old', [stepMetaPart({ model_id: 'retired' })]),
      assistantMessage('foreign', [], 1, SESSION_ID_2), ...measures,
    ];
    const restored = restoreContext(SESSION_ID, rows, models);
    expect(restored.entries).toHaveLength(CONTEXT_HISTORY_LIMIT);
    expect(restored.entries.every(e => e.kind === 'step' && e.model === chat.id)).toBe(true);
    expect(restored.counts).toEqual({ missing: 2, ambiguousCache: true });
    expect(restored.prices.missing).toBe(1);
    expect(afterCompaction(restored).counts).toEqual(restored.counts);
    expect(restoreContext(SESSION_ID_2, measures, models).counts).toEqual(emptyContext().counts);
  });

  it('keeps inclusive, disjoint, cache-only and ambiguous routes consistent between live and restored views', () => {
    for (const catalog of [[direct, { ...chat, id: direct.id }], [{ ...chat, id: direct.id }, direct],
      [model({ cache_in_input: undefined })], []]) {
      const live = measureStep(emptyContext(), direct.id, sample, catalog, 'a', 0.125);
      const restored = restoreContext(SESSION_ID, [assistantMessage('a', [stepMetaPart({ cost_usd: 0.125 })])], catalog);
      expect(live.entries).toEqual(restored.entries);
      expect(live.additionalInput).toBe(0);
      expect(live.counts).toEqual({ missing: 0, ambiguousCache: true });
      expect(contextDetails(live, emptyTotals(), direct.id, catalog).used).toBeNull();
      expect(measureStep(emptyContext(), direct.id, { ...sample, input_tokens: 0 }, catalog))
        .toMatchObject({ additionalInput: 15, counts: { missing: 0, ambiguousCache: false } });
    }
    for (const route of models) {
      const live = measureStep(emptyContext(), route.id, sample, models, 'a');
      expect(live.counts).toEqual(emptyContext().counts);
      expect(live.additionalInput).toBe(route.cache_in_input ? 0 : 15);
    }
  });

  it('distinguishes no activity, tokens without a cost, zero price and missing reports', () => {
    const blank = emptyContext();
    const price = (history: typeof blank, costUsd = 0) =>
      contextDetails(history, { ...emptyTotals(), costUsd }, chat.id, models).price;
    expect(price(blank).status).toBe('empty');
    expect(contextDetails(blank, { ...emptyTotals(), inputTokens: 2 }, chat.id, models).price.status).toBe('unavailable');
    const unknown = measureStep(blank, chat.id, sample, models, 'one', 0);
    expect(price(unknown)).toMatchObject({ unpriced: 1, priced: 0, status: 'unpriced' });
    expect(price(afterCompaction(unknown))).toEqual(price(unknown));
    const tiny = measureStep(unknown, chat.id, sample, models, 'two', Number.MIN_VALUE);
    expect(price(tiny, Number.MIN_VALUE)).toMatchObject({ status: 'partial', priced: 1, unpriced: 1 });
    expect(price(tiny).status).toBe('unavailable');
    const missing = restoreContext(SESSION_ID, [assistantMessage('a', []), assistantMessage('a', [])], models);
    expect(price(missing)).toMatchObject({ status: 'unavailable', missing: 1 });
    expect(price(measureStep(missing, chat.id, sample, models, 'b', 0.01), 0.01).status).toBe('partial');
    const recovered = restoreContext(SESSION_ID,
      [assistantMessage('a', []), assistantMessage('a', [stepMetaPart()])], models);
    expect(price(recovered, 0.001)).toMatchObject({ status: 'reported', missing: 0, priced: 1 });
    expect(price(blank).status).toBe('empty');
  });

  it.each([-0.05, NaN, Infinity])('never turns a malformed price (%s) into an observed estimate', amount => {
    const history = measureStep(emptyContext(), chat.id, sample, models, 'x', amount);
    const later = measureStep(history, chat.id, sample, models, 'y', 0.5);
    const details = contextDetails(later, { ...emptyTotals(), costUsd: 0.45 }, chat.id, models);
    expect(details.price).toMatchObject({ invalid: true, status: 'unavailable', priced: 1, unpriced: 0 });
    expect(contextDetails(emptyContext(), { ...emptyTotals(), costUsd: amount }, chat.id, models).price.status)
      .toBe('unavailable');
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
