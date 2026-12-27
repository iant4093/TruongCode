import { expect, it } from 'vitest';
import type { AgentEvent } from '../contract';
import { CONTEXT_VISIBLE_STEPS } from '../lib/contextHistory';
import { totalUsage, turnFeed } from '../lib/ledger';
import { parsePreferences } from '../lib/preferences';
import { cacheHit, recordTokens, visibleTokens } from '../lib/turnTokens';
import { COMPACT, presentTimeline } from '../lib/timelineDetail';
import { applyAgentEvent, stateFromSessionDetail, stateFromSnapshot } from '../lib/workbench';
import {
  SESSION_ID, SESSION_ID_2, assistantMessage, compactionPart, imagePart, model, session,
  snapshot, stepMetaPart, textPart, toolCallPart, toolMessage, toolResultPart, userMessage,
} from './fixtures';

const local = model({ id: 'local', cache_in_input: false });
const included = model({ id: 'integrated', cache_in_input: true });
const models = [local, included];
const sample = { input_tokens: 100, output_tokens: 20, cache_read_tokens: 10, cache_write_tokens: 5 };
const finish = (step: number, message_id: string, name = local.id): AgentEvent => ({
  type: 'step_finished', session_id: SESSION_ID, step, message_id, model_id: name, usage: sample, cost_usd: 0,
});
const request = userMessage('q', 'Inspect the results');
const report = assistantMessage('r', [textPart('Here'), stepMetaPart({ model_id: local.id })]);
const busy = { models, busy: true, running_session_id: SESSION_ID };

it('keeps the local display setting off unless explicitly selected', () => {
  for (const turnTokens of [true, 'verbose', 'summary ', {}, 1, undefined, null]) {
    expect(parsePreferences({ turnTokens }).turnTokens).toBe('off');
  }
  for (const turnTokens of ['off', 'summary', 'detailed']) {
    expect(parsePreferences({ turnTokens }).turnTokens).toBe(turnTokens);
  }
});

it('normalizes mixed cache policies before summing each prompt, including attachment-only prompts', () => {
  const message = assistantMessage('next', [stepMetaPart({ model_id: included.id }), stepMetaPart(), textPart('Done')]);
  const { turns } = stateFromSnapshot(snapshot({ models, messages: [
    request, report, message, message, { ...userMessage('image', ''), parts: [imagePart()] },
    assistantMessage('final', [textPart('Photo'), stepMetaPart({ model_id: local.id, output_tokens: 0 })]),
  ] }));
  expect(turns[0].tokens).toEqual({
    count: 2, partial: false, input: 215, output: 40, cached: 20,
    steps: [{ input: 115, output: 20, cached: 10, source: 0 }, { input: 100, output: 20, cached: 10, source: 1 }],
  });
  expect(cacheHit(turns[0].tokens!)).toBe('9.3%');
  expect(turns[1].tokens).toMatchObject({ input: 115, output: 0, cached: 10, count: 1 });
  expect(totalUsage(turns)).toMatchObject({ inputTokens: 300, outputTokens: 40, cacheWriteTokens: 15 });
});

it('omits unmeasured steps and never guesses a hit ratio for unknown or contradictory counts', () => {
  const unknown = '<untrusted>';
  const { turns } = stateFromSnapshot(snapshot({ models: [...models, local], messages: [
    request, report, assistantMessage('b', [textPart('B'), stepMetaPart({ model_id: unknown })]),
    assistantMessage('c', [textPart('C'), stepMetaPart({ model_id: included.id, input_tokens: 1 })]),
    assistantMessage('d', [textPart('No usage')]),
    assistantMessage('e', [textPart('E'), stepMetaPart({ input_tokens: 0, output_tokens: 0, cache_read_tokens: 0, cache_write_tokens: 0 })]),
    assistantMessage('f', [textPart('F'), stepMetaPart({ input_tokens: 0, cache_read_tokens: 20 })]),
  ] }));
  const tokens = turns[0].tokens!;
  expect(tokens).toMatchObject({ count: 4, input: null, output: 80, cached: null, partial: true });
  expect(tokens.steps[2]).toMatchObject({ input: 1, cached: null, output: 20 });
  expect(tokens.steps.map(cacheHit)).toEqual(['—', '—', '—', '80.0%']);
  expect(cacheHit(tokens)).toBe('—');
  expect(JSON.stringify(tokens)).not.toContain(unknown);
  for (const invalid of [NaN, Infinity, 0.02, -1, 2 ** 32, '10', null]) {
    expect(recordTokens(undefined, { ...sample, output_tokens: invalid as number }, false, 0)).toMatchObject({
      count: 0, partial: true, steps: [],
    });
  }
  expect(cacheHit({ input: 0, cached: 0, output: 7 })).toBe('—');
  expect([0, 1, 9999, 10000].map(cached => cacheHit({ input: 10000, output: 0, cached })))
    .toEqual(['0.0%', '<0.1%', '>99.9%', '100.0%']);
});

