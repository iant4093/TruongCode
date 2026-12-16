// T102 — intra-line word-level diff for the Review diff.
//
// Pure, deterministic helpers with no React/DOM/Tauri dependencies:
//   * tokenize a code line into Unicode words/identifiers/numbers, whitespace
//     runs and single punctuation/symbol code points (`\p{…}` + `u` flag, so
//     emoji / surrogate pairs and combining marks are never split);
//   * pair changed lines inside each contiguous remove-run + add-run in a hunk
//     by the same index — only when the counts are not wildly different and
//     the two lines share enough non-whitespace tokens (>= 30% similarity);
//   * compute an LCS over the token streams (Myers-equivalent minimal edit
//     script for tokens, deterministic tie-break: prefer advancing the old
//     side) and expose the changed runs as UTF-16 offset ranges for each side;
//   * overlay those ranges on T92 Shiki token segments (splitting tokens at
//     range boundaries) or on plain text, so the DOM can add subtle `.diff-word`
//     background spans while the concatenated textContent stays byte-for-byte
//     equal to the raw line text (T49 quoting, T77 anchors, T92 exactness).
//
// Caps (all per file, all bounded so the work is linear-ish per changed line):
//   * > 500 changed lines          → no word marks for the file;
//   * either line > 2,000 chars    → that pair is not marked;
//   * either side > 400 tokens     → that pair is not marked;
//   * old/added count ratio > 3    → the whole block is not paired;
//   * similarity < 0.3             → that pair is not marked.
// Pure additions / pure deletions, context lines, CRLF-normalized text,
// whitespace-only lines without shared non-whitespace tokens, empty/binary
// diffs and over-cap files produce no marks (the plain diff is unchanged).
//
// Similarity = 2 × LCS(non-whitespace tokens) / (old non-ws + new non-ws
// tokens), i.e. a Dice coefficient over words/punctuation; whitespace tokens
// still participate in the LCS so a pure indentation change is highlighted on
// the whitespace itself instead of being mis-paired as a low-similarity line.
// The LCS is on tokens — not a semantic diff: renamed identifiers are
// highlighted whole, moved code is not detected, and whitespace-only
// changed lines without shared non-whitespace tokens are left unmarked.

import { parseUnifiedDiff, type DiffFile } from './diff';
import { reviewHighlightKey, type ReviewHighlightSegment } from './reviewHighlight';

/** Lines longer than this many UTF-16 code units are never word-diffed. */
export const REVIEW_WORD_DIFF_MAX_LINE_CHARS = 2_000;
/** A line with more tokens than this on either side is never word-diffed. */
export const REVIEW_WORD_DIFF_MAX_TOKENS = 400;
/** Minimum Dice similarity over non-whitespace tokens to pair two lines. */
export const REVIEW_WORD_DIFF_MIN_SIMILARITY = 0.3;
/** Skip the whole remove/add block when max(count) > ratio × min(count). */
export const REVIEW_WORD_DIFF_MAX_COUNT_RATIO = 3;
/** Files with more added + removed lines than this get no word marks. */
export const REVIEW_WORD_DIFF_MAX_CHANGED_LINES = 500;

/** Token class: a word/identifier/number, a whitespace run, or one punctuation/symbol code point. */
export type ReviewWordTokenKind = 'word' | 'whitespace' | 'punct';

/** One token plus its UTF-16 offsets in the normalized line text. */
export interface ReviewWordToken {
  kind: ReviewWordTokenKind;
  text: string;
  /** Inclusive UTF-16 code-unit start (always on a code-point boundary). */
  start: number;
  /** Exclusive UTF-16 code-unit end (always on a code-point boundary). */
  end: number;
}

/** A changed run in one line: `[start, end)` UTF-16 code units, code-point aligned. */
export interface ReviewWordRange {
  start: number;
  end: number;
}

/** Word-diff result for one paired removed/added line. */
export interface ReviewWordPairMarks {
  /** Changed ranges on the removed (old) line. */
  oldRanges: readonly ReviewWordRange[];
  /** Changed ranges on the added (new) line. */
  newRanges: readonly ReviewWordRange[];
  /** Dice similarity over non-whitespace tokens (0..1). */
  similarity: number;
}

