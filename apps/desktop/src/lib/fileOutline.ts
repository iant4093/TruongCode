import type { FileSymbol, FileSymbols, PermissionRequest, WorkspaceFileContent } from '../contract';
import type { LookupKind } from './fileDefinition';
import { splitFileLines } from './files';

const kinds = new Set([
  'file', 'module', 'namespace', 'package', 'class', 'method', 'property', 'field', 'constructor', 'enum',
  'interface', 'function', 'variable', 'constant', 'string', 'number', 'boolean', 'array', 'object', 'key',
  'null', 'enum_member', 'struct', 'event', 'operator', 'type_parameter',
]);
const changed = 'The source or chat changed. Refresh the file to see its symbols.';
const unavailable = 'The configured language server is unavailable.';
const retryStartup = (action: string) =>
  `${unavailable} Check that it’s installed, then choose “${action}” to try starting it again.`;
const failures = new Set([
  changed,
  'Reading this file for a symbol lookup was not approved.',
  'No configured language server supports this operation for the file.',
  'The file changed during the lookup. Retry using the latest contents.',
  'The language server did not respond in time.',
  'The language server could not complete the lookup.',
  'The language server returned an invalid response.',
]);

export function outlineError(reason: unknown): string {
  if (reason === unavailable) return retryStartup('Load file symbols');
  return typeof reason === 'string' && failures.has(reason)
    ? reason : 'Could not load file symbols. Refresh this file and try again.';
}

const definitionErrors = new Set([
  'Reading the source for a definition lookup was not approved.',
  'Reading the source for an implementation lookup was not approved.',
  'Reading the source for a reference lookup was not approved.',
  'The location changed or expired. Run the lookup again.',
  'The definition changed or expired. Find definitions again.',
  'Use a valid one-based line and UTF-16 character in this file.',
  'Too many searches are running. Try again.',
  'The search changed. Try again.',
]);

export function definitionError(reason: unknown, kind: LookupKind = 'definition'): string {
  const operation = kind === 'references' ? 'reference' : kind;
  if (reason === unavailable) return retryStartup('Find ' + operation + 's');
  if (reason === changed) return 'The source or chat changed. Refresh the file before finding ' + operation + 's.';
  if (reason === 'Use a readable UTF-8 workspace file of at most 2 MiB.') return 'The source is unavailable.';
  return typeof reason === 'string' && (definitionErrors.has(reason) || failures.has(reason))
    ? reason : operation[0].toUpperCase() + operation.slice(1) + ' lookup failed. Check the file and try again.';
}

export function validOutlineTicket(value: unknown): value is string {
  return typeof value === 'string' && value.length === 36 &&
    /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/.test(value) && !/^0+(?:-0+)+$/.test(value);
}

/** Only this lookup's own read may keep a pending request alive behind the
 * native permission dialog. This match never answers a permission request. */
export function outlineReadApproval(
  request: PermissionRequest | null | undefined, session: string, workspace: string, path: string,
): boolean {
  return request?.action === 'read' && request.session_id === session &&
    request.description === 'Send the displayed source to its configured local language server to list symbols.' &&
    request.target === workspace.replaceAll('\\', '/').replace(/\/$/, '') + '/' + path;
}

const inRange = (n: number, min: number, max: number) => Number.isSafeInteger(n) && n >= min && n <= max;
const unsafeName = /[\p{Cc}\p{Cs}\u061c\u200b\u200e\u200f\u2028-\u202e\u2060-\u206f\ufeff]/u;

/** Accept only display data and positions in the exact loaded document.
 * Language server positions are one-based UTF-16. Never follow a returned URI. */
export function fileOutline(result: FileSymbols, file: WorkspaceFileContent): FileSymbols | null {
  if (!Array.isArray(result?.symbols) || result.symbols.length > 128 || typeof result.truncated !== 'boolean') return null;
  const lines = splitFileLines(file.content);
  const encoder = new TextEncoder();
  const symbols: FileSymbol[] = [];
  let maxDepth = 0;
  for (const row of result.symbols) {
    if (!row || typeof row.name !== 'string' || !row.name || row.name.length > 192 ||
        row.name.trim() !== row.name || unsafeName.test(row.name) || encoder.encode(row.name).length > 192 ||
        !kinds.has(row.kind) || !inRange(row.depth, 0, maxDepth) ||
        !inRange(row.line, 1, lines.length) || !inRange(row.end_line, row.line, lines.length)) return null;
    const { name, kind, depth, line, column, end_line } = row;
    const text = lines[line - 1]!;
    if (!inRange(column, 1, Math.min(text.length + 1, 8193)) ||
        /[\uDC00-\uDFFF]/.test(text.charAt(column - 1))) return null;
    symbols.push({ name, kind, depth, line, column, end_line });
    maxDepth = Math.min(16, depth + 1);
  }
  return { symbols, truncated: result.truncated };
}
