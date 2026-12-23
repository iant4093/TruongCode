import type { ReviewAnchorLine } from './reviewComments';

/** One excerpt budget per comment, including line breaks in a range. */
export const MAX_REVIEW_COMMENT_LINE_TEXT = 400;

export function validReviewRange(start: number, end: unknown, text: string): end is number {
  return Number.isInteger(start) && start > 0 && typeof end === 'number' &&
    Number.isInteger(end) && end > start && end <= 100_000_000 &&
    end - start <= MAX_REVIEW_COMMENT_LINE_TEXT &&
    text.length <= MAX_REVIEW_COMMENT_LINE_TEXT * 2 && !/[\r\u0000]/.test(text) &&
    text.split('\n').length === end - start + 1 &&
    Array.from(text).length <= MAX_REVIEW_COMMENT_LINE_TEXT;
}

/** Both the gesture and the later display use the same visible, unambiguous
 * coordinates. An identical line or hunk header elsewhere is insufficient. */
export function indexReviewRanges(anchors: readonly ReviewAnchorLine[]) {
  const locations = new Map<string, number>();
  anchors.forEach((anchor, i) => locations.set(anchor.key, locations.has(anchor.key) ? -1 : i));
  return (from: string, to: string): ReviewAnchorLine | 'limit' | null => {
    const a = locations.get(from) ?? -1;
    const b = locations.get(to) ?? -1;
    if (a < 0 || b < 0) return null;
    const start = Math.min(a, b);
    const end = Math.max(a, b);
    const first = anchors[start]!;
    const last = anchors[end]!;
    if (start === end) return first;
    if (first.hunkIndex === undefined || first.hunkIndex !== last.hunkIndex ||
        first.side !== last.side || last.line - first.line !== end - start) return null;
    if (end - start > MAX_REVIEW_COMMENT_LINE_TEXT) return 'limit';
    let text = '';
    for (let i = start; i <= end; i++) {
      const row = anchors[i]!;
      if (row.snippetOnly) return 'limit';
      if (row.hunkIndex !== first.hunkIndex || row.path !== first.path || row.oldPath !== first.oldPath ||
          row.side !== first.side || row.line !== first.line + i - start ||
          locations.get(row.key) !== i || /[\r\n\u0000]/.test(row.text)) return null;
      if (i !== start) text += '\n';
      text += row.text;
      if (text.length > MAX_REVIEW_COMMENT_LINE_TEXT * 2) return 'limit';
    }
    if (!validReviewRange(first.line, last.line, text)) return 'limit';
    return { ...first, endLine: last.line, text };
  };
}