/** Marks keyed by `fileIndex:hunkIndex:lineIndex` (both the old and new line index). */
export type ReviewWordDiffMap = ReadonlyMap<string, ReviewWordPairMarks>;

// Unicode-aware, deterministic tokenization: word runs include letters,
// numbers, combining marks and `_`; whitespace runs; everything else (including
// emoji and wide characters) is one code point per token. Because the pattern
// uses the `u` flag, `match[0].length` never splits a surrogate pair.
const TOKEN_PATTERN = /[\p{L}\p{N}\p{M}_]+|[\s]+|[^\s\p{L}\p{N}\p{M}_]/gu;
const WORD_START = /^[\p{L}\p{N}\p{M}_]/u;

/** Normalize CRLF / lone CR to LF (parsed diff lines are already LF-only). */
export function normalizeReviewWordLine(text: string): string {
  return text.replace(/\r\n?/g, '\n');
}

/**
 * Tokenize one line. Tokens are contiguous and cover the entire line: joining
 * their `text` always reproduces the input exactly. Deterministic and
 * Unicode-safe (code points, not UTF-16 units).
 */
export function tokenizeReviewWordLine(line: string): ReviewWordToken[] {
  const tokens: ReviewWordToken[] = [];
  if (typeof line !== 'string' || line.length === 0) return tokens;
  TOKEN_PATTERN.lastIndex = 0;
  let match: RegExpExecArray | null = TOKEN_PATTERN.exec(line);
  while (match !== null) {
    const text = match[0];
    if (text.length === 0) {
      // Defensive: a zero-width match would loop forever; advance one code point.
      TOKEN_PATTERN.lastIndex += 1;
    } else {
      const kind: ReviewWordTokenKind = /^\s/u.test(text)
        ? 'whitespace'
        : WORD_START.test(text)
          ? 'word'
          : 'punct';
      tokens.push({ kind, text, start: match.index, end: match.index + text.length });
    }
    match = TOKEN_PATTERN.exec(line);
  }
  return tokens;
}

/** LCS over two string arrays; returns which tokens of each side are matched. */
function lcsMarkMatched(
  a: readonly string[],
  b: readonly string[],
): { aMatched: boolean[]; bMatched: boolean[] } {
  const n = a.length;
  const m = b.length;
  const aMatched = new Array<boolean>(n).fill(false);
  const bMatched = new Array<boolean>(m).fill(false);
  if (n === 0 || m === 0) return { aMatched, bMatched };
  // Suffix DP table: dp[i][j] = LCS length of a[i:] and b[j:]. Bounded by the
  // per-line token caps (≤ 400 each), so at most 401 × 401 cells.
  const width = m + 1;
  const dp = new Uint32Array((n + 1) * width);
  for (let i = n - 1; i >= 0; i -= 1) {
    const aText = a[i] ?? '';
    for (let j = m - 1; j >= 0; j -= 1) {
      if (aText === b[j]) {
        dp[i * width + j] = (dp[(i + 1) * width + j + 1] ?? 0) + 1;
      } else {
        const skipA = dp[(i + 1) * width + j] ?? 0;
        const skipB = dp[i * width + j + 1] ?? 0;
        dp[i * width + j] = skipA >= skipB ? skipA : skipB;
      }
    }
  }
  // Deterministic backtrack: on a tie advance the old side first.
  let i = 0;
  let j = 0;
  while (i < n && j < m) {
    if (a[i] === b[j]) {
      aMatched[i] = true;
      bMatched[j] = true;
      i += 1;
      j += 1;
      continue;
    }
    const skipA = dp[(i + 1) * width + j] ?? 0;
    const skipB = dp[i * width + j + 1] ?? 0;
    if (skipA >= skipB) i += 1;
    else j += 1;
  }
  return { aMatched, bMatched };
}

/** Dice similarity over non-whitespace tokens (0..1). */
function tokenSimilarity(
  oldTokens: readonly ReviewWordToken[],
  newTokens: readonly ReviewWordToken[],
): number {
  const oldWords = oldTokens
    .filter((token) => token.kind !== 'whitespace')
    .map((token) => token.text);
  const newWords = newTokens
    .filter((token) => token.kind !== 'whitespace')
    .map((token) => token.text);
  if (oldWords.length === 0 || newWords.length === 0) return 0;
  const { aMatched } = lcsMarkMatched(oldWords, newWords);
  let matched = 0;
  for (const flag of aMatched) if (flag) matched += 1;
  return (2 * matched) / (oldWords.length + newWords.length);
}

