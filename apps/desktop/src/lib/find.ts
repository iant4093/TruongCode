import { compileLiteralSearch } from './textSearch';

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
  const ranges: FindRange[] = [];
  compileLiteralSearch(query.trim())(text, (start, end) => ranges.push({ start, end }));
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

const graphemes = typeof Intl.Segmenter === 'function'
  ? new Intl.Segmenter(undefined, { granularity: 'grapheme' }) : null;

/** Bound the surrounding context and the match itself. Keep graphemes whole,
 * including a pathological sequence that is larger than the entire excerpt. */
export function findSnippet(text: string, start: number, end: number, alignMatch?: 'ascii' | 'grapheme') {
  const parts = alignMatch === 'ascii' ? undefined : graphemes?.segment(text);
  function boundary(at: number, right: boolean) {
    if (at <= 0 || at >= text.length) return Math.max(0, Math.min(at, text.length));
    const part = parts?.containing(at);
    if (part) {
      return part.index === at || !right ? part.index : part.index + part.segment.length;
    }
    const unit = text.charCodeAt(at);
    if (unit >= 0xdc00 && unit <= 0xdfff) return right ? at + 1 : at - 1;
    return at;
  }
  // Session Find already supplies whole-grapheme ranges. The message
  // picker matches literal substrings, including inside a composed glyph.
  if (alignMatch === 'grapheme' && end > start) {
    start = boundary(start, false);
    end = boundary(end, true);
  }
  const left = boundary(start - 44, true);
  const right = boundary(end + 52, false);
  const markEnd = boundary(Math.min(start + 72, end), false);
  const read = (a: number, b: number) => text.slice(a, b).replace(/\s+/gu, ' ');
  return {
    before: (left > 0 ? '…' : '') + read(left, start),
    match: read(start, markEnd) + (markEnd < end ? '…' : ''),
    after: read(end, right) + (right < text.length ? '…' : ''),
  };
}
