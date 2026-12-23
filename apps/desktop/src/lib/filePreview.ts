// T59/T83/T104 FileViewer previews: pure helpers shared by the viewer and its tests.
//
// Everything here treats the file as untrusted workspace data:
//  * preview kinds are picked from the extension only (never from content
//    sniffing that could turn an executable into rendered HTML);
//  * Markdown rendering stays in the existing sanitized `renderMarkdown`
//    pipeline (`MarkdownView`), raw HTML is escaped;
//  * HTML is only ever shown inside `<iframe sandbox="" srcDoc>`; the model
//    helpers below make the empty allow-list explicit and testable;
//  * images are data URLs built only from the backend's allowlisted MIME
//    types (SVG is rendered through `<img>`, so scripts never run);
//  * audio/video/PDF are data URLs built only from the backend's allowlisted
//    audio/video/PDF MIME types and rendered through the WebView's native
//    `<audio>`/`<video>` players and built-in PDF viewer (never as HTML);
//  * `.mmd`/`.mermaid` files are UTF-8 text rendered as live Mermaid diagrams
//    (`T104`) through the lazy strict-mode renderer in `lib/mermaid.ts`; a
//    truncated file is never sent to Mermaid (raw source fallback instead),
//    and a render error falls back to the exact source;
//  * links are classified here so external URLs go through the shared
//    `openExternalUrl` helper, workspace-relative links resolve safely and
//    everything else is a no-op (never an app-level navigation).
import type { WorkspaceFileContent, WorkspaceMedia } from '../contract';
import { formatFileSize } from './files';
import { filePoint } from './fileLocation';
import { validOfficePreview, type PreviewFile } from './officePreview';

export type FilePreviewKind =
  | 'office'
  | 'markdown'
  | 'mermaid'
  | 'table'
  | 'html'
  | 'image'
  | 'audio'
  | 'video'
  | 'pdf'
  | 'none';
export type FileViewMode = 'preview' | 'source';
export type FileViewModeChoice = 'auto' | FileViewMode;

/** Maximum rows rendered in the CSV/TSV preview (the rest are counted, not kept). */
export const MAX_TABLE_ROWS = 500;
/** Maximum columns rendered in the CSV/TSV preview. */
export const MAX_TABLE_COLUMNS = 50;

/** Shown for every HTML preview — the iframe sandbox has an empty allow-list. */
export const HTML_SANDBOX_NOTICE = 'Scripts are disabled in preview.';
/** Shown when the 512 KiB read cap cut the preview source short. */
export const TRUNCATED_PREVIEW_NOTICE =
  'Showing the first 512 KiB — the preview may be incomplete.';
/**
 * T104: shown instead of a diagram when the `.mmd`/`.mermaid` read was cut at
 * the 512 KiB cap. A partial Mermaid definition is never rendered; the loaded
 * source is shown raw with this notice.
 */
export const MERMAID_TRUNCATED_NOTICE =
  'Showing the first 512 KiB — the partial diagram is shown as raw source instead of being rendered.';
/** Shown instead of a table when the CSV/TSV parser hit an unterminated quote. */
export const MALFORMED_TABLE_NOTICE =
  "This table couldn't be parsed reliably — showing the raw source instead.";
/**
 * Shown above every PDF preview. Chromium's built-in PDF viewer refuses to
 * render inside a sandboxed frame (verified), so the PDF is loaded in an
 * unsandboxed `<iframe>` from a `data:` URL: data URLs have an opaque origin,
 * so the document never shares the app origin. The built-in viewer is isolated
 * and PDF document scripts do not run in the app.
 */
export const PDF_VIEWER_NOTICE =
  'PDFs render in the built-in viewer from an isolated data URL — document scripts never run in the app origin.';
/** Shown when the WebView can load the audio payload but cannot play it. */
export const AUDIO_PLAYBACK_ERROR =
  'This audio file could not be played. The WebView may not support this format or codec.';
