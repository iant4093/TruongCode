import { compileLiteralSearch } from './textSearch';

// Source search uses the loaded file snapshot only. Offsets are UTF-16 code
// units into its original lines, so they also address syntax-highlighted text.
export interface FileHit {
  line: number;
  start: number;
  end: number;
}

export interface FileHits {
  count: number;
  at(index: number): FileHit | undefined;
  firstOnOrAfter(line: number): number;
}

export interface FileFindPosition {
  hits: FileHits;
  current: number;
  /** Repaint the match but keep the tab's saved viewport until an explicit jump. */
  passive?: boolean;
}

/** Non-overlapping literal matches, without gutters or synthetic newlines.
 * Pack triples instead of allocating a range object per occurrence. Even a
 * single repeated character in the entire 512 KiB preview stays navigable. */
export function searchFile(lines: readonly string[], query: string): FileHits {
  const hits: number[] = [];
  if (query && !/[\r\n]/.test(query)) {
    const scan = compileLiteralSearch(query);
    lines.forEach((line, index) => {
      scan(line, (start, end) => hits.push(index + 1, start, end));
    });
  }
  const count = hits.length / 3;
  return {
    count,
    at(index) {
      if (!Number.isInteger(index) || index < 0 || index >= count) return undefined;
      const i = index * 3;
      return { line: hits[i]!, start: hits[i + 1]!, end: hits[i + 2]! };
    },
    firstOnOrAfter(line) {
      let lo = 0;
      let hi = count;
      while (lo < hi) {
        const mid = (lo + hi) >>> 1;
        if (hits[mid * 3]! < line) lo = mid + 1;
        else hi = mid;
      }
      return lo;
    },
  };
}
