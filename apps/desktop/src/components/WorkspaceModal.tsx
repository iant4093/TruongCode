// Template-style workspace path dialog. The sidebar workspace row / Settings
// opens this small focus-trapped dialog and `open_workspace(path)` does the
// work; "Browse…" uses the same native folder picker as onboarding, while the
// path itself stays editable for keyboard users.
import { useEffect, useRef, useState } from 'react';
import type { FormEvent } from 'react';
import { FolderOpen } from 'lucide-react';
import { projectFolderShortcut, resolveKeymapAction, type EffectiveKeymap } from '../lib/keymap';
import type { DraftFolder } from '../lib/workspaceDrafts';
import { reviewHomeFolder } from '../lib/workspaceHome';
import { getContextMenuRequest } from './ContextMenu';
import { Spinner } from './ui';

// A native button fires on Enter-down. A repeat can then activate the
// restored trigger. Escape can likewise restore the path field before a
// buffered Enter arrives. Protect just that destination until release.
function guardReturn(target: HTMLElement | null | undefined, key: 'Escape' | 'Enter') {
  if (!target?.isConnected) return;
  const gate = new AbortController();
  const release = () => gate.abort();
  const options = { capture: true, signal: gate.signal };
  window.addEventListener('keyup', event => { if (event.key === key) release(); }, options);
  window.addEventListener('pointerdown', release, options);
  window.addEventListener('blur', release, { signal: gate.signal });
  window.addEventListener('keydown', event => {
    if (event.target === target && event.key === 'Enter' && (key === 'Escape' || event.repeat) &&
        !event.isComposing && event.keyCode !== 229 && !event.defaultPrevented) {
      event.preventDefault();
      event.stopPropagation();
    } else if (!event.repeat) release();
  }, options);
}

