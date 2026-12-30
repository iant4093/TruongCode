import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { CornerDownRight, GitBranch, RefreshCw, Square, X } from 'lucide-react';
import {
  dismissSessionWorkers, listSessionWorkers, stopSessionWorker, type ActiveWorker, type WorkerActivity,
} from '../contract';
import { useDialogKeyboard } from '../lib/dialogKeyboard';
import { guardStopKey } from '../lib/sessionStop';
import { checkedWorkerActivity, type WorkerOwner } from '../lib/workerActivity';
import { getContextMenuRequest } from './ContextMenu';

interface Props {
  owner: WorkerOwner;
  syncing: boolean;
  current: () => boolean;
  onClose: () => void;
}

interface Panel {
  review?: WorkerActivity;
  pending?: 'list' | 'stop';
  confirming?: ActiveWorker;
  requested?: string[];
  error?: string;
}

function dismiss(review?: WorkerActivity) {
  if (review) void dismissSessionWorkers(review.review_id).catch(() => undefined);
}

export function WorkerActivityDialog({ owner, syncing, current, onClose }: Props) {
  const [panel, setPanel] = useState<Panel>({});
  const live = useRef<Panel | null>(panel);
  const dialog = useRef<HTMLDivElement>(null);
  const close = useRef<HTMLButtonElement>(null);
  const keep = useRef<HTMLButtonElement>(null);
  const trigger = useRef<string | null>(null);
  const { review, pending, confirming, requested, error } = panel;

  // Advance synchronously as well as in React. Two clicks before a render
  // cannot spend a ticket twice, or change a pending request's recipient.
  function advance(from: Panel, next: Panel) {
    if (live.current !== from || !current()) return false;
    live.current = next;
    setPanel(next);
    return true;
  }

  async function refresh() {
    const next: Panel = { review, requested, pending: 'list' };
    if (pending || confirming || !advance(panel, next)) return;
    try {
      const result = checkedWorkerActivity(owner.target, await listSessionWorkers(owner.target));
      if (!advance(next, { review: result })) dismiss(result);
    } catch {
      dismiss(review);
      advance(next, { error: 'Could not verify active workers. Refresh to try again.' });
    }
  }

  async function stop() {
    if (!confirming?.ticket || !review?.rows.includes(confirming) || pending) return;
    const next: Panel = { review, pending: 'stop' };
    if (!advance(panel, next)) return;
    try {
      const accepted = await stopSessionWorker(owner.target, review.review_id, confirming.id, confirming.ticket);
      if (accepted !== true) throw new Error();
      advance(next, { review, requested: [...(requested ?? []), confirming.id] });
    } catch {
      dismiss(review);
      advance(next, { error: 'Could not verify the stop request. Refresh to check worker activity.' });
    }
  }

  function cancel() {
    if (confirming) advance(panel, { review, requested });
    else if (live.current === panel) onClose();
  }

  useDialogKeyboard(dialog, { blocked: () => getContextMenuRequest() !== null, onCancel: cancel });
  useLayoutEffect(() => {
    if (syncing) return;
    live.current = panel;
    // A Strict Mode mount rehearsal must not start two native reviews.
    queueMicrotask(() => { if (live.current === panel) void refresh(); });
    return () => {
      dismiss(live.current?.review);
      live.current = null;
    };
  }, [syncing]);

  useEffect(() => {
    if (confirming) {
      window.addEventListener('blur', cancel);
      return () => window.removeEventListener('blur', cancel);
    }
    if (!review || pending) return;
    // Poll only a visible dialog, never replace a review under confirmation.
    const timer = window.setInterval(() => {
      if (!document.hidden) void refresh();
    }, 5000);
    return () => window.clearInterval(timer);
  }, [panel]);

  useLayoutEffect(() => {
    if (confirming) {
      keep.current?.focus();
      return;
    }
    const prior = trigger.current && !pending && dialog.current?.querySelector<HTMLButtonElement>(
      '[data-worker-stop="' + trigger.current + '"]');
    if (prior) prior.focus();
    else if (!dialog.current?.contains(document.activeElement)) close.current?.focus({ preventScroll: true });
    trigger.current = null;
  }, [panel]);

  return <div className="modal-backdrop" onMouseDown={(event) => {
    if (event.target === event.currentTarget) cancel();
  }}>
    <div className="panel confirm-dialog worker-activity" role="dialog" aria-modal="true"
      aria-labelledby="worker-activity-title" ref={dialog} tabIndex={-1}
      onKeyDown={(event) => {
        if (event.repeat && (event.key === 'Enter' || event.key === ' ')) event.preventDefault();
        // WebKit may skip buttons entirely unless full keyboard access is
        // enabled. The shared trap handles wrapping at the panel edges.
        if (event.key === 'Tab' && !event.defaultPrevented) {
          const buttons = Array.from(event.currentTarget.querySelectorAll<HTMLButtonElement>('button:enabled'));
          const index = buttons.findIndex((button) => button === document.activeElement);
          event.preventDefault();
          buttons[index + (event.shiftKey ? -1 : 1)]?.focus();
        }
        if (event.key === 'F5') {
          event.preventDefault();
          if (!event.repeat) void refresh();
        }
      }}>
      <header className="worker-activity-head">
        <GitBranch size={17} aria-hidden="true" />
        <h3 id="worker-activity-title">Active workers</h3>
        <button type="button" className="icon-button" aria-label="Refresh workers" title="Refresh workers (F5)"
          disabled={syncing || !!confirming || pending === 'stop'} aria-disabled={syncing || !!pending || !!confirming}
          onClick={() => void refresh()}>
          <RefreshCw size={15} aria-hidden="true" />
        </button>
        <button type="button" className="icon-button" ref={close} aria-label={confirming ? 'Cancel worker stop' : 'Close active workers'}
          onClick={cancel}>
          <X size={15} aria-hidden="true" />
        </button>
      </header>
      {confirming ? (
        <section className="worker-activity-confirm" aria-label="Confirm worker stop">
          <p role="alert">Stop this background worker?</p>
          <code className="mono">{confirming.id}</code>
          <p>The parent chat and other workers will keep running.</p>
          <div>
            <button type="button" className="button" ref={keep} onClick={cancel}>Keep running</button>
            <button type="button" className="button button-danger" onKeyDown={guardStopKey}
              onClick={(event) => { if (event.detail < 2) void stop(); }}>Stop worker</button>
          </div>
        </section>
      ) : error ? <p role="alert">{error}</p> : (
        <>
          {!!review?.rows.length && (
            <ul className="worker-activity-list" aria-label="Workers running in this chat">
              {review.rows.map((row) => (
                <li key={row.id} className={row.parent_id ? 'worker-activity-helper' : undefined}>
                  {row.parent_id && <CornerDownRight size={14} aria-hidden="true" />}
                  <div>
                    <span>{row.mode === 'explore' ? 'Explore' : row.mode === 'plan' ? 'Plan' : 'Build'} · {
                      requested?.includes(row.id) ? 'Stop requested' : row.ticket ? 'Background' : 'Running'}
                      {row.parent_id && <span className="sr-only"> for worker {row.parent_id}</span>}
                    </span>
                    <code className="mono">{row.id}</code>
                  </div>
                  {row.ticket && !requested?.includes(row.id) && (
                    <button type="button" className="button button-quiet button-danger-quiet"
                      data-worker-stop={row.id} aria-label={'Stop worker ' + row.id} disabled={pending === 'stop'} aria-disabled={!!pending}
                      onKeyDown={guardStopKey}
                      onClick={(event) => {
                        if (event.detail < 2 && !pending && advance(panel, { review, confirming: row, requested })) {
                          trigger.current = row.id;
                        }
                      }}>
                      <Square size={12} aria-hidden="true" />Stop…
                    </button>
                  )}
                </li>
              ))}
            </ul>
          )}
          <p role="status">{pending === 'stop' ? 'Requesting stop…' : !review ? 'Loading workers…'
            : requested ? 'Stop requested. Checking activity…'
            : review.truncated ? 'Some workers may be missing from this large chat.'
            : review.rows.length ? 'Only background workers can be stopped individually.'
            : 'No active workers in this chat.'}</p>
        </>
      )}
    </div>
  </div>;
}
