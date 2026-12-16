// T17 read-only workspace file viewer. An in-panel overlay (inside the T8
// rounded main panel) showing a header with filename, monotonic workspace-
// relative path, language/size, copy-path and close; line-numbered monospace
// content with preserved whitespace and horizontal scroll. Binary, truncated
// and error states are explicit. Esc closes; focus is trapped while open.
import { useEffect, useRef, useState } from 'react';
import {
  Check,
  ChevronDown,
  Copy,
  ExternalLink,
  FileText,
  FolderOpen,
  Loader2,
  RefreshCw,
  X,
} from 'lucide-react';
import type { OpenInEditor, WorkspaceFileContent } from '../contract';
import {
  formatFileSize,
  splitFileLines,
  viewerLanguageLabel,
} from '../lib/files';
import {
  defaultOpenInEditor,
  editorIdFromMenuId,
  editorMenuId,
  openInButtonLabel,
  openInButtonTitle,
  openInMenuSections,
} from '../lib/openIn';
import {
  getContextMenuRequest,
  showContextMenu,
  toContextSections,
  type ContextMenuIcon,
} from './ContextMenu';

export function FileViewer({
  path,
  file,
  loading,
  error,
  editors,
  revealLabel,
  onClose,
  onRetry,
  onOpenInEditor,
  onReveal,
}: {
  /** Requested workspace-relative path (shown while loading / on error). */
  path: string;
  file: WorkspaceFileContent | null;
  loading: boolean;
  error: string | null;
  /** Installed editors from `open_in_editors` (system default always present). */
  editors: readonly OpenInEditor[];
  /** Platform wording for the reveal action (`Reveal in Finder`, …). */
  revealLabel: string;
  onClose: () => void;
  onRetry: () => void;
  /** Open the loaded file in an editor (`null` = the host's default choice). */
  onOpenInEditor: (path: string, editorId: string | null) => void;
  /** Reveal the loaded file in Finder / File Explorer / the file manager. */
  onReveal: (path: string) => void;
}) {
  const panelRef = useRef<HTMLDivElement>(null);
  const closeRef = useRef<HTMLButtonElement>(null);
  const moreRef = useRef<HTMLButtonElement>(null);
  const [copied, setCopied] = useState(false);
  const closeRefCallback = useRef(onClose);
  closeRefCallback.current = onClose;
  const displayPath = file?.path ?? path;
  const displayName = file?.name ?? (path.split('/').pop() || path);
  const targetReady = !loading && error === null && displayPath.trim().length > 0;
  const defaultEditorId = defaultOpenInEditor(editors);
  const primaryLabel = openInButtonLabel(editors);
  const primaryTitle = openInButtonTitle(editors);

  useEffect(() => {
    closeRef.current?.focus();
  }, [path]);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      // The T32 Open-in overflow uses the shared T27 context menu: while that
      // menu is open it owns Escape/Tab/arrows and restores focus itself.
      if (getContextMenuRequest() !== null) return;
      if (event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
        closeRefCallback.current();
        return;
      }
      if (event.key !== 'Tab') return;
      const panel = panelRef.current;
      if (!panel) return;
      const focusables = Array.from(
        panel.querySelectorAll<HTMLElement>('button:not([disabled]), a[href], input, [tabindex="0"]'),
      ).filter((element) => element.offsetParent !== null);
      if (focusables.length === 0) {
        event.preventDefault();
        return;
      }
      const first = focusables[0]!;
      const last = focusables[focusables.length - 1]!;
      const active = document.activeElement;
      if (event.shiftKey) {
        if (active === first || !panel.contains(active)) {
          event.preventDefault();
          last.focus();
        }
      } else if (active === last || !panel.contains(active)) {
        event.preventDefault();
        first.focus();
      }
    };
    window.addEventListener('keydown', onKeyDown, true);
    return () => window.removeEventListener('keydown', onKeyDown, true);
  }, []);

  function openMoreOptions() {
    const anchor = moreRef.current;
    if (!anchor || !targetReady) return;
    const rect = anchor.getBoundingClientRect();
    const specs = openInMenuSections({ editors, defaultEditorId, revealLabel });
    const icons: Record<string, ContextMenuIcon> = {
      reveal: FolderOpen,
    };
    const handlers: Record<
      string,
      { onSelect: () => void; restoreFocusOnSelect?: boolean }
    > = {
      reveal: {
        restoreFocusOnSelect: true,
        onSelect: () => onReveal(displayPath),
      },
    };
    for (const editor of editors) {
      if (!editor.available) continue;
      icons[editorMenuId(editor.id)] = ExternalLink;
      handlers[editorMenuId(editor.id)] = {
        restoreFocusOnSelect: true,
        onSelect: () => {
          const id = editorIdFromMenuId(editorMenuId(editor.id));
          if (id !== null) onOpenInEditor(displayPath, id);
        },
      };
    }
    showContextMenu({
      x: Math.round(rect.right - 220),
      y: Math.round(rect.bottom + 4),
      label: 'Open in options',
      menuId: 'file-viewer-open-in-menu',
      testId: 'context-menu-open-in',
      width: 236,
      estimatedHeight: 220,
      anchor,
      fallbackFocus: closeRef.current,
      sections: toContextSections(specs, icons, handlers),
    });
  }

  async function copyPath() {
    try {
      await navigator.clipboard.writeText(displayPath);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1600);
    } catch {
      setCopied(false);
    }
  }

  const lines = file && !file.binary ? splitFileLines(file.content) : [];

  return (
    <div className="file-viewer-layer" role="presentation">
      <div
        ref={panelRef}
        className="file-viewer-panel"
        role="dialog"
        aria-modal="true"
        aria-labelledby="file-viewer-title"
      >
        <header className="file-viewer-head">
          <span className="file-viewer-icon" aria-hidden="true">
            <FileText size={17} strokeWidth={1.7} />
          </span>
          <div className="file-viewer-title-wrap">
            <div className="file-viewer-name-row">
              <h2 id="file-viewer-title" className="file-viewer-name">
                {displayName}
              </h2>
              <span className="badge file-viewer-lang">{viewerLanguageLabel(file)}</span>
              {file && (
                <>
                  <span className="file-viewer-size">{formatFileSize(file.size)}</span>
                  {file.truncated && <span className="badge file-viewer-truncated-badge">Truncated</span>}
                </>
              )}
            </div>
            <div className="file-viewer-path mono" title={displayPath} data-file-viewer-path>
              {displayPath}
            </div>
          </div>
          <div className="file-viewer-actions">
            <button
              type="button"
              className="button button-quiet file-viewer-open-in"
              onClick={() => onOpenInEditor(displayPath, defaultEditorId)}
              disabled={!targetReady}
              title={primaryTitle}
              aria-label={primaryTitle}
              data-open-in-editor
            >
              <ExternalLink size={13} aria-hidden="true" />
              <span>{primaryLabel}</span>
            </button>
            <button
              ref={moreRef}
              type="button"
              className="icon-button file-viewer-open-more"
              onClick={openMoreOptions}
              disabled={!targetReady}
              aria-label="More open-in options"
              aria-haspopup="menu"
              title="More open-in options"
              data-open-in-menu
            >
              <ChevronDown size={14} aria-hidden="true" />
            </button>
            <button
              type="button"
              className="icon-button file-viewer-reveal"
              onClick={() => onReveal(displayPath)}
              disabled={!targetReady}
              aria-label={revealLabel}
              title={revealLabel}
              data-reveal-file
            >
              <FolderOpen size={15} strokeWidth={1.7} aria-hidden="true" />
            </button>
            <button
              type="button"
              className="button button-quiet file-viewer-copy"
              onClick={() => void copyPath()}
              aria-label="Copy file path"
            >
              {copied ? <Check size={13} aria-hidden="true" /> : <Copy size={13} aria-hidden="true" />}
              <span>{copied ? 'Copied' : 'Copy path'}</span>
            </button>
            <button
              ref={closeRef}
              type="button"
              className="icon-button file-viewer-close"
              onClick={onClose}
              aria-label="Close file viewer"
              title="Close (Esc)"
            >
              <X size={16} aria-hidden="true" />
            </button>
          </div>
        </header>

        <div className="file-viewer-body">
          {loading ? (
            <div className="file-viewer-message" role="status">
              <Loader2 size={18} className="spin" aria-hidden="true" />
              <p>Opening {displayPath}…</p>
            </div>
          ) : error ? (
            <div className="file-viewer-message is-error" role="alert">
              <p className="file-viewer-message-title">Could not open this file</p>
              <p>{error}</p>
              <button type="button" className="button" onClick={onRetry}>
                <RefreshCw size={13} aria-hidden="true" /> Retry
              </button>
            </div>
          ) : file && file.binary ? (
            <div className="file-viewer-message" role="status" data-file-binary="true">
              <p className="file-viewer-message-title">Binary file</p>
              <p>
                This looks like a binary file (image, archive or non-UTF-8 data), so it can’t be
                shown as text. Only read-only text previews are available.
              </p>
              <p className="mono file-viewer-message-meta">
                {file.path} · {formatFileSize(file.size)}
              </p>
            </div>
          ) : file ? (
            <>
              {file.truncated && (
                <div className="file-viewer-notice" role="status">
                  Showing the first 512 KiB of {formatFileSize(file.size)} — the rest is not
                  loaded in this read-only preview.
                </div>
              )}
              <div className="file-viewer-code-wrap">
                <div
                  className="file-viewer-code"
                  role="region"
                  aria-label={`Contents of ${file.path}`}
                  tabIndex={0}
                >
                  {lines.map((line, index) => (
                    <div className="file-viewer-line" key={index}>
                      <span className="file-viewer-ln" aria-hidden="true">
                        {index + 1}
                      </span>
                      <code className="file-viewer-text">{line}</code>
                    </div>
                  ))}
                </div>
              </div>
            </>
          ) : null}
        </div>
      </div>
    </div>
  );
}
