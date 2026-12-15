// Template-style workspace path dialog. The sidebar workspace row / Settings
// opens this small focus-trapped dialog and `open_workspace(path)` does the
// work; "Browse…" uses the same native folder picker as onboarding, while the
// path itself stays editable for keyboard users.
import { useEffect, useRef, useState } from 'react';
import type { FormEvent } from 'react';
import { FolderOpen } from 'lucide-react';
import { Spinner } from './ui';

export function WorkspaceModal({
  currentPath,
  busy,
  error,
  onCancel,
  onSubmit,
  onBrowse,
}: {
  currentPath: string;
  busy: boolean;
  error: string | null;
  onCancel: () => void;
  onSubmit: (path: string) => Promise<void> | void;
  /** Native folder picker; resolves `null` when cancelled or unavailable. */
  onBrowse?: () => Promise<string | null>;
}) {
  const [path, setPath] = useState(currentPath);
  const [validation, setValidation] = useState<string | null>(null);
  const [browsing, setBrowsing] = useState(false);
  const panelRef = useRef<HTMLDivElement>(null);
  const inputRef = useRef<HTMLInputElement>(null);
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
      inputRef.current?.focus();
      inputRef.current?.select();
    });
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

  async function browse() {
    if (busy || browsing || !onBrowse) return;
    setBrowsing(true);
    try {
      const picked = await onBrowse();
      if (picked !== null && picked.trim().length > 0) {
        setPath(picked);
        setValidation(null);
      }
    } finally {
      setBrowsing(false);
    }
  }

  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (busy) return;
    const value = path.trim();
    if (value.length === 0) {
      setValidation('Enter an absolute directory path first.');
      inputRef.current?.focus();
      return;
    }
    setValidation(null);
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
      >
        <h3 id="workspace-title">Open workspace</h3>
        <p id="workspace-desc">
          Sessions, snapshots and agent files are scoped to this directory. Paths are resolved
          locally on this machine; nothing is uploaded.
        </p>

        <form onSubmit={submit} noValidate>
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
              onChange={(event) => setPath(event.target.value)}
              placeholder="/absolute/path/to/project"
              spellCheck={false}
              autoComplete="off"
              autoCapitalize="off"
              disabled={busy}
              aria-invalid={validation || error ? 'true' : undefined}
              aria-describedby="workspace-path-hint"
            />
            {onBrowse && (
              <button
                type="button"
                className="button workspace-browse"
                onClick={() => void browse()}
                disabled={busy || browsing}
              >
                {browsing ? <Spinner size={14} /> : <FolderOpen size={14} aria-hidden="true" />}
                {browsing ? 'Choosing…' : 'Browse…'}
              </button>
            )}
          </div>
          <p id="workspace-path-hint" className="muted workspace-hint">
            Absolute directory path. The active turn is cancelled before the runtime rebuilds for
            the new workspace.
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
              Rebuilding the local runtime for this workspace…
            </p>
          )}
          <div className="confirm-actions workspace-actions">
            <button type="button" className="button" onClick={onCancel} disabled={busy}>
              Cancel
            </button>
            <button type="submit" className="button button-primary" disabled={busy}>
              <FolderOpen size={14} aria-hidden="true" />
              {busy ? 'Opening…' : 'Open workspace'}
            </button>
          </div>
        </form>

        <div className="muted workspace-current">
          Current: <span className="mono">{currentPath || 'none'}</span>
        </div>
      </div>
    </div>
  );
}
