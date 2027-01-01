import { useCallback, useLayoutEffect, useRef, useState } from 'react';
import { ACCESS_MODE_STORAGE_KEY } from '../lib/accessMode';
import { DRAFTS_STORAGE_KEY, type DraftOwner, type DraftTransfer, type RetainedDraft } from '../lib/drafts';
import { PREFS_STORAGE_KEY } from '../lib/preferences';
import { sameQueueTarget } from '../lib/queueTarget';
import { SESSION_STATE_STORAGE_KEY } from '../lib/sessionState';

interface Props {
  chat?: DraftOwner;
  conflict?: RetainedDraft;
  retained: readonly RetainedDraft[];
  canKeep: boolean;
  full: boolean;
  empty: boolean;
  canReview: () => boolean;
  transfer: (action: DraftTransfer, current: () => boolean) => Promise<boolean>;
}

interface Review {
  item: RetainedDraft;
  index: number;
  conflict: boolean;
}

/** Render just the selected text, and only after explicit review. Leaving
 * the disclosure also invalidates any in-flight permission to move it. */
export function RetainedDrafts({ chat, conflict, retained, canKeep, full, empty, canReview, transfer }: Props) {
  const panel = useRef<HTMLDetailsElement>(null);
  const summary = useRef<HTMLElement>(null);
  const preview = useRef<HTMLPreElement>(null);
  const generation = useRef(0);
  const [review, select] = useState<Review>();
  const [status, setStatus] = useState<'ready' | 'working' | 'failed'>('ready');
  const working = status === 'working';
  const choices = conflict ? [conflict, ...retained] : retained;
  const item = review && choices[review.index];
  const shown = item && review.conflict === (!!conflict && review.index === 0) &&
    item.text === review.item.text && sameQueueTarget(item.owner, review.item.owner) ? review : undefined;

  const hide = useCallback(() => {
    generation.current++;
    select(undefined);
    setStatus('ready');
  }, []);
  useLayoutEffect(() => {
    if (!review) return;
    if (!shown) return hide();
    const leave = (event: Event) => {
      if (event.target instanceof Node && !panel.current?.contains(event.target)) hide();
    };
    const changed = (event: StorageEvent) => {
      if (event.key === null || event.key === DRAFTS_STORAGE_KEY || event.key === SESSION_STATE_STORAGE_KEY ||
          event.key === ACCESS_MODE_STORAGE_KEY || event.key === PREFS_STORAGE_KEY) hide();
    };
    document.addEventListener('focusin', leave);
    document.addEventListener('pointerdown', leave);
    window.addEventListener('blur', hide);
    window.addEventListener('pagehide', hide);
    document.addEventListener('visibilitychange', hide);
    window.addEventListener('storage', changed);
    return () => {
      generation.current++;
      document.removeEventListener('focusin', leave);
      document.removeEventListener('pointerdown', leave);
      window.removeEventListener('blur', hide);
      window.removeEventListener('pagehide', hide);
      document.removeEventListener('visibilitychange', hide);
      window.removeEventListener('storage', changed);
    };
  }, [review, shown, hide]);

  function reveal(index: number) {
    if (document.hidden || !choices[index] || !canReview()) return hide();
    generation.current++;
    setStatus('ready');
    select({ item: choices[index], index, conflict: !!conflict && index === 0 });
  }

  const keep = !!shown?.conflict;
  const original = !!shown && !keep && sameQueueTarget(shown.item.owner, chat);
  const available = empty && (keep ? canKeep : original && !conflict);
  async function submit() {
    if (!shown || !chat || !available || working || !canReview()) return;
    const ticket = ++generation.current;
    const current = () => ticket === generation.current && !document.hidden &&
      panel.current?.open === true && preview.current?.textContent === shown.item.text;
    setStatus('working');
    const saved = await transfer({ kind: keep ? 'keep' : 'restore', draft: shown.item, chat }, current);
    if (ticket !== generation.current) return;
    if (saved) hide();
    else setStatus('failed');
  }

  return (
    <details ref={panel} className="steer-recovery retained-drafts" open={!!shown} tabIndex={-1} onMouseDown={event => {
      // WebKit can focus the surrounding workbench on mouse down, closing
      // this disclosure before the pressed button receives its click.
      if (event.button !== 0 || !(event.target instanceof Element)) return;
      const control = event.target.closest<HTMLElement>('summary, button:not(:disabled)');
      if (!control) return;
      event.preventDefault();
      control.focus({ preventScroll: true });
    }} onKeyDown={event => {
      if (event.key === 'Escape' && shown) {
        event.preventDefault();
        event.stopPropagation();
        hide();
        summary.current?.focus({ preventScroll: true });
      } else if (event.key === 'Enter' || event.key === ' ') {
        event.stopPropagation();
        if (event.repeat || event.metaKey || event.ctrlKey || event.altKey || event.shiftKey ||
            event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) event.preventDefault();
      }
    }}>
      <summary ref={summary} onClick={event => {
        event.preventDefault();
        if (shown) hide();
        else reveal(0);
      }}>Review saved text</summary>
      {shown && (
        <div className="steer-recovery-body">
          {choices.length > 1 && (
            <div className="steer-recovery-actions retained-drafts-nav">
              <button type="button" className="button button-quiet" aria-label="Previous saved draft"
                disabled={working || !shown.index} onClick={() => reveal(shown.index - 1)}>Previous</button>
              <span role="status">{shown.index + 1} of {choices.length}</span>
              <button type="button" className="button button-quiet" aria-label="Next saved draft"
                disabled={working || shown.index + 1 === choices.length} onClick={() => reveal(shown.index + 1)}>Next</button>
            </div>
          )}
          <span className="muted">
            {original ? conflict ? 'Keep the other draft before restoring this one.'
              : available ? 'This is the original chat.' : 'Restore is available when this chat’s composer is empty.'
              : keep && canKeep ? 'This draft belongs to another chat or project. You can keep it here for review.'
                : 'This text came from another chat or project. You can select it here.'}
          </span>
          <pre ref={preview} className="steer-recovery-preview" tabIndex={0} role="region"
            aria-label="Saved draft" dir="auto">{shown.item.text}</pre>
          {((keep && canKeep) || original) && (
            <div className="steer-recovery-actions">
              <button type="button" className="button" disabled={working || !available} onClick={() => void submit()}>
                {working ? 'Checking draft…' : keep ? 'Keep saved text and start blank' : 'Restore draft'}
              </button>
            </div>
          )}
          {status === 'failed' && (
            <span role="alert">{keep && full
              ? 'All saved draft slots are in use. Restore a kept draft in its original chat to free a slot.'
              : 'Couldn’t verify or save the draft. Check the chat and available storage.'}</span>
          )}
        </div>
      )}
    </details>
  );
}
