import { useLayoutEffect, useRef, useState, type MouseEvent, type PointerEvent as ReactPointerEvent } from 'react';
import { dragEdge, dragScroll, movedTabIds, type PrepareTabMove, type TabDrop, type TabMove } from '../lib/tabDrag';

export const TAB_MOVE_HINT = 'Drag ungrouped tabs within a workspace. Pins and sections stay fixed. Shift+F10 opens tab actions.';

interface Feedback {
  ids: string[];
  drop: TabDrop | null;
}

interface Press {
  current: () => boolean;
  cancel: (unmount?: boolean) => void;
}

const THRESHOLD = 5;
const BLOCKED = '[role="menu"], [aria-modal="true"], .composer-popup';

function locate(strip: HTMLElement, move: TabMove, x: number, y: number) {
  const bounds = strip.getBoundingClientRect();
  if (!Number.isFinite(x) || !Number.isFinite(y)) return;
  // Work in viewport pixels so zoom and scrolling never change the hit test.
  // Include section headings in the bounds check, even if fully collapsed.
  const rows = Array.from(strip.children) as HTMLElement[];
  const start = rows.findIndex((row) => row.dataset.tabId === move.lane[0]);
  if (start < 0 || move.lane.some((id, i) => rows[start + i]?.dataset.tabId !== id)) return;
  const lane = rows.slice(start, start + move.lane.length);
  const first = lane[0]!.getBoundingClientRect();
  const last = lane[lane.length - 1]!.getBoundingClientRect();
  const scroll = dragEdge(bounds, 'x', x, y, first.left, last.right);
  if (x < bounds.left || x > bounds.right || y < bounds.top || y > bounds.bottom) {
    return { drop: null, scroll };
  }
  if ((start > 0 && x < first.left) || (start + lane.length < rows.length && x > last.right)) return;
  const row = lane.find((item) => x <= item.getBoundingClientRect().right) ?? lane[lane.length - 1]!;
  const rect = row.getBoundingClientRect();
  const drop: TabDrop = {
    id: row.dataset.tabId!, side: x < (rect.left + rect.right) / 2 ? 'before' : 'after',
  };
  return { drop: movedTabIds(move, drop) ? drop : null, scroll };
}

// The lifetime cleanup must not capture the first tab's prepare callback.
function useTabPress() {
  const press = useRef<Press | null>(null);
  useLayoutEffect(() => () => press.current?.cancel(true), []);
  return press;
}

/** Internal pointer gestures only. No draggable elements, data transfer or
 * document drop targets. Keep the composer's focus until a click is certain. */
