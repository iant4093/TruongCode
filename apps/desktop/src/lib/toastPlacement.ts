type Bounds = Pick<DOMRect, 'top' | 'bottom'>;

function largerGap(region: Bounds, control: Bounds): Bounds {
  if (control.bottom <= region.top || control.top >= region.bottom || control.bottom <= control.top) return region;
  const above = Math.max(0, control.top - 8 - region.top);
  const below = Math.max(0, region.bottom - control.bottom - 8);
  return above >= below ? { top: region.top, bottom: region.top + above }
    : { top: region.bottom - below, bottom: region.bottom };
}

/** Toasts live outside the zoomed app frame. DOM rectangles and the outer
 * viewport already share coordinates, including for the centered new chat. */
export function toastPlacement(height: number, dock?: Bounds, toolbar?: Bounds, focus?: Bounds) {
  const space = { top: Math.min(64, height / 5), bottom: height - 28 };
  let area = dock ? largerGap(space, dock) : space;
  // A full-height editor or queue can consume the rest of a short window.
  // Keep at least one dismissible row in reach above the action buttons.
  if (toolbar && area.bottom - area.top < 48) area = largerGap(space, toolbar);
  if (focus) {
    const clear = largerGap(area, focus);
    if (clear.bottom - clear.top >= 48) area = clear;
  }
  return {
    bottom: Math.max(0, Math.ceil(height - Math.max(area.top + 48, area.bottom))),
    maxHeight: Math.max(48, Math.floor(area.bottom - area.top)),
  };
}

/** Measure only while a notification is present. Retain keyboard and
 * manual scrolling when messages arrive in an overflowing stack. */
export function watchToastPlacement(stack: HTMLElement, dock: HTMLElement | null) {
  const toolbar = dock?.querySelector<HTMLElement>('.composer-toolbar');
  const stage = dock?.closest('.new-thread-stage');
  let following = true;
  let closed = false;
  let frame: number | null = null;
  const trackFocus = () => {
    // Moving a toast between pointer-down and click cancels its action.
    if (!stack.contains(document.activeElement)) place();
  };
  const trackScroll = () => {
    following = stack.scrollHeight - stack.clientHeight - stack.scrollTop <= 2;
  };
  function place() {
    if (closed || !stack.isConnected) return;
    const active = document.activeElement;
    const focused = active instanceof HTMLElement && active !== document.body && !stack.contains(active) &&
      !dock?.contains(active) && active.matches(':focus-visible') ? active.getBoundingClientRect() : undefined;
    const { bottom, maxHeight } = toastPlacement(window.innerHeight,
      dock?.getBoundingClientRect(), toolbar?.getBoundingClientRect(), focused);
    if (stack.style.bottom !== bottom + 'px') stack.style.bottom = bottom + 'px';
    if (stack.style.maxHeight !== maxHeight + 'px') stack.style.maxHeight = maxHeight + 'px';
    const scrollable = stack.scrollHeight > stack.clientHeight + 1;
    stack.toggleAttribute('data-overflow', scrollable);
    if (scrollable && following && !stack.contains(active)) stack.scrollTop = stack.scrollHeight;
  }
  place();
  // A rejected send can restore the attachment tray while its error toast
  // changes the height of this very stack. Keep the first placement above
  // synchronous, but never resize an observed box inside its own callback.
  const resize = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(() => {
    if (closed || frame !== null) return;
    frame = requestAnimationFrame(() => {
      frame = null;
      place();
    });
  });
  for (const element of [stack, dock, toolbar, stage]) {
    if (element) resize?.observe(element);
  }
  const changes = new MutationObserver(place);
  changes.observe(stack, { childList: true });
  stack.addEventListener('scroll', trackScroll);
  stage?.addEventListener('scroll', place);
  document.addEventListener('focusin', trackFocus);
  window.addEventListener('resize', place);
  return () => {
    closed = true;
    if (frame !== null) cancelAnimationFrame(frame);
    resize?.disconnect();
    changes.disconnect();
    stack.removeEventListener('scroll', trackScroll);
    stage?.removeEventListener('scroll', place);
    document.removeEventListener('focusin', trackFocus);
    window.removeEventListener('resize', place);
    stack.style.removeProperty('bottom');
    stack.style.removeProperty('max-height');
    stack.removeAttribute('data-overflow');
  };
}
