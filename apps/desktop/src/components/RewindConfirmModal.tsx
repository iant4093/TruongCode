// T36: destructive confirmation for "Rewind to here…" on a transcript turn.
// Accessible alertdialog with the template dialog styling: initial focus is on
// Cancel so Enter never rewinds by accident; Escape/backdrop cancel when idle.
// A running/cancelling turn, a pending permission or a resync blocks the
// Confirm button and explains the refusal inline (the backend enforces the
// same refusal and never cancels the turn). A failed rewind keeps the dialog
// open with the error inline; the caller also raises an error toast.
import { useEffect, useRef } from 'react';
import { AlertTriangle, RotateCcw } from 'lucide-react';
import { REWIND_BUSY_MESSAGE, REWIND_CONFIRM } from '../lib/messageHistory';
import { Spinner } from './ui';

export function RewindConfirmModal({
  busy,
  blocked,
  blockedMessage = REWIND_BUSY_MESSAGE,
  error,
  onCancel,
  onConfirm,
}: {
  /** True while the rewind IPC is in flight. */
  busy: boolean;
  /** True while a turn is running or another lifecycle operation blocks it. */
  blocked: boolean;
  /** T78: exact refusal copy for the current block (displayed vs same-workspace turn). */
  blockedMessage?: string;
  error: string | null;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  const panelRef = useRef<HTMLDivElement>(null);
  const cancelRef = useRef<HTMLButtonElement>(null);
  const busyRef = useRef(busy);
  busyRef.current = busy;

  function focusable(): HTMLElement[] {
    const panel = panelRef.current;
    if (!panel) return [];
    return Array.from(
      panel.querySelectorAll<HTMLElement>(
        'button:not([disabled]), input:not([disabled]), [href], select:not([disabled]), textarea:not([disabled])',
      ),
    );
  }

  useEffect(() => {
    // Safe default: focus Cancel, never Rewind.
    queueMicrotask(() => cancelRef.current?.focus());
    const handleWindowKeydown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        if (!busyRef.current) {
          event.preventDefault();
          event.stopPropagation();
          onCancel();
        }
        return;
      }
      if (event.key !== 'Tab') return;
      const items = focusable();
      if (items.length === 0) {
        event.preventDefault();
        panelRef.current?.focus();
        return;
      }
      const first = items[0] as HTMLElement;
      const last = items[items.length - 1] as HTMLElement;
      const active = document.activeElement;
      const inside =
        panelRef.current !== null && active instanceof Node && panelRef.current.contains(active);
      if (event.shiftKey) {
        if (!inside || active === first) {
          event.preventDefault();
          last.focus();
        }
      } else if (!inside || active === last) {
        event.preventDefault();
        first.focus();
      }
    };
    window.addEventListener('keydown', handleWindowKeydown, true);
    return () => window.removeEventListener('keydown', handleWindowKeydown, true);
    // Mounted for one confirmation; callbacks are read fresh from this render.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const confirmDisabled = busy || blocked;

  return (
    <div
      className="modal-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget && !busy) onCancel();
      }}
    >
      <div
        ref={panelRef}
        className="panel confirm-dialog delete-dialog rewind-dialog"
        role="alertdialog"
        aria-modal="true"
        aria-labelledby="rewind-message-title"
        aria-describedby="rewind-message-desc rewind-message-footnote"
        tabIndex={-1}
      >
        <div className="delete-dialog-heading">
          <span className="delete-dialog-icon" aria-hidden="true">
            <AlertTriangle size={16} />
          </span>
          <h3 id="rewind-message-title">{REWIND_CONFIRM.heading}</h3>
        </div>
        <p id="rewind-message-desc">{REWIND_CONFIRM.body}</p>
        <p id="rewind-message-footnote" className="delete-dialog-footnote">
          {REWIND_CONFIRM.footnote}
        </p>
        {blocked && !busy && (
          <p className="muted workspace-busy rewind-busy" role="status">
            {blockedMessage}
          </p>
        )}
        {error !== null && (
          <div className="error-banner workspace-inline-error delete-inline-error" role="alert">
            {error}
          </div>
        )}
        {busy && (
          <p className="muted workspace-busy" role="status">
            <Spinner size={13} />
            Rewinding…
          </p>
        )}
        <div className="confirm-actions workspace-actions">
          <button
            ref={cancelRef}
            type="button"
            className="button"
            onClick={onCancel}
            disabled={busy}
          >
            {REWIND_CONFIRM.cancel}
          </button>
          <button
            type="button"
            className="button button-danger"
            onClick={onConfirm}
            disabled={confirmDisabled}
            title={
              blocked && !busy
                ? blockedMessage
                : 'Remove this turn and later messages, restoring files'
            }
          >
            {busy ? <Spinner size={14} /> : <RotateCcw size={14} aria-hidden="true" />}
            {busy ? 'Rewinding…' : REWIND_CONFIRM.confirm}
          </button>
        </div>
      </div>
    </div>
  );
}
