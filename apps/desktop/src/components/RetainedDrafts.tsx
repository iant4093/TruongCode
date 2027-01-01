import { useCallback, useLayoutEffect, useRef, useState, type KeyboardEvent } from 'react';
import { ACCESS_MODE_STORAGE_KEY } from '../lib/accessMode';
import {
  DRAFTS_STORAGE_KEY, sameRetainedDraft, type DraftOwner, type DraftTransfer, type RetainedDraft,
} from '../lib/drafts';
import { PREFS_STORAGE_KEY } from '../lib/preferences';
import { sameQueueTarget } from '../lib/queueTarget';
import { SESSION_STATE_STORAGE_KEY } from '../lib/sessionState';

interface Props {
  chat?: DraftOwner;
  conflict?: RetainedDraft;
  retained: readonly RetainedDraft[];
  canKeep: boolean;
  full: boolean;
  activeFull: boolean;
  manage: () => void;
  empty: boolean;
  canReview: () => boolean;
  transfer: (action: DraftTransfer, current: () => boolean) => Promise<boolean>;
}

interface Review {
  item: RetainedDraft;
  index: number;
  conflict: boolean;
  versions: readonly RetainedDraft[];
  compare?: number;
}

// WebKit can focus a long review without scrolling it on plain arrows.
// Keep modified keys for native selection and let the page own its edges.
export function scrollDraftReview(event: KeyboardEvent<HTMLElement>) {
  if (event.defaultPrevented || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey ||
      event.nativeEvent.isComposing || (event.key !== 'ArrowDown' && event.key !== 'ArrowUp')) return;
  const box = event.currentTarget;
  const next = Math.max(0, Math.min(box.scrollHeight - box.clientHeight,
    box.scrollTop + (event.key === 'ArrowDown' ? 40 : -40)));
  if (next === box.scrollTop) return;
  event.preventDefault();
  event.stopPropagation();
  box.scrollTop = next;
}

/** Render just the selected text, and only after explicit review. Leaving
 * the disclosure also invalidates any in-flight permission to move it. */
