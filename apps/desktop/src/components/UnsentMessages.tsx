import { RotateCcw, X } from 'lucide-react';
import { useRef, useState } from 'react';
import { MAX_UNSENT_MEDIA_BYTES, MAX_UNSENT_MESSAGES, type UnsentMessage } from '../lib/sendRecovery';

interface Props {
  messages: readonly UnsentMessage[];
  locked: boolean;
  blocked: boolean;
  fast: boolean;
  full: boolean;
  retaining: boolean;
  resolve: (message: UnsentMessage, restore: boolean) => boolean;
  returnFocus: () => void;
}

function Review({ message }: { message: UnsentMessage }) {
  const [open, setOpen] = useState(false);
  const files = message.pendingAttachments.length;
  const quotes = message.quotes.length;
  return (
    <details onToggle={event => setOpen(event.currentTarget.open)}>
      <summary>Review unsent message</summary>
      {open && <>
        {message.draft && <pre tabIndex={0} dir="auto">{message.draft}</pre>}
        <span className="muted">
          {files} {files === 1 ? 'attachment' : 'attachments'} · {quotes} {quotes === 1 ? 'quote' : 'quotes'}
        </span>
      </>}
    </details>
  );
}

/** Keep the selected record by identity, including for repeated prompt text.
 * Labels, live announcements and closed disclosures never contain the draft. */
export function UnsentMessages({ messages, locked, blocked, fast, full, retaining, resolve, returnFocus }: Props) {
  const [choice, choose] = useState<number>();
  const active = messages.find(message => message.sequence === choice) ?? messages[0];
  const card = useRef<HTMLDivElement>(null);
  const count = messages.length;
  return (
    <div className="unsent-messages" ref={card}>
      {(full || retaining) && <div className="unsent-limit muted" role="status">
        {retaining ? 'Keeping this draft until the send is accepted.'
          : 'Recovery limit reached (' + MAX_UNSENT_MESSAGES + ' messages or ' +
            MAX_UNSENT_MEDIA_BYTES / 1024 / 1024 + ' MiB). This draft stays until accepted.'}
      </div>}
      {active && <div className="composer-recovery unsent-card">
        <div>
          <div className="unsent-picker">
            <div role="status">
              <strong>{count === 1 ? 'Unsent message' : count + ' unsent messages'}</strong>
              {' · '}{active.activeSessionId === null ? 'Until you leave this draft' : 'This window only'}
            </div>
            {count > 1 && <select
              className="settings-select"
              aria-label="Choose an unsent message"
              title="Choose an unsent message or type its number"
              value={active.sequence}
              disabled={locked}
              onChange={event => choose(Number(event.currentTarget.value))}
            >
              {messages.map((row, index) => (
                <option key={row.sequence} value={row.sequence}>
                  {count - index}{index === 0 ? ' · newest' : index === count - 1 ? ' · oldest' : ''}
                </option>
              ))}
            </select>}
            <span className="unsent-actions" key={active.sequence}
              onKeyDown={event => {
                if (event.repeat && (event.key === 'Enter' || event.key === ' ')) {
                  event.preventDefault();
                  event.stopPropagation();
                }
              }}>
              <button className="button" type="button" disabled={locked || blocked} onClick={() => resolve(active, true)}>
                <RotateCcw size={13} aria-hidden="true" /> Restore
              </button>
              <button className="icon-button" type="button" disabled={locked} aria-label="Discard unsent message"
                title="Discard unsent message" onClick={event => {
                  const focused = document.activeElement === event.currentTarget;
                  if (resolve(active, false) && focused) {
                    queueMicrotask(() => {
                      if (document.activeElement !== document.body) return;
                      const target = card.current?.querySelector<HTMLElement>('select, summary');
                      if (target) target.focus();
                      else returnFocus();
                    });
                  }
                }}>
                <X size={14} aria-hidden="true" />
              </button>
            </span>
          </div>
          <Review key={active.sequence} message={active} />
          {!locked && <span className="muted">{fast ? 'Turn off Fast mode before restoring.' : blocked
            ? 'Finish or clear the current draft before restoring.'
            : 'Restore the earlier draft and its context to review before sending.'}</span>}
        </div>
      </div>}
    </div>
  );
}
