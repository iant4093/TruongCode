interface TouchActions {
  current(): boolean;
  scroll(lines: number): void;
  tap(): void;
  hold(): void;
}

// Never synthesize mouse or keyboard input for the PTY. A single finger
// can scroll the local buffer until it lifts, or hold still for actions.
export class TerminalTouchMenu {
  private gesture: AbortController | undefined;

  get pending() {
    return !!this.gesture;
  }

  cancel = () => {
    this.gesture?.abort();
    this.gesture = undefined;
  };

  begin(press: PointerEvent, rowHeight: number, actions: TouchActions) {
    this.cancel();
    if (press.pointerType !== 'touch' || !press.isPrimary || press.button !== 0 || press.ctrlKey || press.altKey ||
        press.metaKey || press.shiftKey || !Number.isFinite(rowHeight) || rowHeight <= 0 ||
        !actions.current()) return;
    const { pointerId, clientX, clientY } = press;
    const gesture = new AbortController();
    this.gesture = gesture;
    const options = { capture: true, signal: gesture.signal };
    let scrolling = false;
    let lastY = clientY;
    const timer = window.setTimeout(() => {
      this.cancel();
      if (actions.current()) actions.hold();
    }, 550);
    gesture.signal.addEventListener('abort', () => window.clearTimeout(timer), { once: true });

    const move = (event: PointerEvent) => {
      if (event.pointerId !== pointerId) return;
      if (!actions.current()) return this.cancel();
      if (!scrolling && Math.hypot(event.clientX - clientX, event.clientY - clientY) >= 8) {
        scrolling = true;
        window.clearTimeout(timer);
      }
      if (scrolling) {
        const lines = Math.trunc((lastY - event.clientY) / rowHeight);
        if (lines) {
          lastY -= lines * rowHeight;
          actions.scroll(lines);
        }
      }
      if (event.type === 'pointerup') {
        this.cancel();
        if (!scrolling) actions.tap();
      }
    };
    window.addEventListener('pointermove', move, options);
    window.addEventListener('pointerup', move, options);
    // In particular, cancel on a second finger anywhere in this window,
    // even if the browser lets a pinch start outside the terminal grid.
    for (const name of ['pointerdown', 'pointercancel', 'lostpointercapture', 'keydown',
      'compositionstart', 'focusin', 'blur', 'wheel', 'resize', 'visibilitychange']) {
      window.addEventListener(name, this.cancel, options);
    }
  }
}
