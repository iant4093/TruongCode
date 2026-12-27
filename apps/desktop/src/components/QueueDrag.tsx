import { useCallback, useId, useLayoutEffect, useRef, useState, type KeyboardEvent, type PointerEvent } from 'react';
import { GripVertical } from 'lucide-react';
import type { QueuedPrompt, QueueDirection } from '../lib/followups';
import { liftQueueRow, queueOffset, type QueueLift, type QueueRow } from '../lib/queueDrag';
import { visibleQueueAction } from '../lib/queueFocus';

type Reorder = (item: QueuedPrompt, position: number) => void;
type SteerReview = { canReview(item: QueuedPrompt): boolean; review(item: QueuedPrompt): void };
type Gesture = {
  button: HTMLButtonElement;
  order: readonly QueuedPrompt[];
  release: () => void;
  list: HTMLOListElement;
  rows: QueueRow[];
  from: number;
  move: QueueLift | null;
  review: boolean;
  pointer?: { id: number; start: number; x: number; y: number; scroll: number; frame: number };
};

function ready(gesture: Gesture) {
  const { list, button, from } = gesture;
  return !document.hidden && document.activeElement === button && button.isConnected && !button.disabled &&
    !button.closest('[inert], [hidden]') && list.children[from]?.contains(button);
}

export function watchQueueGesture(cancel: () => void) {
  window.addEventListener('blur', cancel);
  window.addEventListener('resize', cancel);
  document.addEventListener('visibilitychange', cancel);
  document.addEventListener('contextmenu', cancel, true);
  return () => {
    window.removeEventListener('blur', cancel);
    window.removeEventListener('resize', cancel);
    document.removeEventListener('visibilitychange', cancel);
    document.removeEventListener('contextmenu', cancel, true);
  };
}

function reveal(list: HTMLOListElement, top: number, height: number) {
  if (top < list.scrollTop) list.scrollTop = top;
  else if (top + height > list.scrollTop + list.clientHeight) list.scrollTop = top + height - list.clientHeight;
}

