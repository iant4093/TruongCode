// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { BROWSER_DOM_OVERLAY_SELECTOR, hiddenBrowserFrame, type BrowserFrame } from '../lib/browser';
import { BrowserFrameQueue, watchBrowserFrame } from '../lib/browserFrame';

const first = { x: 10, y: 20, w: 400, h: 360, visible: true };
const moved = { ...first, x: 35 };
const newest = { ...first, w: 500 };
const flush = async () => { await Promise.resolve(); await Promise.resolve(); };

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
  document.body.replaceChildren();
});

describe('native frame delivery', () => {
  it('serializes changes, coalesces resizes and sends a hide before any more shows', async () => {
    const sent: BrowserFrame[] = [];
    const complete: (() => void)[] = [];
    const queue = new BrowserFrameQueue((frame) => {
      sent.push(frame);
      return new Promise<void>((resolve) => complete.push(resolve));
    });
    const dock = queue.bind(vi.fn());
    dock.place(first);
    dock.place(moved);
    dock.place(null);
    dock.place(moved);
    dock.place(newest);
    expect(sent).toEqual([first]);
    complete.shift()!();
    await flush();
    expect(sent).toEqual([first, hiddenBrowserFrame(moved)]);
    complete.shift()!();
    await flush();
    dock.place({ ...newest });
    expect(sent).toEqual([first, hiddenBrowserFrame(moved), newest]);
    dock.release();
    complete.shift()!();
    await flush();
    expect(sent.at(-1)).toEqual(hiddenBrowserFrame(newest));
    complete.shift()!();
    await flush();
  });

  it('ignores released owners and never retries a late rejection over a replacement', async () => {
    vi.useFakeTimers();
    let fail!: (error: Error) => void;
    const send = vi.fn(async (_: BrowserFrame) => {});
    send.mockImplementationOnce(() => new Promise<void>((_, reject) => { fail = reject; }));
    const queue = new BrowserFrameQueue(send);
    const error = vi.fn();
    const old = queue.bind(error);
    old.place(first);
    old.release();
    const current = queue.bind(error);
    current.place(newest);
    old.place(moved);
    old.release();
    fail(new Error('stale'));
    await vi.runAllTimersAsync();
    expect(send.mock.calls.flat()).toEqual([first, hiddenBrowserFrame(first), newest]);
    expect(error).not.toHaveBeenCalled();
  });

  it.each([first, null])('bounds automatic retries and allows an explicit wake for %j', async (frame) => {
    vi.useFakeTimers();
    const error = vi.fn();
    const failed = new Error('busy');
    const send = vi.fn(async (_: BrowserFrame) => {}).mockRejectedValue(failed);
    const dock = new BrowserFrameQueue(send).bind(error);
    dock.place(frame);
    await vi.runAllTimersAsync();
    dock.place(frame);
    expect(send).toHaveBeenCalledTimes(3);
    expect(error).toHaveBeenCalledExactlyOnceWith(failed);
    expect(vi.getTimerCount()).toBe(0);
    send.mockResolvedValue(undefined);
    dock.retry();
    await vi.runAllTimersAsync();
    expect(send).toHaveBeenCalledTimes(4);
  });

  it('retires a scheduled show retry immediately on close and retries cleanup without React', async () => {
    vi.useFakeTimers();
    const error = vi.fn();
    const send = vi.fn(async (_: BrowserFrame) => {}).mockRejectedValue(new Error('busy'));
    const dock = new BrowserFrameQueue(send).bind(error);
    dock.place(first);
    await flush();
    dock.release();
    await vi.runAllTimersAsync();
    expect(send.mock.calls.flat().map((frame) => frame.visible)).toEqual([true, false, false, false]);
    expect(error).not.toHaveBeenCalled();
  });
});

