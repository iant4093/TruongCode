// Streaming delta coalescer: pure merge order, reducer equivalence, the
// frame/fallback scheduler contract and completed-turn referential stability.
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { AgentEvent } from '../contract';
import {
  DELTA_FLUSH_INTERVAL_MS,
  DELTA_FLUSH_FALLBACK_MS,
  DeltaCoalescer,
  applyDeltaBatch,
  coalesceDeltas,
  isDeltaEvent,
  pushCoalesced,
  type DeltaEvent,
} from '../lib/streamCoalescer';
import { applyAgentEvent, beginOptimisticTurn, initialState } from '../lib/workbench';

const SESSION = 's1';
const MESSAGE = 'm1';

function text(delta: string, messageId = MESSAGE, sessionId = SESSION): DeltaEvent {
  return { type: 'text_delta', session_id: sessionId, message_id: messageId, delta };
}

function reasoning(delta: string, messageId = MESSAGE, sessionId = SESSION): DeltaEvent {
  return { type: 'reasoning_delta', session_id: sessionId, message_id: messageId, delta };
}

const FINISHED: AgentEvent = {
  type: 'turn_finished',
  session_id: SESSION,
  steps: 1,
  reason: 'completed',
};

function manualScheduler() {
  const frames: Array<{ run: () => void; cancelled: boolean }> = [];
  const fallbacks: Array<{ run: () => void; cancelled: boolean }> = [];
  const fallbackDelays: number[] = [];
  return {
    scheduleFrame(run: () => void) {
      const entry = { run, cancelled: false };
      frames.push(entry);
      return () => {
        entry.cancelled = true;
      };
    },
    scheduleFallback(run: () => void, ms: number) {
      fallbackDelays.push(ms);
      const entry = { run, cancelled: false };
      fallbacks.push(entry);
      return () => {
        entry.cancelled = true;
      };
    },
    runFrame() {
      for (const entry of frames.splice(0)) {
        if (!entry.cancelled) entry.run();
      }
    },
    runFallback() {
      for (const entry of fallbacks.splice(0)) {
        if (!entry.cancelled) entry.run();
      }
    },
    frameCount: () => frames.filter((entry) => !entry.cancelled).length,
    fallbackCount: () => fallbacks.filter((entry) => !entry.cancelled).length,
    fallbackDelays,
  };
}

afterEach(() => {
  vi.useRealTimers();
});

describe('isDeltaEvent', () => {
  it('recognises only text and reasoning deltas as coalescable', () => {
    expect(isDeltaEvent(text('a'))).toBe(true);
    expect(isDeltaEvent(reasoning('a'))).toBe(true);
    expect(isDeltaEvent(FINISHED)).toBe(false);
    expect(isDeltaEvent({ type: 'tool_call_progress', session_id: SESSION, call_id: 'c', delta: 'x' })).toBe(false);
    expect(isDeltaEvent({ type: 'step_finished', session_id: SESSION, message_id: MESSAGE, step: 1, model_id: 'm', usage: { input_tokens: 1, output_tokens: 1, cache_read_tokens: 0, cache_write_tokens: 0 }, cost_usd: 0 })).toBe(false);
    expect(isDeltaEvent({ type: 'permission_resolved', request_id: 'r', decision: 'deny' })).toBe(false);
  });
});

