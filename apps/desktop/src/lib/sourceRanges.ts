import { clusterAt, graphemes } from './grapheme';
import type { FileHit } from './fileSearch';

// Keep the ordinary source and every dock snapshot flat. Very long sibling
// lists can stall WebKit for seconds on both insertion and removal.
export const FLAT_SOURCE_LINES = 8192;
export const SOURCE_GROUP_SIZE = 128;

export function sourceGroup(root: Element, line: number): Element | null {
  if (!Number.isSafeInteger(line) || line < 1) return null;
  const index = Math.floor((line - 1) / SOURCE_GROUP_SIZE);
  const group = root.children.item(index);
  return group?.getAttribute('data-source-first') === String(index * SOURCE_GROUP_SIZE + 1) ? group : null;
}

/** A one-based source location, independent of syntax spans and Find's
 * overlay. Validate both the physical position and the displayed number. */
export function sourceRow(root: Element | null, line: number): HTMLElement | null {
  if (!root || !Number.isSafeInteger(line) || line < 1) return null;
  let index = line - 1;
  let parent = root;
  if (root.firstElementChild?.hasAttribute('data-source-first')) {
    const group = sourceGroup(root, line);
    if (!group) return null;
    index %= SOURCE_GROUP_SIZE;
    parent = group;
  }
  const row = parent.children.item(index);
  return row instanceof HTMLElement && row.dataset.line === String(line) &&
    row.classList.contains('file-viewer-line') ? row : null;
}

// WebKit can return a zero-width or misplaced DOM Range past 10,240
// consecutive units. Keep a margin without changing the logical line.
export const SOURCE_RUN_SIZE = 8192;

/** Find must also be able to measure an offscreen match, e.g. while
 * bisecting a dense result set. Never walk more than one source group. */
export function sourceRunRange(root: Element, { line, start, end }: FileHit): Range | null {
  const group = sourceGroup(root, line);
  const text = group?.firstElementChild?.querySelector('code[data-source-run]')?.firstChild;
  if (!(text instanceof Text) || !Number.isSafeInteger(start) || !Number.isSafeInteger(end) ||
      start < 0 || end <= start) return null;
  const value = text.data;
  let offset = 0;
  for (let i = 0; i < (line - 1) % SOURCE_GROUP_SIZE; i++) {
    const next = value.indexOf('\n', offset);
    if (next < 0) return null;
    offset = next + 1;
  }
  const next = value.indexOf('\n', offset);
  if (offset + end > (next < 0 ? value.length : next)) return null;
  const range = root.ownerDocument.createRange();
  range.setStart(text, offset + start);
  range.setEnd(text, offset + end);
  return range;
}

export function sourceRuns(line: string): string[] {
  const parts = graphemes?.segment(line);
  if (!parts && /[^\x00-\x7f]/.test(line)) return [line];
  const runs: string[] = [];
  for (let start = 0; start < line.length;) {
    let end = start + SOURCE_RUN_SIZE;
    const cluster = clusterAt(parts, line, end);
    // Leave a crossing grapheme for the next run. An oversized single
    // grapheme must stay intact and consume its own run.
    if (cluster) end = cluster.index > start ? cluster.index : cluster.index + cluster.segment.length;
    runs.push(line.slice(start, end));
    start = end;
  }
  return runs;
}
