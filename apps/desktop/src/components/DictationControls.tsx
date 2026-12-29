import { useEffect, useLayoutEffect, useRef, useState, type RefObject } from 'react';
import { Mic, X } from 'lucide-react';
import type { DictationStatus } from '../lib/dictation';
import { matchesDictationShortcut } from '../lib/keymap';

function Elapsed({ started }: { started: number }) {
  const [seconds, setSeconds] = useState(0);
  useEffect(() => {
    const tick = () => setSeconds(Math.max(0, Math.min(60, Math.floor((performance.now() - started) / 1000))));
    tick();
    const timer = window.setInterval(tick, 1000);
    return () => window.clearInterval(timer);
  }, [started]);
  return <span className="dictation-elapsed" aria-hidden="true">
    {Math.floor(seconds / 60)}:{String(seconds % 60).padStart(2, '0')}
  </span>;
}

export function DictationControls({ controls, status, finish, cancel, shortcut }: {
  controls: RefObject<HTMLDivElement | null>;
  status: DictationStatus;
  shortcut?: { isMac: boolean; label: string; aria?: string };
  finish: () => void;
  cancel: () => void;
}) {
  const finishRef = useRef<HTMLButtonElement>(null);
  const cancelRef = useRef<HTMLButtonElement>(null);
  useLayoutEffect(() => {
    controls.current?.focus({ preventScroll: true });
  }, [controls]);
  useLayoutEffect(() => {
    if (status.phase === 'listening' && document.activeElement === controls.current) {
      finishRef.current?.focus({ preventScroll: true });
    } else if (status.phase === 'finishing' || status.phase === 'error') {
      // The focused Finish button has gone away. Keep the next action reachable.
      cancelRef.current?.focus({ preventScroll: true });
    }
  }, [status.phase, controls]);
  return (
    <div className="composer-dictation" ref={controls} role="group" aria-label="Dictation" tabIndex={-1}
      onKeyDown={event => {
        if (!shortcut || status.phase === 'error' || event.target !== document.activeElement ||
            !matchesDictationShortcut(event.nativeEvent, shortcut.isMac)) return;
        event.preventDefault();
        event.stopPropagation();
        if (!event.repeat && status.phase === 'listening') finish();
      }}>
      {status.phase === 'error' ? <>
        <span role="alert" title={status.message} aria-label={status.message}>
          <span className="dictation-detail">{status.message}</span>
          <span className="dictation-summary">{status.summary}</span>
        </span>
        <button ref={cancelRef} type="button" className="icon-button" aria-label="Dismiss dictation message"
          onClick={cancel} onKeyDown={(event) => {
            if (event.key !== 'Escape') return;
            event.preventDefault();
            event.stopPropagation();
            cancel();
          }}>
          <X size={14} aria-hidden="true" />
        </button>
      </> : <>
        <span className="dictation-status">
          <Mic size={14} aria-hidden="true" />
          <span role="status">{status.phase === 'preparing' ? 'Starting…' :
            status.phase === 'listening' ? 'Listening' : 'Finishing…'}</span>
          {status.phase === 'listening' && <Elapsed started={status.started} />}
        </span>
        <span className="dictation-actions">
          {status.phase === 'listening' && (
            <button ref={finishRef} type="button" className="button" aria-label="Finish dictation"
              aria-keyshortcuts={shortcut?.aria}
              title={['Insert the result into your draft for review', shortcut?.label].filter(Boolean).join(' · ')}
              onClick={finish}>
              Finish
            </button>
          )}
          <button ref={cancelRef} type="button" className="button button-quiet" aria-label="Cancel dictation"
            aria-keyshortcuts="Escape" title="Cancel dictation (Esc)" onClick={cancel}>
            Cancel
          </button>
        </span>
      </>}
    </div>
  );
}
