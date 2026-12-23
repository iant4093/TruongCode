// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest';
import { centerFindHit } from '../lib/findPosition';

function panel() {
  const scroller = document.createElement('div');
  document.body.append(scroller);
  Object.defineProperties(scroller, {
    clientHeight: { value: 100, configurable: true },
    scrollHeight: { value: 5539, configurable: true },
  });
  scroller.scrollTop = 5278;
  return scroller;
}

afterEach(() => {
  document.body.replaceChildren();
  vi.restoreAllMocks();
});

it.each([
  [155, false, 'instant', 115], [5277, false, 'instant', 5237], [5359, false, 'instant', 5319],
  [5300, false, 'smooth', 5260], [5300, true, 'instant', 5260],
  [0, false, 'instant', 0], [5518, false, 'instant', 5439],
] as const)('reveals line at %i (immediate %s) with %s motion', (top, immediate, behavior, target) => {
  const scroller = panel();
  // Simulate WebKit dropping a scroll while the user closes a preview.
  const scroll = scroller.scrollTo = vi.fn();
  const frame = vi.spyOn(window, 'requestAnimationFrame');
  centerFindHit(scroller, { top, height: 20 }, 100, immediate, () => true);
  expect(scroll).toHaveBeenCalledExactlyOnceWith({ top: target, behavior });
  expect(scroller.scrollTop).toBe(behavior === 'smooth' ? 5278 : target);
  expect(frame).not.toHaveBeenCalled();
});

it('does not scroll a stale owner, replaced layout or disconnected viewport', () => {
  const scroller = panel();
  const scroll = scroller.scrollTo = vi.fn();
  const rect = { top: 10, height: 20 };
  centerFindHit(scroller, rect, 100, false, () => false);
  centerFindHit(scroller, rect, 72, false, () => true);
  scroller.remove();
  centerFindHit(scroller, rect, 100, false, () => true);
  expect(scroll).not.toHaveBeenCalled();
  expect(scroller.scrollTop).toBe(5278);
});

it.each(['changed target', 'manual scroll', 'resized', 'reflowed', 'disconnected'])(
  'does not retry a failed write after a %s', (reason) => {
    const scroller = panel();
    let current = true;
    const scroll = scroller.scrollTo = vi.fn(() => {
      switch (reason) {
        case 'changed target': current = false; break;
        case 'manual scroll': scroller.scrollTop = 1000; break;
        case 'resized': Object.defineProperty(scroller, 'clientHeight', { value: 300 }); break;
        case 'reflowed': Object.defineProperty(scroller, 'scrollHeight', { value: 4000 }); break;
        case 'disconnected': scroller.remove(); break;
      }
      throw new Error('unsupported');
    });
    centerFindHit(scroller, { top: 155, height: 20 }, 100, false, () => current);
    expect(scroll).toHaveBeenCalledOnce();
    expect(scroller.scrollTop).toBe(reason === 'manual scroll' ? 1000 : 5278);
  },
);
