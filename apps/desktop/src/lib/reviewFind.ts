import type { ReviewFile } from '../contract';
import { parseUnifiedDiff } from './diff';
import { searchFile, type FileHits } from './fileSearch';
import { reviewHighlightKey } from './reviewHighlight';
import { reviewSplitRows } from './reviewLayout';

export const MAX_REVIEW_FIND_QUERY = 256;

export interface ReviewFindRow<File = ReviewFile> {
  file: File;
  key: string;
  side: 'old' | 'new';
  line: number;
}

export interface ReviewFindIndex<File = ReviewFile> {
  rows: ReviewFindRow<File>[];
  text: string[];
  partial: boolean;
}

export interface ReviewFindMark {
  start: number;
  end: number;
  current: boolean;
}

export type ReviewFindMarks = ReadonlyMap<string, readonly ReviewFindMark[]>;

/** Index only the code the renderer actually got. No gutter text, patch
 * headers, comments, omitted sections, or lookups of workspace files.
 * Defense in depth for the host's 200-file / 512 KiB total patch budget. */
export function indexReview(
  files: readonly ReviewFile[],
  split: boolean,
  context?: { file: ReviewFile; diff: string },
): ReviewFindIndex {
  const rows: ReviewFindRow[] = [];
  const text: string[] = [];
  let partial = files.length > 200;
  let remaining = 512 * 1024;
  for (const file of files.slice(0, 200)) {
    if (file.binary || !file.diff) continue;
    if (file.diff.length > remaining) {
      partial = true;
      break;
    }
    remaining -= file.diff.length;
    // One verified file may display additional context. Keep the original
    // object as the hit owner so a step can move to another file and retire
    // the context without retiring the active search or retaining the body.
    const extra = context?.file === file ? context.diff : null;
    const parsed = parseUnifiedDiff(extra && extra.length <= 65536 ? extra : file.diff);
    if (!parsed.length) partial = true;
    parsed.forEach((section, f) => section.hunks.forEach((hunk, h) => {
      const order = hunk.lines.map((_, i) => i);
      if (split) {
        const positions = reviewSplitRows(hunk);
        // Read a visual row left to right. The old-side context is only
        // a copy, with one searchable anchor on the new side.
        order.sort((a, b) => positions[a]! - positions[b]! || a - b);
      }
      for (const i of order) {
        const line = hunk.lines[i]!;
        if (!line.text) continue;
        const side = line.kind === 'remove' ? 'old' : 'new';
        const number = side === 'old' ? line.oldLine : line.newLine;
        if (number === null) continue;
        rows.push({ file, key: reviewHighlightKey(f, h, i), side, line: number });
        text.push(line.text);
      }
    }));
  }
  return { rows, text, partial };
}

export interface ReviewFindLocation<File = ReviewFile> {
  row: ReviewFindRow<File>;
  start: number;
}

export function reviewFindResults<File>(index: ReviewFindIndex<File>, query: string) {
  const hits = searchFile(index.text, query.slice(0, MAX_REVIEW_FIND_QUERY));
  return {
    count: hits.count,
    at(i: number): ReviewFindLocation<File> | null {
      const hit = hits.at(i);
      return hit ? { row: index.rows[hit.line - 1]!, start: hit.start } : null;
    },
    /** A width/layout change can reorder adjacent deletions and additions.
     * Keep the exact occurrence, even on a repeated or renamed line. */
    current(location: ReviewFindLocation<File> | null): number {
      if (!location) return 0;
      // The hunk/row key changes when unchanged lines become visible.
      const { file, side, line: number } = location.row;
      const line = index.rows.findIndex((r) => r.file === file && r.side === side && r.line === number) + 1;
      if (!line) return 0;
      for (let i = hits.firstOnOrAfter(line); i < hits.count; i++) {
        const hit = hits.at(i)!;
        if (hit.line !== line) break;
        if (hit.start === location.start) return i;
      }
      return 0;
    },
    marks: (i: number) => nearbyMarks(index.rows, hits, i),
  };
}

/** Keep every occurrence navigable with packed offsets. Bound markup for
 * very common terms and only create it for the active file. */
function nearbyMarks<File>(rows: ReviewFindRow<File>[], hits: FileHits, current: number): ReviewFindMarks {
  const marks = new Map<string, ReviewFindMark[]>();
  const active = hits.at(current);
  if (!active) return marks;
  const file = rows[active.line - 1]!.file;
  for (let i = Math.max(0, current - 384); i < Math.min(current + 385, hits.count); i++) {
    const hit = hits.at(i)!;
    const row = rows[hit.line - 1]!;
    if (row.file !== file) continue;
    const ranges = marks.get(row.key) ?? [];
    ranges.push({ start: hit.start, end: hit.end, current: i === current });
    marks.set(row.key, ranges);
  }
  return marks;
}
