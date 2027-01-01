import { useLayoutEffect, useRef, type MouseEvent as ReactMouseEvent, type PointerEvent as ReactPointerEvent, type RefObject } from 'react';
import { getContextMenuRequest } from '../components/ContextMenu';
import { fileTabDropIndex, type FileTabAction, type FileTabs } from './fileTabs';

function watchFileTabPress(cancel: () => void) {
  const listeners = new AbortController();
  const options = { capture: true, signal: listeners.signal };
  const timeout = window.setTimeout(cancel, 30_000);
  window.addEventListener('pointerdown', cancel, options);
  window.addEventListener('blur', cancel, { signal: listeners.signal });
  window.addEventListener('resize', cancel, options);
  window.addEventListener('contextmenu', cancel, options);
  document.addEventListener('visibilitychange', cancel, options);
  return {
    options,
    stop() {
      listeners.abort();
      window.clearTimeout(timeout);
    },
  };
}

interface MiddlePress {
  cell: Element;
  down: PointerEvent;
  armed: boolean;
  current?: () => boolean;
  up?: PointerEvent;
}

function plainMiddle(event: MouseEvent | ReactMouseEvent) {
  return event.button === 1 && !event.defaultPrevented && event.detail < 2 &&
    !event.ctrlKey && !event.metaKey && !event.altKey && !event.shiftKey;
}

function fileTabAvailable(cell: Element) {
  return cell.isConnected && !cell.closest('[hidden],[inert],[aria-hidden="true"]') &&
    !document.hidden && !getContextMenuRequest() &&
    !Array.from(document.querySelectorAll('[aria-modal="true"],dialog[open],[role="menu"]'))
      .some(overlay => !overlay.contains(cell));
}

/**
 * A narrower strip may displace the viewer's selected file or the dock's
 * keyboard cursor. Follow that label only while it is still in view. Move
 * this strip alone so neither the source selection nor the chat moves.
 */
export function useFileTabReveal(
  strip: RefObject<HTMLDivElement | null>, { root, workspace }: FileTabs,
  index: number, path: string | undefined, suspended = false,
  keepHidden?: RefObject<HTMLElement | null>,
) {
  const paused = useRef(false);
  const fit = useRef<((focus?: HTMLElement) => void) | null>(null);

  useLayoutEffect(() => {
    paused.current = suspended;
    if (!suspended) fit.current?.();
  }, [suspended]);

  useLayoutEffect(() => {
    const list = strip.current;
    const cell = list?.children[index];
    if (!list || !path || !(cell instanceof HTMLElement)) return;
    // Only a caller retaining this exact cell across an index change
    // may opt out of the initial reveal. Explicit focus still wins.
    let following = keepHidden?.current !== cell;
    let offset = list.scrollLeft;

    const adjust = (focus?: HTMLElement) => {
      if (fit.current !== adjust || paused.current || list.children[index] !== cell ||
          (focus && focus.parentElement !== cell) || !list.clientWidth || !list.isConnected ||
          list.closest('[hidden],[inert],[aria-hidden="true"]')) return;
      const view = list.getBoundingClientRect();
      let tab = cell.getBoundingClientRect();
      if (!tab.width || tab.width > view.width) return;

      // A wheel can beat its scroll event. Compare the offset synchronously
      // and never undo a manual scroll, even on the first resize notification.
      if (focus || (following && list.scrollLeft === offset)) {
        const overflow = Math.min(0, tab.left - view.left) + Math.max(0, tab.right - view.right);
        if (overflow) {
          if (list.querySelector('[data-moving]') || !fileTabAvailable(cell)) return;
          const scale = list.currentCSSZoom || view.width / list.clientWidth;
          // Leave room for rounding at fractional zoom. A clipped label's
          // next Enter must still reveal it before it may open a file.
          list.scrollLeft += Math.sign(overflow) * Math.ceil((Math.abs(overflow) + 1) / scale);
          tab = cell.getBoundingClientRect();
        }
      }
      following = tab.left >= view.left - 1 && tab.right <= view.right + 1;
      offset = list.scrollLeft;
    };
    fit.current = adjust;
    adjust();
    const refresh = () => adjust();
    const observer = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(refresh);
    observer?.observe(list);
    observer?.observe(cell);
    list.addEventListener('scroll', refresh, { passive: true });
    return () => {
      fit.current = null;
      observer?.disconnect();
      list.removeEventListener('scroll', refresh);
    };
  }, [strip, root, workspace, index, path, keepHidden]);

  return (button: HTMLElement) => fit.current?.(button);
}

interface StripOwner {
  tabs: FileTabs;
  available?: () => boolean;
  suspended?: boolean;
  // A temporary dock preview or layout can change without changing the saved paths.
  current?: string | null;
  compact?: boolean;
}

/** Shared by the viewer's tab cells and the Files dock's labels. Each strip
 * owns its own close and focus policy. Only a complete gesture can invoke it. */
