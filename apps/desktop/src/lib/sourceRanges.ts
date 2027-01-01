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

/** Binary search source order. A single logical line may occupy many rows. */
export function firstVisible(lo: number, hi: number, before: (index: number) => boolean): number {
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (before(mid)) lo = mid + 1;
    else hi = mid;
  }
  return lo;
}

/** Match splitFileLines without allocating a second copy of every line.
 * A capped read cannot navigate to its last, unterminated fragment. */
export function completeSourceLines(content: string, truncated: boolean) {
  let count = 0;
  for (let at = content.indexOf('\n'); at >= 0; at = content.indexOf('\n', at + 1)) count++;
  return count + (!truncated && !content.endsWith('\n') ? 1 : 0);
}

export function requestedSourceLine(value: string, count: number) {
  if (!/^[1-9][0-9]{0,15}$/.test(value) || !Number.isSafeInteger(count)) return null;
  const line = Number(value);
  return line <= count ? line : null;
}

/** The cursor is only a hint. After scrolling elsewhere, start from
 * the visible page, even with grouped rows and wrapped long lines. */
export function visibleSourceLine(root: HTMLElement | null, count: number) {
  const frame = root?.closest<HTMLElement>('.file-viewer-code-wrap');
  if (!root || !frame || !Number.isSafeInteger(count) || count < 1) return null;
  const view = frame.getBoundingClientRect();
  const cursor = Number(root.dataset.sourceCursor);
  const preferred = cursor <= count && sourceRow(root, cursor);
  if (preferred) {
    const rect = preferred.getBoundingClientRect();
    if (rect.top < view.bottom && rect.bottom > view.top) return cursor;
  }
  const center = (view.top + view.bottom) / 2;
  let low = 1, high = count;
  if (root.firstElementChild?.hasAttribute('data-source-first')) {
    // Offscreen groups contain one text run, so find the group before
    // probing individual rows. Scroll can precede its next paint.
    const groupIndex = firstVisible(0, Math.ceil(count / SOURCE_GROUP_SIZE) - 1, index =>
      (root.children.item(index)?.getBoundingClientRect().bottom ?? Infinity) < center);
    low += groupIndex * SOURCE_GROUP_SIZE;
    high = Math.min(count, low + SOURCE_GROUP_SIZE - 1);
    const group = sourceGroup(root, low);
    if (!group) return null;
    if (group.firstElementChild?.classList.contains('file-viewer-run')) {
      const rect = group.getBoundingClientRect();
      if (!rect.height) return low;
      const offset = Math.floor((center - rect.top) * (high - low + 1) / rect.height);
      return Math.max(low, Math.min(high, low + offset));
    }
  }
  const line = firstVisible(low, high, n => (sourceRow(root, n)?.getBoundingClientRect().bottom ?? Infinity) < center);
  return sourceRow(root, line) ? line : null;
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
