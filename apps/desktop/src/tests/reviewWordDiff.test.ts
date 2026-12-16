// T102 pure tests for intra-line word-level diffing (`lib/reviewWordDiff.ts`):
// tokenization (words / whitespace / punctuation, Unicode + emoji + combining
// marks, contiguous offsets), LCS changed ranges, similarity + pairing
// heuristics, caps (long lines, token count, changed lines), CRLF, pure
// additions/deletions, block count ratio, deterministic output and the
// Shiki-overlay / plain-text split helpers used by ReviewDiff.
import { describe, expect, it } from 'vitest';
import { parseUnifiedDiff } from '../lib/diff';
import {
  buildReviewWordDiff,
  countReviewWordChangedLines,
  normalizeReviewWordLine,
  overlayReviewWordRanges,
  REVIEW_WORD_DIFF_MAX_CHANGED_LINES,
  REVIEW_WORD_DIFF_MAX_COUNT_RATIO,
  REVIEW_WORD_DIFF_MAX_LINE_CHARS,
  REVIEW_WORD_DIFF_MAX_TOKENS,
  REVIEW_WORD_DIFF_MIN_SIMILARITY,
  reviewWordRangesAt,
  splitReviewWordRanges,
  tokenizeReviewWordLine,
  wordDiffRanges,
  type ReviewWordRange,
} from '../lib/reviewWordDiff';
import {
  reviewHighlightKey,
  type ReviewHighlightSegment,
} from '../lib/reviewHighlight';

/** Text slices covered by changed ranges (for readable assertions). */
function changedSlices(text: string, ranges: readonly ReviewWordRange[]): string[] {
  return ranges.map((range) => text.slice(range.start, range.end));
}

/** Reconstruct text from plain word segments. */
function joinSegments(segments: readonly { text: string }[] | null): string | null {
  return segments === null ? null : segments.map((segment) => segment.text).join('');
}

function makeDiff(hunks: string[][]): string {
  return [
    'diff --git a/sample.ts b/sample.ts',
    'index 1111111..2222222 100644',
    '--- a/sample.ts',
    '+++ b/sample.ts',
    ...hunks.flat(),
    '',
  ].join('\n');
}

describe('tokenizeReviewWordLine — contiguous Unicode tokens', () => {
  it('classifies words/identifiers/numbers, whitespace runs and punctuation', () => {
    const tokens = tokenizeReviewWordLine('const total_count2 = items[0] + 1;');
    expect(tokens.map((token) => token.kind)).toEqual([
      'word',
      'whitespace',
      'word',
      'whitespace',
      'punct',
      'whitespace',
      'word',
      'punct',
      'word',
      'punct',
      'whitespace',
      'punct',
      'whitespace',
      'word',
      'punct',
    ]);
    expect(tokens).toHaveLength(15);
    expect(tokens[0]?.text).toBe('const');
    expect(tokens[2]?.text).toBe('total_count2');
    expect(tokens[1]?.text).toBe(' ');
    expect(tokens[6]?.text).toBe('items');
  });

  it('covers the entire line contiguously and deterministically', () => {
    const line = '  const café = "héllo 👋"; // 日本語 🚀\treturn;';
    const tokens = tokenizeReviewWordLine(line);
    expect(tokens.map((token) => token.text).join('')).toBe(line);
    for (let index = 1; index < tokens.length; index += 1) {
      expect(tokens[index]?.start).toBe(tokens[index - 1]?.end);
    }
    expect(tokens[0]?.start).toBe(0);
    expect(tokens[tokens.length - 1]?.end).toBe(line.length);
    // Regex state is reset per call: the same line tokenizes identically.
    expect(tokenizeReviewWordLine(line)).toEqual(tokens);
  });

  it('keeps surrogate pairs / emoji / combining marks whole (no code-unit split)', () => {
    const line = 'say("👋🏽 hi") // e\u0301';
    const tokens = tokenizeReviewWordLine(line);
    expect(tokens.map((token) => token.text).join('')).toBe(line);
    // 👋🏽 is two code points (emoji + skin-tone modifier, 4 UTF-16 code units);
    // each token is a whole code point, never a lone surrogate.
    const emojiTokens = tokens.filter(
      (token) => token.text.includes('👋') || token.text === '🏽',
    );
    expect(emojiTokens.map((token) => token.text)).toEqual(['👋', '🏽']);
    expect(emojiTokens.map((token) => token.text).join('').length).toBe(4);
    const accented = tokens.find((token) => token.text === 'e\u0301');
    expect(accented?.kind).toBe('word');
    for (const token of tokens) {
      // A token slice must never start/end between a high and low surrogate.
      const first = token.text.charCodeAt(0);
      const last = token.text.charCodeAt(token.text.length - 1);
      expect(first >= 0xd800 && first <= 0xdbff && token.text.length === 1).toBe(false);
      expect(last >= 0xdc00 && last <= 0xdfff && token.text.length === 1).toBe(false);
    }
  });

  it('returns [] for an empty line', () => {
    expect(tokenizeReviewWordLine('')).toEqual([]);
  });
});

