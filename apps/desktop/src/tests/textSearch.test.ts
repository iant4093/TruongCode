import { expect, it, vi } from 'vitest';
import * as search from '../lib/textSearch';
import type { LiteralScanner } from '../lib/textSearch';

type Range = [number, number];
const segmenter = new Intl.Segmenter(undefined, { granularity: 'grapheme' });

// Independent slow oracle. Segment the original string in one pass, then
// store the complete original range for *every* output unit.
function oracle(line: string, accents: boolean, fallback: boolean) {
  const letters: Record<string, string> = {
    ø: 'o', ł: 'l', đ: 'd', ð: 'd', œ: 'oe', æ: 'ae', þ: 'th', ħ: 'h', ŧ: 't',
  };
  function normalize(value: string) {
    const folded = value.normalize('NFKC').toLowerCase().replaceAll('ß', 'ss')
      .replaceAll('ς', 'σ').replaceAll('i\u0307', 'i').replaceAll('ı', 'i');
    if (accents) return folded;
    return folded.normalize('NFD').replace(/[\u0300-\u036f\u1ab0-\u1aff\u1dc0-\u1dff\ufe20-\ufe2f]/gu, '')
      .replace(/[øłđðœæþħŧ]/gu, (letter) => letters[letter]);
  }

  let text = '';
  const ranges: Range[] = [];
  function add(segment: string, start: number) {
    const folded = normalize(segment);
    text += folded;
    for (let i = 0; i < folded.length; i++) ranges.push([start, start + segment.length]);
  }
  if (!/[^\x00-\x7f]/.test(line)) {
    for (let i = 0; i < line.length; i++) add(line[i], i);
  } else if (fallback) {
    for (const match of line.matchAll(/\P{Mark}\p{Mark}*|\p{Mark}+/gu)) add(match[0], match.index!);
  } else {
    for (const part of segmenter.segment(line)) add(part.segment, part.index);
  }
  return (query: string) => {
    const needle = normalize(query);
    const result: Range[] = [];
    if (!needle) return result;
    for (let i = 0; i <= text.length - needle.length;) {
      if (!text.startsWith(needle, i)) {
        i++;
        continue;
      }
      const start = ranges[i][0];
      i += needle.length;
      if (start >= (result.at(-1)?.[1] ?? 0)) result.push([start, ranges[i - 1][1]]);
    }
    return result;
  };
}

function finish(work: ReturnType<typeof search.prepareLiteralText>) {
  let part = work.next();
  let yields = 0;
  while (!part.done) {
    yields++;
    part = work.next();
  }
  return { scan: part.value, yields };
}

function collect(scan: LiteralScanner, query: string) {
  const result: Range[] = [];
  scan(query, (start, end) => result.push([start, end]));
  return result;
}

function compare(mod: typeof search, fallback: boolean) {
  let seed = 0x294af;
  const next = (n: number) => {
    seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
    return seed % n;
  };
  const atoms = [
    'A', 'f', 'Σς', 'Iıİ', 'ß', 'ẞ', 'ﬃ', 'Ａ', 'æøœ', 'đ', 'é', 'e\u0301', 'ấ', '\u0301',
    '\u0600', '\u200d', '👩‍💻', '👩🏽', '🇺🇸', '1️⃣', '\udc30', '\ud83d', '\r', '\n', '\t', '\0',
    '가', 'ｶﾞ', 'كِ', 'ǅ', 'q'.repeat(31), 'Q'.repeat(32), 'Q'.repeat(33), 'v'.repeat(91),
  ];
  const long = 'q'.repeat(192);
  const lines = [
    '', 'ASCII\r\n', '\n\u0301\n\u0300', '\u0301ßßﬃßß\n\u0301', '👩‍💻👩‍💻🍋\r\n',
    'Å\r\n' + long + '\u0301' + long + '\r\n', '\u0600' + long + '1️⃣' + long,
    'x'.repeat(8191) + 'ßﬃe\u0301' + 'Y'.repeat(8192) + '\u0300👩🏽',
  ];
  for (let i = 0; i < 24; i++) {
    lines.push(Array.from({ length: 28 }, () => atoms[next(atoms.length)]).join(''));
  }
  for (const source of lines) {
    const queries = ['', 'i', 'σ', 's', 'ss', 'ssi', 'f', 'fi', 'xssffi', 'ey', 'é', 'a', 'œ', 'ø',
      'q', 'e', '👩', '\ud83d', '\u0301', '\r', '\n', '\r\nq', '1', 'q1', 'q́', '🏻', 'v'];
    for (let j = 0; j < 6; j++) {
      const start = next(source.length || 1);
      queries.push(source.slice(start, start + 1 + next(8)));
    }
    for (const accents of [false, true]) {
      const expected = oracle(source, accents, fallback);
      const { scan } = finish(mod.prepareLiteralText(source, accents));
      const index = mod.indexLiteralText(source, accents);
      for (const query of queries) {
        const ranges = expected(query);
        expect(collect(scan, query)).toEqual(ranges);
        const first: Range[] = [];
        index.scanFolded(mod.foldSearchText(query, accents), (start, end) => first.push([start, end]), true);
        expect(first).toEqual(ranges.slice(0, 1));
        if (mod.literalAccents(query) !== accents) continue;
        const actual: Range[] = [];
        mod.compileLiteralSearch(query)(source, (start, end) => actual.push([start, end]));
        expect(actual).toEqual(ranges);
      }
    }
  }
}

