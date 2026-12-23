import { useState } from 'react';
import type { PendingSteer } from '../lib/steerRecovery';
import type { Withdrawal } from '../lib/queueSteer';

export function WithdrawSteer({
  withdrawal, onWithdraw, queued, position, disabled,
}: {
  withdrawal: Withdrawal;
  onWithdraw: () => void;
  queued?: boolean;
  position?: number;
  disabled: boolean;
}) {
  const status = withdrawal.status;
  const unavailable = disabled || status !== 'ready';
  return (
    <div className="steer-withdrawal">
      <span role={status === 'ready' ? undefined : 'status'} className="muted">
        {status === 'waiting' ? 'Withdrawing…'
          : status === 'unconfirmed' ? 'Could not confirm withdrawal. Waiting for delivery.'
          : queued ? 'Keep this message in the paused queue.' : 'Keep the text here for review.'}
      </span>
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

/** A collapsed review keeps long instructions out of announcements and
 * leaves the unrelated draft usable while the model finishes its step. */
export function PendingSteers({
  items, disabled, onWithdraw,
}: {
  items: readonly PendingSteer[];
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
      <p className="muted">Withdraw a message before the next step takes it. Work already started continues.</p>
      {expanded && items.map((item, index) => (
        <div key={item.withdrawal.id} className="pending-steer">
          <pre tabIndex={0} className="steer-recovery-preview"
            aria-label={'Pending steer ' + (index + 1)}>{item.entry.delivery?.prompt}</pre>
          <WithdrawSteer withdrawal={item.withdrawal} position={index + 1}
            disabled={disabled} onWithdraw={() => onWithdraw(item)} />
        </div>
      ))}
    </details>
  );
}
