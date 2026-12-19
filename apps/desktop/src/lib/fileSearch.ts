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
}

const NON_ASCII = /[^\x00-\x7f]/;
const ACCENTS = /[\u0300-\u036f\u1ab0-\u1aff\u1dc0-\u1dff\ufe20-\ufe2f]/gu;
const LATIN: Record<string, string> = {
  'ø': 'o', 'ł': 'l', 'đ': 'd', 'ð': 'd', 'œ': 'oe', 'æ': 'ae', 'þ': 'th', 'ħ': 'h', 'ŧ': 't',
};
const segments = typeof Intl.Segmenter === 'function'
  ? new Intl.Segmenter(undefined, { granularity: 'grapheme' }) : null;

// An unaccented query finds accented identifiers. Explicit accents constrain
// the match. Keep every normalized unit mapped to a whole original grapheme,
// including combining sequences, compatibility ligatures and case expansions.
function fold(value: string, accents: boolean): string {
  const lowered = value.normalize('NFKC').toLowerCase()
    .replace(/ß/g, 'ss').replace(/ς/g, 'σ').replace(/i\u0307|ı/g, 'i');
  return accents ? lowered : lowered.normalize('NFD')
    .replace(ACCENTS, '').replace(/[øłđðœæþħŧ]/g, (letter) => LATIN[letter]!);
}

function project(line: string, accents: boolean) {
  const starts: number[] = [];
  const ends: number[] = [];
  let text = '';
  function append(segment: string, index: number) {
    const normalized = fold(segment, accents);
    text += normalized;
    for (let i = 0; i < normalized.length; i++) {
      starts.push(index);
      ends.push(index + segment.length);
    }
  }
  if (segments) {
    for (const { segment, index } of segments.segment(line)) append(segment, index);
  } else {
    for (const match of line.matchAll(/\P{Mark}\p{Mark}*|\p{Mark}+/gu)) append(match[0], match.index!);
  }
  return { text, starts, ends };
}

/** Non-overlapping literal matches, without gutters or synthetic newlines.
 * Pack triples instead of allocating a range object per occurrence. Even a
 * single repeated character in the entire 512 KiB preview stays navigable. */
export function searchFile(lines: readonly string[], query: string): FileHits {
  const accents = /[\u0300-\u036f\u1ab0-\u1aff\u1dc0-\u1dff\ufe20-\ufe2føłđ]/iu.test(
    query.replaceAll('İ', 'i').normalize('NFD'),
  );
  const needle = fold(query, accents);
  const hits: number[] = [];
  if (needle && !/[\r\n]/.test(needle)) {
    lines.forEach((line, index) => {
      const mapped = NON_ASCII.test(line) ? project(line, accents) : null;
      const text = mapped?.text ?? line.toLowerCase();
      let previousEnd = 0;
      for (let pos = text.indexOf(needle); pos >= 0; pos = text.indexOf(needle, pos + needle.length)) {
        const start = mapped ? mapped.starts[pos]! : pos;
        const end = mapped ? mapped.ends[pos + needle.length - 1]! : pos + needle.length;
        if (start < previousEnd) continue;
        hits.push(index + 1, start, end);
        previousEnd = end;
      }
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