/** Shown when the WebView can load the video payload but cannot play it. */
export const VIDEO_PLAYBACK_ERROR =
  'This video file could not be played. The WebView may not support this format or codec.';
/** Chromium refuses a `data:video/quicktime` media URL ("content type"), but
 * plays the same MOV bytes from a Blob; this is the MIME that needs the
 * object-URL playback path. */
export const QUICKTIME_MIME = 'video/quicktime';

/** Image MIME types the backend media command may return (all safe in `<img>`). */
export const PREVIEW_IMAGE_MIMES = [
  'image/png',
  'image/jpeg',
  'image/gif',
  'image/webp',
  'image/bmp',
  'image/svg+xml',
] as const;

/** Audio MIME types the backend media command may return (Rust T83 allowlist). */
export const PREVIEW_AUDIO_MIMES = [
  'audio/mpeg',
  'audio/wav',
  'audio/mp4',
  'audio/ogg',
  'audio/flac',
] as const;

/** Video MIME types the backend media command may return (Rust T83 allowlist). */
export const PREVIEW_VIDEO_MIMES = [
  'video/mp4',
  'video/webm',
  'video/quicktime',
] as const;

/** PDF MIME type the backend media command may return (Rust T83 allowlist). */
export const PREVIEW_PDF_MIMES = ['application/pdf'] as const;

const MARKDOWN_EXTENSIONS = new Set(['md', 'markdown', 'mdx']);
const MERMAID_EXTENSIONS = new Set(['mmd', 'mermaid']);
const TABLE_EXTENSIONS = new Set(['csv', 'tsv', 'tab']);
const HTML_EXTENSIONS = new Set(['html', 'htm']);
const IMAGE_EXTENSIONS = new Set(['png', 'jpg', 'jpeg', 'gif', 'webp', 'bmp', 'svg']);
const AUDIO_EXTENSIONS = new Set(['mp3', 'wav', 'm4a', 'ogg', 'flac']);
const VIDEO_EXTENSIONS = new Set(['mp4', 'webm', 'mov']);
const PDF_EXTENSIONS = new Set(['pdf']);
/** Preview kinds whose Preview mode renders binary media via `read_workspace_media`. */
const MEDIA_PREVIEW_KINDS: ReadonlySet<FilePreviewKind> = new Set<FilePreviewKind>([
  'image',
  'audio',
  'video',
  'pdf',
]);
/** Preview kinds that are text-based and safe to auto-refresh on a stat change. */
const TEXT_PREVIEW_KINDS: ReadonlySet<FilePreviewKind> = new Set<FilePreviewKind>([
  'office',
  'markdown',
  'mermaid',
  'table',
  'html',
]);
const BASE64_PATTERN = /^[A-Za-z0-9+/]+={0,2}$/;

function extensionFromName(name: string): string {
  const dot = name.lastIndexOf('.');
  if (dot <= 0 || dot === name.length - 1) return '';
  return name.slice(dot + 1).toLowerCase();
}

/**
 * Pick the rich preview for a loaded file. Media kinds (images, audio, video,
 * PDF) are detected from the extension even when `read_workspace_file` flagged
 * the bytes as binary; text previews (Markdown, Mermaid, tables, HTML) require
 * decodable UTF-8 text so a binary `.md` never renders an empty page.
 * Only validated host-projected Office data can enable that binary reader.
 */
export function previewKindForFile(file: PreviewFile | null): FilePreviewKind {
  if (file === null) return 'none';
  if (file.office !== undefined) return validOfficePreview(file) ? 'office' : 'none';
  const extension = (file.extension ?? extensionFromName(file.name)).toLowerCase();
  if (IMAGE_EXTENSIONS.has(extension)) return 'image';
  if (AUDIO_EXTENSIONS.has(extension)) return 'audio';
  if (VIDEO_EXTENSIONS.has(extension)) return 'video';
  if (PDF_EXTENSIONS.has(extension)) return 'pdf';
  if (file.binary) return 'none';
  if (MARKDOWN_EXTENSIONS.has(extension)) return 'markdown';
  if (MERMAID_EXTENSIONS.has(extension)) return 'mermaid';
  if (TABLE_EXTENSIONS.has(extension)) return 'table';
  if (HTML_EXTENSIONS.has(extension)) return 'html';
  return 'none';
}

