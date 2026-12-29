import { validNativeTicket, type WorkspaceFileContent } from '../contract';
import { previewKindByExtension } from './fileKind';
import { completeFileText, matchesFileLabel } from './filePathCopy';

interface Revision { size: number; modified: number }

/** The surrounding position cache already keys by workspace, root chat and
 * path. Keep only numeric geometry and file metadata in that cache. */
export interface MarkdownPosition extends Revision {
  indices: number[];
  offset: number;
}

export function markdownRevision(file: WorkspaceFileContent): Revision | undefined {
  const { size, mtime_ms: modified } = file;
  if (!Number.isSafeInteger(modified) || modified <= 0 || !validNativeTicket(file.copy_ticket) ||
      !matchesFileLabel(file) || (file.extension !== null && typeof file.extension !== 'string') ||
      previewKindByExtension(file) !== 'markdown' ||
      previewKindByExtension({ name: file.name, extension: null, binary: false }) !== 'markdown' ||
      !completeFileText(file, 'markdown')) return;
  return { size, modified };
}

// Frontmatter adds a body around the rendered Markdown. Mermaid splits
// that body into segments. Lists can then contain many wrapped items.
const GROUP = '.md-body, [data-md-segment], ul, ol';
const MAX_DEPTH = 4;

function layout(view: HTMLElement) {
  const root = view.querySelector('[data-markdown-preview] > .md-body');
  if (!root?.isConnected || root.closest('[hidden],[inert]')) return;
  const box = view.getBoundingClientRect();
  if (box.height <= 0) return;
  const zoom = view.currentCSSZoom || (view.offsetWidth && box.width / view.offsetWidth) || 1;
  return { root, box, zoom };
}

/** Locate the first visible block without walking every paragraph or
 * measuring the contents of diagrams, images, code fences or Find marks. */
export function captureMarkdownPosition(view: HTMLElement, revision: Revision): MarkdownPosition | undefined {
  if (view.scrollTop <= 0) return;
  const frame = layout(view);
  if (!frame) return;
  const { box, zoom } = frame;
  let group = frame.root;
  const indices: number[] = [];
  for (let depth = 0; depth < MAX_DEPTH; depth++) {
    const rows = group.children;
    let lo = 0, hi = rows.length;
    while (lo < hi) {
      const mid = (lo + hi) >>> 1;
      const block = rows[mid]!;
      // A Markdown segment uses display: contents. Its own box is empty.
      const end = block.hasAttribute('data-md-segment') ? block.lastElementChild ?? block : block;
      if (end.getBoundingClientRect().bottom <= box.top + 0.5) lo = mid + 1;
      else hi = mid;
    }
    const row = rows[lo];
    if (!row) return;
    indices.push(lo);
    if (depth + 1 < MAX_DEPTH && row.matches(GROUP)) {
      group = row;
      continue;
    }
    const rect = row.getBoundingClientRect();
    if (rect.height <= 0 || rect.top >= box.bottom) return;
    return { size: revision.size, modified: revision.modified, indices, offset: (rect.top - box.top) / zoom };
  }
}

/** Restore synchronously during mount. Subsequent scrolling and navigation
 * always belong to the reader. A shorter block must remain on screen. */
export function markdownScrollTop(view: HTMLElement, revision?: Revision, saved?: MarkdownPosition): number | undefined {
  if (!saved || !revision || saved.size !== revision.size || saved.modified !== revision.modified ||
      !Number.isFinite(saved.offset) || !saved.indices.length || saved.indices.length > MAX_DEPTH) return;
  const frame = layout(view);
  if (!frame) return;
  let row = frame.root;
  for (const index of saved.indices) {
    if (!row.matches(GROUP) || !Number.isSafeInteger(index) || !row.children[index]) return;
    row = row.children[index]!;
  }
  const rect = row.getBoundingClientRect();
  if (rect.height <= 0) return;
  const offset = Math.max(saved.offset, (1 - rect.height) / frame.zoom);
  return Math.max(0, view.scrollTop + (rect.top - frame.box.top) / frame.zoom - offset);
}
