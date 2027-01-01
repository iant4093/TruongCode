// The composer can open this form before the settings catalog is loaded.
import { useEffect, useRef, useState } from 'react';
import type { FormEvent, KeyboardEvent as ReactKeyboardEvent, MouseEvent } from 'react';
import { Eye, EyeOff, KeyRound, RefreshCw, ShieldCheck, X } from 'lucide-react';
import type { EnvSecretDto, EnvSecretInput, EnvSecretScope, EnvSecretsOverview } from '../contract';
import { isMacPlatform } from '../lib/contextMenu';
import { describeError } from '../lib/format';
import {
  SECRET_SCOPE_META,
  SECRETS_PER_SCOPE_MAX,
  SECRET_VALUE_MAX_BYTES,
  secretFormHasErrors,
  secretInjectionHint,
  secretScopeAtCapacity,
  secretScopeLabel,
  secretWillRotate,
  validateSecretForm,
  validateSecretName,
  validateSecretValue,
} from '../lib/secrets';
import type { SecretFormErrors } from '../lib/secrets';
import { acceptsDialogKey, cycleDialogTab, guardDialogReturn } from '../lib/dialogTab';
import { getContextMenuRequest, hideContextMenu } from './ContextMenu';
import { Spinner } from './ui';

function FieldError({ id, message }: { id: string; message: string | null | undefined }) {
  if (message === null || message === undefined) return null;
  return (
    <div id={id} className="commands-field-error" role="alert">
      {message}
    </div>
  );
}

/**
 * Add (`row` null) or rotate (`row` set) one secret. `onSave` resolves with the
 * clean host error string, or `null` on success (the parent closes the dialog).
 * The value is write-only: it starts empty on every open (never prefilled on
 * rotate) and is cleared as soon as the save succeeds.
 */
