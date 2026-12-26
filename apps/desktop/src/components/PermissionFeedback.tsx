import { useLayoutEffect, useRef, useState } from 'react';
import type { PermissionRequest } from '../contract';
import { MAX_FEEDBACK_BYTES, permissionFeedback, type FeedbackOption } from '../lib/permissionFeedback';

/** A response belongs only to this exact queue head, owner and visibility
 * interval. An unavailable (including older) host keeps the ordinary choices. */
export function useFeedbackToken(request: PermissionRequest, option?: FeedbackOption) {
  const [checked, setChecked] = useState<{ request: PermissionRequest; option: FeedbackOption; key: symbol } | null>(null);
  useLayoutEffect(() => {
    setChecked(null);
    if (!option) return;
    let revision = 0;
    function probe() {
      const current = ++revision;
      setChecked(null);
      if (document.hidden || !option) return;
      void option.check().then(allowed => {
        if (allowed === true && current === revision && !document.hidden) {
          setChecked({ request, option, key: Symbol() });
        }
      }, () => undefined);
    }
    probe();
    document.addEventListener('visibilitychange', probe);
    return () => {
      revision++;
      document.removeEventListener('visibilitychange', probe);
    };
  }, [request, option]);
  return checked && checked.request === request && checked.option === option ? checked.key : null;
}

export function PermissionFeedback({ pending, available, onBack, onDeny }: {
  pending: boolean;
  available: boolean;
  onBack: () => void;
  onDeny: (value: string) => void;
}) {
  const field = useRef<HTMLTextAreaElement>(null);
  const back = useRef<HTMLButtonElement>(null);
  const [value, setValue] = useState('');
  const [tooLong, setTooLong] = useState(false);
  const { text, bytes, error } = permissionFeedback(value);
  const validation = tooLong ? 'That edit is too long. Edit the note to continue.' : error;
  const valid = !!text && !validation;
  useLayoutEffect(() => {
    if (!available) setValue('');
    if (!pending) (available ? field : back).current?.focus();
  }, [available, pending]);
  return (
    <div className="permission-note" role="group" aria-label="Deny with note">
      {available ? <>
        <div className="permission-note-head">
          <label htmlFor="permission-note-input">Note for the assistant</label>
          <span id="permission-note-count">{bytes} / {MAX_FEEDBACK_BYTES} bytes</span>
        </div>
        <p id="permission-note-hint">Your note will be sent to the assistant and saved in chat history. Leave out secrets.</p>
        <textarea ref={field} id="permission-note-input" rows={2} value={value}
          disabled={pending} autoComplete="off" autoCorrect="off" autoCapitalize="off" spellCheck={false}
          placeholder="Suggest another approach in one line"
          aria-invalid={!!validation}
          aria-describedby={'permission-note-hint permission-note-count' + (validation ? ' permission-note-error' : '')}
          onChange={event => {
            // Never let maxlength silently clip pasted text or an input
            // element turn multiple lines into one undetectably.
            const next = event.currentTarget.value;
            const over = next.length > MAX_FEEDBACK_BYTES;
            setTooLong(over);
            if (!over) setValue(next);
          }}
        />
        {validation && <div id="permission-note-error" role="alert">{validation}</div>}
      </> : <p role="status">This note is no longer available. Review the current request again.</p>}
      <div className="permission-note-actions">
        <button ref={back} type="button" className="button button-quiet" disabled={pending}
          onClick={event => { if (event.detail < 2) onBack(); }}>Back <kbd className="keycap">Esc</kbd></button>
        {available &&
          <button type="button" className="button button-danger" disabled={!valid || pending}
            onClick={event => {
              if (event.detail < 2 && valid && field.current?.value === value) onDeny(value);
            }}>Deny and send note</button>}
      </div>
    </div>
  );
}
