import { FIND_HIGHLIGHT_LIMIT, findScale, type FindOverlayRect } from './findDom';
import type { TableFindPosition } from './tableFind';
import { localTableRow } from './tablePages';

/** Read ranges on the original text nodes. Resolve only the active hit,
 * sticky headers and a bounded window starting at the first visible row. */
export function tableLayout(
  viewport: HTMLElement, table: HTMLTableElement, find: TableFindPosition | null, reveal: boolean,
  pageOffset = 0,
): FindOverlayRect[] {
  const root = viewport.parentElement;
  const header = table.tHead?.rows[0];
  const rows = table.tBodies[0]?.rows;
  if (!root || !header || !rows || !viewport.isConnected || table.parentElement !== viewport ||
      viewport.closest('[hidden], [inert]')) return [];
  // A sticky header can completely cover the body in a short window,
  // even without a search. Leave enough room to select the first row.
  const bounds = viewport.getBoundingClientRect();
  const scale = findScale(viewport, bounds);
  const height = header.getBoundingClientRect().height;
  const bottom = bounds.top + viewport.clientHeight * scale;
  const sticky = bounds.top + height + 36 * scale <= bottom;
  viewport.toggleAttribute('data-scroll-header', !sticky);
  if (!find) return [];
  const left = bounds.left;
  const right = left + viewport.clientWidth * scale;
  const { hits, current, index } = find;
  const firstBody = hits.firstOnOrAfter(index.firstBody);

  const resolved = new Map<number, Text[]>();
  function match(ordinal: number) {
    const hit = hits.at(ordinal);
    const cell = hit && index.cells[hit.line - 1];
    if (!hit || !cell) return;
    let nodes = resolved.get(hit.line);
    if (!nodes) {
      const row = localTableRow(cell.row, pageOffset, rows?.length ?? 0);
      if (row === null) return;
      const label = row ? rows?.[row - 1]?.cells[cell.column]
        : header?.cells[cell.column]?.querySelector('.file-preview-table-sort-label');
      if (!label || label.textContent !== index.lines[hit.line - 1]) return;
      nodes = Array.from(label.childNodes).filter((node): node is Text => node.nodeType === Node.TEXT_NODE);
      resolved.set(hit.line, nodes);
    }
    const range = table.ownerDocument.createRange();
    let offset = 0;
    for (const node of nodes) {
      const after = offset + node.length;
      if (hit.start >= offset && hit.start < after) range.setStart(node, hit.start - offset);
      if (hit.end <= after) {
        range.setEnd(node, hit.end - offset);
        return range.getClientRects?.();
      }
      offset = after;
    }
  }

  const top = (i: number) => bounds.top + (sticky && i >= firstBody ? height : 0);
  const currentHit = hits.at(current);
  const active = currentHit && index.cells[currentHit.line - 1];
  if (reveal && active && localTableRow(active.row, pageOffset, rows.length) !== null) {
    const rect = match(current)?.[0];
    if (!rect) return [];
    const y = top(current);
    if (rect.left < left || rect.right > right) {
      viewport.scrollLeft += (rect.left - left - Math.max(0, (right - left - rect.width) / 2)) / scale;
    }
    if (rect.top < y || rect.bottom > bottom) {
      viewport.scrollTop += (rect.top - y - Math.max(0, (bottom - y - rect.height) / 2)) / scale;
    }
  }

  const origin = root.getBoundingClientRect();
  const rects: FindOverlayRect[] = [];
  function draw(ordinal: number) {
    const parts = match(ordinal);
    if (!parts) return;
    for (let i = 0; i < parts.length && i < FIND_HIGHLIGHT_LIMIT && rects.length < FIND_HIGHLIGHT_LIMIT; i++) {
      const rect = parts[i];
      const x = Math.max(left, rect.left);
      const y = Math.max(top(ordinal), rect.top);
      const width = Math.min(right, rect.right) - x;
      const height = Math.min(bottom, rect.bottom) - y;
      if (width <= 0 || height <= 0) continue;
      rects.push({ index: ordinal, left: (x - origin.left) / scale, top: (y - origin.top) / scale,
        width: width / scale, height: height / scale });
    }
  }

  draw(current);
  let lo = firstBody;
  let hi = hits.count;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    const row = index.cells[hits.at(mid)!.line - 1].row;
    if (row <= pageOffset || rows[row - pageOffset - 1]?.getBoundingClientRect().bottom <= top(mid)) lo = mid + 1;
    else hi = mid;
  }
  // A single long cell may contain hundreds of thousands of occurrences.
  // Seek inside that cell before measuring its visible neighbors. Its wrapped
  // lines progress vertically even when the cell contains bidirectional text.
  const activeVisible = rects.length > 0;
  for (let [start, end] of [[0, firstBody], [lo, hits.count]]) {
    if (start >= end) continue;
    const first = hits.at(start)!;
    const nextCell = hits.firstOnOrAfter(first.line + 1);
    const dense = nextCell - start > FIND_HIGHLIGHT_LIMIT;
    const budget = dense ? 96 : FIND_HIGHLIGHT_LIMIT;
    if (activeVisible && current >= start && current < end) {
      start = Math.max(start, current - Math.floor(budget / 2));
    } else if (dense) {
      let after = nextCell;
      while (start < after) {
        const mid = (start + after) >>> 1;
        const rect = match(mid)?.[0];
        if (rect && rect.bottom <= top(mid)) start = mid + 1;
        else after = mid;
      }
    }
    const limit = Math.min(end, start + budget);
    for (let i = start; i < limit && rects.length < FIND_HIGHLIGHT_LIMIT; i++) {
      if (i !== current) draw(i);
    }
  }
  return rects;
}
