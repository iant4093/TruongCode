// Streaming delta coalescer: batches consecutive `text_delta` / `reasoning_delta`
// events so a fast token stream produces at most one React state update per
// animation frame, with a ~50 ms floor between updates and a timer fallback
// when animation frames are paused in a hidden/background tab.
//
// Ordering contract:
//  * Arrival order is preserved. Consecutive deltas are merged only when they
//    target the same kind + session + message — the exact condition the
//    workbench reducer uses to append to the trailing block.
//  * Any non-delta event, explicit user action or unmount calls `flushNow()`
//    synchronously first, so tool/turn/permission events always observe every
//    delta that preceded them and `turn_finished` is never delayed.
//
// The scheduler and clock are injectable so Vitest can drive frames/timers
// deterministically.

import type { AgentEvent } from '../contract';
import { applyAgentEvent, type WorkbenchState } from './workbench';

export type DeltaEvent = Extract<AgentEvent, { type: 'text_delta' | 'reasoning_delta' }>;

/** Whether an agent event is a coalescable streaming prose delta. */
export function isDeltaEvent(event: AgentEvent): event is DeltaEvent {
  return event.type === 'text_delta' || event.type === 'reasoning_delta';
}

function canMergeDeltas(left: DeltaEvent, right: DeltaEvent): boolean {
  return (
    left.type === right.type &&
    left.session_id === right.session_id &&
    left.message_id === right.message_id
  );
}

/**
 * Append one delta to a pending batch. Consecutive deltas for the same kind,
 * session and message are concatenated; any other delta starts a new entry so
 * the flush order matches the original event stream exactly.
 */
export function pushCoalesced(queue: readonly DeltaEvent[], event: DeltaEvent): DeltaEvent[] {
  const last = queue[queue.length - 1];
  if (last !== undefined && canMergeDeltas(last, event)) {
    const next = queue.slice();
    next[next.length - 1] = { ...last, delta: last.delta + event.delta };
    return next;
  }
  return [...queue, event];
}

/** Fold an arrival-ordered list of deltas into merge groups (pure). */
export function coalesceDeltas(events: readonly DeltaEvent[]): DeltaEvent[] {
  let queue: DeltaEvent[] = [];
  for (const event of events) {
    queue = pushCoalesced(queue, event);
  }
  return queue;
}

/**
 * Apply a batch through the same reducer used for single events. Coalesced
 * deltas are guaranteed to produce the same final WorkbenchState as applying
 * every original delta one by one.
 */
export function applyDeltaBatch(
  state: WorkbenchState,
  events: readonly DeltaEvent[],
  now: number = Date.now(),
): WorkbenchState {
  let next = state;
  for (const event of events) {
    next = applyAgentEvent(next, event, now);
  }
  return next;
}

/**
 * Minimum spacing between frame flushes: ~50 ms (about three 60 Hz frames).
 * Updates stay visually progressive while cutting React commits and layout to
 * ~20/s on a fast token stream instead of one per delta.
 */
export const DELTA_FLUSH_INTERVAL_MS = 50;

/**
 * Maximum time a delta waits before the fallback timer flushes it. Covers
 * hidden tabs where `requestAnimationFrame` is paused (and slow frames where
 * the 50 ms spacing has not been reached yet).
 */
export const DELTA_FLUSH_FALLBACK_MS = 50;

export interface DeltaCoalescerOptions {
  /** Apply a non-empty batch of coalesced deltas to application state. */
  flush: (events: DeltaEvent[]) => void;
  /** One animation-frame delay; returns a cancel function. Defaults to rAF. */
  scheduleFrame?: (run: () => void) => () => void;
  /** Fallback timer; returns a cancel function. Defaults to setTimeout(maxDelayMs). */
  scheduleFallback?: (run: () => void, ms: number) => () => void;
  /** Max wait for the fallback timer in ms (default 50). */
  maxDelayMs?: number;
  /** Minimum spacing between scheduled flushes (default 50 ms; 0 = every frame). */
  minIntervalMs?: number;
  /** Clock used for spacing (default Date.now). */
  now?: () => number;
}

