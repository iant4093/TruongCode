import { expect, it } from 'vitest';
import { attachmentMatches } from '../lib/attachmentFind';
import { compileLiteralSearch, literalAccents, prepareLiteralText } from '../lib/textSearch';

function prepare(source: string, query: string) {
  const work = prepareLiteralText(source, literalAccents(query));
  let part = work.next();
  let yields = 0;
  while (!part.done) {
    yields++;
    part = work.next();
  }
  return { hits: attachmentMatches(part.value, query), yields };
}

it('searches literal text across page and work boundaries using original UTF-16 grapheme offsets', () => {
  const prefix = 'x'.repeat(16_383);
  const source = prefix + '😀Straße\nCaFe\u0301\r\ncafe\n[.*] <file>';
  for (const [query, expected] of [
    ['x😀strasse', ['x😀Straße']], ['CAFE', ['CaFe\u0301', 'cafe']], ['café', ['CaFe\u0301']],
    ['[.*]', ['[.*]']], ['<file>', ['<file>']], [' ', [' ']], ['zzz', []], ['', []],
  ] as const) {
    const { hits, yields } = prepare(source, query);
    expect(yields).toBeGreaterThan(0);
    const offsets: { start: number; end: number }[] = [];
    compileLiteralSearch(query)(source, (start, end) => offsets.push({ start, end }));
    const actual = Array.from({ length: hits.count }, (_, i) => hits.at(i)!);
    expect(actual).toEqual(offsets);
    expect(actual.map(({ start, end }) => source.slice(start, end))).toEqual(expected);
  }
});

it('steps across packed blocks, wraps and seeks from either edge of a manually chosen page', () => {
  const total = 1_048_576;
  const { hits, yields } = prepare('A'.repeat(total), 'a');
  expect(yields).toBe(0);
  expect(hits.count).toBe(total);
  for (const index of [0, 1023, 1024, 65_535, total - 1]) {
    expect(hits.at(index)).toEqual({ start: index, end: index + 1 });
  }
  expect(hits.at(-1)).toBeNull();
  expect(hits.at(total)).toBeNull();
  expect(hits.step(0, -1, 0, 16_384)).toBe(total - 1);
  expect(hits.step(total - 1, 1, 0, 16_384)).toBe(0);
  expect(hits.step(null, 1, 16_384, 32_768)).toBe(16_384);
  expect(hits.step(null, -1, 16_384, 32_768)).toBe(32_767);
  const sparse = prepare('..x......x...', 'x').hits;
  expect(sparse.step(null, 1, 3, 9)).toBe(1);
  expect(sparse.step(null, -1, 3, 9)).toBe(0);
  expect(sparse.step(null, 1, 10, 13)).toBe(0);
  expect(sparse.step(null, -1, 0, 2)).toBe(1);
  expect(prepare('none', 'x').hits.step(null, 1, 0, 4)).toBe(-1);
});
