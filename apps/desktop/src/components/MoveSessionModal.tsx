// T89: Move session dialog. Opened from the session row kebab/context menu
// (and the tab → Session actions menu). Loads the host's safe target catalog
// (`move_session_targets`), groups locations by project (project root + Git
// worktrees), marks the session's current workspace `Current` and disabled,
// and confirms with `onConfirm(targetPath, reviewId)`. A running target session cannot
// confirm (disabled + `Stop the turn before moving` hint). Inline loading,
// empty, load-error/Retry, warning/Retry, busy and host-error states match the
// template alertdialog styling; Esc/backdrop cancel when idle, Tab is trapped
// and the first selectable radio receives focus for keyboard picking.
import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { GitBranch, Folder, FolderInput, Info, RefreshCw } from 'lucide-react';
import type { MoveTargets, ProposedMove, SessionMovePreview } from '../contract';
import { describeError } from '../lib/format';
import {
  MOVE_BUSY_HINT,
  hasMoveCheckout,
  moveCheckoutTarget,
  moveLossLabel,
  type MoveLoss,
  type MoveCheckout,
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
import { MoveWorktree, type MoveWorktreeAccess } from './MoveWorktree';

// WebKit can reveal only the radio glyph at the bottom of the list. The
// checkout name, branch and path are part of the choice being reviewed.
function revealDestination(panel: HTMLElement | null, focusedOnly = false) {
  const radio = panel?.querySelector<HTMLInputElement>('input[type="radio"]:checked:enabled');
  if (radio && (!focusedOnly || document.activeElement === radio)) {
    const nearest = { block: 'nearest', inline: 'nearest' } as const;
    radio.closest('.move-target-row')?.scrollIntoView?.(nearest);
    // A long warning can make the dialog itself scroll. Keep the active
    // action reachable after revealing the checkout in the inner list.
    const active = document.activeElement;
    if (active instanceof HTMLButtonElement && panel?.contains(active)) active.scrollIntoView?.(nearest);
  }
}

export function MoveSessionModal({
  sessionTitle,
  sessionId,
  creation,
  loss,
  reading,
  sourceChanged,
  proposal,
  prepare,
  discard,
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
  sessionId: string;
  creation?: MoveWorktreeAccess;
  /** Distinct immutable count summaries identify distinct tray revisions. */
  loss?: MoveLoss;
  reading?: boolean;
  sourceChanged?: boolean;
  proposal?: ProposedMove;
  prepare: (sessionId: string, path: string, proposalId?: string) => Promise<SessionMovePreview>;
  discard: (reviewId: string) => Promise<void>;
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
  onCancel: (reason?: 'backdrop') => void;
  onConfirm: (targetPath: string, reviewId: string, checkout?: MoveCheckout, consent?: MoveLoss) => void | Promise<void>;
}) {
  const [approved, setApproved] = useState<{ loss: MoveLoss; review: SessionMovePreview }>();
  const [creating, setCreating] = useState(false);
  const [created, setCreated] = useState<MoveCheckout>();
  const pending = busy || (creating && !!creation?.pending);
  const verified = !created || (!!creation && !creation.loading && hasMoveCheckout(creation.list, created));
  const staleOwner = !!sourceChanged || (!creation && (creating || !!created));
  const panelRef = useRef<HTMLDivElement>(null);
  const cancelRef = useRef<HTMLButtonElement>(null);
  const retryRef = useRef<HTMLButtonElement>(null);
  const busyRef = useRef(busy);
  busyRef.current = pending;
  const loadTargetsRef = useRef(loadTargets);
  loadTargetsRef.current = loadTargets;

  const [loading, setLoading] = useState(true);
  const [targets, setTargets] = useState<MoveTargets | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [selectedPath, setSelectedPath] = useState<string | null>(null);
  const [reloadNonce, setReloadNonce] = useState(0);
  const loadSequenceRef = useRef(0);
  const initialFocusRef = useRef(false);

  const [prepared, setPrepared] = useState<SessionMovePreview | null>(null);
  const [reviewError, setReviewError] = useState<string | null>(null);
  const [reviewNonce, setReviewNonce] = useState(0);
  const submitted = useRef<string | null>(null);

  useEffect(() => {
    if (creating || staleOwner) return;
    if (created && !verified) {
      setLoading(false);
      setTargets(null);
      setSelectedPath(null);
      setLoadError('Could not verify the new checkout. Check Worktrees or retry.');
      return;
    }
    let cancelled = false;
    const sequence = loadSequenceRef.current + 1;
    loadSequenceRef.current = sequence;
    setLoading(true);
    setLoadError(null);
    loadTargetsRef
      .current()
      .then((result) => {
        if (cancelled || sequence !== loadSequenceRef.current) return;
        if (created) {
          const exact = !proposal && verified && workspacePath === created.workspace &&
            moveCheckoutTarget(result, sessionId, created);
          if (!exact) throw new Error('Could not verify the new checkout. Check Worktrees or retry.');
          setTargets(exact);
          setSelectedPath(created.path);
          setLoading(false);
          return;
        }
        if (proposal) {
          // Never preselect a neighboring checkout if the proposed one disappeared.
          const groups = result.groups.map((group) => ({
            ...group,
            locations: group.locations.filter((row) =>
              !row.is_current && row.kind === 'worktree' && row.path === proposal.destination),
          })).filter((group) => group.locations.length);
          if (result.session_id !== proposal.session_id || result.session_id !== sessionId ||
              result.workspace_path !== workspacePath || groups.length !== 1 || groups[0].locations.length !== 1) {
            throw new Error('The suggested checkout changed. Close this dialog and choose a destination manually.');
          }
          setTargets({ ...result, groups });
          setSelectedPath(proposal.destination);
          setLoading(false);
          return;
        }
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
  }, [reloadNonce, proposal, sessionId, workspacePath, creating, created, verified, staleOwner]);

  function changeStep(form: boolean, checkout?: MoveCheckout) {
    // Inventory loaded at workspace startup can belong to a different
    // displayed chat. Ask for this chat's current creation receipt.
    if (form) void creation?.refresh();
    // Clear the selected location together with its approval. On Back we
    // fetch a fresh catalog. A completed creation can only review its own row.
    setTargets(null);
    setSelectedPath(null);
    setPrepared(null);
    setLoading(true);
    setLoadError(null);
    initialFocusRef.current = false;
    setCreated(checkout);
    setCreating(form);
    setApproved(undefined);
  }

  function retry() {
    if (loading) return;
    // The Retry button unmounts while a new catalog is pending.
    cancelRef.current?.focus();
    if (created && !verified && creation) void creation.refresh();
    setReloadNonce((value) => value + 1);
  }

  useLayoutEffect(() => {
    // The error and the reviewed title can each shorten the list. Two
    // layouts in one frame can leave the observer seeing the same size.
    if (busy) return;
    const panel = panelRef.current;
    const failed = !!(error || reviewError);
    revealDestination(panel, !failed);
    // WebKit may leave focus on the panel when the action was disabled.
    if (failed && (document.activeElement === panel || document.activeElement === document.body)) {
      cancelRef.current?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
    }
  }, [selectedPath, busy, error, reviewError, prepared]);

  useLayoutEffect(() => {
    const panel = panelRef.current;
    const list = panel?.querySelector('.move-session-groups');
    if (!list || typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(() => revealDestination(panel, true));
    observer.observe(list);
    return () => observer.disconnect();
  }, [loading, targets]);

  function focusable(): HTMLElement[] {
    const panel = panelRef.current;
    if (!panel) return [];
    return Array.from(panel.querySelectorAll<HTMLElement>(
      'button:enabled, input:not([type="radio"]):enabled, input[type="radio"]:checked:enabled, ' +
      'select:enabled, summary, [tabindex="0"]',
    ));
  }

  useEffect(() => {
    const handleWindowKeydown = (event: KeyboardEvent) => {
      const panel = panelRef.current;
      if (!panel?.isConnected || document.hidden || panel.closest('[inert],[hidden],[aria-hidden="true"]') ||
          event.defaultPrevented || event.isComposing || event.keyCode === 229 ||
          event.metaKey || event.ctrlKey || event.altKey || event.getModifierState('AltGraph')) return;
      // Do not carry a held key from Create into a newly focused action.
      if (event.repeat && (event.key === 'Enter' || event.key === ' ') &&
          document.activeElement instanceof HTMLButtonElement && panel.contains(document.activeElement)) {
        event.preventDefault();
        return;
      }
      if (event.key === 'Escape') {
        if (event.target instanceof HTMLInputElement && event.target.type === 'search' && event.target.value) return;
        if (!event.shiftKey && !busyRef.current) {
          event.preventDefault();
          event.stopPropagation();
          if (!event.repeat) onCancel();
        }
        return;
      }
      if (event.key !== 'Tab') return;
      const active = document.activeElement;
      // Leave a manually focused, unchecked radio to its native group.
      if (active instanceof HTMLInputElement && active.type === 'radio' && panel.contains(active) && !active.checked) return;
      const items = focusable();
      event.preventDefault();
      if (items.length === 0) {
        panel.focus();
        return;
      }
      // WebKit may otherwise skip buttons entirely. The radio group has
      // one tab stop even when the selected checkout is far down the list.
      const at = items.findIndex(item => item === active);
      const next = event.shiftKey ? (at <= 0 ? items.length - 1 : at - 1) : (at + 1) % items.length;
      items[next]?.focus();
      revealDestination(panel);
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
    if (creating || initialFocusRef.current || loading) return;
    initialFocusRef.current = true;
    queueMicrotask(() => {
      if (loadError !== null) {
        retryRef.current?.focus();
        return;
      }
      if (!created && !running && !proposal) {
        const checked = panelRef.current?.querySelector<HTMLInputElement>(
          'input[type="radio"]:checked:not([disabled])',
        );
        if (checked) {
          checked.focus();
          revealDestination(panelRef.current);
          return;
        }
      }
      cancelRef.current?.focus();
    });
  }, [loading, loadError, running, proposal, creating, created]);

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
  const staleSource = !!loss && !!targets && targets.workspace_path !== workspacePath;
  const branch = options.find((item) => item.location.path === selectedPath)?.location.branch;
  useEffect(() => {
    setPrepared(null);
    setReviewError(null);
    setApproved(undefined);
    if (staleOwner || !verified || !targets || !selectedPath || selectionError || loadError || loading || busy || running) return;
    if (targets.session_id !== sessionId || staleSource) {
      setReviewError('This chat changed. Reopen the move dialog.');
      return;
    }
    let stale = false;
    let token: string | null = null;
    const release = (id: string) => { void discard(id).catch(() => undefined); };
    const pending = proposal
      ? prepare(sessionId, selectedPath, proposal.request_id)
      : prepare(sessionId, selectedPath);
    void pending.then((value) => {
      token = value.review_id;
      if (stale) {
        if (token) release(token);
        return;
      }
      if (!token || typeof token !== 'string' || value.session_id !== sessionId ||
          value.source !== targets.workspace_path || value.destination !== selectedPath || value.branch !== branch ||
          typeof value.title !== 'string' ||
          ![value.workers, value.snapshots].every((n) => Number.isSafeInteger(n) && n >= 0)) {
        setReviewError('The chat or destination changed. Refresh the locations to review again.');
        return;
      }
      setPrepared(value);
    }).catch(() => {
      if (!stale) setReviewError('Could not verify the chat and destination. Refresh and try again.');
    });
    return () => {
      stale = true;
      if (token && token !== submitted.current) release(token);
    };
  }, [prepare, discard, targets, sessionId, proposal, selectedPath, branch, selectionError, loadError,
      loading, busy, running, reviewNonce, verified, staleOwner, staleSource]);

  const review = prepared?.session_id === sessionId && prepared.destination === selectedPath &&
    prepared.source === targets?.workspace_path && prepared.branch === branch ? prepared : null;
  const title = (review?.title ?? sessionTitle).trim() || 'Untitled session';
  const consent = !!loss && approved?.loss === loss && approved.review === review;
  const confirmDisabled =
    staleOwner || staleSource || reading || (!!loss && !consent) ||
    review === null || submitted.current === review.review_id ||
    !verified || (!!created && creation?.blocked) ||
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
    if (confirmDisabled || selectedPath === null || !review || submitted.current === review.review_id) return;
    submitted.current = review.review_id;
    setPrepared(null);
    const result = loss ? onConfirm(selectedPath, review.review_id, created, loss) :
      created ? onConfirm(selectedPath, review.review_id, created) : onConfirm(selectedPath, review.review_id);
    void Promise.resolve(result).finally(() => {
      // A failed move still consumes the review. Always request a fresh
      // comparison before offering another attempt.
      setReviewNonce((value) => value + 1);
    });
  }

  const canCreate = !created && !proposal && creation && !busy && !running &&
    !loading && !loadError && targets?.session_id === sessionId && targets.workspace_path === workspacePath &&
    creation.list !== null;
  useLayoutEffect(() => {
    if (staleOwner) cancelRef.current?.focus();
  }, [staleOwner]);

  const content = staleOwner ? (
    <>
      <h3 id="move-session-title">Move session</h3>
      <p id="move-session-desc" role="alert">The active chat changed. Close this dialog and try again.</p>
      <p id="move-session-note">{creating || created ?
        'Check Worktrees in the original project for any new checkout.' : 'Review the current location before moving.'}</p>
      <div className="confirm-actions move-session-actions">
        <button type="button" ref={cancelRef} className="button" onClick={() => onCancel()}>Cancel</button>
      </div>
    </>
  ) : creating && creation ? (
    <MoveWorktree
      access={creation}
      onCancel={() => onCancel()}
      onBack={() => changeStep(false)}
      onCreated={checkout => changeStep(false, checkout)}
    />
  ) : (
      <>
        <div className="move-session-heading">
          <span className="move-session-icon" aria-hidden="true">
            <FolderInput size={16} />
          </span>
          <div className="move-session-heading-copy">
            <h3 id="move-session-title">Move session</h3>
            <p id="move-session-desc">
              {proposal
                ? <>Your agent suggested moving <strong>“{title}”</strong> to this worktree. Review the changes before moving.</>
                : <>Move <strong>“{title}”</strong> to another project workspace or Git worktree.</>}
            </p>
          </div>
        </div>
        <p className="move-session-current-path" title={targets?.workspace_path ?? workspacePath}>
          <Folder size={13} aria-hidden="true" />
          <span>Current location</span>
          <code>{targets?.workspace_path ?? workspacePath}</code>
        </p>

        {created && creation && (
          <div className="move-worktree-result" role={created.failed ? 'alert' : 'status'}>
            Created <code>{created.path}</code>. {created.startup} Cancel keeps the checkout.
          </div>
        )}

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
            <p className="muted">{canCreate ? 'Create a worktree or add another project.' :
              'Open or add another project to move this session there.'}</p>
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

        {!busy && !running && !loading && !loadError && !selectionError && selectedPath && (
          <div className="move-session-impact" role="status" id="move-session-impact">
            {reviewError ? (
              <>
                <span>{reviewError}</span>
                <button type="button" className="button" onClick={retry}>Refresh</button>
              </>
            ) : review ? (
              <span>
                {review.workers} worker {review.workers === 1 ? 'chat moves' : 'chats move'} with this session.
                {' '}{review.snapshots} undo {review.snapshots === 1 ? 'point will' : 'points will'} be cleared.
              </span>
            ) : <span>Checking workers and undo history…</span>}
          </div>
        )}
        {reading && <p className="move-session-impact" role="status">Waiting for attachments to finish loading…</p>}
        {!reading && loss && review && !loading && !busy && !running && !loadError && !selectionError && (
          <label className="move-session-loss">
            <input
              type="checkbox"
              checked={consent}
              onChange={event => setApproved(event.currentTarget.checked ? { loss, review } : undefined)}
            />
            <span>{moveLossLabel(loss)}</span>
          </label>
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
          {canCreate && (
            <button
              type="button"
              className="button move-worktree-new"
              data-testid="move-worktree-new"
              disabled={creation.blocked || creation.loading}
              onClick={() => changeStep(true)}
            >
              <GitBranch size={14} aria-hidden="true" /> New worktree…
            </button>
          )}
          <button
            ref={cancelRef}
            type="button"
            className="button"
            onClick={() => onCancel()}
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
            aria-describedby={review ? 'move-session-impact move-session-note' : 'move-session-note'}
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
      </>
  );

  return (
    <div
      className="modal-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget && !pending) onCancel('backdrop');
      }}
    >
      <div
        ref={panelRef}
        className="panel move-session-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby="move-session-title"
        aria-describedby="move-session-desc move-session-note"
        aria-busy={!staleOwner && (pending || (!creating && loading)) ? 'true' : undefined}
        tabIndex={-1}
        data-move-create={creating || undefined}
        data-testid="move-session-dialog"
      >
        {content}
      </div>
    </div>
  );
}
