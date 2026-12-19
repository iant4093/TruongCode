// T17 Quick Open + read-only file viewer helpers (pure).
import type { WorkspaceFileContent, WorkspaceFileMatch } from '../contract';

/** Keep a jump target separate from the host-supplied workspace path.
 * Parse only search text so a real filename ending in :12 stays addressable. */
export function fileQueryTarget(raw: string): { query: string; line?: number } {
  const query = raw.trim();
  const suffix = /(?:#L|:)(\d+)$/.exec(query);
  if (!suffix || suffix.index === 0) return { query };
  const line = Number(suffix[1]);
  if (!Number.isSafeInteger(line) || line > 0xffff_ffff) return { query };
  return { query: query.slice(0, suffix.index).trim(), line: Math.max(1, line) };
}

/** Human file size: `512 B`, `1.4 KB`, `… MiB` for larger files. */
export function formatFileSize(bytes: number): string {
  const safe = Number.isFinite(bytes) ? Math.max(0, Math.trunc(bytes)) : 0;
  if (safe < 1024) return `${safe} B`;
  if (safe < 1024 * 1024) {
    const kb = safe / 1024;
    return `${kb >= 100 ? Math.round(kb) : kb.toFixed(1)} KB`;
  }
  const mb = safe / (1024 * 1024);
  return `${mb >= 100 ? Math.round(mb) : mb.toFixed(1)} MB`;
}

/** Split viewer content into display lines (no phantom trailing empty line). */
export function splitFileLines(content: string): string[] {
  if (content.length === 0) return [''];
  const lines = content.split(/\r?\n/);
  if (lines.length > 1 && lines[lines.length - 1] === '') lines.pop();
  return lines;
}

/** Short label for the viewer header: language if known, else extension, else "Plain text". */
export function viewerLanguageLabel(file: Pick<WorkspaceFileContent, 'language' | 'extension'> | null): string {
  if (file === null) return 'Plain text';
  if (file.language !== null) return file.language;
  // T104: the Rust host has no language hint for Mermaid files yet; label
  // `.mmd`/`.mermaid` as Mermaid in the viewer header (the preview kind is
  // detected frontend-side, so no backend change is required).
  const extension = (file.extension ?? '').toLowerCase();
  if (extension === 'mmd' || extension === 'mermaid') return 'Mermaid';
  return file.extension ? file.extension.toUpperCase() : 'Plain text';
}

/** Quick Open footer count label. */
export function quickOpenCountLabel(count: number, query: string): string {
  const noun = count === 1 ? 'file' : 'files';
  if (query.trim().length === 0) return `${count} workspace ${noun}`;
  return `${count} ${noun} matching “${query.trim()}”`;
}

/** Footer for the empty state: helpful, honest hint. */
export function quickOpenEmptyLabel(query: string): string {
  return query.trim().length === 0
    ? 'This workspace has no searchable files.'
    : `No files match “${query.trim()}”`;
}

/** Accessible option id for a Quick Open row. */
export function quickOpenOptionId(index: number): string {
  return `quick-open-option-${index}`;
}

/** Subtitle pieces: directory (with trailing slash) + file name. */
export function fileMatchParts(match: WorkspaceFileMatch): { dir: string; name: string } {
  return { dir: match.dir.length > 0 ? `${match.dir}/` : '', name: match.name };
}