export function useTabDrag(prepare: PrepareTabMove | undefined, disabled: boolean) {
  const press = useTabPress();
  const suppressClick = useRef(false);
  const [feedback, setFeedback] = useState<Feedback | null>(null);

  useLayoutEffect(() => {
    if (press.current && (disabled || !prepare || !press.current.current())) press.current.cancel();
  });

  function onPointerDownCapture(event: ReactPointerEvent<HTMLDivElement>) {
    press.current?.cancel();
    suppressClick.current = false;
    if (!prepare || disabled || event.defaultPrevented || event.button !== 0 || event.isPrimary === false ||
        event.pointerType === 'touch' || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey ||
        document.querySelector(BLOCKED)) return;
    const target = event.target as Element;
    const row = target.closest<HTMLElement>('[role="tab"][data-tab-id]');
    if (!row || target.closest('button, a, input, textarea, select, [contenteditable]')) return;
    const anchor = row;
    const { currentTarget: strip, pointerId, clientX, clientY } = event;
    const gesture = prepare(anchor.dataset.tabId!);
    // Even on a locked tab, a pull should never turn into an activation.
    event.preventDefault();
    const listeners = new AbortController();
    const options = { capture: true, signal: listeners.signal };
    let started = false;
    const scroll = dragScroll(strip, 'scrollLeft', paint);
    let x = clientX, y = clientY;
    let prior: TabDrop | null | undefined;

    function current() {
      return anchor.isConnected && strip.contains(anchor) &&
        !strip.closest('[hidden], [inert]') &&
        (!gesture || gesture.current());
    }

    function finish(cancelled: boolean, unmount = false) {
      listeners.abort();
      scroll.stop();
      press.current = null;
      suppressClick.current = started || cancelled;
      if (strip.hasPointerCapture?.(pointerId)) strip.releasePointerCapture(pointerId);
      if (started && !unmount) setFeedback(null);
    }

    function cancel() {
      finish(true);
    }

    function paint(time?: number) {
      if (!current()) return cancel();
      const hit = gesture && locate(strip, gesture.move, x, y);
      const drop = hit?.drop ?? null;
      if (prior === undefined || prior?.id !== drop?.id || prior?.side !== drop?.side) {
        prior = drop;
        setFeedback({ ids: gesture?.move.moving ?? [], drop });
      }
      scroll.update(hit?.scroll, time);
    }

    // Wheel, trackpad and programmatic scrolling can move the tabs while
    // the pointer stays still. Reuse the release hit test without advancing
    // the edge-scroll clock or installing listeners for ordinary clicks.
    function watchStrip() {
      const repaint = () => {
        if (!listeners.signal.aborted) paint();
      };
      strip.addEventListener('scroll', repaint, { signal: listeners.signal });
      if (typeof ResizeObserver === 'undefined') {
        window.addEventListener('resize', repaint, { signal: listeners.signal });
      } else {
        const observer = new ResizeObserver(repaint);
        observer.observe(strip);
        listeners.signal.addEventListener('abort', () => observer.disconnect(), { once: true });
      }
    }

    function handlePointer(e: PointerEvent) {
      if (e.pointerId !== pointerId) return;
      const up = e.type === 'pointerup';
      // Recheck transient menus on release, outside the per-frame path.
      if ((!up && !(e.buttons & 1)) || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey ||
          (up && (!current() || document.querySelector(BLOCKED)))) return cancel();
      x = e.clientX;
      y = e.clientY;
      if (!started && Math.hypot(x - clientX, y - clientY) >= THRESHOLD) {
        started = true;
        if (!up) {
          try { strip.setPointerCapture?.(pointerId); } catch { return cancel(); }
          if (gesture) watchStrip();
        }
      }
      if (!up) {
        if (started) paint();
        return;
      }
      const drop = started && gesture && locate(strip, gesture.move, x, y)?.drop;
      finish(false);
      if (gesture && drop) gesture.commit(drop);
      else if (!started && anchor.contains(e.target as Node)) anchor.focus({ preventScroll: true });
    }

    const endPointer = (e: PointerEvent) => { if (e.pointerId === pointerId) cancel(); };
    press.current = { current, cancel: (unmount) => finish(true, unmount) };
    window.addEventListener('pointermove', handlePointer, options);
    window.addEventListener('pointerup', handlePointer, options);
    window.addEventListener('pointercancel', endPointer, options);
    strip.addEventListener('lostpointercapture', endPointer, options);
    window.addEventListener('blur', cancel, { signal: listeners.signal });
    window.addEventListener('contextmenu', cancel, options);
    document.addEventListener('visibilitychange', cancel, options);
    window.addEventListener('keydown', (e) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        e.stopPropagation();
      }
      cancel();
    }, options);
  }

  function onClickCapture(event: MouseEvent<HTMLDivElement>) {
    // A pointer can synthesize a click even after Escape or lost capture.
    // Keyboard activation and the next fresh pointer press still work.
    if (!suppressClick.current || event.detail === 0) return;
    suppressClick.current = false;
    event.preventDefault();
    event.stopPropagation();
  }

  return {
    active: !!feedback,
    stripProps: {
      onPointerDownCapture, onClickCapture,
      'data-tab-dragging': feedback ? (feedback.drop ? 'move' : 'none') : undefined,
    },
    tabProps: (id: string) => ({
      'data-tab-moving': feedback?.ids.includes(id) || undefined,
      'data-tab-drop': feedback?.drop?.id === id ? feedback.drop.side : undefined,
    }),
  };
}
