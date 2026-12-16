// T111 — masked, write-only `request_secret` modal.
//
// Shown while the agent's `request_secret` tool is blocked waiting for the user
// to provide a secret (the `secret-requested` event / `pending_secret_requests`
// recovery). It is a focus-trapped dialog:
//
// * the secret name is shown in mono and is locked (the model asked for exactly
//   this variable; the user only supplies the value);
// * the optional reason and the requested scope are shown, and the scope can
//   be switched between Project (default, overrides global) and Global before
//   saving;
// * the value field is `type=password` with a Show/Hide toggle while typing,
//   never prefilled, `autoComplete="new-password"`, and kept only in this
//   component's state until it is sent once to `answer_secret_request`;
// * the value is cleared on a successful save and discarded with the component
//   when the prompt closes (save/skip/cancel) — it is never written to
//   localStorage, console, the transcript, an event or any other IPC call;
// * Esc = Skip (non-error: the tool resumes with "User declined to provide the
//   secret." and the turn continues), ⌘/Ctrl+Enter = Save, Ctrl+C = cancel the
//   running turn through the existing host path (the Stop button / Ctrl+G work
//   too; the modal closes when the host emits `secret-resolved(cancelled)`);
// * inline value validation mirrors T107's store rules before the single IPC
//   round-trip; a host rejection (invalid value or store error) is shown inline
//   and the text stays in the field for retry; stale ids are cleared by the
//   parent after re-reading `pending_secret_requests`.
import { useEffect, useId, useRef, useState } from 'react';
import {
  Eye,
  EyeOff,
  KeyRound,
  Loader2,
  ShieldCheck,
} from 'lucide-react';
import type { EnvSecretScope, PendingSecretRequest } from '../contract';
import {
  SECRET_PROMPT_HELPER,
  secretPromptHeading,
  secretPromptScopeHint,
  secretPromptScopeLabel,
  validateSecretPromptValue,
} from '../lib/secretPrompt';

export interface SecretRequestModalProps {
  /** The oldest pending request (the queue shows one at a time). */
  pending: PendingSecretRequest;
  /** Number of pending requests in the queue (shows a "N pending" badge). */
  pendingCount: number;
  /** A save/skip/cancel command for this request is in flight. */
  busy: boolean;
  /** Last backend error for this request (shown inline). */
  error: string | null;
  /**
   * Send the typed value + chosen scope to `answer_secret_request` once.
   * Resolves `true` when the host accepted the save (the modal's value is then
   * cleared and the parent removes the pending request), `false` on a clean
   * host rejection (inline error, value kept for retry).
   */
  onSubmit: (value: string, scope: EnvSecretScope) => Promise<boolean> | boolean;
  /** Skip the prompt (Esc / Skip): non-error decline; the turn continues. */
  onSkip: () => void;
  /** Cancel the running turn through the existing host path (Ctrl+C / Cancel turn). */
  onCancelTurn: () => void;
  /** Clear the backend error as soon as the user edits the value/scope. */
  onClearError?: () => void;
  /** Platform label for the shortcut hint (`⌘` on macOS, `Ctrl` elsewhere). */
  isMac?: boolean;
}

/** Platform probe for the save-key hint; App passes `isMac` explicitly in tests. */
function detectMacPlatform(): boolean {
  try {
    return typeof navigator !== 'undefined' && /Mac/i.test(navigator.userAgent || '');
  } catch {
    return false;
  }
}

function focusables(panel: HTMLElement | null): HTMLElement[] {
  if (!panel) return [];
  return Array.from(
    panel.querySelectorAll<HTMLElement>(
      'input:not([disabled]), button:not([disabled]), [href], [tabindex]:not([tabindex="-1"])',
    ),
  ).filter((element) => element.getAttribute('aria-hidden') !== 'true');
}