/** Default mode: Preview for previewable files, Source for everything else. */
export function defaultFileViewMode(kind: FilePreviewKind): FileViewMode {
  return kind === 'none' ? 'source' : 'preview';
}

/**
 * Resolve the effective viewer mode. `auto` follows the default for the
 * current preview kind; an explicit user choice wins unless the file has no
 * preview at all (then only Source makes sense).
 */
export function resolveFileViewMode(
  kind: FilePreviewKind,
  choice: FileViewModeChoice,
): FileViewMode {
  if (kind === 'none') return 'source';
  if (kind === 'office') return 'preview';
  if (choice === 'auto') return defaultFileViewMode(kind);
  return choice;
}

/** A projected Office document has no raw Source view. */
export function previewToggleVisible(kind: FilePreviewKind): boolean {
  return kind !== 'none' && kind !== 'office';
}

/** Short description of the preview kind for accessible labels and tooltips. */
export function previewKindLabel(kind: FilePreviewKind): string {
  switch (kind) {
    case 'office':
      return 'Office preview';
    case 'markdown':
      return 'Markdown preview';
    case 'mermaid':
      return 'Mermaid preview';
    case 'table':
      return 'Table preview';
    case 'html':
      return 'HTML preview';
    case 'image':
      return 'Image preview';
    case 'audio':
      return 'Audio preview';
    case 'video':
      return 'Video preview';
    case 'pdf':
      return 'PDF preview';
    default:
      return 'Source';
  }
}

/**
 * True for Preview kinds that fetch the file through `read_workspace_media`
 * (images, audio, video, PDF). Their data is always an opaque data URL built
 * from an allowlisted MIME + standard padded base64.
 */
export function isMediaPreviewKind(kind: FilePreviewKind): boolean {
  return MEDIA_PREVIEW_KINDS.has(kind);
}

/**
 * T83 refresh policy: text-based previews (Markdown, table, sandboxed HTML) and
 * the Source view refresh automatically when the stat poll sees a change.
 * Media previews (image/audio/video/PDF) never auto-replace — refreshing would
 * interrupt audio/video playback or reload a large base64 payload — so they
 * show the `File changed — Refresh` badge and wait for an explicit Refresh.
 */
export function autoRefreshAllowed(kind: FilePreviewKind, mode: FileViewMode): boolean {
  if (mode === 'source') return true;
  return TEXT_PREVIEW_KINDS.has(kind);
}

/**
 * T104: whether a Markdown preview may render ```mermaid fences as diagrams.
 * Only `.md`/`.markdown` opt in — `.mdx` keeps its previous all-code behavior
 * (JSX/MDX is not a Mermaid surface), and truncated files never render
 * partial diagrams (the caller also passes `mermaid={false}` when truncated,
 * so the fences stay ordinary code blocks with the truncation notice).
 */
export function markdownMermaidAllowed(
  file: Pick<WorkspaceFileContent, 'name' | 'extension'>,
): boolean {
  const extension = (file.extension ?? extensionFromName(file.name)).toLowerCase();
  return extension === 'md' || extension === 'markdown';
}

// ---------------------------------------------------------------------------
// CSV / TSV parsing
// ---------------------------------------------------------------------------

export interface ParsedTable {
  delimiter: ',' | '\t';
  /** First [`MAX_TABLE_ROWS`] non-blank rows, each capped to [`MAX_TABLE_COLUMNS`]. */
  rows: string[][];
  /** Total non-blank rows in the source (not only the rendered ones). */
  totalRows: number;
  /** Widest row in the source (not only the rendered columns). */
  totalColumns: number;
  rowsTruncated: boolean;
  columnsTruncated: boolean;
  /** True for an unterminated quoted field; the viewer falls back to raw text. */
  malformed: boolean;
}

