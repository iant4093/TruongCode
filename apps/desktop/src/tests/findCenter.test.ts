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

it('confirms only an immediate move to the requested match while the visit still owns the viewport', () => {
  const scroller = panel();
  let current = true;
  const move = () => centerFindHit(scroller, { top: 155, height: 20 }, 100, false, () => current);
  scroller.scrollTo = () => { scroller.scrollTop = 720; };
  expect(move()).toBe(false);
  expect(scroller.scrollTop).toBe(720);
  scroller.scrollTo = () => { scroller.scrollTop = 115; current = false; };
  expect(move()).toBe(false);
  current = true;
  scroller.scrollTo = () => {};
  expect(move()).toBe(false);
  scroller.scrollTop = 620;
  expect(move()).toBe(true);
  expect(scroller.scrollTop).toBe(115);
  expect(centerFindHit(scroller, { top: 168, height: 20 }, 100, false, () => true)).toBe(false);
  expect(scroller.scrollTop).toBe(115);
});

it('discards only the first positive compositor delta from an interrupted trip to latest', () => {
  const scroller = panel();
  scroller.scrollTo = () => { scroller.scrollTop = 115; };
  expect(centerFindHit(scroller, { top: 155, height: 20 }, 100, false, () => true, true)).toBe(true);
  expect(scroller.scrollTop).toBe(115);
  scroller.scrollTop += 1416;
  scroller.dispatchEvent(new Event('scroll'));
  expect(scroller.scrollTop).toBe(115);
  scroller.scrollTop = 655;
  scroller.dispatchEvent(new Event('scroll'));
  expect(scroller.scrollTop).toBe(655);
});

it.each([
  'wheel', 'pointerdown', 'touchstart', 'keydown', 'selectionchange', 'blur',
  'visibilitychange', 'focus', 'expired', 'backward', 'owner', 'layout', 'detached',
])('yields interrupted Find to %s before the next scroll', reason => {
  const scroller = panel();
  let current = true;
  const frame = vi.spyOn(window, 'requestAnimationFrame').mockReturnValue(1);
  scroller.scrollTo = () => { scroller.scrollTop = 115; };
  expect(centerFindHit(scroller, { top: 155, height: 20 }, 100, false, () => current, true)).toBe(true);
  expect(scroller.scrollTop).toBe(115);
  switch (reason) {
    case 'expired': frame.mock.calls[0]![0](16); break;
    case 'focus': scroller.tabIndex = 0; scroller.focus(); break;
    case 'owner': current = false; break;
    case 'layout': Object.defineProperty(scroller, 'scrollHeight', { value: 5000 }); break;
    case 'detached': scroller.remove(); break;
    case 'blur': window.dispatchEvent(new Event(reason)); break;
    case 'backward': break;
    default: document.dispatchEvent(new Event(reason));
  }
  const moved = reason === 'backward' ? 90 : 900;
  scroller.scrollTop = moved;
  scroller.dispatchEvent(new Event('scroll'));
  expect(scroller.scrollTop).toBe(moved);
});

it('keeps the current match if Find overtakes latest before its very first frame', () => {
  const scroller = panel();
  scroller.scrollTop = 0;
  const scroll = scroller.scrollTo = vi.fn();
  expect(centerFindHit(scroller, { top: 8, height: 20 }, 100, false, () => true, true)).toBe(true);
  expect(scroll).toHaveBeenCalledExactlyOnceWith({ top: 0, behavior: 'instant' });
  scroller.scrollTop = 34;
  scroller.dispatchEvent(new Event('scroll'));
  expect(scroller.scrollTop).toBe(0);
});