export function SecretRequestModal({
  pending,
  pendingCount,
  busy,
  error,
  onSubmit,
  onSkip,
  onCancelTurn,
  onClearError,
  isMac = detectMacPlatform(),
}: SecretRequestModalProps) {
  const baseId = useId();
  const titleId = `${baseId}-title`;
  const descId = `${baseId}-desc`;
  const valueId = `${baseId}-value`;
  const helperId = `${baseId}-helper`;
  const valueErrorId = `${baseId}-value-error`;
  const hostErrorId = `${baseId}-host-error`;
  const scopeLabelId = `${baseId}-scope-label`;

  const [value, setValue] = useState('');
  const [showValue, setShowValue] = useState(false);
  const [scope, setScope] = useState<EnvSecretScope>(pending.scope);
  const [fieldError, setFieldError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  const panelRef = useRef<HTMLDivElement | null>(null);
  const valueRef = useRef<HTMLInputElement | null>(null);
  const previousFocusRef = useRef<HTMLElement | null>(null);
  const optionsRef = useRef({ pending, busy, error, onSubmit, onSkip, onCancelTurn, onClearError });
  optionsRef.current = { pending, busy, error, onSubmit, onSkip, onCancelTurn, onClearError };
  const stateRef = useRef({ value, scope, saving, fieldError });
  stateRef.current = { value, scope, saving, fieldError };

  const blocked = busy || saving;

  // Focus the value field when the prompt appears; restore the previous focus
  // (usually the composer) when it closes.
  useEffect(() => {
    previousFocusRef.current =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;
    valueRef.current?.focus();
    return () => {
      const previous = previousFocusRef.current;
      if (previous && previous.isConnected) previous.focus();
    };
  }, []);

  // A new host error focuses the value field so the user can correct it.
  useEffect(() => {
    if (error !== null) {
      valueRef.current?.focus();
    }
  }, [error]);

  /** Validate and send the value once. Returns true when accepted. */
  async function submit() {
    const current = stateRef.current;
    if (optionsRef.current.busy || current.saving) return false;
    const validation = validateSecretPromptValue(current.value);
    if (validation !== null) {
      setFieldError(validation);
      valueRef.current?.focus();
      return false;
    }
    setFieldError(null);
    optionsRef.current.onClearError?.();
    setSaving(true);
    try {
      const accepted = await optionsRef.current.onSubmit(current.value, current.scope);
      if (accepted) {
        // Saved: drop the write-only value from state immediately (the parent
        // also unmounts this dialog once the pending request is removed).
        setValue('');
        setShowValue(false);
      }
      return accepted;
    } catch {
      return false;
    } finally {
      setSaving(false);
    }
  }

  // Window-level capture handler: Esc must skip (never stop the turn), Tab
  // stays inside the dialog, ⌘/Ctrl+Enter saves, Ctrl+C cancels the turn
  // (matching the existing turn-cancel shortcut; Cmd+C is left alone so macOS
  // copy still works if a text field is ever selectable).
  useEffect(() => {
    const handleWindowKeydown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
        const current = optionsRef.current;
        if (!current.busy && !stateRef.current.saving) {
          // Drop the write-only value immediately; the parent closes the
          // dialog when the host emits secret-resolved(skipped).
          setValue('');
          setShowValue(false);
          current.onSkip();
        }
        return;
      }
      if (event.key === 'Tab') {
        const items = focusables(panelRef.current);
        if (items.length === 0) {
          event.preventDefault();
          panelRef.current?.focus();
          return;
        }
        const first = items[0] as HTMLElement;
        const last = items[items.length - 1] as HTMLElement;
        const active = document.activeElement;
        const inside =
          panelRef.current !== null &&
          active instanceof Node &&
          panelRef.current.contains(active);
        if (event.shiftKey) {
          if (!inside || active === first) {
            event.preventDefault();
            last.focus();
          }
        } else if (!inside || active === last) {
          event.preventDefault();
          first.focus();
        }
        return;
      }
      if (event.key === 'Enter' && (event.metaKey || event.ctrlKey)) {
        event.preventDefault();
        event.stopPropagation();
        void submit();
        return;
      }
      if (
        event.ctrlKey &&
        !event.metaKey &&
        !event.altKey &&
        event.key.toLowerCase() === 'c'
      ) {
        // Existing cancel-turn path (Stop button / Ctrl+G stay available too).
        event.preventDefault();
        event.stopPropagation();
        setValue('');
        setShowValue(false);
        optionsRef.current.onCancelTurn();
      }
    };
    window.addEventListener('keydown', handleWindowKeydown, true);
    return () => window.removeEventListener('keydown', handleWindowKeydown, true);
    // `submit` reads the latest props/state through refs; register once.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  function handleSubmit(event: React.FormEvent<HTMLFormElement>) {
    event.preventDefault();
    void submit();
  }

  function handleSkip() {
    if (blocked || stateRef.current.saving) return;
    setValue('');
    setShowValue(false);
    onSkip();
  }

  function handleCancelTurn() {
    // Cancel the running turn; the host resolves the pending request as
    // cancelled and the parent closes this dialog. Drop the typed value now so
    // it cannot linger while the turn unwinds.
    setValue('');
    setShowValue(false);
    onCancelTurn();
  }

  function updateValue(next: string) {
    setValue(next);
    if (fieldError !== null) setFieldError(null);
    onClearError?.();
  }

  function updateScope(next: EnvSecretScope) {
    setScope(next);
    onClearError?.();
  }

  const describedBy = [
    descId,
    helperId,
    fieldError !== null ? valueErrorId : null,
    error !== null ? hostErrorId : null,
  ]
    .filter((id): id is string => id !== null)
    .join(' ');
  const platformHint = isMac ? '⌘Enter' : 'Ctrl+Enter';
  const reason = pending.reason?.trim();

  return (
    <div className="modal-backdrop secret-prompt-backdrop" data-secret-prompt-backdrop>
      <div
        ref={panelRef}
        className="panel confirm-dialog secret-prompt-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        aria-describedby={descId}
        aria-busy={blocked || undefined}
        tabIndex={-1}
        data-secret-prompt
        data-secret-id={pending.id}
        data-secret-name={pending.name}
      >
        <div className="commands-dialog-heading secret-prompt-head">
          <span className="secret-prompt-shield" aria-hidden="true">
            <KeyRound size={18} />
          </span>
          <div className="commands-dialog-heading-copy">
            <h3 id={titleId}>{secretPromptHeading(pending)}</h3>
            <p id={descId} className="muted secret-prompt-desc">
              The agent is paused until you provide this secret. The value is
              write-only and is never shown to the model or added to the chat.
            </p>
          </div>
          {pendingCount > 1 && (
            <span
              className="question-dock-queue secret-prompt-queue"
              title="More secret requests are waiting after this one"
              data-secret-prompt-queue
            >
              {pendingCount} pending
            </span>
          )}
        </div>

        <div className="secret-prompt-meta">
          <div className="secret-prompt-row">
            <span className="secret-prompt-label">Secret</span>
            <code className="secret-prompt-name mono" data-secret-prompt-name>
              {pending.name}
            </code>
          </div>
          {reason !== undefined && reason.length > 0 && (
            <div className="secret-prompt-row">
              <span className="secret-prompt-label">Reason</span>
              <span className="secret-prompt-reason" data-secret-prompt-reason>
                {reason}
              </span>
            </div>
          )}
        </div>

        <form className="secret-prompt-form" onSubmit={handleSubmit} noValidate>
          <div className="settings-field commands-field secret-prompt-value-field">
            <label className="commands-label-row" htmlFor={valueId}>
              <span>
                Secret value <span className="commands-required" aria-hidden="true">*</span>
              </span>
              <span className="muted secret-prompt-value-kind">write-only · masked</span>
            </label>
            <span className="secrets-value-input">
              <input
                ref={valueRef}
                id={valueId}
                name="secret-prompt-value"
                className="text-input mono secrets-value-field secret-prompt-input"
                type={showValue ? 'text' : 'password'}
                value={value}
                disabled={blocked}
                aria-invalid={fieldError !== null || error !== null}
                aria-describedby={describedBy}
                placeholder="Type the secret value"
                autoComplete="new-password"
                autoCapitalize="off"
                autoCorrect="off"
                spellCheck={false}
                onChange={(event) => updateValue(event.target.value)}
              />
              <button
                type="button"
                className="button button-quiet secrets-reveal secret-prompt-reveal"
                onClick={() => setShowValue((previous) => !previous)}
                disabled={blocked}
                aria-pressed={showValue}
                aria-label={showValue ? 'Hide secret value' : 'Show secret value'}
                title={showValue ? 'Hide value' : 'Show value while typing'}
              >
                {showValue ? (
                  <EyeOff size={14} aria-hidden="true" />
                ) : (
                  <Eye size={14} aria-hidden="true" />
                )}
                <span>{showValue ? 'Hide' : 'Show'}</span>
              </button>
            </span>
            {fieldError !== null && (
              <p id={valueErrorId} className="question-error secret-prompt-field-error" role="alert">
                {fieldError}
              </p>
            )}
          </div>

          <div className="settings-field commands-field secret-prompt-scope-field">
            <span className="commands-label-row">
              <span id={scopeLabelId}>Save to scope</span>
              <span className="muted secret-prompt-requested">
                Requested: {secretPromptScopeLabel(pending.scope)}
              </span>
            </span>
            <div
              className="commands-scope-group secrets-scope-group secret-prompt-scope"
              role="radiogroup"
              aria-labelledby={scopeLabelId}
            >
              {(['project', 'global'] as const).map((option) => {
                const checked = scope === option;
                return (
                  <label
                    key={option}
                    className={`commands-scope-option secret-prompt-scope-option${
                      checked ? ' is-selected' : ''
                    }`}
                  >
                    <input
                      type="radio"
                      name={`${baseId}-scope`}
                      value={option}
                      checked={checked}
                      disabled={blocked}
                      onChange={() => updateScope(option)}
                    />
                    <span className="commands-scope-copy">
                      <span className="commands-scope-title">
                        {secretPromptScopeLabel(option)}
                      </span>
                      <span className="muted commands-scope-hint">
                        {secretPromptScopeHint(option)}
                      </span>
                    </span>
                  </label>
                );
              })}
            </div>
          </div>

          <p className="secret-prompt-helper" id={helperId}>
            <ShieldCheck size={13} aria-hidden="true" />
            <span>{SECRET_PROMPT_HELPER}</span>
          </p>

          {error !== null && error.length > 0 && (
            <p
              id={hostErrorId}
              className="question-error error-banner secret-prompt-error"
              role="alert"
              data-secret-prompt-error
            >
              {error}
            </p>
          )}

          <div className="secret-prompt-actions">
            <button
              type="submit"
              className="button button-primary secret-prompt-save"
              disabled={blocked}
            >
              {blocked ? (
                <>
                  <Loader2 size={14} className="spin" aria-hidden="true" />
                  Saving…
                </>
              ) : (
                'Save secret'
              )}
            </button>
            <button
              type="button"
              className="button button-quiet secret-prompt-skip"
              onClick={handleSkip}
              disabled={blocked}
            >
              Skip
            </button>
            <button
              type="button"
              className="button button-quiet button-danger-quiet secret-prompt-cancel"
              onClick={handleCancelTurn}
              title="Cancel the running turn (Ctrl+C)"
            >
              Cancel turn
            </button>
            <span className="secret-prompt-keys-hint" data-secret-keys-hint>
              {platformHint} save · Esc skip · Ctrl+C cancel turn
            </span>
          </div>

          <p className="muted secret-prompt-note">
            Skip tells the agent you will not provide the value — the turn continues without it.
            The value is stored locally in the app&apos;s <code>0600</code> secrets file (not the OS
            keychain, not encrypted at rest) and is only injected into shell commands.
          </p>
        </form>
      </div>
    </div>
  );
}
