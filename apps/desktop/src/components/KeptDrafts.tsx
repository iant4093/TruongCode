import { useCallback, useLayoutEffect, useRef, useState } from 'react';
import { scrollDraftReview } from './RetainedDrafts';
import { ACCESS_MODE_STORAGE_KEY } from '../lib/accessMode';
import {
  DRAFTS_STORAGE_KEY, MAX_DRAFT_ENTRIES, prepareActiveRemoval, prepareRetainedRemoval, reviewOldestActiveDraft,
  reviewRetainedDraft, type ActiveRemoval, type ActiveReview, type RetainedDraft, type RetainedRemoval, type RetainedReview,
} from '../lib/drafts';
import { PREFS_STORAGE_KEY } from '../lib/preferences';
import { SESSION_STATE_STORAGE_KEY } from '../lib/sessionState';

interface ActiveControls {
  editor: string | null;
  retry?: RetainedDraft;
  current: (review: ActiveReview) => boolean;
}

export interface KeptDraftControls {
  available: () => boolean;
  active?: ActiveControls;
  remove: (
    removal: RetainedRemoval | ActiveRemoval, current: () => boolean, done: (removed: boolean) => void,
  ) => void;
}

type Selection = RetainedReview | { item: ActiveReview; context: ActiveControls };

const changed = 'Couldn’t verify the saved copy. Review kept drafts again.';
const failed = 'Couldn’t remove this copy. Check local storage and review kept drafts again.';

function source(review: Selection) {
  if (!('item' in review)) return ownerLabel(review.draft.owner);
  return review.item.owner ? ownerLabel(review.item.owner) : 'Unverified legacy draft · Chat ' + review.item.id;
}

function ownerLabel(owner: RetainedDraft['owner']) {
  const created = new Date(owner.createdAt);
  const stamp = Number.isFinite(created.getTime()) ? created.toLocaleString(undefined, {
    year: 'numeric', month: 'short', day: 'numeric', hour: 'numeric', minute: '2-digit',
    second: '2-digit', fractionalSecondDigits: 3,
  }) : String(owner.createdAt);
  return owner.workspace + ' · Chat ' + owner.sessionId + ' · ' + stamp;
}

/** Kept copies can outlive their chat. Only a deliberate local review may
 * reveal one, and a second decision is required before removing that copy. */
