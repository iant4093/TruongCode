import { describe, expect, it } from 'vitest';
import type { ReviewFile } from '../contract';
import { indexReview, reviewFindResults } from '../lib/reviewFind';

function file(path: string, ...lines: string[]): ReviewFile {
  return {
    path, status: 'modified', additions: 2, deletions: 2, truncated: false, binary: false,
    diff: ['--- a/' + path, '+++ b/' + path, '@@ -20,3 +30,3 @@ heading', ...lines, ''].join('\n'),
  };
}

describe('Find in loaded review changes', () => {
  it('uses before/after line numbers, split row order and a single context anchor', () => {
    const a = file('a.rs', '-hit 1', '-hit 2', '+hit 3', '+hit 4', ' hit 5');
    const b = file('b.rs', '+hit 6');
    const unified = reviewFindResults(indexReview([a, b], false), 'hit');
    const split = reviewFindResults(indexReview([a, b], true), 'hit');
    function rows(result: typeof split) {
      return Array.from({ length: result.count }, (_, i) => {
        const { row } = result.at(i)!;
        return [row.file.path, row.side, row.line].join(' ');
      });
    }
    expect(rows(unified)).toEqual([
      'a.rs old 20', 'a.rs old 21', 'a.rs new 30', 'a.rs new 31', 'a.rs new 32', 'b.rs new 30',
    ]);
    expect(rows(split)).toEqual([
      'a.rs old 20', 'a.rs new 30', 'a.rs old 21', 'a.rs new 31', 'a.rs new 32', 'b.rs new 30',
    ]);
    expect(split.current(unified.at(2))).toBe(1);
    expect(unified.current(split.at(2))).toBe(1);
    expect(split.at(6)).toBeNull();
    expect(split.at(-1)).toBeNull();
  });

  it('skips patch metadata, binary payloads and synthetic spaces, retaining Unicode source offsets', () => {
    const index = indexReview([
      { ...file('hidden', '+binary'), binary: true },
      file('heading', ' ', '+🙂Cafe\u0301 Straße CAFÉ [x].*', '\\ No newline at end of file'),
    ], false);
    for (const query of ['heading', 'binary', '@@', 'newline', '++', 'CAFÉ\n']) {
      expect(reviewFindResults(index, query).count).toBe(0);
    }
    expect(reviewFindResults(index, ' ').count).toBe(3);
    expect(reviewFindResults(index, '[x].*').count).toBe(1);
    expect(reviewFindResults(index, 'STRASSE').at(0)?.start).toBe(8);
    const result = reviewFindResults(index, 'cafe');
    expect(result.count).toBe(2);
    expect(result.current(result.at(1))).toBe(1);
    expect(result.marks(1).get('0:0:1')).toEqual([
      { start: 2, end: 7, current: false },
      { start: 15, end: 19, current: true },
    ]);
  });

  it('keeps dense hits navigable while bounding marks and separating duplicate row keys by file', () => {
    const a = file('one', '+' + 'a'.repeat(2_000));
    const b = file('two', '+aa');
    const result = reviewFindResults(indexReview([a, b], false), 'a');
    expect(result.count).toBe(2_002);
    const marks = result.marks(999).get('0:0:0')!;
    expect(marks.length).toBeLessThan(800);
    expect(marks.filter((hit) => hit.current)).toEqual([{ start: 999, end: 1000, current: true }]);
    expect(result.marks(2001).get('0:0:0')).toEqual([
      { start: 0, end: 1, current: false }, { start: 1, end: 2, current: true },
    ]);
    expect(result.current(result.at(2000))).toBe(2000);
  });

  it('reports a partial index for raw fallback or invalid oversized responses', () => {
    const raw = { ...file('a'), diff: 'raw hidden' };
    for (const files of [
      [raw],
      [file('huge', '+' + 'a'.repeat(512 * 1024))],
      [...Array.from({ length: 200 }, (_, i) => file(String(i), '+visible')), file('201', '+hidden')],
    ]) {
      const index = indexReview(files, false);
      expect(index.partial).toBe(true);
      expect(reviewFindResults(index, 'hidden').count).toBe(0);
    }
  });
});
