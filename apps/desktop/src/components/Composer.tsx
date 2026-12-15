// Composer docked at the bottom of the workbench column: auto-growing textarea,
// Send / Stop button, keyboard conventions (Enter sends, Shift+Enter newline,
// Cmd/Ctrl+Enter sends) and focus handling driven by `focusSignal`.
import { useCallback, useEffect, useLayoutEffect, useRef } from 'react';
import type { FormEvent, KeyboardEvent } from 'react';
import { Send, Square } from 'lucide-react';
import { Spinner } from './ui';

const MIN_HEIGHT = 46;
const MAX_HEIGHT = 192;

export function Composer({
  value,
  onChange,
  busy,
  cancelling,
  statusText,
  canSend,
  locked,
  focusSignal,
  onSend,
  onCancel,
}: {
  value: string;
  onChange: (next: string) => void;
  busy: boolean;
  cancelling: boolean;
  statusText: string;
  canSend: boolean;
  locked: boolean;
  focusSignal: number;
  onSend: () => void;
  onCancel: () => void;
}) {
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const appliedSignal = useRef(-1);

  const resize = useCallback(() => {
    const textarea = textareaRef.current;
    if (!textarea) return;
    textarea.style.height = 'auto';
    const next = Math.min(Math.max(textarea.scrollHeight, MIN_HEIGHT), MAX_HEIGHT);
    textarea.style.height = `${next}px`;
    textarea.style.overflowY = textarea.scrollHeight > MAX_HEIGHT ? 'auto' : 'hidden';
  }, []);

  useLayoutEffect(() => {
    resize();
  }, [value, resize]);

  useEffect(() => {
    const onResize = () => resize();
    window.addEventListener('resize', onResize);
    return () => window.removeEventListener('resize', onResize);
  }, [resize]);

  useEffect(() => {
    if (focusSignal === appliedSignal.current) return;
    appliedSignal.current = focusSignal;
    if (focusSignal > 0) {
      queueMicrotask(() => {
        const textarea = textareaRef.current;
        if (!textarea) return;
        textarea.focus();
        const end = textarea.value.length;
        textarea.setSelectionRange(end, end);
        resize();
      });
    }
  }, [focusSignal, resize]);

  function handleKeydown(event: KeyboardEvent<HTMLTextAreaElement>) {
    if (event.key !== 'Enter') return;
    if (event.nativeEvent.isComposing || event.keyCode === 229) return;
    const modifier = event.metaKey || event.ctrlKey;
    if (event.shiftKey && !modifier) return;
    if (event.altKey) return;
    // While a turn is running, while syncing, or with an empty draft, Enter is
    // an ordinary newline: sending is guarded, drafting stays possible.
    if (busy || locked || !canSend) return;
    event.preventDefault();
    onSend();
  }

  function handleSubmit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!busy && !locked && canSend) {
      onSend();
    }
  }

  return (
    <div className="composer-wrap">
      <form className="composer-card" onSubmit={handleSubmit} noValidate>
        <textarea
          ref={textareaRef}
          className="composer-input"
          rows={1}
          placeholder="Describe the next change…"
          aria-label="Prompt"
          spellCheck
          value={value}
          onChange={(event) => onChange(event.target.value)}
          onKeyDown={handleKeydown}
          disabled={locked}
        />
        <div className="composer-actions">
          {busy ? (
            <button
              type="button"
              className="button button-danger-quiet composer-stop"
              onClick={onCancel}
              disabled={cancelling}
            >
              {cancelling ? (
                <Spinner size={13} />
              ) : (
                <Square size={11} fill="currentColor" aria-hidden="true" />
              )}
              {cancelling ? 'Stopping…' : 'Stop'}
            </button>
          ) : (
            <button
              type="submit"
              className="button button-primary composer-send"
              disabled={!canSend || locked}
            >
              <Send size={13} aria-hidden="true" />
              Send
            </button>
          )}
        </div>
      </form>
      <div className="composer-meta">
        <span className="composer-status" role="status" aria-live="polite">
          {busy ? (
            <>
              <span className="pulse-dot" aria-hidden="true" />
              {statusText || 'Working…'}
            </>
          ) : locked ? (
            'Refreshing workspace state…'
          ) : (
            'Enter sends · Shift+Enter newline'
          )}
        </span>
        <span className="composer-shortcut">
          {busy
            ? 'Stop cancels the active turn'
            : '⌘/Ctrl+Enter sends'}
        </span>
      </div>
    </div>
  );
}
