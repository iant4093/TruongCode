import { validNativeTicket, type WorkspaceFileContent } from '../contract';
import { previewKindByExtension, type FilePreviewKind } from './fileKind';
import { completeFileText, matchesFileLabel } from './filePathCopy';
import { validTabPath } from './fileTabs';

export interface FileSnapshot {
  file: WorkspaceFileContent;
  line: number;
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
  if (!/^[1-9][0-9]{0,3}$/.test(value) || count > MAX_LINES || !Number.isSafeInteger(count)) return null;
  const line = Number(value);
  return line <= count ? line : null;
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