/** Delimiter for a table file extension (`.tsv`/`.tab` are tab-separated). */
export function tableDelimiterForExtension(extension: string | null | undefined): ',' | '\t' {
  const normalized = (extension ?? '').toLowerCase();
  return normalized === 'tsv' || normalized === 'tab' ? '\t' : ',';
}

/**
 * RFC-4180-style delimited parser with friendly, bounded behavior:
 *  * quoted fields may contain delimiters, `""` escaped quotes and newlines
 *    (CRLF, LF and lone CR are normalized to `\n` inside a quoted field);
 *  * CRLF / LF / lone CR row endings and an optional UTF-8 BOM are accepted;
 *  * quotes inside an unquoted field are kept literally (lenient), while an
 *    unterminated quoted field marks the whole table `malformed`;
 *  * blank lines are skipped, ragged rows are kept and padded at render time;
 *  * at most [`MAX_TABLE_ROWS`] rows and [`MAX_TABLE_COLUMNS`] columns are
 *    stored; the full row/column counts and truncation flags are reported.
 *
 * The parser is linear in the input size and never throws for arbitrary text.
 */
export function parseDelimitedTable(input: string, delimiter: ',' | '\t'): ParsedTable {
  const text = input.startsWith('\uFEFF') ? input.slice(1) : input;
  const rows: string[][] = [];
  let totalRows = 0;
  let totalColumns = 0;
  let malformed = false;

  let field = '';
  let row: string[] = [];
  let rowFields = 0;
  let rowStarted = false;
  let inQuotes = false;
  let atFieldStart = true;
  let index = 0;

  const finishField = () => {
    rowFields += 1;
    if (row.length < MAX_TABLE_COLUMNS) row.push(field);
    field = '';
    atFieldStart = true;
  };
  const finishRow = () => {
    finishField();
    if (rowFields === 1 && row[0] === '') {
      // Blank line (or the empty remainder after a trailing newline): skip it.
      row = [];
      rowFields = 0;
      rowStarted = false;
      return;
    }
    totalRows += 1;
    if (rowFields > totalColumns) totalColumns = rowFields;
    if (rows.length < MAX_TABLE_ROWS) rows.push(row);
    row = [];
    rowFields = 0;
    rowStarted = false;
  };

  while (index < text.length) {
    const character = text[index]!;
    if (inQuotes) {
      rowStarted = true;
      if (character === '"') {
        if (text[index + 1] === '"') {
          field += '"';
          index += 2;
          continue;
        }
        inQuotes = false;
        index += 1;
        // A stray character after a closing quote is tolerated literally by
        // falling through to the unquoted branch on the next iteration.
        continue;
      }
      if (character === '\r') {
        field += '\n';
        index += text[index + 1] === '\n' ? 2 : 1;
        continue;
      }
      field += character;
      index += 1;
      continue;
    }

    if (character === '"' && atFieldStart) {
      inQuotes = true;
      atFieldStart = false;
      rowStarted = true;
      index += 1;
      continue;
    }
    atFieldStart = false;
    if (character === delimiter) {
      rowStarted = true;
      finishField();
      index += 1;
      continue;
    }
    if (character === '\n' || character === '\r') {
      const newlineLength = character === '\r' && text[index + 1] === '\n' ? 2 : 1;
      index += newlineLength;
      if (rowStarted || rowFields > 0 || field.length > 0) {
        finishRow();
      } else {
        atFieldStart = true;
      }
      continue;
    }
    rowStarted = true;
    field += character;
    index += 1;
  }

  if (inQuotes) malformed = true;
  if (rowStarted || rowFields > 0 || field.length > 0) finishRow();

  return {
    delimiter,
    rows,
    totalRows,
    totalColumns,
    rowsTruncated: totalRows > MAX_TABLE_ROWS,
    columnsTruncated: totalColumns > MAX_TABLE_COLUMNS,
    malformed,
  };
}