export function useQueueDrag(
  items: readonly QueuedPrompt[], disabled: boolean, onMove: (id: string, direction: QueueDirection) => void,
  onReorder?: Reorder, steer?: SteerReview,
) {
  const hint = useId();
  const list = useRef<HTMLOListElement>(null);
  const active = useRef<Gesture | null>(null);
  const pointerDrag = useCallback((button: HTMLButtonElement) =>
    active.current?.button === button && !!active.current.pointer, []);
  const [lift, setLift] = useState<QueueLift | null>(null);
  const [review, setReview] = useState(false);
  const canReview = (index: number) => !!items[index] && !!steer?.canReview(items[index]);
  const [moved, setMoved] = useState<{ expected: QueuedPrompt[]; source: HTMLButtonElement; to: number } | null>(null);
  const [notice, setNotice] = useState('');

  useLayoutEffect(() => { setNotice(''); }, [items, disabled, onReorder]);

  // A keyed row can lose focus when React moves it. At the list boundary
  // the arrow that had focus also becomes disabled. Keep the same prompt.
  useLayoutEffect(() => {
    if (!moved) return;
    setMoved(null);
    const { expected, source, to } = moved;
    const row = list.current?.children[to];
    if (disabled || !list.current || !(row instanceof HTMLElement) || !row.contains(source) ||
        !source.isConnected || source.closest('[hidden], [inert]') ||
        (document.activeElement !== source && document.activeElement !== document.body) ||
        expected.length !== items.length || !items.every((item, i) => item === expected[i])) return;
    const next = source.disabled ? row.querySelector<HTMLButtonElement>('[data-queue-handle]') : source;
    next?.focus({ preventScroll: true });
    reveal(list.current, row.offsetTop, row.offsetHeight);
    setNotice('Moved to position ' + (to + 1) + ' of ' + items.length + '.');
  }, [moved, items, disabled]);

  function remember(source: HTMLButtonElement, from: number, to: number) {
    if (document.activeElement !== source) return;
    const expected = items.slice();
    expected.splice(from, 1);
    expected.splice(to, 0, items[from]);
    setMoved({ expected, source, to });
  }

  function finish(drop = false) {
    const gesture = active.current;
    if (!gesture) return;
    active.current = null;
    gesture.release();
    const { button, pointer, from, move } = gesture;
    if (pointer) {
      if (pointer.frame) cancelAnimationFrame(pointer.frame);
      if (button.hasPointerCapture?.(pointer.id)) button.releasePointerCapture(pointer.id);
    }
    setLift(null);
    setReview(false);
    if (drop && move && (from !== move.to || gesture.review) && !disabled && onReorder && ready(gesture) &&
        gesture.order.length === items.length && items.every((row, i) => gesture.order[i] === row)) {
      if (gesture.review) {
        if (canReview(from)) steer?.review(items[from]);
        return;
      }
      remember(button, from, move.to);
      onReorder(items[from], move.to);
    } else if (move && ready(gesture)) {
      reveal(gesture.list, gesture.rows[from].top, gesture.rows[from].height);
      setNotice('Order unchanged.');
    }
  }

  useLayoutEffect(() => () => finish(), [items, onReorder, disabled, steer]);

  function start(button: HTMLButtonElement, from: number, event?: PointerEvent<HTMLButtonElement>) {
    const node = list.current;
    if (!node || disabled || !onReorder || active.current || !visibleQueueAction(button) || (items.length < 2 && !canReview(from)) ||
        node.children.length !== items.length || !node.children[from]?.contains(button)) return;
    button.focus({ preventScroll: true });
    if (document.activeElement !== button) return;
    if (event) {
      try { button.setPointerCapture(event.pointerId); } catch { return; }
    }
    const rows = Array.from(node.children, row => ({
      top: (row as HTMLElement).offsetTop, height: (row as HTMLElement).offsetHeight,
    }));
    const gesture: Gesture = { button, rows, from, list: node, move: null, order: items.slice(),
      review: false, release: watchQueueGesture(() => finish()) };
    if (event) {
      gesture.pointer = { id: event.pointerId, start: event.clientY, x: event.clientX,
        y: event.clientY, scroll: node.scrollTop, frame: 0 };
    } else {
      gesture.move = liftQueueRow(rows, from, { to: from });
      setLift(gesture.move);
    }
    active.current = gesture;
    setNotice('');
  }

  function movePointer(gesture: Gesture) {
    const { pointer, list, rows, from } = gesture;
    if (!pointer || active.current !== gesture) return;
    if (!ready(gesture)) return finish();
    if (!gesture.move && Math.abs(pointer.y - pointer.start) < 4) return;
    const target = canReview(from) && list.parentElement?.querySelector('.followup-queue-head');
    gesture.review = !!target && target.contains(document.elementFromPoint(pointer.x, pointer.y));
    setReview(gesture.review);
    const rect = list.getBoundingClientRect();
    const scale = list.currentCSSZoom || (list.offsetHeight && rect.height / list.offsetHeight) || 1;
    const delta = (pointer.y - pointer.start) / scale + list.scrollTop - pointer.scroll;
    gesture.move = liftQueueRow(rows, from, { delta });
    setLift(gesture.move);
    // Keep the top and bottom slots reachable even in a three-row compact list.
    const step = pointer.y < rect.top + 14 ? -6 : pointer.y > rect.bottom - 14 ? 6 : 0;
    if (pointer.frame) cancelAnimationFrame(pointer.frame);
    pointer.frame = 0;
    if (!step || gesture.review) return;
    pointer.frame = requestAnimationFrame(() => {
      pointer.frame = 0;
      if (active.current !== gesture || !ready(gesture)) return;
      const previous = list.scrollTop;
      list.scrollTop += step;
      if (list.scrollTop !== previous) movePointer(gesture);
    });
  }

  function cancelPointer(event: PointerEvent<HTMLButtonElement>) {
    const gesture = active.current;
    if (gesture?.button === event.currentTarget && gesture.pointer?.id === event.pointerId) finish();
  }

  function onKey(event: KeyboardEvent<HTMLButtonElement>, from: number) {
    if (event.nativeEvent.isComposing || event.keyCode === 229 || event.altKey || event.ctrlKey || event.metaKey) return;
    const gesture = active.current;
    const key = event.key;
    const pick = key === ' ' || key === 'Enter';
    if (!gesture && (!pick || event.shiftKey)) return;
    if (gesture && !pick && !['Escape', 'Tab', 'ArrowUp', 'ArrowDown', 'Home', 'End'].includes(key)) return;
    event.preventDefault();
    event.stopPropagation();
    if (!gesture) {
      if (!event.repeat) start(event.currentTarget, from);
      return;
    }
    if (key === 'Escape' || !ready(gesture)) return finish();
    if (gesture.pointer || !gesture.move) return;
    if (!visibleQueueAction(gesture.button)) return finish();
    if (pick || key === 'Tab') {
      if (!event.repeat) finish(true);
      return;
    }
    // The extra slot before the first prompt opens the normal review.
    // Home and End always stay within the queue.
    const leaving = gesture.review;
    gesture.review = canReview(from) && key === 'ArrowUp' && gesture.move.to === 0;
    setReview(gesture.review);
    const to = key === 'Home' || (leaving && key === 'ArrowDown') ? 0 : key === 'End' ? items.length - 1 :
      gesture.move.to + (key === 'ArrowUp' ? -1 : 1);
    gesture.move = liftQueueRow(gesture.rows, from, { to });
    setLift(gesture.move);
    const row = gesture.rows[from];
    reveal(gesture.list, row.top + gesture.move.offset, row.height);
  }

  return {
    list,
    pointerDrag,
    steerDrop: lift && canReview(lift.from) ? (review ? 'selected' : 'available') : undefined,
    help: onReorder && (items.length > 1 || canReview(0)) && <>
      <span className="sr-only" id={hint}>
        Drag to reorder, or press Space or Enter to pick up. Move with the arrow keys, Home or End.
        Press Space, Enter or Tab to drop, or Escape to cancel.
        {steer && items.some(steer.canReview) && ' Move up from the first position to review eligible prompts for this turn.'}
      </span>
      <span role="status" className="sr-only">{review ? 'Review to steer this turn. Confirmation required.' : lift
        ? 'Moving prompt ' + (lift.from + 1) + ' to position ' + (lift.to + 1) + ' of ' + items.length + '.' : notice}</span>
    </>,
    rowProps(index: number) {
      const offset = queueOffset(lift, index);
      return {
        'data-queue-lifted': lift?.from === index ? '' : undefined,
        style: offset ? { transform: 'translateY(' + offset + 'px)' } : undefined,
      };
    },
    move(source: HTMLButtonElement, from: number, direction: QueueDirection) {
      if (disabled || active.current) return;
      remember(source, from, from + (direction === 'up' ? -1 : 1));
      onMove(items[from].id, direction);
    },
    handle(index: number) {
      const position = index + 1;
      if (!onReorder || (items.length < 2 && !canReview(index))) {
        return <span className="followup-queue-index" aria-hidden="true">{position}</span>;
      }
      return (
        <button type="button" className="followup-queue-index" data-queue-handle disabled={disabled}
          title={canReview(index) ? 'Drag to the queue header to review steering this turn' : 'Drag to reorder'}
          aria-label={'Move queued prompt ' + position}
          aria-describedby={hint} aria-pressed={lift?.from === index}
          onKeyDown={event => onKey(event, index)}
          onClick={event => {
            if (event.detail || event.ctrlKey || event.metaKey || event.altKey || event.shiftKey) return;
            if (active.current) finish(!active.current.pointer);
            else start(event.currentTarget, index);
          }}
          onPointerDown={event => {
            if (!event.isPrimary || event.button !== 0 || event.ctrlKey || event.altKey || event.metaKey || event.shiftKey) return;
            event.preventDefault();
            start(event.currentTarget, index, event);
          }}
          onPointerMove={event => {
            const gesture = active.current;
            if (gesture?.pointer?.id !== event.pointerId || gesture.button !== event.currentTarget) return;
            gesture.pointer.x = event.clientX;
            gesture.pointer.y = event.clientY;
            movePointer(gesture);
          }}
          onPointerUp={event => {
            const gesture = active.current;
            if (gesture?.pointer?.id !== event.pointerId || gesture.button !== event.currentTarget) return;
            const rect = gesture.list.getBoundingClientRect();
            gesture.pointer.x = event.clientX;
            gesture.pointer.y = event.clientY;
            movePointer(gesture);
            finish(!event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey &&
              (gesture.review || (event.clientX >= rect.left && event.clientX <= rect.right &&
              event.clientY >= rect.top - 14 && event.clientY <= rect.bottom + 14)));
          }}
          onLostPointerCapture={cancelPointer} onPointerCancel={cancelPointer}
          onBlur={event => { if (active.current?.button === event.currentTarget) finish(); }}>
          <span>{position}</span><GripVertical size={13} aria-hidden="true" />
        </button>
      );
    },
  };
}
