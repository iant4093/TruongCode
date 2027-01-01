// T17 Quick Open + read-only file viewer helpers (pure).
import type { WorkspaceFileContent, WorkspaceFileMatch } from '../contract';
import { filePoint } from './fileLocation';

export type FileQuery = { query: string; line?: number; column?: number; endLine?: number };

/** Keep a jump target separate from the host-supplied workspace path.
 * Parse only search text so a real filename ending in :12 stays addressable. */
export function fileQueryTarget(raw: string): FileQuery {
  const query = raw.trim();
  const range = /#L(\d+)-L(\d+)$/.exec(query);
  if (range) {
    const name = query.slice(0, range.index).trim();
    const line = Number(range[1]);
    const endLine = Number(range[2]);
    if (!name || line < 1 || endLine < line || endLine > 0xffff_ffff) return { query };
    return endLine > line ? { query: name, line, endLine } : { query: name, line };
  }
  const point = filePoint(query);
  if (point !== undefined) {
    if (!point || !point.index || /^[a-z]:[^/\\]/i.test(query)) return { query };
    const name = query.slice(0, point.index).trim();
    if (!name || (query[point.index] === ':' && /:\d*$/.test(name))) return { query };
    return { query: name, line: point.line, column: point.column };
  }
  const suffix = /(?:#L|:)(\d+)$/.exec(query);
  if (!suffix || suffix.index === 0) return { query };
  if (query[suffix.index] === ':' && /:(?:[+-]\d+)?$/.test(query.slice(0, suffix.index))) return { query };
  const line = Number(suffix[1]);
  if (!Number.isSafeInteger(line) || line > 0xffff_ffff) return { query };
  return { query: query.slice(0, suffix.index).trim(), line: Math.max(1, line) };
}

/** Resolve against the actual result, never a path derived from search
 * text. A POSIX file named "notes:2:4" may be returned alongside "notes"
 * and "notes:2". Their destinations are respectively no jump, line 2
 * column 4, and line 4 of the literal file "notes:2". */
export function fileQueryPosition(raw: string, target: FileQuery, file: WorkspaceFileMatch) {
  const { line, column } = target;
  if (line === undefined) return;
  const name = raw.trim().replaceAll('\\', '/').replace(/^\.\//, '');
  const exact = (value: string) => value === file.path || value === file.name;
  if (exact(name)) return;
  if (column !== undefined && /:\d+$/.test(name) && exact(name.slice(0, name.lastIndexOf(':')))) {
    return { line: column, column: undefined, label: 'Line ' + column };
  }
  if (target.endLine !== undefined) {
    return { line, endLine: target.endLine, label: 'Lines ' + line + '–' + target.endLine };
  }
  return { line, column, label: 'Line ' + line + (column === undefined ? '' : ', column ' + column) };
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
