import { useLayoutEffect, useRef, useState, type MouseEvent, type PointerEvent as ReactPointerEvent } from 'react';
import type { PinControls } from './PinFolders';
import { samePinTarget, type PinGesture, type PinTarget } from '../lib/pinOrder';

const BLOCKED = '[role="menu"],[aria-modal="true"],.composer-popup,.dropdown-menu,.plus-menu';
type Targets = ReadonlyMap<string, PinTarget>;
type Feedback = { source: string; to?: string; edge?: 'above' | 'below' };
type Press = { current: () => boolean; cancel: (unmount?: boolean) => void };

function locate(list: HTMLElement, target: PinTarget, x: number, y: number) {
  const bounds = list.getBoundingClientRect();
  if (!Number.isFinite(x) || !Number.isFinite(y) || x < bounds.left || x > bounds.right ||
      y < bounds.top || y > bounds.bottom) return;
  const buttons = new Map<string, HTMLElement>();
  for (const row of list.querySelectorAll<HTMLElement>('.session-row[data-pin-move]')) {
    if (row.dataset.projectPath !== target.workspace) continue;
    const id = row.dataset.sessionId!;
    if (buttons.has(id)) return;
    buttons.set(id, row);
  }
  const first = buttons.get(target.siblings[0]!.id)?.getBoundingClientRect();
  const last = buttons.get(target.siblings.at(-1)!.id)?.getBoundingClientRect();
  if (!first || !last) return;
  const scroll = first.top < bounds.top && y < bounds.top + 22 ? -1 :
    last.bottom > bounds.bottom && y > bounds.bottom - 22 ? 1 : 0;
  for (const [index, member] of target.siblings.entries()) {
    const row = buttons.get(member.id);
    if (!row || row.matches(':disabled,[aria-disabled=true]')) return;
    const rect = row.getBoundingClientRect();
    if (index === target.index || y < rect.top - 1 || y > rect.bottom + 1 ||
        x < rect.left || x > rect.right) continue;
    let edge = row.parentElement;
    // A worker transcript follows its root. Show a downward insertion
    // marker below that family, leaving all worker rows non-draggable.
    if (index > target.index) {
      while (edge?.nextElementSibling?.querySelector('.session-row[data-worker-depth]')) {
        edge = edge.nextElementSibling as HTMLElement;
      }
    }
    return { index, scroll, to: edge?.dataset.sessionId ?? member.id };
  }
  return { scroll };
}

/** An internal pointer move never starts HTML drag-and-drop or transfers
 * chat data. Touch users drag the pin icon and can still scroll on the row. */
