// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { TerminalTouchMenu } from '../lib/terminalTouchMenu';

function pointer(type: string, x = 0, y = 0, pointerId = 3) {
  return new PointerEvent(type, {
    bubbles: true, pointerType: 'touch', pointerId, isPrimary: true, clientX: x, clientY: y,
  });
}

describe('terminal touch actions', () => {
  let touch: TerminalTouchMenu;
  const callbacks = () => ({
    current: vi.fn(() => true), tap: vi.fn(), scroll: vi.fn(), hold: vi.fn(),
  });
  beforeEach(() => {
    vi.useFakeTimers();
    touch = new TerminalTouchMenu();
  });
  afterEach(() => {
    touch.cancel();
    vi.useRealTimers();
  });

  it('waits until release for a tap and consumes a stationary hold exactly once', () => {
    const actions = callbacks();
    touch.begin(pointer('pointerdown'), 20, actions);
    window.dispatchEvent(pointer('pointermove', 2, -6));
    vi.advanceTimersByTime(400);
    expect(actions.tap).not.toHaveBeenCalled();
    window.dispatchEvent(pointer('pointerup', 2, -6));
    expect(actions.tap).toHaveBeenCalledOnce();
    touch.begin(pointer('pointerdown'), 20, actions);
    vi.advanceTimersByTime(700);
    window.dispatchEvent(pointer('pointermove', 0, 88));
    window.dispatchEvent(pointer('pointerup'));
    vi.advanceTimersByTime(700);
    expect(actions.hold).toHaveBeenCalledOnce();
    expect(actions.scroll).not.toHaveBeenCalled();
    expect(actions.tap).toHaveBeenCalledOnce();
    expect(touch.pending).toBe(false);
  });

  it('uses measured rows with fractional carry and ignores another pointer', () => {
    const actions = callbacks();
    touch.begin(pointer('pointerdown'), 19.5, actions);
    window.dispatchEvent(pointer('pointermove', 0, 42, 8));
    window.dispatchEvent(pointer('pointerup', 0, 42, 8));
    for (const y of [9, 12, 21, 35, 39, 57]) window.dispatchEvent(pointer('pointermove', 0, y));
    vi.advanceTimersByTime(800);
    window.dispatchEvent(pointer('pointerup', 0, -1));
    expect(actions.scroll.mock.calls).toEqual([[-1], [-1], [2]]);
    expect(actions.hold).not.toHaveBeenCalled();
    expect(actions.tap).not.toHaveBeenCalled();
  });

  it('does not capture mouse buttons, pen gestures or modified touch', () => {
    const actions = callbacks();
    for (const overrides of [{ pointerType: 'pen' }, { pointerType: 'mouse' }, { shiftKey: true },
      { isPrimary: false }, { ctrlKey: true }, { button: 2 }]) {
      touch.begin(new PointerEvent('pointerdown', {
        pointerType: 'touch', pointerId: 3, isPrimary: true, ...overrides,
      }), 20, actions);
      expect(touch.pending).toBe(false);
    }
    expect(actions.current).not.toHaveBeenCalled();
  });

  it.each(['pointerdown', 'pointercancel', 'lostpointercapture', 'blur', 'focusin', 'resize',
    'wheel', 'keydown', 'visibilitychange', 'compositionstart'])('abandons a press on %s', (type) => {
    const actions = callbacks();
    touch.begin(pointer('pointerdown'), 20, actions);
    expect(touch.pending).toBe(true);
    window.dispatchEvent(new Event(type));
    expect(touch.pending).toBe(false);
    vi.advanceTimersByTime(800);
    window.dispatchEvent(pointer('pointerup'));
    expect(actions.tap).not.toHaveBeenCalled();
    expect(actions.hold).not.toHaveBeenCalled();
  });

  it('drops a held or moving gesture with a changed owner and leaves horizontal drags alone', () => {
    const actions = callbacks();
    for (const reason of ['hold', 'move', 'horizontal']) {
      touch.begin(pointer('pointerdown'), 20, actions);
      if (reason === 'horizontal') window.dispatchEvent(pointer('pointermove', 16, 0));
      else actions.current.mockReturnValueOnce(false);
      if (reason === 'move') window.dispatchEvent(pointer('pointermove', 0, 20));
      vi.advanceTimersByTime(700);
      window.dispatchEvent(pointer('pointerup'));
    }
    expect(actions.tap).not.toHaveBeenCalled();
    expect(actions.hold).not.toHaveBeenCalled();
    expect(actions.scroll).not.toHaveBeenCalled();
  });
});