describe('wordDiffRanges — LCS changed ranges per side', () => {
  it('marks only the changed number on both sides', () => {
    const oldText = 'const count = 1;';
    const newText = 'const count = 2;';
    const marks = wordDiffRanges(oldText, newText);
    expect(marks).not.toBeNull();
    expect(changedSlices(oldText, marks?.oldRanges ?? [])).toEqual(['1']);
    expect(changedSlices(newText, marks?.newRanges ?? [])).toEqual(['2']);
    expect(marks?.similarity).toBeGreaterThan(0.5);
  });

  it('highlights an identifier rename and keeps unchanged words unmarked', () => {
    const oldText = 'const total = subtotal + tax;';
    const newText = 'const total = subtotal + shipping;';
    const marks = wordDiffRanges(oldText, newText);
    expect(changedSlices(oldText, marks?.oldRanges ?? [])).toEqual(['tax']);
    expect(changedSlices(newText, marks?.newRanges ?? [])).toEqual(['shipping']);
  });

  it('marks changed whitespace runs when only indentation/spacing changes', () => {
    const oldText = 'const  x = 1;';
    const newText = 'const x = 1;';
    const marks = wordDiffRanges(oldText, newText);
    expect(marks).not.toBeNull();
    expect(changedSlices(oldText, marks?.oldRanges ?? [])).toEqual(['  ']);
    expect(changedSlices(newText, marks?.newRanges ?? [])).toEqual([' ']);
    // A pure reindent is still pairs via shared words (not whitespace-only).
    const indented = wordDiffRanges('  return value;', '    return value;');
    expect(changedSlices('  return value;', indented?.oldRanges ?? [])).toEqual(['  ']);
    expect(changedSlices('    return value;', indented?.newRanges ?? [])).toEqual(['    ']);
  });

  it('handles emoji / astral characters by code point without splitting surrogates', () => {
    const oldText = 'const greeting = "hello 👋";';
    const newText = 'const greeting = "hello 🌍";';
    const marks = wordDiffRanges(oldText, newText);
    expect(marks).not.toBeNull();
    expect(changedSlices(oldText, marks?.oldRanges ?? [])).toEqual(['👋']);
    expect(changedSlices(newText, marks?.newRanges ?? [])).toEqual(['🌍']);
    for (const range of [...(marks?.oldRanges ?? []), ...(marks?.newRanges ?? [])]) {
      // Ranges on the old/new text are whole code points (emoji = 2 code units).
      expect(range.end - range.start).toBe(2);
    }
    const oldSegments = splitReviewWordRanges(oldText, marks?.oldRanges ?? []);
    expect(joinSegments(oldSegments)).toBe(oldText);
    expect(oldSegments?.filter((segment) => segment.changed).map((segment) => segment.text)).toEqual([
      '👋',
    ]);
  });

  it('normalizes CRLF / lone CR to LF before diffing and reports ranges on the normalized text', () => {
    const lfOld = 'const a = 1;\nconst b = 2;';
    const lfNew = 'const a = 9;\nconst b = 2;';
    const crlfOld = 'const a = 1;\r\nconst b = 2;';
    const crlfNew = 'const a = 9;\r\nconst b = 2;';
    expect(normalizeReviewWordLine(crlfOld)).toBe(lfOld);
    expect(normalizeReviewWordLine('a\rb')).toBe('a\nb');
    const lfMarks = wordDiffRanges(lfOld, lfNew);
    const crlfMarks = wordDiffRanges(crlfOld, crlfNew);
    expect(crlfMarks).toEqual(lfMarks);
    // Ranges are relative to the normalized text, so splitting reproduces it.
    expect(joinSegments(splitReviewWordRanges(normalizeReviewWordLine(crlfOld), crlfMarks?.oldRanges ?? []))).toBe(
      lfOld,
    );
    expect(crlfMarks?.oldRanges).toEqual([{ start: 10, end: 11 }]);
  });

  it('returns null for identical lines, empty sides and whitespace-only lines with no shared words', () => {
    expect(wordDiffRanges('const x = 1;', 'const x = 1;')).toBeNull();
    expect(wordDiffRanges('', 'const x = 1;')).toBeNull();
    expect(wordDiffRanges('const x = 1;', '')).toBeNull();
    expect(wordDiffRanges('   ', '    ')).toBeNull();
    expect(wordDiffRanges('  ', '  ')).toBeNull();
    // CR-only difference normalizes to identical text → no marks.
    expect(wordDiffRanges('const x = 1;\r\n', 'const x = 1;\n')).toBeNull();
  });

  it('pairs only at or above the 30% non-whitespace-token similarity threshold', () => {
    expect(REVIEW_WORD_DIFF_MIN_SIMILARITY).toBe(0.3);
    // 10 vs 10 non-ws tokens with 3 shared → Dice 6/20 = 0.3 → accepted.
    const atThreshold = wordDiffRanges(
      'a b c d e f g h i j',
      'a b c x y z 1 2 3 4',
    );
    expect(atThreshold).not.toBeNull();
    expect(atThreshold?.similarity).toBeCloseTo(0.3, 10);
    // 2 shared of 10 vs 10 → 0.2 → below threshold, no marks.
    expect(wordDiffRanges('a b c d e f g h i j', 'a b x y z 1 2 3 4 5')).toBeNull();
    // Completely different lines → no pair.
    expect(wordDiffRanges('alpha beta gamma', 'delta epsilon zeta')).toBeNull();
    // Shared whitespace alone never reaches the threshold (non-ws similarity).
    expect(wordDiffRanges('    alpha     beta', '    gamma     delta')).toBeNull();
  });

  it('is deterministic across repeated calls', () => {
    const oldText = 'function greet(name) { return "hi " + name; }';
    const newText = 'function greet(user) { return `hello ${user}`; }';
    const first = wordDiffRanges(oldText, newText);
    const second = wordDiffRanges(oldText, newText);
    expect(first).toEqual(second);
    expect(first).not.toBeNull();
    // Every changed range is sorted, non-overlapping and slices back exactly.
    const ranges = first?.oldRanges ?? [];
    for (let index = 0; index < ranges.length; index += 1) {
      const range = ranges[index];
      expect(range?.start).toBeLessThan(range?.end ?? 0);
      if (index > 0) expect(range?.start).toBeGreaterThanOrEqual(ranges[index - 1]?.end ?? 0);
      expect(oldText.slice(range?.start, range?.end)).toBe(
        oldText.slice(range?.start, range?.end),
      );
    }
  });

  it('falls back to no marks for lines over the 2,000-char cap', () => {
    expect(REVIEW_WORD_DIFF_MAX_LINE_CHARS).toBe(2_000);
    const prefix = 'const value = "';
    const suffix = '";';
    const oldLine = `${prefix}${'a'.repeat(REVIEW_WORD_DIFF_MAX_LINE_CHARS)}${suffix}`;
    const newLine = oldLine.replace('"a', '"b');
    expect(oldLine.length).toBeGreaterThan(REVIEW_WORD_DIFF_MAX_LINE_CHARS);
    expect(wordDiffRanges(oldLine, newLine)).toBeNull();

    // Exactly at the cap is still eligible.
    const base = `${prefix}${'a'.repeat(REVIEW_WORD_DIFF_MAX_LINE_CHARS - prefix.length - suffix.length)}${suffix}`;
    expect(base.length).toBe(REVIEW_WORD_DIFF_MAX_LINE_CHARS);
    const changed = `${prefix}${'a'.repeat(REVIEW_WORD_DIFF_MAX_LINE_CHARS - prefix.length - suffix.length - 1)}b${suffix}`;
    expect(changed.length).toBe(REVIEW_WORD_DIFF_MAX_LINE_CHARS);
    expect(wordDiffRanges(base, changed)).not.toBeNull();
  });

  it('falls back to no marks above 400 tokens per line, but allows exactly 400', () => {
    expect(REVIEW_WORD_DIFF_MAX_TOKENS).toBe(400);
    const atCapOld = `a${';'.repeat(REVIEW_WORD_DIFF_MAX_TOKENS - 1)}`;
    const atCapNew = `b${';'.repeat(REVIEW_WORD_DIFF_MAX_TOKENS - 1)}`;
    expect(tokenizeReviewWordLine(atCapOld)).toHaveLength(REVIEW_WORD_DIFF_MAX_TOKENS);
    const marks = wordDiffRanges(atCapOld, atCapNew);
    expect(marks).not.toBeNull();
    expect(changedSlices(atCapOld, marks?.oldRanges ?? [])).toEqual(['a']);
    expect(changedSlices(atCapNew, marks?.newRanges ?? [])).toEqual(['b']);

    const overCapOld = `a${';'.repeat(REVIEW_WORD_DIFF_MAX_TOKENS)}`;
    const overCapNew = `b${';'.repeat(REVIEW_WORD_DIFF_MAX_TOKENS)}`;
    expect(tokenizeReviewWordLine(overCapOld)).toHaveLength(REVIEW_WORD_DIFF_MAX_TOKENS + 1);
    expect(wordDiffRanges(overCapOld, overCapNew)).toBeNull();
  });
});