/** Merge unmatched token runs into code-point-aligned UTF-16 ranges. */
function unmatchedRanges(
  tokens: readonly ReviewWordToken[],
  matched: readonly boolean[],
): ReviewWordRange[] {
  const ranges: ReviewWordRange[] = [];
  let start = -1;
  let end = -1;
  for (let index = 0; index < tokens.length; index += 1) {
    const token = tokens[index];
    if (token === undefined) continue;
    if (matched[index] === true) {
      if (start >= 0 && end > start) ranges.push({ start, end });
      start = -1;
      end = -1;
    } else {
      if (start < 0) start = token.start;
      end = token.end;
    }
  }
  if (start >= 0 && end > start) ranges.push({ start, end });
  return ranges;
}

/**
 * Word-level diff for one old/new line pair.
 *
 * Returns `null` (no marks) for identical text, over-cap lines, low-similarity
 * pairs (including pure whitespace-only pairs with no shared non-whitespace
 * tokens) and anything that is not two non-empty strings. CRLF / lone CR in
 * the inputs is normalized to LF before tokenizing, so the returned ranges are
 * relative to the normalized text.
 */
export function wordDiffRanges(oldText: string, newText: string): ReviewWordPairMarks | null {
  if (typeof oldText !== 'string' || typeof newText !== 'string') return null;
  const oldLine = normalizeReviewWordLine(oldText);
  const newLine = normalizeReviewWordLine(newText);
  if (oldLine.length === 0 || newLine.length === 0) return null;
  if (oldLine.length > REVIEW_WORD_DIFF_MAX_LINE_CHARS) return null;
  if (newLine.length > REVIEW_WORD_DIFF_MAX_LINE_CHARS) return null;
  if (oldLine === newLine) return null;
  const oldTokens = tokenizeReviewWordLine(oldLine);
  const newTokens = tokenizeReviewWordLine(newLine);
  if (oldTokens.length === 0 || newTokens.length === 0) return null;
  if (oldTokens.length > REVIEW_WORD_DIFF_MAX_TOKENS) return null;
  if (newTokens.length > REVIEW_WORD_DIFF_MAX_TOKENS) return null;
  const similarity = tokenSimilarity(oldTokens, newTokens);
  if (similarity < REVIEW_WORD_DIFF_MIN_SIMILARITY) return null;
  const { aMatched, bMatched } = lcsMarkMatched(
    oldTokens.map((token) => token.text),
    newTokens.map((token) => token.text),
  );
  const oldRanges = unmatchedRanges(oldTokens, aMatched);
  const newRanges = unmatchedRanges(newTokens, bMatched);
  // Identical token streams (e.g. differing only in an ignored CR) → no marks.
  if (oldRanges.length === 0 && newRanges.length === 0) return null;
  return { oldRanges, newRanges, similarity };
}

export interface BuildReviewWordDiffOptions {
  /** Parsed diff (`parseUnifiedDiff(diff)`) when the caller already has it. */
  parsed?: readonly DiffFile[];
  /** Override the file-level changed-line cap (tests/diagnostics). */
  maxChangedLines?: number;
}

/** Count added + removed lines across parsed diff files. */
export function countReviewWordChangedLines(files: readonly DiffFile[]): number {
  let changed = 0;
  for (const file of files) {
    for (const hunk of file.hunks) {
      for (const line of hunk.lines) {
        if (line.kind !== 'context') changed += 1;
      }
    }
  }
  return changed;
}

/**
 * Build word-diff marks for every qualifying changed line pair in a diff.
 *
 * Within each hunk, a maximal run of non-context lines is split into removed
 * and added lines (order preserved) and paired by the same index. A block is
 * skipped when `max(removed, added) > 3 × min(removed, added)` (e.g. one line
 * replaced by four); each pair is then skipped by [`wordDiffRanges`] when it
 * is over the line/token caps or below the similarity threshold. Files over
 * the changed-line cap (`maxChangedLines`, default 500) get no marks at all.
 *
 * Returns `null` when there is nothing to mark (or the file is over the cap);
 * otherwise a map keyed by both the old and the new line's
 * `fileIndex:hunkIndex:lineIndex` pointing at the same pair marks.
 */
