// T37 new-thread worktree picker: a compact popover anchored to the composer's
// project/location row. It lists the main checkout and every linked worktree
// (current marked with a check), lets the user switch the workspace to an
// existing worktree through the reviewed checkout flow, and creates +
// opens a new worktree (`truongcode/<name>`) in one step. A non-Git workspace
// shows the quiet `Not a git repository.` state instead of a broken form.
//
// Portal lives on document.body so the composer can never clip it. Position is
// clamped/flipped by `placePopover` (fits 940×640); Escape closes and returns
// focus to the trigger, click-away/focus-out dismisses, and the list scrolls
// independently so the create form stays reachable.
import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import type { CSSProperties, FormEvent } from 'react';
import { createPortal } from 'react-dom';
import {
  Check,
  GitBranch,
  Plus,
  RefreshCw,
  WifiOff,
} from 'lucide-react';
import type { WorktreeList, WorktreeSettings } from '../contract';
import { checkoutRowText } from '../lib/paletteWorktrees';
import { useProjectMenuNavigation } from '../lib/projectMenuNavigation';
import { placePopover } from '../lib/popover';
import { currentHistoryWrite } from '../lib/historyNamespace';
import { watchVisibility } from '../lib/visibility';
import {
  compactWorktreePath,
  isNotGitRepository,
  validateWorktreeName,
  worktreeBadges,
  worktreeBranchName,
  worktreeCanOpen,
  worktreeCountLabel,
  worktreeCreation,
  type WorktreePickerTarget,
} from '../lib/worktrees';
import { Spinner } from './ui';
import { WorktreeBase, useWorktreeBase } from './WorktreeBase';
import { WorktreeCreateReview } from './WorktreeCreateReview';

/** Shared id so the composer trigger can point `aria-controls` at the popover. */
export const WORKTREE_MENU_ID = 'worktree-menu';

