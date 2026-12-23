export interface FindAnchor { index: number; visible: boolean }
type Position = 'above' | 'visible' | 'clipped' | 'below' | 'missing';
export const FIND_ANCHOR_LIMIT = 48;

/** Probe only on a new query. Transcript order follows vertical position
 * apart from hidden text and horizontal runs such as cells in one row. */
export function findAnchor(
  count: number, measure: (index: number) => Position, preferred?: number,
): FindAnchor | undefined {
  const positions = new Map<number, Position>();
  function probe(index: number) {
    if (!positions.has(index)) positions.set(index, measure(index));
    return positions.get(index)!;
  }
  if (preferred !== undefined && preferred >= 0 && preferred < count && probe(preferred) === 'visible') {
    return { index: preferred, visible: true };
  }

  // Locate the start of the viewport, leaving room to examine adjacent
  // hits for visibility even in a single very large block of text.
  let low = 0;
  let high = count;
  while (high - low > FIND_ANCHOR_LIMIT - positions.size && positions.size < FIND_ANCHOR_LIMIT - 12) {
    let mid = low + Math.floor((high - low) / 2);
    let position = probe(mid);
    // CSS-hidden hits have no vertical order. Use a painted neighbor
    // rather than assuming they are above the viewport.
    if (position === 'missing') {
      if (probe(mid - 1) !== 'missing') mid--;
      else if (probe(mid + 1) !== 'missing') mid++;
      else break;
      position = positions.get(mid)!;
    }
    if (position === 'above') low = mid + 1;
    else high = mid;
  }
  for (let index = low; index < count && positions.size < FIND_ANCHOR_LIMIT; index++) {
    if (probe(index) === 'visible') break;
  }
  // Include the binary probes. A long series of clipped or hidden hits
  // needn't push a known visible occurrence out of consideration.
  let visible = Infinity;
  let clipped = Infinity;
  let below = Infinity;
  let above = -1;
  for (const [index, position] of positions) {
    if (position === 'visible') visible = Math.min(visible, index);
    if (position === 'clipped') clipped = Math.min(clipped, index);
    if (position === 'below') below = Math.min(below, index);
    if (position === 'above') above = Math.max(above, index);
  }
  if (visible < Infinity) return { index: visible, visible: true };
  const index = clipped < Infinity ? clipped : below < Infinity ? below : above;
  if (index >= 0) return { index, visible: false };
}

/** Keep the reader in place when at least one fragment has a readable
 * line. A sliver at the edge of the scroller still needs revealing. */
export function findHitPosition(
  boxes: DOMRectList | undefined, view: DOMRect, clip?: DOMRect, bar?: DOMRect,
): Position {
  let position: Position = 'missing';
  if (!boxes) return position;
  for (let i = 0; i < Math.min(boxes.length, 24); i++) {
    const rect = boxes[i]!;
    if (!(rect.width > 0.5 && rect.height > 0.5)) continue;
    if (rect.bottom <= view.top + 0.5 || rect.top >= view.bottom - 0.5) {
      if (position === 'missing') position = rect.top >= view.bottom - 0.5 ? 'below' : 'above';
      continue;
    }
    const left = Math.max(view.left, rect.left, clip?.left ?? -Infinity);
    const right = Math.min(view.right, rect.right, clip?.right ?? Infinity);
    const obscured = bar && left < bar.right - 0.5 && right > bar.left + 0.5 &&
      rect.top < bar.bottom - 0.5 && rect.bottom > bar.top + 0.5;
    const height = Math.min(view.bottom, rect.bottom) - Math.max(view.top, rect.top);
    if (height >= Math.min(view.height, rect.height) - 0.5 && right - left > 0.5 && !obscured) return 'visible';
    position = 'clipped';
  }
  return position;
}
