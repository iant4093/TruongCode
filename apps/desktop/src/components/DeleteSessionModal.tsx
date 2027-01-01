// Destructive confirmation for deleting a session (T6.2, T31 undoable).
// Accessible alertdialog with the template dialog styling: initial focus is on
// Cancel so Enter never confirms by accident; Delete requires an explicit
// click or Shift+Tab + Enter. Escape/backdrop cancel when not busy; inline
// errors (a busy turn, a workspace change) keep the dialog open. Confirming
// only arms the pending delete + Undo toast — App sends the delete IPC after
// the 8-second window closes (`lib/pendingDelete.ts`).
import { useEffect, useRef } from 'react';
import { AlertTriangle, Trash2 } from 'lucide-react';
import { deleteConfirmCopy } from '../lib/sessionActions';
import { Spinner } from './ui';

export function DeleteSessionModal({
  title,
  isActive,
  remainingCount,
  workerCount,
  ready,
  busy,
  error,
  onCancel,
  onConfirm,
}: {
  /** Display title of the session being deleted. */
  title: string;
  /** True when the target is the active session (fallback copy differs). */
  isActive: boolean;
  /** Other top-level threads left in the workspace. */
  remainingCount: number;
  workerCount: number;
  ready: boolean;
  busy: boolean;
  error: string | null;
  onCancel: (reason?: 'backdrop') => void;
  onConfirm: () => void;
}) {
  const panelRef = useRef<HTMLDivElement>(null);
  const cancelRef = useRef<HTMLButtonElement>(null);
  const busyRef = useRef(busy);
  busyRef.current = busy;
  const copy = deleteConfirmCopy(title, isActive, remainingCount);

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
    // Safe default: focus Cancel, never Delete.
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

  return (
    <div
      className="modal-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget && !busy) onCancel('backdrop');
      }}
    >
      <div
        ref={panelRef}
        className="panel confirm-dialog delete-dialog"
        role="alertdialog"
        aria-modal="true"
        aria-labelledby="delete-session-title"
        aria-describedby="delete-session-desc delete-session-footnote"
        tabIndex={-1}
      >
        <div className="delete-dialog-heading">
          <span className="delete-dialog-icon" aria-hidden="true">
            <AlertTriangle size={16} />
          </span>
          <h3 id="delete-session-title">{copy.heading}</h3>
        </div>
        <p id="delete-session-desc" role="status">
          {ready ? copy.description : error ? 'Deletion is unavailable.' : 'Checking the session and its workers…'}
        </p>
        <p id="delete-session-footnote" className="delete-dialog-footnote">
          {ready && workerCount > 0 && (
            <>{workerCount} {workerCount === 1 ? 'worker chat' : 'worker chats'} will also be deleted. </>
          )}
          {ready && copy.footnote}
        </p>
        {error !== null && (
          <div className="error-banner workspace-inline-error delete-inline-error" role="alert">
            {error}
          </div>
        )}
        {busy && (
          <p className="muted workspace-busy" role="status">
            <Spinner size={13} />
            Deleting…
          </p>
        )}
        <div className="confirm-actions workspace-actions">
          <button
            ref={cancelRef}
            type="button"
            className="button"
            onClick={() => onCancel()}
            disabled={busy}
          >
            Cancel
          </button>
          <button
            type="button"
            className="button button-danger"
            onClick={onConfirm}
            disabled={busy || !ready}
            title="Delete this session (undo for 8 seconds)"
          >
            {busy ? <Spinner size={14} /> : <Trash2 size={14} aria-hidden="true" />}
            {busy ? 'Deleting…' : 'Delete session'}
          </button>
        </div>
      </div>
    </div>
  );
}
