import { useLayoutEffect, useRef, useState } from 'react';
import { GitFork } from 'lucide-react';
import { discardSessionFork, prepareSessionFork } from '../contract';
import { checkedFork, forkReviewError, forkTicket, type ForkChoice, type ForkMenu, type ReviewedFork } from '../lib/forkPrompt';
import type { EffectiveKeymap } from '../lib/keymap';
import { MessageNav } from './MessageNav';

const STALE = 'This fork could not be verified. Return to the list and review again.';
const EXPIRED = 'This review expired. Return to the list to prepare a new fork.';

interface Attempt {
  ticket?: string;
  expires: number;
  timer?: number;
}

interface Stage {
  choice: ForkChoice;
  review?: ReviewedFork;
  error?: string;
}

function discard(ticket: string) {
  void discardSessionFork(ticket).catch(() => {});
}

export function ForkPicker({
  menu, pickerKeymap, readingKeys, current, onDismiss, onCreate,
}: {
  menu: ForkMenu;
  pickerKeymap: EffectiveKeymap;
  readingKeys?: boolean;
  current: () => boolean;
  onDismiss: () => void;
  onCreate: (review: ReviewedFork) => void;
}) {
  const [stage, setStage] = useState<Stage | null>(null);
  const active = useRef<Attempt | null>(null);
  const back = useRef<HTMLButtonElement>(null);

  function release() {
    const attempt = active.current;
    active.current = null;
    if (attempt?.timer !== undefined) window.clearTimeout(attempt.timer);
    if (attempt?.ticket) discard(attempt.ticket);
  }
  useLayoutEffect(() => release, []);
  useLayoutEffect(() => { if (stage) back.current?.focus(); }, [stage?.choice, stage?.error]);

  function chooseAgain() {
    release();
    setStage(null);
  }

  async function prepare(choice?: ForkChoice) {
    if (!choice || !current() || active.current || stage) return;
    const attempt: Attempt = { expires: Date.now() + 300_000 };
    active.current = attempt;
    setStage({ choice });
    const fail = (error: string) => {
      if (active.current !== attempt) return;
      release();
      setStage({ choice, error });
    };
    attempt.timer = window.setTimeout(() => fail(EXPIRED), 300_000);
    try {
      const preview = await prepareSessionFork(choice.request);
      const ticket = forkTicket(preview);
      if (active.current !== attempt) {
        if (ticket) discard(ticket);
        return;
      }
      if (!ticket) return fail(STALE);
      attempt.ticket = ticket;
      if (!current()) return fail(STALE);
      const review = await checkedFork(menu, choice, preview);
      if (active.current !== attempt) return;
      if (!review || !current()) return fail(STALE);
      setStage({ choice, review });
    } catch (error) {
      fail(forkReviewError(error));
    }
  }

  function create() {
    const review = stage?.review;
    const attempt = active.current;
    if (!review || !attempt || attempt.ticket !== review.ticket) return;
    if (!current() || Date.now() >= attempt.expires) {
      release();
      setStage({ choice: review.choice, error: STALE });
      return;
    }
    // The host consumes this ticket on the first confirmation. A failed
    // confirmation requires a fresh review, never an automatic retry.
    active.current = null;
    window.clearTimeout(attempt.timer);
    onCreate(review);
  }

  const review = stage?.review;
  const full = stage?.choice === menu.full;
  return (
    <>
      <div hidden={!!stage}>
        <MessageNav pickerKeymap={pickerKeymap} readingKeys={readingKeys} rows={menu.rows} onDismiss={onDismiss}
          fork={{ total: menu.total, reviewing: !!stage, onFull: () => void prepare(menu.full) }}
          onPick={turn => void prepare(menu.choices.get(turn))} />
      </div>
      {stage && (
        <div className="modal-backdrop" onMouseDown={event => {
          if (event.button === 0 && event.target === event.currentTarget) onDismiss();
        }}>
          <div role="dialog" className="panel confirm-dialog fork-review" aria-modal="true"
            aria-labelledby="fork-title" aria-describedby="fork-description"
            onKeyDown={event => {
              event.stopPropagation();
              if (event.nativeEvent.isComposing || event.keyCode === 229 ||
                  (event.repeat && ['Enter', ' ', 'Escape'].includes(event.key))) {
                event.preventDefault();
                return;
              }
              if (event.key === 'Escape') {
                event.preventDefault();
                chooseAgain();
              }
              if (event.key !== 'Tab' || event.altKey || event.ctrlKey || event.metaKey) return;
              const items = Array.from(event.currentTarget.querySelectorAll<HTMLElement>('button:enabled, [tabindex="0"]'));
              const index = items.findIndex(item => item === document.activeElement);
              event.preventDefault();
              items[(index + (event.shiftKey ? -1 : 1) + items.length) % items.length]?.focus();
            }}>
            <h3 id="fork-title">{full ? 'Fork the full session?' : `Fork before prompt #${stage.choice.number}?`}</h3>
            <p id="fork-description">This creates a new chat. Your original chat, draft and workspace files stay unchanged.</p>
            {stage.error ? <p role="alert">{stage.error}</p> : !review ? (
              <p role="status">Checking the conversation…</p>
            ) : (
              <>
                <p role="status">{review.count === 0 ? 'The new chat starts empty.' :
                  `${review.count} saved ${review.count === 1 ? 'message' : 'messages'} will be copied.`}{' '}
                  {!full && 'The selected prompt opens as an unsent draft.'}</p>
                {!full && (
                  <div className="fork-contents" role="region" aria-label="Unsent draft" tabIndex={0}>
                    {review.draft && <div dir="auto">{review.draft}</div>}
                    {review.pendingAttachments.map(file => (
                      <p key={file.id}><bdi>{file.name}</bdi> · {file.size.toLocaleString()} bytes</p>
                    ))}
                  </div>
                )}
                <p>Nothing is sent now. Sending a message can share the copied history and attachments with your model provider.</p>
              </>
            )}
            <div className="confirm-actions">
              <button type="button" className="button button-quiet" ref={back} onClick={chooseAgain}>Back</button>
              <button type="button" className="button button-quiet" onClick={onDismiss}>Cancel</button>
              <button type="button" className="button button-primary" disabled={!review} onClick={create}>
                <GitFork size={14} aria-hidden="true" /> Create fork
              </button>
            </div>
          </div>
        </div>
      )}
    </>
  );
}
