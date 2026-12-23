// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest';
import { toastPlacement, watchToastPlacement } from '../lib/toastPlacement';

afterEach(() => {
  document.body.replaceChildren();
  vi.unstubAllGlobals();
});

it('uses the measured composer coordinates at each app zoom', () => {
  for (const zoom of [0.8, 1, 1.2, 1.5]) {
    const dock = { top: 460 - 166 * zoom, bottom: 460 - 10 * zoom };
    const { bottom, maxHeight } = toastPlacement(460, dock);
    expect(460 - bottom).toBeLessThanOrEqual(dock.top - 8);
    expect(460 - bottom - maxHeight).toBeGreaterThanOrEqual(64);
    expect(maxHeight).toBeGreaterThanOrEqual(48);
  }
});

it('fits above or below a centered editor and keeps the focused control clear', () => {
  expect(toastPlacement(800)).toEqual({ bottom: 28, maxHeight: 708 });
  expect(toastPlacement(800, { top: 201, bottom: 361 })).toEqual({ bottom: 28, maxHeight: 403 });
  expect(toastPlacement(800, { top: 420, bottom: 620 })).toEqual({ bottom: 388, maxHeight: 348 });
  expect(toastPlacement(800, undefined, undefined, { top: 700, bottom: 740 }))
    .toEqual({ bottom: 108, maxHeight: 628 });
  expect(toastPlacement(800, { top: 0, bottom: 0 })).toEqual(toastPlacement(800));
});

it('places recording errors immediately and defers observed tray changes without reviving a closed stack', () => {
  vi.stubGlobal('innerHeight', 460);
  const stack = document.createElement('aside');
  const dock = document.createElement('div');
  document.body.append(stack, dock);
  let top = 320;
  dock.getBoundingClientRect = () => new DOMRect(0, top, 300, 130);
  let notify!: () => void;
  vi.stubGlobal('ResizeObserver', class {
    constructor(callback: () => void) { notify = callback; }
    observe() {}
    disconnect() {}
  });
  const frames: (() => void)[] = [];
  vi.stubGlobal('requestAnimationFrame', (tick: () => void) => frames.push(tick));
  const cancel = vi.fn();
  vi.stubGlobal('cancelAnimationFrame', cancel);
  const stop = watchToastPlacement(stack, dock);
  expect(stack.style.bottom).toBe('148px');
  expect(frames).toHaveLength(0);
  top = 243;
  notify();
  notify();
  expect(stack.style.bottom).toBe('148px');
  expect(frames).toHaveLength(1);
  frames[0]();
  expect(stack.style.bottom).toBe('225px');
  expect(frames).toHaveLength(1);
  notify();
  stop();
  expect(cancel).toHaveBeenCalledExactlyOnceWith(2);
  frames[1]();
  notify();
  expect(frames).toHaveLength(2);
  expect(stack.style.bottom).toBe('');
  expect(stack.style.maxHeight).toBe('');
});

it('protects the toolbar when a tall draft takes over the window', () => {
  expect(toastPlacement(460, { top: 78, bottom: 440 }, { top: 351, bottom: 415 }))
    .toEqual({ bottom: 117, maxHeight: 279 });
});

it('follows the newest row until manually scrolled and stops observing on dismissal', async () => {
  vi.stubGlobal('innerHeight', 460);
  document.body.innerHTML = '<section class="new-thread-stage"><div class="composer-dock"></div></section><aside />';
  const dock = document.querySelector('div')!;
  const stack = document.querySelector('aside')!;
  const stage = document.querySelector('section')!;
  let top = 300;
  let height = 100;
  dock.getBoundingClientRect = () => new DOMRect(0, top, 300, 120);
  Object.defineProperties(stack, {
    scrollHeight: { get: () => height },
    clientHeight: { get: () => Math.min(height, parseFloat(stack.style.maxHeight)) },
  });
  const stop = watchToastPlacement(stack, dock);
  expect(stack.style.bottom).toBe('168px');
  expect(stack.hasAttribute('data-overflow')).toBe(false);
  top = 280;
  stage.dispatchEvent(new Event('scroll'));
  expect(stack.style.bottom).toBe('188px');
  height = 900;
  stack.append(document.createElement('button'));
  await Promise.resolve();
  expect(stack.hasAttribute('data-overflow')).toBe(true);
  expect(stack.scrollTop).toBeGreaterThan(0);
  stack.scrollTop = 45;
  stack.dispatchEvent(new Event('scroll'));
  stack.append(document.createElement('button'));
  await Promise.resolve();
  expect(stack.scrollTop).toBe(45);
  stop();
  stack.append(document.createElement('button'));
  stage.dispatchEvent(new Event('scroll'));
  window.dispatchEvent(new Event('resize'));
  await Promise.resolve();
  expect(stack.style.bottom).toBe('');
  expect(stack.style.maxHeight).toBe('');
  expect(stack.hasAttribute('data-overflow')).toBe(false);
});
