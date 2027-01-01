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
import { KeyRound, Plus, RefreshCw, ShieldCheck, Trash2 } from 'lucide-react';
import { listEnvSecrets, removeEnvSecret, setEnvSecret } from '../contract';
import type { EnvSecretDto, EnvSecretInput, EnvSecretScope, EnvSecretsOverview } from '../contract';
import { describeError } from '../lib/format';
import {
  MASKED_SECRET_VALUE,
  SECRETS_PER_SCOPE_MAX,
  secretCounts,
  secretOverridesGlobal,
  secretRowKey,
  secretScopeLabel,
  secretUpdatedLabel,
  sortedSecretRows,
} from '../lib/secrets';
import type { ShellPhase } from './Sidebar';
import { useDialogKeyboard } from '../lib/dialogKeyboard';
import { Badge, SectionTitle, Spinner } from './ui';
import { SecretEditorModal } from './SecretEditorModal';

export { SecretEditorModal };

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

type EditorState = { trigger: HTMLButtonElement; overview: EnvSecretsOverview | null } & (
  | { mode: 'add'; scope: EnvSecretScope }
  | { mode: 'rotate'; row: EnvSecretDto }
);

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

  function openAdd(scope: EnvSecretScope, trigger: HTMLButtonElement) {
    setEditor({ mode: 'add', scope, trigger, overview });
  }

  function openRotate(row: EnvSecretDto, trigger: HTMLButtonElement) {
    setEditor({ mode: 'rotate', row, trigger, overview });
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
                  onClick={(event) => openAdd(scope, event.currentTarget)}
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
                    onClick={(event) => openRotate(row, event.currentTarget)}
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
                onClick={(event) => openAdd('project', event.currentTarget)}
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
          returnFocus={!readOnly && editor.overview === overview ? editor.trigger : undefined}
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
