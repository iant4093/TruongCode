// T17 read-only workspace file viewer. An in-panel overlay (inside the T8
// rounded main panel) showing a header with filename, monotonic workspace-
// relative path, language/size, copy-path and close; line-numbered monospace
// content with preserved whitespace and horizontal scroll. Binary, truncated
// and error states are explicit. Esc closes; focus is trapped while open.
//
// T59 adds rich Preview modes on top of the unchanged Source view:
//  * Markdown → the existing sanitized `MarkdownView` pipeline (raw HTML
//    escaped, no scripts), with external links opened only through the shared
//    `openExternalUrl` helper and workspace-relative links opening in the
//    viewer;
//  * CSV/TSV → a bounded table (500 rows × 50 columns) from the robust quoted
//    parser in `lib/filePreview.ts`, with sticky headers and a cap notice;
//  * images → fetched through the path-guarded `read_workspace_media` command
//    (8 MiB cap), shown as an `<img>` data URL with size/MIME/dimension meta
//    and a checkerboard backdrop; SVG is rendered as an image, never inline;
//  * HTML → `<iframe sandbox="" srcDoc>` with an empty allow-list (no scripts,
//    same-origin, forms, popups or top navigation) and a visible notice.
// The Preview/Source segmented control only appears when a preview exists;
// default is Preview for previewable files, Source for everything else. The
// loaded file snapshot is what previews render (no watcher, matching T17).
import { useEffect, useRef, useState } from 'react';
import type { MouseEvent as ReactMouseEvent, SyntheticEvent } from 'react';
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
import type { OpenInEditor, WorkspaceFileContent, WorkspaceMedia } from '../contract';
import { readWorkspaceMedia } from '../contract';
import { describeError } from '../lib/format';
import {
  classifyPreviewLink,
  htmlPreviewModel,
  imagePreviewMeta,
  markdownPreviewModel,
  mediaDataUrl,
  previewKindForFile,
  previewKindLabel,
  previewToggleVisible,
  resolveFileViewMode,
  tablePreviewModel,
  tableShapeLabel,
  type FilePreviewKind,
  type FileViewModeChoice,
  type ImageDimensions,
} from '../lib/filePreview';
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
import { openExternalUrl } from '../lib/tauri';
import { MarkdownView } from './MarkdownView';
import {
  getContextMenuRequest,
  showContextMenu,
  toContextSections,
  type ContextMenuIcon,
} from './ContextMenu';

type MediaState =
  | { status: 'idle' }
  | { status: 'loading' }
  | { status: 'ready'; media: WorkspaceMedia }
  | { status: 'error'; error: string };