export interface TablePreviewModel {
  table: ParsedTable;
  /** True when the parser failed and the viewer shows the raw text fallback. */
  malformed: boolean;
  /** Raw source text for the malformed fallback, otherwise null. */
  fallbackText: string | null;
  /** Notices to show above the preview (malformed / truncated / capped). */
  notices: string[];
  /** True when a valid table has no rows to show. */
  empty: boolean;
}

/** Build the table preview state for one loaded file. */
export function tablePreviewModel(
  content: string,
  extension: string | null | undefined,
  truncated: boolean,
): TablePreviewModel {
  const table = parseDelimitedTable(content, tableDelimiterForExtension(extension));
  const notices: string[] = [];
  if (table.malformed) notices.push(MALFORMED_TABLE_NOTICE);
  if (truncated) notices.push(TRUNCATED_PREVIEW_NOTICE);
  if (!table.malformed) {
    const capNotice = tableTruncationNotice(table);
    if (capNotice) notices.push(capNotice);
  }
  return {
    table,
    malformed: table.malformed,
    fallbackText: table.malformed ? content : null,
    notices,
    empty: !table.malformed && table.rows.length === 0,
  };
}

/** `Showing the first 500 of 1234 rows and the first 50 of 72 columns.` */
export function tableTruncationNotice(table: ParsedTable): string | null {
  const parts: string[] = [];
  if (table.rowsTruncated) {
    parts.push(`the first ${table.rows.length} of ${table.totalRows} rows`);
  }
  if (table.columnsTruncated) {
    parts.push(`the first ${MAX_TABLE_COLUMNS} of ${table.totalColumns} columns`);
  }
  if (parts.length === 0) return null;
  return `Showing ${parts.join(' and ')}.`;
}

/** Compact dimensions label for the table preview meta row. */
export function tableShapeLabel(table: ParsedTable): string {
  const renderedColumns = table.rows.reduce((widest, row) => Math.max(widest, row.length), 0);
  const rowLabel = table.rows.length === 1 ? 'row' : 'rows';
  const columnLabel = renderedColumns === 1 ? 'column' : 'columns';
  return `${table.rows.length} ${rowLabel} × ${renderedColumns} ${columnLabel}`;
}

// ---------------------------------------------------------------------------
// Markdown / HTML preview state
// ---------------------------------------------------------------------------

export interface MarkdownPreviewModel {
  content: string;
  truncated: boolean;
  empty: boolean;
  notices: string[];
}

/** State for a Markdown preview; the caller renders `content` via MarkdownView. */
export function markdownPreviewModel(
  content: string,
  truncated: boolean,
): MarkdownPreviewModel {
  return {
    content,
    truncated,
    empty: content.length === 0,
    notices: truncated ? [TRUNCATED_PREVIEW_NOTICE] : [],
  };
}

export interface MermaidPreviewModel {
  content: string;
  truncated: boolean;
  /** True when the loaded source is blank (no diagram to render). */
  empty: boolean;
  /**
   * True when Mermaid should receive `content`; false when the file is empty
   * or truncated (a partial diagram is never rendered).
   */
  renderable: boolean;
  /** Raw source shown instead of a diagram when the read was truncated. */
  fallbackText: string | null;
  notices: string[];
}

/**
 * T104 state for a `.mmd`/`.mermaid` preview. The full file is rendered as a
 * live diagram through `MermaidDiagram`; a truncated read is never handed to
 * Mermaid (the loaded prefix is shown as raw source with a notice instead),
 * and a blank file shows the same `This file is empty.` message as the other
 * text previews. Oversized-but-complete files still go to the component,
 * which enforces Mermaid's pinned 50 000-character limit with the same
 * friendly error + raw-source fallback as a syntax error.
 */
