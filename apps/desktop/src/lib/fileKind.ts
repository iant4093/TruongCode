import type { WorkspaceFileContent } from '../contract';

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

const MARKDOWN_EXTENSIONS = new Set(['md', 'markdown', 'mdx']);
const MERMAID_EXTENSIONS = new Set(['mmd', 'mermaid']);
const TABLE_EXTENSIONS = new Set(['csv', 'tsv', 'tab']);
const HTML_EXTENSIONS = new Set(['html', 'htm']);
const IMAGE_EXTENSIONS = new Set(['png', 'jpg', 'jpeg', 'gif', 'webp', 'bmp', 'svg']);
const AUDIO_EXTENSIONS = new Set(['mp3', 'wav', 'm4a', 'ogg', 'flac']);
const VIDEO_EXTENSIONS = new Set(['mp4', 'm4v', 'webm', 'mov']);
const PDF_EXTENSIONS = new Set(['pdf']);
/** Preview kinds whose Preview mode renders binary media via `read_workspace_media`. */
const MEDIA_PREVIEW_KINDS: ReadonlySet<FilePreviewKind> = new Set<FilePreviewKind>([
  'image',
  'audio',
  'video',
  'pdf',
]);
/** Preview kinds that are text-based and safe to auto-refresh on a stat change. */
export function extensionFromName(name: string): string {
  const dot = name.lastIndexOf('.');
  if (dot <= 0 || dot === name.length - 1) return '';
  return name.slice(dot + 1).toLowerCase();
}

/** Shared by the file viewer and source navigation. Classifying a
 * filename must not load the viewer, parse a document or start a read. */
export function previewKindByExtension(
  file: Pick<WorkspaceFileContent, 'name' | 'extension' | 'binary'>,
): Exclude<FilePreviewKind, 'office'> {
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

/**
 * True for Preview kinds that fetch the file through `read_workspace_media`
 * (images, audio, video, PDF). Their data is always an opaque data URL built
 * from an allowlisted MIME + standard padded base64.
 */
export function isMediaPreviewKind(kind: FilePreviewKind): boolean {
  return MEDIA_PREVIEW_KINDS.has(kind);
}