it('counts each exact step once across live steering, cancellation, compaction and a fresh reload', () => {
  let board = stateFromSnapshot(snapshot({ ...busy, messages: [request] }));
  const reply = (message_id: string): AgentEvent => ({
    type: 'text_delta', session_id: SESSION_ID, message_id, delta: 'Answer',
  });
  board = applyAgentEvent(board, reply('a'));
  board = applyAgentEvent(board, finish(1, 'a'));
  board = applyAgentEvent(board, finish(1, 'a'));
  board = applyAgentEvent(board, { type: 'steer_injected', session_id: SESSION_ID, message_id: 'next', text: 'One more' });
  board = applyAgentEvent(board, { type: 'context_compacted', session_id: SESSION_ID,
    compacted_up_to_message_id: 'a', summary: 'compressed' });
  board = applyAgentEvent(board, reply('b'));
  board = applyAgentEvent(board, finish(2, 'b', included.id));
  board = applyAgentEvent(board, finish(1, 'a'));
  board = applyAgentEvent(board, { type: 'turn_finished', session_id: SESSION_ID, reason: 'cancelled', steps: 3 });
  expect(board.turns.map(turn => [turn.status, turn.tokens?.input, turn.tokens?.count])).toEqual([
    ['cancelled', 115, 1], ['cancelled', 100, 1],
  ]);
  const loaded = stateFromSnapshot(snapshot({ ...busy, messages: [
    request, assistantMessage('a', [textPart('Answer'), stepMetaPart({ model_id: local.id })]), userMessage('next', 'One more'),
    assistantMessage('summary', [stepMetaPart(), compactionPart('compressed')]),
    assistantMessage('b', [textPart('Answer'), stepMetaPart({ model_id: included.id })]),
  ] }));
  expect(loaded.turns.map(turn => turn.tokens)).toEqual(board.turns.map(turn => turn.tokens));
  expect(applyAgentEvent(loaded, finish(2, 'b'))).toBe(loaded);
});

it('drops report, foreign and user-supplied usage and replaces the projection when switching sessions', () => {
  const shell = '<background-result shell_id="sh_0123aabc" status="exited" exit_code="0">\nprivate\n</background-result>';
  const previous = stateFromSnapshot(snapshot({ models, messages: [
    { ...request, parts: [textPart(request.id), stepMetaPart()] }, report, toolMessage('tool', [stepMetaPart()]),
    assistantMessage('other', [stepMetaPart()], 3, SESSION_ID_2),
    userMessage('system', shell), assistantMessage('auto', [stepMetaPart()]),
    userMessage('other-request', 'foreign', 4, SESSION_ID_2), assistantMessage('wrong-owner', [stepMetaPart()]),
  ] }));
  expect(previous.turns[1].request?.report).toBeDefined();
  expect(previous.turns.map(turn => turn.tokens?.count)).toEqual([1, undefined, undefined]);
  const current = stateFromSessionDetail(previous, {
    session: session({ id: SESSION_ID_2 }), model_id: included.id, mode: 'build', agent: 'build', busy: false,
    reasoning_effort: null, reasoning_variants: [], running_session_id: null,
    messages: [userMessage('q', 'new', 5, SESSION_ID_2),
      assistantMessage('r', [textPart('New'), stepMetaPart({ model_id: included.id })], 6, SESSION_ID_2), report],
  });
  expect(current.turns.map(turn => turn.tokens?.input)).toEqual([100]);
});

it('shows collapsed tool steps but never invents receipts from hidden tools, unmatched metadata or reports', () => {
  const meta = stepMetaPart({ model_id: included.id });
  const { turns: [turn] } = stateFromSnapshot(snapshot({ models, messages: [
    request, assistantMessage('read', [toolCallPart('call', 'read', { path: 'private' }), meta]),
    toolMessage('answer', [toolResultPart('call', 'read', 'sensitive output')]),
    assistantMessage('todo', [toolCallPart('plan', 'todowrite', {}), meta]),
    toolMessage('answer2', [toolResultPart('plan', 'todowrite', 'internal notes')]),
    assistantMessage('orphan', [meta]), report,
  ] }));
  const project = (hidden: boolean, reveal = false) => visibleTokens(turn, presentTimeline(
    turn, turnFeed(turn), { ...COMPACT, timelineTools: hidden ? 'hidden' : 'grouped' },
    null, undefined, reveal, false,
  ).items);
  expect(project(false)).toMatchObject({ count: 2, input: 215, partial: true });
  expect(project(true)).toMatchObject({ count: 1, input: 115, partial: true });
  expect(project(true, true)).toEqual(project(false));
  expect(visibleTokens(turn, [])).toBeUndefined();
  expect(JSON.stringify(project(false))).not.toMatch(/sensitive|private|internal|read|todo/);
});

it('keeps a bounded numeric tail without losing cumulative reported counts past the context window', () => {
  const { turns } = stateFromSnapshot(snapshot({ models, messages: [request, ...Array.from({ length: 200 }, (_, i) =>
    assistantMessage('response-' + i, [textPart('Answer'), stepMetaPart({ model_id: included.id, input_tokens: 100 + i })]))] }));
  const tokens = turns[0].tokens!;
  expect(tokens).toMatchObject({ count: 200, input: 39_900, output: 4000, cached: 2000, partial: false });
  expect(tokens.steps).toHaveLength(CONTEXT_VISIBLE_STEPS);
  expect(tokens.steps[0].input).toBe(300 - CONTEXT_VISIBLE_STEPS);
  expect(tokens.steps.at(-1)?.input).toBe(299);
  expect(JSON.stringify(tokens)).not.toMatch(/response-|integrated|Inspect/);
});
