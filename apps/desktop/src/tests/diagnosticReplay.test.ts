import { expect, it, vi } from 'vitest';
import { checkedReplay, replayJson } from '../lib/diagnosticReplay';
import { MAX_FRAMES, MAX_RECORDING_MS } from '../lib/diagnosticHistory';
import { createDiagnosticCapture } from '../lib/diagnostics';
import { initialState } from '../lib/workbench';

const capture = createDiagnosticCapture(initialState(), {
  appVersion: '65535.65535.65535', platform: 'mac', desktop: true, narrow: true, running: 2,
});
const format = 'truongcode.replay.v1';
const frame = { offsetMs: 0, capture };
const file = { format, frames: [frame] };

it('round trips a full minute without sharing references, timers or provider details', () => {
  const frames = Array.from({ length: MAX_FRAMES }, (_, i) => ({
    offsetMs: i === MAX_FRAMES - 1 ? MAX_RECORDING_MS - 1 : i * 250, capture,
  }));
  const json = replayJson(frames);
  expect(json.length).toBeLessThan(128 * 1024);
  expect(json).not.toContain('retries');
  const checked = checkedReplay(JSON.parse(json));
  expect(checked).toEqual(frames);
  expect(Object.isFrozen(checked)).toBe(true);
  expect(Object.isFrozen(checked[0])).toBe(true);
  expect(checked[0].capture).not.toBe(capture);
  expect(Object.isFrozen(checked[0].capture)).toBe(true);
});

it('accepts only one to 240 bounded, strictly ordered desktop snapshots', () => {
  const at = (offsetMs: number) => ({ offsetMs, capture });
  for (const frames of [
    [], [at(1)], [at(-0)], [frame, at(0)], [frame, at(20), at(10)], [frame, at(1.1)],
    [frame, at(NaN)], [frame, at(MAX_RECORDING_MS)],
    Array.from({ length: MAX_FRAMES + 1 }, (_, i) => at(i)),
    [{ ...frame, retry: 'PRIVATE' }], [{ ...frame, capture: { ...capture, runtime: 'preview' } }],
    [{ ...frame, capture: { ...capture, prompt: 'PRIVATE' } }],
    Object.assign([frame], { hidden: true }), new Array(2),
  ]) {
    expect(() => checkedReplay({ ...file, frames })).toThrow();
    expect(() => replayJson(frames)).toThrow();
  }
});

it('rejects extra properties, custom serializers and accessor fields without executing them', () => {
  const read = vi.fn(() => 'PRIVATE');
  for (const source of [
    null, { ...file, format: 'other' }, { ...file, [Symbol()]: true }, { ...file, toJSON: read },
    { ...file, frames: [[0, capture]] },
    { ...file, frames: Object.defineProperty([frame], '0', { get: read }) },
    { ...file, frames: [Object.defineProperty({ ...frame }, 'capture', { get: read })] },
    Object.defineProperty({ ...file }, 'format', { get: read }),
  ]) expect(() => checkedReplay(source)).toThrow();
  expect(read).not.toHaveBeenCalled();
});
