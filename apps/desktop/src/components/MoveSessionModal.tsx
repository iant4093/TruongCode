// T89: Move session dialog. Opened from the session row kebab/context menu
// (and the tab → Session actions menu). Loads the host's safe target catalog
// (`move_session_targets`), groups locations by project (project root + Git
// worktrees), marks the session's current workspace `Current` and disabled,
// and confirms with `onConfirm(targetPath)`. A running target session cannot
// confirm (disabled + `Stop the turn before moving` hint). Inline loading,
// empty, load-error/Retry, warning/Retry, busy and host-error states match the
// template alertdialog styling; Esc/backdrop cancel when idle, Tab is trapped
// and the first selectable radio receives focus for keyboard picking.
import { useEffect, useRef, useState } from 'react';
import { GitBranch, Folder, FolderInput, Info, RefreshCw } from 'lucide-react';
import type { MoveTargets } from '../contract';
import { describeError } from '../lib/format';
import {
  MOVE_BUSY_HINT,
  MOVE_HISTORY_NOTE,
  MOVE_NO_TARGETS_MESSAGE,
  hasSelectableMoveTargets,
  initialMoveTargetPath,
  moveConfirmLabel,
  moveLocationInputId,
  moveLocationKindLabel,
  moveSelectionError,
  moveTargetOptions,
  moveWarningsCopy,
  selectableMoveTargets,
} from '../lib/moveSession';
import { Spinner } from './ui';

