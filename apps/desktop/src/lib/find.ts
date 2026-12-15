// T17 in-session find helpers (pure): match indexing, wrap-around navigation
// and status labels. DOM scanning/highlighting lives in findDom.ts; the find
// bar UI in components/FindBar.tsx.

export interface FindRange {
  start: number;
  end: number;
}

/**
 * Case-insensitive, non-overlapping occurrences of `query` in `text`.
 * The returned offsets refer to the original text (preserving case).
 * Empty/whitespace-only queries return no matches.
 */
export function findMatches(text: string, query: string): FindRange[] {
  const needle = query.trim().toLowerCase();
  if (needle.length === 0 || text.length === 0) return [];
  const haystack = text.toLowerCase();
  const ranges: FindRange[] = [];
  let from = 0;
  while (from <= haystack.length - needle.length) {
    const at = haystack.indexOf(needle, from);
    if (at < 0) break;
    ranges.push({ start: at, end: at + needle.length });
    from = at + needle.length;
  }
  return ranges;
}

/** Wrap-around next/previous index; returns -1 when there is nothing to step. */
export function stepFindIndex(current: number, total: number, delta: 1 | -1): number {
  if (total <= 0) return -1;
  const safeCurrent = Number.isFinite(current) ? Math.min(Math.max(0, Math.trunc(current)), total - 1) : 0;
  return (safeCurrent + delta + total) % total;
}

/** Short status shown beside the find input: "1 of N", "No matches", or ''. */
export function findStatusLabel(current: number, total: number, query: string): string {
  if (query.trim().length === 0) return '';
  if (total <= 0) return 'No matches';
  const index = Number.isFinite(current) ? Math.min(Math.max(0, Math.trunc(current)), total - 1) : 0;
  return `${index + 1} of ${total}`;
}

export interface FindSegment {
  text: string;
  match: boolean;
  /** Zero-based match ordinal when `match` is true, else -1. */
  matchIndex: number;
}

/** Split text into plain/match segments for `<mark>`-style highlighting (helpers/tests). */
export function splitFindSegments(text: string, ranges: readonly FindRange[]): FindSegment[] {
  if (ranges.length === 0) return text.length > 0 ? [{ text, match: false, matchIndex: -1 }] : [];
  const segments: FindSegment[] = [];
  let cursor = 0;
  ranges.forEach((range, index) => {
    if (range.start > cursor) segments.push({ text: text.slice(cursor, range.start), match: false, matchIndex: -1 });
    segments.push({ text: text.slice(range.start, range.end), match: true, matchIndex: index });
    cursor = range.end;
  });
  if (cursor < text.length) segments.push({ text: text.slice(cursor), match: false, matchIndex: -1 });
  return segments;
}
