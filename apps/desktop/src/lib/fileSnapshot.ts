import { validNativeTicket, type WorkspaceFileContent } from '../contract';
import { isMediaPreviewKind, previewKindByExtension, type FilePreviewKind } from './fileKind';
import { completeFileText, filePaths, matchesFileLabel } from './filePathCopy';
import { requestedSourceLine } from './sourceRanges';
import type { SourcePoint } from './sourceJumpHistory';
import { splitFileLines } from './files';
import { validTabPath } from './fileTabs';
import type { TreePosition } from './fileTree';

/** Only a deliberate preview from a visible row can keep its own live
 * listing. Never infer this from a saved path or a viewer snapshot. */
export interface DockTreePosition extends TreePosition {
  readonly beside?: true;
  /** A complete, unpaged listing without directory support still allows
   * immediate return and Refresh while the replacement listing loads. */
  readonly unpaged?: true;
}

export interface FileSnapshot extends SourcePoint {
  file: WorkspaceFileContent;
}

/** The identity of this object, not the path, determines which request may
 * publish. A close leaves a pathless placeholder until an explicit choice. */
export type DockRead =
  | { phase: 'loading' | 'failed'; path: string }
  | { phase: 'closed'; path: null };

export function canPreviewSource(workspace: string, path: string) {
  if (!validTabPath(path) || !filePaths(workspace, path)) return false;
  const name = path.slice(path.lastIndexOf('/') + 1);
  return !/\.(?:docx?|xlsx?|pptx?|od[pts]|rtf)$/i.test(name) &&
    !isMediaPreviewKind(previewKindByExtension({ name, binary: false, extension: null }));
}

export function sourceFromRead(workspace: string, path: string, file: WorkspaceFileContent): FileSnapshot | null {
  if (!canPreviewSource(workspace, path) || file?.path !== path || !matchesFileLabel(file) ||
      (file.extension !== null && typeof file.extension !== 'string')) return null;
  const source = snapshotFile(file, previewKindByExtension(file));
  return source ? { file: source, line: 1 } : null;
}

// The modal already paid for one full set of source rows. Bound the second
// rendering alongside an active conversation, even for a file of just LFs.
const MAX_LINES = 8192;

export function snapshotLineCount(content: string): number {
  let lines = 1;
  for (let i = 0; i + 1 < content.length; i++) {
    if (content.charCodeAt(i) === 10 && ++lines > MAX_LINES) break;
  }
  return lines;
}

/** A single complete, one-based line in this particular displayed file. */
export function requestedSnapshotLine(value: string, count: number) {
  return count > MAX_LINES ? null : requestedSourceLine(value, count);
}

/** Only normal, complete, owner-checked local previews. Neither native ticket
 * nor any other extra data on the original IPC response travels to the dock. */
export function snapshotFile(file: WorkspaceFileContent, kind: FilePreviewKind): WorkspaceFileContent | null {
  if (!validNativeTicket(file.copy_ticket) || !validTabPath(file.path) || !matchesFileLabel(file) ||
      previewKindByExtension({ name: file.name, binary: false, extension: null }) !== kind ||
      !Number.isSafeInteger(file.mtime_ms) || file.mtime_ms <= 0) return null;
  const content = completeFileText(file, kind);
  if (!content || snapshotLineCount(content) > MAX_LINES) return null;
  const { name, dir, path, size, mtime_ms } = file;
  return Object.freeze({
    name, dir, path, size, mtime_ms, content, truncated: false, binary: false,
    language: null, extension: null,
  });
}

export interface SnapshotSelection {
  snapshot: FileSnapshot;
  first: number;
  last: number;
  column?: number;
}

export function validSnapshotColumn(text: string | undefined, column: number) {
  return text !== undefined && Number.isSafeInteger(column) && column > 0 &&
    column <= text.length && !/[\uDC00-\uDFFF]/.test(text.charAt(column - 1));
}

/** A highlight may follow a selection into the viewer only after the normal
 * foreground read confirms the exact complete source and revision. */
export function matchesSnapshotSelection(
  workspace: string, file: WorkspaceFileContent, { snapshot, first, last, column }: SnapshotSelection,
): boolean {
  const original = snapshot.file;
  if (file.path !== original.path || file.mtime_ms !== original.mtime_ms ||
      file.size !== original.size || file.content !== original.content ||
      !Number.isSafeInteger(first) || !Number.isSafeInteger(last) || first <= 0 || last < first ||
      last > snapshotLineCount(original.content) || !sourceFromRead(workspace, original.path, file)) return false;
  return column === undefined || (first === last && validSnapshotColumn(splitFileLines(file.content)[first - 1], column));
}

/** Transfer a visual location only. Never use rendered text as file contents,
 * even if a selected row, a Find match or the viewport was manipulated. */
export function snapshotLine(panel: HTMLElement): number | null {
  const root = panel.querySelector<HTMLElement>('.file-viewer-code');
  const scroll = root?.closest<HTMLElement>('.file-viewer-code-wrap');
  if (!root || !scroll || !root.children.length || root.closest('[hidden], [inert]')) return null;
  const visible = scroll.getBoundingClientRect();
  const selected = root.querySelector<HTMLElement>('.file-viewer-line[data-selected]') ??
    root.querySelector<HTMLElement>('.file-viewer-line[data-jump]');
  if (selected) {
    const rect = selected.getBoundingClientRect();
    const line = Number(selected.dataset.line);
    if (Number.isSafeInteger(line) && line >= 1 && line <= MAX_LINES &&
        rect.top >= visible.top && rect.top < visible.bottom && root.children.item(line - 1) === selected) return line;
  }
  let low = 0, high = root.children.length - 1;
  const middle = (visible.top + visible.bottom) / 2;
  while (low < high) {
    const index = Math.floor((low + high) / 2);
    if (root.children.item(index)!.getBoundingClientRect().bottom < middle) low = index + 1;
    else high = index;
  }
  const row = root.children.item(low);
  return low < MAX_LINES && row?.classList.contains('file-viewer-line') &&
    row.getAttribute('data-line') === String(low + 1)
    ? low + 1 : 1;
}
