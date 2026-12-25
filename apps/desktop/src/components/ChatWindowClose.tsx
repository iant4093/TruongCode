import { useLayoutEffect, useRef, useState, type RefObject } from 'react';
import { createPortal } from 'react-dom';
import { chatWindowControl } from '../contract';

export type CloseRequests = RefObject<((request: string) => void) | null>;
type Attempt = { request: string; draft: string; decision?: 'keep' | 'discard' };

/** The host supplies only a challenge, never a draft or a target window.
 * Inspect the controlled value and the DOM at the moment of close. In
 * particular, do not auto-close over an incoming IME edit or pending send. */
export function useChatWindowClose(
  requests: CloseRequests, field: RefObject<HTMLTextAreaElement | null>, draft: string,
  composing: RefObject<boolean>, submitting: RefObject<boolean>, onError: () => void,
) {
  const active = useRef<Attempt | null>(null);
  const [review, setReview] = useState<Attempt | null>(null);
  const [ready, setReady] = useState<Attempt | null>(null);
  const [closing, setClosing] = useState(false);

  function release(attempt: Attempt) {
    if (active.current !== attempt) return;
    active.current = null;
    setReview(null);
    setReady(null);
    setClosing(false);
  }

  async function answer(attempt: Attempt, choice: 'review' | 'keep' | 'discard') {
    if (active.current !== attempt || attempt.decision) return;
    if (choice !== 'review') attempt.decision = choice;
    if (choice === 'discard') setClosing(true);
    try {
      if (await chatWindowControl({ request: attempt.request, choice }) !== true) throw new Error();
      if (active.current !== attempt) return;
      if (choice === 'keep') release(attempt);
      if (choice === 'review' && !attempt.decision) setReady(attempt);
    } catch {
      if (active.current !== attempt || (choice === 'review' && attempt.decision)) return;
      release(attempt);
      onError();
    }
  }

  function settled() {
    return !submitting.current && !composing.current && (field.current?.value ?? '') === draft;
  }

  useLayoutEffect(() => {
    requests.current = request => {
      const current = active.current;
      if (current?.request === request) {
        if (!current.decision) void answer(current, 'review');
        return;
      }
      if (current) release(current);
      const attempt = { request, draft };
      active.current = attempt;
      if (!settled()) {
        void answer(attempt, 'keep');
      } else if (draft.length) {
        setReview(attempt);
        void answer(attempt, 'review');
      } else {
        // Block input synchronously through the close response.
        void answer(attempt, 'discard');
      }
    };
    return () => { requests.current = null; };
  });
  useLayoutEffect(() => () => { active.current = null; }, []);

  return {
    blocked: () => active.current !== null,
    // An already queued native edit can land after showModal. Consume
    // the old approval immediately, even if later edits undo that change.
    // Keep remains editable while its response is in flight.
    edit() {
      const attempt = active.current;
      if (attempt && !attempt.decision) void answer(attempt, 'keep');
      return attempt?.decision !== 'discard';
    },
    closing,
    dialog: review && (
      <CloseDialog key={review.request} allowed={review === ready && !review.decision}
        keep={() => void answer(review, 'keep')}
        discard={() => {
          const valid = review === ready && review.draft === draft && settled();
          void answer(review, valid ? 'discard' : 'keep');
        }} />
    ),
  };
}

function CloseDialog({ allowed, keep, discard }: {
  allowed: boolean; keep: () => void; discard: () => void;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const cancel = useRef<HTMLButtonElement>(null);
  const confirm = useRef<HTMLButtonElement>(null);

  useLayoutEffect(() => {
    const node = dialog.current!;
    const anchor = document.activeElement;
    const input = anchor instanceof HTMLTextAreaElement || anchor instanceof HTMLInputElement ? anchor : null;
    const start = input?.selectionStart;
    const end = input?.selectionEnd;
    const direction = input?.selectionDirection;
    if (node.showModal) node.showModal();
    else node.setAttribute('open', '');
    cancel.current?.focus({ preventScroll: true });
    return () => {
      node.close?.();
      if (anchor instanceof HTMLElement && anchor.isConnected && !anchor.closest('[hidden],[inert]')) {
        anchor.focus({ preventScroll: true });
        if (input && start != null && end != null) input.setSelectionRange(start, end, direction ?? undefined);
      }
    };
  }, []);

  return createPortal(
    <dialog ref={dialog} className="panel confirm-dialog chat-window-close"
      role="alertdialog" aria-modal="true" aria-labelledby="chat-close-title" aria-describedby="chat-close-warning"
      onCancel={event => { event.preventDefault(); keep(); }}
      onKeyDown={event => {
        event.stopPropagation();
        if (event.nativeEvent.isComposing || event.keyCode === 229) {
          event.preventDefault();
          return;
        }
        if (event.key === 'Escape') {
          event.preventDefault();
          if (!event.repeat) keep();
        } else if (event.key === 'Tab') {
          event.preventDefault();
          (allowed && document.activeElement === cancel.current ? confirm : cancel).current?.focus();
        } else if (event.key === 'Enter' || event.key === ' ') {
          if (event.repeat || event.altKey || event.shiftKey || event.ctrlKey || event.metaKey) event.preventDefault();
        } else if (event.ctrlKey || event.metaKey || event.key === 'F3') event.preventDefault();
      }}>
      <h3 id="chat-close-title">Discard this draft?</h3>
      <p id="chat-close-warning">Closing this window will delete the unsent message. Reopening the chat won’t restore it.</p>
      <div className="confirm-actions">
        <button ref={cancel} type="button" className="button" onClick={keep}>Keep editing</button>
        <button ref={confirm} type="button" className="button button-danger" disabled={!allowed}
          onClick={discard}>Discard draft and close</button>
      </div>
    </dialog>,
    document.body,
  );
}
