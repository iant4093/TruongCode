import { checkedCapture, type DiagnosticCapture } from './diagnostics';

export const SAMPLE_MS = 250;
export const MAX_RECORDING_MS = 60_000;
export const MAX_FRAMES = MAX_RECORDING_MS / SAMPLE_MS;
export const MAX_RETRY_NOTICES = 100;

type RetryCategory = 'network' | 'rateLimit' | 'server' | 'other';
export interface RecordedRetries {
  readonly notices: readonly { readonly offsetMs: number; readonly category: RetryCategory }[];
  readonly truncated: boolean;
}

export interface DiagnosticFrame {
  readonly offsetMs: number;
  readonly capture: DiagnosticCapture;
}

type Status = 'empty' | 'recording' | 'paused' | 'stopped';
type Reason = 'interrupted' | 'limit' | 'invalid';

interface Recording {
  readonly status: Status;
  readonly frames: readonly DiagnosticFrame[];
  readonly reason?: Reason;
  /** Independent of the sampled frames and never part of a saved capture. */
  readonly retries?: RecordedRetries;
}

const empty: Recording = Object.freeze({ status: 'empty', frames: Object.freeze([]) });
type Observe = () => DiagnosticCapture;

/** Instance owned by one workbench. Only an explicit start/resume creates
 * a sampling timer. The dialog and small status bar subscribe independently
 * so a recording never drives renders of the workbench or its transcript. */
export class DiagnosticHistory {
  private state = empty;
  private listeners = new Set<() => void>();
  private timer: number | undefined;
  private generation = 0;
  private origin = 0;
  private elapsed = 0;

  snapshot = (): Recording => this.state;

  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    return () => { this.listeners.delete(listener); };
  };

  private publish(status: Status, frames: readonly DiagnosticFrame[], reason?: Reason, retries = this.state.retries) {
    this.state = status === 'empty' ? empty : Object.freeze({ status, frames, reason, retries });
    for (const listener of this.listeners) listener();
  }

  private cancel() {
    ++this.generation;
    if (this.timer !== undefined) window.clearTimeout(this.timer);
    this.timer = undefined;
    this.origin = 0;
  }

  private finish(reason?: Reason) {
    this.cancel();
    this.publish('stopped', this.state.frames, reason);
  }

  private offset() {
    return Math.min(MAX_RECORDING_MS, Math.max(this.elapsed, Math.floor(performance.now() - this.origin)));
  }

  private schedule(observe: Observe, generation: number) {
    if (generation !== this.generation) return;
    const remaining = MAX_RECORDING_MS - this.offset();
    if (!remaining) return this.finish('limit');
    this.timer = window.setTimeout(() => {
      if (generation !== this.generation) return;
      // Never reconstruct missed observations after a background suspension.
      const offset = this.offset();
      if (offset >= MAX_RECORDING_MS) return this.finish('limit');
      this.append(observe, generation, offset);
    }, Math.min(SAMPLE_MS, remaining));
  }

  private append(observe: Observe, generation: number, offsetMs: number) {
    let capture: DiagnosticCapture;
    try {
      // Revalidate and copy at the retention boundary. No native errors,
      // original objects, user identifiers or wall-clock timestamps survive.
      capture = checkedCapture(observe());
    } catch {
      if (generation === this.generation) this.finish('invalid');
      return;
    }
    if (generation !== this.generation) return;
    this.elapsed = offsetMs;
    const frame = Object.freeze({ offsetMs, capture });
    const frames = Object.freeze([...this.state.frames, frame]);
    if (frames.length >= MAX_FRAMES) {
      this.cancel();
      this.publish('stopped', frames, 'limit');
      return;
    }
    this.publish('recording', frames);
    this.schedule(observe, generation);
  }

  /** A retry can start and end between two samples. Accept only its status,
   * discard the number immediately, and keep elapsed time excluding pauses. */
  observeRetry(status: number | null) {
    if (this.state.status !== 'recording' ||
        (status !== null && (!Number.isInteger(status) || status < 100 || status > 599))) return;
    const offsetMs = this.offset();
    if (offsetMs >= MAX_RECORDING_MS) return this.finish('limit');
    this.elapsed = offsetMs;
    const category: RetryCategory = status === null ? 'network' :
      status === 429 ? 'rateLimit' : status >= 500 ? 'server' : 'other';
    const old = this.state.retries?.notices ?? [];
    const latest = Object.freeze({ offsetMs, category });
    this.publish('recording', this.state.frames, undefined, Object.freeze({
      notices: Object.freeze([latest, ...old.slice(0, MAX_RETRY_NOTICES - 1)]),
      truncated: old.length === MAX_RETRY_NOTICES,
    }));
  }

  start(observe: Observe) {
    if (this.state.status !== 'empty') return;
    this.origin = performance.now();
    this.append(observe, ++this.generation, 0);
  }

  pause(interrupted = false) {
    if (this.state.status !== 'recording') return;
    this.elapsed = this.offset();
    if (this.elapsed >= MAX_RECORDING_MS) return this.finish('limit');
    this.cancel();
    this.publish('paused', this.state.frames, interrupted ? 'interrupted' : undefined);
  }

  resume(observe: Observe) {
    if (this.state.status !== 'paused') return;
    const generation = ++this.generation;
    this.origin = performance.now() - this.elapsed;
    this.publish('recording', this.state.frames);
    this.schedule(observe, generation);
  }

  stop() {
    if (this.state.status === 'recording' || this.state.status === 'paused') this.finish();
  }

  clear() {
    this.cancel();
    this.elapsed = 0;
    if (this.state !== empty) this.publish('empty', empty.frames);
  }
}