describe('coalesceDeltas / pushCoalesced', () => {
  it('merges consecutive same-kind, same-session, same-message deltas in arrival order', () => {
    const events = [text('Hel'), text('lo, '), text('world')];
    expect(coalesceDeltas(events)).toEqual([text('Hello, world')]);
    expect(coalesceDeltas([])).toEqual([]);
  });

  it('keeps kind, message and session boundaries as separate ordered entries', () => {
    const events = [
      text('first '),
      text('answer'),
      reasoning('think '),
      reasoning('hard'),
      text('other message', 'm2'),
      text(' continues', 'm2'),
      text('other session', MESSAGE, 's2'),
      text(' again', MESSAGE, 's2'),
    ];
    expect(coalesceDeltas(events)).toEqual([
      text('first answer'),
      reasoning('think hard'),
      text('other message continues', 'm2'),
      text('other session again', MESSAGE, 's2'),
    ]);
  });

  it('does not merge the same message across a non-consecutive interruption', () => {
    const events = [text('A'), reasoning('B'), text('C')];
    expect(coalesceDeltas(events)).toEqual([text('A'), reasoning('B'), text('C')]);
  });

  it('is pure: never mutates the source queue or its entries', () => {
    const queue = [text('a')];
    const next = pushCoalesced(queue, text('b'));
    expect(queue).toEqual([text('a')]);
    expect(next).not.toBe(queue);
    expect(next).toEqual([text('ab')]);
    expect(queue[0]).not.toBe(next[0]);
    expect(pushCoalesced(next, reasoning('c'))).toEqual([text('ab'), reasoning('c')]);
  });
});

describe('applyDeltaBatch', () => {
  it('matches applying every original delta one by one through the reducer', () => {
    const events: DeltaEvent[] = [];
    for (let i = 0; i < 64; i += 1) {
      events.push(text(`chunk-${i};`));
    }
    for (let i = 0; i < 5; i += 1) {
      events.push(reasoning(`r${i}`));
    }
    for (let i = 0; i < 20; i += 1) {
      events.push(text(`tail-${i};`));
    }
    events.push(reasoning('second reasoning', 'm2'), text('second message', 'm2'));

    const now = 1_000;
    let sequential = initialState();
    for (const event of events) {
      sequential = applyAgentEvent(sequential, event, now);
    }
    const coalesced = coalesceDeltas(events);
    expect(coalesced.length).toBe(5);
    const batched = applyDeltaBatch(initialState(), coalesced, now);
    expect(batched).toEqual(sequential);

    const [turn] = batched.turns;
    expect(turn.blocks.map((block) => block.kind)).toEqual(['text', 'reasoning', 'text', 'reasoning', 'text']);
    expect(turn.blocks[0]?.kind === 'text' ? turn.blocks[0].text : '').toBe(
      Array.from({ length: 64 }, (_, i) => `chunk-${i};`).join(''),
    );
    expect(turn.blocks[1]?.kind === 'reasoning' ? turn.blocks[1].text : '').toBe('r0r1r2r3r4');
    expect(turn.blocks[2]?.kind === 'text' ? turn.blocks[2].text : '').toBe(
      Array.from({ length: 20 }, (_, i) => `tail-${i};`).join(''),
    );
  });

  it('keeps completed turn objects referentially stable across streamed deltas', () => {
    let state = initialState();
    state = applyAgentEvent(state, text('first answer'), 10);
    state = applyAgentEvent(state, FINISHED, 20);
    state = beginOptimisticTurn(state, 'second prompt', 25);
    const completedTurn = state.turns[0];
    const streamingTurn = state.turns[1];

    state = applyDeltaBatch(state, coalesceDeltas([text('second ', 'm2'), text('answer', 'm2')]), 30);

    expect(state.turns[0]).toBe(completedTurn);
    expect(state.turns[1]).not.toBe(streamingTurn);
    const blocks = state.turns[1]?.blocks ?? [];
    expect(blocks[blocks.length - 1]).toMatchObject({ kind: 'text', text: 'second answer' });
  });
});