export function mermaidPreviewModel(content: string, truncated: boolean): MermaidPreviewModel {
  const empty = content.trim().length === 0;
  return {
    content,
    truncated,
    empty,
    renderable: !empty && !truncated,
    fallbackText: truncated && content.length > 0 ? content : null,
    notices: truncated ? [MERMAID_TRUNCATED_NOTICE] : [],
  };
}

export interface HtmlPreviewModel {
  /** Untrusted HTML passed to `<iframe sandbox="" srcDoc={srcDoc}>` only. */
  srcDoc: string;
  /** Empty allow-list: no scripts, same-origin, forms, popups or top navigation. */
  sandbox: '';
  truncated: boolean;
  empty: boolean;
  notices: string[];
}

/**
 * State for a sandboxed HTML preview. The sandbox is deliberately the empty
 * string — the CSP/meta tags inside the document are untrusted and never
 * checked; the iframe allow-list is what disables scripts and navigation.
 */
export function htmlPreviewModel(content: string, truncated: boolean): HtmlPreviewModel {
  const notices = [HTML_SANDBOX_NOTICE];
  if (truncated) notices.push(TRUNCATED_PREVIEW_NOTICE);
  return {
    srcDoc: content,
    sandbox: '',
    truncated,
    empty: content.length === 0,
    notices,
  };
}

// ---------------------------------------------------------------------------
// Image / audio / video / PDF media helpers (T59 images, T83 new categories)
// ---------------------------------------------------------------------------

/** True for the image MIME types the media command is allowed to return. */
export function isPreviewImageMime(mime: string): boolean {
  return (PREVIEW_IMAGE_MIMES as readonly string[]).includes(mime.trim().toLowerCase());
}

/** True for the audio MIME types the media command is allowed to return. */
export function isPreviewAudioMime(mime: string): boolean {
  return (PREVIEW_AUDIO_MIMES as readonly string[]).includes(mime.trim().toLowerCase());
}

/** True for the video MIME types the media command is allowed to return. */
export function isPreviewVideoMime(mime: string): boolean {
  return (PREVIEW_VIDEO_MIMES as readonly string[]).includes(mime.trim().toLowerCase());
}

/** True for the PDF MIME type the media command is allowed to return. */
export function isPreviewPdfMime(mime: string): boolean {
  return (PREVIEW_PDF_MIMES as readonly string[]).includes(mime.trim().toLowerCase());
}

/**
 * True for every MIME type the media command may return (T59 images + T83
 * audio/video/PDF). Anything outside this allowlist is never turned into a
 * data URL, whatever the backend or a malformed response claims.
 */
export function isPreviewMediaMime(mime: string): boolean {
  return (
    isPreviewImageMime(mime) ||
    isPreviewAudioMime(mime) ||
    isPreviewVideoMime(mime) ||
    isPreviewPdfMime(mime)
  );
}

/** Which preview kind a media MIME belongs to (`null` outside the allowlist). */
export type PreviewMediaKind = 'image' | 'audio' | 'video' | 'pdf';

export function mediaKindForMime(mime: string): PreviewMediaKind | null {
  if (isPreviewImageMime(mime)) return 'image';
  if (isPreviewAudioMime(mime)) return 'audio';
  if (isPreviewVideoMime(mime)) return 'video';
  if (isPreviewPdfMime(mime)) return 'pdf';
  return null;
}

/**
 * Build a `data:` URL for an allowlisted preview media MIME (image, audio,
 * video or PDF) and standard padded base64. Returns `null` for anything else
 * so a malformed response can never be turned into an arbitrary data URL
 * (e.g. `text/html` is rejected; only the backend allowlist is accepted here).
 */
