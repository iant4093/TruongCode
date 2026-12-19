import { describe, expect, it } from 'vitest';
import { searchFile } from '../lib/fileSearch';
import { splitFileLines } from '../lib/files';

describe('source file search', () => {
  it('indexes literal, non-overlapping, case-insensitive matches by source line and column', () => {
    const hits = searchFile(splitFileLines('xx aaAAa\r\n\r\nAa.\r\n'), 'aa');
    expect(hits.count).toBe(3);
    expect([hits.at(0), hits.at(1), hits.at(2)]).toEqual([
      { line: 1, start: 3, end: 5 },
      { line: 1, start: 5, end: 7 },
      { line: 3, start: 0, end: 2 },
    ]);
    expect(hits.at(-1)).toBeUndefined();
    expect(hits.at(3)).toBeUndefined();
    expect(hits.firstOnOrAfter(1)).toBe(0);
    expect(hits.firstOnOrAfter(2)).toBe(2);
    expect(hits.firstOnOrAfter(3)).toBe(2);
    expect(hits.firstOnOrAfter(4)).toBe(3);
  });

  it('searches spaces, tabs and regex punctuation literally, without crossing lines', () => {
    const text = ['  \t.*[name]', 'two'];
    expect(searchFile(text, '').count).toBe(0);
    expect(searchFile(text, ' ').count).toBe(2);
    expect(searchFile(text, '\t.*[').at(0)).toEqual({ line: 1, start: 2, end: 6 });
    expect(searchFile(text, ']\nt').count).toBe(0);
    expect(searchFile(text, ']t').count).toBe(0);
  });

  it('keeps highlight offsets on source graphemes across accents and case expansions', () => {
    const line = '🦀 Straße cafe\u0301 CAFÉ cafe Đường';
    const slice = (needle: string) => {
      const hits = searchFile([line], needle);
      return Array.from({ length: hits.count }, (_, i) => {
        const hit = hits.at(i)!;
        return line.slice(hit.start, hit.end);
      });
    };
    expect(slice('strasse')).toEqual(['Straße']);
    expect(slice('cafe')).toEqual(['cafe\u0301', 'CAFÉ', 'cafe']);
    expect(slice('café')).toEqual(['cafe\u0301', 'CAFÉ']);
    expect(slice('duong')).toEqual(['Đường']);
    expect(slice('🦀')).toEqual(['🦀']);
    expect(searchFile(['ß'], 's').count).toBe(1);
    expect(searchFile(['İx'], 'x').at(0)).toEqual({ line: 1, start: 1, end: 2 });
  });

  it('retains exact counts and late offsets on a dense bounded preview', () => {
    const size = 512 * 1024;
    const hits = searchFile(['A'.repeat(size)], 'a');
    expect(hits.count).toBe(size);
    expect(hits.at(size - 1)).toEqual({ line: 1, start: size - 1, end: size });
  });
});