export function SecretEditorModal({
  row,
  overview,
  initialScope = 'project',
  initialName,
  locked = false,
  returnFocus,
  onCancel,
  onSave,
}: {
  /** The secret being rotated, or null to add a new secret. */
  row: EnvSecretDto | null;
  /** Current metadata for conflict/cap hints (never values). */
  overview: EnvSecretsOverview | null;
  /** Default scope for a new secret (Project unless an empty-state CTA says otherwise). */
  initialScope?: EnvSecretScope;
  /** Validated /secret name only. Values are never prefilled. */
  initialName?: string;
  /** True while an update is installing or the runtime is not editable. */
  locked?: boolean;
  /** The exact Settings control that opened this editor, while its overview is current. */
  returnFocus?: HTMLButtonElement;
  onCancel: () => void;
  onSave: (input: EnvSecretInput) => Promise<string | null>;
}) {
  const editing = row !== null;
  const [name, setName] = useState(row?.name ?? initialName ?? '');
  const [scope, setScope] = useState<EnvSecretScope>(row?.scope ?? initialScope);
  const [value, setValue] = useState('');
  const [showValue, setShowValue] = useState(false);
  const [errors, setErrors] = useState<SecretFormErrors>({});
  const [hostError, setHostError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const panelRef = useRef<HTMLDivElement>(null);
  const formRef = useRef<HTMLFormElement>(null);
  const nameRef = useRef<HTMLInputElement>(null);
  const valueRef = useRef<HTMLInputElement>(null);
  const submittingRef = useRef(false);
  submittingRef.current = submitting;

  function dismiss(key?: 'Escape' | 'Enter') {
    const panel = panelRef.current;
    const active = document.activeElement;
    const restore = returnFocus?.isConnected && !returnFocus.disabled && !document.hidden &&
      !returnFocus.closest('[inert], [hidden], [aria-hidden="true"]') && !getContextMenuRequest() &&
      panel?.closest('.secrets-panel')?.contains(returnFocus) &&
      (active === document.body || panel.contains(active));
    onCancel();
    if (restore && returnFocus && document.activeElement === active) {
      if (key) guardDialogReturn(returnFocus, key);
      returnFocus.focus();
    }
  }
  function dismissButton(event: MouseEvent<HTMLButtonElement>) {
    // Native non-pointer clicks can be followed by a held Enter repeat.
    dismiss(event.detail === 0 ? 'Enter' : undefined);
  }
  const cancelRef = useRef(dismiss);
  cancelRef.current = dismiss;
  useEffect(() => {
    const panel = panelRef.current;
    const frame = panel?.closest('.secrets-panel')?.closest('.app-window-frame');
    // In macOS WebKit, Option+Tab can re-enter through the covered sidebar
    // after tabbing out to browser chrome. Keep the native event untouched.
    let optionTab: KeyboardEvent | null = null;
    const clearOption = () => { optionTab = null; };
    function checkOptionFocus(event: FocusEvent) {
      const key = optionTab;
      clearOption();
      const target = event.target;
      if (!key || key.defaultPrevented || !panel?.isConnected || document.hidden ||
          !(target instanceof HTMLElement) || target !== document.activeElement ||
          !frame?.contains(target) || !frame.contains(panel) || panel.contains(target) ||
          panel.closest('[inert], [hidden], [aria-hidden="true"]') || getContextMenuRequest() ||
          target.closest('[role="dialog"], [role="menu"], [aria-modal="true"]')) return;
      const buttons = panel.querySelectorAll<HTMLButtonElement>('button:enabled');
      (buttons[key.shiftKey ? buttons.length - 1 : 0] ?? panel).focus();
    }
    function handleEditorKey(event: KeyboardEvent) {
      clearOption();
      // The Edit menu lives outside this dialog and owns its first dismissal.
      const menu = getContextMenuRequest();
      if (menu) {
        if (acceptsDialogKey(panel, event) && event.key === 'Escape' && !event.repeat &&
            menu.menuId === 'edit-context-menu' && menu.anchor &&
            panel.closest('.secrets-panel') && panel.contains(menu.anchor)) {
          guardDialogReturn(menu.anchor, 'Escape');
        }
        return;
      }
      if (!panel ||
          (!panel.contains(document.activeElement) && document.activeElement !== document.body) ||
          (event.target instanceof HTMLElement && event.target !== document.body && !panel.contains(event.target))) return;
      if (frame && event.key === 'Tab' && event.altKey && !event.metaKey && !event.ctrlKey &&
          !event.getModifierState('AltGraph') && !event.isComposing && event.keyCode !== 229 &&
          /Mac.*AppleWebKit/i.test(navigator.userAgent) && !/Chrom(?:e|ium)/i.test(navigator.userAgent)) {
        optionTab = event;
      }
      if (!acceptsDialogKey(panel, event)) return;
      if (event.key === 'Tab') cycleDialogTab(panel, event);
      if (event.key !== 'Escape') return;
      event.preventDefault();
      event.stopPropagation();
      if (!submittingRef.current && !event.repeat) cancelRef.current('Escape');
    }
    const owner = new AbortController();
    const capture = { signal: owner.signal, capture: true };
    window.addEventListener('keydown', handleEditorKey, capture);
    window.addEventListener('focusin', checkOptionFocus, capture);
    window.addEventListener('keyup', clearOption, capture);
    window.addEventListener('pointerdown', clearOption, capture);
    window.addEventListener('blur', clearOption, { signal: owner.signal });
    return () => {
      owner.abort();
      const menu = getContextMenuRequest();
      if (menu?.menuId === 'edit-context-menu' && menu.anchor && panel?.contains(menu.anchor)) hideContextMenu();
    };
  }, [row, initialName, initialScope]);

  useEffect(() => {
    // A named /secret can start in the masked field, like a rotation.
    if (editing || initialName) valueRef.current?.focus();
    else nameRef.current?.focus();
  }, [editing, initialName]);

  const effectiveName = editing ? row.name : name;
  const rotateHint = !editing && secretWillRotate(overview, name, scope);
  const atCapacity =
    !editing && secretScopeAtCapacity(overview, name, scope) && errors.name === undefined;

  async function submit() {
    if (submittingRef.current || locked) return;
    const nextErrors = validateSecretForm(
      { name: editing ? row.name : name, value, scope },
      { editing },
    );
    setErrors(nextErrors);
    setHostError(null);
    if (secretFormHasErrors(nextErrors)) {
      if (nextErrors.name !== undefined) nameRef.current?.focus();
      else valueRef.current?.focus();
      return;
    }
    submittingRef.current = true;
    setSubmitting(true);
    try {
      const error = await onSave({
        name: editing ? row.name : name,
        value,
        scope,
      });
      if (error !== null) {
        setHostError(error);
        setSubmitting(false);
        return;
      }
      // Saved: drop the write-only value from component state immediately; the
      // parent closes the dialog (unmounting it) after the save resolves.
      setValue('');
      setShowValue(false);
      setSubmitting(false);
    } catch (reason) {
      setHostError(describeError(reason));
      setSubmitting(false);
    }
  }

  function handleSubmit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    void submit();
  }

  function handleKeyDown(event: ReactKeyboardEvent<HTMLFormElement>) {
    if ((event.metaKey || event.ctrlKey) && event.key === 'Enter') {
      event.preventDefault();
      void submit();
    }
  }

  const previewName = effectiveName.trim().length > 0 ? effectiveName.trim() : 'NAME';

  return (
    <div
      className="modal-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget && !submitting) {
          if (returnFocus) event.preventDefault();
          dismiss();
        }
      }}
    >
      <div
        ref={panelRef}
        className="panel confirm-dialog commands-dialog secrets-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby="secret-dialog-title"
        aria-describedby="secret-dialog-desc"
        aria-busy={submitting || undefined}
        tabIndex={-1}
      >
        <div className="commands-dialog-heading">
          <span className="commands-dialog-icon" aria-hidden="true">
            <KeyRound size={16} />
          </span>
          <div className="commands-dialog-heading-copy">
            <h3 id="secret-dialog-title">
              {editing ? `Rotate ${row.name}` : 'Add secret'}
            </h3>
            <p id="secret-dialog-desc" className="muted">
              {editing
                ? 'Enter a new value. The current value is never shown; the stored value is replaced when you save.'
                : 'Store a named environment secret for shell commands. Values are write-only: they are never shown again after saving.'}
            </p>
          </div>
          <button
            type="button"
            className="button button-quiet commands-dialog-close"
            onClick={dismissButton}
            disabled={submitting}
            aria-label="Close secret editor"
            title="Close (Esc)"
          >
            <X size={15} aria-hidden="true" />
          </button>
        </div>

        <form
          ref={formRef}
          className="commands-form secrets-form"
          onSubmit={handleSubmit}
          onKeyDown={handleKeyDown}
          noValidate
        >
          <label className="settings-field commands-field secrets-caption-field" htmlFor="secret-name">
            <span className="commands-label-row">
              <span>
                Name <span className="commands-required" aria-hidden="true">*</span>
              </span>
              <span className="muted commands-count">{name.length}/64</span>
            </span>
            <input
              ref={nameRef}
              id="secret-name"
              name="secret-name"
              className="text-input mono"
              type="text"
              value={effectiveName}
              readOnly={editing}
              disabled={submitting}
              aria-readonly={editing || undefined}
              aria-invalid={errors.name !== undefined}
              aria-describedby="secret-name-hint secret-name-error"
              placeholder="ELEVENLABS_API_KEY"
              autoComplete="off"
              autoCapitalize="characters"
              autoCorrect="off"
              spellCheck={false}
              maxLength={editing ? undefined : 64}
              onChange={(event) => {
                if (editing) return;
                setName(event.target.value);
                if (errors.name !== undefined) {
                  setErrors((previous) => ({ ...previous, name: undefined }));
                }
              }}
              onBlur={() => {
                if (!editing && name.length > 0) {
                  const error = validateSecretName(name);
                  setErrors((previous) => ({
                    ...previous,
                    name: error ?? undefined,
                  }));
                }
              }}
            />
            <span id="secret-name-hint" className="muted commands-hint">
              {editing
                ? 'Name and scope are locked when rotating.'
                : 'Uppercase letters, digits and underscores; starts with a letter (1–64 characters).'}
            </span>
            <FieldError id="secret-name-error" message={errors.name} />
          </label>

          <div className="settings-field commands-field secrets-caption-field">
            <span className="commands-label-row">
              <span id="secret-scope-label">Scope</span>
            </span>
            <div
              className="commands-scope-group secrets-scope-group"
              role="radiogroup"
              aria-labelledby="secret-scope-label"
            >
              {(['project', 'global'] as const).map((option) => (
                <label
                  key={option}
                  className={`commands-scope-option${scope === option ? ' is-selected' : ''}`}
                >
                  <input
                    type="radio"
                    name="secret-scope"
                    value={option}
                    id={`secret-scope-${option}`}
                    checked={scope === option}
                    tabIndex={scope === option ? 0 : -1}
                    disabled={editing || submitting}
                    onChange={() => {
                      if (editing) return;
                      setScope(option);
                      setHostError(null);
                    }}
                  />
                  <span className="commands-scope-copy">
                    <span className="commands-scope-title">
                      {SECRET_SCOPE_META[option].label}
                    </span>
                    <span className="muted commands-scope-hint">
                      {SECRET_SCOPE_META[option].hint}
                    </span>
                  </span>
                </label>
              ))}
            </div>
            <span id="secret-scope-hint" className="muted commands-hint">
              {editing
                ? 'Scope is locked when rotating.'
                : scope === 'project'
                  ? initialName !== undefined && overview?.workspace_name
                    ? <>Applies only to <bdi title={overview.workspace_path}>{overview.workspace_name}</bdi> and overrides a global secret with the same name.</>
                    : 'Project secrets apply only to this workspace and override a global secret with the same name.'
                  : 'Global secrets apply to every workspace.'}
            </span>
            {rotateHint && (
              <p className="secrets-rotate-note" role="status">
                <RefreshCw size={12} aria-hidden="true" /> This will rotate the existing{' '}
                {secretScopeLabel(scope).toLowerCase()} secret <code>{effectiveName}</code>.
              </p>
            )}
            {atCapacity && (
              <p className="secrets-cap-note" role="status">
                The {secretScopeLabel(scope).toLowerCase()} scope already holds{' '}
                {overview?.max_per_scope ?? SECRETS_PER_SCOPE_MAX} secrets. Remove one before adding
                another.
              </p>
            )}
          </div>

          <label className="settings-field commands-field" htmlFor="secret-value">
            <span className="commands-label-row">
              <span>
                {editing ? 'New value' : 'Value'} <span className="commands-required" aria-hidden="true">*</span>
              </span>
              <span className="muted commands-count secrets-byte-count">
                {new TextEncoder().encode(value).length} / {SECRET_VALUE_MAX_BYTES} bytes
              </span>
            </span>
            <span className="secrets-value-input">
              <input
                ref={valueRef}
                id="secret-value"
                name="secret-value"
                className="text-input mono secrets-value-field"
                type={showValue ? 'text' : 'password'}
                value={value}
                disabled={submitting}
                aria-invalid={errors.value !== undefined}
                aria-describedby="secret-value-hint secret-value-error"
                placeholder={editing ? 'Enter a new value' : 'Paste the secret value'}
                autoComplete="new-password"
                autoCapitalize="off"
                autoCorrect="off"
                spellCheck={false}
                onChange={(event) => {
                  setValue(event.target.value);
                  if (errors.value !== undefined) {
                    setErrors((previous) => ({ ...previous, value: undefined }));
                  }
                }}
                onBlur={() => {
                  if (value.length > 0) {
                    const error = validateSecretValue(value);
                    setErrors((previous) => ({
                      ...previous,
                      value: error ?? undefined,
                    }));
                  }
                }}
              />
              <button
                type="button"
                className="button button-quiet secrets-reveal"
                onClick={() => setShowValue((previous) => !previous)}
                disabled={submitting}
                aria-pressed={showValue}
                aria-label={showValue ? 'Hide value' : 'Show value'}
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
            <span id="secret-value-hint" className="muted commands-hint secrets-helper">
              {secretInjectionHint(previewName)}
            </span>
            <FieldError id="secret-value-error" message={errors.value} />
          </label>

          <p className="muted secrets-dialog-note">
            <ShieldCheck size={13} aria-hidden="true" /> Stored locally in the app&apos;s{' '}
            <code>0600</code> secrets file (not the OS keychain, not encrypted at rest). Only bash
            and background shells receive the value; shell output, background logs/tails and tool
            results redact it best-effort.
          </p>

          {hostError !== null && (
            <div className="error-banner commands-form-error" role="alert">
              {hostError}
            </div>
          )}
          {locked && (
            <p className="muted workspace-busy" role="status">
              <Spinner size={13} /> {initialName !== undefined && overview === null
                ? 'Checking this project…' : 'Secrets are read-only right now.'}
            </p>
          )}
          {submitting && (
            <p className="muted workspace-busy" role="status">
              <Spinner size={13} /> Saving secret…
            </p>
          )}

          <div className="confirm-actions workspace-actions commands-dialog-actions">
            <span className="muted commands-shortcut-hint" aria-hidden="true">
              {isMacPlatform() ? '⌘Enter' : 'Ctrl+Enter'} to save · Esc to cancel
            </span>
            <button type="button" className="button" onClick={dismissButton} disabled={submitting}>
              Cancel
            </button>
            <button
              type="submit"
              className="button button-primary commands-save secrets-save"
              disabled={submitting || locked}
            >
              {submitting ? 'Saving…' : editing ? 'Rotate secret' : 'Add secret'}
            </button>
          </div>
        </form>
      </div>
    </div>
  );
}