describe('DeltaCoalescer', () => {
  it('buffers pushes and flushes once on the frame, merging the pending deltas', () => {
    const scheduler = manualScheduler();
    const batches: DeltaEvent[][] = [];
    const coalescer = new DeltaCoalescer({
      flush: (events) => batches.push(events),
      scheduleFrame: scheduler.scheduleFrame,
      scheduleFallback: scheduler.scheduleFallback,
      minIntervalMs: 0,
    });

    coalescer.push(text('Hel'));
    coalescer.push(text('lo, '));
    coalescer.push(text('world'));
    expect(batches).toEqual([]);
    expect(coalescer.pending).toBe(1);
    expect(scheduler.frameCount()).toBe(1);
    expect(scheduler.fallbackCount()).toBe(1);
    expect(scheduler.fallbackDelays).toEqual([DELTA_FLUSH_FALLBACK_MS]);

    scheduler.runFrame();
    expect(batches).toEqual([[text('Hello, world')]]);
    expect(coalescer.pending).toBe(0);
    expect(scheduler.frameCount()).toBe(0);
    expect(scheduler.fallbackCount()).toBe(0);
  });

  it('does not arm a second frame for pushes that arrive while a flush is pending', () => {
    const scheduler = manualScheduler();
    const batches: DeltaEvent[][] = [];
    const coalescer = new DeltaCoalescer({
      flush: (events) => batches.push(events),
      scheduleFrame: scheduler.scheduleFrame,
      scheduleFallback: scheduler.scheduleFallback,
      minIntervalMs: 0,
    });

    coalescer.push(text('a'));
    expect(scheduler.frameCount()).toBe(1);
    coalescer.push(reasoning('b'));
    coalescer.push(text('c', 'm2'));
    expect(scheduler.frameCount()).toBe(1);
    expect(scheduler.fallbackCount()).toBe(1);
    scheduler.runFrame();
    expect(batches).toEqual([[text('a'), reasoning('b'), text('c', 'm2')]]);

    // The next delta after a flush arms a fresh frame again.
    coalescer.push(text('d'));
    expect(scheduler.frameCount()).toBe(1);
    scheduler.runFrame();
    expect(batches).toHaveLength(2);
    expect(batches[1]).toEqual([text('d')]);
  });

  it('flushes via the fallback timer when animation frames are paused', () => {
    const scheduler = manualScheduler();
    const batches: DeltaEvent[][] = [];
    const coalescer = new DeltaCoalescer({
      flush: (events) => batches.push(events),
      scheduleFrame: scheduler.scheduleFrame,
      scheduleFallback: scheduler.scheduleFallback,
      maxDelayMs: 30,
    });

    coalescer.push(text('background '));
    coalescer.push(text('tab'));
    expect(scheduler.fallbackDelays).toEqual([30]);
    expect(batches).toEqual([]);

    scheduler.runFallback();
    expect(batches).toEqual([[text('background tab')]]);
    expect(scheduler.frameCount()).toBe(0);

    // The cancelled frame callback must not double-flush.
    scheduler.runFrame();
    expect(batches).toHaveLength(1);
  });

  it('flushes synchronously on demand and cancels both scheduled callbacks', () => {
    const scheduler = manualScheduler();
    const batches: DeltaEvent[][] = [];
    const coalescer = new DeltaCoalescer({
      flush: (events) => batches.push(events),
      scheduleFrame: scheduler.scheduleFrame,
      scheduleFallback: scheduler.scheduleFallback,
      minIntervalMs: 0,
    });

    coalescer.push(text('exact '));
    coalescer.push(text('order'));
    expect(coalescer.flushNow()).toBe(true);
    expect(batches).toEqual([[text('exact order')]]);
    expect(scheduler.frameCount()).toBe(0);
    expect(scheduler.fallbackCount()).toBe(0);
    expect(coalescer.flushNow()).toBe(false);

    scheduler.runFrame();
    scheduler.runFallback();
    expect(batches).toHaveLength(1);

    coalescer.push(text('later'));
    scheduler.runFrame();
    expect(batches).toHaveLength(2);
  });

  it('dispose flushes pending deltas, then ignores further pushes', () => {
    const scheduler = manualScheduler();
    const batches: DeltaEvent[][] = [];
    const coalescer = new DeltaCoalescer({
      flush: (events) => batches.push(events),
      scheduleFrame: scheduler.scheduleFrame,
      scheduleFallback: scheduler.scheduleFallback,
    });

    coalescer.push(text('final '));
    coalescer.push(text('words'));
    coalescer.dispose();
    expect(batches).toEqual([[text('final words')]]);
    expect(scheduler.frameCount()).toBe(0);
    expect(scheduler.fallbackCount()).toBe(0);

    coalescer.push(text('ignored'));
    expect(coalescer.pending).toBe(0);
    expect(scheduler.frameCount()).toBe(0);
    expect(batches).toHaveLength(1);
    coalescer.dispose();
    expect(batches).toHaveLength(1);
  });

  it('spaces frame flushes by at least the coalesce interval (default 50 ms)', () => {
    const scheduler = manualScheduler();
    const batches: DeltaEvent[][] = [];
    let clock = 1_000;
    const coalescer = new DeltaCoalescer({
      flush: (events) => batches.push(events),
      scheduleFrame: scheduler.scheduleFrame,
      scheduleFallback: scheduler.scheduleFallback,
      minIntervalMs: DELTA_FLUSH_INTERVAL_MS,
      now: () => clock,
    });

    coalescer.push(text('a'));
    scheduler.runFrame();
    expect(batches).toEqual([[text('a')]]);

    clock += 10; // too soon: the frame is skipped and re-armed
    coalescer.push(text('b'));
    scheduler.runFrame();
    expect(batches).toHaveLength(1);
    expect(scheduler.frameCount()).toBe(1);
    expect(scheduler.fallbackCount()).toBe(1);

    clock += 40; // 50 ms since the last flush: the next frame flushes
    scheduler.runFrame();
    expect(batches).toEqual([[text('a')], [text('b')]]);
    expect(scheduler.frameCount()).toBe(0);
    expect(scheduler.fallbackCount()).toBe(0);
  });

  it('still flushes via the fallback timer when spacing has not elapsed and frames pause', () => {
    const scheduler = manualScheduler();
    const batches: DeltaEvent[][] = [];
    let clock = 1_000;
    const coalescer = new DeltaCoalescer({
      flush: (events) => batches.push(events),
      scheduleFrame: scheduler.scheduleFrame,
      scheduleFallback: scheduler.scheduleFallback,
      minIntervalMs: DELTA_FLUSH_INTERVAL_MS,
      now: () => clock,
    });

    coalescer.push(text('a'));
    scheduler.runFrame();
    expect(batches).toEqual([[text('a')]]);

    clock += 10; // within the spacing window, but frames are paused
    coalescer.push(text('b'));
    scheduler.runFallback();
    expect(batches).toEqual([[text('a')], [text('b')]]);
    expect(scheduler.frameCount()).toBe(0);
    expect(scheduler.fallbackCount()).toBe(0);
  });

  it('flushes on the default ~16ms frame, then holds the 50ms fallback spacing', () => {
    vi.useFakeTimers();
    const batches: DeltaEvent[][] = [];
    const coalescer = new DeltaCoalescer({ flush: (events) => batches.push(events) });

    coalescer.push(text('a'));
    coalescer.push(text('b'));
    vi.advanceTimersByTime(15);
    expect(batches).toEqual([]);
    vi.advanceTimersByTime(1);
    expect(batches).toEqual([[text('ab')]]);

    // The next delta arrives immediately: the next frame is too soon, so the
    // fallback timer delivers it once the ~50 ms window elapses.
    coalescer.push(text('c'));
    vi.advanceTimersByTime(16);
    expect(batches).toHaveLength(1);
    vi.advanceTimersByTime(34);
    expect(batches).toEqual([[text('ab')], [text('c')]]);

    vi.advanceTimersByTime(200);
    expect(batches).toHaveLength(2);
    coalescer.dispose();
  });
});