export function MoveSessionModal({
  sessionTitle,
  workspacePath,
  running,
  busy,
  error,
  loadTargets,
  onCancel,
  onConfirm,
}: {
  /** Display title of the session being moved. */
  sessionTitle: string;
  /** The session's current workspace (fallback copy while loading). */
  workspacePath: string;
  /** T89: the target session owns a running/starting turn — confirm disabled. */
  running: boolean;
  /** Move IPC in flight. */
  busy: boolean;
  /** Host failure from the last move attempt (kept inline in the dialog). */
  error: string | null;
  /** Load `move_session_targets`; called on mount and by every Retry. */
  loadTargets: () => Promise<MoveTargets>;
  onCancel: () => void;
  onConfirm: (targetPath: string) => void | Promise<void>;
}) {
  const panelRef = useRef<HTMLDivElement>(null);
  const cancelRef = useRef<HTMLButtonElement>(null);
  const retryRef = useRef<HTMLButtonElement>(null);
  const busyRef = useRef(busy);
  busyRef.current = busy;
  const loadTargetsRef = useRef(loadTargets);
  loadTargetsRef.current = loadTargets;

  const [loading, setLoading] = useState(true);
  const [targets, setTargets] = useState<MoveTargets | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [selectedPath, setSelectedPath] = useState<string | null>(null);
  const [reloadNonce, setReloadNonce] = useState(0);
  const loadSequenceRef = useRef(0);
  const initialFocusRef = useRef(false);

  const title = sessionTitle.trim().length > 0 ? sessionTitle.trim() : 'Untitled session';

  useEffect(() => {
    let cancelled = false;
    const sequence = loadSequenceRef.current + 1;
    loadSequenceRef.current = sequence;
    setLoading(true);
    setLoadError(null);
    loadTargetsRef
      .current()
      .then((result) => {
        if (cancelled || sequence !== loadSequenceRef.current) return;
        setTargets(result);
        setSelectedPath((previous) => {
          if (
            previous !== null &&
            selectableMoveTargets(result).some((location) => location.path === previous)
          ) {
            return previous;
          }
          return initialMoveTargetPath(result);
        });
        setLoading(false);
      })
      .catch((reason: unknown) => {
        if (cancelled || sequence !== loadSequenceRef.current) return;
        setLoadError(describeError(reason));
        setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [reloadNonce]);

  function retry() {
    if (loading) return;
    setReloadNonce((value) => value + 1);
  }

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
    // Mounted for one open dialog; Escape/busy are read through refs, and
    // onCancel is stable for the lifetime of the open dialog.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // Initial focus: the preselected target radio (keyboard arrows pick another
  // location immediately), the Retry button for a load failure, else Cancel.
  useEffect(() => {
    if (initialFocusRef.current || loading) return;
    initialFocusRef.current = true;
    queueMicrotask(() => {
      if (loadError !== null) {
        retryRef.current?.focus();
        return;
      }
      if (!running) {
        const checked = panelRef.current?.querySelector<HTMLInputElement>(
          'input[type="radio"]:checked:not([disabled])',
        );
        if (checked) {
          checked.focus();
          return;
        }
      }
      cancelRef.current?.focus();
    });
  }, [loading, loadError, running]);

  // If the session starts running while the dialog is open, keep focus on a
  // usable control (Cancel) instead of a newly disabled radio.
  useEffect(() => {
    if (!running) return;
    const active = document.activeElement;
    if (active instanceof HTMLInputElement && active.disabled) {
      cancelRef.current?.focus();
    }
  }, [running]);

  const options = moveTargetOptions(targets);
  const hasTargets = hasSelectableMoveTargets(targets);
  const selectionError = moveSelectionError(targets, selectedPath);
  const confirmDisabled =
    busy ||
    running ||
    loading ||
    loadError !== null ||
    targets === null ||
    !hasTargets ||
    selectionError !== null;
  const warningCopy = moveWarningsCopy(targets?.warnings);
  const selectedLocation =
    options.find((option) => option.location.path === selectedPath)?.location ?? null;
  const confirmTitle =
    busy
      ? 'Moving…'
      : running
        ? MOVE_BUSY_HINT
        : selectedLocation !== null
          ? `Move session to ${selectedLocation.name}`
          : 'Choose a target location first';

  function submit() {
    if (confirmDisabled || selectedPath === null) return;
    void onConfirm(selectedPath);
  }

  return (
    <div
      className="modal-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget && !busy) onCancel();
      }}
    >
      <div
        ref={panelRef}
        className="panel move-session-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby="move-session-title"
        aria-describedby="move-session-desc move-session-note"
        aria-busy={loading || busy ? 'true' : undefined}
        tabIndex={-1}
        data-testid="move-session-dialog"
      >
        <div className="move-session-heading">
          <span className="move-session-icon" aria-hidden="true">
            <FolderInput size={16} />
          </span>
          <div className="move-session-heading-copy">
            <h3 id="move-session-title">Move session</h3>
            <p id="move-session-desc">
              Move <strong>“{title}”</strong> to another project workspace or Git worktree.
            </p>
          </div>
        </div>
        <p className="move-session-current-path" title={targets?.workspace_path ?? workspacePath}>
          <Folder size={13} aria-hidden="true" />
          <span>Current location</span>
          <code>{targets?.workspace_path ?? workspacePath}</code>
        </p>

        {running && (
          <div className="move-session-running" role="status" data-testid="move-session-running">
            {MOVE_BUSY_HINT}
          </div>
        )}

        {loading && (
          <div className="move-session-loading" role="status" data-testid="move-session-loading">
            <Spinner size={13} />
            Loading workspaces and worktrees…
          </div>
        )}

        {!loading && loadError !== null && (
          <div className="move-session-load-error" role="alert" data-testid="move-session-load-error">
            <p>Could not load move locations: {loadError}</p>
            <button
              ref={retryRef}
              type="button"
              className="button"
              data-testid="move-session-retry"
              onClick={retry}
            >
              <RefreshCw size={13} aria-hidden="true" />
              Retry
            </button>
          </div>
        )}

        {!loading && loadError === null && targets !== null && warningCopy !== null && (
          <div className="move-session-warning" role="status" data-testid="move-session-warning">
            <span>{warningCopy}</span>
            <button
              type="button"
              className="button"
              data-testid="move-session-retry"
              onClick={retry}
            >
              <RefreshCw size={13} aria-hidden="true" />
              Retry
            </button>
          </div>
        )}

        {!loading && loadError === null && targets !== null && !hasTargets && (
          <div className="move-session-empty" role="status" data-testid="move-session-empty">
            <p>{MOVE_NO_TARGETS_MESSAGE}</p>
            <p className="muted">Open or add another project to move this session there.</p>
          </div>
        )}

        {!loading && loadError === null && targets !== null && hasTargets && (
          <div className="move-session-groups" data-testid="move-session-groups">
            {targets.groups.map((group, groupIndex) => {
              const groupOptions = options.filter(
                (option) => option.group.project_path === group.project_path,
              );
              if (groupOptions.length === 0) return null;
              const groupLabelId = `move-session-group-${groupIndex}`;
              return (
                <div
                  key={group.project_path}
                  className={`move-session-group${group.is_current ? ' is-current' : ''}`}
                  role="group"
                  aria-labelledby={groupLabelId}
                  data-testid="move-target-group"
                  data-project-path={group.project_path}
                >
                  <div className="move-session-group-head">
                    <span id={groupLabelId} className="move-session-group-name">
                      {group.project_name}
                    </span>
                    {group.is_current && <span className="project-menu-current">Current project</span>}
                    {group.is_active && !group.is_current && (
                      <span className="move-session-flag">Open project</span>
                    )}
                    <span className="move-session-group-path" title={group.project_path}>
                      {group.project_path}
                    </span>
                  </div>
                  {groupOptions.map((option) => {
                    const { location } = option;
                    const inputId = moveLocationInputId(option.index);
                    const disabled = busy || running || option.disabled;
                    return (
                      <label
                        key={option.key}
                        htmlFor={inputId}
                        className={`move-target-row${option.disabled ? ' is-current' : ''}${
                          selectedPath === location.path && !option.disabled ? ' is-selected' : ''
                        }${disabled ? ' is-disabled' : ''}`}
                        data-testid="move-target-row"
                        data-location-path={location.path}
                        data-location-name={location.name}
                        data-location-kind={location.kind}
                        data-location-current={location.is_current ? 'true' : undefined}
                      >
                        <input
                          id={inputId}
                          type="radio"
                          name="move-session-target"
                          value={location.path}
                          checked={selectedPath === location.path}
                          disabled={disabled}
                          onChange={() => setSelectedPath(location.path)}
                        />
                        <span className="move-target-glyph" aria-hidden="true">
                          {location.kind === 'worktree' ? (
                            <GitBranch size={14} />
                          ) : (
                            <Folder size={14} />
                          )}
                        </span>
                        <span className="move-target-copy">
                          <span className="move-target-title-row">
                            <span className="move-target-name">{location.name}</span>
                            {location.is_current && (
                              <span className="project-menu-current">Current</span>
                            )}
                            {location.is_active && !location.is_current && (
                              <span className="move-session-flag">Open</span>
                            )}
                            <span className="move-target-kind">
                              {moveLocationKindLabel(location)}
                            </span>
                          </span>
                          <span className="move-target-path" title={location.path}>
                            {location.path}
                          </span>
                        </span>
                      </label>
                    );
                  })}
                </div>
              );
            })}
          </div>
        )}

        {error !== null && (
          <div
            className="error-banner workspace-inline-error move-session-inline-error"
            role="alert"
            data-testid="move-session-error"
          >
            {error}
          </div>
        )}
        {!running &&
          !loading &&
          loadError === null &&
          hasTargets &&
          selectionError !== null && (
            <p className="move-session-selection-error" role="status">
              {selectionError}
            </p>
          )}

        <p id="move-session-note" className="move-session-note">
          <Info size={13} aria-hidden="true" />
          <span>{MOVE_HISTORY_NOTE}</span>
        </p>

        {busy && (
          <p className="muted move-session-busy" role="status">
            <Spinner size={13} />
            Moving the session and rebuilding its workspace…
          </p>
        )}

        <div className="confirm-actions move-session-actions">
          <button
            ref={cancelRef}
            type="button"
            className="button"
            onClick={onCancel}
            disabled={busy}
            data-testid="move-session-cancel"
          >
            Cancel
          </button>
          <button
            type="button"
            className="button button-primary"
            onClick={submit}
            disabled={confirmDisabled}
            title={confirmTitle}
            data-testid="move-session-confirm"
            data-target-path={selectedPath ?? undefined}
          >
            {busy ? (
              <Spinner size={14} />
            ) : (
              <FolderInput size={14} aria-hidden="true" />
            )}
            {moveConfirmLabel(busy)}
          </button>
        </div>
      </div>
    </div>
  );
}
