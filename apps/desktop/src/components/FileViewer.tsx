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
//  * CSV/TSV → a bounded table (initially 500 rows × 50 columns) from the robust quoted
//    parser in `lib/filePreview.ts`, with sticky headers and a cap notice;
//  * images → fetched through the path-guarded `read_workspace_media` command
//    (8 MiB cap), shown as an `<img>` data URL with size/MIME/dimension meta
//    and a checkerboard backdrop; SVG is rendered as an image, never inline;
//  * HTML → `<iframe sandbox="" srcDoc>` with an empty allow-list (no scripts,
//    same-origin, forms, popups or top navigation) and a visible notice.
//    Reader replaces that frame with bounded text and Find on explicit choice.
//
// T83 extends the same media command to audio (MP3/WAV/M4A/OGG/FLAC, 24 MiB),
// video (MP4/M4V/WebM/MOV, 32 MiB) and PDF (32 MiB). Audio/video render through the
// WebView's native `<audio controls>` / `<video controls>` players on a
// checkerboard stage (playback errors + Retry; metadata duration when the
// WebView reports one). PDFs render in the WebView's built-in viewer via an
// `<iframe src=data:application/pdf;...>`: Chromium's built-in viewer refuses
// to render inside a sandboxed frame (verified), and a `data:` URL has an
// opaque origin so the document never shares the app origin. A visible notice
// says so, with an "Open in default app" fallback. Source stays the unchanged
// T17 view (media files show the binary hint unless the bytes are UTF-8 text).
//
// T83 live refresh: while the viewer is open, visible and focused it polls the
// lightweight `workspace_file_stat` probe (~1.8 s) and compares `size` +
// `mtime_ms` with the rendered snapshot. Markdown/table/HTML previews and the
// Source view auto-refresh in place; media previews (image/audio/video/PDF)
// only mark themselves stale (`File changed — Refresh`) so playback and large
// payloads are never replaced under the user. The toolbar Refresh icon and the
// stale badge re-read on demand; blur/visibility pause polling; closing the
// viewer unregisters everything; a stale fetch guard means a file switch/close
// always wins.
//
// T104 adds a `mermaid` preview kind for `.mmd`/`.mermaid` (UTF-8 text): the
// loaded source renders as a live, lazy, strict-mode Mermaid diagram through
// `MermaidDiagram` (SVG sanitized, friendly error + exact raw-source fallback,
// Dark/Light re-render, live auto-refresh like the other text previews). A
// truncated `.mmd` is never rendered — the loaded prefix is shown as raw
// source with a notice. Markdown previews opt into ```mermaid fences for
// `.md`/`.markdown` only (not `.mdx`, not truncated files); the raw Source
// view is unchanged for both.
//
// T113 adds zoom / pan / fullscreen to the image preview (T59) through
// `ImageZoomViewer` + the pure math in `lib/imageViewer.ts`: toolbar zoom
// out/percentage/in, curated 25–400% steps, Fit and 1:1, Ctrl/⌘ + wheel zoom
// around the pointer, plain-wheel + drag + arrow-key pan only when the image
// overflows the stage, double-click Fit↔1:1, and a fullscreen overlay (Esc /
// backdrop / close button, focus restored to the expand button). Zoom/pan
// state lives here so Preview↔Source keeps it; a file switch, Refresh, Retry
// or media error resets it to Fit (and closes fullscreen). Audio/video/PDF,
// Markdown/table/HTML/Mermaid, Source and T83/T105 live-refresh behavior are
// unchanged; image previews still never auto-replace on a stale badge.
//
// T119 adds client-side sort/filter to the retained CSV/TSV preview. Column
// headers cycle ascending → descending → original order (`aria-sort` on the `th`;
// stable numeric-aware sort with empty/missing cells last); a live
// `Filter rows…` field ANDs whitespace tokens as case-insensitive substrings
// across body cells only, with a `Showing X of Y rows` count, a clear button
// and a `No rows match “…”` state. Filtering runs before sorting. State lives
// in FileViewer so Preview↔Source keeps it; a file switch/close resets it and
// a T83/T105 refresh keeps sort/filter while the table stays valid (a sorted
// column that disappeared clears the sort; malformed/empty snapshots reset).
import { useWindowVisible, watchVisibility, windowVisible } from '../lib/visibility';
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type {
  KeyboardEvent as ReactKeyboardEvent,
  MouseEvent as ReactMouseEvent,
  SyntheticEvent,
} from 'react';
import {
  ArrowDown,
  ArrowLeft,
  ArrowRight,
  ArrowUp,
  Check,
  ChevronDown,
  ChevronsUpDown,
  CircleAlert,
  Copy,
  ExternalLink,
  Film,
  FileText,
  FolderOpen,
  FolderTree,
  Loader2,
  Music2,
  PanelBottomOpen,
  PanelRightOpen,
  RefreshCw,
  Search,
  Workflow,
  WrapText,
  X,
} from 'lucide-react';
import type {
  OpenedDefinition, OpenInEditor, PermissionRequest, WorkspaceFileContent, WorkspaceMedia, workspaceFileLocations,
} from '../contract';
import { readWorkspaceMedia, validNativeTicket, workspaceFileStat } from '../contract';
import { copyFilePath, filePathMenu, filePaths, matchesFileLabel } from '../lib/filePathCopy';
import { visibleWorkspacePath } from '../lib/visiblePath';
import { saveCopyAction } from '../lib/fileCopy';
import { describeError } from '../lib/format';
import {
  AUDIO_PLAYBACK_ERROR,
  EXTENDED_TABLE_COLUMNS,
  EXTENDED_TABLE_ROWS,
  MAX_TABLE_COLUMNS,
  MAX_TABLE_ROWS,
  PDF_VIEWER_NOTICE,
  QUICKTIME_MIME,
  VIDEO_PLAYBACK_ERROR,
  autoRefreshAllowed,
  previewDestination,
  htmlPreviewModel,
  imagePreviewMeta,
  isMediaPreviewKind,
  markdownMermaidAllowed,
  markdownPreviewModel,
  mediaDataUrl,
  mediaPreviewMeta,
  mermaidPreviewModel,
  previewKindForFile,
  previewKindLabel,
  previewToggleVisible,
  quicktimeBlobUrl,
  resolveFileViewMode,
  tablePreviewModel,
  tableShapeLabel,
  type FilePreviewKind,
  type FileViewModeChoice,
  type ImageDimensions,
} from '../lib/filePreview';
import {
  TABLE_FILTER_PLACEHOLDER,
  emptyTableTools,
  nextTableSort,
  reconcileTableTools,
  selectTableRows,
  tableAriaSort,
  tableColumnCount,
  tableNoMatchesLabel,
  tableRowCountLabel,
  tableSortButtonLabel,
  tableSortButtonTitle,
  type TableToolsSnapshot,
  type TableToolsState,
} from '../lib/tableTools';
import {
  FILE_STAT_POLL_MS,
  REFRESHING_LABEL,
  UPDATED_BADGE_MS,
  UPDATED_LABEL,
  compareFileStat,
  filePollAction,
  freshnessBadgeLabel,
  shouldPollFileStat,
  statBaselineFromFile,
  type FileFreshness,
  type FileStatBaseline,
} from '../lib/fileLiveRefresh';
import type { WorkspaceWatchMatch } from '../lib/workspaceWatch';
import {
  formatFileSize,
  viewerLanguageLabel,
} from '../lib/files';
import {
  defaultOpenInEditor,
  EDITOR_NAMES,
  projectEditor,
  editorIdFromMenuId,
  editorMenuId,
  openInButtonLabel,
  openInButtonTitle,
  openInMenuSections,
  terminalMenuHandlers,
  isExternalTerminal,
} from '../lib/openIn';
import { openExternalUrl } from '../lib/tauri';
import { previewLinkCurrent, terminalBrowserDestination } from '../lib/browserTerminalLink';
import { markdownLinkTab } from '../lib/markdownLinkTip';
import { guardedPreviewPath } from '../lib/inlineFile';
import {
  initialImageZoom,
  type ImageZoomState,
} from '../lib/imageViewer';
import { ImageZoomViewer } from './ImageZoomViewer';
import { AudioPlayer } from './AudioPlayer';
import { VideoPlayer } from './VideoPlayer';
import { MarkdownFilePreview } from './MarkdownFilePreview';
import { useReaderOutline } from './ReaderOutline';
import { HtmlReader } from './HtmlReader';
import { readHtml } from '../lib/htmlReader';
import { scrollToMarkdownHeading } from '../lib/markdownHeadings';
import { captureMarkdownPosition, markdownRevision, markdownScrollTop } from '../lib/markdownPosition';
import { MermaidPreview, useMermaidSurface } from './MermaidPreview';
import { currentDrawing } from '../lib/mermaidFind';
import {
  getContextMenuRequest,
  showContextMenu,
  toContextSections,
  type ContextMenuIcon,
} from './ContextMenu';

import { CommandPalette } from './CommandPalette';
import { FileSource, keepSourceSelection, type FileContextActions, type FileSelectionCommand } from './FileSource';
import { indexOffice } from '../lib/officeFind';
import { OfficeReader } from './OfficeReader';
import { useFileOutline, type OutlineJump } from './FileOutline';
import { useFileDefinition } from './FileDefinition';
import { FileFindBar, FileFindButton, useFileFind } from './FileFindBar';
import { useSourceLineJump } from './SourceLineJump';
import { useTableCellMenu } from './TableCellMenu';
import { TableCellAction } from './TableCellAction';
import { TableBody, TableHighlights, tableText } from './TableFind';
import { TablePages, useTablePages } from './TablePages';
import { useFileViewerKeys, useSourceTravel, type ExpandedVideo, type SourceEscape, type VisitSource } from '../lib/fileViewerKeys';
import { sourceLocator, type SourceJumpHistory, type SourceLocator, type SourcePoint } from '../lib/sourceJumpHistory';
import { guardSymbolActivation, keepSymbolFocus, plainSymbolClick } from '../lib/symbolActivation';
import { FileTabsBar, type FileTabControls } from './FileTabsBar';
import type { FilePosition } from '../lib/fileTabs';
import type { FileFindMemory } from '../lib/fileFindMemory';
import { snapshotFile, snapshotLine, type FileSnapshot } from '../lib/fileSnapshot';
import { fileWrapLabel } from '../lib/fileWrap';
import { useRoomBelowReview } from '../lib/workspaceDockOverlay';

type MediaState =
  | { status: 'idle' }
  | { status: 'loading' }
  | { status: 'ready'; media: WorkspaceMedia; playbackUrl: string | null }
  | { status: 'error'; error: string };

interface PreviewLink {
  anchor: HTMLAnchorElement;
  root: HTMLElement;
  target: ReturnType<typeof terminalBrowserDestination>;
  visible: () => boolean;
  keyboard: boolean;
  top: boolean;
  deadline: number;
  chosen: boolean;
}

type LinkNotice = {
  link: PreviewLink;
  stage: 'checking' | 'offer' | 'opening' | 'failed';
};

function isSvgFile(file: WorkspaceFileContent): boolean {
  return (file.extension ?? file.name.split('.').pop() ?? '').toLowerCase() === 'svg';
}

