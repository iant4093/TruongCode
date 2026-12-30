export type HunkStep = (forward: boolean) => boolean;
export type HunkChoice = { index: number; count: number; header: string };

// Short windows scroll the entire panel. Otherwise all navigation, including
// in a split dock, must stay inside the diff. Only the vertical axis moves.
export function hunkViewport(pane: HTMLElement) {
  const frame = getComputedStyle(pane).overflowY === 'visible'
    ? pane.closest<HTMLElement>('.review-panel') : pane;
  if (!frame) return;
  const bounds = frame.getBoundingClientRect();
  // The pane can be only a few lines tall at high zoom. Use its larger
  // dimension to minimize rounding from integral layout measurements.
  const size = Math.max(frame.offsetWidth, frame.offsetHeight);
  const scale = size ? Math.max(bounds.width, bounds.height) / size || 1 : 1;
  const head = pane.querySelector<HTMLElement>(':scope > .review-diff-head');
  const inset = head && getComputedStyle(head).position === 'sticky'
    ? head.getBoundingClientRect().height : 0;
  return { frame, scale, top: bounds.top + frame.clientTop * scale + inset };
}

// Grid lines, word spans and inline comment cards can have variable heights.
// Use the actual hunk headers rather than estimating offsets from line counts.
export function visibleHunk(headers: readonly HTMLElement[], top: number) {
  if (!headers[0]?.getBoundingClientRect().height) return 0;
  let low = 0;
  let high = headers.length;
  while (low < high) {
    const mid = (low + high) >>> 1;
    if (headers[mid].getBoundingClientRect().top <= top + 2) low = mid + 1;
    else high = mid;
  }
  return Math.max(0, low - 1);
}

// Last turn can paginate one large hunk across several selections. Equal
// adjacent headers are slices of one validated operation, never extra hunks.
export function hunkPages(pages: readonly { hunk: { header: string } }[]) {
  const starts: number[] = [];
  const indices = pages.map(({ hunk }, i) => {
    if (!i || hunk.header !== pages[i - 1].hunk.header) starts.push(i);
    return starts.length - 1;
  });
  return { starts, indices };
}
