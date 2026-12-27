import { useLayoutEffect, useRef, useState } from 'react';
import { useDialogKeyboard } from '../lib/dialogKeyboard';
import { SNOOZE_OPTIONS, type ReplySnooze, type SnoozedTab, type SnoozeFor } from '../lib/tabSnooze';

export function returnTime(at: number) {
  return new Date(at).toLocaleString(undefined, { weekday: 'short', month: 'short', day: 'numeric',
    hour: 'numeric', minute: '2-digit' });
}

export type SnoozeChoice = { duration: SnoozeFor | 'reply' } | { tab: SnoozedTab; cancel: boolean };

export function TabSnoozeDialog({ target, rows, full, onChoose, onDismiss }: {
  full: boolean;
  target: { title: string; active: boolean; last: boolean; reply?: boolean } | null;
  rows: { tab: SnoozedTab; title: string; reply?: ReplySnooze['state'] }[];
  onChoose: (choice: SnoozeChoice) => Promise<void>;
  onDismiss: () => void;
}) {
  const panel = useRef<HTMLDivElement>(null);
  const close = useRef<HTMLButtonElement>(null);
  const [busy, setBusy] = useState(false);
  useDialogKeyboard(panel, { blocked: () => false, onCancel: onDismiss });
  useLayoutEffect(() => { close.current?.focus(); }, []);
  async function choose(choice: SnoozeChoice) {
    if (busy) return;
    setBusy(true);
    try {
      await onChoose(choice);
    } finally {
      setBusy(false);
    }
  }

  return <div className="modal-backdrop" onMouseDown={(e) => {
    if (e.target === e.currentTarget) onDismiss();
  }}>
    <div className="panel confirm-dialog tab-snooze-dialog" ref={panel}
      role="dialog" aria-modal="true" aria-labelledby="tab-snooze-title" aria-describedby="tab-snooze-description"
      onKeyDown={(e) => {
        e.stopPropagation();
        if ((e.key === 'Enter' || e.key === ' ') &&
            (e.repeat || e.nativeEvent.isComposing || e.keyCode === 229)) e.preventDefault();
      }}>
      <h3 id="tab-snooze-title">{target ? 'Snooze tab' : 'Snoozed tabs'}</h3>
      {target && <strong><bdi>{target.title}</bdi></strong>}
      <p id="tab-snooze-description">
        {target ? target.active
          ? target.last ? 'Closing this tab opens Home. ' : 'Closing this tab opens a nearby chat in this workspace. '
          : 'This tab will close temporarily. '
          : 'Cancel a return to keep the tab closed. '}
        Tabs return without switching chats when this window is in focus and there’s space.
        {' '}Returns expire after seven days.
      </p>
      {!target && full && <p role="status">The tab strip is full. Close a tab to make room.</p>}
      {target ? <div className="snooze-options">
        {target.reply && <button type="button" className="button snooze-reply" disabled={busy}
          onClick={() => void choose({ duration: 'reply' })}>
          Until this reply finishes
          <span>Also returns when input is needed or after 1 hour. After a restart, only the timer applies.</span>
        </button>}
        {SNOOZE_OPTIONS.map(([duration, label]) => <button type="button" className="button"
          key={duration} disabled={busy} onClick={() => void choose({ duration })}>{label}</button>)}
      </div> : <ul className="snooze-list">
        {rows.map(({ tab, title, reply }) => <li key={tab.id}>
          <div><strong><bdi>{title}</bdi></strong>
            <span>{tab.id.includes('~') && 'View ' + tab.id.split('~')[1] + ' · '}
              {reply === 'running' ? 'Reply ends or ' : reply ? 'Ready · ' : ''}{returnTime(tab.wakeAt)}</span>
            {full && (tab.wakeAt <= Date.now() || (reply && reply !== 'running')) && <span> · Waiting for space</span>}
          </div>
          <button type="button" className="button" disabled={busy || full}
            aria-label={'Return now · ' + title + ' · View ' + (tab.id.split('~')[1] ?? '1')} onClick={() => void choose({ tab, cancel: false })}>Return now</button>
          <button type="button" className="button button-quiet" disabled={busy}
            aria-label={'Cancel return · ' + title + ' · View ' + (tab.id.split('~')[1] ?? '1')} onClick={() => void choose({ tab, cancel: true })}>Cancel return</button>
        </li>)}
      </ul>}
      <div className="dialog-actions">
        {busy && <span role="status">Checking tab…</span>}
        <button type="button" className="button button-quiet" ref={close} onClick={onDismiss}>
          {target ? 'Cancel' : 'Done'}
        </button>
      </div>
    </div>
  </div>;
}