export function FileViewer({
  expectedWorkspace,
  tabs,
  suspended = false,
  initialLine,
  initialColumn,
  initialEndLine,
  initialHeading,
  currentFile,
  sameReadAfterMove,
  outlineSession,
  outlinePermission,
  findLocations,
  onOpenDefinition,
  onOpenPreviewLink,
  onShowInFiles,
  onHeadingHandled,
  position,
  findMemory,
  sourceHistory,
  onVisitSource,
  findCaptureOnly = false,
  onRemember,
  path,
  file,
  loading,
  error,
  editors,
  revealLabel,
  onClose,
  onRetry,
  onKeepSource,
  onKeepBelowReview,
  onSearchReference,
  onRefresh,
  watchEvent,
  initialWatchSeq,
  onOpenInEditor,
  onOpenFileAndProject,
  onReveal,
  onOpenFile,
  fileContext,
  wrapLines = false,
  onWrapLinesChange,
}: {
  tabs?: FileTabControls;
  suspended?: boolean;
  initialLine?: number;
  initialColumn?: number;
  initialEndLine?: number;
  /** One destination from the winning read of a linked Markdown document. */
  initialHeading?: string;
  currentFile?: () => boolean;
  sameReadAfterMove?: () => boolean;
  outlineSession?: string;
  outlinePermission?: PermissionRequest | null;
  findLocations?: typeof workspaceFileLocations;
  onOpenDefinition?: (opened: OpenedDefinition) => void;
  onOpenPreviewLink?: (url: string, current: () => boolean) => Promise<boolean>;
  onShowInFiles?: (path: string, kind: 'file' | 'directory', current: () => boolean) => void;
  onHeadingHandled?: () => void;
  position?: FilePosition;
  findMemory?: FileFindMemory;
  sourceHistory?: SourceJumpHistory;
  onVisitSource?: VisitSource;
  /** An explicit source link is checked against the project, but is not a tab-return read. */
  findCaptureOnly?: boolean;
  onRemember?: (position: FilePosition) => void;
  fileContext?: FileContextActions;
  wrapLines?: boolean;
  onWrapLinesChange?: (enabled: boolean) => void;
  /** Captured by the workbench when it opened this viewer. */
  expectedWorkspace?: string;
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
  onKeepSource?: (source: FileSnapshot) => void;
  onKeepBelowReview?: (source: FileSnapshot) => void;
  onSearchReference?: (anchor: HTMLButtonElement) => void;
  /**
   * T83: re-read the open file in place (auto refresh or the Refresh button).
   * Resolves with the fresh snapshot when this request won the stale guard, or
   * `null` when a newer switch/close superseded it or the read failed.
   * `keep-draft` keeps the older text mounted solely to finish an edit.
   */
  onRefresh: () => Promise<WorkspaceFileContent | 'keep-draft' | null>;
  /**
   * T105: the App-debounced filesystem-watch match for this open path. `seq`
   * only increases; a new value triggers the same T83 policy after a
   * path-guarded stat confirmation. Absent in legacy callers/tests.
   */
  watchEvent?: { seq: number; kind: WorkspaceWatchMatch } | null;
  /** Do not lose changes received while this document’s reader was loading. */
  initialWatchSeq?: number;
  /** Open the loaded file in an editor (`null` = the host's default choice). */
  onOpenInEditor: (path: string, editorId: string | null) => void;
  onOpenFileAndProject?: (file: WorkspaceFileContent, editorId: string) => void;
  /** Reveal the loaded file in Finder / File Explorer / the file manager. */
  onReveal: (path: string) => void;
  /** T59: open a workspace-relative link from a Markdown preview in the viewer. */
  onOpenFile: (path: string, line?: number, heading?: string, endLine?: number, column?: number) => void;
}) {
  const panelRef = useRef<HTMLDivElement>(null);
  const closeRef = useRef<HTMLButtonElement>(null);
  const moreRef = useRef<HTMLButtonElement>(null);
  const menuRevision = useRef(0);
  const [copied, setCopied] = useState(false);
  const displayPath = file?.path ?? path;
  const displayName = file?.name ?? (path.split('/').pop() || path);
  const targetReady = !loading && error === null && displayPath.trim().length > 0;
  const defaultEditorId = defaultOpenInEditor(editors);
  const primaryLabel = openInButtonLabel(editors);
  const primaryTitle = openInButtonTitle(editors);

  // T59 preview state. `auto` follows the default for the current kind; a
  // click on Preview/Source pins an explicit choice for this open file.
  const previewKind: FilePreviewKind = useMemo(() => {
    const kind = previewKindForFile(file);
    if (kind === 'office' && tabs && tabs.tabs.active !== path) return 'none';
    return kind;
  }, [file, path, tabs?.tabs.active]);
  const headingTarget = !initialLine && previewKind === 'markdown' && !!initialHeading;
  const initialMode = initialLine ? 'source' : headingTarget ? 'preview' : position?.mode ?? 'auto';
  const [modeChoice, setModeChoice] = useState<FileViewModeChoice | 'reader'>(initialMode);
  const [line, setLine] = useState(initialLine);
  const [commentOpen, setCommentOpen] = useState(false);
  const mode = commentOpen ? 'source' : headingTarget ? 'preview' :
    resolveFileViewMode(previewKind, modeChoice === 'reader' ? 'auto' : modeChoice);
  const reader = mode === 'preview' && previewKind === 'html' && modeChoice === 'reader';
  const positionMode = reader ? 'reader' : mode;
  const showModeToggle = previewToggleVisible(previewKind);
  const [mediaState, setMediaState] = useState<MediaState>({ status: 'idle' });
  const [mediaAttempt, setMediaAttempt] = useState(0);
  // Bumped on every successful manual/auto refresh so media payloads are
  // re-read even when mtime/size did not change (e.g. a same-metadata rewrite
  // the poll cannot see, or a Refresh with nothing detected).
  const [mediaRefreshKey, setMediaRefreshKey] = useState(0);
  const [dimensions, setDimensions] = useState<ImageDimensions | null>(null);
  const [duration, setDuration] = useState<number | null>(null);
  const [playbackError, setPlaybackError] = useState<string | null>(null);
  const expandedVideo = useRef<ExpandedVideo | null>(null);
  const [pdfLoaded, setPdfLoaded] = useState(false);
  // T113 image viewer state. Kept in FileViewer (not ImageZoomViewer) so the
  // Preview↔Source toggle keeps the zoom/pan; reset on file/refresh/retry.
  const [imageZoom, setImageZoom] = useState<ImageZoomState>(() => initialImageZoom());
  const [fullscreenRequested, setImageFullscreen] = useState(false);
  // T83 live refresh state.
  const [freshness, setFreshness] = useState<FileFreshness | 'unavailable'>('current');
  // Matching stat metadata alone cannot restore the right to save a note
  // against an older snapshot. Require a successful explicit reread.
  const unavailable = freshness === 'unavailable';
  const unavailableRef = useRef(false);
  const [refreshing, setRefreshing] = useState(false);
  const [justUpdated, setJustUpdated] = useState(false);
  // T105: the watch seq this viewer mounted with is never re-applied.
  const watchSeqRef = useRef(initialWatchSeq ?? watchEvent?.seq ?? 0);
  const watchProbeRef = useRef(0);
  const [lookupPoll, setLookupPoll] = useState(0);
  const [checkingPreview, setCheckingPreview] = useState(false);
  // T119 table tools. Sort/filter state lives here (not inside the preview
  // renderer) so Preview↔Source keeps it while the viewer stays mounted. The
  // raw state is reconciled against every parsed snapshot: a different path,
  // malformed/empty content or a vanished sort column resets what no longer
  // applies; a same-path valid refresh keeps sort and filter (validated in
  // lib/tableTools.ts). Rendering always uses the reconciled state, and the
  // effect persists resets so a transient invalid sort can never revive.
  // Additional rows and columns come exclusively from this loaded text.
  // A new read, even for an identical path, starts with the normal limits.
  const tableOwner = useMemo(() => Symbol(), [file, path, previewKind, loading, error,
    expectedWorkspace, tabs?.tabs.workspace, tabs?.tabs.root]);
  const [extendedTable, setExtendedTable] = useState<symbol>();
  const extended = tableOwner === extendedTable;
  const tableModel = useMemo(
    () =>
      file !== null && previewKind === 'table' && !loading && error === null
        ? tablePreviewModel(file.content, file.extension, file.truncated, extended)
        : null,
    [file, previewKind, loading, error, extended],
  );
  const tableColumns = tableModel !== null && !tableModel.malformed
    ? tableColumnCount(tableModel.table)
    : 0;
  const tableToolsSnapshot = useMemo<TableToolsSnapshot>(
    () => ({
      path,
      malformed: tableModel?.malformed ?? false,
      empty: tableModel?.empty ?? true,
      columnCount: tableColumns,
    }),
    [path, tableModel, tableColumns],
  );
  const [tableToolsRaw, setTableToolsRaw] = useState<TableToolsState>(() => emptyTableTools(path));
  const tableTools = reconcileTableTools(tableToolsRaw, tableToolsSnapshot);
  const tableFilterInputRef = useRef<HTMLInputElement>(null);
  const tableViewport = useRef<HTMLDivElement>(null);
  // The renderer and Find must see exactly the same row order. Filtering
  // and sorting a large table need not repeat on every search keystroke.
  const tableView = useMemo(() => {
    if (!tableModel || tableModel.empty || tableModel.malformed) return null;
    const { table } = tableModel;
    return {
      rows: table.rows,
      selection: selectTableRows(table.rows.slice(1), tableTools, tableColumns),
      partial: !!file?.truncated || table.rowsTruncated || table.columnsTruncated,
    };
  }, [tableModel, tableTools, tableColumns, file?.truncated]);
  useEffect(() => {
    if (tableTools !== tableToolsRaw) setTableToolsRaw(tableTools);
  }, [tableTools, tableToolsRaw]);

  const isMediaKind = isMediaPreviewKind(previewKind);
  const wantsMedia =
    isMediaKind && mode === 'preview' && file !== null && !loading && error === null;
  const mediaPath = wantsMedia && file !== null ? file.path : '';
  const autoRefresh = autoRefreshAllowed(previewKind, mode);
  const statBaseline =
    file !== null && !loading && error === null ? statBaselineFromFile(file) : null;
  const baselineKey =
    statBaseline !== null ? `${statBaseline.size}:${statBaseline.mtime_ms ?? 'x'}` : '';
  // T113: identifies the loaded image payload + file; a change (file switch,
  // Refresh bumping mediaRefreshKey, Retry bumping mediaAttempt) resets the
  // zoom/pan to Fit.
  const imageResetKey = `${displayPath}:${mediaRefreshKey}:${mediaAttempt}`;

  // Refs read by async callbacks so the poll interval never needs to restart
  // for a changing callback identity; the baseline is rebased synchronously
  // right after a successful refresh (before React re-renders the prop).
  const activePathRef = useRef(displayPath);
  activePathRef.current = displayPath;
  const refreshHandlerRef = useRef(onRefresh);
  refreshHandlerRef.current = onRefresh;
  const liveRef = useRef<{ baseline: FileStatBaseline | null; autoRefresh: boolean }>({
    baseline: statBaseline,
    autoRefresh,
  });
  liveRef.current = { baseline: statBaseline, autoRefresh };
  const refreshInFlightRef = useRef(false);
  const queuedWatchRef = useRef<number | null>(null);
  const snapshotInvalidRef = useRef(false);
  const [resumedWatch, setResumedWatch] = useState<number | null>(null);
  const justUpdatedTimerRef = useRef<number | null>(null);
  const refreshCurrentRef = useRef<(auto: boolean) => Promise<void>>(async () => undefined);

  // App remounts the active document at a new path or line. Preserve the
  // previous mode for a tab return. No inactive file remains mounted.
  useEffect(() => {
    setModeChoice(initialMode);
    setLine(initialLine);
    snapshotInvalidRef.current = false;
    unavailableRef.current = false;
    setFreshness('current');
    setJustUpdated(false);
    setRefreshing(false);
    setCheckingPreview(false);
    setMediaRefreshKey(0);
    setImageZoom(initialImageZoom());
    setImageFullscreen(false);
  }, [path]);

  // T113 reset policy: a fresh image payload (file switch, Refresh, Retry)
  // starts at Fit with no pan. Preview↔Source does not change this key, so the
  // zoom state survives a Source round-trip while the viewer stays mounted.
  useEffect(() => {
    setImageZoom(initialImageZoom());
  }, [imageResetKey]);

  // A media error drops the image; reset the view so a later Retry starts at
  // Fit instead of reviving a pan/zoom from the failed preview. While the
  // image is not ready, the fullscreen overlay cannot stay up either (the
  // T83 refresh path briefly enters `loading`).
  useEffect(() => {
    if (mediaState.status === 'error') {
      setImageZoom(initialImageZoom());
      setImageFullscreen(false);
    }
  }, [mediaState.status]);

  // A file-level error or retry (for example a manual Refresh whose file read
  // failed, then Retry) also starts the recovered image at Fit instead of
  // reviving the old zoom/pan from before the failure.
  useEffect(() => {
    if (loading || error !== null) {
      setImageZoom(initialImageZoom());
      setImageFullscreen(false);
    }
  }, [loading, error]);

  useEffect(() => {
    if (!wantsMedia || mediaState.status !== 'ready') setImageFullscreen(false);
  }, [wantsMedia, mediaState.status]);

  // Clear the `Updated just now` timer when the viewer closes.
  useEffect(
    () => () => {
      if (justUpdatedTimerRef.current !== null) {
        window.clearTimeout(justUpdatedTimerRef.current);
        justUpdatedTimerRef.current = null;
      }
    },
    [],
  );

  useEffect(() => {
    if (mediaPath.length === 0) {
      setMediaState((current) => (current.status === 'idle' ? current : { status: 'idle' }));
      setDimensions(null);
      setDuration(null);
      setPlaybackError(null);
      setPdfLoaded(false);
      return undefined;
    }
    let cancelled = false;
    let blobUrl: string | null = null;
    setMediaState({ status: 'loading' });
    setDimensions(null);
    setDuration(null);
    setPlaybackError(null);
    setPdfLoaded(false);
    (expectedWorkspace === undefined ? readWorkspaceMedia(mediaPath) : readWorkspaceMedia(mediaPath, expectedWorkspace))
      .then((media) => {
        if (cancelled) return;
        if (/\.m4v$/i.test(mediaPath) && (media.mime !== 'video/mp4' || media.path !== mediaPath ||
            media.name !== mediaPath.split('/').at(-1))) {
          throw new Error('This M4V file could not be verified as MP4 video.');
        }
        // Chromium refuses `data:video/quicktime` by content type but plays
        // the same MOV bytes from an object URL; every other type stays on
        // the opaque data: URL. The blob URL is revoked below.
        if (media.mime === QUICKTIME_MIME) blobUrl = quicktimeBlobUrl(media.base64);
        setMediaState({ status: 'ready', media, playbackUrl: blobUrl });
      })
      .catch((reason: unknown) => {
        if (!cancelled) {
          setMediaState({ status: 'error', error: describeError(reason) });
        }
      });
    return () => {
      cancelled = true;
      if (blobUrl !== null) {
        URL.revokeObjectURL(blobUrl);
        blobUrl = null;
      }
    };
  }, [mediaPath, mediaRefreshKey, mediaAttempt, expectedWorkspace]);

  useLayoutEffect(() => {
    if (suspended || panelRef.current?.querySelector('[data-jump]')) return;
    const tab = panelRef.current?.querySelector<HTMLElement>('.file-tabs [aria-selected=true]');
    (tab ?? closeRef.current)?.focus({ preventScroll: true });
  }, [path, initialLine]);

  const restored = useRef(false);
  const ready = targetReady && file !== null;
  const previewReady = ready && mode === 'preview' && !suspended &&
    !refreshing && !checkingPreview && freshness === 'current' && file.path === path &&
    (!tabs || tabs.tabs.active === path);
  const sourceReady = ready && !refreshing && !checkingPreview && freshness === 'current' &&
    file.path === path && tabs?.tabs.active === path && tabs.tabs.paths.includes(path) &&
    (expectedWorkspace === undefined || tabs.tabs.workspace === expectedWorkspace);
  const copyReady = sourceReady && !suspended;
  const paths = useMemo(() => copyReady && file && matchesFileLabel(file)
    ? filePaths(tabs?.tabs.workspace, file.path) : null,
  [copyReady, file, positionMode, tabs?.tabs.workspace, tabs?.tabs.root, watchEvent?.seq]);
  const copySource = useRef(paths);
  const snapshotReady = mode === 'source' && !!paths && !!onKeepSource;
  const snapshot = useMemo(() => snapshotReady && file ? snapshotFile(file, previewKind) : null,
    [snapshotReady, file, previewKind]);
  const reviewRoom = useRoomBelowReview(!!snapshot && !!onKeepBelowReview);
  const captureLocation = useRef<() => SourcePoint | undefined>(null);

  function keepButton(keep?: (source: FileSnapshot) => void, below = false) {
    if (!snapshot || !keep) return null;
    return <button type="button" className={below ? 'icon-button file-keep-review' : 'icon-button file-keep-source'}
      aria-label={below ? 'Keep source below Review' : 'Keep source beside chat'}
      title={below ? 'Keep this read-only snapshot below Review' : 'Keep this read-only snapshot beside chat'}
      disabled={viewerInert || commentOpen || !!request || !!outline.panel || !!definition.panel}
      onMouseDown={keepSourceSelection}
      onClick={event => {
        const panel = panelRef.current;
        if (!panel || !windowVisible() || event.defaultPrevented || event.ctrlKey || event.metaKey ||
            event.altKey || event.shiftKey || !panel.contains(event.currentTarget) ||
            panel.closest('[hidden], [inert]') || getContextMenuRequest() || !copyCurrent() ||
            panel.querySelector('[data-source-editor], .file-outline') ||
            !panel.querySelector('.file-viewer-code')) return;
        const location = captureLocation.current?.();
        if (location) keep({ file: snapshot, ...location });
        else {
          const line = snapshotLine(panel);
          if (line !== null) keep({ file: snapshot, line });
        }
      }}>
      {below ? <PanelBottomOpen size={14} aria-hidden="true" /> : <PanelRightOpen size={14} aria-hidden="true" />}
    </button>;
  }
  useLayoutEffect(() => {
    copySource.current = paths;
    setCopied(false);
  }, [paths]);
  useEffect(() => {
    if (!copied) return;
    const timer = window.setTimeout(() => setCopied(false), 1600);
    return () => window.clearTimeout(timer);
  }, [copied]);
  function copyCurrent() {
    return !!paths && paths === copySource.current && !refreshInFlightRef.current &&
      activePathRef.current === path && (currentFile?.() ?? true);
  }
  const markdownFind = previewReady && previewKind === 'markdown' && !!file.content;
  const readerFile = reader && ready && file.path === path && (!tabs || (tabs.tabs.active === path &&
    tabs.tabs.paths.includes(path) && (expectedWorkspace === undefined || tabs.tabs.workspace === expectedWorkspace)))
    ? file : null;
  const article = useMemo(() => readerFile && readHtml(readerFile.content, readerFile.truncated), [readerFile]);
  const readerFind = previewReady && !!article?.blocks.length;
  const stage = useMermaidSurface(ready && mode === 'preview' && previewKind === 'mermaid' &&
    file.path === path && !file.truncated ? file : null);
  const diagram = previewReady && (!tabs || sourceReady) ? stage.drawing : null;
  const office = previewReady && previewKind === 'office' ? file.office : null;
  const officeIndex = useMemo(() => office ? indexOffice(office) : null, [office]);
  const tableFind = previewReady && !file.binary ? tableView : null;
  const visible = useWindowVisible();
  const sourceTab = sourceReady && !suspended && visible && mode === 'source' && findMemory?.owns(tabs.tabs);
  // Reordering an unrelated tab must not recreate the live search.
  const findSource = useMemo(() => sourceTab ? findMemory?.source(file, tabs.tabs, findCaptureOnly) : undefined,
    [findMemory, file, findCaptureOnly, sourceTab]);
  useLayoutEffect(() => {
    if (!findMemory) return;
    if (!visible || suspended) findMemory.clear();
    else if (!loading && !findSource) findMemory.forget(path);
  }, [findMemory, path, findSource, loading, suspended, visible]);
  const currentSource = () => !suspended && !refreshInFlightRef.current && !getContextMenuRequest() &&
    activePathRef.current === path && file?.path === path && (!tabs || sourceReady) && (currentFile?.() ?? true);
  const find = useFileFind(
    ready && (officeIndex || tableFind || diagram || (!file.binary && (mode === 'source' || markdownFind || readerFind))) ? file : null,
    tabs, markdownFind ? currentMarkdown : readerFind ? currentReader : diagram ? currentDiagram :
      officeIndex ? currentOffice : tableFind ? currentTable : undefined,
    officeIndex, tableFind, diagram,
    currentSource, findSource,
  );
  const pages = useTablePages(tableView, tableColumns, find.tableMatch);
  const readingMarkdown = mode === 'preview' && previewKind === 'markdown';
  const rememberReading = readingMarkdown && copyReady && visible && paths && !findCaptureOnly && findMemory?.owns(tabs.tabs);
  const readingRevision = useMemo(() => rememberReading && file ? markdownRevision(file) : undefined,
    [rememberReading, file]);
  useLayoutEffect(() => {
    if (!ready || !onRemember) return;
    const scroll = panelRef.current?.querySelector<HTMLElement>('.file-viewer-code-wrap, .file-preview-scroll');
    if (!restored.current && !initialLine && !headingTarget && position && scroll && position.mode === positionMode) {
      const top = readingMarkdown ? markdownScrollTop(scroll, readingRevision, position.markdown) : position.top;
      if (top !== undefined) {
        scroll.scrollTop = top;
        scroll.scrollLeft = position.left;
      }
    }
    restored.current = true;
    return () => {
      if (!scroll) return;
      const place = readingRevision && captureMarkdownPosition(scroll, readingRevision);
      onRemember({ mode: positionMode, top: scroll.scrollTop, left: scroll.scrollLeft, markdown: place });
    };
  }, [ready, positionMode, path, readingRevision]);

  function currentMarkdown() { return currentPreview('markdown'); }
  function currentReader() { return readerFind ? currentPreview('html') : null; }
  function currentDiagram() {
    const region = currentPreview('mermaid');
    return region && diagram && diagram.root.parentElement === region && currentDrawing(diagram) ? region : null;
  }
  function currentOffice() { return currentPreview('office'); }
  function currentTable() { return currentPreview('table'); }
  function currentPreview(kind: 'markdown' | 'office' | 'table' | 'html' | 'mermaid') {
    if (!previewReady || previewKind !== kind || refreshInFlightRef.current || activePathRef.current !== path ||
        getContextMenuRequest() || (currentFile && !currentFile())) return null;
    const region = panelRef.current?.querySelector<HTMLElement>(
      kind === 'table' ? '.file-preview-table-wrap' : kind === 'html' ? '[data-html-reader]' : '[data-' + kind + '-preview]',
    );
    return region?.isConnected && !region.closest('[hidden], [inert]') ? region : null;
  }

  // Keep recovery inside the modal. A shell denial alone never opens a
  // page, and notices expire with this exact read, even at the same path.
  const linkNotice = useRef<HTMLDivElement>(null);
  const linkAction = useRef<HTMLButtonElement>(null);
  const pendingLink = useRef<PreviewLink | null>(null);
  const [notice, setNotice] = useState<LinkNotice | null>(null);
  const request = notice?.link;
  function linkCurrent(link: PreviewLink) {
    const focus = document.activeElement;
    return pendingLink.current === link && performance.now() < link.deadline &&
      (focus === link.anchor || !!linkNotice.current?.contains(focus)) &&
      link.visible() && currentMarkdown() === link.root;
  }
  function clearLink(link: PreviewLink, restore = false) {
    if (pendingLink.current !== link) return;
    pendingLink.current = null;
    if (restore && linkNotice.current?.contains(document.activeElement) && link.visible() &&
        currentMarkdown() === link.root) link.anchor.focus({ preventScroll: true });
    setNotice(null);
  }
  useLayoutEffect(() => {
    setNotice(null);
    return () => { pendingLink.current = null; };
  }, [expectedWorkspace, path, file, previewReady, mode, watchEvent?.seq, mediaRefreshKey]);
  useLayoutEffect(() => {
    if (!request) return;
    const check = () => { if (!linkCurrent(request)) clearLink(request); };
    const cancel = () => clearLink(request);
    const timer = window.setTimeout(() => clearLink(request, true), Math.max(0, request.deadline - performance.now()));
    window.addEventListener('blur', cancel);
    document.addEventListener('visibilitychange', cancel);
    document.addEventListener('selectionchange', check);
    document.addEventListener('focusin', check);
    document.addEventListener('scroll', check, true);
    return () => {
      window.clearTimeout(timer);
      window.removeEventListener('blur', cancel);
      document.removeEventListener('visibilitychange', cancel);
      document.removeEventListener('selectionchange', check);
      document.removeEventListener('focusin', check);
      document.removeEventListener('scroll', check, true);
    };
  }, [request]);
  useLayoutEffect(() => {
    if (!request) return;
    if (!linkCurrent(request)) clearLink(request);
    else if (request.keyboard && notice?.stage === 'offer' && document.activeElement === request.anchor) {
      linkAction.current?.focus({ preventScroll: true });
    }
  });

  async function followPreviewLink(root: HTMLElement, anchor: HTMLAnchorElement, raw: string, keyboard: boolean) {
    if (pendingLink.current?.anchor === anchor || pendingLink.current?.chosen) return;
    const visible = previewLinkCurrent(root, anchor);
    if (!visible()) return;
    anchor.focus({ preventScroll: true });
    if (document.activeElement !== anchor) return;
    const bounds = (root.closest('.file-preview-scroll') ?? root).getBoundingClientRect();
    const link: PreviewLink = {
      root, anchor, visible, keyboard, chosen: false,
      target: onOpenPreviewLink && !file?.truncated && anchor.getAttribute('href') === raw
        ? terminalBrowserDestination(raw) : null,
      deadline: performance.now() + 10_000,
      top: anchor.getBoundingClientRect().top > bounds.top + bounds.height / 2,
    };
    pendingLink.current = link;
    setNotice({ link, stage: 'checking' });
    try {
      await openExternalUrl(raw);
      clearLink(link);
    } catch {
      if (!linkCurrent(link)) return clearLink(link);
      setNotice({ link, stage: link.target ? 'offer' : 'failed' });
    }
  }
  async function approveLink(link: PreviewLink) {
    if (link.chosen || !link.target || !onOpenPreviewLink) return;
    if (!linkCurrent(link) || terminalBrowserDestination(link.anchor.getAttribute('href') ?? '')?.url !== link.target.url) {
      clearLink(link);
      return;
    }
    link.chosen = true;
    setNotice({ link, stage: 'opening' });
    const opened = await onOpenPreviewLink(link.target.url, () => linkCurrent(link)).catch(() => false);
    if (opened || !linkCurrent(link)) clearLink(link);
    else {
      if (linkNotice.current?.contains(document.activeElement)) link.anchor.focus({ preventScroll: true });
      setNotice({ link, stage: 'failed' });
    }
  }

  // Seek after restoring the tab's saved position. Only this read may use
  // the fragment, even on a missing heading, failed render or interruption.
  useLayoutEffect(() => {
    if (!initialHeading || loading) return;
    const root = currentMarkdown();
    if (root && headingTarget) {
      setModeChoice('preview');
      scrollToMarkdownHeading(root, initialHeading);
    }
    onHeadingHandled?.();
  }, [initialHeading, loading]);

  // T83 stat poll: only while the snapshot is loaded, the viewer is mounted,
  // the document is visible and the window has focus. Blur/visibility changes
  // stop the timer; focus starts it again with an immediate check.
  useEffect(() => {
    if (unavailable) return;
    if (baselineKey.length === 0 || displayPath.trim().length === 0) {
      setFreshness((current) => (current === 'current' ? current : 'current'));
      return undefined;
    }
    let disposed = false;
    let timer: number | null = null;
    let polling = false;
    const stop = () => {
      if (timer !== null) {
        window.clearInterval(timer);
        timer = null;
      }
    };
    const poll = async () => {
      if (disposed || polling || refreshInFlightRef.current) return;
      if (!windowVisible() || !shouldPollFileStat(document.visibilityState, document.hasFocus())) return;
      const baseline = liveRef.current.baseline;
      if (baseline === null) return;
      const target = activePathRef.current;
      if (target.trim().length === 0) return;
      // Keep a slow volume from accumulating interval probes. A watch
      // event that arrives while this one is pending supersedes its result.
      polling = true;
      const watch = watchProbeRef.current;
      let stat: Awaited<ReturnType<typeof workspaceFileStat>> | null = null;
      try {
        stat = await (expectedWorkspace === undefined ? workspaceFileStat(target) : workspaceFileStat(target, expectedWorkspace));
      } catch {
        // A poll failure is quiet: a transient stat error must never replace
        // the preview. Manual Refresh / Retry surfaces real errors.
        return;
      } finally {
        polling = false;
      }
      if (disposed || !windowVisible() || unavailableRef.current || watch !== watchProbeRef.current ||
          activePathRef.current !== target || refreshInFlightRef.current) return;
      // Defensive: a malformed/empty response is treated like a failed poll.
      if (stat === null || typeof stat !== 'object' || typeof stat.exists !== 'boolean') {
        return;
      }
      const latest = liveRef.current.baseline;
      if (latest === null) return;
      // A matching timestamp cannot prove that a removed file came back
      // unchanged, or that a watched media replacement is the old payload.
      const reading = snapshotInvalidRef.current && stat.exists ? 'changed' : compareFileStat(latest, stat);
      const action = filePollAction(reading, liveRef.current.autoRefresh);
      if (action === 'none') {
        setFreshness((current) => (current === 'current' ? current : 'current'));
        return;
      }
      // A quick automatic reread can settle in the same render as the
      // changed stat. Preserve that transition for the retiring lookup.
      if (panelRef.current?.querySelector('.file-outline')) setLookupPoll(value => value + 1);
      snapshotInvalidRef.current = true;
      setFreshness(reading);
      if (action === 'auto-refresh') {
        void refreshCurrentRef.current(true);
      }
    };
    const start = () => {
      if (disposed || timer !== null) return;
      if (!windowVisible() || !shouldPollFileStat(document.visibilityState, document.hasFocus())) return;
      void poll();
      timer = window.setInterval(() => {
        void poll();
      }, FILE_STAT_POLL_MS);
    };
    const onFocus = () => start();
    const onBlur = () => stop();
    const onVisibility = () => {
      if (windowVisible()) start();
      else stop();
    };
    window.addEventListener('focus', onFocus);
    window.addEventListener('blur', onBlur);
    const unwatch = watchVisibility(onVisibility);
    start();
    return () => {
      disposed = true;
      stop();
      window.removeEventListener('focus', onFocus);
      window.removeEventListener('blur', onBlur);
      unwatch();
    };
  }, [baselineKey, displayPath, expectedWorkspace, unavailable]);

  function markJustUpdated() {
    setJustUpdated(true);
    if (justUpdatedTimerRef.current !== null) {
      window.clearTimeout(justUpdatedTimerRef.current);
    }
    justUpdatedTimerRef.current = window.setTimeout(() => {
      justUpdatedTimerRef.current = null;
      setJustUpdated(false);
    }, UPDATED_BADGE_MS);
  }

  /**
   * Re-read the loaded file through the parent. `auto` is the quiet poll
   * refresh (no spinner); the manual/toolbar path shows `Refreshing…`. A stale
   * request (file switched or viewer closed while reading) is ignored.
   */
  async function refreshCurrent(auto: boolean) {
    if (refreshInFlightRef.current || (auto && unavailableRef.current)) return;
    let resume = false;
    const pathNow = activePathRef.current;
    if (pathNow.trim().length === 0) return;
    refreshInFlightRef.current = true;
    if (!auto) {
      // A stat requested before this click may still be in flight, even
      // when the parent has already cancelled the viewer debounce.
      watchProbeRef.current++;
      setCheckingPreview(false);
      setRefreshing(true);
    }
    try {
      let next: Awaited<ReturnType<typeof onRefresh>> = null;
      try {
        next = await refreshHandlerRef.current();
      } catch {
        next = null;
      }
      if (activePathRef.current !== pathNow) return;
      if (next === 'keep-draft') {
        unavailableRef.current = true;
        watchProbeRef.current++;
        setCheckingPreview(false);
        setFreshness('unavailable');
        return;
      }
      if (next !== null) {
        unavailableRef.current = false;
        snapshotInvalidRef.current = false;
        liveRef.current = {
          baseline: statBaselineFromFile(next),
          autoRefresh: liveRef.current.autoRefresh,
        };
        setMediaRefreshKey((value) => value + 1);
        setFreshness('current');
        if (queuedWatchRef.current === null) markJustUpdated();
        else resume = true;
      } else if (!panelRef.current?.querySelector('[data-source-editor]')) {
        // With no remaining draft the parent's error view owns Retry.
        unavailableRef.current = false;
        setFreshness('current');
      }
    } finally {
      refreshInFlightRef.current = false;
      if (activePathRef.current === pathNow) {
        setRefreshing(false);
        const queued = queuedWatchRef.current;
        queuedWatchRef.current = null;
        if (queued !== null) {
          if (resume) setResumedWatch(queued);
          else {
            // Retry / keep-draft owns the next read after a failed request.
            watchSeqRef.current = queued;
            setCheckingPreview(false);
          }
        }
      }
    }
  }
  refreshCurrentRef.current = refreshCurrent;

  // Both reload buttons disable as soon as the read starts. Let a primary
  // click leave focus on the source or comment rather than dropping its
  // caret on the document body. Keyboard activation keeps its own focus.
  function keepSourceFocus(event: ReactMouseEvent<HTMLButtonElement>) {
    const active = document.activeElement;
    if (mode === 'source' && event.button === 0 && active instanceof HTMLElement &&
        panelRef.current?.contains(active) && active.closest('.file-viewer-code, [data-source-editor] textarea')) {
      event.preventDefault();
    }
  }

  // T105: filesystem-watch refresh. App already debounced the burst and matched
  // this open path; confirm against disk with the same path-guarded stat probe
  // the T83 poll uses (macOS FSEvents rename/modify hints are imprecise), then
  // apply the same policy as the poll: text/Markdown/HTML/Source re-read in
  // place, media only marks itself stale (`File changed — Refresh`), and a
  // missing file marks `File removed — Refresh` instead of auto-refreshing
  // into an error. The T83 1.8 s poll remains as reconciliation.
  useEffect(() => {
    const watch = watchEvent;
    if (!watch || watch.seq === watchSeqRef.current) return undefined;
    if (unavailableRef.current) {
      watchSeqRef.current = watch.seq;
      return;
    }
    const target = activePathRef.current;
    if (target.trim().length === 0) return undefined;
    const seq = ++watchProbeRef.current;
    let cancelled = false;
    if (previewKind === 'markdown' || previewKind === 'html' || previewKind === 'mermaid' ||
        fileContext?.comments) setCheckingPreview(true);
    // A later write can preserve both size and mtime. Keep its newest hint
    // until the current snapshot lands, then stat once against the new view.
    // Effect cleanup also retires it on close or a change of owner.
    if (refreshInFlightRef.current) {
      queuedWatchRef.current = watch.seq;
      return () => {
        if (queuedWatchRef.current === watch.seq) queuedWatchRef.current = null;
      };
    }
    watchSeqRef.current = watch.seq;
    const apply = (reading: FileFreshness) => {
      if (cancelled || unavailableRef.current || seq !== watchProbeRef.current || activePathRef.current !== target) return;
      snapshotInvalidRef.current = true;
      if (reading === 'removed') {
        setFreshness('removed');
        return;
      }
      if (liveRef.current.autoRefresh) {
        void refreshCurrentRef.current(true);
      } else {
        setFreshness('changed');
      }
    };
    (expectedWorkspace === undefined ? workspaceFileStat(target) : workspaceFileStat(target, expectedWorkspace))
      .then((stat) => {
        if (cancelled || seq !== watchProbeRef.current || activePathRef.current !== target) return;
        if (stat === null || typeof stat !== 'object' || typeof stat.exists !== 'boolean') {
          apply(watch.kind === 'removed' ? 'removed' : 'changed');
          return;
        }
        apply(stat.exists ? 'changed' : 'removed');
      })
      .catch(() => {
        // Stat failed: fall back to the coarse watcher hint.
        apply(watch.kind === 'removed' ? 'removed' : 'changed');
      })
      .finally(() => {
        if (!cancelled && seq === watchProbeRef.current) setCheckingPreview(false);
      });
    return () => {
      cancelled = true;
    };
  }, [watchEvent, expectedWorkspace, resumedWatch]);

  // The viewer is modal. Offer its own single-command palette, keeping the
  // global palette, session picker and workspace search out of this scope.
  const [command, setCommand] = useState<FileSelectionCommand | null>(null);
  const viewerInert = suspended || !!command;
  // Changing reads or owners can leave the same DOM and text in place.
  const previewOwner = useMemo(() => ({}), [file, path, positionMode, mediaRefreshKey, watchEvent?.seq,
    previewReady, sourceReady, viewerInert, expectedWorkspace, tabs?.tabs.workspace, tabs?.tabs.root]);
  const selectionReady = !viewerInert && (!tabs || sourceReady);
  const cellMenu = useTableCellMenu({
    viewport: tableViewport, view: tableFind, match: pages.active, offset: pages.page.offset, file,
    indices: pages.indices, columns: tableColumns, selectionOwner: previewOwner,
    source: currentFile && selectionReady ? paths : null, current: copyCurrent, selection: bodySelection,
  });
  // Fullscreen is a document-level portal. Drop it in the same render
  // that yields the viewer to another dialog, then retire the request.
  const imageFullscreen = fullscreenRequested && !viewerInert;
  useLayoutEffect(() => {
    if (viewerInert) setImageFullscreen(false);
  }, [viewerInert]);
  const pending = useRef<FileSelectionCommand | null>(null);
  const restore = useRef<FileSelectionCommand | null>(null);
  function available(request: FileSelectionCommand) {
    return ready && file === request.file && mode === 'source' && file.path === path &&
      (!tabs || tabs.tabs.active === path) && !suspended && !refreshing && !checkingPreview &&
      !refreshInFlightRef.current && freshness === 'current' && !getContextMenuRequest() &&
      !!fileContext?.commands && request.current();
  }
  function openCommands(request: FileSelectionCommand) {
    if (pending.current || !available(request)) return;
    pending.current = request;
    setCommand(request);
  }
  function finishCommands(add: boolean) {
    if (!command || pending.current !== command) return;
    pending.current = null;
    restore.current = command;
    setCommand(null);
    if (add && available(command)) command.add();
  }
  useLayoutEffect(() => {
    if (command) {
      if (!available(command)) finishCommands(false);
      return;
    }
    const previous = restore.current;
    restore.current = null;
    if (!previous || suspended || !panelRef.current?.contains(previous.origin) || getContextMenuRequest()) return;
    if (document.activeElement === document.body) previous.origin.focus({ preventScroll: true });
    if (document.activeElement === previous.origin && available(previous)) previous.restoreSelection?.();
  });
  useEffect(() => {
    if (!command || suspended) return;
    function toggle(event: KeyboardEvent) {
      if (event.defaultPrevented || event.isComposing || event.keyCode === 229 ||
          getContextMenuRequest() || !fileContext?.commands?.matches(event)) return;
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat) finishCommands(false);
    }
    window.addEventListener('keydown', toggle, true);
    return () => window.removeEventListener('keydown', toggle, true);
  });

  // A tab activation without a requested point is not a jump. Only the
  // first read may claim the original link, never an automatic replacement.
  const sourceIdentity = useMemo(() => ({}), [sourceHistory, file, expectedWorkspace, findCaptureOnly]);
  const firstSource = useRef<object | null>(null);
  const [confirmed, setConfirmed] = useState<{ owner: object; read: SourceLocator }>();
  useLayoutEffect(() => {
    setConfirmed(undefined);
    if (!sourceHistory || !file || !expectedWorkspace || !tabs || file.path !== path) return;
    firstSource.current ??= sourceIdentity;
    let retired = false;
    void sourceLocator(expectedWorkspace, file, findCaptureOnly).then(read => {
      if (retired || !read || !currentFile?.() || !windowVisible()) return;
      if (firstSource.current === sourceIdentity && initialLine &&
          panelRef.current?.querySelector('[data-jump][data-line="' + initialLine + '"]')) {
        sourceHistory.record(tabs.tabs, read, { line: initialLine, column: initialColumn, endLine: initialEndLine });
      }
      setConfirmed({ owner: sourceIdentity, read });
    });
    return () => { retired = true; };
  }, [sourceIdentity]);
  const confirmedRead = confirmed?.owner === sourceIdentity ? confirmed.read : undefined;
  function rememberJump(point: SourcePoint) {
    if (sourceReady && confirmedRead && currentFile?.()) sourceHistory?.record(tabs.tabs, confirmedRead, point);
  }

  const [symbolJump, setSymbolJump] = useState<OutlineJump>();
  // FileSource consumes the jump in its layout effect. Never replay it
  // when toggling back to Source, refreshing or reopening the tab.
  useLayoutEffect(() => { if (symbolJump) setSymbolJump(undefined); }, [symbolJump]);
  const lineJump = useSourceLineJump({
    panel: panelRef, owner: previewOwner, find,
    file: ready && !file.binary && mode === 'source' ? file : null,
    blocked: viewerInert || commentOpen || !!request || refreshing || checkingPreview ||
      freshness !== 'current' || (!!tabs && !sourceReady),
    current: () => {
      const panel = panelRef.current;
      return !!panel?.isConnected && currentSource() && windowVisible() && !unavailableRef.current &&
        !panel.closest('[inert], [hidden], [aria-hidden="true"]') &&
        !panel.querySelector('[data-source-editor], .file-outline') &&
        !Array.from(document.querySelectorAll('dialog[open], [aria-modal="true"]')).some(d => !d.contains(panel));
    },
    jump: destination => {
      rememberJump(confirmedRead?.(destination) ? destination : { line: destination.line });
      setLine(undefined);
      setSymbolJump(destination);
    },
  });
  const lookupBusy = commentOpen || !!command || find.open || lineJump.editing || !!request || headingTarget;
  const lookupCurrent = () => !refreshInFlightRef.current && activePathRef.current === path && !!currentFile?.();
  const outline = useFileOutline({
    file: sourceReady && currentFile ? file : null, kind: previewKind,
    workspace: expectedWorkspace, session: outlineSession, watch: watchEvent?.seq,
    permission: outlinePermission,
    suspended: suspended || lookupBusy,
    current: lookupCurrent,
    onJump: (jump) => {
      rememberJump(jump);
      setLine(undefined);
      setModeChoice('source');
      setSymbolJump(jump);
    },
  });

  const definition = useFileDefinition({
    owner: onOpenDefinition && mode === 'source' && !lookupBusy ? outline.owner : null,
    viewer: panelRef, permission: outlinePermission, current: lookupCurrent, suspended, findLocations,
    onOpen: (opened, origin) => {
      if (!lookupCurrent() || !file || panelRef.current?.querySelector('[data-source-editor]')) return;
      rememberJump(origin);
      if (opened.file.path === path) {
        rememberJump(opened);
        setSymbolJump({ file, line: opened.line, column: opened.column, current: lookupCurrent, clearSelection: true });
      } else {
        findMemory?.markDefinitionTarget(opened.file);
        onOpenDefinition?.(opened);
      }
    },
  });

  const travel = useSourceTravel({
    panel: panelRef, files: tabs?.tabs, history: sourceHistory, read: confirmedRead, visit: onVisitSource,
    blocked: !sourceReady || !visible || viewerInert || lookupBusy || mode !== 'source' ||
      !!outline.panel || !!definition.panel || !!fileContext?.comments?.draft,
    current: () => currentSource() && windowVisible() && !panelRef.current?.querySelector('[data-source-editor]'),
  });
  function locationButton(direction: -1 | 1) {
    const back = direction === -1;
    const target = back ? travel.previous : travel.next;
    const title = back ? 'Previous source location' : 'Next source location';
    const busy = travel.pending?.direction === direction;
    const Icon = busy ? Loader2 : back ? ArrowLeft : ArrowRight;
    return (
      <button type="button" className="icon-button" title={title} aria-label={title}
        disabled={travel.blocked || !target} aria-disabled={!!travel.pending || undefined} aria-busy={busy || undefined}
        onKeyDown={guardSymbolActivation}
        onMouseDown={event => {
          // WebKit blurs even the focused button before click. A busy
          // press must not cancel the guard and start a second read.
          if (travel.pending) event.preventDefault();
          else keepSymbolFocus(event);
        }}
        onClick={event => { if (!travel.pending && plainSymbolClick(event)) travel.start(direction, event.currentTarget); }}>
        <Icon size={14} aria-hidden="true" className={busy ? 'spin' : undefined} />
      </button>
    );
  }

  const readerOutline = useReaderOutline({
    file: ready && mode === 'preview' && !!file.content && !file.truncated &&
      (previewKind === 'markdown' || !!article?.blocks.length) ? file : null,
    current: reader ? currentReader : currentMarkdown,
    watch: watchEvent?.seq,
    scope: JSON.stringify([expectedWorkspace, tabs?.tabs.workspace, tabs?.tabs.root, outlineSession]),
    finding: find.open,
    match: find.open ? find.markdown : null,
    blocked: viewerInert || !previewReady || (!!tabs && !sourceReady) || headingTarget ||
      !!request || !!definition.panel || !!outline.panel,
  });

  const sourceEscape = useRef<SourceEscape>(null);
  const focusCursor = useRef<() => boolean>(null);
  const focusSource = sourceReady && mode === 'source' && !file.binary && fileContext &&
    !viewerInert && !lookupBusy && !outline.panel && !definition.panel ? () => {
      // WebKit collapses a native source selection when a gutter button
      // takes focus. Restore its original direction only on a successful move.
      const restore = bodySelection('.file-viewer-code');
      if (focusCursor.current?.()) restore?.();
    } : undefined;
  useFileViewerKeys({
    tabs, suspended: viewerInert, onClose, panel: panelRef, expandedVideo, sourceEscape,
    cancelSourceStep: travel.cancel,
    lookup: outlineSession && currentFile && tabs?.tabs.workspace === expectedWorkspace ? {
      session: outlineSession, open: !!outline.panel || !!definition.panel,
      watch: watchEvent?.seq, poll: lookupPoll, current: () => windowVisible() && currentFile(),
    } : undefined,
    handleFind: event => {
      if (lineJump.handleKey(event)) return true;
      if (definition.handleKey(event) || outline.escape(event) || readerOutline.escape(event)) return true;
      if (event.key === 'Escape' && event.target instanceof HTMLElement &&
          event.target.hasAttribute('data-table-cell-copy') && event.target === document.activeElement &&
          currentTable()?.contains(event.target)) {
        event.preventDefault();
        event.stopPropagation();
        if (!event.repeat) tableViewport.current?.focus({ preventScroll: true });
        return true;
      }
      if (event.key !== 'Escape' || !request) return find.handleKey(event);
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat) clearLink(request, true);
      return true;
    },
    fullscreen: imageFullscreen, exitFullscreen: () => setImageFullscreen(false),
  });

  function bodySelection(scope = '.file-viewer-body') {
    const body = panelRef.current?.querySelector(scope);
    const selection = document.getSelection();
    if (!body || !selection || selection.isCollapsed || !selection.anchorNode || !selection.focusNode ||
        !body.contains(selection.anchorNode) || !body.contains(selection.focusNode)) return;
    const { anchorNode, anchorOffset, focusNode, focusOffset } = selection;
    return () => {
      if (!selection.isCollapsed || !body.isConnected ||
          !body.contains(anchorNode) || !body.contains(focusNode)) return;
      try { selection.setBaseAndExtent(anchorNode, anchorOffset, focusNode, focusOffset); }
      catch { /* A late syntax pass may have replaced the selected text. */ }
    };
  }

  function openMoreOptions() {
    const anchor = moreRef.current;
    if (!anchor || !targetReady) return;
    const rect = anchor.getBoundingClientRect();
    const specs = openInMenuSections({ editors, defaultEditorId, revealLabel });
    const revision = ++menuRevision.current;
    const restore = bodySelection();
    const current = () => revision === menuRevision.current && copyCurrent();
    const available = () => revision === menuRevision.current && anchor.isConnected &&
      !anchor.closest('[hidden], [inert]') && !refreshInFlightRef.current &&
      activePathRef.current === path && (currentFile?.() ?? true);
    const dispatch = () => !getContextMenuRequest() &&
      document.activeElement?.closest('[data-context-menu]')?.id === 'file-viewer-open-in-menu';
    const copy = filePathMenu(paths, current, anchor, file && currentFile ? {
      file, kind: previewKind, preview: mode === 'preview',
      dispatch,
      restoreSelection: () => restore?.(),
    } : undefined);
    if (copy[0] && file && currentFile) {
      const save = saveCopyAction(file, anchor, dispatch, () => current() && available());
      if (save) copy[0].items.push(save);
    }
    const icons: Record<string, ContextMenuIcon> = {
      reveal: FolderOpen,
    };
    const handlers: Record<
      string,
      { onSelect: () => void; restoreFocusOnSelect?: boolean }
    > = {
      ...terminalMenuHandlers(editors, (id) => {
        if (available()) onOpenInEditor(displayPath, id);
      }),
      reveal: {
        restoreFocusOnSelect: true,
        onSelect: () => { if (available()) onReveal(displayPath); },
      },
    };
    for (const editor of editors) {
      if (!editor.available || isExternalTerminal(editor.id)) continue;
      icons[editorMenuId(editor.id)] = ExternalLink;
      handlers[editorMenuId(editor.id)] = {
        restoreFocusOnSelect: true,
        onSelect: () => {
          const id = editorIdFromMenuId(editorMenuId(editor.id));
          if (id !== null && available()) onOpenInEditor(displayPath, id);
        },
      };
    }
    const sections = toContextSections(specs, icons, handlers);
    const group = sections.find(section => section.id === 'editors');
    const ticket = file?.copy_ticket;
    const project = group && onOpenFileAndProject && currentFile && paths && tabs && file &&
      visibleWorkspacePath(tabs.tabs.workspace, paths.relative) && validNativeTicket(ticket) &&
      !file.binary && !file.truncated && !file.office && Number.isSafeInteger(file.size) &&
      file.size >= 0 && file.size <= 512 * 1024 && current() && available() ? projectEditor(editors) : null;
    if (group && project && file && onOpenFileAndProject) {
      let used = false;
      group.items.push({
        id: 'open-file-in-project', label: `Open file and project in ${EDITOR_NAMES[project]}`, icon: FolderOpen,
        description: 'Open the current workspace folder and this file together',
        onSelect: () => {
          if (used || !dispatch() || !current() || !available()) return;
          used = true;
          anchor.focus({ preventScroll: true });
          restore?.();
          if (document.activeElement === anchor && current() && available() && file.copy_ticket === ticket) {
            onOpenFileAndProject(file, project);
          }
        },
      });
    }
    const system = sections.find(section => section.id === 'system');
    const show = system && onShowInFiles && currentFile && paths && tabs &&
      visibleWorkspacePath(tabs.tabs.workspace, paths.relative) && current() && available();
    if (show) {
      let used = false;
      system.items.unshift({
        id: 'show-in-files', label: 'Show in Files', icon: FolderTree,
        onSelect: () => {
          if (used || !dispatch() || !current() || !available()) return;
          used = true;
          anchor.focus({ preventScroll: true });
          restore?.();
          onShowInFiles(paths.relative, 'file', () => document.activeElement === anchor && current() && available());
        },
      });
    }
    showContextMenu({
      x: Math.round(rect.right - (project ? 258 : 220)),
      y: Math.round(rect.bottom + 4),
      label: copy.length ? 'File actions' : 'Open in options',
      menuId: 'file-viewer-open-in-menu',
      testId: 'context-menu-open-in',
      width: project ? 274 : 236,
      estimatedHeight: 220 + (project ? 38 : 0) + (show ? 38 : 0) + (copy[0]?.items.length ?? 0) * 38 +
        (specs.find((s) => s.id === 'terminals')?.items.length ?? 0) * 36,
      anchor,
      fallbackFocus: closeRef.current,
      sections: [...sections, ...copy],
    });
  }

  async function copyPath(button: HTMLButtonElement) {
    if (!paths || !copyCurrent()) return;
    setCopied(false);
    if (await copyFilePath(paths.relative, copyCurrent, button, false)) setCopied(true);
  }

  /** Retry a failed media preview: refetch the payload and clear playback errors. */
  function retryMedia() {
    setPlaybackError(null);
    setMediaAttempt((value) => value + 1);
  }

  /** Cancel browser navigation even on a stale click, including an aux-click.
   * Only a current Markdown link may open a file or the scoped external helper. */
  function handlePreviewClick(event: ReactMouseEvent<HTMLDivElement>) {
    const target = event.target instanceof Element ? event.target : null;
    const anchor = target?.closest<HTMLAnchorElement>('a[href]');
    if (!anchor || !event.currentTarget.contains(anchor)) return;
    event.preventDefault();
    event.stopPropagation();
    if (event.type !== 'click' || event.button !== 0 || anchor.closest('[data-md-mermaid]')) return;
    const root = currentMarkdown();
    if (!root?.contains(anchor)) return;
    const href = anchor.getAttribute('href') ?? '';
    const action = previewDestination(href, displayPath);
    if (action.kind === 'folder') {
      if (!onShowInFiles || !guardedPreviewPath(anchor) || file?.truncated || event.detail > 1 || event.altKey || event.metaKey ||
          event.ctrlKey || event.shiftKey || !markdownLinkTab(href, displayPath, expectedWorkspace)) return;
      const visible = previewLinkCurrent(root, anchor);
      if (!copyCurrent() || !visible()) return;
      anchor.focus({ preventScroll: true });
      onShowInFiles(action.path, 'directory', () => document.activeElement === anchor &&
        copyCurrent() && visible() && currentMarkdown() === root);
      return;
    }
    if (anchor.hasAttribute('data-inline-file') &&
        (action.kind === 'external' || !copyCurrent() || file?.truncated || !previewLinkCurrent(root, anchor)())) return;
    if (action.kind === 'external') {
      if (event.isTrusted && event.detail < 2) void followPreviewLink(root, anchor, action.url, event.detail === 0);
    } else if (action.kind === 'line') {
      // The same file and line reuse the viewer key if the user switched
      // back to Preview after an earlier source jump.
      if (action.path === path && action.line === initialLine && action.endLine === initialEndLine) {
        setLine(action.line);
        setModeChoice('source');
      }
      if (action.column !== undefined) onOpenFile(action.path, action.line, undefined, undefined, action.column);
      else onOpenFile(action.path, action.line, undefined, action.endLine);
    } else if (action.kind === 'heading') {
      if (action.path === displayPath) scrollToMarkdownHeading(root, action.heading);
      else onOpenFile(action.path, undefined, action.heading);
    } else if (action.kind === 'file') {
      onOpenFile(action.path);
    }
  }

  function handleLoadedMetadata(event: SyntheticEvent<HTMLMediaElement>) {
    const value = event.currentTarget.duration;
    setDuration(Number.isFinite(value) && value >= 0 ? value : null);
  }

  function handleMediaError() {
    setPlaybackError(previewKind === 'audio' ? AUDIO_PLAYBACK_ERROR : VIDEO_PLAYBACK_ERROR);
  }

  /** T119: ascending → descending → original order, per column (by index). */
  function toggleTableSort(column: number) {
    if (extended && tableViewport.current) tableViewport.current.scrollTop = 0;
    setTableToolsRaw({ ...tableTools, sort: nextTableSort(tableTools.sort, column) });
  }

  /**
   * Enter/Space activate the focused column header. Handling these explicitly
   * keeps activation consistent (and testable in jsdom); preventDefault stops
   * the browser from also synthesizing a click, so one key press = one cycle.
   */
  function handleTableSortKey(event: ReactKeyboardEvent<HTMLButtonElement>, column: number) {
    if (extended && !event.altKey && !event.metaKey && !event.ctrlKey && !event.shiftKey &&
        !event.nativeEvent.isComposing && event.keyCode !== 229 && !event.defaultPrevented) {
      const next = event.key === 'Home' ? 0 : event.key === 'End' ? tableColumns - 1 :
        event.key === 'ArrowRight' ? column + 1 : event.key === 'ArrowLeft' ? column - 1 : null;
      if (next !== null && currentTable()) {
        event.preventDefault();
        event.stopPropagation();
        tableViewport.current?.querySelector<HTMLButtonElement>('[data-table-sort="' + next + '"]')?.focus();
        return;
      }
    }
    if (event.key !== 'Enter' && event.key !== ' ') return;
    event.preventDefault();
    toggleTableSort(column);
  }

  function changeTableFilter(value: string) {
    if (extended && tableViewport.current) tableViewport.current.scrollTop = 0;
    setTableToolsRaw({ ...tableTools, filter: value });
  }

  /** Clear only the filter (sort stays); return focus to the filter field. */
  function clearTableFilter() {
    changeTableFilter('');
    tableFilterInputRef.current?.focus();
  }

  const staleLabel = unavailable ? 'Older source shown · Retry' : freshnessBadgeLabel(freshness);
  const liveStatusVisible = staleLabel !== null || refreshing || justUpdated;
  const HeaderIcon =
    previewKind === 'audio'
      ? Music2
      : previewKind === 'video'
        ? Film
        : previewKind === 'mermaid'
          ? Workflow
          : FileText;

  function renderMarkdownPreview(loaded: WorkspaceFileContent) {
    const model = markdownPreviewModel(loaded.content, loaded.truncated);
    // T104: only complete `.md`/`.markdown` previews render Mermaid fences;
    // `.mdx` and truncated files keep ordinary code blocks (with the existing
    // truncation notice above the preview).
    const renderMermaid = !loaded.truncated && markdownMermaidAllowed(loaded);
    return (
      <div className="file-preview file-preview-markdown-wrap" data-preview-kind="markdown"
        onKeyDownCapture={event => {
          if (!(event.target instanceof Element && event.target.closest('a[href],.file-preview-link-notice'))) return;
          if ((event.key === 'Enter' || event.key === ' ') &&
              (event.repeat || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229)) event.preventDefault();
        }}>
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
          <MarkdownFilePreview
            file={loaded} text={model.content} mermaid={renderMermaid}
            workspace={copyReady ? tabs?.tabs.workspace : undefined}
            folders={!!onShowInFiles}
            context={suspended ? undefined : fileContext}
            revision={JSON.stringify([path, watchEvent?.seq, mediaRefreshKey])}
            selectionOwner={previewOwner}
            blocked={loaded.truncated ? 'Switch to Source to quote complete lines from a partial file.'
              : refreshing || checkingPreview ? 'Checking this file…'
              : freshness !== 'current' ? 'Refresh the file before quoting.' : undefined}
            ready={() => selectionReady && currentMarkdown() !== null}
            onOpenImage={paths && !loaded.truncated ? imagePath => {
              if (copyCurrent() && currentMarkdown()) onOpenFile(imagePath);
            } : undefined}
            find={find.markdown}
            onClick={handlePreviewClick}
          />
        )}
        {notice && notice.stage !== 'checking' && (
          <div className="file-preview-link-notice" ref={linkNotice} data-top={notice.link.top || undefined}
            onMouseDown={event => { if (event.button === 0) event.preventDefault(); }}>
            <span role="status">
              {notice.stage === 'failed' || !notice.link.target ? 'Could not open this link.' :
                notice.stage === 'opening' ? 'Opening ' + notice.link.target.host + '…' :
                  'Could not open ' + notice.link.target.host + ' in the system browser.'}
            </span>
            {notice.link.target && notice.stage !== 'failed' && (
              <button type="button" className="button" ref={linkAction}
                aria-label={'Open ' + notice.link.target.host + ' in a new Browser tab'}
                aria-disabled={notice.stage === 'opening'}
                onClick={event => {
                  if (event.isTrusted && event.button === 0 && event.detail < 2 && notice.stage === 'offer') {
                    void approveLink(notice.link);
                  }
                }}>View in Browser</button>
            )}
            <button type="button" className="icon-button" aria-label="Dismiss link notice"
              onClick={() => clearLink(notice.link, true)}><X size={14} aria-hidden="true" /></button>
          </div>
        )}
      </div>
    );
  }

  function renderMermaidPreview(loaded: WorkspaceFileContent) {
    const model = mermaidPreviewModel(loaded.content, loaded.truncated);
    const notices = model.notices.map((notice) => (
      <div className="file-viewer-notice" role="status" key={notice}>
        {notice}
      </div>
    ));
    if (model.empty) {
      return (
        <div className="file-preview file-preview-mermaid-wrap" data-preview-kind="mermaid">
          {notices}
          <div className="file-viewer-message" data-preview-empty="true">
            <p>This file is empty.</p>
          </div>
        </div>
      );
    }
    if (model.fallbackText !== null) {
      // Truncated read: a partial Mermaid definition is never rendered.
      return (
        <div
          className="file-preview file-preview-mermaid-wrap"
          data-preview-kind="mermaid"
          data-mermaid-truncated="true"
        >
          {notices}
          <div className="file-preview-scroll">
            <pre className="file-preview-fallback" data-mermaid-fallback tabIndex={0}>
              <code>{model.fallbackText}</code>
            </pre>
          </div>
        </div>
      );
    }
    return (
      <div className="file-preview file-preview-mermaid-wrap" data-preview-kind="mermaid">
        {notices}
        <MermaidPreview stage={stage} code={model.content} label={`Mermaid diagram: ${loaded.name}`}
          enabled={!!diagram} find={find.markdown} ready={() => currentDiagram() !== null} />
      </div>
    );
  }

  function renderTablePreview(loaded: WorkspaceFileContent) {
    const model = tableModel;
    if (!model) return null;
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
    if (!tableView) {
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
    const columns = Array.from({ length: tableColumns }, (_, column) => column);
    const { selection } = tableView;
    const activeSort = selection.sort;
    const { page, indices, active } = pages;
    const canExpand = table.totalRows > MAX_TABLE_ROWS || table.totalColumns > MAX_TABLE_COLUMNS;
    const limits = extended ? 'Return to the first ' + MAX_TABLE_ROWS + ' rows and ' + MAX_TABLE_COLUMNS + ' columns' :
      'Inspect up to ' + EXTENDED_TABLE_ROWS + ' rows and ' + EXTENDED_TABLE_COLUMNS + ' columns already loaded';
    return (
      <div className="file-preview file-preview-table-wrap" data-preview-kind="table"
        onContextMenu={cellMenu.onContextMenu} onKeyDown={cellMenu.onKeyDown}>
        <div className="file-preview-table-meta">
          <span className="file-preview-table-shape" data-table-shape>
            {tableShapeLabel(table)}
          </span>
          {canExpand && <button type="button" className="button button-quiet" data-table-expand
            aria-pressed={extended} title={limits} aria-description={limits}
            disabled={!previewReady || (!!tabs && !sourceReady)}
            onClick={event => {
              if (!currentTable()?.contains(event.currentTarget) || (tabs && !sourceReady)) return;
              event.currentTarget.focus({ preventScroll: true });
              if (tableViewport.current) tableViewport.current.scrollTop = tableViewport.current.scrollLeft = 0;
              setExtendedTable(extended ? undefined : tableOwner);
            }}>
            {extended ? 'Show less' : 'Show more'}
          </button>}
          {active && (currentFile && paths && !loaded.truncated ? (
            <button type="button" data-table-cell-actions className="file-preview-table-location"
              title={active.label} aria-label={'Cell actions for ' + active.label}
              aria-haspopup="menu" onPointerDown={cellMenu.onPointerDown} onClick={cellMenu.atMatch}>
              {active.coordinate}<ChevronDown size={11} aria-hidden="true" />
            </button>
          ) : (
            <span className="file-preview-table-location" title={active.label}>
              {active.coordinate}
            </span>
          ))}
          <span className="file-preview-table-kind">
            <span className="file-preview-table-copied" role="status" title={cellMenu.copied?.label}>
              {cellMenu.copied && <><Check size={13} aria-hidden="true" />
                <span className="sr-only" key={cellMenu.copied.id}>{cellMenu.copied.label}.</span></>}
            </span>
            {table.delimiter === '\t' ? 'TSV' : 'CSV'}
          </span>
        </div>
        {notices.length > 0 && (
          <div className="file-preview-table-notices" role="region" aria-label="Table preview limits"
            tabIndex={0}>{notices}</div>
        )}
        <div className="file-preview-table-tools" data-table-tools>
          <div className="file-preview-table-filter">
            <Search size={13} className="file-preview-table-filter-icon" aria-hidden="true" />
            <input
              ref={tableFilterInputRef}
              type="search"
              className="file-preview-table-filter-input"
              placeholder={TABLE_FILTER_PLACEHOLDER}
              aria-label="Filter rows"
              value={tableTools.filter}
              onChange={(event) => changeTableFilter(event.target.value)}
              autoComplete="off"
              autoCorrect="off"
              autoCapitalize="off"
              spellCheck={false}
              data-table-filter
            />
            {tableTools.filter.length > 0 && (
              <button
                type="button"
                className="icon-button file-preview-table-filter-clear"
                aria-label="Clear filter"
                title="Clear filter"
                onClick={clearTableFilter}
                data-table-clear
              >
                <X size={13} aria-hidden="true" />
              </button>
            )}
          </div>
          {page.count > 1 ? <TablePages page={page} filtered={selection.filterActive} columns={tableColumns}
            onPage={next => {
              if (next < 0 || next >= page.count || next === page.index || !currentTable() || (tabs && !sourceReady)) return;
              if (tableViewport.current) tableViewport.current.scrollTop = 0;
              pages.choose(next);
            }} /> : <span
            className="file-preview-table-count"
            role="status"
            aria-live="polite"
            data-table-count
          >
            {tableRowCountLabel(selection)}
          </span>}
        </div>
        {selection.noMatches ? (
          <div className="file-viewer-message file-preview-table-no-results" data-table-no-results>
            <p className="file-preview-table-no-results-title">
              {tableNoMatchesLabel(selection.normalizedFilter)}
            </p>
            <p>Try a different search or clear the filter.</p>
            <button type="button" className="button" onClick={clearTableFilter} data-table-clear>
              Clear filter
            </button>
          </div>
        ) : (
          <div
            ref={tableViewport}
            className="file-preview-scroll file-preview-table-scroll"
            role="region"
            aria-label={`Table preview of ${loaded.path}`}
            aria-description={cellMenu.direct
              ? 'Hover a cell to copy, or press Enter and move with the arrow keys. Right-click a cell or use Find in file for more actions. Select All includes the header and current page only.' : undefined}
            aria-keyshortcuts={cellMenu.direct ? 'Enter' : undefined}
            data-table-copy-ready={cellMenu.direct ? '' : undefined}
            tabIndex={0}
          >
            <table className="file-preview-table" data-table-preview>
              <thead>
                <tr>
                  {columns.map((column) => {
                    const ariaSort = tableAriaSort(activeSort, column);
                    const sorted = activeSort?.column === column;
                    return (
                      <th key={column} scope="col" aria-sort={ariaSort}>
                        <button
                          type="button"
                          className={`file-preview-table-sort${sorted ? ' is-active' : ''}`}
                          aria-label={tableSortButtonLabel(header, column)}
                          tabIndex={extended ? (activeSort?.column ?? 0) === column ? 0 : -1 : undefined}
                          aria-description={extended ? 'Use Left or Right Arrow to move between columns, Home or End to jump to the first or last.' : undefined}
                          title={tableSortButtonTitle(header, column, activeSort)}
                          onClick={() => toggleTableSort(column)}
                          onKeyDown={(event) => handleTableSortKey(event, column)}
                          data-table-sort={column}
                        >
                          <span className="file-preview-table-sort-label">
                            {tableText(header[column] ?? '')}
                          </span>
                          <span className="file-preview-table-sort-icon" aria-hidden="true">
                            {ariaSort === 'ascending' ? (
                              <ArrowUp size={12} />
                            ) : ariaSort === 'descending' ? (
                              <ArrowDown size={12} />
                            ) : (
                              <ChevronsUpDown size={12} />
                            )}
                          </span>
                        </button>
                      </th>
                    );
                  })}
                </tr>
              </thead>
              <TableBody rows={table.rows} indices={indices} columnCount={tableColumns} />
            </table>
          </div>
        )}
        {!selection.noMatches && <TableHighlights viewport={tableViewport} find={find.tableMatch} offset={page.offset} />}
        {!selection.noMatches && cellMenu.direct && <TableCellAction viewport={tableViewport} action={cellMenu.direct} />}
      </div>
    );
  }

  function renderHtmlPreview(loaded: WorkspaceFileContent) {
    if (reader) {
      return <HtmlReader article={article} find={find.markdown} selectionOwner={previewOwner}
        ready={() => selectionReady && currentReader() !== null} />;
    }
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
            <button type="button" className="button" onClick={retryMedia}>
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
        <figure className="file-preview-image-figure">
          <ImageZoomViewer
            src={dataUrl}
            alt={loaded.name}
            name={loaded.name}
            meta={imagePreviewMeta(readyMedia, dimensions)}
            natural={dimensions}
            zoom={imageZoom}
            onZoomChange={setImageZoom}
            onNaturalSize={setDimensions}
            fullscreen={imageFullscreen}
            onFullscreenChange={open => setImageFullscreen(open && !viewerInert)}
          />
          <figcaption className="file-preview-image-meta mono" data-image-meta>
            {imagePreviewMeta(readyMedia, dimensions)}
          </figcaption>
        </figure>
      </div>
    );
  }

  function renderAudioPreview(loaded: WorkspaceFileContent) {
    if (mediaState.status === 'idle' || mediaState.status === 'loading') {
      return (
        <div className="file-preview file-preview-audio-wrap" data-preview-kind="audio">
          <div className="file-viewer-message" role="status" data-audio-loading="true">
            <Loader2 size={18} className="spin" aria-hidden="true" />
            <p>Loading audio preview…</p>
          </div>
        </div>
      );
    }
    const readyMedia = mediaState.status === 'ready' ? mediaState.media : null;
    const dataUrl = readyMedia ? mediaDataUrl(readyMedia.mime, readyMedia.base64) : null;
    if (
      mediaState.status === 'error' ||
      readyMedia === null ||
      dataUrl === null ||
      playbackError !== null
    ) {
      const message =
        mediaState.status === 'error'
          ? mediaState.error
          : readyMedia === null || dataUrl === null
            ? 'The audio preview data was invalid.'
            : (playbackError ?? AUDIO_PLAYBACK_ERROR);
      return (
        <div className="file-preview file-preview-audio-wrap" data-preview-kind="audio">
          <div className="file-viewer-message is-error" role="alert" data-audio-error="true">
            <p className="file-viewer-message-title">Could not preview this audio file</p>
            <p>{message}</p>
            <button type="button" className="button" onClick={retryMedia}>
              <RefreshCw size={13} aria-hidden="true" /> Retry
            </button>
          </div>
        </div>
      );
    }
    return (
      <div className="file-preview file-preview-audio-wrap" data-preview-kind="audio">
        <div className="file-preview-scroll file-preview-audio-scroll">
          <AudioPlayer key={path} src={dataUrl} name={loaded.name} meta={mediaPreviewMeta(readyMedia, duration)}
            suspended={viewerInert || refreshing || readyMedia.path !== path || (!!tabs && tabs.tabs.active !== path)}
            onLoadedMetadata={handleLoadedMetadata} onError={handleMediaError} />
        </div>
      </div>
    );
  }

  function renderVideoPreview(loaded: WorkspaceFileContent) {
    if (mediaState.status === 'idle' || mediaState.status === 'loading') {
      return (
        <div className="file-preview file-preview-video-wrap" data-preview-kind="video">
          <div className="file-viewer-message" role="status" data-video-loading="true">
            <Loader2 size={18} className="spin" aria-hidden="true" />
            <p>Loading video preview…</p>
          </div>
        </div>
      );
    }
    const readyMedia = mediaState.status === 'ready' ? mediaState.media : null;
    // QuickTime plays from a blob URL (Chromium rejects data:video/quicktime);
    // all other video types use the opaque data: URL.
    const playbackUrl = mediaState.status === 'ready' ? mediaState.playbackUrl : null;
    const dataUrl = readyMedia
      ? (playbackUrl ?? mediaDataUrl(readyMedia.mime, readyMedia.base64))
      : null;
    if (
      mediaState.status === 'error' ||
      readyMedia === null ||
      dataUrl === null ||
      playbackError !== null
    ) {
      const message =
        mediaState.status === 'error'
          ? mediaState.error
          : readyMedia === null || dataUrl === null
            ? 'The video preview data was invalid.'
            : (playbackError ?? VIDEO_PLAYBACK_ERROR);
      return (
        <div className="file-preview file-preview-video-wrap" data-preview-kind="video">
          <div className="file-viewer-message is-error" role="alert" data-video-error="true">
            <p className="file-viewer-message-title">Could not preview this video file</p>
            <p>{message}</p>
            <button type="button" className="button" onClick={retryMedia}>
              <RefreshCw size={13} aria-hidden="true" /> Retry
            </button>
          </div>
        </div>
      );
    }
    return (
      <div className="file-preview file-preview-video-wrap" data-preview-kind="video">
        <div className="file-preview-scroll file-preview-video-scroll">
          <VideoPlayer key={path} src={dataUrl} name={loaded.name} meta={mediaPreviewMeta(readyMedia, duration)}
            expansion={expandedVideo} suspended={viewerInert || refreshing || readyMedia.path !== path ||
              (!!tabs && tabs.tabs.active !== path)}
            onLoadedMetadata={handleLoadedMetadata} onError={handleMediaError} />
        </div>
      </div>
    );
  }

  function renderPdfPreview(loaded: WorkspaceFileContent) {
    if (mediaState.status === 'idle' || mediaState.status === 'loading') {
      return (
        <div className="file-preview file-preview-pdf-wrap" data-preview-kind="pdf">
          <div className="file-viewer-message" role="status" data-pdf-loading="true">
            <Loader2 size={18} className="spin" aria-hidden="true" />
            <p>Loading PDF preview…</p>
          </div>
        </div>
      );
    }
    const readyMedia = mediaState.status === 'ready' ? mediaState.media : null;
    const dataUrl = readyMedia ? mediaDataUrl(readyMedia.mime, readyMedia.base64) : null;
    if (mediaState.status === 'error' || readyMedia === null || dataUrl === null) {
      const message =
        mediaState.status === 'error' ? mediaState.error : 'The PDF preview data was invalid.';
      return (
        <div className="file-preview file-preview-pdf-wrap" data-preview-kind="pdf">
          <div className="file-viewer-message is-error" role="alert" data-pdf-error="true">
            <p className="file-viewer-message-title">Could not preview this PDF</p>
            <p>{message}</p>
            <button type="button" className="button" onClick={retryMedia}>
              <RefreshCw size={13} aria-hidden="true" /> Retry
            </button>
          </div>
        </div>
      );
    }
    return (
      <div className="file-preview file-preview-pdf-wrap" data-preview-kind="pdf">
        <div
          className="file-viewer-notice file-preview-pdf-notice"
          role="status"
          data-pdf-notice="true"
        >
          {PDF_VIEWER_NOTICE}
        </div>
        <div className="file-preview-pdf-frame-wrap">
          {!pdfLoaded && (
            <div
              className="file-preview-pdf-loading"
              role="status"
              data-pdf-frame-loading="true"
            >
              <Loader2 size={15} className="spin" aria-hidden="true" />
              <span>Opening PDF in the built-in viewer…</span>
            </div>
          )}
          {/*
            Deliberately NOT `sandbox`: Chromium's built-in PDF viewer refuses
            to render in a sandboxed frame (the document icon shows instead).
            The `data:` URL has an opaque origin, so the PDF never shares the
            app origin; the notice above says so and the fallback opens the
            file in the system default app.
          */}
          <iframe
            className="file-preview-pdf-frame"
            title={`PDF preview of ${loaded.path}`}
            src={dataUrl}
            referrerPolicy="no-referrer"
            onLoad={() => setPdfLoaded(true)}
            data-pdf-preview
          />
        </div>
        <div className="file-preview-pdf-bar">
          <span className="file-preview-media-meta mono" data-pdf-meta>
            {mediaPreviewMeta(readyMedia, null)}
          </span>
          <button
            type="button"
            className="button button-quiet file-preview-pdf-open"
            onClick={() => onOpenInEditor(loaded.path, null)}
            title="Open this PDF in the system default app"
            data-pdf-open-external
          >
            <ExternalLink size={13} aria-hidden="true" /> Open in default app
          </button>
        </div>
      </div>
    );
  }

  function binaryPreviewHint(): string {
    switch (previewKind) {
      case 'image':
        return 'Switch to Preview for an image preview, or open it in an external app.';
      case 'audio':
        return 'Switch to Preview for an audio preview, or open it in an external app.';
      case 'video':
        return 'Switch to Preview for a video preview, or open it in an external app.';
      case 'pdf':
        return 'Switch to Preview for a PDF preview, or open it in an external app.';
      default:
        return 'Only read-only text previews are available.';
    }
  }

  const viewer = (
    <div className="file-viewer-layer" role="presentation" inert={viewerInert}>
      <div
        ref={panelRef}
        className={tabs ? 'file-viewer-panel has-tabs' : 'file-viewer-panel'}
        data-viewing-table={mode === 'preview' && tableView ? '' : undefined}
        data-reader-wide={readerOutline.wide || undefined}
        role="dialog"
        aria-modal="true"
        aria-labelledby="file-viewer-title"
        aria-describedby="file-viewer-path"
      >
        {tabs && <FileTabsBar {...tabs} suspended={viewerInert} onFocusSource={focusSource} />}
        <header className="file-viewer-head">
          <span className="file-viewer-icon" aria-hidden="true">
            <HeaderIcon size={17} strokeWidth={1.7} />
          </span>
          <div className="file-viewer-title-wrap">
            <div className="file-viewer-name-row">
              <h2 id="file-viewer-title" className="file-viewer-name" dir="auto" title={displayName}>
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
            <div id="file-viewer-path" className="file-viewer-path mono" dir="auto" title={displayPath} data-file-viewer-path>
              {displayPath}
            </div>
          </div>
          <div className="file-viewer-actions">
            {(travel.previous || travel.next) && (
              <div className="file-viewer-locations" role="group" aria-label="Source navigation">
                {locationButton(-1)}
                {locationButton(1)}
              </div>
            )}
            <FileFindButton find={find} />
            {!outline.panel && !definition.panel && lineJump.button}
            {readerOutline.buttons}
            {outline.button}
            {definition.button}
            {reviewRoom && keepButton(onKeepBelowReview, true)}
            {keepButton(onKeepSource)}
            {mode === 'source' && find.available && onWrapLinesChange && (
              <button type="button" className="icon-button file-wrap-toggle" aria-label={fileWrapLabel(path)}
                aria-pressed={wrapLines} title={fileWrapLabel(path, wrapLines)}
                onMouseDown={keepSourceSelection}
                onClick={() => {
                  if (!suspended && (currentFile?.() ?? true)) onWrapLinesChange(!wrapLines);
                }}>
                <WrapText size={14} aria-hidden="true" />
              </button>
            )}
            <button
              type="button"
              className="icon-button file-viewer-refresh"
              onMouseDown={keepSourceFocus}
              onClick={() => void refreshCurrent(false)}
              disabled={loading || refreshing || displayPath.trim().length === 0}
              aria-label={refreshing ? 'Refreshing file' : 'Refresh file'}
              title={refreshing ? 'Refreshing file…' : 'Refresh file'}
              data-refresh-file
            >
              <RefreshCw
                size={14}
                aria-hidden="true"
                className={refreshing ? 'spin' : undefined}
              />
            </button>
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
                  aria-pressed={mode === 'preview' && !reader}
                  disabled={commentOpen}
                  title={commentOpen ? 'Save or cancel the comment before switching to Preview' : undefined}
                  onClick={() => {
                    if (panelRef.current?.querySelector('[data-source-editor]')) return;
                    setLine(undefined);
                    setModeChoice('preview');
                  }}
                  data-file-view-mode="preview"
                >
                  Preview
                </button>
                {previewKind === 'html' && (
                  <button type="button" className="button button-quiet" aria-pressed={reader}
                    disabled={commentOpen || !ready || suspended || refreshing || checkingPreview ||
                      freshness !== 'current' || (!!tabs && !sourceReady)}
                    data-file-view-mode="reader" title="Read and find text without loading styles or images"
                    onClick={() => {
                      if (panelRef.current?.querySelector('[data-source-editor]') ||
                          refreshInFlightRef.current || (currentFile && !currentFile())) return;
                      setLine(undefined);
                      setModeChoice('reader');
                    }}>
                    Reader
                  </button>
                )}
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
            <div className="file-viewer-file-actions">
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
                onMouseDown={(event) => { if (event.button === 0 && bodySelection()) event.preventDefault(); }}
                onClick={openMoreOptions}
                disabled={!targetReady}
                aria-label={paths ? 'More file actions' : 'More open-in options'}
                aria-haspopup="menu"
                title={paths ? 'More file actions' : 'More open-in options'}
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
                disabled={!paths}
                title="Copy relative path"
                onClick={(event) => void copyPath(event.currentTarget)}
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
          </div>
        </header>

        <FileFindBar find={find} />
        {lineJump.field}
        {liveStatusVisible && (
          <div
            className="file-viewer-live"
            aria-live="polite"
            data-file-live-status={freshness}
          >
            {staleLabel !== null ? (
              <button
                type="button"
                className="file-viewer-live-badge is-stale"
                onMouseDown={keepSourceFocus}
                onClick={() => void refreshCurrent(false)}
                disabled={refreshing}
                title={unavailable && commentOpen ? 'Reload the source before saving the comment' : 'Reload this file from disk'}
                data-file-stale={freshness}
              >
                <CircleAlert size={12} aria-hidden="true" />
                <span>{staleLabel}</span>
              </button>
            ) : refreshing ? (
              <span className="file-viewer-live-badge" role="status" data-file-refreshing="true">
                <Loader2 size={12} className="spin" aria-hidden="true" />
                <span>{REFRESHING_LABEL}</span>
              </span>
            ) : (
              <span className="file-viewer-live-badge is-updated" role="status" data-file-updated="true">
                <Check size={12} aria-hidden="true" />
                <span>{UPDATED_LABEL}</span>
              </span>
            )}
          </div>
        )}

        <div className="file-viewer-body" id={tabs ? 'file-tab-body' : undefined}
          role={tabs ? 'tabpanel' : undefined} aria-label={tabs ? displayPath : undefined}>
          {outline.panel}
          {definition.panel}
          {readerOutline.panel}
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
              {onSearchReference && (
                <button type="button" className="button" onClick={(event) => onSearchReference(event.currentTarget)}>
                  <Search size={13} aria-hidden="true" /> Search workspace files
                </button>
              )}
            </div>
          ) : file && previewKind !== 'none' && mode === 'preview' ? (
            previewKind === 'office' && file.office ? (
              <OfficeReader preview={file.office} find={find.officeMatch} dismiss={find.dismiss}
                key={JSON.stringify([tabs?.tabs.workspace, tabs?.tabs.root, path, file.path, file.office.kind])} />
            ) : previewKind === 'markdown' ? (
              renderMarkdownPreview(file)
            ) : previewKind === 'mermaid' ? (
              renderMermaidPreview(file)
            ) : previewKind === 'table' ? (
              renderTablePreview(file)
            ) : previewKind === 'html' ? (
              renderHtmlPreview(file)
            ) : previewKind === 'image' ? (
              renderImagePreview(file)
            ) : previewKind === 'audio' ? (
              renderAudioPreview(file)
            ) : previewKind === 'video' ? (
              renderVideoPreview(file)
            ) : (
              renderPdfPreview(file)
            )
          ) : file && file.binary ? (
            <div className="file-viewer-message" role="status" data-file-binary="true">
              <p className="file-viewer-message-title">Binary file</p>
              <p>
                This looks like a binary file (image, archive or non-UTF-8 data), so it can’t be
                shown as text.{' '}
                {binaryPreviewHint()}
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
              <FileSource file={file} context={fileContext} initialLine={line}
                tabPosition={position?.mode === 'source' ? position : undefined}
                tabReference={!fileContext?.comments?.reveal && (!findCaptureOnly || initialColumn === undefined)
                  ? findSource?.reference : undefined}
                currentSource={currentSource} sameReadAfterMove={sameReadAfterMove}
                sourceEscape={sourceEscape} focusCursor={focusCursor} captureLocation={snapshot ? captureLocation : undefined}
                readRevision={mediaRefreshKey} refreshing={refreshing}
                suspended={suspended || (unavailable && !commentOpen)}
                symbolJump={symbolJump} onCommentOpen={setCommentOpen}
                onSelectionCommands={(request) => request ? openCommands(request) : finishCommands(false)}
                initialColumn={initialColumn} initialEndLine={initialEndLine}
                commentsReady={() => !unavailableRef.current && !refreshInFlightRef.current && activePathRef.current === file.path &&
                  !refreshing && !checkingPreview && freshness === 'current' && (!tabs || sourceReady)}
                find={find.position} wrapLines={wrapLines} />
            </>
          ) : null}
        </div>
      </div>
    </div>
  );
  return (
    <>
      {viewer}
      {command && !suspended && (
        <CommandPalette mode="commands" sessions={[]} commands={[{
          id: 'add-file-selection', label: 'Add selection to chat', description: command.description,
          keywords: ['context.addSelection', 'source', 'code', 'quote', 'composer', 'prompt'],
          shortcut: fileContext?.shortcut,
        }]} onCommand={(id) => finishCommands(id === 'add-file-selection')}
          onDismiss={() => finishCommands(false)} onOpenSession={() => {}} onOpenFile={() => {}} />
      )}
    </>
  );
}