function isSvgFile(file: WorkspaceFileContent): boolean {
  return (file.extension ?? file.name.split('.').pop() ?? '').toLowerCase() === 'svg';
}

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
  onOpenFile,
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
  /** T59: open a workspace-relative link from a Markdown preview in the viewer. */
  onOpenFile: (path: string) => void;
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

  // T59 preview state. `auto` follows the default for the current kind; a
  // click on Preview/Source pins an explicit choice for this open file.
  const previewKind: FilePreviewKind = previewKindForFile(file);
  const [modeChoice, setModeChoice] = useState<FileViewModeChoice>('auto');
  const mode = resolveFileViewMode(previewKind, modeChoice);
  const showModeToggle = previewToggleVisible(previewKind);
  const [mediaState, setMediaState] = useState<MediaState>({ status: 'idle' });
  const [mediaAttempt, setMediaAttempt] = useState(0);
  const [dimensions, setDimensions] = useState<ImageDimensions | null>(null);
  const wantsImage =
    previewKind === 'image' && mode === 'preview' && file !== null && !loading && error === null;
  const imagePath = wantsImage && file !== null ? file.path : '';

  // A different file always starts from its default mode (Preview for
  // previewable kinds). App keys the viewer by path as well; this keeps the
  // reset correct if FileViewer is mounted for a new path in place.
  useEffect(() => {
    setModeChoice('auto');
  }, [path]);

  useEffect(() => {
    if (imagePath.length === 0) {
      setMediaState((current) => (current.status === 'idle' ? current : { status: 'idle' }));
      setDimensions(null);
      return undefined;
    }
    let cancelled = false;
    setMediaState({ status: 'loading' });
    setDimensions(null);
    readWorkspaceMedia(imagePath)
      .then((media) => {
        if (!cancelled) setMediaState({ status: 'ready', media });
      })
      .catch((reason: unknown) => {
        if (!cancelled) {
          setMediaState({ status: 'error', error: describeError(reason) });
        }
      });
    return () => {
      cancelled = true;
    };
  }, [imagePath, mediaAttempt]);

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
        panel.querySelectorAll<HTMLElement>('button:not([disabled]), a[href], input:not([disabled]), [tabindex="0"]'),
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

  function retryImage() {
    setMediaAttempt((value) => value + 1);
  }

  /**
   * T59 preview links: never let the WebView navigate. External http(s) /
   * mailto links go through the shared `openExternalUrl` helper (the same
   * scoped shell allowlist as the rest of the app); workspace-relative links
   * open in the viewer; anchors and everything else are no-ops.
   */
  function handlePreviewClick(event: ReactMouseEvent<HTMLDivElement>) {
    const target = event.target instanceof Element ? event.target : null;
    const anchor = target?.closest<HTMLAnchorElement>('a[href]');
    if (!anchor || !event.currentTarget.contains(anchor)) return;
    event.preventDefault();
    event.stopPropagation();
    const action = classifyPreviewLink(anchor.getAttribute('href') ?? '', displayPath);
    if (action.kind === 'external') {
      void openExternalUrl(action.url).catch(() => undefined);
    } else if (action.kind === 'file') {
      onOpenFile(action.path);
    }
  }

  function handleImageLoad(event: SyntheticEvent<HTMLImageElement>) {
    const image = event.currentTarget;
    setDimensions({ width: image.naturalWidth, height: image.naturalHeight });
  }

  const lines = file && !file.binary ? splitFileLines(file.content) : [];

  function renderMarkdownPreview(loaded: WorkspaceFileContent) {
    const model = markdownPreviewModel(loaded.content, loaded.truncated);
    return (
      <div className="file-preview file-preview-markdown-wrap" data-preview-kind="markdown">
        {model.notices.map((notice) => (
          <div className="file-viewer-notice" role="status" key={notice}>
            {notice}
          </div>
        ))}
        {model.empty ? (
          <div className="file-viewer-message" data-preview-empty="true">
            <p>This file is empty.</p>
          </div>
        ) : (
          <div className="file-preview-scroll" onClick={handlePreviewClick}>
            <div className="file-preview-markdown" data-markdown-preview>
              <MarkdownView text={model.content} />
            </div>
          </div>
        )}
      </div>
    );
  }

  function renderTablePreview(loaded: WorkspaceFileContent) {
    const model = tablePreviewModel(loaded.content, loaded.extension, loaded.truncated);
    const notices = model.notices.map((notice) => (
      <div className="file-viewer-notice" role="status" key={notice}>
        {notice}
      </div>
    ));
    if (model.malformed) {
      return (
        <div
          className="file-preview file-preview-table-wrap"
          data-preview-kind="table"
          data-table-malformed="true"
        >
          {notices}
          <div className="file-preview-scroll">
            <pre className="file-preview-fallback" data-table-fallback>
              {model.fallbackText ?? ''}
            </pre>
          </div>
        </div>
      );
    }
    const { table } = model;
    if (model.empty) {
      return (
        <div className="file-preview file-preview-table-wrap" data-preview-kind="table">
          {notices}
          <div className="file-viewer-message" data-table-empty="true">
            <p>This file is empty.</p>
          </div>
        </div>
      );
    }
    const header = table.rows[0] ?? [];
    const bodyRows = table.rows.slice(1);
    const columnCount = table.rows.reduce((widest, row) => Math.max(widest, row.length), 0);
    const columns = Array.from({ length: columnCount }, (_, column) => column);
    return (
      <div className="file-preview file-preview-table-wrap" data-preview-kind="table">
        <div className="file-preview-table-meta">
          <span className="file-preview-table-shape" data-table-shape>
            {tableShapeLabel(table)}
          </span>
          <span className="file-preview-table-kind">
            {table.delimiter === '\t' ? 'TSV' : 'CSV'}
          </span>
        </div>
        {notices}
        <div
          className="file-preview-scroll file-preview-table-scroll"
          role="region"
          aria-label={`Table preview of ${loaded.path}`}
          tabIndex={0}
        >
          <table className="file-preview-table" data-table-preview>
            <thead>
              <tr>
                {columns.map((column) => (
                  <th key={column} scope="col">
                    {header[column] ?? ''}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {bodyRows.map((row, rowIndex) => (
                <tr key={rowIndex}>
                  {columns.map((column) => (
                    <td key={column}>{row[column] ?? ''}</td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </div>
    );
  }

  function renderHtmlPreview(loaded: WorkspaceFileContent) {
    const model = htmlPreviewModel(loaded.content, loaded.truncated);
    return (
      <div className="file-preview file-preview-html-wrap" data-preview-kind="html">
        {model.notices.map((notice) => (
          <div className="file-viewer-notice" role="status" key={notice}>
            {notice}
          </div>
        ))}
        {model.empty ? (
          <div className="file-viewer-message" data-preview-empty="true">
            <p>This file is empty.</p>
          </div>
        ) : (
          <div className="file-preview-html-frame-wrap">
            <iframe
              className="file-preview-html-frame"
              title={`HTML preview of ${loaded.path}`}
              sandbox={model.sandbox}
              srcDoc={model.srcDoc}
              referrerPolicy="no-referrer"
              data-html-preview
            />
          </div>
        )}
      </div>
    );
  }

  function renderImagePreview(loaded: WorkspaceFileContent) {
    const loadingImage = mediaState.status === 'idle' || mediaState.status === 'loading';
    if (loadingImage) {
      return (
        <div className="file-preview file-preview-image-wrap" data-preview-kind="image">
          <div className="file-viewer-message" role="status" data-image-loading="true">
            <Loader2 size={18} className="spin" aria-hidden="true" />
            <p>Loading image preview…</p>
          </div>
        </div>
      );
    }
    const readyMedia = mediaState.status === 'ready' ? mediaState.media : null;
    const dataUrl = readyMedia ? mediaDataUrl(readyMedia.mime, readyMedia.base64) : null;
    if (mediaState.status === 'error' || readyMedia === null || dataUrl === null) {
      const message =
        mediaState.status === 'error'
          ? mediaState.error
          : 'The image preview data was invalid.';
      return (
        <div className="file-preview file-preview-image-wrap" data-preview-kind="image">
          <div className="file-viewer-message is-error" role="alert" data-image-error="true">
            <p className="file-viewer-message-title">Could not preview this image</p>
            <p>{message}</p>
            <button type="button" className="button" onClick={retryImage}>
              <RefreshCw size={13} aria-hidden="true" /> Retry
            </button>
          </div>
        </div>
      );
    }
    return (
      <div className="file-preview file-preview-image-wrap" data-preview-kind="image">
        {isSvgFile(loaded) && (
          <div className="file-viewer-notice" role="status" data-svg-warning="true">
            SVG previews render as an image — scripts inside the file do not run.
          </div>
        )}
        <div className="file-preview-scroll file-preview-image-scroll">
          <figure className="file-preview-image-figure">
            <div className="file-preview-image-stage">
              <img
                className="file-preview-image"
                src={dataUrl}
                alt={loaded.name}
                onLoad={handleImageLoad}
                data-image-preview
              />
            </div>
            <figcaption className="file-preview-image-meta mono" data-image-meta>
              {imagePreviewMeta(readyMedia, dimensions)}
            </figcaption>
          </figure>
        </div>
      </div>
    );
  }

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
            {showModeToggle && (
              <div
                className="segmented-control file-viewer-mode"
                role="group"
                aria-label={`File view mode: ${previewKindLabel(previewKind)}`}
                data-file-viewer-mode-group
              >
                <button
                  type="button"
                  className="button button-quiet"
                  aria-pressed={mode === 'preview'}
                  onClick={() => setModeChoice('preview')}
                  data-file-view-mode="preview"
                >
                  Preview
                </button>
                <button
                  type="button"
                  className="button button-quiet"
                  aria-pressed={mode === 'source'}
                  onClick={() => setModeChoice('source')}
                  data-file-view-mode="source"
                >
                  Source
                </button>
              </div>
            )}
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
          ) : file && previewKind !== 'none' && mode === 'preview' ? (
            previewKind === 'markdown' ? (
              renderMarkdownPreview(file)
            ) : previewKind === 'table' ? (
              renderTablePreview(file)
            ) : previewKind === 'html' ? (
              renderHtmlPreview(file)
            ) : (
              renderImagePreview(file)
            )
          ) : file && file.binary ? (
            <div className="file-viewer-message" role="status" data-file-binary="true">
              <p className="file-viewer-message-title">Binary file</p>
              <p>
                This looks like a binary file (image, archive or non-UTF-8 data), so it can’t be
                shown as text.{' '}
                {previewKind === 'image'
                  ? 'Switch to Preview for an image preview, or open it in an external app.'
                  : 'Only read-only text previews are available.'}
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
