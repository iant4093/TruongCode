// T37 Settings → Worktrees: real Git worktrees of the active repository.
//
// Lists the main checkout and every linked worktree (current/main/detached/
// locked/prunable badges, branch and path), opens one through the existing
// reviewed checkout flow, removes one behind an accessible confirm dialog (the
// host never forces; dirty/locked/active/main refusals stay inline in the
// dialog) and creates a new worktree in the app-managed worktrees folder with a
// validated name + base branch. A non-Git workspace shows the quiet
// `Not a git repository.` empty state instead of a broken form.
//
// T48: a compact **Startup script** card edits the project-level
// `[worktree] startup` value in the base repository's `opencode.toml` (runs
// once after each create). The last startup run is reported inline — failed or
// timed-out runs keep the worktree and show their capped output tail behind a
// details disclosure.
import { useEffect, useRef, useState } from 'react';
import type { FormEvent } from 'react';
import {
  AlertTriangle,
  Check,
  FolderOpen,
  GitBranch,
  Plus,
  RefreshCw,
  Trash2,
  X,
} from 'lucide-react';
import type { WorktreeInfo, WorktreeList, WorktreeSettings } from '../contract';
import { checkoutRowText } from '../lib/paletteWorktrees';
import {
  WORKTREE_STARTUP_MAX_CHARS,
  WORKTREE_STARTUP_PLACEHOLDER,
  WORKTREE_NOT_GIT_HINT,
  isNotGitRepository,
  validateWorktreeStartup,
  validateWorktreeName,
  worktreeBadges,
  worktreeBranchLabel,
  worktreeCanOpen,
  worktreeCanRemove,
  worktreeCountLabel,
  worktreeCreateHint,
  worktreeCreation,
  worktreeStartupFailed,
  worktreeStartupLength,
  worktreeStartupMeta,
  worktreeStartupSummary,
  type WorktreeStartupReport,
} from '../lib/worktrees';
import { useDialogKeyboard } from '../lib/dialogKeyboard';
import { Badge, type BadgeTone } from './ui';
import { SegmentedControl, Spinner } from './ui';
import { WorktreeBase, useWorktreeBase } from './WorktreeBase';
import { WorktreeCreateReview } from './WorktreeCreateReview';
import type { CheckoutMode } from '../lib/worktreeChoice';

const BADGE_TONES: Record<string, BadgeTone> = {
  Main: 'muted',
  Current: 'info',
  Detached: 'muted',
  Locked: 'warn',
  Prunable: 'danger',
};

export interface WorktreesPanelProps {
  worktrees: WorktreeList | null;
  checkoutPreference?: { mode: CheckoutMode; saving: boolean; onChange: (mode: CheckoutMode) => void };
  loading: boolean;
  /** Load error; `Not a git repository.` is the non-Git empty state. */
  error: string | null;
  /** Busy action id from the App: `create` or `remove:<path>`. */
  busy: string | null;
  createError: string | null;
  actionError: string | null;
  /** Worktree path awaiting remove confirmation. */
  confirmPath: string | null;
  /** Switching/opening is unavailable (sync, switch or update in flight). */
  switchLocked: boolean;
  /** Mutating actions are unavailable (turn running, update, sync). */
  mutateLocked: boolean;
  onRefresh: () => void;
  onOpen: (path: string) => void;
  onCreate: (name: string, base: string) => Promise<boolean>;
  onRequestRemove: (path: string) => void;
  onCancelRemove: () => void;
  onConfirmRemove: (path: string) => void;
  /** T48: project-level worktree settings (startup script) for the active repo. */
  startup: WorktreeSettings | null;
  startupLoading: boolean;
  startupError: string | null;
  startupSaving: boolean;
  startupSaveError: string | null;
  /** T48: latest startup run, shown inline with its output tail. */
  startupReport: WorktreeStartupReport | null;
  onSaveStartup: (script: string) => Promise<boolean>;
  onDismissStartupReport: () => void;
}

/**
 * Destructive confirmation for removing one worktree. Mirrors the MCP delete
 * dialog: alertdialog, initial focus on Cancel, Escape/backdrop cancel when not
 * busy, and inline errors keep the dialog open (dirty/locked/active refusals).
 */
