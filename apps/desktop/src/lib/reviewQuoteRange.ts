import type { DiffFile } from './diff';
import { validTabPath } from './fileTabs';
import { MAX_QUOTE_CHARS, normalizeQuoteDetail } from './messageQuotes';

function lineNumber(value: number): boolean {
  return Number.isInteger(value) && value >= 1 && value <= 0xffff_ffff;
}

/**
 * The diff parser intentionally renders partial or malformed patches. Only
 * expose coordinates for a single, complete file whose headers agree with
 * the selected review entry. A patch alone cannot supply a renamed path.
 */
export function reviewQuotePaths(diff: string, files: DiffFile[], path: string, oldPath: string | null) {
  const file = files[0];
  if (!file || files.length !== 1 || !file.hunks.length || (!file.newPath && !file.oldPath) ||
      (file.newPath && file.newPath !== path) || (file.oldPath && file.oldPath !== (oldPath ?? path))) return null;
  // The display parser can recover a missing context row from a trailing
  // newline. Match every marker back to the raw patch before naming lines.
  const raw = diff.replace(/\r\n?/g, '\n');
  let at = raw.indexOf('\n@@') + 1;
  const consume = (marker: string, text: string) => {
    if (!raw.startsWith(marker, at) || !raw.startsWith(text, at + marker.length)) return false;
    at += marker.length + text.length;
    return at === raw.length || raw[at++] === '\n';
  };
  let oldEnd = 0;
  let newEnd = 0;
  for (const hunk of file.hunks) {
    if (!consume('', hunk.header)) return null;
    const { oldStart, newStart, oldCount, newCount } = hunk;
    if ((oldCount && (!file.oldPath || !lineNumber(oldStart) || oldStart <= oldEnd)) ||
        (newCount && (!file.newPath || !lineNumber(newStart) || newStart <= newEnd))) return null;
    let old = oldStart;
    let next = newStart;
    for (const line of hunk.lines) {
      const marker = line.kind === 'context' ? ' ' : line.kind === 'add' ? '+' : '-';
      if (!consume(marker, line.text) || (line.noNewline && !consume('\\', ' No newline at end of file'))) return null;
      if ((line.oldLine !== null && line.oldLine !== old++) ||
          (line.newLine !== null && line.newLine !== next++)) return null;
    }
    if (old !== oldStart + oldCount || next !== newStart + newCount) return null;
    if (oldCount) oldEnd = old - 1;
    if (newCount) newEnd = next - 1;
  }
  if (at !== raw.length) return null;
  return { old: file.oldPath ?? undefined, new: file.newPath ?? undefined };
}

export interface ReviewChunk {
  element: Element;
  text: string;
}

/** Return only ranges that describe the whole passage on a single side. */
export function reviewRangeDetail(
  pane: Element, view: Element, range: Range, chunks: ReviewChunk[], text: string,
): string | undefined {
  if (pane.hasAttribute('data-review-truncated') || text.length > MAX_QUOTE_CHARS * 2 ||
      Array.from(text).length > MAX_QUOTE_CHARS) return;
  const target = view.getAttribute('data-review-new-path') ?? view.getAttribute('data-review-old-path');
  if (!target || target !== pane.getAttribute('data-review-path')) return;
  const hunk = (node: Node) => (node instanceof Element ? node : node.parentElement)?.closest('.diff-hunk');
  const start = hunk(range.startContainer);
  if (!start || start !== hunk(range.endContainer)) return;
  // Selection boundaries often include column zero of the next line.
  // Match normalizeQuotePassage's treatment of empty outer lines.
  let first = 0;
  let last = chunks.length - 1;
  while (first <= last && !chunks[first]!.text.trim()) first++;
  while (last >= first && !chunks[last]!.text.trim()) last--;
  if (last < first) return;
  for (const side of ['new', 'old']) {
    const path = view.getAttribute('data-review-' + side + '-path');
    if (!validTabPath(path) || normalizeQuoteDetail(path, 'review') !== path) continue;
    const attribute = 'data-review-' + side + '-line';
    const line = Number(chunks[first]!.element.getAttribute(attribute));
    const end = line + last - first;
    if (!lineNumber(line) || !lineNumber(end)) continue;
    let i = first;
    for (; i <= last; i++) {
      const { element } = chunks[i]!;
      if (element.getAttribute(attribute) !== String(line + i - first)) break;
    }
    if (i <= last) continue;
    const detail = path + ':' + line + (line !== end ? '-' + end : '') + ' (' + side + ')';
    // Preserve the ordinary path-only label if either part would be cut.
    if (normalizeQuoteDetail(detail, 'review') === detail) return detail;
  }
}