export function KeptDrafts({ controls }: { controls: KeptDraftControls }) {
  const row = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const preview = useRef<HTMLPreElement>(null);
  const owner = useRef<HTMLSpanElement>(null);
  const cancel = useRef<HTMLButtonElement>(null);
  const generation = useRef(0);
  const [review, select] = useState<Selection>();
  const [confirmation, confirm] = useState<RetainedRemoval | ActiveRemoval>();
  const chat = review && 'item' in review;
  const text = chat ? review.item.text : review?.draft.text;
  const saving = confirmation && 'retry' in confirmation && !!confirmation.retry;
  const [working, setWorking] = useState(false);
  const [notice, report] = useState('');

  const close = useCallback((message = '', focus = false) => {
    generation.current++;
    select(undefined);
    confirm(undefined);
    setWorking(false);
    report(message);
    if (focus) trigger.current?.focus({ preventScroll: true });
  }, []);

  useLayoutEffect(() => {
    if (!review) return;
    const hide = () => close();
    const leave = (event: Event) => {
      if (event.target instanceof Node && !row.current?.contains(event.target)) hide();
    };
    const storage = (event: StorageEvent) => {
      if (event.key === null || event.key === DRAFTS_STORAGE_KEY || event.key === SESSION_STATE_STORAGE_KEY ||
          event.key === PREFS_STORAGE_KEY || event.key === ACCESS_MODE_STORAGE_KEY) hide();
    };
    document.addEventListener('focusin', leave, true);
    document.addEventListener('pointerdown', leave, true);
    document.addEventListener('visibilitychange', hide);
    window.addEventListener('blur', hide);
    window.addEventListener('pagehide', hide);
    window.addEventListener('storage', storage);
    return () => {
      generation.current++;
      document.removeEventListener('focusin', leave, true);
      document.removeEventListener('pointerdown', leave, true);
      document.removeEventListener('visibilitychange', hide);
      window.removeEventListener('blur', hide);
      window.removeEventListener('pagehide', hide);
      window.removeEventListener('storage', storage);
    };
  }, [close, review]);

  useLayoutEffect(() => {
    if (!review) return;
    if (confirmation) cancel.current?.focus();
    else {
      if (owner.current) owner.current.scrollTop = 0;
      if (preview.current) preview.current.scrollTop = 0;
      preview.current?.focus();
    }
  }, [review, confirmation]);

  useLayoutEffect(() => {
    if (chat && (!controls.active || !review.context.current(review.item))) close();
  });

  function active() {
    return !document.hidden && document.hasFocus() && row.current?.isConnected === true &&
      !row.current.closest('[inert], [hidden]') && controls.available();
  }

  function show(index: number) {
    if (working || confirmation || chat || !active()) return;
    const next = reviewRetainedDraft(index, review);
    if (next === 'empty') return close('No kept drafts in this profile.', true);
    if (next === 'unavailable') return close(changed, true);
    report('');
    select(next);
  }

  function showOldest() {
    const context = controls.active;
    if (!context || review || working || !active()) return;
    const item = reviewOldestActiveDraft(context.editor);
    if (item === 'available') return close('A chat draft slot is now free.', true);
    if (item === 'unavailable' || !context.current(item)) return close(changed, true);
    report('');
    select({ item, context });
  }

  function unchanged() {
    return !!review && active() && (!chat || review.context.current(review.item)) &&
      preview.current?.textContent === text && owner.current?.textContent === source(review) &&
      !!row.current?.contains(document.activeElement);
  }

  function ask() {
    if (!review || working || confirmation) return;
    const next = unchanged() && (chat
      ? prepareActiveRemoval(review.item, review.context.editor, review.context.retry)
      : prepareRetainedRemoval(review));
    if (!next) return close(changed, true);
    confirm(next);
  }

  function remove() {
    if (!confirmation || working) return;
    if (!unchanged()) return close(changed, true);
    const ticket = ++generation.current;
    setWorking(true);
    controls.remove(confirmation, () => ticket === generation.current && unchanged(), removed => {
      if (ticket !== generation.current) return;
      if (!chat) return close(removed ? 'Kept draft removed.' : failed, true);
      close(removed ? (saving ? 'Oldest chat draft removed. Your current draft was saved.' : 'Chat draft removed.')
        : 'Couldn’t confirm the change. Check your current draft and review the saved text again.', true);
    });
  }

  return (
    <div className="settings-pref-row settings-kept-drafts" ref={row}
      onBlur={event => {
        if (!review || event.relatedTarget !== null) return;
        // A control can disappear while React moves focus to the preview
        // or Cancel. Conceal the copy if focus actually left the review.
        const ticket = generation.current;
        queueMicrotask(() => {
          if (ticket === generation.current && !row.current?.contains(document.activeElement)) close();
        });
      }}
      onMouseDown={event => {
        // WebKit may otherwise focus the settings panel before the click.
        if (event.button !== 0 || !(event.target instanceof Element)) return;
        const button = event.target.closest<HTMLButtonElement>('button:enabled');
        if (button) {
          event.preventDefault();
          button.focus({ preventScroll: true });
        }
      }}
      onKeyDown={event => {
        if (event.key === 'Escape' && review) {
          event.preventDefault();
          event.stopPropagation();
          close('', true);
        } else if (event.key === 'Enter' || event.key === ' ') {
          event.stopPropagation();
          if (event.repeat || event.metaKey || event.ctrlKey || event.altKey || event.shiftKey ||
              event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) event.preventDefault();
        }
      }}>
      <div className="settings-pref-copy">
        <div className="settings-pref-title">Kept drafts</div>
        <p className="muted settings-pref-desc">
          Review text kept across projects in this profile, even if the original chat is unavailable.
        </p>
      </div>
      <div className="settings-pref-control">
        <button type="button" className="button" ref={trigger}
          data-review-kept-drafts={controls.active && !review ? undefined : ''} tabIndex={0} aria-expanded={!!review}
          onClick={() => review ? close() : show(0)}>{review ? 'Hide drafts' : 'Review kept drafts'}</button>
      </div>
      {controls.active && !review && (
        <div className="kept-draft-capacity">
          <span>All {MAX_DRAFT_ENTRIES} chat draft slots are in use. Review the oldest draft outside this chat.
            {controls.active.retry && ' Your current draft has not been saved.'}</span>
          <button type="button" className="button" data-review-kept-drafts tabIndex={0} aria-expanded={false}
            onClick={showOldest}>Review oldest chat draft</button>
        </div>
      )}
      {notice && <span className="muted kept-draft-notice" role="status">{notice}</span>}
      {review && (
        <div className="kept-draft-review" role="group" aria-label={chat ? 'Oldest chat draft' : 'Kept draft'}>
          <span role="status">{chat ? 'Oldest draft outside this chat' : `Draft ${review.index + 1} of ${review.count}`}</span>
          <span className="muted" ref={owner} role="region" aria-label="Original chat" tabIndex={0}
            onKeyDown={scrollDraftReview} dir="auto">{source(review)}</span>
          <pre ref={preview} className="steer-recovery-preview" role="region"
            aria-label={chat ? 'Oldest chat draft text' : 'Kept draft text'}
            tabIndex={0} onKeyDown={scrollDraftReview} dir="auto">{text}</pre>
          {confirmation ? (
            <>
              <span id="kept-draft-warning">{!chat
                ? 'Permanently remove this kept copy from this device? Your active drafts stay unchanged.'
                : saving ? 'Permanently remove this draft from this device and save the unsaved text in your current chat?'
                  : 'Permanently remove this draft from this device? No other drafts will change.'}</span>
              <div className="steer-recovery-actions">
                <button type="button" tabIndex={0} className="button" ref={cancel}
                  onClick={() => working ? close('', true) : confirm(undefined)}>Cancel</button>
                <button type="button" tabIndex={0} className="button button-danger-quiet"
                  aria-disabled={working} aria-describedby="kept-draft-warning"
                  onClick={event => { if (event.detail <= 1) remove(); }}>
                  {working ? 'Removing…' : saving ? 'Remove and save draft' : chat ? 'Remove chat draft' : 'Remove kept draft'}
                </button>
              </div>
            </>
          ) : (
            <div className="steer-recovery-actions">
              {!chat && review.count > 1 && (
                <>
                  <button type="button" tabIndex={0} className="button button-quiet" disabled={!review.index}
                    aria-label="Previous kept draft" onClick={() => show(review.index - 1)}>Previous</button>
                  <button type="button" tabIndex={0} className="button button-quiet" disabled={review.index + 1 === review.count}
                    aria-label="Next kept draft" onClick={() => show(review.index + 1)}>Next</button>
                </>
              )}
              <button type="button" tabIndex={0} className="button button-quiet"
                onClick={ask}>{chat ? 'Remove this draft…' : 'Remove this copy…'}</button>
            </div>
          )}
        </div>
      )}
    </div>
  );
}
