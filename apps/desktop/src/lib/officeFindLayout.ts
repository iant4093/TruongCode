import { FIND_HIGHLIGHT_LIMIT, type FindOverlayRect } from './findDom';
import type { OfficeFindPosition } from './officeFind';

/** Resolve the mounted section only. Text nodes remain intact for selection,
 * including literals that look like markup. Never measure the whole workbook. */
export function officeLayout(viewport: HTMLElement, find: OfficeFindPosition) {
  const { hits, current, index, location } = find;
  const blocks = viewport.querySelectorAll<HTMLElement>('[data-office-block]');
  const sheet = index.preview.kind === 'spreadsheet';
  const corner = sheet ? viewport.querySelector('thead th') : null;
  function target(ordinal: number) {
    const hit = hits.at(ordinal);
    const place = hit && index.locations[hit.line - 1];
    if (!place || place.section !== location.section) return null;
    const block = blocks.item(place.block);
    if (place.row === undefined || place.column === undefined) return block;
    if (!(block instanceof HTMLTableElement)) return null;
    return block.tBodies[0]?.rows[place.row]?.cells[place.column + (sheet ? 1 : 0)] ?? null;
  }
  function range(ordinal: number) {
    const hit = hits.at(ordinal);
    const node = target(ordinal)?.firstChild;
    if (!hit || !node || node.nodeType !== Node.TEXT_NODE || node.nodeValue !== index.lines[hit.line - 1]) return;
    const match = viewport.ownerDocument.createRange();
    match.setStart(node, hit.start);
    match.setEnd(node, hit.end);
    return match;
  }

  return (reveal: boolean): FindOverlayRect[] => {
    const root = viewport.parentElement;
    if (!root || !viewport.isConnected || viewport.closest('[hidden], [inert]')) return [];
    const active = range(current);
    if (!active) return [];
    const bounds = viewport.getBoundingClientRect();
    const scale = viewport.currentCSSZoom || (viewport.offsetWidth && bounds.width / viewport.offsetWidth) || 1;
    const pinned = corner?.getBoundingClientRect();
    const leftEdge = bounds.left + (pinned?.width ?? 0);
    const topEdge = bounds.top + (pinned?.height ?? 0);
    const rightEdge = bounds.left + viewport.clientWidth * scale;
    const bottomEdge = bounds.top + viewport.clientHeight * scale;
    const inner = (match: Range) => match.startContainer.parentElement?.closest<HTMLElement>('.office-table-scroll');
    if (reveal) {
      const rect = active.getClientRects?.()[0] ?? active.getBoundingClientRect?.();
      if (rect) {
        const horizontal = inner(active) ?? viewport;
        const box = horizontal.getBoundingClientRect();
        const x = Math.max(leftEdge, box.left);
        const end = Math.min(rightEdge, box.right);
        if (rect.left < x + 4 || rect.right > end - 4) {
          horizontal.scrollLeft += (rect.left - x - Math.max(4, (end - x - rect.width) / 2)) / scale;
        }
        if (rect.top < topEdge + 4 || rect.bottom > bottomEdge - 4) {
          viewport.scrollTop += (rect.top - topEdge - Math.max(4, (bottomEdge - topEdge - rect.height) / 2)) / scale;
        }
      }
    }

    const origin = root.getBoundingClientRect();
    const rects: FindOverlayRect[] = [];
    function draw(match: Range, ordinal: number) {
      const nested = inner(match)?.getBoundingClientRect();
      const pieces = match.getClientRects?.() ?? [];
      for (let i = 0; i < pieces.length && i < FIND_HIGHLIGHT_LIMIT && rects.length < FIND_HIGHLIGHT_LIMIT; i++) {
        const piece = pieces[i]!;
        const x = Math.max(leftEdge, piece.left, nested?.left ?? leftEdge);
        const end = Math.min(rightEdge, piece.right, nested?.right ?? rightEdge);
        const y = Math.max(topEdge, piece.top);
        const bottom = Math.min(bottomEdge, piece.bottom);
        if (x >= end || y >= bottom) continue;
        rects.push({ index: ordinal, left: (x - origin.left) / scale, top: (y - origin.top) / scale,
          width: (end - x) / scale, height: (bottom - y) / scale });
      }
    }

    draw(active, current);
    // Rows are ordered vertically even when cells wrap to different heights.
    // Seek to the first visible row, always prioritizing the active result.
    let start = 0;
    let end = hits.count;
    while (start < end) {
      const mid = (start + end) >>> 1;
      const element = target(mid);
      const row = element?.closest('tr') ?? element;
      if (row ? row.getBoundingClientRect().bottom < topEdge : mid < current) start = mid + 1;
      else end = mid;
    }
    const limit = Math.min(hits.count, start + FIND_HIGHLIGHT_LIMIT);
    for (let i = start; i < limit && rects.length < FIND_HIGHLIGHT_LIMIT; i++) {
      if (i === current) continue;
      const match = range(i);
      if (!match) break;
      draw(match, i);
    }
    return rects;
  };
}