function useFileTabPress(
  strip: RefObject<HTMLDivElement | null>, { tabs, available, suspended, current, compact }: StripOwner,
) {
  const cancelPress = useRef<(() => void) | null>(null);
  const middle = useRef<MiddlePress | null>(null);

  // Capture before a menu can dismiss itself on document pointerdown.
  // Mouse down consumes native focus/autoscroll. Only the matching auxclick
  // after a real mouse release may close the original, still-current tab.
  useLayoutEffect(() => {
    function start(event: PointerEvent) {
      if (event.button !== 1 || suspended || !event.isPrimary || event.pointerType !== 'mouse' ||
          event.buttons !== 4 || !plainMiddle(event) || !(event.target instanceof Element)) return;
      const cell = event.target.closest('.file-tab, .dock-file-label');
      if (!cell || !strip.current?.contains(cell) || !fileTabAvailable(cell)) return;
      cancelPress.current?.();
      const press: MiddlePress = { cell, down: event, armed: false };
      middle.current = press;
      const { innerWidth, innerHeight } = window;
      const { options, stop } = watchFileTabPress(cancel);
      let expiry: number | undefined;
      function cancel() {
        stop();
        window.clearTimeout(expiry);
        middle.current = null;
        cancelPress.current = null;
      }
      function track(next: PointerEvent) {
        if (next.pointerId !== event.pointerId || next.pointerType !== 'mouse' || !next.isPrimary ||
            next.altKey || next.metaKey || next.ctrlKey || next.shiftKey || press.up ||
            Math.hypot(next.clientX - event.clientX, next.clientY - event.clientY) >= 4) return cancel();
        if (next.type === 'pointermove') {
          if (next.buttons !== 4) cancel();
          return;
        }
        // A resized viewport can deliver pointerup before the resize event.
        if (!press.armed || next.button !== 1 || next.buttons !== 0 ||
            window.innerWidth !== innerWidth || window.innerHeight !== innerHeight ||
            !(next.target instanceof Node) || !press.cell.contains(next.target)) return cancel();
        press.up = next;
        // A release without an auxclick must not arm a later event.
        expiry = window.setTimeout(cancel, 0);
      }
      cancelPress.current = cancel;
      window.addEventListener('pointermove', track, options);
      window.addEventListener('pointerup', track, options);
      window.addEventListener('pointercancel', cancel, options);
      window.addEventListener('lostpointercapture', cancel, options);
      strip.current?.addEventListener('scroll', cancel, options);
    }
    window.addEventListener('pointerdown', start, true);
    return () => {
      window.removeEventListener('pointerdown', start, true);
      cancelPress.current?.();
    };
  }, [tabs, suspended, strip, current, compact]);

  function middleButton(event: ReactMouseEvent<HTMLElement>, close: (cell: Element) => void) {
    if (event.button !== 1) return;
    const press = middle.current;
    const valid = press && press.cell === event.currentTarget && plainMiddle(press.down) &&
      plainMiddle(event) && fileTabAvailable(press.cell) && available?.() !== false;
    event.preventDefault();
    event.stopPropagation();
    if (!press) return;
    if (valid && event.type === 'mousedown' && event.buttons === 4 && !press.armed) {
      press.armed = true;
      press.current = available;
      return;
    }
    cancelPress.current?.();
    if (!valid || event.type !== 'auxclick' || event.buttons !== 0 || !press.up || !plainMiddle(press.up) ||
        ('pointerId' in event.nativeEvent && event.nativeEvent.pointerId !== press.down.pointerId) ||
        press.current?.() === false) return;
    close(press.cell);
  }

  useLayoutEffect(() => {
    function key(event: KeyboardEvent) {
      if (!cancelPress.current || event.isComposing || event.keyCode === 229) return;
      const moving = strip.current?.querySelector('[data-moving]');
      cancelPress.current();
      // A modifier used during a drag is not a bare tap for the Windows
      // menu bar. Keep native Alt behavior and allow fresh taps afterward.
      if (moving && event.key === 'Alt' && event.code === 'AltLeft' && !event.getModifierState('AltGraph')) {
        event.stopPropagation();
      }
      if (event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
      }
    }
    window.addEventListener('keydown', key, true);
    return () => window.removeEventListener('keydown', key, true);
  }, [strip]);

  return { cancelPress, middleButton };
}

/** Mouse and pen rearrange only live file labels. Touch and horizontal
 * scrolling stay native. No document drag payload or path leaves this strip. */