export function WorkspaceModal({
  currentPath,
  returnFocus,
  startAtHome = false,
  draftFolders,
  browseKeymap,
  busy,
  turn,
  error,
  onCancel,
  onSubmit,
  onBrowse,
}: {
  currentPath: string;
  returnFocus?: HTMLElement | null;
  startAtHome?: boolean;
  draftFolders?: readonly DraftFolder[];
  browseKeymap?: EffectiveKeymap;
  busy: boolean;
  turn?: 'review' | 'wait';
  error: string | null;
  onCancel: () => void;
  onSubmit: (path: string) => Promise<void> | void;
  /** Native folder picker; resolves `null` when cancelled or unavailable. */
  onBrowse?: () => Promise<string | null>;
}) {
  const [path, setPath] = useState(startAtHome ? '' : currentPath);
  const [resolving, setResolving] = useState(startAtHome);
  const [picked, setPicked] = useState<DraftFolder | null>(null);
  const folders = startAtHome || turn ? undefined : draftFolders;
  const stale = !!picked && !folders?.includes(picked);
  const [validation, setValidation] = useState<string | null>(null);
  const [browsing, setBrowsing] = useState(false);
  const waiting = busy || browsing || resolving;
  const browseShortcut = browseKeymap && onBrowse ? projectFolderShortcut(browseKeymap) : undefined;
  const choosing = useRef(false);
  const restorePathFocus = useRef(false);
  const panelRef = useRef<HTMLDivElement>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const cancelRef = useRef<HTMLButtonElement>(null);
  const openRef = useRef<HTMLButtonElement>(null);
  const previousFocus = useRef<HTMLElement | null>(null);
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

  useEffect(() => {
    previousFocus.current =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;
    queueMicrotask(() => {
      if (inputRef.current?.disabled) panelRef.current?.focus();
      else {
        inputRef.current?.focus();
        inputRef.current?.select();
      }
    });
    const handleWindowKeydown = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.isComposing || event.keyCode === 229) return;
      // The edit menu handles Escape and Tab at document capture, after us.
      const menu = getContextMenuRequest();
      if (menu) {
        if (event.key === 'Escape' && !event.repeat && menu.anchor === inputRef.current) {
          guardReturn(inputRef.current, 'Escape');
        }
        return;
      }
      if (event.key === 'Enter' && !event.repeat && event.target === cancelRef.current) {
        guardReturn(returnFocus, 'Enter');
      }
      if (event.key === 'Escape') {
        if (!busyRef.current) {
          event.preventDefault();
          event.stopPropagation();
          if (!event.repeat) {
            guardReturn(returnFocus, 'Escape');
            onCancel();
          }
        }
        return;
      }
      if (event.key !== 'Tab' || event.defaultPrevented || event.metaKey || event.ctrlKey || event.altKey ||
          event.isComposing || event.keyCode === 229 || event.getModifierState('AltGraph')) return;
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
      // WebKit can skip every button between the path field and the
      // document body. Keep both the draft choices and confirmation reachable.
      if (inside && panelRef.current?.querySelector('.workspace-draft-choices')) {
        const index = items.findIndex(item => item === active);
        if (index >= 0) {
          event.preventDefault();
          (items[index + (event.shiftKey ? -1 : 1)] ?? (event.shiftKey ? last : first)).focus();
          return;
        }
      }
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
    return () => {
      window.removeEventListener('keydown', handleWindowKeydown, true);
      const previous = previousFocus.current;
      if (previous && previous.isConnected) {
        previous.focus();
      }
    };
    // The dialog lives for one open session; callbacks are read fresh from the
    // refs below.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    if (!startAtHome) return;
    let current = true;
    void reviewHomeFolder().then(home => {
      if (!current) return;
      if (home) setPath(home);
      else setValidation('Home folder unavailable. Choose a folder or enter its path.');
      setResolving(false);
    });
    return () => { current = false; };
  }, [startAtHome]);

  useEffect(() => {
    if (!startAtHome || resolving) return;
    const active = document.activeElement;
    if (active !== document.body && active !== panelRef.current) return;
    inputRef.current?.focus();
    inputRef.current?.select();
  }, [startAtHome, resolving]);

  useEffect(() => {
    if (!restorePathFocus.current || waiting) return;
    restorePathFocus.current = false;
    if (document.activeElement === document.body || document.activeElement === panelRef.current) {
      inputRef.current?.focus();
    }
  }, [waiting, error]);

  async function browse() {
    if (waiting || choosing.current || !onBrowse) return;
    choosing.current = true;
    restorePathFocus.current = true;
    setBrowsing(true);
    try {
      const chosenPath = await onBrowse();
      if (inputRef.current?.isConnected && !busyRef.current && typeof chosenPath === 'string' && chosenPath.trim()) {
        setPicked(null);
        setPath(chosenPath);
        setValidation(null);
      }
    } catch {
      if (inputRef.current?.isConnected) setValidation('Could not choose a folder. Enter its path instead.');
    } finally {
      choosing.current = false;
      if (inputRef.current?.isConnected) setBrowsing(false);
    }
  }

  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (waiting || choosing.current || turn === 'wait' || stale) return;
    // Picking a parked folder only fills the editor. Require a separate
    // activation of Open workspace before accepting that exact proposal.
    if (picked && (event.nativeEvent as SubmitEvent).submitter !== openRef.current) return;
    const value = path.trim();
    if (value.length === 0) {
      setValidation('Enter an absolute directory path first.');
      inputRef.current?.focus();
      return;
    }
    setValidation(null);
    // A failed switch re-enables the path. Return there if disabling the
    // controls dropped focus, without overriding a deliberate move.
    restorePathFocus.current = true;
    void onSubmit(value);
  }

  return (
    <div
      className="modal-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget && !busy) {
          onCancel();
        }
      }}
    >
      <div
        ref={panelRef}
        className="panel confirm-dialog workspace-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby="workspace-title"
        aria-describedby="workspace-desc"
        tabIndex={-1}
        onKeyDown={event => {
          if (!browseShortcut || !browseKeymap || event.defaultPrevented || event.nativeEvent.isComposing ||
              event.keyCode === 229 || event.key === 'Dead' || event.key === 'Process' || event.getModifierState('AltGraph') ||
              resolveKeymapAction(event, browseKeymap) !== 'openProject') return;
          event.preventDefault();
          event.stopPropagation();
          if (!event.repeat && !document.hidden && document.activeElement === event.target &&
              event.target instanceof HTMLElement && !event.target.closest('[inert],[hidden],[aria-hidden="true"]')) void browse();
        }}
      >
        <h3 id="workspace-title">Open workspace</h3>
        <p id="workspace-desc">
          {startAtHome
            ? 'Using your entire home folder can expose private files to tools. Choose a project folder for narrower access.'
            : 'Sessions and snapshots stay in this folder.'}
        </p>

        <form onSubmit={submit} noValidate onKeyDownCapture={event => {
          if (event.key === 'Enter' && (waiting || event.repeat || event.nativeEvent.isComposing ||
              event.keyCode === 229 || (picked && event.target === inputRef.current))) event.preventDefault();
        }}>
          <label className="settings-field" htmlFor="workspace-path-input">
            <span>Workspace path</span>
          </label>
          <div className="workspace-path-row">
            <input
              ref={inputRef}
              id="workspace-path-input"
              className="text-input"
              type="text"
              value={path}
              onChange={(event) => { setPicked(null); setPath(event.target.value); setValidation(null); }}
              placeholder="/absolute/path/to/project"
              spellCheck={false}
              autoComplete="off"
              autoCapitalize="off"
              disabled={waiting}
              aria-invalid={validation || error || stale ? 'true' : undefined}
              aria-describedby="workspace-path-hint"
            />
            {onBrowse && (
              <button
                type="button"
                className="button workspace-browse"
                aria-keyshortcuts={browseShortcut?.aria}
                title={browseShortcut ? 'Choose a workspace folder (' + browseShortcut.label + ')' : undefined}
                onClick={() => void browse()}
                disabled={waiting}
              >
                {browsing ? <Spinner size={14} /> : <FolderOpen size={14} aria-hidden="true" />}
                {browsing ? 'Choosing…' : 'Browse…'}
              </button>
            )}
          </div>
          <p id="workspace-path-hint" className="muted workspace-hint">
            {resolving ? <span role="status">Finding home folder…</span>
              : turn === 'wait' ? <span role="status">Wait for the turn to finish, or close this dialog and stop it first.</span>
              : turn === 'review' ? 'Opening this workspace will stop the current turn.'
              : stale ? <span role="status">This draft is no longer available here. Edit the path or browse for a folder.</span>
              : picked ? <span role="status">Review the path, then choose Open workspace.</span>
              : 'Enter an absolute folder path.'}
          </p>
          {validation && (
            <div className="error-banner workspace-inline-error" role="alert">
              {validation}
            </div>
          )}
          {error && (
            <div className="error-banner workspace-inline-error" role="alert">
              {error}
            </div>
          )}
          {busy && (
            <p className="muted workspace-busy" role="status">
              <Spinner size={13} />
              Opening workspace…
            </p>
          )}
          <div className="confirm-actions workspace-actions">
            <button ref={cancelRef} type="button" className="button" onClick={onCancel} disabled={busy}>
              Cancel
            </button>
            <button ref={openRef} type="submit" className="button button-primary" disabled={waiting || turn === 'wait' || stale}>
              <FolderOpen size={14} aria-hidden="true" />
              {busy ? 'Opening…' : turn === 'review' ? 'Stop turn and open' : 'Open workspace'}
            </button>
          </div>
          {!!folders?.length && (
            <div className="workspace-draft-folders" role="group" aria-labelledby="workspace-drafts-label">
              <span id="workspace-drafts-label" className="muted">Project drafts</span>
              <div className="workspace-draft-choices">
                {folders.map(folder => (
                  <button
                    key={folder.workspace}
                    type="button"
                    className="button workspace-draft-folder"
                    disabled={waiting}
                    aria-describedby="workspace-drafts-hint"
                    onClick={() => {
                      if (waiting || choosing.current || document.hidden) return;
                      setPath(folder.workspace);
                      setPicked(folder);
                      setValidation(null);
                      inputRef.current?.focus();
                    }}
                  >
                    <bdi>{folder.label}</bdi>
                  </button>
                ))}
              </div>
              <span id="workspace-drafts-hint" className="muted">Choose a folder to fill in its path.</span>
            </div>
          )}
        </form>

        <div className="muted workspace-current">
          Current: <span className="mono">{currentPath || 'none'}</span>
        </div>
      </div>
    </div>
  );
}