describe('buildReviewWordDiff — hunk pairing heuristics', () => {
  it('pairs removed and added lines by the same index inside one change block', () => {
    const diff = makeDiff([
      [
        '@@ -1,5 +1,5 @@',
        ' const keep = true;',
        '-const count = 1;',
        '-const label = "old";',
        '+const count = 2;',
        '+const label = "new";',
        ' export default keep;',
      ],
    ]);
    const map = buildReviewWordDiff(diff);
    expect(map).not.toBeNull();
    // file 0, hunk 0: remove lines are indices 1 and 2, add lines 3 and 4.
    const old0 = map?.get(reviewHighlightKey(0, 0, 1));
    const new0 = map?.get(reviewHighlightKey(0, 0, 3));
    const old1 = map?.get(reviewHighlightKey(0, 0, 2));
    const new1 = map?.get(reviewHighlightKey(0, 0, 4));
    expect(old0).toBeDefined();
    expect(old0).toBe(new0);
    expect(changedSlices('const count = 1;', old0?.oldRanges ?? [])).toEqual(['1']);
    expect(changedSlices('const count = 2;', old0?.newRanges ?? [])).toEqual(['2']);
    expect(old1).toBeDefined();
    expect(old1).toBe(new1);
    expect(changedSlices('const label = "old";', old1?.oldRanges ?? [])).toEqual(['old']);
    expect(changedSlices('const label = "new";', old1?.newRanges ?? [])).toEqual(['new']);
    // Context rows never carry marks.
    expect(map?.has(reviewHighlightKey(0, 0, 0))).toBe(false);
    expect(map?.has(reviewHighlightKey(0, 0, 5))).toBe(false);
    expect(reviewWordRangesAt(map, reviewHighlightKey(0, 0, 1), 'old')).toEqual(old0?.oldRanges);
    expect(reviewWordRangesAt(map, reviewHighlightKey(0, 0, 3), 'new')).toEqual(old0?.newRanges);
    expect(reviewWordRangesAt(map, reviewHighlightKey(0, 0, 1), 'new')).toEqual(old0?.newRanges);
    expect(reviewWordRangesAt(null, reviewHighlightKey(0, 0, 1), 'old')).toEqual([]);
  });

  it('skips pairing for low-similarity lines (no marks) while marking similar siblings', () => {
    const diff = makeDiff([
      [
        '@@ -1,2 +1,2 @@',
        '-const counter = 1;',
        '-alpha beta gamma delta',
        '+const counter = 2;',
        '+omega sigma tau phi',
      ],
    ]);
    const map = buildReviewWordDiff(diff);
    expect(map).not.toBeNull();
    expect(changedSlices('const counter = 1;', map?.get(reviewHighlightKey(0, 0, 0))?.oldRanges ?? [])).toEqual([
      '1',
    ]);
    expect(map?.has(reviewHighlightKey(0, 0, 1))).toBe(false);
    expect(map?.has(reviewHighlightKey(0, 0, 3))).toBe(false);
  });

  it('never marks pure additions or pure deletions (no pair)', () => {
    const additionOnly = makeDiff([['@@ -0,0 +1,2 @@', '+const a = 1;', '+const b = 2;']]);
    expect(buildReviewWordDiff(additionOnly)).toBeNull();
    const deletionOnly = makeDiff([['@@ -1,2 +0,0 @@', '-const a = 1;', '-const b = 2;']]);
    expect(buildReviewWordDiff(deletionOnly)).toBeNull();
    const mixed = makeDiff([
      ['@@ -1,2 +1,3 @@', ' const keep = true;', '-const removed = 1;', '+const added = 2;', '+const extra = 3;'],
    ]);
    const map = buildReviewWordDiff(mixed);
    // 1 removed vs 2 added → ratio 2 ≤ 3: only index 0 is paired; extra is unmarked.
    expect(map?.has(reviewHighlightKey(0, 0, 1))).toBe(true);
    expect(map?.has(reviewHighlightKey(0, 0, 2))).toBe(true);
    expect(map?.has(reviewHighlightKey(0, 0, 3))).toBe(false);
  });

  it('skips the whole block when counts differ wildly (ratio > 3)', () => {
    expect(REVIEW_WORD_DIFF_MAX_COUNT_RATIO).toBe(3);
    const diff = makeDiff([
      [
        '@@ -1,1 +1,4 @@',
        '-const value = 1;',
        '+const value = 2;',
        '+const other = 3;',
        '+const more = 4;',
        '+const last = 5;',
      ],
    ]);
    expect(buildReviewWordDiff(diff)).toBeNull();
    // 1 removed vs 3 added is at the ratio limit → still pairs index 0.
    const atLimit = makeDiff([
      ['@@ -1,1 +1,3 @@', '-const value = 1;', '+const value = 2;', '+const other = 3;', '+const more = 4;'],
    ]);
    const map = buildReviewWordDiff(atLimit);
    expect(map?.has(reviewHighlightKey(0, 0, 0))).toBe(true);
    expect(map?.has(reviewHighlightKey(0, 0, 1))).toBe(true);
    expect(map?.has(reviewHighlightKey(0, 0, 2))).toBe(false);
  });

  it('handles 2 removed → 1 added by pairing the first removed line only', () => {
    const diff = makeDiff([
      [
        '@@ -1,3 +1,2 @@',
        '-const total = 1;',
        '-const label = "old";',
        '+const total = 2;',
        ' export default total;',
      ],
    ]);
    const map = buildReviewWordDiff(diff);
    expect(changedSlices('const total = 1;', map?.get(reviewHighlightKey(0, 0, 0))?.oldRanges ?? [])).toEqual([
      '1',
    ]);
    expect(map?.has(reviewHighlightKey(0, 0, 1))).toBe(false);
    expect(changedSlices('const total = 2;', map?.get(reviewHighlightKey(0, 0, 2))?.newRanges ?? [])).toEqual([
      '2',
    ]);
  });

  it('keys marks by file/hunk/line index across multiple hunks and files', () => {
    const diff = [
      'diff --git a/one.ts b/one.ts',
      '--- a/one.ts',
      '+++ b/one.ts',
      '@@ -1,1 +1,1 @@',
      '-const a = 1;',
      '+const a = 2;',
      '@@ -10,1 +10,1 @@',
      '-const b = 3;',
      '+const b = 4;',
      'diff --git a/two.ts b/two.ts',
      '--- a/two.ts',
      '+++ b/two.ts',
      '@@ -1,1 +1,1 @@',
      '-const c = 5;',
      '+const c = 6;',
      '',
    ].join('\n');
    const map = buildReviewWordDiff(diff);
    expect(map?.size).toBe(6);
    expect(map?.has(reviewHighlightKey(0, 0, 0))).toBe(true);
    expect(map?.has(reviewHighlightKey(0, 0, 1))).toBe(true);
    expect(map?.has(reviewHighlightKey(0, 1, 0))).toBe(true);
    expect(map?.has(reviewHighlightKey(0, 1, 1))).toBe(true);
    expect(map?.has(reviewHighlightKey(1, 0, 0))).toBe(true);
    expect(map?.has(reviewHighlightKey(1, 0, 1))).toBe(true);
    expect(changedSlices('const c = 5;', map?.get(reviewHighlightKey(1, 0, 0))?.oldRanges ?? [])).toEqual([
      '5',
    ]);
  });

  it('caps the work for files over the changed-line limit', () => {
    expect(REVIEW_WORD_DIFF_MAX_CHANGED_LINES).toBe(500);
    const diff = makeDiff([
      ['@@ -1,2 +1,2 @@', '-const a = 1;', '-const b = 2;', '+const a = 3;', '+const b = 4;'],
    ]);
    expect(countReviewWordChangedLines(parseUnifiedDiff(diff))).toBe(4);
    expect(buildReviewWordDiff(diff)).not.toBeNull();
    expect(buildReviewWordDiff(diff, { maxChangedLines: 2 })).toBeNull();
    expect(buildReviewWordDiff(diff, { maxChangedLines: 3 })).toBeNull();
    expect(buildReviewWordDiff(diff, { maxChangedLines: 4 })).not.toBeNull();

    // A real 502-changed-line diff (251 pairs) trips the default 500 cap.
    const lines: string[] = ['@@ -1,251 +1,251 @@'];
    for (let index = 0; index < 251; index += 1) lines.push(`-const value${index} = ${index};`);
    for (let index = 0; index < 251; index += 1) lines.push(`+const value${index} = ${index + 1};`);
    const bigDiff = makeDiff([lines]);
    const parsed = parseUnifiedDiff(bigDiff);
    expect(countReviewWordChangedLines(parsed)).toBe(502);
    expect(buildReviewWordDiff(bigDiff)).toBeNull();
  });

  it('returns null for empty, binary or context-only diffs', () => {
    expect(buildReviewWordDiff('')).toBeNull();
    expect(buildReviewWordDiff('diff --git a/logo.png b/logo.png\nBinary files a/logo.png and b/logo.png differ\n')).toBeNull();
    expect(buildReviewWordDiff(makeDiff([['@@ -1,2 +1,2 @@', ' const a = 1;', ' const b = 2;']]))).toBeNull();
  });

  it('accepts pre-parsed files and is memo-friendly (same input → same result)', () => {
    const diff = makeDiff([['@@ -1,1 +1,1 @@', '-const x = "old";', '+const x = "new";']]);
    const parsed = parseUnifiedDiff(diff);
    const first = buildReviewWordDiff(diff, { parsed });
    const second = buildReviewWordDiff(diff);
    expect(first).toEqual(second);
    expect(first?.size).toBe(2);
  });
});

