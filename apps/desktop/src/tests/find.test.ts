// T17 in-session find helpers: indexing, wrap navigation, status labels and
// plain/segment splitting. DOM overlay scanning is exercised by Playwright QA.
import { describe, expect, it, vi } from 'vitest';
import { clusterAt, graphemes } from '../lib/grapheme';
import {
  findMatches,
  findSnippet,
  findStatusLabel,
  splitFindSegments,
  stepFindIndex,
} from '../lib/find';

describe('T17 find helpers', () => {
  it('finds case-insensitive, non-overlapping matches with original-text offsets', () => {
    expect(findMatches('Hello hello HELLO', 'hello')).toEqual([
      { start: 0, end: 5 },
      { start: 6, end: 11 },
      { start: 12, end: 17 },
    ]);
    expect(findMatches('aaaa', 'aa')).toEqual([
      { start: 0, end: 2 },
      { start: 2, end: 4 },
    ]);
    expect(findMatches('Composer model composer', 'COMPOSER')).toEqual([
      { start: 0, end: 8 },
      { start: 15, end: 23 },
    ]);
    expect(findMatches('anything', '')).toEqual([]);
    expect(findMatches('anything', '   ')).toEqual([]);
    expect(findMatches('abc', 'zzz')).toEqual([]);
  });

  it('keeps UTF-16 ranges in the original transcript through folded and expanded characters', () => {
    expect(findMatches('İX', ' x ')).toEqual([{ start: 1, end: 2 }]);
    const text = '👩‍💻 Straße café cafe\u0301 Đường';
    const matched = (query: string) => findMatches(text, query).map(({ start, end }) => text.slice(start, end));
    expect(matched('strasse')).toEqual(['Straße']);
    expect(matched('cafe')).toEqual(['café', 'cafe\u0301']);
    expect(matched('Duong')).toEqual(['Đường']);
    expect(matched('👩‍💻')).toEqual(['👩‍💻']);
    expect(findMatches('ßß', 's')).toEqual([{ start: 0, end: 1 }, { start: 1, end: 2 }]);
  });

  it('uses the same safe lookup for both units of a surrogate pair at a grapheme boundary', () => {
    const text = 'A🪴👨🏻‍💻Z';
    const parts = graphemes!.segment(text);
    const read = vi.spyOn(parts, 'containing');
    for (const at of [1, 2]) expect(clusterAt(parts, text, at)?.segment).toBe('🪴');
    for (const at of [3, 4, 5, 6, 8, 9]) expect(clusterAt(parts, text, at)?.segment).toBe('👨🏻‍💻');
    for (const at of [-1, 1.5, NaN, text.length]) expect(clusterAt(parts, text, at)).toBeUndefined();
    expect(clusterAt(undefined, text, 2)).toBeUndefined();
    expect(read.mock.calls.map(([at]) => at)).toEqual([2, 2, 4, 4, 6, 6, 9, 9]);
  });

  it('preserves the last unit of a Find match just before an astral character', () => {
    const text = 'Lead😀tail Lead🇨🇦';
    const rows = findMatches(text, 'lead').map(hit => findSnippet(text, hit.start, hit.end));
    expect(rows).toEqual([
      { before: '', match: 'Lead', after: '😀tail Lead🇨🇦' },
      { before: 'Lead😀tail ', match: 'Lead', after: '🇨🇦' },
    ]);
    expect(findSnippet('x🪴🚀', 1, 3)).toEqual({ before: 'x', match: '🪴', after: '🚀' });
  });

  it('truncates snippets without tearing emoji, accents or long combining sequences', () => {
    const left = '👩‍💻'.repeat(25);
    const right = 'a\u0301'.repeat(40);
    const match = 'abc'.repeat(50);
    const result = findSnippet(left + match + right, left.length, left.length + match.length);
    expect(result.before).toBe('…' + '👩‍💻'.repeat(8));
    expect(result.match).toBe('abc'.repeat(24) + '…');
    expect(result.after).toBe('a\u0301'.repeat(26) + '…');
    const long = 'a' + '\u0301'.repeat(500);
    expect(findSnippet(long, 0, long.length).match).toBe('…');
  });

  it('wraps next/previous match indices and handles empty results', () => {
    expect(stepFindIndex(0, 3, 1)).toBe(1);
    expect(stepFindIndex(2, 3, 1)).toBe(0);
    expect(stepFindIndex(0, 3, -1)).toBe(2);
    expect(stepFindIndex(1, 3, -1)).toBe(0);
    expect(stepFindIndex(0, 1, 1)).toBe(0);
    expect(stepFindIndex(5, 3, 1)).toBe(0);
    expect(stepFindIndex(0, 0, 1)).toBe(-1);
    expect(stepFindIndex(0, 0, -1)).toBe(-1);
  });

  it('renders "1 of N" and no-match status labels', () => {
    expect(findStatusLabel(0, 3, 'hello')).toBe('1 of 3');
    expect(findStatusLabel(2, 3, 'hello')).toBe('3 of 3');
    expect(findStatusLabel(0, 0, 'hello')).toBe('No matches');
    expect(findStatusLabel(0, 0, '')).toBe('');
    expect(findStatusLabel(0, 0, '   ')).toBe('');
    expect(findStatusLabel(9, 2, 'x')).toBe('2 of 2');
  });

  it('splits text into plain and match segments for highlighting', () => {
    const text = 'Find the find, then find again';
    const ranges = findMatches(text, 'find');
    expect(ranges).toHaveLength(3);
    const segments = splitFindSegments(text, ranges);
    expect(segments.map((s) => [s.text, s.match, s.matchIndex])).toEqual([
      ['Find', true, 0],
      [' the ', false, -1],
      ['find', true, 1],
      [', then ', false, -1],
      ['find', true, 2],
      [' again', false, -1],
    ]);
    expect(segments.map((s) => s.text).join('')).toBe(text);
    expect(splitFindSegments('plain', [])).toEqual([{ text: 'plain', match: false, matchIndex: -1 }]);
    expect(splitFindSegments('', [])).toEqual([]);
  });
});
