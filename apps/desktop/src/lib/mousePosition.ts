// WebKit may send the first pointerover *and* pointermove after the
// keyboard has already scrolled a newly opened picker. Remember just the
// current position for this window, even before the picker is mounted.
let x: number | undefined;
let y = 0;

export function mousePosition() {
  return x === undefined ? null : { x, y };
}

export function observeMousePosition() {
  const controller = new AbortController();
  const options = { capture: true, passive: true, signal: controller.signal };
  function remember(event: PointerEvent | WheelEvent) {
    if ('pointerType' in event && (event.pointerType !== 'mouse' || !event.isPrimary)) return;
    // Wheel coordinates are integer pixels even for a fractional pointer.
    x = Math.floor(event.clientX);
    y = Math.floor(event.clientY);
  }
  for (const type of ['pointermove', 'pointerdown', 'pointerup', 'wheel'] as const) {
    window.addEventListener(type, remember, options);
  }
  return () => {
    controller.abort();
    x = undefined;
    y = 0;
  };
}
