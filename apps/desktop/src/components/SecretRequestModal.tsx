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
//   native input until it is sent once to `answer_secret_request`;
// * the value is cleared on a successful save and discarded with the component
//   when the prompt closes (save/skip/cancel) — it is never written to
//   localStorage, console, the transcript, an event or any other IPC call;
// * Esc skips, ⌘/Ctrl+Enter saves and Ctrl+C cancels the verified requesting
//   turn even when it belongs to a background worker;
// * inline validation mirrors the host store. Uncertain delivery clears the
//   field and leaves only a metadata check, never a replay of the write.
import { useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import {
  Eye,
  EyeOff,
  KeyRound,
  Loader2,
  ShieldCheck,
} from 'lucide-react';
import type { EnvSecretScope, PendingSecretRequest } from '../contract';
import { getContextMenuRequest, hideContextMenu } from './ContextMenu';
import { acceptsDialogKey } from '../lib/dialogTab';
import { replyStatusMessage, type ReplyStatus } from '../lib/pendingReply';
import type { SecretOwner, SecretSubmitResult } from '../lib/secretPromptReview';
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
  owner?: SecretOwner | null;
  background?: boolean;
  progress?: ReplyStatus;
  conflicted?: boolean;
  skipping?: boolean;
  stopping?: boolean;
  canCancel?: boolean;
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
   * host rejection. An unverified delivery uses `reenter` to clear the field.
   */
  onSubmit: (value: string, scope: EnvSecretScope) => Promise<SecretSubmitResult> | SecretSubmitResult;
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
      'input:enabled:not([type="hidden"]), button:enabled, [href], [tabindex]',
    ),
  ).filter(element => element.tabIndex >= 0 &&
    !element.closest('[hidden], [inert], [aria-hidden="true"], [aria-disabled="true"], :disabled') &&
    element.checkVisibility?.({ visibilityProperty: true }) !== false &&
    (!(element instanceof HTMLInputElement) || element.type !== 'radio' || element.checked));
}

// React removes a dialog before clearing inert on the underlying frame.
// A replacement in this same root can inherit its focus return for one commit.
const pendingFocus = new WeakMap<HTMLElement, { from: Element | null; target: HTMLElement }>();

