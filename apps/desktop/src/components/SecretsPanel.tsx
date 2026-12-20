// Settings → Secrets (T107): write-only project/global environment secrets
// injected into bash and background shells, with best-effort output redaction.
//
// The list shows metadata only (name, scope, `Updated …`, masked dots) — a
// value is never prefilled, listed or shown again. Add/Rotate uses a modal
// with a password input + show/hide toggle (`autoComplete="new-password"`),
// uppercase name hint, Project-default scope (locked on rotate), inline
// validation mirroring the host, inline host errors, focus trap, Escape cancel
// and Cmd/Ctrl+Enter save. The value lives only in the open modal's state and
// is cleared on close/save. Delete asks for confirmation in an alertdialog.
//
// The panel is self-contained: it talks to the host through the typed
// `contract.ts` helpers (`listEnvSecrets` / `setEnvSecret` / `removeEnvSecret`)
// and re-reads on mount, so opening the tab reflects the active workspace.
import { useCallback, useEffect, useRef, useState } from 'react';
import type { FormEvent, KeyboardEvent as ReactKeyboardEvent } from 'react';
import { Eye, EyeOff, KeyRound, Plus, RefreshCw, ShieldCheck, Trash2, X } from 'lucide-react';
import { listEnvSecrets, removeEnvSecret, setEnvSecret } from '../contract';
import type {
  EnvSecretDto,
  EnvSecretInput,
  EnvSecretScope,
  EnvSecretsOverview,
} from '../contract';
import { describeError } from '../lib/format';
import {
  MASKED_SECRET_VALUE,
  SECRET_SCOPE_META,
  SECRETS_PER_SCOPE_MAX,
  SECRET_VALUE_MAX_BYTES,
  secretCounts,
  secretFormHasErrors,
  secretInjectionHint,
  secretOverridesGlobal,
  secretRowKey,
  secretScopeAtCapacity,
  secretScopeLabel,
  secretUpdatedLabel,
  secretWillRotate,
  sortedSecretRows,
  validateSecretForm,
  validateSecretName,
  validateSecretValue,
} from '../lib/secrets';
import type { SecretFormErrors } from '../lib/secrets';
import type { ShellPhase } from './Sidebar';
import { useDialogKeyboard } from '../lib/dialogKeyboard';
import { Badge, SectionTitle, Spinner } from './ui';

function FieldError({ id, message }: { id: string; message: string | null | undefined }) {
  if (message === null || message === undefined) return null;
  return (
    <div id={id} className="commands-field-error" role="alert">
      {message}
    </div>
  );
}