export function mediaDataUrl(mime: string, base64: string): string | null {
  const normalized = mime.trim().toLowerCase();
  if (!isPreviewMediaMime(normalized)) return null;
  const data = base64;
  if (data.length === 0 || data.length % 4 !== 0 || !BASE64_PATTERN.test(data)) return null;
  return `data:${normalized};base64,${data}`;
}

/**
 * Build a short-lived same-origin object URL for a QuickTime video payload.
 *
 * Chromium rejects `<video src="data:video/quicktime;base64,...">` with
 * "Unable to load URL due to content type" even though it decodes the very
 * same H.264/AAC MOV bytes through a Blob. Only `video/quicktime` uses this
 * path (all other allowlisted types play from their `data:` URL); the caller
 * revokes the URL when the preview changes or closes. Returns `null` for
 * invalid base64 or when object URLs are unavailable (caller falls back to
 * the data URL and the normal playback-error + Retry UI).
 */
export function quicktimeBlobUrl(base64: string): string | null {
  if (base64.length === 0 || base64.length % 4 !== 0 || !BASE64_PATTERN.test(base64)) return null;
  if (typeof URL === 'undefined' || typeof URL.createObjectURL !== 'function') return null;
  try {
    const binary = atob(base64);
    const bytes = new Uint8Array(binary.length);
    for (let index = 0; index < binary.length; index += 1) {
      bytes[index] = binary.charCodeAt(index);
    }
    return URL.createObjectURL(new Blob([bytes], { type: QUICKTIME_MIME }));
  } catch {
    return null;
  }
}

export interface ImageDimensions {
  width: number;
  height: number;
}

/** Metadata caption: `12.3 KB · image/png · 640 × 480 px` (dims when known). */
export function imagePreviewMeta(
  media: Pick<WorkspaceMedia, 'mime' | 'bytes'>,
  dimensions: ImageDimensions | null,
): string {
  const parts = [formatFileSize(media.bytes), media.mime];
  if (
    dimensions !== null &&
    Number.isFinite(dimensions.width) &&
    Number.isFinite(dimensions.height) &&
    dimensions.width > 0 &&
    dimensions.height > 0
  ) {
    parts.push(`${Math.round(dimensions.width)} × ${Math.round(dimensions.height)} px`);
  }
  return parts.join(' · ');
}

/**
 * Format a media duration in seconds as `m:ss` (or `h:mm:ss` past an hour).
 * Non-finite/negative values (HTMLMediaElement reports `NaN`/`Infinity` for
 * streams without a known duration) return `null` so the caption omits it.
 */
export function formatMediaDuration(seconds: number): string | null {
  if (!Number.isFinite(seconds) || seconds < 0) return null;
  const total = Math.round(seconds);
  const hours = Math.floor(total / 3600);
  const minutes = Math.floor((total % 3600) / 60);
  const secs = total % 60;
  const two = (value: number) => String(value).padStart(2, '0');
  if (hours > 0) return `${hours}:${two(minutes)}:${two(secs)}`;
  return `${minutes}:${two(secs)}`;
}

/**
 * Caption for audio/video/PDF previews: `2.4 MB · video/mp4 · 0:12` (the
 * duration is appended only when the media element reported a finite one).
 */
export function mediaPreviewMeta(
  media: Pick<WorkspaceMedia, 'mime' | 'bytes'>,
  durationSeconds: number | null,
): string {
  const parts = [formatFileSize(media.bytes), media.mime];
  const duration = durationSeconds === null ? null : formatMediaDuration(durationSeconds);
  if (duration !== null) parts.push(duration);
  return parts.join(' · ');
}

// ---------------------------------------------------------------------------
// Safe link handling inside previews
// ---------------------------------------------------------------------------

export type PreviewLinkAction =
  | { kind: 'external'; url: string }
  | { kind: 'file'; path: string }
  | { kind: 'anchor' }
  | { kind: 'blocked' };

