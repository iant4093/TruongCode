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
export function foldSearchText(value: string, accents: boolean): string {
  const lowered = value.normalize('NFKC').toLowerCase()
    .replace(/ß/g, 'ss').replace(/ς/g, 'σ').replace(/i\u0307|ı/g, 'i');
  return accents ? lowered : lowered.normalize('NFD')
    .replace(ACCENTS, '').replace(/[øłđðœæþħŧ]/g, (letter) => LATIN[letter]!);
}

// Only CR can join a following ASCII unit (CRLF). Skip the interiors
// of long ASCII runs, retaining a guard on both sides for Prepend, marks,
// keycaps and other clusters shared with adjacent Unicode.
// Anchor at a run boundary so a near miss never retries each suffix.
const ASCII_RUN = /(?:^|[\r\x80-\uffff])([\x00-\x0c\x0e-\x7f]{32,})/g;
const BATCH = 8192;

// A direct one-to-one run is just [-length]. Other graphemes store
// [folded width, source width] or [folded width, -source width, count]
// when repeated. No per-unit tables, even for compatibility expansions.
function* project(line: string, accents: boolean) {
  const runs: number[] = [];
  let last = -1;
  const chunks: string[] = [];
  const pieces: string[] = [];
  let remaining = BATCH;

  // Only the one-to-one ASCII path appends more than one grapheme.
  function append(value: string, sourceWidth: number, count = 1) {
    if (sourceWidth === 1 && value.length === count) {
      if (last >= 0 && runs[last] < 0) runs[last] -= count;
      else {
        last = runs.length;
        runs.push(-count);
      }
    } else if (last >= 0 && runs[last] === value.length && Math.abs(runs[last + 1]) === sourceWidth) {
      runs[last + 1] = -sourceWidth;
      runs[last + 2] = (runs[last + 2] ?? 1) + 1;
    } else {
      last = runs.length;
      runs.push(value.length, sourceWidth);
    }
    pieces.push(value);
    remaining -= count;
    if (remaining) return false;
    chunks.push(pieces.join(''));
    pieces.length = 0;
    remaining = BATCH;
    return true;
  }

  // Reuse common graphemes in large multilingual text. Retain only a
  // bounded set of short values, and only until this projection finishes.
  const normalized = line.length >= BATCH ? new Map<string, string>() : null;
  function grapheme(segment: string) {
    if (segment.length === 1 && segment.charCodeAt(0) < 128) {
      return append(segment.toLowerCase(), 1);
    }
    let value = normalized?.get(segment);
    if (value === undefined) {
      value = foldSearchText(segment, accents);
      if (normalized && normalized.size < 64 && segment.length <= 16) normalized.set(segment, value);
    }
    return append(value, segment.length);
  }

  function* clusters(part: string) {
    if (segments) {
      for (const { segment } of segments.segment(part)) {
        if (grapheme(segment)) yield;
      }
    } else {
      for (const match of part.matchAll(/\P{Mark}\p{Mark}*|\p{Mark}+/gu)) {
        if (grapheme(match[0])) yield;
      }
    }
  }

  let offset = 0;
  for (const match of line.matchAll(ASCII_RUN)) {
    const next = match.index! + match[0].length;
    const start = next - match[1].length + 1;
    const end = next - 1;
    yield* clusters(line.slice(offset, start));
    offset = start;
    while (offset < end) {
      const count = Math.min(remaining, end - offset);
      if (append(line.slice(offset, offset + count).toLowerCase(), 1, count)) yield;
      offset += count;
    }
  }
  yield* clusters(line.slice(offset));
  if (pieces.length) chunks.push(pieces.join(''));
  const direct = last === 0 && runs[0] < 0;
  return { text: chunks.join(''), runs: direct ? null : runs };
}

export function literalAccents(query: string) {
  return /[\u0300-\u036f\u1ab0-\u1aff\u1dc0-\u1dff\ufe20-\ufe2føłđ]/iu.test(
    query.replaceAll('İ', 'i').normalize('NFD'),
  );
}