describe('hidden stream delivery', () => {
  it('keeps ordered deltas across visibility changes without waking a hidden document', () => {
    const scheduler = manualScheduler();
    const batches: DeltaEvent[][] = [];
    const queue = new DeltaCoalescer({ ...scheduler, flush: (events) => batches.push(events) });
    queue.push(text('first'));
    queue.setHidden(true);
    queue.push(text(' 🎯'));
    queue.push(reasoning('details'));
    queue.push(text('from another session', MESSAGE, 'other'));
    queue.push(text('tail'));
    scheduler.runFrame();
    scheduler.runFallback();
    expect(scheduler.frameCount() + scheduler.fallbackCount()).toBe(0);
    expect(batches).toEqual([]);
    queue.setHidden(false);
    queue.setHidden(false);
    expect(batches).toEqual([[
      text('first 🎯'), reasoning('details'), text('from another session', MESSAGE, 'other'), text('tail'),
    ]]);
    queue.push(text('next'));
    expect(scheduler.frameCount()).toBe(1);
    scheduler.runFallback();
    expect(batches[1]).toEqual([text('next')]);
  });

  it('flushes at every explicit boundary while still hidden and drains once on disposal', () => {
    const scheduler = manualScheduler();
    const batches: DeltaEvent[][] = [];
    const queue = new DeltaCoalescer({
      ...scheduler, hidden: true,
      flush: (events) => {
        batches.push(events);
        if (events[0].delta === 'last') queue.push(text('ignored while disposing'));
      },
    });
    for (const event of [text('one'), reasoning('two'), text('three')]) {
      queue.push(event);
      expect(queue.flushNow()).toBe(true);
      expect(queue.flushNow()).toBe(false);
    }
    queue.push(text('last'));
    queue.dispose();
    queue.setHidden(false);
    queue.dispose();
    expect(queue.pending).toBe(0);
    expect(batches).toEqual([[text('one')], [reasoning('two')], [text('three')], [text('last')]]);
    expect(scheduler.fallbackDelays).toEqual([]);
  });

  it('bounds alternating groups, oversized UTF-16 deltas, and many tiny pieces without dropping text', () => {
    const scheduler = manualScheduler();
    const batches: DeltaEvent[][] = [];
    const queue = new DeltaCoalescer({ ...scheduler, hidden: true, flush: (events) => batches.push(events) });
    const mixed = Array.from({ length: 256 }, (_, index) => index % 2 ? text('T') : reasoning('R'));
    for (const event of mixed) queue.push(event);
    expect(batches).toEqual([mixed]);
    const large = '🍐'.repeat(128 * 1024);
    queue.push(text(large));
    expect(batches[1]).toEqual([text(large)]);
    for (let i = 0; i < 4096; i++) queue.push(text('x'));
    expect(batches[2]).toEqual([text('x'.repeat(4096))]);
    queue.push(text('\ud83c'));
    queue.push(text('\udf50'));
    expect(batches).toHaveLength(3);
    queue.setHidden(false);
    expect(batches[3]).toEqual([text('🍐')]);
    expect(scheduler.fallbackDelays).toEqual([]);
  });

  it('does not let an already queued frame or timer flush a newer batch after restoration', () => {
    const callbacks: Array<() => void> = [];
    const schedule = (run: () => void) => { callbacks.push(run); return () => {}; };
    const flush = vi.fn();
    const queue = new DeltaCoalescer({ scheduleFrame: schedule, scheduleFallback: schedule, flush });
    queue.push(text('before'));
    queue.setHidden(true);
    queue.push(text(' hidden'));
    callbacks[0]();
    expect(flush).not.toHaveBeenCalled();
    queue.setHidden(false);
    queue.push(text('after'));
    callbacks[0]();
    callbacks[1]();
    expect(flush).toHaveBeenCalledExactlyOnceWith([text('before hidden')]);
    expect(queue.pending).toBe(1);
    callbacks[3]();
    expect(flush).toHaveBeenLastCalledWith([text('after')]);
  });
});