export function buildReviewWordDiff(
  diff: string,
  options: BuildReviewWordDiffOptions = {},
): ReviewWordDiffMap | null {
  if (typeof diff !== 'string' || diff.length === 0) return null;
  const files = options.parsed ?? parseUnifiedDiff(diff);
  if (files.length === 0) return null;
  if (
    countReviewWordChangedLines(files) >
    (options.maxChangedLines ?? REVIEW_WORD_DIFF_MAX_CHANGED_LINES)
  ) {
    return null;
  }
  const map = new Map<string, ReviewWordPairMarks>();
  for (let fileIndex = 0; fileIndex < files.length; fileIndex += 1) {
    const file = files[fileIndex];
    if (file === undefined) continue;
    for (let hunkIndex = 0; hunkIndex < file.hunks.length; hunkIndex += 1) {
      const hunk = file.hunks[hunkIndex];
      if (hunk === undefined) continue;
      let lineIndex = 0;
      while (lineIndex < hunk.lines.length) {
        const current = hunk.lines[lineIndex];
        if (current === undefined || current.kind === 'context') {
          lineIndex += 1;
          continue;
        }
        // One contiguous changed block: removed run + added run.
        const removed: Array<{ index: number; text: string }> = [];
        const added: Array<{ index: number; text: string }> = [];
        while (lineIndex < hunk.lines.length) {
          const line = hunk.lines[lineIndex];
          if (line === undefined || line.kind === 'context') break;
          if (line.kind === 'remove') removed.push({ index: lineIndex, text: line.text });
          else added.push({ index: lineIndex, text: line.text });
          lineIndex += 1;
        }
        const pairCount = Math.min(removed.length, added.length);
        if (pairCount === 0) continue;
        const largest = Math.max(removed.length, added.length);
        if (largest > REVIEW_WORD_DIFF_MAX_COUNT_RATIO * pairCount) continue;
        for (let pair = 0; pair < pairCount; pair += 1) {
          const oldLine = removed[pair];
          const newLine = added[pair];
          if (oldLine === undefined || newLine === undefined) continue;
          const marks = wordDiffRanges(oldLine.text, newLine.text);
          if (marks === null) continue;
          map.set(reviewHighlightKey(fileIndex, hunkIndex, oldLine.index), marks);
          map.set(reviewHighlightKey(fileIndex, hunkIndex, newLine.index), marks);
        }
      }
    }
  }
  return map.size > 0 ? map : null;
}

/** Changed ranges for one line from a word-diff map (`[]` when unmarked). */
export function reviewWordRangesAt(
  map: ReviewWordDiffMap | null | undefined,
  key: string,
  side: 'old' | 'new',
): readonly ReviewWordRange[] {
  const marks = map?.get(key);
  if (marks === undefined) return [];
  return side === 'old' ? marks.oldRanges : marks.newRanges;
}

/** Sort, clamp-check and merge ranges; `null` when a range is outside `[0, length)`. */
function normalizeWordRanges(
  ranges: readonly ReviewWordRange[],
  length: number,
): ReviewWordRange[] | null {
  const sorted: ReviewWordRange[] = [];
  for (const range of ranges) {
    if (
      !Number.isInteger(range.start) ||
      !Number.isInteger(range.end) ||
      range.start < 0 ||
      range.end > length ||
      range.start >= range.end
    ) {
      return null;
    }
    sorted.push({ start: range.start, end: range.end });
  }
  sorted.sort((left, right) => left.start - right.start || left.end - right.end);
  const merged: ReviewWordRange[] = [];
  for (const range of sorted) {
    const previous = merged[merged.length - 1];
    if (previous !== undefined && range.start <= previous.end) {
      previous.end = Math.max(previous.end, range.end);
    } else {
      merged.push({ ...range });
    }
  }
  return merged;
}

/** One plain-text slice with its changed flag. */
export interface ReviewWordSegment {
  text: string;
  changed: boolean;
}