export function useFileTabGestures(
  strip: RefObject<HTMLDivElement | null>, owner: StripOwner,
  onMove?: (action: Extract<FileTabAction, { type: 'move' }>, anchor: HTMLButtonElement) => void,
) {
  const { tabs, suspended, available } = owner;
  const { cancelPress, middleButton } = useFileTabPress(strip, owner);
  const suppressClick = useRef(false);

  function arm(event: ReactPointerEvent<HTMLButtonElement>, path: string, index: number) {
    if (event.button === 1) return;
    cancelPress.current?.();
    suppressClick.current = false;
    const anchor = event.currentTarget;
    if (!strip.current || !onMove || suspended || tabs.paths.length < 2 || tabs.paths[index] !== path ||
        event.defaultPrevented || !event.isPrimary ||
        (event.pointerType !== 'mouse' && event.pointerType !== 'pen') || event.button !== 0 ||
        event.altKey || event.ctrlKey || event.shiftKey || event.metaKey) return;
    const list = strip.current;
    const items = Array.from(list.querySelectorAll<HTMLElement>('.file-tab, .dock-file-tab:not([data-temporary])'));
    if (items.length !== tabs.paths.length || !items[index]?.contains(anchor)) return;
    const initial = list.getBoundingClientRect();
    const { innerWidth, innerHeight } = window;
    // A dock resize need not resize the window, and pointerup can arrive
    // ahead of a resize event. Never drop against another strip's geometry.
    const current = () => {
      if (!list.contains(anchor) || !fileTabAvailable(anchor) || available?.() === false ||
          innerWidth !== window.innerWidth || innerHeight !== window.innerHeight) return false;
      const rect = list.getBoundingClientRect();
      return rect.left === initial.left && rect.top === initial.top &&
        rect.width === initial.width && rect.height === initial.height;
    };
    if (!current()) return;

    const { pointerId, clientX, clientY } = event;
    const { options, stop } = watchFileTabPress(cancel);
    let dragging = false;
    let marker: HTMLElement | undefined;
    let frame = 0;
    let x = clientX;
    let y = clientY;

    function finish(cancelled: boolean) {
      stop();
      if (frame) window.cancelAnimationFrame(frame);
      cancelPress.current = null;
      suppressClick.current = cancelled || dragging;
      delete anchor.dataset.moving;
      if (marker) delete marker.dataset.drop;
      if (anchor.hasPointerCapture?.(pointerId)) anchor.releasePointerCapture(pointerId);
    }
    function cancel() { finish(true); }
    function mark(to: number | null) {
      const next = to === null ? undefined : items[to];
      if (marker !== next) {
        if (marker) delete marker.dataset.drop;
        marker = next;
        if (marker && to !== null) marker.dataset.drop = to < index ? 'before' : 'after';
      }
      return to;
    }
    function locate(scroll: boolean): number | null {
      const rect = list.getBoundingClientRect();
      if (x < rect.left || x >= rect.right || y < rect.top || y >= rect.bottom) return mark(null);
      const hit = document.elementFromPoint(x, y);
      if (!hit || !list.contains(hit) || hit.closest('[data-temporary]')) return mark(null);
      const edge = Math.min(28, rect.width / 4);
      // Fine positioning near the boundary, faster travel at the very edge.
      const dx = Math.round(Math.min(x - rect.left - edge, 0) + Math.max(x - rect.right + edge, 0));
      if (scroll && dx && !frame && (dx < 0 ? list.scrollLeft > 0 :
        list.scrollLeft < list.scrollWidth - list.clientWidth - 1)) {
        frame = window.requestAnimationFrame(() => {
          if (cancelPress.current !== cancel) return;
          frame = 0;
          if (!current()) return cancel();
          const offset = list.scrollLeft;
          list.scrollLeft += dx;
          locate(offset !== list.scrollLeft);
        });
      }
      return mark(fileTabDropIndex(items.map((el) => el.getBoundingClientRect()), x, index));
    }
    function move(e: PointerEvent) {
      if (e.pointerId !== pointerId) return;
      const up = e.type === 'pointerup';
      if (!e.isPrimary || e.pointerType !== event.pointerType || !current() ||
          e.altKey || e.ctrlKey || e.shiftKey || e.metaKey ||
          (up ? e.button !== 0 || e.buttons !== 0 : e.buttons !== 1)) return cancel();
      x = e.clientX;
      y = e.clientY;
      if (!dragging && Math.hypot(x - clientX, y - clientY) >= 4) {
        dragging = true;
        anchor.dataset.moving = 'true';
        if (!up) {
          try { anchor.setPointerCapture?.(pointerId); } catch { return cancel(); }
        }
      }
      if (frame) { window.cancelAnimationFrame(frame); frame = 0; }
      const to = dragging ? locate(!up) : null;
      if (!up) return;
      finish(false);
      if (to !== null) onMove?.({ type: 'move', path, to }, anchor);
    }

    const lost = (e: PointerEvent) => { if (e.pointerId === pointerId) cancel(); };
    cancelPress.current = cancel;
    window.addEventListener('pointermove', move, options);
    window.addEventListener('pointerup', move, options);
    window.addEventListener('pointercancel', lost, options);
    anchor.addEventListener('lostpointercapture', lost, options);
  }

  return { arm, cancelPress, suppressClick, middleButton };
}