export function RetainedDrafts({
  chat, conflict, retained, canKeep, full, activeFull, manage, empty, canReview, transfer,
}: Props) {
  const panel = useRef<HTMLDetailsElement>(null);
  const summary = useRef<HTMLElement>(null);
  const preview = useRef<HTMLPreElement>(null);
  const generation = useRef(0);
  const [review, select] = useState<Review>();
  const [status, setStatus] = useState<'ready' | 'working' | 'failed'>('ready');
  const working = status === 'working';
  const choices = conflict ? [conflict, ...retained] : retained;
  const item = review && choices[review.index];
  const versions = item && retained.filter(kept => sameQueueTarget(kept.owner, item.owner));
  const shown = item && versions && review.conflict === (!!conflict && review.index === 0) &&
    sameRetainedDraft(item, review.item) && versions.length === review.versions.length &&
    versions.every((version, i) => sameRetainedDraft(version, review.versions[i])) ? review : undefined;
  const prior = shown?.compare === undefined ? undefined : shown.versions[shown.compare];
  const displayed = prior ?? shown?.item;

  const hide = useCallback(() => {
    generation.current++;
    select(undefined);
    setStatus('ready');
  }, []);
  useLayoutEffect(() => {
    if (!review) return;
    if (!shown) return hide();
    if (preview.current) preview.current.scrollTop = 0;
    if (shown.compare !== undefined) preview.current?.focus();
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
    const item = choices[index];
    select({ item, index, conflict: !!conflict && index === 0,
      versions: retained.filter(kept => sameQueueTarget(kept.owner, item.owner)) });
  }

  const keep = !!shown?.conflict;
  const original = !!shown && !keep && sameQueueTarget(shown.item.owner, chat);
  const available = empty && (keep ? canKeep : original && !conflict && !activeFull);
  const multiple = keep && shown.versions.length > 0;
  const identical = multiple && shown.versions.some(item => sameRetainedDraft(item, shown.item));
  const compareNext = multiple && shown.compare !== shown.versions.length;

  function description(review: Review) {
    if (prior) return `Kept version ${(review.compare ?? 0) + 1} of ${review.versions.length}. This copy stays saved.`;
    if (multiple && canKeep) {
      if (review.compare === undefined) return 'The original chat already has saved text. Compare the versions before starting blank.';
      return identical ? 'This new draft matches a kept version. You can use that copy.'
        : 'This is the new draft. Keep it alongside the earlier text.';
    }
    if (original) {
      if (conflict) return 'Keep the other draft before restoring this one.';
      if (activeFull && empty) return 'All chat draft slots are in use. Clear a draft in another chat before restoring this copy.';
      return available ? 'This is the original chat.' : 'Restore is available when this chat’s composer is empty.';
    }
    return keep && canKeep ? 'This draft belongs to another chat or project. You can keep it here for review.'
      : 'This text came from another chat or project. You can select it here.';
  }

  function actionLabel(review: Review) {
    if (working) return 'Checking draft…';
    if (!keep) return 'Restore draft';
    if (!multiple) return 'Keep saved text and start blank';
    if (review.compare === undefined) return 'Compare saved versions';
    if (prior) return review.compare + 1 === review.versions.length ? 'Review new draft' : 'Review next version';
    if (identical) return 'Use saved copy and start blank';
    return review.versions.length === 1 ? 'Keep both and start blank' : 'Keep all and start blank';
  }

  async function submit() {
    if (!shown || !chat || !available || working || !canReview()) return;
    if (preview.current?.textContent !== displayed?.text || document.hidden || !panel.current?.open) return hide();
    const ticket = ++generation.current;
    if (compareNext) {
      select({ ...shown, compare: (shown.compare ?? -1) + 1 });
      return;
    }
    const current = () => ticket === generation.current && !document.hidden &&
      panel.current?.open === true && preview.current?.textContent === shown.item.text;
    setStatus('working');
    const saved = await transfer({
      kind: keep ? 'keep' : 'restore', draft: shown.item, chat, reviewedVersions: shown.versions,
    }, current);
    if (ticket !== generation.current) return;
    if (saved) hide();
    else setStatus('failed');
  }

  return (
    <details ref={panel} className="steer-recovery retained-drafts" open={!!shown} onMouseDown={event => {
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
      {/* A negative tabIndex on details also removes the summary from
          sequential navigation. WebKit needs explicit stops on buttons. */}
      <summary ref={summary} tabIndex={0} onClick={event => {
        event.preventDefault();
        if (shown) hide();
        else reveal(0);
      }}>Review saved text</summary>
      {shown && (
        <div className="steer-recovery-body">
          {choices.length > 1 && shown.compare === undefined && (
            <div className="steer-recovery-actions retained-drafts-nav">
              <button type="button" tabIndex={0} className="button button-quiet" aria-label="Previous saved draft"
                disabled={working || !shown.index} onClick={() => reveal(shown.index - 1)}>Previous</button>
              <span role="status">{shown.index + 1} of {choices.length}</span>
              <button type="button" tabIndex={0} className="button button-quiet" aria-label="Next saved draft"
                disabled={working || shown.index + 1 === choices.length} onClick={() => reveal(shown.index + 1)}>Next</button>
            </div>
          )}
          <span className="muted" role="status">{description(shown)}</span>
          <pre ref={preview} className="steer-recovery-preview" tabIndex={0} role="region"
            aria-label="Saved draft" onKeyDown={scrollDraftReview} dir="auto">{displayed?.text}</pre>
          {((keep && canKeep) || original) && (
            <div className="steer-recovery-actions">
              <button type="button" tabIndex={0} className="button" disabled={working || !available}
                onClick={event => { if (event.detail <= 1) void submit(); }}>
                {actionLabel(shown)}
              </button>
            </div>
          )}
          {activeFull && empty && original && !conflict && (
            <div className="steer-recovery-actions">
              <button type="button" tabIndex={0} className="button" onClick={() => { hide(); manage(); }}>
                Review chat drafts in Settings
              </button>
            </div>
          )}
          {status === 'failed' && (keep && full && !identical ? (
            <>
              <span role="alert">All saved draft slots are in use. Restore a copy in its original chat or remove one in Settings.</span>
              <div className="steer-recovery-actions">
                <button type="button" tabIndex={0} className="button" onClick={() => { hide(); manage(); }}>
                  Review kept drafts in Settings
                </button>
              </div>
            </>
          ) : (
            <span role="alert">Couldn’t verify or save the draft. Check the chat and available storage.</span>
          ))}
        </div>
      )}
    </details>
  );
}
