// @vitest-environment jsdom
import type { Terminal } from '@xterm/xterm';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { terminalBell } from '../lib/terminalBell';

function shell() {
  const callbacks: Array<() => void> = [];
  const listeners = new Set<() => void>();
  const term = {
    write(bytes: string | Uint8Array, callback?: () => void) {
      expect(bytes).toBe('');
      if (callback) callbacks.push(callback);
    },
    onBell(callback: () => void) {
      listeners.add(callback);
      return { dispose: () => listeners.delete(callback) };
    },
  } satisfies Pick<Terminal, 'write' | 'onBell'>;
  return { term, flush: () => callbacks.shift()?.(), ring: () => listeners.forEach((fn) => fn()), listeners };
}

afterEach(() => { vi.useRealTimers(); });

describe('terminal visual bell', () => {
  it('bounds a continuous BEL flood to one fixed pulse per cooldown', () => {
    vi.useFakeTimers();
    const { term, flush, ring } = shell();
    const update = vi.fn();
    const bell = terminalBell(term, () => true, update);
    flush();
    ring();
    vi.advanceTimersByTime(600);
    for (let i = 0; i < 10_000; i++) ring();
    expect(vi.getTimerCount()).toBe(1);
    expect(update.mock.calls).toEqual([[true]]);
    vi.advanceTimersByTime(100);
    ring();
    expect(update.mock.calls).toEqual([[true], [false]]);
    vi.advanceTimersByTime(1100);
    ring();
    expect(update.mock.calls).toEqual([[true], [false], [true]]);
    bell?.dispose();
    expect(vi.getTimerCount()).toBe(0);
    expect(update.mock.calls).toEqual([[true], [false], [true], [false]]);
  });

  it('drains queued output, ignores hidden signals and cancels callbacks on early disposal', () => {
    const { term, flush, ring, listeners } = shell();
    let visible = true;
    const update = vi.fn();
    terminalBell(term, () => visible, update)?.dispose();
    const bell = terminalBell(term, () => visible, update);
    flush();
    ring();
    expect(listeners.size).toBe(0);
    flush();
    visible = false;
    ring();
    expect(update).not.toHaveBeenCalled();
    visible = true;
    ring();
    expect(update.mock.calls).toEqual([[true]]);
    bell?.dispose();
    expect(listeners.size).toBe(0);
  });
});