/**
 * Classify an anchor `href` inside a preview.
 *
 *  * `http:`, `https:` and `mailto:` → `external` (opened through the shared
 *    `openExternalUrl` helper, never by letting the WebView navigate);
 *  * `#fragment` → `anchor` in the current preview;
 *  * a workspace-relative path → `file`, resolved against the current file's
 *    directory; `..` may not escape the workspace root and root-absolute,
 *    protocol-relative and backslash paths are blocked;
 *  * every other scheme (`javascript:`, `data:`, `file:`, …) → `blocked`.
 */
export function classifyPreviewLink(href: string, currentPath: string): PreviewLinkAction {
  const raw = href.trim();
  if (raw.length === 0) return { kind: 'blocked' };
  if (raw.startsWith('#')) return { kind: 'anchor' };
  if (/^(https?:|mailto:)/i.test(raw)) return { kind: 'external', url: raw };
  if (/^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(raw)) return { kind: 'blocked' };
  if (raw.startsWith('//') || raw.includes('\\')) return { kind: 'blocked' };

  const target = raw.split(/[?#]/, 1)[0] ?? '';
  if (target.length === 0) return { kind: 'anchor' };
  let decoded: string;
  try {
    decoded = decodeURIComponent(target);
  } catch {
    return { kind: 'blocked' };
  }
  if (decoded.startsWith('/') || /^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(decoded) ||
      /[\\\u0000-\u001f\u007f-\u009f\ud800-\udfff]/u.test(decoded)) return { kind: 'blocked' };

  const segments = currentPath.split('/').slice(0, -1).filter((part) => part.length > 0);
  for (const part of decoded.split('/')) {
    if (part === '' || part === '.') continue;
    if (part === '..') {
      if (segments.length === 0) return { kind: 'blocked' };
      segments.pop();
      continue;
    }
    segments.push(part);
  }
  const path = segments.join('/');
  if (path.length === 0 || path.length > 4096 || /^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(path)) {
    return { kind: 'blocked' };
  }
  return { kind: 'file', path };
}

export type PreviewDestination = PreviewLinkAction
  | { kind: 'line'; path: string; line: number; column?: number; endLine?: number }
  | { kind: 'heading'; path: string; heading: string };

/** Split the fragment before decoding either side. A literal %23 in a local
 * filename must not become a delimiter. Never reinterpret a blocked target,
 * external URL or its query as a local path. */
export function previewDestination(href: string, currentPath: string): PreviewDestination {
  const action = classifyPreviewLink(href, currentPath);
  if (action.kind !== 'anchor' && action.kind !== 'file') return action;
  const raw = href.trim();
  const hash = raw.indexOf('#');
  if (hash === -1 || hash === raw.length - 1) return action;
  let heading: string;
  try {
    heading = decodeURIComponent(raw.slice(hash + 1));
  } catch {
    return { kind: 'blocked' };
  }
  if (/[\u0000-\u001f\u007f-\u009f\ud800-\udfff]/u.test(heading)) return { kind: 'blocked' };
  const path = action.kind === 'file' ? action.path : currentPath;
  // Only an explicit fragment can denote a point in a rendered document.
  // Colons in relative paths and heading names retain their literal meaning.
  if (/^L\d+C\d+$/.test(heading)) {
    const point = filePoint('#' + heading);
    return point ? { kind: 'line', path, line: point.line, column: point.column } : { kind: 'blocked' };
  }
  // Preserve explicit source ranges. Single-line #L0 still means the first line.
  const lines = /^L(\d+)(?:-L?(\d+))?$/.exec(heading);
  if (lines?.[2]) {
    const line = Number(lines[1]);
    const endLine = Number(lines[2]);
    if (line < 1 || endLine < line || endLine > 0xffff_ffff) return { kind: 'blocked' };
    if (endLine > line) return { kind: 'line', path, line, endLine };
  }
  if (lines && Number(lines[1]) <= 0xffff_ffff) {
    return { kind: 'line', path, line: Math.max(1, Number(lines[1])) };
  }
  return { kind: 'heading', path, heading };
}
