import type { FileFindPosition } from './fileSearch';
import { FIND_HIGHLIGHT_LIMIT, type FindOverlayRect } from './findDom';
import type { MarkdownIndex } from './markdownFind';

export interface MarkdownFindPosition extends FileFindPosition {
  index: MarkdownIndex;
}

function nestedScroll(range: Range) {
  return range.startContainer.parentElement?.closest<HTMLElement>('pre, table');
}

function firstRect(range: Range) {
  return range.getClientRects?.()[0] ?? range.getBoundingClientRect?.();
}

/** Layout uses the same non-interactive overlay as Source. No mark elements
 * inside Markdown, selections or IDs. Code and tables pan independently. */
export function markdownRects(find: MarkdownFindPosition, reveal: boolean): FindOverlayRect[] {
  const { index, current, hits } = find;
  const region = index.root.parentElement;
  const viewport = region?.parentElement;
  if (!region || !viewport || !region.isConnected || region.closest('[inert], [hidden]')) return [];
  const bounds = viewport.getBoundingClientRect();
  const scale = viewport.currentCSSZoom || (viewport.offsetWidth && bounds.width / viewport.offsetWidth) || 1;
  const range = (i: number) => index.range(hits.at(i)!);
  const active = range(current);
  if (!active) return [];
  if (reveal) {
    const first = firstRect(active);
    const nested = nestedScroll(active);
    if (first && nested && nested.scrollWidth > nested.clientWidth) {
      const box = nested.getBoundingClientRect();
      if (first.left < box.left + 6 || first.right > box.right - 6) {
        nested.scrollLeft += (first.left - box.left - Math.max(10, (box.width - first.width) / 2)) / scale;
      }
    }
    if (first && (first.top < bounds.top + 6 || first.bottom > bounds.bottom - 6)) {
      viewport.scrollTop += (first.top - bounds.top - Math.max(6, (bounds.height - first.height) / 2)) / scale;
    }
  }

  const origin = region.getBoundingClientRect();
  const rects: FindOverlayRect[] = [];
  function draw(match: Range, ordinal: number) {
    const clip = nestedScroll(match)?.getBoundingClientRect();
    const pieces = match.getClientRects?.() ?? [match.getBoundingClientRect?.()];
    for (let i = 0; i < pieces.length && i < FIND_HIGHLIGHT_LIMIT && rects.length < FIND_HIGHLIGHT_LIMIT; i++) {
      const piece = pieces[i];
      if (!piece || !piece.width || !piece.height) continue;
      const x = clip && clip.width ? Math.max(piece.left, clip.left) : piece.left;
      const end = clip && clip.width ? Math.min(piece.right, clip.right) : piece.right;
      if (end <= x) continue;
      const left = (x - origin.left) / scale;
      const top = (piece.top - origin.top) / scale;
      const width = (end - x) / scale;
      const height = piece.height / scale;
      const last = rects.at(-1);
      if (last?.index === ordinal && Math.abs(last.top - top) < 1 &&
          left <= last.left + last.width + 1 && left + width >= last.left - 1) {
        const right = Math.max(last.left + last.width, left + width);
        last.left = Math.min(last.left, left);
        last.width = right - last.left;
        last.height = Math.max(last.height, height);
      } else rects.push({ index: ordinal, left, top, width, height });
    }
  }

  draw(active, current);
  // Keep every match navigable while bounding geometry reads and DOM nodes,
  // including a single repeated letter in a minified file.
  let start = 0;
  if (hits.count > FIND_HIGHLIGHT_LIMIT) {
    let end = hits.count;
    while (start < end) {
      const mid = (start + end) >>> 1;
      const hit = range(mid);
      if (hit && (firstRect(hit)?.bottom ?? Infinity) < bounds.top) start = mid + 1;
      else end = mid;
    }
  }
  const end = Math.min(hits.count, start + FIND_HIGHLIGHT_LIMIT);
  for (let i = start; i < end && rects.length < FIND_HIGHLIGHT_LIMIT; i++) {
    if (i === current) continue;
    const other = range(i);
    if (other) draw(other, i);
  }
  return rects;
}
