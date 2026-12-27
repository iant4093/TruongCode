import { describe, expect, it } from 'vitest';
import {
  CONTEXT_HISTORY_LIMIT, appendContext, contextIndex, contextReading, contextTurn, type ContextEntry,
} from '../lib/contextHistory';
import { afterCompaction, contextDetails, emptyContext, measureStep, restoreContext } from '../lib/contextUsage';
import { buildTurnsFromMessages, totalUsage } from '../lib/ledger';
import { applyAgentEvent, stateFromSnapshot } from '../lib/workbench';
import type { AgentEvent } from '../contract';
import {
  assistantMessage, compactionPart, model, snapshot, stepMetaPart, textPart, toolCallPart,
  userMessage, SESSION_ID, SESSION_ID_2,
} from './fixtures';

const direct = model({ cache_in_input: false });
const alternate = model({ id: 'second', cache_in_input: true, context_window: 8128 });
const models = [direct, alternate];
const usage = { input_tokens: 100, output_tokens: 20, cache_read_tokens: 10, cache_write_tokens: 5 };

describe('context history', () => {
  it('preserves price coverage beyond the retained chart on replay and on live updates', () => {
    const messages = Array.from({ length: CONTEXT_HISTORY_LIMIT + 1 }, (_, n) =>
      assistantMessage('price-' + n, [stepMetaPart({ cost_usd: n === 0 ? 0 : 0.00001 })]));
    const history = restoreContext(SESSION_ID,
      [messages[0], ...messages, assistantMessage('foreign', [stepMetaPart({ cost_usd: -1 })], 1, SESSION_ID_2)], models);
    const totals = totalUsage(buildTurnsFromMessages(messages));
    expect(history.entries).toHaveLength(CONTEXT_HISTORY_LIMIT);
    expect(history.entries.every(row => row.kind === 'step' && row.cost === 0.00001)).toBe(true);
    const expected = { priced: CONTEXT_HISTORY_LIMIT, unpriced: 1, bounded: true, status: 'partial', invalid: false };
    expect(contextDetails(history, totals, direct.id, models).price).toMatchObject(expected);
    let live = emptyContext();
    for (let i = 0; i < messages.length; i++) {
      live = measureStep(live, direct.id, usage, models, 'price-' + i, i === 0 ? 0 : 0.00001, undefined, i + 1);
    }
    expect(contextDetails(live, totals, direct.id, models).price).toMatchObject(expected);
    expect(restoreContext(null, messages, models, undefined, live.entries).prices).toEqual(emptyContext().prices);
    const invalid = restoreContext(SESSION_ID, [
      assistantMessage('bad', [stepMetaPart({ cost_usd: -0.00001 })]), ...messages.slice(1),
    ], models);
    expect(contextDetails(invalid, totals, direct.id, models).price.status).toBe('unavailable');
    const priced = restoreContext(SESSION_ID, [
      assistantMessage('one', [stepMetaPart()]), ...messages.slice(1),
    ], models);
    expect(contextDetails(priced, totals, direct.id, models).price).toMatchObject({ bounded: true, status: 'reported' });
  });

  it('keeps price readings when count telemetry is absent without retaining a message or model', () => {
    const none = { input_tokens: 0, output_tokens: 0, cache_read_tokens: 0, cache_write_tokens: 0 };
    expect(contextReading(none, 0, direct, 'PRIVATE', 0)).toEqual({ kind: 'unreported', cost: 0 });
    expect(contextReading(none, 0, direct, 'PRIVATE', 0.00001)).toEqual({ kind: 'unreported', cost: 0.00001 });
    expect(contextReading(none, 0, direct, 'PRIVATE', -1)).toEqual({ kind: 'unreported', cost: null });
    const invalid = measureStep(emptyContext(), direct.id, { ...usage, output_tokens: -1 }, models, 'x', 0);
    expect(invalid.measurement).toEqual({ status: 'unreported' });
  });

  it('separates each measurement from cumulative totals, summary text and another chat', () => {
    const steps = [
      userMessage('first', 'PRIVATE prompt'),
      assistantMessage('a', [textPart('PRIVATE answer'), stepMetaPart(), stepMetaPart()]),
      assistantMessage('a', [stepMetaPart()]),
      assistantMessage('other', [stepMetaPart()], 1, SESSION_ID_2),
      { ...userMessage('summary', ''), parts: [compactionPart('PRIVATE summary')] },
      assistantMessage('b', [toolCallPart('call', 'read', { path: 'PRIVATE path' }),
        stepMetaPart({ model_id: alternate.id, cost_usd: 0.055 })]),
      assistantMessage('c', [textPart('No usage available')]),
    ];
    const history = restoreContext(SESSION_ID, steps, models);
    expect(history.entries).toEqual([
      { order: 1, kind: 'step', model: direct.id, message: 'a', cache: 'separate', cost: 0.001,
        limit: direct.context_window, used: 135, input: 100, output: 20, read: 10, written: 5 },
      { order: 2, kind: 'compacted' },
      { order: 3, kind: 'step', model: alternate.id, message: 'b', cache: 'included', cost: 0.055,
        limit: 8128, used: 120, input: 100, output: 20, read: 10, written: 5 },
      { order: 4, kind: 'unreported' },
    ]);
    expect(JSON.stringify(history.entries)).not.toContain('PRIVATE');
    const turns = buildTurnsFromMessages(steps.filter((step) => step.session_id === SESSION_ID));
    expect(contextDetails(history, totalUsage(turns), alternate.id, models)).toMatchObject({
      input: 215, output: 40, total: 255, read: 20, written: 10, used: null,
    });
    expect(afterCompaction(history).entries).toHaveLength(5);
    expect(history.entries).toHaveLength(4);
  });

  it('keeps only recent numeric reports without changing lifetime counts or mutating older snapshots', () => {
    const messages = Array.from({ length: 5000 }, (_, n) => assistantMessage('a-' + n, [stepMetaPart()]));
    const history = restoreContext(SESSION_ID, messages, models);
    expect(history.entries).toHaveLength(CONTEXT_HISTORY_LIMIT);
    expect(history.entries[0].order).toBe(5001 - CONTEXT_HISTORY_LIMIT);
    expect(history.additionalInput).toBe(75000);
    const next = measureStep(history, direct.id, usage, models, 'late', 0.1);
    expect(next.entries.at(-1)).toMatchObject({ order: 5001, message: 'late' });
    expect(history.entries.at(-1)).toMatchObject({ order: 5000, message: 'a-4999' });
    expect(next.entries[0]).toBe(history.entries[1]);
    expect(JSON.stringify(next.entries).length).toBeLessThan(32768);
  });

  it('handles unavailable, ambiguous and retired limits without echoing opaque identifiers', () => {
    const retired = measureStep(emptyContext(), 'PRIVATE', usage, models, 'PRIVATE id', -1);
    expect(retired.entries[0]).toMatchObject({ model: null, message: null, limit: null, cost: null });
    expect(JSON.stringify(retired.entries)).not.toContain('PRIVATE');
    for (const catalog of [[model({ context_window: 0 })], [direct, direct], []]) {
      const record = restoreContext(SESSION_ID, [assistantMessage('a', [stepMetaPart()])], catalog);
      expect(record.entries[0]).toMatchObject({ limit: null });
      expect(measureStep(emptyContext(), direct.id, usage, catalog).entries[0]).toMatchObject({ limit: null });
    }
    for (const input_tokens of [NaN, -1, 0.5, Number.MAX_SAFE_INTEGER]) {
      expect(measureStep(emptyContext(), direct.id, { ...usage, input_tokens }, models).entries)
        .toEqual([{ order: 1, kind: 'unreported' }]);
    }
    expect(contextReading(usage, 135, direct, 'x'.repeat(4096), NaN))
      .toMatchObject({ message: null, cost: null });
  });

  it('matches live readings with reload and rejects out-of-owner and duplicate reports', () => {
    const event: AgentEvent = {
      type: 'step_finished', session_id: SESSION_ID, message_id: 'a', step: 1,
      model_id: direct.id, usage, cost_usd: 0.001,
    };
    const board = stateFromSnapshot(snapshot({ busy: true, running_session_id: SESSION_ID, models, messages: [] }));
    const live = applyAgentEvent(board, event);
    const saved = stateFromSnapshot(snapshot({
      busy: true, running_session_id: SESSION_ID, models, messages: [assistantMessage('a', [stepMetaPart()])],
    }));
    expect(live.contextHistory.entries).toEqual(saved.contextHistory.entries);
    expect(live.contextHistory.entries).toHaveLength(1);
    for (const current of [live, saved]) {
      expect(applyAgentEvent(current, event).contextHistory.entries).toHaveLength(1);
      expect(applyAgentEvent(current, { ...event, session_id: SESSION_ID_2 }).contextHistory.entries).toHaveLength(1);
    }
  });

  it('resolves a unique visible assistant or tool owner and refuses ambiguous or absent prompts', () => {
    const rows = buildTurnsFromMessages([
      userMessage('q1', 'First'), assistantMessage('a', [textPart('Reply')]),
      userMessage('q2', 'Second'), assistantMessage('b', [toolCallPart('r', 'read', {})]),
    ]);
    const entry = (message: string): ContextEntry => appendContext([], contextReading(usage, 135, direct, message))[0];
    expect(contextTurn(entry('a'), rows)).toEqual({ id: 'turn-q1', number: 1 });
    expect(contextTurn(entry('b'), rows)).toEqual({ id: 'turn-q2', number: 2 });
    expect(contextTurn(entry('a'), [rows[0], { ...rows[0], id: 'copy' }])).toBeNull();
    expect(contextTurn(entry('a'), [rows[0], { ...rows[1], id: rows[0].id }])).toBeNull();
    for (const bad of [{ request: null }, { steerPending: true }, { blocks: [] }]) {
      expect(contextTurn(entry('a'), [{ ...rows[0], ...bad }])).toBeNull();
    }
    expect(contextTurn({ kind: 'compacted', order: 3 }, rows)).toBeNull();
    expect(contextTurn(entry('other'), rows)).toBeNull();
  });

  it('keeps discrete keyboard navigation within the retained history', () => {
    for (const key of ['PageUp', 'ArrowRight', 'ArrowUp', 'End']) expect(contextIndex(key, 4, 5)).toBe(4);
    for (const key of ['PageDown', 'ArrowLeft', 'ArrowDown', 'Home']) expect(contextIndex(key, 0, 5)).toBe(0);
    expect(contextIndex('PageDown', 32, 64)).toBe(8);
    expect(contextIndex('PageUp', 8, 64)).toBe(32);
    expect(contextIndex('Enter', 2, 5)).toBeNull();
  });
});
