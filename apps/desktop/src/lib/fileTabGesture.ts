import { useLayoutEffect, useRef, type MouseEvent as ReactMouseEvent, type RefObject } from 'react';
import { getContextMenuRequest } from '../components/ContextMenu';
import type { FileTabs } from './fileTabs';

export function watchFileTabPress(cancel: () => void) {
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

function middleAvailable(cell: Element) {
  return cell.isConnected && !cell.closest('[hidden],[inert],[aria-hidden="true"]') &&
    !document.hidden && !getContextMenuRequest() &&
    !Array.from(document.querySelectorAll('[aria-modal="true"],dialog[open],[role="menu"]'))
      .some(overlay => !overlay.contains(cell));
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
export function useFileTabPress(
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
      if (!cell || !strip.current?.contains(cell) || !middleAvailable(cell)) return;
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
      plainMiddle(event) && middleAvailable(press.cell) && available?.() !== false;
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
      cancelPress.current();
      if (event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
      }
    }
    window.addEventListener('keydown', key, true);
    return () => window.removeEventListener('keydown', key, true);
  }, []);

  return { cancelPress, middleButton };
}
