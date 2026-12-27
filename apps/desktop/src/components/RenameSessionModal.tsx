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
  suggestOnOpen,
  previousRequest,
  onGenerate,
  busy,
  error,
  onCancel,
  onSubmit,
}: {
  currentTitle: string;
  suggestOnOpen: boolean;
  previousRequest?: Promise<void>;
  onGenerate?: () => Promise<string | null>;
  busy: boolean;
  /** Server-side failure from the last save attempt (kept in the dialog). */
  error: string | null;
  onCancel: () => void;
  onSubmit: (title: string) => Promise<void> | void;
}) {
  const [value, setValue] = useState(currentTitle);
  // Snapshot the previous request once, before this dialog starts its own.
  const [waiting, setWaiting] = useState(previousRequest);
  const [generating, setGenerating] = useState(suggestOnOpen && !previousRequest);
  const [suggestion, setSuggestion] = useState<string | null>(null);
  const [suggestionError, setSuggestionError] = useState<string | null>(
    suggestOnOpen && previousRequest ? 'Could not generate a second title while a request was pending.' : null,
  );
  const [validation, setValidation] = useState<string | null>(null);
  const panelRef = useRef<HTMLDivElement>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const requesting = useRef(false);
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

  function accept(title: string, focus = false) {
    setValue(title);
    setValidation(null);
    setSuggestionError(null);
    if (focus) queueMicrotask(() => {
      inputRef.current?.focus();
      inputRef.current?.select();
    });
  }

  async function generate() {
    if (busyRef.current || requesting.current || waiting || !panelRef.current?.isConnected) return;
    requesting.current = true;
    setGenerating(true);
    setSuggestionError(null);
    const next = await onGenerate?.();
    requesting.current = false;
    if (!panelRef.current?.isConnected) return;
    setGenerating(false);
    if (!next) {
      setSuggestionError('Could not generate a title. Try again or enter one manually.');
      return;
    }
    setSuggestion(next);
    // Preserve a typed draft until the user explicitly takes the suggestion.
    if (value === currentTitle || value === suggestion) accept(next);
  }

  // Capture only the opening action. A completed earlier request, a prop
  // refresh or a retry must never start another model call on its own.
  const openRequest = useRef(suggestOnOpen && !previousRequest ? generate : null);
  useEffect(() => {
    let cancelled = false;
    if (waiting) {
      void waiting.then(() => { if (!cancelled) setWaiting(undefined); });
    } else if (openRequest.current) {
      // Only the explicit Commands action can start a request on open.
      queueMicrotask(() => { if (!cancelled) void openRequest.current?.(); });
    }
    return () => { cancelled = true; };
  }, [waiting]);

  useEffect(() => {
    queueMicrotask(() => {
      if (panelRef.current?.contains(document.activeElement) && document.activeElement !== panelRef.current) return;
      if (generating) {
        panelRef.current?.focus();
        return;
      }
      inputRef.current?.focus();
      inputRef.current?.select();
    });
  }, [generating]);

  useEffect(() => {
    const handleWindowKeydown = (event: KeyboardEvent) => {
      if (event.isComposing || event.keyCode === 229) return;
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
    setSuggestionError(null);
    if (validation !== null) {
      setValidation(validateSessionTitle(next));
    }
  }

  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (busy || generating || requesting.current) return;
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
  const shownError = suggestionError ?? validation ?? error;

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
          {suggestOnOpen || suggestion ? <>Review before saving. Current title “{currentTitle}”</> : 'Updates everywhere after saving.'}
        </p>

        <form onSubmit={submit} noValidate onKeyDown={(event) => {
          if (event.key === 'Enter' && (event.repeat || event.nativeEvent.isComposing || event.keyCode === 229)) {
            event.preventDefault();
          }
        }}>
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
            placeholder="e.g. Fix flaky tests"
            spellCheck={false}
            autoComplete="off"
            autoCapitalize="off"
            disabled={busy || generating}
            aria-invalid={validation !== null || error !== null || over ? 'true' : undefined}
            aria-describedby="rename-title-hint"
          />
          <div className="rename-meta">
            <span id="rename-title-hint" className="muted">
              Trimmed before saving. Empty not allowed.
            </span>
            <span
              className={`rename-count tabular${over ? ' is-over' : ''}`}
              aria-live="polite"
            >
              {count}/{SESSION_TITLE_MAX_CHARS}
            </span>
          </div>
          {onGenerate && !generating && (
            <div className="rename-generator">
              <button type="button" className="button rename-generate" onClick={() => void generate()}
                disabled={busy || !!waiting} aria-describedby="rename-model-note">
                {suggestion ? 'Regenerate title' : 'Generate title'}
              </button>
              <span className="muted" id="rename-model-note">
                {waiting ? 'Waiting for the previous request to finish…' : 'Uses the title model with the first prompt in this chat.'}
              </span>
            </div>
          )}
          {suggestion && suggestion !== value && (
            <div className="rename-generator">
              <button type="button" className="button" onClick={() => accept(suggestion, true)}
                disabled={busy || generating} aria-describedby="rename-suggestion">
                Use suggestion
              </button>
              <span id="rename-suggestion" role="status" dir="auto">{suggestion}</span>
            </div>
          )}
          {shownError !== null && (
            <div className="error-banner workspace-inline-error rename-error" role="alert">
              {shownError}
            </div>
          )}
          {(busy || generating) && (
            <p className="muted workspace-busy" role="status">
              <Spinner size={13} />
              {generating ? 'Generating title…' : 'Saving…'}
            </p>
          )}
          <div className="confirm-actions">
            <button type="button" className="button" onClick={onCancel} disabled={busy}>
              Cancel
            </button>
            <button
              type="submit"
              className="button button-primary"
              disabled={busy || generating}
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