export function usePinDrag(
  controls: PinControls | undefined, targets: Targets | undefined, disabled: boolean, menuOpen: boolean,
) {
  const mounted = useRef<{ controls: PinControls; targets: Targets } | null>(null);
  const press = useRef<Press | null>(null);
  const suppressClick = useRef(false);
  const [feedback, setFeedback] = useState<Feedback>();
  const [announcement, announce] = useState('');
  useLayoutEffect(() => {
    mounted.current = controls && targets && !disabled && !controls.blocked ? { controls, targets } : null;
    if (press.current && (menuOpen || !press.current.current())) press.current.cancel();
  });
  useLayoutEffect(() => () => {
    mounted.current = null;
    press.current?.cancel(true);
  }, []);

  function prepare(id: string, anchor: HTMLElement): PinGesture | undefined {
    const start = mounted.current;
    const target = start?.targets.get(id);
    if (!start || !target || anchor.closest<HTMLElement>('.session-row-wrap')?.dataset.projectPath !== target.workspace) return;
    const { revision, owner } = start.controls;
    const current = () => {
      const latest = mounted.current;
      return !!latest && anchor.isConnected && !anchor.closest('[hidden],[inert]') &&
        latest.controls.owner === owner && latest.controls.revision === revision &&
        samePinTarget(target, latest.targets.get(id));
    };
    return {
      target, current,
      commit: (destination) => {
        if (!current() || !start.controls.move(target, destination, revision, owner)) return false;
        announce(destination === 'newest' ? 'Newest pins first.' :
          'Moved pin to position ' + (destination + 1) + ' of ' + target.siblings.length + '.');
        return true;
      },
    };
  }

  function onPointerDownCapture(event: ReactPointerEvent<HTMLDivElement>) {
    press.current?.cancel();
    suppressClick.current = false;
    if (!mounted.current || menuOpen || event.defaultPrevented || event.button !== 0 || event.isPrimary === false ||
        event.metaKey || event.ctrlKey || event.altKey || event.shiftKey || !(event.target instanceof Element)) return;
    const touch = event.pointerType === 'touch';
    const anchor = event.target.closest<HTMLElement>('.session-row[data-pin-move]');
    if (!anchor || (touch && !event.target.closest('.session-row-pin')) || document.querySelector(BLOCKED)) return;
    const source = anchor.dataset.sessionId!;
    const move = prepare(source, anchor);
    if (!move) return;
    const { current, target, commit } = move;
    const row = anchor;
    const { currentTarget: list, clientX, clientY, pointerId } = event;
    const listeners = new AbortController();
    const options = { capture: true, signal: listeners.signal };
    let lifted = false;
    let frame = 0;
    let x = clientX, y = clientY;
    let previous: string | undefined;
    if (!touch) event.preventDefault();

    function finish(cancelled: boolean, unmount = false) {
      listeners.abort();
      if (frame) cancelAnimationFrame(frame);
      press.current = null;
      suppressClick.current = lifted || cancelled;
      if (list.hasPointerCapture?.(pointerId)) list.releasePointerCapture(pointerId);
      if (lifted && !unmount) setFeedback(undefined);
    }

    function cancel() { finish(true); }

    function paint() {
      if (!current()) return cancel();
      const hit = locate(list, target, x, y);
      const to = hit?.to ?? '';
      if (previous !== to) {
        previous = to;
        setFeedback({ source, to, edge: hit?.index === undefined ? undefined :
          hit.index < target.index ? 'above' : 'below' });
      }
      if (frame) cancelAnimationFrame(frame);
      if (hit?.scroll) frame = requestAnimationFrame(() => {
        const before = list.scrollTop;
        list.scrollTop += hit.scroll * 9;
        if (list.scrollTop !== before) paint();
      });
    }

    function handle(e: PointerEvent) {
      if (e.pointerId !== pointerId) return;
      const up = e.type === 'pointerup';
      if ((!up && !(e.buttons & 1)) || e.metaKey || e.ctrlKey || e.altKey || e.shiftKey ||
          (up && (!current() || document.querySelector(BLOCKED)))) return cancel();
      x = e.clientX;
      y = e.clientY;
      if (!lifted && Math.hypot(x - clientX, y - clientY) >= (touch ? 8 : 4)) {
        lifted = true;
        if (!up) {
          try { list.setPointerCapture?.(pointerId); } catch { return cancel(); }
        }
      }
      if (!up) {
        if (lifted) paint();
        return;
      }
      const to = lifted ? locate(list, target, x, y)?.index : undefined;
      finish(false);
      if (to !== undefined) commit(to);
      else if (!lifted && !touch && row.contains(e.target as Node)) row.focus({ preventScroll: true });
    }

    press.current = { current, cancel: (unmount) => finish(true, unmount) };
    const lost = (e: PointerEvent) => { if (e.pointerId === pointerId) cancel(); };
    window.addEventListener('pointermove', handle, options);
    window.addEventListener('pointerup', handle, options);
    window.addEventListener('pointercancel', lost, options);
    list.addEventListener('lostpointercapture', lost, options);
    window.addEventListener('blur', cancel, { signal: listeners.signal });
    window.addEventListener('contextmenu', cancel, options);
    document.addEventListener('visibilitychange', cancel, options);
    window.addEventListener('keydown', (e) => {
      if (e.key === 'Escape') {
        e.stopPropagation();
        e.preventDefault();
      }
      cancel();
    }, options);
  }

  function onClickCapture(event: MouseEvent<HTMLDivElement>) {
    if (!suppressClick.current || event.detail === 0) return;
    suppressClick.current = false;
    event.stopPropagation();
    event.preventDefault();
  }

  return {
    prepare, announcement, listProps: {
      onPointerDownCapture, onClickCapture,
      'data-pin-dragging': feedback ? (feedback.to ? 'move' : 'none') : undefined,
    },
    rowProps: (id: string) => ({
      'data-moving-pin': feedback?.source === id || undefined,
      'data-pin-drop': feedback?.to === id ? feedback.edge : undefined,
    }),
  };
}