describe('splitReviewWordRanges — plain-text segments', () => {
  it('splits text into changed/unchanged runs that reproduce the input exactly', () => {
    const text = 'const total = a + b;';
    const segments = splitReviewWordRanges(text, [
      { start: 14, end: 15 },
      { start: 18, end: 19 },
    ]);
    expect(joinSegments(segments)).toBe(text);
    expect(segments).toEqual([
      { text: 'const total = ', changed: false },
      { text: 'a', changed: true },
      { text: ' + ', changed: false },
      { text: 'b', changed: true },
      { text: ';', changed: false },
    ]);
  });

  it('merges adjacent/overlapping ranges, ignores no-op gaps and handles whole-line ranges', () => {
    const text = 'abcdef';
    expect(
      splitReviewWordRanges(text, [
        { start: 2, end: 3 },
        { start: 3, end: 5 },
        { start: 4, end: 5 },
      ]),
    ).toEqual([
      { text: 'ab', changed: false },
      { text: 'cde', changed: true },
      { text: 'f', changed: false },
    ]);
    expect(splitReviewWordRanges(text, [{ start: 0, end: 6 }])).toEqual([
      { text: 'abcdef', changed: true },
    ]);
    expect(splitReviewWordRanges('', [])).toEqual([]);
    expect(splitReviewWordRanges(text, [])).toEqual([{ text, changed: false }]);
  });

  it('rejects malformed or out-of-bounds ranges instead of corrupting text', () => {
    expect(splitReviewWordRanges('abc', [{ start: -1, end: 1 }])).toBeNull();
    expect(splitReviewWordRanges('abc', [{ start: 0, end: 4 }])).toBeNull();
    expect(splitReviewWordRanges('abc', [{ start: 2, end: 2 }])).toBeNull();
    expect(splitReviewWordRanges('abc', [{ start: 3, end: 2 }])).toBeNull();
    expect(splitReviewWordRanges('abc', [{ start: 0.5, end: 2 }])).toBeNull();
  });

  it('reproduces emoji text without splitting surrogate pairs', () => {
    const text = 'hi 👋🏽 there';
    const segments = splitReviewWordRanges(text, [{ start: 3, end: 7 }]);
    expect(joinSegments(segments)).toBe(text);
    expect(segments?.find((segment) => segment.changed)?.text).toBe('👋🏽');
  });
});