type OnMatch = (start: number, end: number) => void;
export type LiteralScanner = (query: string, onMatch: OnMatch) => void;

function scan(text: string, needle: string, runs: number[] | null, onMatch: OnMatch, firstOnly = false) {
  if (!needle) return;
  if (!runs) {
    for (let pos = text.indexOf(needle); pos >= 0; pos = text.indexOf(needle, pos + needle.length)) {
      onMatch(pos, pos + needle.length);
      if (firstOnly) return;
    }
    return;
  }

  // Match endpoints advance monotonically. Each scan owns its cursor even
  // when a callback runs another query on the same projection.
  let run = 0;
  let foldedStart = 0;
  let sourceStart = 0;
  let runEnd = 0;
  let foldedWidth = 1;
  let sourceWidth = 1;
  let count = 0;
  const position = (offset: number, end: boolean) => {
    // Empty folds consume source units but no folded units, so skip them
    // before projecting a start without extending the preceding match.
    while (offset >= runEnd) {
      foldedStart = runEnd;
      sourceStart += sourceWidth * count;
      if (runs[run] < 0) {
        foldedWidth = sourceWidth = 1;
        count = -runs[run++];
      } else {
        foldedWidth = runs[run++];
        const storedWidth = runs[run++];
        sourceWidth = Math.abs(storedWidth);
        count = storedWidth < 0 ? runs[run++] : 1;
      }
      runEnd += foldedWidth * count;
    }
    return sourceStart + (Math.floor((offset - foldedStart) / foldedWidth) + (end ? 1 : 0)) * sourceWidth;
  };

  let previousEnd = 0;
  for (let pos = text.indexOf(needle); pos >= 0; pos = text.indexOf(needle, pos + needle.length)) {
    let start: number;
    let end: number;
    if (foldedWidth === 1 && sourceWidth === 1 && pos + needle.length <= runEnd) {
      start = sourceStart + pos - foldedStart;
      end = start + needle.length;
    } else {
      start = position(pos, false);
      end = needle.length === 1 ? start + sourceWidth : position(pos + needle.length - 1, true);
    }
    if (start < previousEnd) continue;
    onMatch(start, end);
    if (firstOnly) return;
    previousEnd = end;
  }
}

/** Eager equivalent of prepareLiteralText for an open, synchronous picker.
 * The caller folds the query once for every row using the same accent policy.
 * Expose a storage estimate so the picker can bound its retained projections. */
export function indexLiteralText(source: string, accents: boolean) {
  let text: string;
  let runs: number[] | null = null;
  if (NON_ASCII.test(source)) {
    const work = project(source, accents);
    let part = work.next();
    while (!part.done) part = work.next();
    ({ text, runs } = part.value);
  } else {
    text = source.toLowerCase();
  }
  return {
    bytes: text.length * 2 + (runs?.length ?? 0) * 8,
    scanFolded(needle: string, onMatch: OnMatch, firstOnly = false) {
      scan(text, needle, runs, onMatch, firstOnly);
    },
  };
}

export function prepareLiteralQuery(query: string) {
  const accents = literalAccents(query);
  const needle = foldSearchText(query, accents);
  const find = (line: string, onMatch: OnMatch) => {
    if (!line || !needle) return;
    if (!NON_ASCII.test(line)) return scan(line.toLowerCase(), needle, null, onMatch);
    indexLiteralText(line, accents).scanFolded(needle, onMatch);
  };
  return { accents, needle, find };
}

export function compileLiteralSearch(query: string) {
  return prepareLiteralQuery(query).find;
}

/** Reuse one projection for successive queries with the same accent policy.
 * The caller owns its lifetime and schedules work between input events. */
export function* prepareLiteralText(source: string, accents: boolean): Generator<void, LiteralScanner> {
  const mapped = NON_ASCII.test(source) ? yield* project(source, accents) : null;
  const text = mapped?.text ?? source.toLowerCase();
  return (query: string, onMatch: OnMatch) => scan(text, foldSearchText(query, accents), mapped?.runs ?? null, onMatch);
}
