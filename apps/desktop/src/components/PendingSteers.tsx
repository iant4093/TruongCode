import { useId, useLayoutEffect, useRef, useState, type PointerEvent, type ReactNode } from 'react';
import { GripVertical } from 'lucide-react';
import { plainDirectSteer, type PendingSteer } from '../lib/steerRecovery';
import type { Withdrawal } from '../lib/queueSteer';
import type { QueuedPrompt } from '../lib/followups';
import { watchQueueGesture } from './QueueDrag';

export interface SteerMove {
  items: readonly QueuedPrompt[];
  confirm: (row: PendingSteer, position: number) => void;
}

export function WithdrawSteer({
  withdrawal, onWithdraw, queued, position, disabled, children,
}: {
  withdrawal: Withdrawal;
  onWithdraw: () => void;
  queued?: boolean;
  position?: number;
  disabled: boolean;
  children?: ReactNode;
}) {
  const status = withdrawal.status;
  const unavailable = disabled || status !== 'ready';
  return (
    <div className="steer-withdrawal">
      {children ?? <span role={status === 'ready' ? undefined : 'status'} className="muted">
        {status === 'waiting' ? 'Withdrawing…'
          : status === 'unconfirmed' ? 'Could not confirm withdrawal. Waiting for delivery.'
          : queued ? 'Keep this message in the paused queue.' : 'Keep the text here for review.'}
      </span>}
      <button type="button" className="button button-quiet"
        aria-label={queued ? 'Withdraw steer to paused queue' : 'Withdraw steer ' + position}
        aria-disabled={unavailable}
        onClick={(event) => {
          if (!unavailable && event.detail <= 1) onWithdraw();
        }}>
        Withdraw
      </button>
    </div>
  );
}

// A drag chooses a place to review. It cannot withdraw, persist or send.
// Only the actual, visible queue owned by this composer supplies positions.
function positionAt(button: HTMLElement, items: readonly QueuedPrompt[], x: number, y: number) {
  const over = document.elementFromPoint(x, y);
  if (!over || over.closest('[inert],[hidden],[aria-hidden="true"]')) return;
  if (button.parentElement?.querySelector('[data-queue-end]')?.contains(over)) return items.length;
  const queue = button.closest('.composer-dock')?.querySelector('.followup-queue');
  if (!queue?.contains(over)) return;
  if (over.closest('.followup-queue-head')) return items.length;
  const row = over.closest<HTMLElement>('[data-queue-item]');
  if (!row || row.closest('.followup-queue-list')?.children.length !== items.length) return;
  const index = items.findIndex(item => item.id === row.dataset.queueItem);
  if (index < 0 || row.dataset.queueIndex !== String(index)) return;
  const rect = row.getBoundingClientRect();
  return index + Number(y >= rect.top + rect.height / 2);
}

type Press = { id: number; x: number; y: number; lifted: boolean };