function RetryRow({ error, onRetry }: { error: string; onRetry: () => void }) {
  return (
    <div className="error-banner settings-error-row" role="alert">
      <span>{error}</span>
      <button type="button" className="button button-quiet settings-retry" onClick={onRetry}>
        Retry
      </button>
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

  useDialogKeyboard(panelRef, {
    blocked: () => submittingRef.current,
    onCancel,
  });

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
        if (event.target === event.currentTarget && !submitting) onCancel();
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
            onClick={onCancel}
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
          <label className="settings-field commands-field" htmlFor="secret-name">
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

          <div className="settings-field commands-field">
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
              ⌘Enter to save · Esc to cancel
            </span>
            <button type="button" className="button" onClick={onCancel} disabled={submitting}>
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

/**
 * Delete confirmation (alertdialog): names the exact secret and scope, warns
 * that shell commands stop receiving it, shows inline host errors and focuses
 * Cancel first. Escape cancels; focus is trapped while open.
 */
export function SecretDeleteDialog({
  row,
  busy,
  error,
  onCancel,
  onConfirm,
}: {
  row: EnvSecretDto;
  busy: boolean;
  error: string | null;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  const panelRef = useRef<HTMLDivElement>(null);
  const cancelRef = useRef<HTMLButtonElement>(null);
  const busyRef = useRef(busy);
  busyRef.current = busy;

  useDialogKeyboard(panelRef, {
    blocked: () => busyRef.current,
    onCancel,
  });

  useEffect(() => {
    cancelRef.current?.focus();
  }, []);

  return (
    <div
      className="modal-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget && !busy) onCancel();
      }}
    >
      <div
        ref={panelRef}
        className="panel confirm-dialog delete-dialog commands-delete-dialog secrets-delete-dialog"
        role="alertdialog"
        aria-modal="true"
        aria-labelledby="secret-delete-title"
        aria-describedby="secret-delete-desc"
        aria-busy={busy || undefined}
        tabIndex={-1}
      >
        <div className="delete-dialog-heading">
          <span className="delete-dialog-icon" aria-hidden="true">
            <Trash2 size={17} />
          </span>
          <div>
            <h3 id="secret-delete-title">Delete secret {row.name}?</h3>
            <p id="secret-delete-desc" className="muted">
              This removes the {secretScopeLabel(row.scope).toLowerCase()} secret{' '}
              <code className="mono">{row.name}</code> from the local secrets store. Shell commands
              will no longer receive <code className="mono">${row.name}</code>; output that was
              already redacted stays redacted. This cannot be undone.
            </p>
          </div>
        </div>
        <p id="secret-delete-footnote" className="delete-dialog-footnote">
          The stored value is deleted. Other secrets and both scopes are untouched.
        </p>
        {error !== null && (
          <div className="error-banner workspace-inline-error delete-inline-error" role="alert">
            {error}
          </div>
        )}
        {busy && (
          <p className="muted workspace-busy" role="status">
            <Spinner size={13} /> Deleting secret…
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
            Cancel
          </button>
          <button
            type="button"
            className="button button-danger commands-delete-confirm secrets-delete-confirm"
            onClick={onConfirm}
            disabled={busy}
          >
            {busy ? 'Deleting…' : 'Delete secret'}
          </button>
        </div>
      </div>
    </div>
  );
}

type EditorState =
  | { mode: 'add'; scope: EnvSecretScope }
  | { mode: 'rotate'; row: EnvSecretDto };

/**
 * Settings → Secrets page. `locked` is true while an update is installing;
 * `phase` mirrors the app shell (the page is read-only until the runtime is
 * ready). Adding/rotating/deleting is allowed while a turn runs.
 */
export function SecretsPanel({
  phase = 'ready',
  locked = false,
}: {
  phase?: ShellPhase;
  locked?: boolean;
}) {
  const [overview, setOverview] = useState<EnvSecretsOverview | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [editor, setEditor] = useState<EditorState | null>(null);
  const [pendingDelete, setPendingDelete] = useState<EnvSecretDto | null>(null);
  const [deleting, setDeleting] = useState(false);
  const [deleteError, setDeleteError] = useState<string | null>(null);
  const seqRef = useRef(0);
  const deletingRef = useRef(false);
  deletingRef.current = deleting;

  const load = useCallback(async () => {
    const seq = (seqRef.current += 1);
    setLoading(true);
    setError(null);
    try {
      const next = await listEnvSecrets();
      if (seq !== seqRef.current) return;
      setOverview(next);
    } catch (reason) {
      if (seq !== seqRef.current) return;
      setError(describeError(reason));
    } finally {
      if (seq === seqRef.current) setLoading(false);
    }
  }, []);

  useEffect(() => {
    if (phase !== 'ready') {
      setLoading(false);
      return;
    }
    void load();
    return () => {
      // Ignore a late response after unmount / phase change.
      seqRef.current += 1;
    };
  }, [phase, load]);

  const readOnly = locked || phase !== 'ready';
  const counts = overview === null ? null : secretCounts(overview);

  async function handleSave(input: EnvSecretInput): Promise<string | null> {
    try {
      const next = await setEnvSecret({
        ...input,
        workspace_path: overview?.workspace_path ?? null,
      });
      setOverview(next);
      setError(null);
      setEditor(null);
      return null;
    } catch (reason) {
      return describeError(reason);
    }
  }

  async function confirmDelete() {
    if (pendingDelete === null || deletingRef.current) return;
    deletingRef.current = true;
    setDeleting(true);
    setDeleteError(null);
    try {
      const next = await removeEnvSecret(
        pendingDelete.name,
        pendingDelete.scope,
        overview?.workspace_path ?? null,
      );
      setOverview(next);
      setError(null);
      setPendingDelete(null);
    } catch (reason) {
      setDeleteError(describeError(reason));
    } finally {
      deletingRef.current = false;
      setDeleting(false);
    }
  }

  function openAdd(scope: EnvSecretScope = 'project') {
    setEditor({ mode: 'add', scope });
  }

  function openRotate(row: EnvSecretDto) {
    setEditor({ mode: 'rotate', row });
  }

  function openDelete(row: EnvSecretDto) {
    setDeleteError(null);
    setPendingDelete(row);
  }

  function renderSection(
    scope: EnvSecretScope,
    rows: readonly EnvSecretDto[],
    titleId: string,
  ) {
    const sorted = sortedSecretRows(rows);
    const label = secretScopeLabel(scope);
    const isProject = scope === 'project';
    const cardTitle = isProject ? 'No project secrets yet' : 'No global secrets yet';
    const description = isProject
      ? overview === null
        ? ''
        : `Secrets stored for ${overview.workspace_name} only. They are injected into bash commands run in this workspace and override global secrets with the same name.`
      : 'Global secrets are injected into bash commands in every workspace. Use them for values shared across projects.';
    return (
      <section
        className="secrets-section"
        aria-labelledby={titleId}
        data-secret-section={scope}
      >
        <div className="secrets-section-head">
          <div className="secrets-section-title">
            <h3 id={titleId}>{label}</h3>
            {isProject && overview !== null && (
              <code className="secrets-workspace mono" title={overview.workspace_path}>
                {overview.workspace_name}
              </code>
            )}
            <Badge tone={isProject ? 'info' : 'muted'}>
              {sorted.length} / {overview?.max_per_scope ?? SECRETS_PER_SCOPE_MAX}
            </Badge>
          </div>
          <p className="muted secrets-section-hint">
            {isProject
              ? 'Project secrets override global secrets with the same name.'
              : 'Global secrets apply to every workspace.'}
          </p>
        </div>
        {sorted.length === 0 ? (
          <div className="card commands-empty secrets-empty" data-secret-empty={scope}>
            <div className="card-body commands-empty-body">
              <span className="settings-empty-icon" aria-hidden="true">
                <KeyRound size={18} />
              </span>
              <div>
                <div className="settings-card-title">{cardTitle}</div>
                <p className="muted settings-card-description">{description}</p>
                <button
                  type="button"
                  className="button commands-empty-add secrets-empty-add"
                  onClick={() => openAdd(scope)}
                  disabled={readOnly}
                >
                  <Plus size={14} aria-hidden="true" />
                  {isProject ? 'Add a project secret…' : 'Add a global secret…'}
                </button>
              </div>
            </div>
          </div>
        ) : (
          <ul className="commands-list secrets-list" aria-label={`${label} secrets`}>
            {sorted.map((row) => (
              <li
                key={secretRowKey(row)}
                className="commands-row secrets-row"
                data-secret-name={row.name}
                data-secret-scope={row.scope}
              >
                <div className="commands-row-main">
                  <div className="commands-row-head">
                    <span className="commands-name secrets-name mono">{row.name}</span>
                    <Badge tone={row.scope === 'project' ? 'info' : 'muted'}>
                      {secretScopeLabel(row.scope)}
                    </Badge>
                    {row.scope === 'project' && secretOverridesGlobal(overview, row.name) && (
                      <Badge
                        tone="muted"
                        title="This project secret overrides the global secret with the same name"
                      >
                        Overrides global
                      </Badge>
                    )}
                  </div>
                  <div className="secrets-value-line">
                    <span
                      className="secrets-mask mono"
                      aria-label="Value hidden (write-only)"
                      title="Values are write-only and never shown"
                    >
                      {MASKED_SECRET_VALUE}
                    </span>
                    <span className="muted secrets-write-only">write-only</span>
                  </div>
                  <div className="commands-row-meta">
                    <span className="muted secrets-updated">{secretUpdatedLabel(row.updated_at)}</span>
                  </div>
                </div>
                <div className="commands-row-actions secrets-row-actions">
                  <button
                    type="button"
                    className="button secrets-rotate"
                    onClick={() => openRotate(row)}
                    disabled={readOnly}
                    aria-label={`Rotate ${row.name}`}
                    title={`Rotate ${row.name}`}
                  >
                    <RefreshCw size={13} aria-hidden="true" />
                    Rotate
                  </button>
                  <button
                    type="button"
                    className="button button-quiet secrets-delete"
                    onClick={() => openDelete(row)}
                    disabled={readOnly}
                    aria-label={`Delete ${row.name}`}
                    title={`Delete ${row.name}`}
                  >
                    <Trash2 size={13} aria-hidden="true" />
                    Delete
                  </button>
                </div>
              </li>
            ))}
          </ul>
        )}
      </section>
    );
  }

  return (
    <section aria-labelledby="settings-secrets-title" className="commands-panel secrets-panel">
      <SectionTitle>
        <span id="settings-secrets-title">Secrets</span>
      </SectionTitle>
      <p className="settings-note">
        Named environment secrets for shell commands. Values are <strong>write-only</strong>: once
        saved they are never listed or shown again — only the name, scope and update time appear
        here. Secrets are injected into foreground <code>bash</code> and background shell commands
        for the active workspace (project secrets override global ones with the same name), and
        configured values are redacted from shell output, background logs/tails, completion
        notices and tool results. Values shorter than 6 characters are injected but not redacted.
      </p>
      {phase !== 'ready' ? (
        <div className="card settings-unavailable">
          <div className="card-body stack-sm">
            <div className="settings-card-title">
              {phase === 'loading' ? 'Starting…' : 'Connect a provider'}
            </div>
            <p className="muted settings-card-description">
              {phase === 'loading'
                ? 'Secrets are available when the runtime is ready.'
                : 'Finish setup to manage env secrets.'}
            </p>
          </div>
        </div>
      ) : loading && overview === null ? (
        <div className="settings-loading" role="status">
          <Spinner size={15} />
          <span>Loading secrets…</span>
        </div>
      ) : error !== null && overview === null ? (
        <RetryRow error={`Could not load secrets: ${error}`} onRetry={() => void load()} />
      ) : overview === null ? (
        <RetryRow error="Secrets are not available yet." onRetry={() => void load()} />
      ) : (
        <>
          {error !== null && (
            <RetryRow error={`Could not refresh secrets: ${error}`} onRetry={() => void load()} />
          )}
          <div className="mcp-toolbar commands-toolbar secrets-toolbar">
            <div className="mcp-toolbar-copy">
              <span className="mcp-count secrets-count">
                {counts?.total ?? 0} {(counts?.total ?? 0) === 1 ? 'secret' : 'secrets'}
              </span>
              <span className="muted">
                · {counts?.project ?? 0} project · {counts?.global ?? 0} global · write-only
              </span>
            </div>
            <div className="mcp-toolbar-actions">
              <button
                type="button"
                className="button button-primary commands-add secrets-add"
                onClick={() => openAdd('project')}
                disabled={readOnly}
                title={
                  readOnly
                    ? 'Secrets are read-only right now'
                    : 'Add a new project or global env secret'
                }
              >
                <Plus size={14} aria-hidden="true" />
                Add secret
              </button>
            </div>
          </div>
          {locked && (
            <p className="settings-busy-note" role="status">
              <Spinner size={13} />
              Update installing — locked.
            </p>
          )}
          {renderSection('global', overview.global, 'secrets-global-title')}
          {renderSection('project', overview.project, 'secrets-project-title')}
          <p className="muted secrets-footnote">
            <ShieldCheck size={13} aria-hidden="true" /> Stored in a local <code>0600</code> file
            under the app data directory — not the OS keychain and not encrypted at rest. Injection
            covers bash and background shells only (MCP servers and other child processes do not
            receive these values). The <code>websearch</code> tool also reads optional{' '}
            <code>TAVILY_API_KEY</code> / <code>EXA_API_KEY</code> secrets from this store; keyless
            web search works without them. Choose the default provider and run a Test search in
            Settings → Preferences → Web search; keys are optional and only raise limits.
            Redaction is best-effort and exact-match based.
          </p>
        </>
      )}
      {editor !== null && (
        <SecretEditorModal
          row={editor.mode === 'rotate' ? editor.row : null}
          overview={overview}
          initialScope={editor.mode === 'add' ? editor.scope : 'project'}
          locked={readOnly}
          onCancel={() => setEditor(null)}
          onSave={handleSave}
        />
      )}
      {pendingDelete !== null && (
        <SecretDeleteDialog
          row={pendingDelete}
          busy={deleting}
          error={deleteError}
          onCancel={() => {
            if (!deletingRef.current) {
              setPendingDelete(null);
              setDeleteError(null);
            }
          }}
          onConfirm={() => void confirmDelete()}
        />
      )}
    </section>
  );
}