describe('overlayReviewWordRanges — Shiki tokens + word ranges', () => {
  const segments: ReviewHighlightSegment[] = [
    { text: 'const ', color: '#aaa' },
    { text: 'count', color: '#0af', bold: true },
    { text: ' = ', color: '#aaa' },
    { text: '1', color: '#fa0', italic: true },
    { text: ';', color: '#aaa' },
  ];

  it('splits only the tokens crossing a changed range and preserves token styles', () => {
    const raw = segments.map((segment) => segment.text).join('');
    const overlay = overlayReviewWordRanges(segments, [{ start: 14, end: 15 }]);
    expect(overlay).not.toBeNull();
    expect(overlay?.map((segment) => segment.text).join('')).toBe(raw);
    expect(overlay?.filter((segment) => segment.changed)).toEqual([
      { text: '1', changed: true, color: '#fa0', italic: true },
    ]);
    // Unchanged slices keep their exact token colors/styles.
    const constToken = overlay?.find((segment) => segment.text === 'const ');
    expect(constToken).toEqual({ text: 'const ', changed: false, color: '#aaa' });
    const countToken = overlay?.find((segment) => segment.text === 'count');
    expect(countToken).toEqual({
      text: 'count',
      changed: false,
      color: '#0af',
      bold: true,
    });
  });

  it('splits inside one token at range boundaries and merges adjacent same-style pieces', () => {
    const tokens: ReviewHighlightSegment[] = [{ text: 'abcdef', color: '#fff' }];
    const overlay = overlayReviewWordRanges(tokens, [{ start: 1, end: 3 }]);
    expect(overlay).toEqual([
      { text: 'a', changed: false, color: '#fff' },
      { text: 'bc', changed: true, color: '#fff' },
      { text: 'def', changed: false, color: '#fff' },
    ]);
  });

  it('covers a multi-token range and merges changed runs with identical style', () => {
    const raw = segments.map((segment) => segment.text).join('');
    // " = 1" spans the ' = ' and '1' tokens (indices 10..15).
    const overlay = overlayReviewWordRanges(segments, [{ start: 11, end: 15 }]);
    expect(overlay?.map((segment) => segment.text).join('')).toBe(raw);
    expect(overlay?.filter((segment) => segment.changed).map((segment) => segment.text).join('')).toBe(
      ' = 1',
    );
    // Styled pieces are not merged across differing colors.
    const changed = overlay?.filter((segment) => segment.changed) ?? [];
    expect(changed).toHaveLength(2);
    expect(changed[0]?.color).toBe('#aaa');
    expect(changed[1]?.color).toBe('#fa0');
  });

  it('leaves tokens untouched (all changed=false) with no ranges and rejects bad ranges', () => {
    const untouched = overlayReviewWordRanges(segments, []);
    expect(untouched?.every((segment) => !segment.changed)).toBe(true);
    expect(untouched?.map((segment) => segment.text).join('')).toBe(
      segments.map((segment) => segment.text).join(''),
    );
    expect(overlayReviewWordRanges(segments, [{ start: -1, end: 2 }])).toBeNull();
    expect(overlayReviewWordRanges(segments, [{ start: 0, end: 999 }])).toBeNull();
    expect(overlayReviewWordRanges([], [])).toEqual([]);
  });

  it('never adds or drops characters for emoji / astral ranges', () => {
    const emojiSegments: ReviewHighlightSegment[] = [
      { text: 'say(', color: '#aaa' },
      { text: '"👋"', color: '#0f0' },
      { text: ');', color: '#aaa' },
    ];
    const raw = emojiSegments.map((segment) => segment.text).join('');
    const start = raw.indexOf('👋');
    const overlay = overlayReviewWordRanges(emojiSegments, [{ start, end: start + 2 }]);
    expect(overlay?.map((segment) => segment.text).join('')).toBe(raw);
    expect(overlay?.filter((segment) => segment.changed).map((segment) => segment.text)).toEqual([
      '👋',
    ]);
    for (const segment of overlay ?? []) {
      // No lone surrogate at either edge of a rendered segment.
      const first = segment.text.charCodeAt(0);
      const last = segment.text.charCodeAt(segment.text.length - 1);
      expect(first >= 0xd800 && first <= 0xdbff && segment.text.length === 1).toBe(false);
      expect(last >= 0xdc00 && last <= 0xdfff && segment.text.length === 1).toBe(false);
    }
  });
});