function MoveSteer({ move, row, position, onWithdraw }: {
  move: SteerMove; row: PendingSteer; position: number; onWithdraw: () => void;
}) {
  const handle = useRef<HTMLButtonElement>(null);
  const notice = useRef<HTMLDivElement>(null);
  const hint = useId();
  const pointer = useRef<Press | null>(null);
  const [lift, setLift] = useState<{ to?: number }>();
  const [review, setReview] = useState<number>();
  const last = move.items.length;
  const restore = useRef(false);
  function cancel() {
    const press = pointer.current;
    pointer.current = null;
    if (press && handle.current?.hasPointerCapture?.(press.id)) handle.current.releasePointerCapture(press.id);
    setLift(undefined);
    setReview(undefined);
  }
  useLayoutEffect(() => () => cancel(), [row, move]);
  const active = !!lift || review !== undefined;
  useLayoutEffect(() => active ? watchQueueGesture(cancel) : undefined, [active]);
  useLayoutEffect(() => {
    if (review !== undefined) {
      notice.current?.focus();
      notice.current?.parentElement?.scrollIntoView?.({ block: 'nearest' });
    }
    else if (restore.current && document.activeElement === document.body) handle.current?.focus();
    restore.current = false;
  }, [review !== undefined]);

  function drop(to?: number) {
    const valid = document.activeElement === handle.current && handle.current?.isConnected &&
      !handle.current.closest('[inert],[hidden],details:not([open])') && !document.hidden;
    cancel();
    if (valid && to !== undefined) setReview(to);
  }
  function point(event: PointerEvent<HTMLButtonElement>, press: Press) {
    if (Math.hypot(press.x - event.clientX, press.y - event.clientY) >= 4) press.lifted = true;
    return press.lifted ? positionAt(event.currentTarget, move.items, event.clientX, event.clientY) : last;
  }
  function cancelReview() {
    restore.current = true;
    cancel();
  }
  if (row.withdrawal.status !== 'ready') return (
    <WithdrawSteer withdrawal={row.withdrawal} position={position} disabled onWithdraw={onWithdraw} />
  );
  if (review !== undefined) return (
    <div className="steer-move-review" onKeyDown={event => {
      if (event.key !== 'Escape') return;
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat && !event.nativeEvent.isComposing && event.keyCode !== 229) cancelReview();
    }}>
      <div tabIndex={-1} id={hint} ref={notice}>
        Withdraw this steer and save it in this chat’s paused queue? It will stay on this device after restart.
      </div>
      <label>Position <select value={review} onChange={event => setReview(Number(event.currentTarget.value))}>
        {Array.from({ length: last + 1 }, (_, i) =>
          <option key={i} value={i}>{i + 1} of {last + 1}</option>)}
      </select></label>
      <button type="button" className="button button-quiet" onClick={cancelReview}>Cancel</button>
      <button type="button" className="button" aria-describedby={hint} onClick={event => {
        if (event.detail > 1 || event.altKey || event.ctrlKey || event.shiftKey || event.metaKey ||
            !event.currentTarget.isConnected || event.currentTarget.closest('[inert],[hidden],details:not([open])')) return;
        move.confirm(row, review);
      }}>Withdraw and save</button>
    </div>
  );
  return (
    <WithdrawSteer withdrawal={row.withdrawal} position={position} disabled={false} onWithdraw={onWithdraw}>
      <button className="button button-quiet steer-queue-grip" ref={handle} type="button"
        aria-label={'Move pending steer ' + position + ' to queue'} aria-describedby={hint}
        aria-pressed={!!lift} title="Drag to the queue or click to choose a position"
        onKeyDown={event => {
          const key = event.key;
          const pick = key === ' ' || key === 'Enter';
          if (!pick && (!lift || !['ArrowUp', 'ArrowDown', 'Home', 'End', 'Escape', 'Tab'].includes(key))) return;
          event.preventDefault();
          event.stopPropagation();
          if (event.nativeEvent.isComposing || event.keyCode === 229 || event.altKey ||
              event.shiftKey || event.metaKey || event.ctrlKey) return;
          if (key === 'Escape') return cancel();
          if (pointer.current) return;
          if (pick || key === 'Tab') {
            if (!event.repeat) {
              if (lift) drop(lift.to);
              else setLift({ to: last });
            }
            return;
          }
          setLift({ to: key === 'Home' ? 0 : key === 'End' ? last :
            Math.min(last, Math.max(0, (lift?.to ?? last) + (key === 'ArrowUp' ? -1 : 1))) });
        }}
        onClick={event => {
          if (!event.detail && !pointer.current) {
            event.currentTarget.focus();
            drop(lift?.to ?? last);
          }
        }}
        onPointerDown={event => {
          if (lift || !event.isPrimary || event.button || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
          event.preventDefault();
          event.currentTarget.focus({ preventScroll: true });
          try { event.currentTarget.setPointerCapture(event.pointerId); } catch { return; }
          pointer.current = { id: event.pointerId, x: event.clientX, y: event.clientY, lifted: false };
          setLift({});
        }}
        onPointerMove={event => {
          const press = pointer.current;
          if (press?.id === event.pointerId) setLift({ to: point(event, press) });
        }}
        onPointerUp={event => {
          const press = pointer.current;
          if (press?.id === event.pointerId) drop(event.altKey || event.metaKey || event.ctrlKey || event.shiftKey
            ? undefined : point(event, press));
        }}
        onLostPointerCapture={() => { if (pointer.current) cancel(); }}
        onPointerCancel={cancel} onBlur={() => { if (lift) cancel(); }}>
        <GripVertical size={13} aria-hidden="true" /> Queue
      </button>
      <span className="sr-only" id={hint}>
        Drag to a position, or press Space or Enter and choose with arrows, Home or End.
        Drop with Space, Enter or Tab to review before saving. Escape cancels.
      </span>
      <span className="steer-queue-slot muted" data-queue-end={lift ? '' : undefined} role="status">
        {!lift ? 'Review before saving.' : lift.to === undefined ? 'Drop here to queue last'
          : 'Queue position ' + (lift.to + 1) + ' of ' + (last + 1)}
      </span>
    </WithdrawSteer>
  );
}

/** A collapsed review keeps long instructions out of announcements and
 * leaves the unrelated draft usable while the model finishes its step. */
export function PendingSteers({
  items, disabled, onWithdraw, move,
}: {
  items: readonly PendingSteer[];
  move?: SteerMove;
  disabled: boolean;
  onWithdraw: (item: PendingSteer) => void;
}) {
  const [expanded, setExpanded] = useState(false);
  return (
    <details className="pending-steers" onToggle={(event) => setExpanded(event.currentTarget.open)} onKeyDown={(event) => {
      if ((event.key === 'Enter' || event.key === ' ') &&
          (event.repeat || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229 ||
            event.ctrlKey || event.metaKey || event.altKey || event.shiftKey)) {
        event.preventDefault();
        event.stopPropagation();
      }
    }}>
      <summary>{items.length === 1 ? 'Pending steer' : 'Pending steers (' + items.length + ')'} · Review</summary>
      <p className="muted">Withdraw before the next step. Current work continues.</p>
      {expanded && items.map((item, index) => (
        <div key={item.withdrawal.id} className="pending-steer">
          <pre tabIndex={0} className="steer-recovery-preview"
            aria-label={'Pending steer ' + (index + 1)}>{item.entry.delivery?.prompt}</pre>
          {move && !disabled && item.kind === 'direct' && plainDirectSteer(item.entry)
            ? <MoveSteer move={move} row={item} position={index + 1} onWithdraw={() => onWithdraw(item)} />
            : <WithdrawSteer withdrawal={item.withdrawal} position={index + 1}
                disabled={disabled} onWithdraw={() => onWithdraw(item)} />}
        </div>
      ))}
    </details>
  );
}