function WorktreeDeleteModal({
  info,
  busy,
  error,
  onCancel,
  onConfirm,
}: {
  info: WorktreeInfo;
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
    queueMicrotask(() => cancelRef.current?.focus());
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
        className="panel confirm-dialog delete-dialog worktree-delete-dialog"
        role="alertdialog"
        aria-modal="true"
        aria-labelledby="worktree-delete-title"
        aria-describedby="worktree-delete-desc worktree-delete-footnote"
        tabIndex={-1}
      >
        <div className="delete-dialog-heading">
          <span className="delete-dialog-icon" aria-hidden="true">
            <AlertTriangle size={16} />
          </span>
          <h3 id="worktree-delete-title">Remove worktree “{info.name}”?</h3>
        </div>
        <p id="worktree-delete-desc">
          Deletes the worktree folder <code>{info.path}</code> and its Git worktree link.
        </p>
        <p id="worktree-delete-footnote" className="delete-dialog-footnote">
          The branch <code>{worktreeBranchLabel(info)}</code> is kept. Uncommitted changes block
          removal — Git never force-deletes work here. This cannot be undone.
        </p>
        {error !== null && (
          <div
            className="error-banner workspace-inline-error delete-inline-error"
            role="alert"
            data-worktree-remove-error
          >
            {error}
          </div>
        )}
        {busy && (
          <p className="muted workspace-busy" role="status">
            <Spinner size={13} />
            Removing worktree…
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
            className="button button-danger"
            onClick={onConfirm}
            disabled={busy}
            title="Remove this worktree folder (the branch is kept)"
          >
            {busy ? <Spinner size={14} /> : <Trash2 size={14} aria-hidden="true" />}
            {busy ? 'Removing…' : 'Remove worktree'}
          </button>
        </div>
      </div>
    </div>
  );
}

/**
 * T48: compact report for the latest worktree startup run. Failures/timeouts
 * open their details automatically; the output is the host-capped tail (≤ 64
 * KiB) in a scrollable `<pre>`, never dumped into the page or a toast.
 */
function StartupRunReport({
  report,
  onDismiss,
}: {
  report: WorktreeStartupReport;
  onDismiss: () => void;
}) {
  const failed = worktreeStartupFailed(report.result);
  const hasOutput = report.result.output.length > 0;
  const [open, setOpen] = useState(failed);
  return (
    <div
      className={`settings-worktree-startup-report${failed ? ' is-failed' : ''}`}
      data-worktree-startup-report
      data-startup-status={report.result.status}
      role="status"
    >
      <div className="settings-worktree-startup-report-head">
        <span className="settings-worktree-startup-report-icon" aria-hidden="true">
          {failed ? <AlertTriangle size={14} /> : <Check size={14} />}
        </span>
        <div className="settings-worktree-startup-report-copy">
          <div className="settings-worktree-startup-report-title">
            {worktreeStartupSummary(report.result)}
          </div>
          <div className="muted settings-worktree-startup-report-meta" title={report.path}>
            <span className="mono">{report.worktree}</span> · {worktreeStartupMeta(report.result)}
          </div>
        </div>
        <button
          type="button"
          className="icon-button settings-worktree-startup-report-dismiss"
          aria-label="Dismiss startup report"
          title="Dismiss startup report"
          onClick={onDismiss}
        >
          <X size={13} aria-hidden="true" />
        </button>
      </div>
      {(hasOutput || failed) && (
        <details
          className="settings-worktree-startup-output"
          open={open}
          onToggle={(event) => setOpen(event.currentTarget.open)}
          data-worktree-startup-output
        >
          <summary>
            {hasOutput
              ? `Output · ${report.result.output.length} chars${
                  report.result.truncated ? ' (tail, truncated)' : ''
                }`
              : 'Output'}
          </summary>
          <pre tabIndex={0} aria-label="Startup script output">
            {hasOutput ? report.result.output : 'No output was captured.'}
          </pre>
        </details>
      )}
    </div>
  );
}

export function WorktreesPanel({
  worktrees,
  checkoutPreference,
  loading,
  error,
  busy,
  createError,
  actionError,
  confirmPath,
  switchLocked,
  mutateLocked,
  onRefresh,
  onOpen,
  onCreate,
  onRequestRemove,
  onCancelRemove,
  onConfirmRemove,
  startup,
  startupLoading,
  startupError,
  startupSaving,
  startupSaveError,
  startupReport,
  onSaveStartup,
  onDismissStartupReport,
}: WorktreesPanelProps) {
  const [name, setName] = useState('');
  const selection = useWorktreeBase(worktrees, !!worktrees && !loading && !error);
  const { base } = selection;
  const [localError, setLocalError] = useState<string | null>(null);
  const nameRef = useRef<HTMLInputElement>(null);
  // T48: startup script editor. `startupDraft` mirrors the saved backend value;
  // it resets whenever the saved value changes (load, save, workspace switch).
  const startupSaved = startup?.startup ?? '';
  const [startupDraft, setStartupDraft] = useState(startupSaved);
  useEffect(() => {
    setStartupDraft(startupSaved);
  }, [startupSaved]);

  const creating = busy === 'create';
  const formLocked = switchLocked || mutateLocked || busy !== null || loading || !!error;
  const startupUnavailable = !startup || startupLoading || !!startupError || startupSaving;
  const review = worktreeCreation(worktrees, startup, base);
  const initialLoading = loading && worktrees === null && error === null;
  const nonGit = isNotGitRepository(error);
  const rowText = checkoutRowText(worktrees);
  const formError = selection.error ?? localError ?? createError;
  const confirmTarget =
    confirmPath !== null
      ? (worktrees?.worktrees.find((entry) => entry.path === confirmPath) ?? null)
      : null;
  const removing = busy !== null && busy.startsWith('remove:');
  const refreshing = loading && worktrees !== null;
  const startupLength = worktreeStartupLength(startupDraft);
  const startupValidation = validateWorktreeStartup(startupDraft);
  const startupDirty = startupDraft !== startupSaved;
  const createBlocked = formLocked || selection.blocked || startupUnavailable || startupDirty || !review;
  const startupOverLimit = startupLength > WORKTREE_STARTUP_MAX_CHARS;
  const startupConfigured = startupSaved.trim().length > 0;
  const startupLocked = startup === null || startupSaving || switchLocked;
  const startupInitialLoading = startupLoading && startup === null && startupError === null;

  async function submitStartup(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (startupLocked || !startupDirty || startupValidation !== null) return;
    await onSaveStartup(startupDraft);
  }

  async function submitCreate(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (createBlocked || !(event.nativeEvent as SubmitEvent).submitter) return;
    const message = validateWorktreeName(name);
    if (message !== null) {
      setLocalError(message);
      nameRef.current?.focus();
      return;
    }
    setLocalError(null);
    const ok = await onCreate(name.trim(), base);
    if (ok) {
      setName('');
      selection.choose('');
      nameRef.current?.focus();
    }
  }

  return (
    <section aria-labelledby="settings-worktrees-title">
      <div className="settings-page-head">
        <div>
          <h3 id="settings-worktrees-title" className="settings-page-title">
            Worktrees
          </h3>
          <p className="settings-page-sub muted">
            Isolate work in a separate checkout. New worktrees live in the app data folder and
            branch from the active repository.
          </p>
        </div>
        <div className="settings-page-actions">
          <button
            type="button"
            className="button"
            onClick={onRefresh}
            disabled={loading || creating || removing}
            title="Reload worktrees from Git"
          >
            <RefreshCw
              size={13}
              aria-hidden="true"
              className={loading ? 'spin' : undefined}
            />
            {loading ? 'Refreshing…' : 'Refresh'}
          </button>
        </div>
      </div>

      {initialLoading && (
        <div className="settings-loading" role="status">
          <Spinner size={15} />
          <span>Loading worktrees…</span>
        </div>
      )}

      {!initialLoading && error !== null && nonGit && (
        <div className="card settings-worktrees-empty">
          <div className="card-body stack-sm">
            <div className="settings-card-title">{error}</div>
            <p className="muted settings-card-description">{WORKTREE_NOT_GIT_HINT}</p>
            <div>
              <button type="button" className="button" onClick={onRefresh} disabled={loading}>
                <RefreshCw size={13} aria-hidden="true" />
                Refresh
              </button>
            </div>
          </div>
        </div>
      )}

      {!initialLoading && error !== null && !nonGit && (
        <div className="error-banner settings-error-row settings-worktrees-error" role="alert">
          <span>Could not load worktrees: {error}</span>
          <button
            type="button"
            className="button button-quiet settings-retry"
            onClick={onRefresh}
            disabled={loading}
          >
            <RefreshCw size={13} aria-hidden="true" />
            Retry
          </button>
        </div>
      )}

      {worktrees !== null && !nonGit && (
        <>
          <div className="settings-worktrees-repo">
            <span className="settings-worktrees-repo-icon" aria-hidden="true">
              <GitBranch size={14} strokeWidth={1.8} />
            </span>
            <span className="settings-worktrees-repo-name">{worktrees.repo_name}</span>
            <span className="settings-worktrees-repo-count muted">
              {worktreeCountLabel(worktrees.worktrees.length)}
            </span>
            <span className="settings-worktrees-repo-path mono" title={worktrees.repo_root}>
              {worktrees.repo_root}
            </span>
            {refreshing && (
              <span className="settings-worktrees-refreshing muted" role="status">
                <Spinner size={12} /> Refreshing…
              </span>
            )}
          </div>

          {checkoutPreference && (
            <div className="card" data-checkout-preference>
              <div className="card-body settings-worktree-startup-body">
                <div className="settings-card-title">New chats in this project</div>
                <p className="muted settings-card-description">
                  Last used remembers the checkout you chose or started a chat in.
                  New worktree asks for a name and base branch before creating anything.
                  Saved drafts stay in their own checkout.
                </p>
                <div>
                  <SegmentedControl
                    label="Checkout for new chats"
                    value={checkoutPreference.mode}
                    options={[['current', 'Current checkout'], ['last', 'Last used'], ['new', 'New worktree']]}
                    disabled={checkoutPreference.saving || loading || !!error || switchLocked || !!busy}
                    onChange={checkoutPreference.onChange}
                  />
                  {checkoutPreference.saving && <Spinner />}
                </div>
              </div>
            </div>
          )}

          <div className="card settings-worktrees-card">
            <ul className="settings-worktree-list" aria-label="Worktrees">
              {worktrees.worktrees.map((info) => {
                const { branch, location, action } = rowText(info);
                const badges = worktreeBadges(info);
                const canOpen = worktreeCanOpen(info) && !switchLocked && !loading && !error;
                const canRemove = worktreeCanRemove(info) && !mutateLocked;
                const rowRemoving = busy === `remove:${info.path}`;
                const openTitle = info.prunable
                  ? 'This worktree folder is missing; remove it to prune the stale link.'
                  : info.is_current
                    ? 'Open the current worktree in the workbench'
                    : `Switch the workspace to ${action}`;
                const removeTitle = info.is_main
                  ? 'The main checkout cannot be removed.'
                  : info.is_current
                    ? 'The active worktree cannot be removed. Open another worktree first.'
                    : info.locked
                      ? 'Locked worktrees are refused until unlocked with git worktree unlock.'
                      : `Remove worktree ${info.name}`;
                return (
                  <li
                    key={info.path}
                    className={`settings-worktree-row${info.is_current ? ' is-current' : ''}`}
                    data-worktree={info.name}
                    data-worktree-current={info.is_current ? 'true' : undefined}
                  >
                    <span className="settings-worktree-icon" aria-hidden="true">
                      <GitBranch size={15} strokeWidth={1.7} />
                    </span>
                    <div className="settings-worktree-copy">
                      <div className="settings-worktree-name-line">
                        <span className="settings-worktree-name">{location}</span>
                        {info.is_current && <Check size={13} aria-hidden="true" />}
                        {badges.map((badge) => (
                          <Badge key={badge} tone={BADGE_TONES[badge] ?? 'muted'}>
                            {badge}
                          </Badge>
                        ))}
                      </div>
                      <div className="settings-worktree-branch mono" title="Checked-out branch">
                        {branch}
                      </div>
                      <div className="settings-worktree-path mono" title={info.path}>
                        {info.path}
                      </div>
                    </div>
                    <div className="settings-worktree-actions">
                      <button
                        type="button"
                        className="button button-quiet settings-worktree-action"
                        onClick={() => onOpen(info.path)}
                        disabled={!canOpen}
                        aria-label={`Open worktree ${action}`}
                        title={openTitle}
                      >
                        <FolderOpen size={13} aria-hidden="true" />
                        Open
                      </button>
                      <button
                        type="button"
                        className="button button-quiet button-danger-quiet settings-worktree-action"
                        onClick={() => onRequestRemove(info.path)}
                        disabled={!canRemove || rowRemoving}
                        aria-label={`Remove worktree ${action}`}
                        title={removeTitle}
                      >
                        {rowRemoving ? (
                          <Spinner size={12} />
                        ) : (
                          <Trash2 size={13} aria-hidden="true" />
                        )}
                        Remove
                      </button>
                    </div>
                  </li>
                );
              })}
            </ul>
          </div>

          <div className="card settings-worktree-startup" data-worktree-startup>
            <div className="card-body settings-worktree-startup-body">
              <div className="settings-worktree-create-head">
                <div className="settings-card-title">Startup script</div>
                <p className="muted settings-card-description" id="worktree-startup-hint">
                  Runs once after creating a worktree. Use{' '}
                  <code>$TRUONGCODE_WORKTREE_PATH</code> for the new worktree and{' '}
                  <code>$TRUONGCODE_WORKTREE_BASE</code> for the base repository.
                </p>
              </div>
              {startupInitialLoading && (
                <div className="settings-loading" role="status">
                  <Spinner size={14} />
                  <span>Loading startup script…</span>
                </div>
              )}
              {startupError !== null && (
                <div
                  className="error-banner settings-worktree-form-error"
                  role="alert"
                  data-worktree-startup-load-error
                >
                  <span>Could not load the startup script: {startupError}</span>
                  <button
                    type="button"
                    className="button button-quiet settings-retry"
                    onClick={onRefresh}
                    disabled={loading}
                  >
                    <RefreshCw size={13} aria-hidden="true" />
                    Retry
                  </button>
                </div>
              )}
              {startup !== null && (
                <form onSubmit={(event) => void submitStartup(event)} noValidate>
                  <label className="settings-field settings-worktree-startup-field">
                    <span className="settings-worktree-startup-label-row">
                      <span>Startup script</span>
                      <span
                        className={`settings-worktree-startup-count${
                          startupOverLimit ? ' is-over' : ''
                        }`}
                        aria-hidden="true"
                      >
                        {startupLength} / {WORKTREE_STARTUP_MAX_CHARS}
                      </span>
                    </span>
                    <textarea
                      className="text-input settings-worktree-startup-input"
                      name="worktree-startup"
                      rows={3}
                      aria-label="Startup script"
                      aria-describedby="worktree-startup-hint"
                      aria-invalid={startupValidation !== null ? true : undefined}
                      placeholder={WORKTREE_STARTUP_PLACEHOLDER}
                      value={startupDraft}
                      onChange={(event) => setStartupDraft(event.target.value)}
                      disabled={startupSaving}
                      autoComplete="off"
                      spellCheck={false}
                      data-worktree-startup-input
                    />
                  </label>
                  {startupValidation !== null && (
                    <div
                      className="error-banner settings-worktree-form-error"
                      role="alert"
                      data-worktree-startup-error
                    >
                      {startupValidation}
                    </div>
                  )}
                  {startupSaveError !== null && (
                    <div
                      className="error-banner settings-worktree-form-error"
                      role="alert"
                      data-worktree-startup-save-error
                    >
                      {startupSaveError}
                    </div>
                  )}
                  <div className="settings-worktree-startup-foot">
                    <p className="muted settings-worktree-hint settings-worktree-startup-hint">
                      Blank disables the script. Stored in{' '}
                      <span className="mono" title={startup.config_path}>
                        opencode.toml
                      </span>{' '}
                      at the repository root; the next worktree you create uses it.
                    </p>
                    <div className="settings-worktree-startup-actions">
                      {startupSaving ? (
                        <span
                          className="muted settings-worktree-startup-saving"
                          role="status"
                        >
                          <Spinner size={12} /> Saving…
                        </span>
                      ) : !startupDirty && startupValidation === null ? (
                        <span
                          className="settings-worktree-startup-saved"
                          role="status"
                          data-worktree-startup-saved
                        >
                          <Check size={12} aria-hidden="true" /> Saved
                        </span>
                      ) : null}
                      <button
                        type="submit"
                        className="button settings-worktree-startup-save"
                        disabled={
                          startupLocked ||
                          !startupDirty ||
                          startupValidation !== null ||
                          startupSaving
                        }
                        title={
                          startupDirty
                            ? 'Save the startup script for this repository'
                            : 'No changes to save'
                        }
                        data-worktree-startup-save
                      >
                        Save
                      </button>
                    </div>
                  </div>
                </form>
              )}
              {startupReport !== null && (
                <StartupRunReport
                  key={`${startupReport.path}:${startupReport.result.status}:${startupReport.result.duration_ms}`}
                  report={startupReport}
                  onDismiss={onDismissStartupReport}
                />
              )}
            </div>
          </div>

          <div className="card settings-worktree-create">
            <div className="card-body settings-worktree-create-body">
              <div className="settings-worktree-create-head">
                <div className="settings-card-title">New worktree</div>
                <p className="muted settings-card-description">
                  Creates a new branch (<code>truongcode/&lt;name&gt;</code>) and checkout in{' '}
                  <span className="mono">{worktrees.worktrees_dir}</span>. It appears above — use
                  Open to switch to it.
                </p>
              </div>
              <form onSubmit={(event) => void submitCreate(event)} noValidate onKeyDown={event => {
                if (event.nativeEvent.isComposing || event.keyCode === 229) return;
                if (event.key === 'Enter' && (event.target instanceof HTMLInputElement ||
                    event.target instanceof HTMLSelectElement)) event.preventDefault();
                if (event.repeat && event.target instanceof HTMLButtonElement &&
                    (event.key === 'Enter' || event.key === ' ')) event.preventDefault();
              }}>
                <div className="settings-worktree-form-grid">
                  <label className="settings-field settings-worktree-field">
                    <span>Name</span>
                    <input
                      ref={nameRef}
                      type="text"
                      className="text-input"
                      name="worktree-name"
                      placeholder="e.g. fix-login"
                      aria-label="Worktree name"
                      aria-invalid={!selection.error && formError !== null ? true : undefined}
                      aria-describedby={!selection.error && formError !== null ? 'worktree-create-error' : undefined}
                      value={name}
                      onChange={(event) => {
                        setName(event.target.value);
                        setLocalError(null);
                      }}
                      disabled={formLocked}
                      autoComplete="off"
                      spellCheck={false}
                    />
                  </label>
                  <WorktreeBase
                    settings
                    state={selection}
                    disabled={formLocked}
                    errorId="worktree-create-error"
                  />
                </div>
                {formError !== null && (
                  <div
                    id="worktree-create-error"
                    className="error-banner settings-worktree-form-error"
                    role="alert"
                  >
                    {formError}
                  </div>
                )}
                {!creating && !startupUnavailable && !selection.blocked && (
                  startupDirty ? <p className="worktree-menu-busy-note" role="status">
                    Save or undo startup script edits before creating a worktree.
                  </p> : <WorktreeCreateReview key={review?.commit} review={review} />
                )}
                <div className="settings-worktree-create-foot">
                  <p className="muted settings-worktree-hint settings-worktree-create-hint">
                    {creating
                      ? startupConfigured
                        ? 'Creating the worktree and running the startup script…'
                        : 'Creating the worktree…'
                      : startupUnavailable
                        ? 'Verify the startup settings before creating a worktree.'
                        : worktreeCreateHint(name, base, worktrees.worktrees_dir)}
                  </p>
                  <button
                    key={review?.id + ':' + base}
                    type="submit"
                    className="button button-primary settings-worktree-create-button"
                    disabled={createBlocked}
                    aria-describedby={createBlocked ? undefined : 'worktree-create-review'}
                    aria-busy={creating ? true : undefined}
                    data-worktree-creating={creating ? 'true' : undefined}
                    title={`Create a new worktree from ${
                      base.trim().length > 0 ? base : 'the current HEAD'
                    }`}
                  >
                    {creating ? (
                      <Spinner size={13} />
                    ) : (
                      <Plus size={14} aria-hidden="true" />
                    )}
                    {creating ? 'Creating worktree…' : 'Create worktree'}
                  </button>
                </div>
              </form>
            </div>
          </div>

          {confirmTarget !== null && (
            <WorktreeDeleteModal
              key={confirmTarget.path}
              info={confirmTarget}
              busy={busy === `remove:${confirmTarget.path}`}
              error={actionError}
              onCancel={onCancelRemove}
              onConfirm={() => onConfirmRemove(confirmTarget.path)}
            />
          )}
        </>
      )}

      {worktrees !== null && !nonGit && (
        <p className="muted settings-worktree-note">
          Worktrees share one Git history and branches, so commits are never lost when a worktree is
          removed — the branch (<code>truongcode/&lt;name&gt;</code>) stays until you delete it with
          Git. Opening a worktree switches the workspace through the same flow as Projects.
        </p>
      )}
    </section>
  );
}
