// Shared literal matching for files and session Find. Match positions always
// refer to UTF-16 offsets in the source, including after Unicode case folding.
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

export function compileLiteralSearch(query: string) {
  const accents = /[\u0300-\u036f\u1ab0-\u1aff\u1dc0-\u1dff\ufe20-\ufe2føłđ]/iu.test(
    query.replaceAll('İ', 'i').normalize('NFD'),
  );
  const needle = fold(query, accents);
  return (line: string, onMatch: (start: number, end: number) => void) => {
    if (!line || !needle) return;
    const mapped = NON_ASCII.test(line) ? project(line, accents) : null;
    const text = mapped?.text ?? line.toLowerCase();
    let previousEnd = 0;
    for (let pos = text.indexOf(needle); pos >= 0; pos = text.indexOf(needle, pos + needle.length)) {
      const start = mapped ? mapped.starts[pos]! : pos;
      const end = mapped ? mapped.ends[pos + needle.length - 1]! : pos + needle.length;
      if (start < previousEnd) continue;
      onMatch(start, end);
      previousEnd = end;
    }
  };
}
