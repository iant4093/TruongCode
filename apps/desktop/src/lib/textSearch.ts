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

// A large single-line attachment can contain hundreds of thousands of
// graphemes. Yield periodically without cutting a grapheme or a match in two.
function* project(line: string, accents: boolean) {
  let processed = 0;
  const starts: number[] = [];
  const ends: number[] = [];
  let text = '';
  function append(segment: string, index: number) {
    const normalized = segment.length === 1 && segment.charCodeAt(0) < 128
      ? segment.toLowerCase() : fold(segment, accents);
    text += normalized;
    for (let i = 0; i < normalized.length; i++) {
      starts.push(index);
      ends.push(index + segment.length);
    }
  }
  if (segments) {
    for (const { segment, index } of segments.segment(line)) {
      append(segment, index);
      if (++processed % 8192 === 0) yield;
    }
  } else {
    for (const match of line.matchAll(/\P{Mark}\p{Mark}*|\p{Mark}+/gu)) {
      append(match[0], match.index!);
      if (++processed % 8192 === 0) yield;
    }
  }
  return { text, starts, ends };
}

export function literalAccents(query: string) {
  return /[\u0300-\u036f\u1ab0-\u1aff\u1dc0-\u1dff\ufe20-\ufe2føłđ]/iu.test(
    query.replaceAll('İ', 'i').normalize('NFD'),
  );
}

type OnMatch = (start: number, end: number) => void;
export type LiteralScanner = (query: string, onMatch: OnMatch) => void;

interface Projection {
  text: string;
  starts: number[];
  ends: number[];
}

function scan(text: string, needle: string, mapped: Projection | null, onMatch: OnMatch) {
  if (!needle) return;
  let previousEnd = 0;
  for (let pos = text.indexOf(needle); pos >= 0; pos = text.indexOf(needle, pos + needle.length)) {
    const start = mapped ? mapped.starts[pos]! : pos;
    const end = mapped ? mapped.ends[pos + needle.length - 1]! : pos + needle.length;
    if (start < previousEnd) continue;
    onMatch(start, end);
    previousEnd = end;
  }
}

export function compileLiteralSearch(query: string) {
  const accents = literalAccents(query);
  const needle = fold(query, accents);
  return (line: string, onMatch: OnMatch) => {
    if (!line || !needle) return;
    if (!NON_ASCII.test(line)) return scan(line.toLowerCase(), needle, null, onMatch);
    const work = project(line, accents);
    let part = work.next();
    while (!part.done) part = work.next();
    scan(part.value.text, needle, part.value, onMatch);
  };
}

/** Reuse one projection for successive queries with the same accent policy.
 * The caller owns its lifetime and schedules work between input events. */
export function* prepareLiteralText(source: string, accents: boolean): Generator<void, LiteralScanner> {
  const mapped = NON_ASCII.test(source) ? yield* project(source, accents) : null;
  const text = mapped?.text ?? source.toLowerCase();
  return (query: string, onMatch: OnMatch) => scan(text, fold(query, accents), mapped, onMatch);
}
