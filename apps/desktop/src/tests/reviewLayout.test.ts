import { describe, expect, it } from 'vitest';
import { parseUnifiedDiff } from '../lib/diff';
import { reviewSplitRows, reviewWidth } from '../lib/reviewLayout';

describe('Review split alignment', () => {
  it('uses each original line index once even with repeated values, uneven runs and missing trailing newlines', () => {
    const text = ['@@ -3,6 +51,7 @@', ' a', '-same', '-same', '+same', ' same', '-💭 🔍', '+💬 🔍',
      '+💬 🔍', '+💬 🔍', ' end', '\\ No newline at end of file', ''].join('\n');
    const hunk = parseUnifiedDiff(text)[0]!.hunks[0]!;
    expect(reviewSplitRows(hunk)).toEqual([1, 5, 9, 5, 13, 17, 17, 21, 25, 29]);
    expect(hunk.lines.at(-1)).toMatchObject({ oldLine: 8, newLine: 57, noNewline: true });
  });

  it('aligns large additions and removals in source order without a text similarity matrix', () => {
    const n = 12000;
    const text = '@@ -1,' + n + ' +1,' + (n + 1) + ' @@\n' + '-\n'.repeat(n) + '+\n'.repeat(n + 1);
    const rows = reviewSplitRows(parseUnifiedDiff(text)[0]!.hunks[0]!);
    expect(rows).toHaveLength(2 * n + 1);
    expect(rows.slice(0, n)).toEqual(rows.slice(n, 2 * n));
    expect(rows.at(-1)).toBe(4 * n + 1);
    expect(reviewSplitRows(parseUnifiedDiff('@@ -0,0 +1,2 @@\n+hi\n+there\n')[0]!.hunks[0]!)).toEqual([1, 5]);
    expect(reviewSplitRows(parseUnifiedDiff('@@ -1,2 +0,0 @@\n-hi\n-there\n')[0]!.hunks[0]!)).toEqual([1, 5]);
  });

  it('switches at a logical pane width with a stable return band and ignores unmeasured widths', () => {
    expect(reviewWidth('unknown', 680)).toBe('wide');
    expect(reviewWidth('wide', 679.75)).toBe('compact');
    expect(reviewWidth('compact', 681.99)).toBe('compact');
    expect(reviewWidth('compact', 682)).toBe('wide');
    for (const width of [Number.NaN, -1, Infinity, 0]) {
      expect(reviewWidth('unknown', width)).toBe('unknown');
      expect(reviewWidth('wide', width)).toBe('wide');
    }
  });
});