export function WorktreeMenu({
  anchor,
  target = 'name',
  cycle,
  list,
  loading,
  error,
  busy,
  createError,
  switchLocked,
  createLocked,
  settingsUnavailable = false,
  offerDraftRevision,
  preset,
  onKeep,
  onChangePreset,
  settings,
  onRefresh,
  onOpen,
  onRememberCurrent,
  onCreate,
  onClose,
}: {
  /** Composer location control the popover is positioned against. */
  anchor: HTMLElement;
  target?: WorktreePickerTarget;
  cycle?: { label: string; aria?: string; matches: (event: KeyboardEvent) => boolean };
  list: WorktreeList | null;
  loading: boolean;
  error: string | null;
  busy: string | null;
  createError: string | null;
  /** Opening/switching is unavailable (sync, workspace switch, update, create). */
  switchLocked: boolean;
  /** Creating is unavailable (switch lock + running turn). */
  createLocked: boolean;
  settingsUnavailable?: boolean;
  offerDraftRevision?: number;
  preset?: { name: string; base: string };
  onKeep?: (name: string, base: string) => Promise<boolean>;
  onChangePreset?: () => void;
  settings: WorktreeSettings | null;
  onRefresh: () => void;
  onOpen: (path: string) => void;
  onRememberCurrent?: () => void;
  onCreate: (name: string, base: string, offerDraft?: boolean) => Promise<boolean>;
  onClose: () => void;
}) {
  const menuRef = useRef<HTMLDivElement>(null);
  const nameRef = useRef<HTMLInputElement>(null);
  const checkoutsRef = useRef<HTMLDivElement>(null);
  const navigation = useProjectMenuNavigation(checkoutsRef, list?.worktrees, switchLocked || loading || busy !== null);
  const branchRef = useRef<HTMLSelectElement>(null);
  const callbacks = useRef({ onClose });
  callbacks.current.onClose = onClose;
  const [position, setPosition] = useState<CSSProperties>({});
  const [name, setName] = useState(preset?.name ?? '');
  const [keeping, setKeeping] = useState(false);
  const selection = useWorktreeBase(list, !!list && !loading && !error, preset?.base);
  const { base } = selection;
  useLayoutEffect(() => {
    if (preset && (name !== preset.name || base !== preset.base)) onChangePreset?.();
  }, [name, base, preset, onChangePreset]);
  const [offerDraft, setOfferDraft] = useState(false);
  useLayoutEffect(() => {
    setOfferDraft(false);
  }, [name, base, list, loading, offerDraftRevision, settingsUnavailable]);
  useLayoutEffect(() => {
    if (!offerDraft) return;
    const forget = () => setOfferDraft(false);
    const changed = (event: StorageEvent) => {
      if (currentHistoryWrite(event.key)) forget();
    };
    window.addEventListener('blur', forget);
    window.addEventListener('storage', changed);
    const unwatch = watchVisibility(forget);
    return () => {
      window.removeEventListener('blur', forget);
      window.removeEventListener('storage', changed);
      unwatch();
    };
  }, [offerDraft]);
  const [localError, setLocalError] = useState<string | null>(null);
  const focusedOnce = useRef(false);

  // Fixed positioning against the trigger rect, clamped inside the viewport
  // and flipped upward when the composer trigger has no room below.
  useLayoutEffect(() => {
    const place = () => {
      if (!anchor.isConnected) {
        callbacks.current.onClose();
        return;
      }
      const placement = placePopover(
        anchor.getBoundingClientRect(),
        { width: window.innerWidth, height: window.innerHeight },
        { minWidth: 340, preferredWidth: 430, maxHeight: 470, estimatedHeight: 400 },
      );
      setPosition({
        left: placement.left,
        width: placement.width,
        maxHeight: placement.maxHeight,
        ...(placement.side === 'up' ? { bottom: placement.bottom } : { top: placement.top }),
      });
    };
    place();
    window.addEventListener('resize', place);
    window.addEventListener('scroll', place, true);
    return () => {
      window.removeEventListener('resize', place);
      window.removeEventListener('scroll', place, true);
    };
  }, [anchor]);

  // A command focuses a neutral checkout list or an expanded base selector.
  // Holding Enter to run a palette command must not open the first checkout.
  useLayoutEffect(() => {
    if (!menuRef.current || focusedOnce.current) return;
    if (loading || !list || error) {
      menuRef.current.focus();
      return;
    }
    const field = target === 'location' ? checkoutsRef.current :
      target === 'branch' ? branchRef.current : nameRef.current;
    const focus = field && !field.matches(':disabled') ? field : menuRef.current;
    focus.focus();
    if (target === 'branch' && focus === field) {
      // Short windows may need to scroll the outer popover too. Keep the
      // selected branch and the action it applies to in the visible area.
      focus.scrollIntoView?.({ block: 'center', inline: 'nearest' });
    }
    focusedOnce.current = true;
  }, [list, loading, error, target]);

  function refresh() {
    focusedOnce.current = false;
    onRefresh();
  }

  // Click-away, focus-out and Escape. Pointer-down on the trigger itself is
  // ignored so the trigger's own click handler can toggle the menu closed.
  useEffect(() => {
    const isInside = (target: EventTarget | null): boolean => {
      if (!(target instanceof Node)) return false;
      return Boolean(menuRef.current?.contains(target) || anchor.contains(target));
    };
    const onPointerDown = (event: PointerEvent) => {
      if (!isInside(event.target)) callbacks.current.onClose();
    };
    const onFocusIn = (event: FocusEvent) => {
      if (!isInside(event.target)) callbacks.current.onClose();
    };
    const onKeyDown = (event: globalThis.KeyboardEvent) => {
      if (event.key !== 'Escape' || event.defaultPrevented || event.isComposing || event.keyCode === 229) return;
      if (event.target instanceof HTMLInputElement && event.target.type === 'search' &&
          event.target.value && menuRef.current?.contains(event.target)) return;
      event.preventDefault();
      event.stopPropagation();
      callbacks.current.onClose();
      if (anchor.isConnected) anchor.focus();
    };
    document.addEventListener('pointerdown', onPointerDown, true);
    document.addEventListener('focusin', onFocusIn, true);
    document.addEventListener('keydown', onKeyDown, true);
    return () => {
      document.removeEventListener('pointerdown', onPointerDown, true);
      document.removeEventListener('focusin', onFocusIn, true);
      document.removeEventListener('keydown', onKeyDown, true);
    };
  }, [anchor]);

  const creating = busy === 'create';
  const formLocked = keeping || switchLocked || createLocked || busy !== null || loading || !!error;
  const review = worktreeCreation(list, settings, base);
  const createBlocked = formLocked || settingsUnavailable || selection.blocked || !review;
  const formError = selection.error ?? localError ?? createError;
  const nonGit = isNotGitRepository(error);
  const loaded = list !== null && !nonGit;
  const rowText = checkoutRowText(list);
  const initialLoading = loading && list === null && error === null;
  const branchPreview = worktreeBranchName(name.trim().length > 0 ? name.trim() : '<name>');
  const menuHint = `Creates ${branchPreview} ${
    base.trim().length > 0 ? `from ${base.trim()}` : 'from the current HEAD'
  } in the app worktrees folder.`;

  async function keep() {
    if (!onKeep || createBlocked || validateWorktreeName(name)) return;
    setLocalError(null);
    setKeeping(true);
    if (!await onKeep(name.trim(), base)) {
      setKeeping(false);
      setLocalError('Could not keep this choice. Refresh worktrees and check the name and base.');
    }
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
    const ok = offerDraft && offerDraftRevision !== undefined
      ? await onCreate(name.trim(), base, true)
      : await onCreate(name.trim(), base);
    if (ok) {
      setName('');
      selection.choose('');
      setLocalError(null);
    }
  }

  // A new-chat destination starts with the form, so the name, startup
  // warning and explicit action stay together in short windows. The
  // checkout picker follows it in both display and keyboard order.
  const createForm = (
    <form className="worktree-menu-form" onSubmit={(event) => void submitCreate(event)} noValidate
      onKeyDown={(event) => {
        if (event.repeat && event.target instanceof HTMLButtonElement &&
            (event.key === 'Enter' || event.key === ' ')) event.preventDefault();
        if (event.key !== 'Enter' || event.nativeEvent.isComposing || event.keyCode === 229 ||
            !(event.target instanceof HTMLInputElement || event.target instanceof HTMLSelectElement)) return;
        event.preventDefault();
        if (!event.repeat && event.target === branchRef.current) nameRef.current?.focus();
      }}>
      <div className="project-menu-label worktree-menu-label">{preset ? 'Review worktree' : 'New worktree'}</div>
      <div className="worktree-menu-fields">
        <label className="worktree-menu-field worktree-menu-field-name">
          <span>Name</span>
          <input
            ref={nameRef}
            type="text"
            className="text-input"
            name="worktree-name"
            placeholder="e.g. fix-login"
            aria-label="New worktree name"
            aria-invalid={!selection.error && formError !== null ? true : undefined}
            aria-describedby={!selection.error && formError !== null ? 'worktree-menu-error' : undefined}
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
          state={selection}
          branchRef={branchRef}
          expanded={target === 'branch'}
          disabled={formLocked}
          errorId="worktree-menu-error"
        />
      </div>
      {formError !== null && (
        <div id="worktree-menu-error" className="error-banner worktree-menu-error" role="alert">
          {formError}
        </div>
      )}
      <p className="muted worktree-menu-hint" title={menuHint}>
        {menuHint}
      </p>
      {settingsUnavailable && (
        <p className="muted worktree-menu-busy-note" role="alert">
          Refresh to verify the startup settings before creating a worktree.
        </p>
      )}
      {createLocked && !creating && !settingsUnavailable && !switchLocked && (
        <p className="muted worktree-menu-busy-note">
          Stop the running turn to create a worktree.
        </p>
      )}
      {!creating && !loading && !error && !settingsUnavailable && list && !selection.blocked && (
        <WorktreeCreateReview key={review?.commit} review={review} />
      )}
      {creating && settings?.startup.trim() && (
        <p className="muted worktree-menu-busy-note" role="status">
          Creating the worktree, then running the startup script…
        </p>
      )}
      {offerDraftRevision !== undefined && (
        <label className="worktree-menu-draft">
          <input type="checkbox" checked={offerDraft} disabled={createBlocked || !!validateWorktreeName(name)}
            onChange={event => setOfferDraft(event.currentTarget.checked)} />
          Offer to copy my draft text after opening
        </label>
      )}
      <div className="worktree-menu-actions">
        <button
          key={review?.id + ':' + base}
          type="submit"
          className="button button-primary worktree-menu-create"
          disabled={createBlocked}
          aria-describedby={createBlocked ? undefined : 'worktree-create-review'}
          aria-busy={creating ? true : undefined}
          data-worktree-creating={creating ? 'true' : undefined}
          title="Create the worktree and switch this workspace to it"
        >
          {creating ? <Spinner size={13} /> : <Plus size={14} aria-hidden="true" />}
          {creating ? 'Creating worktree…' : 'Create & open worktree'}
        </button>
        {onKeep && (
          <button type="button" className="button worktree-menu-keep" disabled={createBlocked || !!validateWorktreeName(name)}
            title="Keep this name and base for review before creating the worktree"
            aria-busy={keeping || undefined} onClick={() => void keep()}>
            {keeping ? 'Checking…' : 'Keep for this chat'}
          </button>
        )}
      </div>
    </form>
  );

  return createPortal(
    <div
      ref={menuRef}
      id={WORKTREE_MENU_ID}
      className="project-menu worktree-menu"
      role="dialog"
      aria-label="Worktrees"
      aria-keyshortcuts={cycle?.aria}
      onKeyDownCapture={event => {
        const key = event.nativeEvent;
        if (!cycle || key.defaultPrevented || key.isComposing || key.keyCode === 229 ||
            key.getModifierState?.('AltGraph') || /^(Dead|Process|Unidentified|Compose)$/.test(key.key) ||
            key.target !== document.activeElement || !cycle.matches(key)) return;
        event.preventDefault();
        event.stopPropagation();
        if (key.repeat || loading || busy !== null || switchLocked || !checkoutsRef.current) return;
        // Move focus only. Neither creation nor checkout can be initiated
        // without a separate, explicit action on the live inventory.
        const list = checkoutsRef.current;
        const choices: HTMLElement[] = [list];
        if (nameRef.current && !nameRef.current.disabled) choices.push(nameRef.current);
        choices.push(...list.querySelectorAll<HTMLButtonElement>('button[data-worktree]:enabled'));
        const index = choices.findIndex(item => item === key.target);
        const next = choices[(index + 1) % choices.length];
        next.focus();
        next.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
      }}
      data-target={target}
      aria-modal="false"
      tabIndex={-1}
      style={position}
    >
      <div className="worktree-menu-head">
        <div className="worktree-menu-heading">
          <div className="project-menu-label worktree-menu-label">Worktrees</div>
          {list !== null && (
            <div className="worktree-menu-repo">
              <GitBranch size={12} aria-hidden="true" />
              <span className="worktree-menu-repo-name">{list.repo_name}</span>
              <span className="worktree-menu-count muted">
                · {worktreeCountLabel(list.worktrees.length)}
              </span>
            </div>
          )}
        </div>
        <button
          type="button"
          className="icon-button worktree-menu-refresh"
          aria-label="Refresh worktrees"
          title="Refresh worktrees"
          onClick={refresh}
          disabled={keeping || loading || busy !== null}
        >
          <RefreshCw size={13} aria-hidden="true" className={loading ? 'spin' : undefined} />
        </button>
      </div>

      {initialLoading && (
        <div className="worktree-menu-state" role="status">
          <Spinner size={14} />
          <span>Loading worktrees…</span>
        </div>
      )}

      {!initialLoading && nonGit && (
        <div className="worktree-menu-state worktree-menu-empty" data-worktree-non-git>
          <WifiOff size={16} aria-hidden="true" />
          <div>
            <div className="worktree-menu-state-title">{error}</div>
            <p className="muted">
              Open a Git repository to create worktrees and switch between them.
            </p>
          </div>
        </div>
      )}

      {!initialLoading && error !== null && !nonGit && list === null && (
        <div className="worktree-menu-state worktree-menu-error" role="alert">
          <div>
            <div className="worktree-menu-state-title">Could not load worktrees</div>
            <p className="muted">{error}</p>
          </div>
          <button
            type="button"
            className="button button-quiet worktree-menu-retry"
            onClick={refresh}
            disabled={loading}
          >
            <RefreshCw size={12} aria-hidden="true" />
            Retry
          </button>
        </div>
      )}

      {loaded && list !== null && (
        <>
          {target === 'create' && (
            <>
              {createForm}
              <div className="project-menu-separator" role="separator" />
            </>
          )}
          <div className="worktree-menu-section-label">
            Checkouts
            {cycle?.label && target !== 'location' && <span>{cycle.label} to cycle</span>}
            {target === 'location' && list.worktrees.some((row) => !row.is_current && !row.prunable) && (
              <span aria-hidden="true">↑ ↓ to choose · Enter to open</span>
            )}
          </div>
          <div ref={checkoutsRef} className="worktree-menu-list" role="group" aria-label="Worktrees"
            aria-description="Type a checkout name or path, or use arrows, Page Up and Page Down. Enter opens the focused checkout."
            tabIndex={-1}
            {...navigation}>
            {list.worktrees.map((info) => {
              const { branch, location, action } = rowText(info);
              const current = info.is_current;
              const canOpen = worktreeCanOpen(info);
              const disabled = current || loading || switchLocked || busy !== null || !canOpen;
              const badges = worktreeBadges(info);
              const title = current
                ? `Current worktree · ${branch} · ${info.path}`
                : `${branch} · ${info.path}`;
              return (
                <button
                  key={info.path}
                  type="button"
                  className={`project-menu-item worktree-menu-item${
                    current ? ' is-current' : ''
                  }${info.prunable ? ' is-prunable' : ''}`}
                  aria-current={current ? 'true' : undefined}
                  aria-label={
                    current
                      ? `Current worktree ${action}`
                      : info.prunable
                        ? `Worktree ${action} (folder missing)`
                        : `Open worktree ${action}`
                  }
                  title={title}
                  disabled={disabled}
                  data-worktree={info.name}
                  data-worktree-path={info.path}
                  onClick={() => {
                    if (!disabled) onOpen(info.path);
                  }}
                >
                  <span className="project-menu-item-icon" aria-hidden="true">
                    {current ? <Check size={15} /> : <GitBranch size={15} strokeWidth={1.7} />}
                  </span>
                  <span className="project-menu-item-copy">
                    <span className="project-menu-name-row">
                      <span className="project-menu-name">{location}</span>
                      {badges
                        .filter((badge) => badge !== 'Current')
                        .map((badge) => (
                          <span key={badge} className="worktree-menu-badge">
                            {badge}
                          </span>
                        ))}
                      <span className="project-menu-item-aside">
                        {current ? (
                          <span className="project-menu-current">Current</span>
                        ) : info.prunable ? (
                          <span>Missing</span>
                        ) : (
                          <span>Open</span>
                        )}
                      </span>
                    </span>
                    <span className="worktree-menu-branch mono">{branch}</span>
                    <span className="project-menu-path mono" title={info.path}>
                      {compactWorktreePath(info.path)}
                    </span>
                  </span>
                </button>
              );
            })}
          </div>

          {onRememberCurrent && (
            <button type="button" className="button button-quiet worktree-menu-remember"
              disabled={loading || switchLocked || !!busy} onClick={onRememberCurrent}>
              Use this checkout for new chats
            </button>
          )}

          {target !== 'create' && (
            <>
              <div className="project-menu-separator" role="separator" />
              {createForm}
            </>
          )}
        </>
      )}
    </div>,
    document.body,
  );
}
