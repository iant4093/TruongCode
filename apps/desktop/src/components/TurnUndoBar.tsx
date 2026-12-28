import { useLayoutEffect, useRef, useState } from 'react';
import { X } from 'lucide-react';

/** The saved messages themselves remain off the page. This control lives
 * only as long as the active chat owns the native receipt. */
export function TurnUndoBar({
  disabled, reusable, canReuse, onReview, onReuse, onDiscard, keepFiles,
}: {
  keepFiles?: boolean;
  disabled: boolean;
  reusable: boolean;
  canReuse: boolean;
  onReview: () => void;
  onReuse: () => void;
  onDiscard: () => void;
}) {
  const [forget, setForget] = useState(false);
  const cancel = useRef<HTMLButtonElement>(null);
  const close = useRef<HTMLButtonElement>(null);
  const restore = useRef(false);
  useLayoutEffect(() => {
    if (forget) cancel.current?.focus();
    else if (restore.current) close.current?.focus();
    restore.current = false;
  }, [forget]);
  function keep() {
    restore.current = true;
    setForget(false);
  }
  return (
    <div className="composer-recovery turn-undo-bar" onKeyDown={event => {
      if (!['Enter', ' ', 'Escape'].includes(event.key)) return;
      if (event.repeat || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) {
        event.preventDefault();
        event.stopPropagation();
      } else if (event.key === 'Escape' && forget) {
        event.preventDefault();
        event.stopPropagation();
        keep();
      }
    }}>
      {forget ? (
        <>
          <div role="status"><strong>Discard Redo?</strong>
            <span className="muted">You won’t be able to restore these changes.</span>
          </div>
          <span className="turn-undo-actions">
            <button type="button" className="button" ref={cancel} onClick={keep} disabled={disabled}>Keep</button>
            <button type="button" className="button button-danger" onClick={onDiscard} disabled={disabled}>Discard</button>
          </span>
        </>
      ) : (
        <>
          <div role="status"><strong>{keepFiles ? 'Messages undone. Files kept.' : 'Undo complete'}</strong>
            <span className="muted">Redo before sending or leaving this chat.</span>
          </div>
          <span className="turn-undo-actions">
            <button type="button" className="button" disabled={disabled} onClick={onReview}
              title={keepFiles ? 'Review the messages to restore without changing files'
                : 'Review the messages and files to restore'}>Redo…</button>
            {reusable && <button type="button" className="button button-quiet"
              title={canReuse ? 'Place the original request in the composer without sending' : 'Clear your draft before reusing this request'}
              disabled={disabled || !canReuse} onClick={onReuse}>Use as draft</button>}
            <button type="button" className="icon-button" ref={close} disabled={disabled} onClick={() => setForget(true)}
              aria-label="Discard Redo…" title="Discard Redo…"><X size={14} aria-hidden="true" /></button>
          </span>
        </>
      )}
    </div>
  );
}