function scheduleAnimationFrame(run: () => void): () => void {
  if (typeof requestAnimationFrame === 'function') {
    const handle = requestAnimationFrame(() => run());
    return () => cancelAnimationFrame(handle);
  }
  // Non-DOM environment (tests / SSR): emulate one ~16 ms frame with a timer.
  const handle = setTimeout(run, 16);
  return () => clearTimeout(handle);
}

function scheduleTimer(run: () => void, ms: number): () => void {
  const handle = setTimeout(run, ms);
  return () => clearTimeout(handle);
}

/**
 * Buffers deltas and schedules a flush on the next animation frame.
 *
 * The first pending delta arms a frame callback and a `maxDelayMs` fallback
 * timer. The frame flushes as soon as at least `minIntervalMs` has passed since
 * the previous flush (so a 60 Hz display updates ~20×/s rather than 60×/s);
 * otherwise it skips that frame and waits for the next one. The fallback timer
 * flushes regardless when frames are paused, and every flush cancels the other
 * pending callback. Pushes that arrive while a flush is armed only extend the
 * pending batch.
 */
export class DeltaCoalescer {
  private readonly flush: (events: DeltaEvent[]) => void;
  private readonly scheduleFrame: (run: () => void) => () => void;
  private readonly scheduleFallback: (run: () => void, ms: number) => () => void;
  private readonly maxDelayMs: number;
  private readonly minIntervalMs: number;
  private readonly now: () => number;
  private queue: DeltaEvent[] = [];
  private cancelFrame: (() => void) | null = null;
  private cancelFallback: (() => void) | null = null;
  private lastFlushAt = Number.NEGATIVE_INFINITY;
  private disposed = false;

  constructor(options: DeltaCoalescerOptions) {
    this.flush = options.flush;
    this.scheduleFrame = options.scheduleFrame ?? scheduleAnimationFrame;
    this.scheduleFallback = options.scheduleFallback ?? scheduleTimer;
    this.maxDelayMs = options.maxDelayMs ?? DELTA_FLUSH_FALLBACK_MS;
    this.minIntervalMs = options.minIntervalMs ?? DELTA_FLUSH_INTERVAL_MS;
    this.now = options.now ?? Date.now;
  }

  /** Number of coalesced events currently buffered (tests / diagnostics). */
  get pending(): number {
    return this.queue.length;
  }

  /** Buffer a delta and arm the frame + fallback flush for the first pending one. */
  push(event: DeltaEvent): void {
    if (this.disposed) return;
    this.queue = pushCoalesced(this.queue, event);
    if (this.cancelFrame === null && this.cancelFallback === null) {
      this.schedule();
    }
  }

  /** Flush everything buffered now, cancelling any scheduled flush. */
  flushNow(): boolean {
    this.cancelScheduled();
    if (this.queue.length === 0) {
      return false;
    }
    const batch = this.queue;
    this.queue = [];
    this.lastFlushAt = this.now();
    this.flush(batch);
    return true;
  }

  /** Flush pending deltas and stop accepting work (component unmount). */
  dispose(): void {
    if (this.disposed) {
      return;
    }
    this.flushNow();
    this.disposed = true;
  }

  private schedule(): void {
    const frameRun = () => {
      this.cancelFrame = null;
      if (this.queue.length === 0) {
        this.cancelScheduled();
        return;
      }
      if (this.now() - this.lastFlushAt < this.minIntervalMs) {
        // Too soon after the previous flush: skip this frame. The fallback
        // timer (default 50 ms) stays armed, so a paused rAF still flushes.
        this.cancelFrame = this.scheduleFrame(frameRun);
        return;
      }
      this.flushNow();
    };
    const fallbackRun = () => {
      this.cancelFallback = null;
      this.flushNow();
    };
    this.cancelFrame = this.scheduleFrame(frameRun);
    this.cancelFallback = this.scheduleFallback(fallbackRun, this.maxDelayMs);
  }

  private cancelScheduled(): void {
    if (this.cancelFrame !== null) {
      const cancel = this.cancelFrame;
      this.cancelFrame = null;
      cancel();
    }
    if (this.cancelFallback !== null) {
      const cancel = this.cancelFallback;
      this.cancelFallback = null;
      cancel();
    }
  }
}
