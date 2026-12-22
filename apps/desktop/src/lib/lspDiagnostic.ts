import type { LspDiagnostic, WorkspaceFileContent } from '../contract';
import { validTabPath } from './fileTabs';
import { splitFileLines } from './files';

type Reports = Record<string, LspDiagnostic[]>;
export const DIAGNOSTIC_FILES = 32;
export const DIAGNOSTIC_ROWS = 32;
const MAX_PATH = 8192;

const unsafe = /[\p{Cc}\p{Cf}\p{Zl}\p{Zp}\uD800-\uDFFF]/u;
const drive = /^[a-z]:\//i;
const asciiFold = (value: string) => value.replace(/[A-Z]/g, (c) => c.toLowerCase());

function nativePath(raw: string): string | null {
  if (!raw || raw.length > MAX_PATH || raw.trim() !== raw || unsafe.test(raw)) return null;
  const path = raw.replace(/\\/g, '/');
  if (path.startsWith('//?/UNC/')) return '//' + path.slice(8);
  if (path.startsWith('//?/')) return drive.test(path.slice(4)) ? path.slice(4) : null;
  return path.startsWith('//./') ? null : path;
}

function safePart(part: string, windows: boolean): boolean {
  return !!part && part !== '.' && part !== '..' && !part.includes(':') &&
    (!windows || (!/[<>|"?*]|[. ]$/.test(part) &&
      !/^(?:aux|con|prn|nul|com[1-9¹²³]|lpt[1-9¹²³])(?:\.|$)/i.test(part)));
}

/** Resolve names for display only. A read still passes the runtime and native file guard. */
export function diagnosticFile(workspace: string, path: string): string | null {
  const root = nativePath(workspace);
  const file = nativePath(path);
  if (!root || !file) return null;
  const windows = drive.test(root) || root.startsWith('//');
  if (!windows && (!root.startsWith('/') || workspace.includes('\\') || path.includes('\\'))) return null;
  const prefix = root.endsWith('/') ? root : root + '/';
  const parts = prefix.slice(drive.test(root) ? 3 : windows ? 2 : 1, -1);
  if ((root.startsWith('//') && !parts.includes('/')) ||
      (parts && !parts.split('/').every((part) => safePart(part, windows)))) return null;
  let relative = file;
  if (drive.test(file) || file.startsWith('/')) {
    const candidate = file.slice(0, prefix.length);
    if (windows ? asciiFold(candidate) !== asciiFold(prefix) : candidate !== prefix) return null;
    relative = file.slice(prefix.length);
  }
  return validTabPath(relative) && relative.split('/').every((part) => safePart(part, windows)) ? relative : null;
}

// A language server may include full commands, multiline messages or paths
// with spaces. As in the TUI, stop at an absolute path instead of guessing its end.
function visibleText(raw: unknown, limit: number): string {
  if (typeof raw !== 'string') return '';
  const text = raw.slice(0, limit * 2 + 2);
  const match = /(?:^|[^\p{L}\p{N}_.-])(?:[a-z]:|file:|\.\.)?[\\/]/iu.exec(text);
  const safe = (match ? text.slice(0, match.index) + ' [path omitted]' : text)
    .replace(/[\s\p{Cc}\p{Cf}\uD800-\uDFFF]+/gu, ' ').trim();
  const chars = Array.from(safe);
  return chars.length > limit ? chars.slice(0, limit).join('') + '…' : safe;
}

function coordinate(value: number): boolean {
  return Number.isInteger(value) && value >= 1 && value <= 0xffff_ffff;
}

export function updateDiagnostics(previous: Reports, path: string, rows: LspDiagnostic[]): Reports {
  if (typeof path !== 'string' || !path || path.length > MAX_PATH || !Array.isArray(rows)) return previous;
  const current: LspDiagnostic[] = [];
  for (const row of rows.slice(0, 256)) {
    if (!row || typeof row.path !== 'string' || row.path.length > MAX_PATH ||
        !coordinate(row.line) || !coordinate(row.column) ||
        !['error', 'warning', 'information', 'hint'].includes(row.severity)) continue;
    const message = visibleText(row.message, 320);
    if (!message) continue;
    const source = visibleText(row.source, 48);
    const code = visibleText(row.code, 48);
    current.push({
      path: row.path, line: row.line, column: row.column, severity: row.severity, message,
      ...(source && { source }), ...(code && { code }),
    });
    if (current.length === DIAGNOSTIC_ROWS) break;
  }
  const retained = Object.entries(previous).filter(([key, list]) => key !== path && list.length);
  return Object.fromEntries([[path, current], ...retained.slice(0, DIAGNOSTIC_FILES - 1)]);
}

export interface DiagnosticTarget {
  report: string;
  row: LspDiagnostic;
}

export function diagnosticLocation(workspace: string, reports: Reports, { report, row }: DiagnosticTarget) {
  const path = diagnosticFile(workspace, report);
  if (!path || !Object.hasOwn(reports, report) || !reports[report]?.includes(row) ||
      !coordinate(row.line) || !coordinate(row.column) || diagnosticFile(workspace, row.path) !== path) return null;
  // integrations/lsp/protocol.rs converts both LSP offsets to one-based
  // values. FileSource uses these exact UTF-16 columns for grapheme highlighting.
  return { path, line: row.line, column: row.column };
}

export async function diagnosticSource(
  file: WorkspaceFileContent, path: string, row?: LspDiagnostic,
): Promise<boolean> {
  if (file.path !== path || file.binary || file.office) return false;
  // Keep format-specific preview code out of the startup bundle. A source
  // jump must never trigger an independent image, video or PDF request.
  const { isMediaPreviewKind, previewKindForFile } = await import('./filePreview');
  if (isMediaPreviewKind(previewKindForFile(file))) return false;
  if (!row) return true;
  const lines = splitFileLines(file.content);
  const line = lines[row.line - 1];
  return line !== undefined && row.column <= line.length + 1 &&
    !(file.truncated && row.line === lines.length && !file.content.endsWith('\n'));
}