it('matches the uncompressed UTF-16 oracle across ASCII guards, expansions and yield boundaries', () => {
  compare(search, false);
});

it('preserves mark grouping when the webview has no grapheme segmenter', async () => {
  vi.resetModules();
  vi.stubGlobal('Intl', Object.defineProperty(Object.create(Intl), 'Segmenter', { value: undefined }));
  try {
    compare(await import('../lib/textSearch'), true);
  } finally {
    vi.unstubAllGlobals();
    vi.resetModules();
  }
});

it('does bounded grapheme work and keeps its scheduling on a sparse 1 MiB line', () => {
  const side = 'v'.repeat(524_287);
  const source = side + 'ß' + side;
  const spy = vi.spyOn(Intl.Segmenter.prototype, 'segment');
  try {
    const { scan, yields } = finish(search.prepareLiteralText(source, false));
    expect(yields).toBe(127);
    expect(spy.mock.calls.reduce((n, [s]) => n + s.length, 0)).toBeLessThan(32);
    expect(collect(scan, 'vssv')).toEqual([[side.length - 1, side.length + 2]]);
    expect(collect(scan, 's')).toEqual([[side.length, side.length + 1]]);
  } finally {
    spy.mockRestore();
  }
});

it('keeps independent cursors across reentrant scans and interleaved preparations', () => {
  const prefix = 'v'.repeat(8192);
  const first = search.prepareLiteralText(prefix + 'ß👩‍💻s', false);
  const second = search.prepareLiteralText(prefix + 'ßéß', true);
  expect(first.next().done).toBe(false);
  expect(second.next().done).toBe(false);
  const { scan } = finish(first);
  const other = finish(second).scan;
  const ranges: Range[] = [];
  scan('s', (start, end) => {
    ranges.push([start, end]);
    expect(collect(scan, '💻')).toEqual([[8193, 8198]]);
    expect(collect(other, 'é')).toEqual([[8193, 8194]]);
  });
  expect(ranges).toEqual([[8192, 8193], [8198, 8199]]);
});

it('keeps accent policies separate and every original range after many distinct or long graphemes', () => {
  const glyphs = Array.from({ length: 90 }, (_, i) => String.fromCodePoint(0x3400 + i)).join('');
  const big = 'e' + '\u0301'.repeat(200);
  const source = ('Đường phố e\u0301\u0301' + glyphs + big + 'E').repeat(40);
  for (const accents of [true, false]) {
    const expected = oracle(source, accents, false);
    const { scan } = finish(search.prepareLiteralText(source, accents));
    for (const query of ['duong', 'Đường', 'PHỐ', 'e', 'é', glyphs.at(-1)! + 'e', big + 'E']) {
      expect(collect(scan, query)).toEqual(expected(query));
    }
  }
});
