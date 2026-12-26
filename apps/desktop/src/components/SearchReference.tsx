import { useEffect, useId, useRef, useState } from 'react';
import { RESULT_KEYS, resultFieldBlocked } from '../lib/sessionResultKeys';
import { Spinner } from './ui';

export type OpenReference = (id: string, workspace: string, current: () => boolean) => Promise<boolean>;

/** This is an action on the pasted value, never an inferred session row. */
export function SearchReference({ onOpen }: { onOpen: (current: () => boolean) => Promise<boolean> }) {
  const [status, setStatus] = useState<'idle' | 'busy' | 'failed'>('idle');
  const request = useRef<symbol | null>(null);
  const hint = useId();

  function interrupt() {
    if (request.current) {
      request.current = null;
      setStatus('idle');
    }
  }
  useEffect(() => {
    window.addEventListener('blur', interrupt);
    document.addEventListener('visibilitychange', interrupt);
    return () => {
      window.removeEventListener('blur', interrupt);
      document.removeEventListener('visibilitychange', interrupt);
      request.current = null;
    };
  }, []);

  async function open(button: HTMLButtonElement) {
    if (request.current || resultFieldBlocked(button) || !button.isConnected) return;
    // WebKit leaves focus outside buttons on pointer activation. Establish
    // an explicit focus owner so navigating away cancels the pending open.
    button.focus({ preventScroll: true });
    if (document.activeElement !== button || resultFieldBlocked(button)) return;
    const token = Symbol();
    request.current = token;
    const current = () => request.current === token && document.activeElement === button &&
      button.isConnected && !resultFieldBlocked(button);
    setStatus('busy');
    const opened = await onOpen(current).catch(() => false);
    if (request.current !== token) return;
    setStatus(opened || !current() ? 'idle' : 'failed');
    request.current = null;
  }

  return (
    <div className="search-reference">
      <button type="button" className="button" data-result-item="" aria-keyshortcuts={RESULT_KEYS}
        aria-describedby={hint} aria-busy={status === 'busy'} onBlur={interrupt}
        onMouseDown={(event) => {
          // WebKit blurs even an already focused button before a second
          // click. Keep that click attached to the request in progress.
          if (event.button === 0 && request.current) event.preventDefault();
        }}
        onKeyDown={(event) => {
          if ((event.key === 'Enter' || event.key === ' ') &&
              (event.repeat || event.altKey || event.shiftKey || event.ctrlKey || event.metaKey ||
               event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229)) event.preventDefault();
        }}
        onClick={(event) => {
          if (!event.defaultPrevented && !event.altKey && !event.shiftKey && !event.ctrlKey && !event.metaKey &&
              event.button === 0) void open(event.currentTarget);
        }}>
        {status === 'busy' && <Spinner size={13} />}
        Open chat by ID
      </button>
      <span id={hint} role="status">{status === 'busy' ? 'Checking this ID…' : status === 'failed'
        ? 'Chat unavailable. Check the ID and project, then try again.'
        : 'Check for an older chat outside the recent list.'}</span>
    </div>
  );
}
