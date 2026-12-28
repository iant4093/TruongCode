import { historyKey } from './historyNamespace';
import { alignHunk, type DiffHunk } from './diff';

export const REVIEW_LAYOUT_KEY = historyKey('truongcode.ui.reviewLayout.v1');
export const REVIEW_WRAP_KEY = historyKey('truongcode.ui.reviewWrap.v1');
export type ReviewLayout = 'unified' | 'split';
export type ReviewWidth = 'unknown' | 'compact' | 'wide';

export function readReviewLayout(): ReviewLayout {
  try {
    return window.localStorage.getItem(REVIEW_LAYOUT_KEY) === 'split' ? 'split' : 'unified';
  } catch {
    return 'unified';
  }
}

export function saveReviewLayout(layout: ReviewLayout): boolean {
  try {
    window.localStorage.setItem(REVIEW_LAYOUT_KEY, layout);
    return true;
  } catch {
    return false;
  }
}

// Unified scrolling is the default. A wide split always wraps both sides,
// without overwriting the reader's choice for the unified layout.
export function readReviewWrap(): boolean {
  try {
    return window.localStorage.getItem(REVIEW_WRAP_KEY) === 'wrap';
  } catch {
    return false;
  }
}

export function saveReviewWrap(wrap: boolean): boolean {
  try {
    window.localStorage.setItem(REVIEW_WRAP_KEY, wrap ? 'wrap' : 'scroll');
    return true;
  } catch {
    return false;
  }
}

/** Measure the diff pane itself, in logical pixels. Two pixels of hysteresis
 * stop fractional zoom or a scrollbar from flipping the layout repeatedly. */
export function reviewWidth(previous: ReviewWidth, width: number): ReviewWidth {
  if (!Number.isFinite(width) || width <= 0) return previous;
  return width < (previous === 'compact' ? 682 : 680) ? 'compact' : 'wide';
}

/** Reuse the inspector's hunk alignment. Return CSS grid positions indexed
 * by the ORIGINAL parsed line, so duplicate text, anchors, syntax and word
 * overlays always refer to one and the same source line. Each side consumes
 * its original lines in order. A context line has the same index on both. */
export function reviewSplitRows(hunk: DiffHunk): number[] {
  const positions: number[] = [];
  let old = 0;
  let next = 0;
  for (const [i, pair] of alignHunk(hunk).entries()) {
    // Reserve room for a missing-newline marker, then an old and new
    // thread. Unused grid tracks have no content and collapse to zero.
    const row = i * 4 + 1;
    if (pair.old) {
      while (hunk.lines[old]?.kind === 'add') old++;
      positions[old++] = row;
    }
    if (pair.new) {
      while (hunk.lines[next]?.kind === 'remove') next++;
      positions[next++] = row;
    }
  }
  return positions;
}
