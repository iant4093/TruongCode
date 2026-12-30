import { findSnippet } from './find';
import { foldSearchText, indexLiteralText, literalAccents } from './textSearch';
import { isPrompt, type PromptTurn } from './messageNavTargets';
import { historyContext } from './localContextHistory';
import { quotedPromptProse } from './promptQuotes';

export interface PromptRow {
  turnId: string;
  number: number;
  label: string;
  /** Display only. Keep the entire visible prompt searchable in label. */
  prose?: string;
  createdAt: number | null;
}

export interface PromptMatch {
  row: PromptRow;
  numbered: boolean;
  readonly snippet: ReturnType<typeof findSnippet>;
}

export { adjacentPrompt, commandPrompts, isPrompt, scrollToPrompt, type PromptCommands, type PromptCursor } from './messageNavTargets';

/** Follow visible user turns, including steers and image-only messages.
 * Background results and assistant-only history are not navigation targets. */
export function promptRows(turns: readonly PromptTurn[]): PromptRow[] {
  const rows: PromptRow[] = [];
  for (const turn of turns) {
    if (!isPrompt(turn)) continue;
    const prompt = turn.request;
    const attachments = prompt.attachments ?? prompt.images ?? [];
    const history = historyContext(prompt);
    const visible = history?.prompt ?? prompt.text;
    const text = visible.trim().replace(/\s+/g, ' ');
    const prose = quotedPromptProse(visible);
    const label = text || history?.files[0]?.name || attachments[0]?.name ||
      (attachments.length ? 'Image attachment' : 'User message');
    rows.push({ turnId: turn.id, number: rows.length + 1, label, createdAt: prompt.createdAt,
      ...(prose ? { prose } : {}) });
  }
  return rows;
}

/** Assistant deltas replace a turn but do not change its immutable request.
 * Keep the picker rows stable until a prompt or its eligibility changes. */
export function samePrompts(
  previous: readonly PromptTurn[], next: readonly PromptTurn[],
): boolean {
  return previous === next || (previous.length === next.length && previous.every((turn, i) => {
    const other = next[i]!;
    return turn === other || (turn.id === other.id && turn.request === other.request &&
      turn.steerPending === other.steerPending);
  }));
}

/** Lowercasing can expand a letter (İ becomes i + dot). Index only
 * the extra UTF-16 units so deep matches don't rescan an entire prompt. */
function expansionOffsets(label: string, extra: number) {
  if (!extra) return null;
  const positions = new Uint32Array(extra);
  let count = 0;
  for (const match of label.matchAll(/[^\x00-\x7f]/gu)) {
    const letter = match[0];
    const width = letter.toLowerCase().length;
    for (let n = letter.length; n < width; ++n) {
      positions[count] = match.index + letter.length + count;
      count++;
    }
    if (count === extra) break;
  }
  return positions;
}

function sourceUnit(offsets: Uint32Array, position: number) {
  let low = 0;
  let high = offsets.length;
  while (low < high) {
    const mid = (low + high) >>> 1;
    if (offsets[mid]! <= position) low = mid + 1;
    else high = mid;
  }
  return position - low;
}

// A search for a literal part of a composed glyph can disappear during
// normalization. Keep the old case-insensitive substring behavior as a
// fallback (for example, the combining dot in lowercased İ).
function literalPart(label: string, literal: string): [number, number] | undefined {
  const text = label.toLowerCase();
  const at = text.indexOf(literal);
  if (at < 0) return;
  const offsets = expansionOffsets(label, text.length - label.length);
  return offsets
    ? [sourceUnit(offsets, at), sourceUnit(offsets, at + literal.length - 1) + 1]
    : [at, at + literal.length];
}

interface Entry {
  row: PromptRow;
  ascii: boolean;
  cached?: { accents: boolean; index: ReturnType<typeof indexLiteralText> };
}

const PROMPT_INDEX_BYTES = 4 * 1024 * 1024;

/** The newest prompt is first. Index only visible text, on demand, for
 * this picker. A change in query accents replaces the old projection. */
export function preparePromptSearch(rows: readonly PromptRow[]) {
  const entries: Entry[] = rows.map(row => ({ row, ascii: !/[^\x00-\x7f]/.test(row.label) })).reverse();
  let retained = 0;
  function indexFor(entry: Entry, accents: boolean) {
    const cached = entry.cached;
    if (cached && (entry.ascii || cached.accents === accents)) return cached.index;
    if (cached) {
      retained -= cached.index.bytes;
      entry.cached = undefined;
    }
    const index = indexLiteralText(entry.row.label, accents);
    if (retained + index.bytes <= PROMPT_INDEX_BYTES) {
      entry.cached = { accents, index };
      retained += index.bytes;
    }
    return index;
  }

  return (query: string) => {
    const typed = query.trim().replace(/\s+/g, ' ');
    const literal = typed.toLowerCase();
    const accents = literalAccents(typed);
    const needle = foldSearchText(typed, accents);
    const matches: PromptMatch[] = [];
    for (const entry of entries) {
      const { row, ascii } = entry;
      const numbered = `#${row.number}` === typed;
      let hit: [number, number] | undefined;
      if (typed) {
        indexFor(entry, accents).scanFolded(needle, (start, end) => { hit = [start, end]; }, true);
        if (!hit && !ascii) hit = literalPart(row.label, literal);
        if (!hit && !numbered) continue;
      }
      // Defer excerpt construction until this option enters the visible list.
      matches.push({
        row, numbered,
        get snippet() {
          if (!hit && row.prose) return findSnippet(row.prose, 0, 0);
          return findSnippet(row.label, hit?.[0] ?? 0, hit?.[1] ?? 0, ascii ? 'ascii' : 'grapheme');
        },
      });
    }
    return matches;
  };
}

export function filterPrompts(rows: readonly PromptRow[], query: string): PromptRow[] {
  return preparePromptSearch(rows)(query).map(({ row }) => row);
}
