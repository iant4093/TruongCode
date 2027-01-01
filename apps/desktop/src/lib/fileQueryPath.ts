import type { WorkspaceFileMatch } from '../contract';
import { fileQueryTarget, type FileQuery } from './files';
import { diagnosticFile } from './lspDiagnostic';

type FullFileQuery = FileQuery & { literal?: string };

/** undefined is a normal fuzzy search. null is an absolute or qualified
 * path we must not search. A valid full path supplies only a relative
 * search term, never a destination for a file action. */
export function fullFileQuery(workspace: string | undefined, raw: string): FullFileQuery | null | undefined {
  // A hidden leading mark must not disguise an otherwise absolute path
  // as a regular query. Never accept the stripped spelling as a target.
  const text = raw.trim().replace(/^[\s\p{Cc}\p{Cf}\p{Cs}]+/u, '');
  if (!/^(?:[a-z]:)?[\\/]/i.test(text)) {
    // Preserve the existing single-letter filename with a line suffix on
    // Unix. On Windows this could also mean a drive-relative path.
    if (workspace?.startsWith('/') && !workspace.startsWith('//') && /^[a-z]:\d+$/i.test(text)) return;
    return /^(?:file:|[a-z]:|[a-z][a-z+.\d-]*:\/\/)/i.test(text) ? null : undefined;
  }
  if (!workspace || text !== raw || text.length > 8192 || /^[\\/]{2}[?.][\\/]/.test(text)) return null;
  const target = fileQueryTarget(text);
  // Do not trim whitespace or controls off a name to find another file.
  if (target.line !== undefined && !/^(?::\d+(?::\d+)?|#L\d+(?:C\d+|-L\d+)?)$/.test(text.slice(target.query.length))) {
    return null;
  }
  const query = diagnosticFile(workspace, target.query);
  if (!query) return null;
  const literal = target.line !== undefined && diagnosticFile(workspace, text);
  return { ...target, query, ...(literal && { literal }) };
}

/** Prefer an actual file named "guide#L7" to a jump in "guide". Never
 * substitute a fuzzy neighbor, even if the requested file was omitted. */
export function exactFileRows(target: FullFileQuery, rows: readonly WorkspaceFileMatch[]) {
  const name = target.literal && rows.some(row => row.path === target.literal) ? target.literal : target.query;
  const hits = rows.filter(row => row.path === name);
  return hits.length === 1 ? hits : [];
}
