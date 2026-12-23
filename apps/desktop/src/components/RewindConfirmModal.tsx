// Rewind stays unavailable until the native host has produced a review.
// Only the explicit Rewind button consumes it. Cancel owns initial focus.
import { useLayoutEffect, useRef } from 'react';
import { AlertTriangle, RotateCcw } from 'lucide-react';
import type { RewindAction, SessionRewindPreview } from '../contract';
import { REWIND_BUSY_MESSAGE, REWIND_CONFIRM, REWIND_RECOVERY } from '../lib/messageHistory';
import { Spinner } from './ui';

const fileAction: Record<RewindAction, string> = {
  restore: 'Overwrite', recreate: 'Recreate', remove: 'Delete', absent: 'Keep absent',
};

export function RewindConfirmModal({
  busy, blocked, blockedMessage = REWIND_BUSY_MESSAGE, error, preview, preparing,
  onCancel, onConfirm, onReview,
}: {
  busy: boolean;
  blocked: boolean;
  blockedMessage?: string;
  error: string | null;
  preview: SessionRewindPreview | null;
  preparing: boolean;
  onCancel: () => void;
  onConfirm: () => void;
  onReview: () => void;
}) {
  const panelRef = useRef<HTMLDivElement>(null);
  const cancelRef = useRef<HTMLButtonElement>(null);
  const reviewed = !preparing && !blocked && !error && preview;
  const changesFiles = reviewed && reviewed.files.some(file => file.action !== 'absent');
  const canReview = !reviewed && !preparing && !blocked && !busy && error !== REWIND_RECOVERY;
  const disabled = busy || !reviewed;

  useLayoutEffect(() => {
    // A checked review never moves focus to the destructive action.
    if (busy) panelRef.current?.focus();
    else cancelRef.current?.focus();
  }, [busy, preparing, error]);

  useLayoutEffect(() => {
    const handleWindowKeydown = (event: KeyboardEvent) => {
      const panel = panelRef.current;
      if (!panel || event.defaultPrevented || event.isComposing || event.keyCode === 229) return;
      if (event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
        if (!busy && !event.repeat) onCancel();
        return;
      }
      if (event.key !== 'Tab') return;
      const items = panel.querySelectorAll<HTMLElement>('button:not([disabled]), [tabindex="0"]');
      const first = items[0];
      const last = items[items.length - 1];
      const active = document.activeElement;
      if (!first || !last) {
        event.preventDefault();
        panel.focus();
      } else if (!panel.contains(active) || (event.shiftKey ? active === first : active === last)) {
        event.preventDefault();
        (event.shiftKey ? last : first).focus();
      }
    };
    window.addEventListener('keydown', handleWindowKeydown, true);
    return () => window.removeEventListener('keydown', handleWindowKeydown, true);
  }, [busy, onCancel]);

  return (
    <div className="modal-backdrop" onMouseDown={event => {
      if (event.button === 0 && event.target === event.currentTarget && !busy) onCancel();
    }}>
      <div ref={panelRef} className="panel confirm-dialog delete-dialog rewind-dialog"
        role="alertdialog" aria-modal="true" aria-labelledby="rewind-message-title"
        aria-describedby={'rewind-message-desc rewind-message-footnote' + (reviewed ? ' rewind-message-count' : '')}
        tabIndex={-1}>
        <div className="delete-dialog-heading">
          <span className="delete-dialog-icon" aria-hidden="true"><AlertTriangle size={16} /></span>
          <h3 id="rewind-message-title">{REWIND_CONFIRM.heading}</h3>
        </div>
        <p id="rewind-message-desc">{REWIND_CONFIRM.body}</p>
        {reviewed && (
          <>
            <p className="rewind-count" role="status" id="rewind-message-count">
              Permanently removes {reviewed.removed_messages} saved {reviewed.removed_messages === 1 ? 'message' : 'messages'}.
              {!changesFiles && ' No files will change.'}
            </p>
            {!!reviewed.files.length && (
              <ul className="rewind-files" aria-label="Files in this project" role="list" tabIndex={busy ? -1 : 0}>
                {reviewed.files.map(({ path, action }) => (
                  <li key={path} data-action={action}>
                    <span>{fileAction[action]}</span>
                    <bdi>{path}</bdi>
                  </li>
                ))}
              </ul>
            )}
          </>
        )}
        <p id="rewind-message-footnote" className="delete-dialog-footnote">
          {changesFiles ? REWIND_CONFIRM.footnote : 'This cannot be undone.'}
        </p>
        {blocked && !busy && <p className="muted workspace-busy rewind-busy" role="status">{blockedMessage}</p>}
        {error && <div className="error-banner workspace-inline-error delete-inline-error" role="alert">{error}</div>}
        {(busy || preparing) && <p className="muted workspace-busy" role="status">
          <Spinner size={13} /> {busy ? 'Rewinding…' : 'Checking saved messages and files…'}
        </p>}
        <div className="confirm-actions workspace-actions">
          <button ref={cancelRef} type="button" className="button" onClick={onCancel} disabled={busy}>
            {REWIND_CONFIRM.cancel}
          </button>
          {canReview && <button type="button" className="button" onClick={onReview}>Review again</button>}
          <button type="button" className="button button-danger" disabled={disabled}
            onClick={() => { if (!disabled) onConfirm(); }}
            onKeyDown={event => {
              if ((event.repeat || event.nativeEvent.isComposing || event.keyCode === 229) &&
                  (event.key === 'Enter' || event.key === ' ')) event.preventDefault();
            }}
            title={blocked && !busy ? blockedMessage : 'Remove this turn and later messages and apply the reviewed file changes'}>
            {busy ? <Spinner size={14} /> : <RotateCcw size={14} aria-hidden="true" />}
            {busy ? 'Rewinding…' : REWIND_CONFIRM.confirm}
          </button>
        </div>
      </div>
    </div>
  );
}