export function SecretRequestModal({
  pending,
  owner,
  background,
  progress,
  conflicted = false,
  skipping = false,
  stopping = false,
  canCancel = owner !== null,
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

  const [showValue, setShowValue] = useState(false);
  const [scope, setScope] = useState<EnvSecretScope>(pending.scope);
  const [fieldError, setFieldError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  const panelRef = useRef<HTMLDivElement | null>(null);
  const valueRef = useRef<HTMLInputElement | null>(null);
  const claimed = useRef<'save' | 'dismiss' | null>(null);
  const blocked = busy || saving || stopping;
  const optionsRef = useRef({ owner, blocked, scope, canCancel, onSubmit, onSkip, onCancelTurn, onClearError });
  optionsRef.current = { owner, blocked, scope, canCancel, onSubmit, onSkip, onCancelTurn, onClearError };
  const readOnly = blocked || owner === null;
  const recovering = progress && progress.phase !== 'sending';

  function clearInput() {
    if (valueRef.current) valueRef.current.value = '';
    setShowValue(false);
  }

  // Keep the write-only bytes out of React props, saved state and the DOM
  // value attribute. Clear even a detached input held by an old event target.
  useLayoutEffect(() => {
    const input = valueRef.current;
    const panel = panelRef.current;
    const root = panel?.closest('[data-secret-prompt-backdrop]')?.parentElement;
    const source = document.activeElement;
    const transfer = root && pendingFocus.get(root);
    if (root) pendingFocus.delete(root);
    const previous = transfer && (transfer.from === source || source === document.body) ? transfer.target : source;
    const initial = input?.disabled ? focusables(panel)[0] ?? panel : input;
    initial?.focus();
    return () => {
      if (input) input.value = '';
      // The Edit portal sits outside the panel. Retire only this field's menu.
      const menu = getContextMenuRequest();
      const active = document.activeElement;
      const ownedEdit = input && menu?.menuId === 'edit-context-menu' && menu.anchor === input;
      const inPortal = ownedEdit && active?.closest('#edit-context-menu[data-context-menu]');
      if (ownedEdit) hideContextMenu();
      if (!(previous instanceof HTMLElement) || !previous.isConnected || getContextMenuRequest() ||
          (!inPortal && !panel?.contains(active) && active !== document.body)) return;
      if (!root || (!inPortal && !previous.closest('[inert]'))) {
        previous.focus({ preventScroll: true });
        return;
      }
      const handoff = { from: active, target: previous };
      pendingFocus.set(root, handoff);
      queueMicrotask(() => {
        if (pendingFocus.get(root) !== handoff) return;
        pendingFocus.delete(root);
        if (!root.isConnected || !previous.isConnected || document.hidden ||
            previous.closest('[inert], [hidden], [aria-hidden="true"], :disabled') ||
            getContextMenuRequest() || document.querySelector('[aria-modal="true"], [role="alertdialog"], dialog[open]') ||
            (document.activeElement !== active && (active?.isConnected || document.activeElement !== document.body))) return;
        previous.focus({ preventScroll: true });
      });
    };
  }, []);

  useLayoutEffect(() => {
    if (recovering) {
      clearInput();
      const panel = panelRef.current;
      (panel?.querySelector<HTMLButtonElement>('.secret-prompt-check:enabled') ?? panel)?.focus();
    } else if (blocked) {
      if (stopping) clearInput();
      panelRef.current?.focus();
    } else if (error !== null) {
      valueRef.current?.focus();
    }
  }, [progress?.phase, blocked, error, stopping]);

  /** Claim synchronously before the first await, including native form submit. */
  async function submit() {
    const current = optionsRef.current;
    const input = valueRef.current;
    if (!input || current.blocked || current.owner === null || claimed.current) return false;
    const validation = validateSecretPromptValue(input.value);
    if (validation !== null) {
      setFieldError(validation);
      input.focus();
      return false;
    }
    claimed.current = 'save';
    setFieldError(null);
    current.onClearError?.();
    setShowValue(false);
    setSaving(true);
    try {
      const result = await current.onSubmit(input.value, current.scope);
      if (result !== false) clearInput();
      return result === true;
    } catch {
      clearInput();
      return false;
    } finally {
      claimed.current = null;
      setSaving(false);
    }
  }

  function dismiss(cancel: boolean) {
    const current = optionsRef.current;
    if (current.blocked || claimed.current || (cancel && !current.canCancel)) return;
    claimed.current = 'dismiss';
    clearInput();
    if (cancel) current.onCancelTurn();
    else current.onSkip();
    queueMicrotask(() => {
      if (claimed.current === 'dismiss') claimed.current = null;
    });
  }

  // Keep the dialog's shortcuts scoped to this input, including while a
  // permission is queued behind it. Cmd+C remains available for macOS copy.
  useEffect(() => {
    const handleWindowKeydown = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.isComposing || event.keyCode === 229) return;
      if (event.key !== 'Tab' && event.target instanceof HTMLElement &&
          !panelRef.current?.contains(event.target)) return;
      if (event.repeat && (event.key === 'Enter' || event.key === ' ' || event.key === 'Escape')) {
        if (event.key !== ' ' || event.target instanceof HTMLButtonElement) event.preventDefault();
        return;
      }
      if (event.key === 'Escape' && !event.metaKey && !event.ctrlKey && !event.altKey && !event.shiftKey) {
        event.preventDefault();
        event.stopPropagation();
        dismiss(false);
        return;
      }
      if (event.key === 'Tab') {
        const panel = panelRef.current;
        if (!acceptsDialogKey(panel, event) || getContextMenuRequest()) return;
        // WebKit can skip every button between the native fields. Keep
        // the selected scope as one stop and leave its arrows native.
        const items = focusables(panel);
        const at = items.findIndex(item => item === document.activeElement);
        const next = event.shiftKey ? (at <= 0 ? items.length - 1 : at - 1) : at + 1;
        event.preventDefault();
        (items[next] ?? items[0] ?? panel).focus();
        return;
      }
      if (event.key === 'Enter' && (event.metaKey || event.ctrlKey) && !event.altKey) {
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
        event.preventDefault();
        event.stopPropagation();
        if (!event.repeat) dismiss(true);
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

  function updateValue() {
    if (claimed.current === 'dismiss' && !busy) claimed.current = null;
    if (fieldError !== null) setFieldError(null);
    onClearError?.();
  }

  function keepNativeEdit(event: React.KeyboardEvent<HTMLInputElement>) {
    const field = event.currentTarget;
    if (readOnly || field.disabled || field.readOnly || field !== document.activeElement ||
        event.defaultPrevented || event.nativeEvent.isComposing || event.keyCode === 229 ||
        event.altKey || event.getModifierState('AltGraph') || event.ctrlKey === event.metaKey ||
        getContextMenuRequest()) return;
    const key = event.key.toLowerCase();
    // Let the focused field perform its own edits. Otherwise the window's
    // modal shortcut guard cancels the browser default before it can run.
    if (key === 'v' || key === 'z' || (key === 'y' && event.ctrlKey && !event.shiftKey)) {
      event.stopPropagation();
    }
  }

  function updateScope(next: EnvSecretScope) {
    if (readOnly || claimed.current) return;
    optionsRef.current.scope = next;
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
        aria-busy={(blocked && !recovering) || undefined}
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
          {owner && (
            <div className="secret-prompt-row">
              <span className="secret-prompt-label">Chat</span>
              <span className="secret-prompt-owner">
                <span>
                  {background ? 'Background chat' : 'Current chat'} · <code title={owner.root}>{owner.root.slice(0, 8)}</code>
                </span>
                <bdi>{owner.workspace}</bdi>
              </span>
            </div>
          )}
          {owner === null && !recovering && (
            <p className="secret-owner-note" role="status">
              Couldn’t verify the requesting chat. You can still skip this request.
            </p>
          )}
          {reason !== undefined && reason.length > 0 && (
            <div className="secret-prompt-row">
              <span className="secret-prompt-label">Reason</span>
              <span className="secret-prompt-reason" data-secret-prompt-reason>
                {reason}
              </span>
            </div>
          )}
        </div>

        <form className="secret-prompt-form" data-recovering={recovering ? '' : undefined}
          onSubmit={handleSubmit} noValidate>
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
                disabled={readOnly}
                aria-invalid={fieldError !== null || error !== null}
                aria-describedby={describedBy}
                placeholder="Type the secret value"
                autoComplete="new-password"
                autoCapitalize="off"
                autoCorrect="off"
                spellCheck={false}
                onChange={updateValue}
                onKeyDown={keepNativeEdit}
              />
              <button
                type="button"
                className="button button-quiet secrets-reveal secret-prompt-reveal"
                onClick={() => setShowValue((previous) => !previous)}
                disabled={readOnly}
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
                      disabled={readOnly}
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

          {recovering && (
            <div className="secret-prompt-recovery">
              <span role="status">
                {conflicted && progress.phase !== 'checking'
                  ? 'Request details changed. Check the current request before entering a value.'
                  : replyStatusMessage(progress.phase)}
              </span>
              <button type="button" className="button secret-prompt-check"
                onClick={progress.check} disabled={progress.phase === 'checking'}>
                Check status
              </button>
            </div>
          )}
          <div className="secret-prompt-actions">
            <button
              type="submit"
              className="button button-primary secret-prompt-save"
              onClick={(event) => { if (event.detail > 1) event.preventDefault(); }}
              disabled={readOnly}
            >
              {blocked && !recovering ? (
                <>
                  <Loader2 size={14} className="spin" aria-hidden="true" />
                  {stopping ? 'Stopping…' : skipping ? 'Skipping…' : 'Saving…'}
                </>
              ) : (
                'Save secret'
              )}
            </button>
            <button
              type="button"
              className="button button-quiet secret-prompt-skip"
              onClick={(event) => { if (event.detail < 2) dismiss(false); }}
              disabled={blocked}
            >
              Skip
            </button>
            <button
              type="button"
              className="button button-quiet button-danger-quiet secret-prompt-cancel"
              onClick={(event) => { if (event.detail < 2) dismiss(true); }}
              disabled={blocked || !canCancel}
              title={canCancel ? 'Cancel the requesting turn (Ctrl+C)' : 'No verified running turn to cancel'}
            >
              Cancel turn
            </button>
            <span className="secret-prompt-keys-hint" data-secret-keys-hint>
              {owner !== null && platformHint + ' save · '}Esc skip{canCancel && ' · Ctrl+C cancel turn'}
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
