// Template-style Rename session dialog (T5.2). Opened from Ctrl+R, the command
// palette and `/rename`: prefilled with the current title (focused + selected),
// Enter saves / Esc cancels, inline validation mirrors the host's trimmed
// non-empty ≤120-character rule, and the Save button locks while the
// `rename_session` round-trip is in flight. App owns the call + focus handoff.
import { useEffect, useRef, useState } from 'react';
import type { FormEvent } from 'react';
import { Pencil } from 'lucide-react';
import {
  SESSION_TITLE_MAX_CHARS,
  validateSessionTitle,
} from '../lib/sessions';
import { Spinner } from './ui';

export function RenameSessionModal({
  currentTitle,
  busy,
  error,
  onCancel,
  onSubmit,
}: {
  currentTitle: string;
  busy: boolean;
  /** Server-side failure from the last save attempt (kept in the dialog). */
  error: string | null;
  onCancel: () => void;
  onSubmit: (title: string) => Promise<void> | void;
}) {
  const [value, setValue] = useState(currentTitle);
  const [validation, setValidation] = useState<string | null>(null);
  const panelRef = useRef<HTMLDivElement>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const busyRef = useRef(busy);
  busyRef.current = busy;

  function focusable(): HTMLElement[] {
    const panel = panelRef.current;
    if (!panel) return [];
    return Array.from(
      panel.querySelectorAll<HTMLElement>(
        'input:not([disabled]), button:not([disabled]), [href], select:not([disabled]), textarea:not([disabled])',
      ),
    );
  }

  useEffect(() => {
    queueMicrotask(() => {
      inputRef.current?.focus();
      inputRef.current?.select();
    });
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
    // The dialog lives for one open; callbacks are read fresh through props on
    // the render that created it (App keeps them stable enough for a modal).
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  function change(next: string) {
    setValue(next);
    if (validation !== null) {
      setValidation(validateSessionTitle(next));
    }
  }

  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (busy) return;
    const message = validateSessionTitle(value);
    if (message !== null) {
      setValidation(message);
      inputRef.current?.focus();
      return;
    }
    setValidation(null);
    void onSubmit(value.trim());
  }

  const trimmed = value.trim();
  const count = Array.from(trimmed).length;
  const over = count > SESSION_TITLE_MAX_CHARS;
  const shownError = validation ?? error;

  return (
    <div
      className="modal-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget && !busy) onCancel();
      }}
    >
      <div
        ref={panelRef}
        className="panel confirm-dialog rename-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby="rename-title"
        aria-describedby="rename-desc"
        tabIndex={-1}
      >
        <h3 id="rename-title">Rename session</h3>
        <p id="rename-desc">
          Give this thread a clear title. The sidebar, top-bar breadcrumb and Home overview update
          as soon as you save.
        </p>

        <form onSubmit={submit} noValidate>
          <label className="settings-field" htmlFor="rename-title-input">
            <span>Session title</span>
          </label>
          <input
            ref={inputRef}
            id="rename-title-input"
            className="text-input"
            type="text"
            value={value}
            onChange={(event) => change(event.target.value)}
            placeholder="e.g. Fix the flaky auth tests"
            spellCheck={false}
            autoComplete="off"
            autoCapitalize="off"
            disabled={busy}
            aria-invalid={shownError !== null || over ? 'true' : undefined}
            aria-describedby="rename-title-hint"
          />
          <div className="rename-meta">
            <span id="rename-title-hint" className="muted">
              Trimmed before saving. Empty titles are not allowed.
            </span>
            <span
              className={`rename-count tabular${over ? ' is-over' : ''}`}
              aria-live="polite"
            >
              {count}/{SESSION_TITLE_MAX_CHARS}
            </span>
          </div>
          {shownError !== null && (
            <div className="error-banner workspace-inline-error rename-error" role="alert">
              {shownError}
            </div>
          )}
          {busy && (
            <p className="muted workspace-busy" role="status">
              <Spinner size={13} />
              Saving the new title…
            </p>
          )}
          <div className="confirm-actions workspace-actions">
            <button type="button" className="button" onClick={onCancel} disabled={busy}>
              Cancel
            </button>
            <button
              type="submit"
              className="button button-primary"
              disabled={busy}
              title="Save title (Enter)"
            >
              {busy ? (
                <Spinner size={14} />
              ) : (
                <Pencil size={14} aria-hidden="true" />
              )}
              {busy ? 'Saving…' : 'Save title'}
            </button>
          </div>
        </form>
      </div>
    </div>
  );
}