describe('browser content observers', () => {
  let dock: HTMLElement;
  let slot: HTMLElement;
  let unrelated: HTMLElement;
  let stop: () => void;
  let frames: Map<number, FrameRequestCallback>;
  let resize: () => void;
  const place = vi.fn();
  const block = vi.fn();
  const retry = vi.fn();
  const read = vi.fn();
  const disconnect = vi.fn();
  function tick() {
    const callbacks = [...frames.values()];
    frames.clear();
    for (const callback of callbacks) callback(performance.now());
  }
  beforeEach(() => {
    vi.clearAllMocks();
    let sequence = 0;
    frames = new Map();
    vi.stubGlobal('requestAnimationFrame', (fn: FrameRequestCallback) => {
      frames.set(++sequence, fn);
      return sequence;
    });
    vi.stubGlobal('cancelAnimationFrame', (id: number) => frames.delete(id));
    vi.stubGlobal('ResizeObserver', class {
      constructor(callback: () => void) { resize = callback; }
      observe() {}
      disconnect = disconnect;
    });
    dock = document.createElement('section');
    slot = document.createElement('div');
    dock.append(slot);
    unrelated = document.createElement('div');
    document.body.append(dock, unrelated);
    read.mockReturnValue(new DOMRect(10, 20, 400, 360));
    slot.getBoundingClientRect = read;
    stop = watchBrowserFrame(slot, { place, retry }, block);
    tick();
  });
  afterEach(() => stop());

  it('does no work at rest or for transcript updates and descendant animations', async () => {
    expect(place).toHaveBeenCalledExactlyOnceWith(first);
    const scan = vi.spyOn(document, 'querySelector');
    const child = document.createElement('span');
    slot.append(child);
    for (let n = 0; n < 40; n++) {
      unrelated.append(document.createElement('article'));
      unrelated.dispatchEvent(new Event('scroll'));
      unrelated.className = 'entry-' + n;
      child.dispatchEvent(new Event('animationstart'));
    }
    await flush();
    expect(scan).not.toHaveBeenCalledWith(BROWSER_DOM_OVERLAY_SELECTOR);
    expect(frames.size).toBe(0);
    expect(read).toHaveBeenCalledTimes(1);
  });

  it('coalesces scroll, resize, movement, zoom and parent changes and stops at animation end', async () => {
    let running = true;
    const motion = { playState: 'running', effect: { getComputedTiming: () => ({ endTime: 120 }) } };
    dock.getAnimations = () => running ? [motion as Animation] : [];
    read.mockReturnValue(new DOMRect(35, 20, 400, 360));
    dock.style.transform = 'translateX(25px)';
    dock.dispatchEvent(new Event('transitionrun'));
    dock.dispatchEvent(new Event('scroll'));
    document.documentElement.setAttribute('data-zoom', '120');
    window.dispatchEvent(new Event('resize'));
    resize();
    await flush();
    expect(frames.size).toBe(1);
    tick();
    expect(place).toHaveBeenLastCalledWith(moved);
    expect(frames.size).toBe(1);
    running = false;
    dock.dispatchEvent(new Event('transitioncancel'));
    tick();
    expect(frames.size).toBe(0);
    document.documentElement.removeAttribute('data-zoom');
    await flush();
    expect(frames.size).toBe(1);
    tick();
    window.dispatchEvent(new Event('focus'));
    expect(retry).toHaveBeenCalledTimes(1);
  });

  it('hides synchronously for nested and overlapping menus, restores only after all disappear', async () => {
    resize();
    const wrapper = document.createElement('div');
    wrapper.innerHTML = '<span class="context-menu"></span>';
    document.body.append(wrapper);
    await flush();
    expect(block).toHaveBeenLastCalledWith(true);
    expect(place).toHaveBeenLastCalledWith(null);
    expect(frames.size).toBe(0);
    unrelated.innerHTML = '<span class="toast"></span>';
    unrelated.className = 'toast-stack';
    wrapper.remove();
    resize();
    await flush();
    expect(frames.size).toBe(0);
    expect(read).toHaveBeenCalledTimes(1);
    unrelated.className = '';
    await flush();
    expect(block).toHaveBeenLastCalledWith(false);
    read.mockReturnValue(new DOMRect(10, 20, 500, 360));
    tick();
    expect(place).toHaveBeenLastCalledWith(newest);
    unrelated.className = 'dropdown-menu';
    await flush();
    expect(place).toHaveBeenLastCalledWith(null);
  });

  it('handles detached and tiny slots, then ignores late animation, resize and mutation deliveries', async () => {
    dock.remove();
    await flush();
    expect(place).toHaveBeenLastCalledWith(null);
    read.mockReturnValue(new DOMRect(0, 0, 1, 1));
    document.body.append(dock);
    await flush();
    tick();
    expect(place).toHaveBeenLastCalledWith(null);
    resize();
    const late = [...frames.values()][0];
    stop();
    expect(disconnect).toHaveBeenCalledOnce();
    place.mockClear();
    late(performance.now());
    resize();
    window.dispatchEvent(new Event('resize'));
    document.body.className = 'dropdown-menu';
    await flush();
    expect(place).not.toHaveBeenCalled();
    expect(frames.size).toBe(0);
    document.body.className = '';
  });
});
