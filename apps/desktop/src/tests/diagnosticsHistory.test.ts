// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { DiagnosticHistory, MAX_FRAMES, MAX_RECORDING_MS, SAMPLE_MS } from '../lib/diagnosticHistory';
import { createDiagnosticCapture } from '../lib/diagnostics';
import { initialState } from '../lib/workbench';

const privateText = '/private/secret API_KEY=keep-out';
const capture = createDiagnosticCapture({
  ...initialState(), warnings: [privateText], diagnostics: {
    [privateText]: [{ path: privateText, line: 991, column: 4, severity: 'error', message: privateText }],
  },
}, { appVersion: '1.2.3', platform: 'other', desktop: false, narrow: false, running: 0 });

beforeEach(() => { vi.useFakeTimers(); });
afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
});

it('allocates no idle timer and holds only validated, frozen scalars at relative offsets', () => {
  const history = new DiagnosticHistory();
  const observe = vi.fn(() => ({ ...capture }));
  const unsubscribe = history.subscribe(vi.fn());
  history.pause();
  history.resume(observe);
  history.stop();
  expect(vi.getTimerCount()).toBe(0);
  vi.advanceTimersByTime(81_000);
  expect(observe).not.toHaveBeenCalled();
  history.start(observe);
  history.start(observe);
  vi.advanceTimersByTime(2 * SAMPLE_MS);
  expect(observe).toHaveBeenCalledTimes(3);
  const frames = history.snapshot().frames;
  expect(frames.map((frame) => frame.offsetMs)).toEqual([0, 250, 500]);
  expect(Object.isFrozen(frames)).toBe(true);
  expect(Object.keys(frames[0])).toEqual(['offsetMs', 'capture']);
  expect(Object.isFrozen(frames[0])).toBe(true);
  expect(Object.isFrozen(frames[0].capture)).toBe(true);
  expect(frames[0].capture).not.toBe(observe.mock.results[0].value);
  expect(frames[0].capture).toEqual(capture);
  expect(frames[0].capture.lsp_errors).toBe(1);
  expect(JSON.stringify(frames)).not.toMatch(/private|secret|API_KEY|keep-out|991/);
  unsubscribe();
  history.clear();
  expect(vi.getTimerCount()).toBe(0);
});

it('never samples while paused, excludes the pause from offsets and rejects a stale timer after clearing', () => {
  const history = new DiagnosticHistory();
  const observe = vi.fn(() => capture);
  const schedule = vi.spyOn(window, 'setTimeout');
  history.start(observe);
  const delayed = schedule.mock.calls.at(-1)![0] as () => void;
  vi.advanceTimersByTime(SAMPLE_MS);
  history.pause(true);
  expect(history.snapshot()).toMatchObject({ status: 'paused', reason: 'interrupted' });
  expect(vi.getTimerCount()).toBe(0);
  vi.advanceTimersByTime(5 * MAX_RECORDING_MS);
  expect(observe).toHaveBeenCalledTimes(2);
  history.resume(observe);
  vi.advanceTimersByTime(SAMPLE_MS);
  history.stop();
  expect(history.snapshot().frames.map((frame) => frame.offsetMs)).toEqual([0, 250, 500]);
  history.start(observe);
  history.resume(observe);
  vi.advanceTimersByTime(5000);
  expect(observe).toHaveBeenCalledTimes(3);
  history.clear();
  expect(history.snapshot()).toEqual({ status: 'empty', frames: [] });
  const fresh = vi.fn(() => ({ ...capture, models: 3 }));
  history.start(fresh);
  delayed();
  expect(fresh).toHaveBeenCalledOnce();
  expect(observe).toHaveBeenCalledTimes(3);
  expect(history.snapshot().frames).toHaveLength(1);
  expect(history.snapshot().frames[0].capture.models).toBe(3);
  history.clear();
});

it('stops at the bounded duration or count without late catch-up or unattended restart', () => {
  const history = new DiagnosticHistory();
  const observe = vi.fn(() => capture);
  history.start(observe);
  vi.advanceTimersByTime(MAX_RECORDING_MS * 3);
  expect(history.snapshot()).toMatchObject({ status: 'stopped', reason: 'limit' });
  expect(history.snapshot().frames).toHaveLength(MAX_FRAMES);
  expect(observe).toHaveBeenCalledTimes(MAX_FRAMES);
  expect(history.snapshot().frames.at(-1)!.offsetMs).toBeLessThan(MAX_RECORDING_MS);
  expect(vi.getTimerCount()).toBe(0);
  history.clear();
  history.start(observe);
  const clock = vi.spyOn(performance, 'now').mockReturnValue(performance.now() + MAX_RECORDING_MS + 1);
  vi.advanceTimersByTime(SAMPLE_MS);
  expect(history.snapshot()).toMatchObject({ status: 'stopped', reason: 'limit' });
  expect(history.snapshot().frames).toHaveLength(1);
  expect(vi.getTimerCount()).toBe(0);
  clock.mockRestore();
});

it('stops on malformed input without retaining unsafe data or reading a property getter', () => {
  const history = new DiagnosticHistory();
  const getter = vi.fn(() => privateText);
  for (const invalid of [
    () => ({ ...capture, payload: privateText }),
    () => Object.defineProperty({ ...capture }, 'activity', { get: getter, enumerable: true }),
    () => { throw new Error(privateText); },
  ]) {
    history.start(vi.fn(invalid).mockReturnValueOnce(capture));
    vi.advanceTimersByTime(SAMPLE_MS);
    expect(history.snapshot()).toMatchObject({ status: 'stopped', reason: 'invalid' });
    expect(history.snapshot().frames).toHaveLength(1);
    expect(JSON.stringify(history.snapshot())).not.toContain(privateText);
    expect(vi.getTimerCount()).toBe(0);
    history.clear();
  }
  expect(getter).not.toHaveBeenCalled();
});
