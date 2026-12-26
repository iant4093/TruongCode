import type {
  DefinitionLocation, FileDefinitions, FileLocationQuery, OpenedDefinition, PermissionRequest, WorkspaceFileContent,
} from '../contract';
import { validOutlineTicket } from './fileOutline';
import { completeFileText, matchesFileLabel } from './filePathCopy';
import { previewKindByExtension } from './fileKind';
import { splitFileLines } from './files';
import { visibleWorkspacePath } from './visiblePath';

type Position = { line: number; column: number };

export type LookupKind = 'definition' | FileLocationQuery['kind'];
export const lookupKinds = [
  { kind: 'definition', name: 'Definitions', shortcut: 'F12', keys: 'F12' },
  { kind: 'implementation', name: 'Implementations', shortcut: 'Ctrl+F12', keys: 'Control+F12' },
  { kind: 'references', name: 'References', shortcut: 'Shift+F12', keys: 'Shift+F12' },
] as const;

export function lookupNames(kind: LookupKind) {
  const singular = kind === 'references' ? 'reference' : kind;
  const plural = singular + 's';
  return { singular, plural, title: plural[0].toUpperCase() + plural.slice(1) };
}

function bounded(point: Position) {
  return Number.isSafeInteger(point.line) && point.line > 0 && point.line <= 512 * 1024 &&
    Number.isSafeInteger(point.column) && point.column > 0 && point.column <= 8193;
}

function validPoint(lines: readonly string[], point: Position) {
  const text = lines[point.line - 1];
  return bounded(point) && !!text && point.column <= text.length &&
    !/[\uDC00-\uDFFF]/.test(text.charAt(point.column - 1));
}

export function definitionPoint(lines: readonly string[], value: string): Position | null {
  const match = /^(\d{1,6}):(\d{1,4})$/.exec(value);
  if (!match) return null;
  const point = { line: Number(match[1]), column: Number(match[2]) };
  return validPoint(lines, point) ? point : null;
}

/** Get the ordered start from the actual source row. Count DOM UTF-16
 * offsets across syntax spans, never the line number or visual wrap width. */
export function selectedPoint(panel: HTMLElement, lines: readonly string[]): string {
  const root = panel.querySelector('.file-viewer-code');
  if (!root) return '';
  const selected = panel.ownerDocument.getSelection();
  if (selected && !selected.isCollapsed) {
    if (selected.rangeCount !== 1) return '';
    const range = selected.getRangeAt(0);
    const parent = (node: Node) => (node instanceof Element ? node : node.parentElement)?.closest('.file-viewer-text');
    const code = parent(range.startContainer);
    if (!code || code !== parent(range.endContainer) || !root.contains(code)) return '';
    const line = Number(code.parentElement?.dataset.line);
    const text = lines[line - 1];
    if (!text || text !== code.textContent) return '';
    const before = range.cloneRange();
    before.selectNodeContents(code);
    before.setEnd(range.startContainer, range.startOffset);
    const column = before.toString().length + 1;
    return validPoint(lines, { line, column }) ? line + ':' + column : '';
  }
  const focus = panel.ownerDocument.activeElement?.closest('.file-viewer-line');
  const row = focus && root.contains(focus) ? focus :
    root.querySelector('.file-viewer-line[data-selected]') ?? root.querySelector('.file-viewer-line[data-jump]');
  if (!row) return '';
  const line = Number(row.getAttribute('data-line'));
  const text = lines[line - 1];
  if (!text || row.querySelector('.file-viewer-text')?.textContent !== text) return '';
  const initial = row.hasAttribute('data-jump') && root.getAttribute('data-source-column');
  const column = initial ? Number(initial) : text.search(/\S/u) + 1;
  return validPoint(lines, { line, column }) ? line + ':' + column : '';
}

export function definitionPath(workspace: string, path: string): boolean {
  return visibleWorkspacePath(workspace, path) &&
    !/\.(?:doc[xm]?|xls[xm]?|ppt[xm]?|od[tsp]|pdf|pages|numbers)$/i.test(path);
}

export function definitionApproval(
  permission: PermissionRequest | null | undefined, session: string, workspace: string, path: string,
  kind: LookupKind = 'definition',
): boolean {
  if (permission?.session_id !== session || permission.action !== 'read' || typeof permission.target !== 'string') return false;
  const prefix = workspace.replaceAll('\\', '/').replace(/\/$/, '') + '/';
  const { singular, plural } = lookupNames(kind);
  if (permission.description === 'Send the displayed source to its configured local language server to find ' + plural + '.') {
    return permission.target === prefix + path;
  }
  return permission.description === 'Read a local ' + singular + ' returned by the configured language server.' &&
    permission.target.startsWith(prefix) && definitionPath(workspace, permission.target.slice(prefix.length));
}

export function definitionRows(
  value: FileDefinitions, workspace: string, path: string, lines: readonly string[],
): FileDefinitions | null {
  if (!value || typeof value.truncated !== 'boolean' || !Array.isArray(value.locations) || value.locations.length > 128) return null;
  const ids = new Set<string>();
  const files = new Set<string>();
  const seen = new Set<string>();
  const locations: DefinitionLocation[] = [];
  for (const row of value.locations) {
    if (!row || !validOutlineTicket(row.id) || ids.has(row.id) || !bounded(row) ||
      !definitionPath(workspace, row.path) || (row.path === path && !validPoint(lines, row))) return null;
    const { id, path: target, line, column } = row;
    const key = target + ':' + line + ':' + column;
    if (seen.has(key)) return null;
    ids.add(id);
    files.add(target);
    if (files.size > 8) return null;
    seen.add(key);
    locations.push({ id, path: target, line, column });
  }
  return { locations, truncated: value.truncated };
}

export function verifiedDefinition(
  value: OpenedDefinition, source: WorkspaceFileContent, row: DefinitionLocation, workspace: string,
): OpenedDefinition | null {
  const file = value?.file;
  const name = row.path.slice(row.path.lastIndexOf('/') + 1);
  const extension = name.includes('.') ? name.slice(name.lastIndexOf('.') + 1) : null;
  if (!file || file.path !== row.path || !definitionPath(workspace, row.path) ||
      value.line !== row.line || value.column !== row.column || !matchesFileLabel(file) ||
      !Number.isSafeInteger(file.mtime_ms) || file.office !== undefined ||
      (file.language !== null && (typeof file.language !== 'string' || file.language.length > 64 ||
        /[\p{Cc}\p{Cf}\p{Zl}\p{Zp}\p{Cs}\/\\]/u.test(file.language))) || file.extension !== extension ||
      (file.outline_ticket !== undefined && !validOutlineTicket(file.outline_ticket)) ||
      !completeFileText(file, previewKindByExtension(file)) || !validPoint(splitFileLines(file.content), row)) return null;
  if (source.path === row.path && (source.content !== file.content || source.size !== file.size ||
      source.mtime_ms !== file.mtime_ms)) return null;
  return { file, line: row.line, column: row.column };
}
