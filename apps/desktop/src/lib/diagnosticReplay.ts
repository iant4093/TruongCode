import { MAX_FRAMES, MAX_RECORDING_MS, type DiagnosticFrame } from './diagnosticHistory';
import { checkedCapture } from './diagnostics';

const FORMAT = 'truongcode.replay.v1';

function invalid(): never {
  throw new Error('Invalid replay file.');
}

function member(value: object, key: string) {
  const field = Object.getOwnPropertyDescriptor(value, key);
  if (!field?.enumerable || !('value' in field)) return invalid();
  return field.value as unknown;
}

function pair(value: unknown): object {
  if (!value || typeof value !== 'object' || Reflect.ownKeys(value).length !== 2 ||
      (Object.getPrototypeOf(value) !== Object.prototype && Object.getPrototypeOf(value) !== null)) {
    return invalid();
  }
  return value;
}

/** No retry details, user text, provider names, absolute times, or metadata.
 * Validate both directions and copy only the known scalar fields. */
export function checkedReplay(value: unknown): readonly DiagnosticFrame[] {
  const source = pair(value);
  if (member(source, 'format') !== FORMAT) return invalid();
  const frames = member(source, 'frames');
  if (!Array.isArray(frames) || frames.length < 1 || frames.length > MAX_FRAMES ||
      Reflect.ownKeys(frames).length !== frames.length + 1) return invalid();
  const out: DiagnosticFrame[] = [];
  let previous = -1;
  for (let index = 0; index < frames.length; index++) {
    const row = pair(member(frames, String(index)));
    const offsetMs = member(row, 'offsetMs');
    if (typeof offsetMs !== 'number' || !Number.isInteger(offsetMs) || Object.is(offsetMs, -0) ||
        (index === 0 && offsetMs !== 0) || offsetMs <= previous || offsetMs >= MAX_RECORDING_MS) {
      return invalid();
    }
    const capture = checkedCapture(member(row, 'capture'));
    if (capture.runtime !== 'desktop') return invalid();
    out.push(Object.freeze({ offsetMs, capture }));
    previous = offsetMs;
  }
  return Object.freeze(out);
}

export function replayJson(frames: readonly DiagnosticFrame[]): string {
  const checked = checkedReplay({ format: FORMAT, frames });
  // Every scalar accepted above is ASCII.
  const json = JSON.stringify({ format: FORMAT, frames: checked });
  if (json.length > 128 * 1024) return invalid();
  return json;
}