function pushSegment(
  segments: Array<{ text: string; changed: boolean }>,
  text: string,
  changed: boolean,
): void {
  if (text.length === 0) return;
  const previous = segments[segments.length - 1];
  if (previous !== undefined && previous.changed === changed) {
    previous.text += text;
  } else {
    segments.push({ text, changed });
  }
}

/**
 * Split plain line text into changed/unchanged runs. Returns `null` when the
 * ranges are malformed or the split would not reproduce `text` exactly; joining
 * every segment's `text` always equals the input.
 */
export function splitReviewWordRanges(
  text: string,
  ranges: readonly ReviewWordRange[],
): ReviewWordSegment[] | null {
  if (typeof text !== 'string') return null;
  const clean = normalizeWordRanges(ranges, text.length);
  if (clean === null) return null;
  if (text.length === 0) return [];
  const segments: ReviewWordSegment[] = [];
  let cursor = 0;
  for (const range of clean) {
    if (range.start > cursor) pushSegment(segments, text.slice(cursor, range.start), false);
    pushSegment(segments, text.slice(range.start, range.end), true);
    cursor = range.end;
  }
  if (cursor < text.length) pushSegment(segments, text.slice(cursor), false);
  return segments;
}

/**
 * A T92 highlight segment plus whether it falls inside a changed word range.
 * Identical `text`/style fields to `ReviewHighlightSegment` so the existing
 * token renderer keeps using inline colors; `changed` toggles `.diff-word`.
 */
export interface ReviewWordOverlaySegment extends ReviewHighlightSegment {
  changed: boolean;
}

/**
 * Overlay changed word ranges on Shiki token segments, splitting tokens at
 * range boundaries and merging adjacent pieces with identical style + changed
 * flag. The concatenated text is identical to the concatenated token text;
 * returns `null` for malformed/out-of-bounds ranges so callers can fall back
 * to plain text. Never introduces or drops a character.
 */
export function overlayReviewWordRanges(
  segments: readonly ReviewHighlightSegment[],
  ranges: readonly ReviewWordRange[],
): ReviewWordOverlaySegment[] | null {
  const total = segments.reduce((sum, segment) => sum + segment.text.length, 0);
  const clean = normalizeWordRanges(ranges, total);
  if (clean === null) return null;
  if (total === 0) return [];
  const out: ReviewWordOverlaySegment[] = [];
  let rangeIndex = 0;
  let offset = 0;
  for (const segment of segments) {
    const segmentStart = offset;
    const segmentEnd = offset + segment.text.length;
    offset = segmentEnd;
    if (segment.text.length === 0) continue;
    let local = 0;
    while (local < segment.text.length) {
      const absolute = segmentStart + local;
      while (rangeIndex < clean.length && (clean[rangeIndex]?.end ?? Infinity) <= absolute) {
        rangeIndex += 1;
      }
      const range = clean[rangeIndex];
      let endAbsolute: number;
      let changed = false;
      if (range !== undefined && range.start <= absolute) {
        changed = true;
        endAbsolute = Math.min(range.end, segmentEnd);
      } else if (range !== undefined && range.start < segmentEnd) {
        endAbsolute = range.start;
      } else {
        endAbsolute = segmentEnd;
      }
      // Always make progress, even if a pathological range starts inside a
      // surrogate pair (our own ranges never do).
      const length = Math.max(1, endAbsolute - absolute);
      const text = segment.text.slice(local, local + length);
      const previous = out[out.length - 1];
      if (
        previous !== undefined &&
        previous.changed === changed &&
        previous.color === segment.color &&
        previous.italic === segment.italic &&
        previous.bold === segment.bold &&
        previous.underline === segment.underline &&
        previous.strike === segment.strike
      ) {
        previous.text += text;
      } else {
        out.push({
          text,
          changed,
          ...(segment.color !== undefined ? { color: segment.color } : {}),
          ...(segment.italic ? { italic: true } : {}),
          ...(segment.bold ? { bold: true } : {}),
          ...(segment.underline ? { underline: true } : {}),
          ...(segment.strike ? { strike: true } : {}),
        });
      }
      local += length;
    }
  }
  return out;
}
