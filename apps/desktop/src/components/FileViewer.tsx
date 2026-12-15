// T17 read-only workspace file viewer. An in-panel overlay (inside the T8
// rounded main panel) showing a header with filename, monotonic workspace-
// relative path, language/size, copy-path and close; line-numbered monospace
// content with preserved whitespace and horizontal scroll. Binary, truncated
// and error states are explicit. Esc closes; focus is trapped while open.
import { useEffect, useRef, useState } from 'react';
import { Check, Copy, FileText, Loader2, RefreshCw, X } from 'lucide-react';
import type { WorkspaceFileContent } from '../contract';
import {
  formatFileSize,
  splitFileLines,
  viewerLanguageLabel,
} from '../lib/files';

export function FileViewer({
  path,
  file,
  loading,
  error,
  onClose,
  onRetry,
}: {
  /** Requested workspace-relative path (shown while loading / on error). */
  path: string;
  file: WorkspaceFileContent | null;
  loading: boolean;
  error: string | null;
  onClose: () => void;
  onRetry: () => void;
}) {
  const panelRef = useRef<HTMLDivElement>(null);
  const closeRef = useRef<HTMLButtonElement>(null);
  const [copied, setCopied] = useState(false);
  const closeRefCallback = useRef(onClose);
  closeRefCallback.current = onClose;
  const displayPath = file?.path ?? path;
  const displayName = file?.name ?? (path.split('/').pop() || path);

  useEffect(() => {
    closeRef.current?.focus();
  }, [path]);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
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
