import { findSnippet } from './find';
import type { TurnView } from './ledger';
import { historyContext } from './localContextHistory';
import { quotedPromptProse } from './promptQuotes';

type PromptTurn = Pick<TurnView, 'id' | 'request' | 'steerPending'>;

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

export interface PromptCursor {
  sessionId: string;
  turnId: string;
  scrollTop: number;
}

/** Follow visible user turns, including steers and image-only messages.
 * Background results and assistant-only history are not navigation targets. */
export function promptRows(turns: readonly PromptTurn[]): PromptRow[] {
  const rows: PromptRow[] = [];
  for (const turn of turns) {
    const prompt = turn.request;
    if (!prompt || turn.steerPending) continue;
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

/** The newest prompt is first. Index the same visible text once per open
 * picker, never the raw message or any local attachment bodies. */
export function preparePromptSearch(rows: readonly PromptRow[]) {
  const entries = rows.map((row) => {
    const folded = row.label.toLowerCase();
    const offsets = expansionOffsets(row.label, folded.length - row.label.length);
    return { row, folded, offsets, ascii: !/[^\x00-\x7f]/.test(row.label) };
  }).reverse();
  return (query: string) => {
    const needle = query.trim().replace(/\s+/g, ' ').toLowerCase();
    const matches: PromptMatch[] = [];
    for (const { row, folded, offsets, ascii } of entries) {
      const index = needle ? folded.indexOf(needle) : -1;
      const numbered = `#${row.number}` === needle;
      if (needle && index < 0 && !numbered) continue;
      let start = Math.max(index, 0);
      let end = index < 0 ? 0 : start + needle.length;
      if (offsets && end) {
        start = sourceUnit(offsets, start);
        end = sourceUnit(offsets, end - 1) + 1;
      }
      // Filtering needs only the match bounds. Defer the grapheme-aware
      // excerpt until this option actually enters the visible list.
      matches.push({
        row, numbered,
        get snippet() {
          if (index < 0 && row.prose) return findSnippet(row.prose, 0, 0);
          return findSnippet(row.label, start, end, ascii ? 'ascii' : 'grapheme');
        },
      });
    }
    return matches;
  };
}

export function filterPrompts(rows: readonly PromptRow[], query: string): PromptRow[] {
  return preparePromptSearch(rows)(query).map(({ row }) => row);
}

function visibleTargets(scroller: HTMLElement) {
  return Array.from(scroller.querySelectorAll<HTMLElement>(
    ':scope > .transcript-content > .turns > [data-prompt-turn]',
  ));
}

// Client rectangles include the workbench's CSS zoom. scrollTop, like
// the transcript's layout spacing, stays in unscaled CSS pixels.
function transcriptScale(scroller: HTMLElement, bounds: DOMRect) {
  const scale = scroller.currentCSSZoom ||
    Number(scroller.ownerDocument.documentElement.style.getPropertyValue('--ui-zoom')) ||
    (scroller.offsetWidth && bounds.width / scroller.offsetWidth);
  return Number.isFinite(scale) && scale > 0 ? scale : 1;
}

/** The end of the transcript is one step after the last user message.
 * Remember the selected turn when several prompts fit within one viewport.
 * A manual scroll or session switch invalidates that position. */
export function adjacentPrompt(
  scroller: HTMLElement,
  sessionId: string,
  cursor: PromptCursor | null,
  direction: -1 | 1,
): string | null | undefined {
  const nodes = visibleTargets(scroller);
  if (nodes.length === 0) return undefined;
  let base = -1;
  if (cursor?.sessionId === sessionId && Math.abs(cursor.scrollTop - scroller.scrollTop) < 1) {
    base = nodes.findIndex((node) => node.dataset.turnId === cursor.turnId);
  }
  if (base < 0) {
    if (scroller.scrollHeight - scroller.clientHeight - scroller.scrollTop <= 2) {
      base = nodes.length;
    } else {
      const bounds = scroller.getBoundingClientRect();
      const top = bounds.top + 24 * transcriptScale(scroller, bounds);
      for (let i = nodes.length - 1; i >= 0; i--) {
        if (nodes[i].getBoundingClientRect().top <= top) {
          base = i;
          break;
        }
      }
    }
  }
  const target = base + direction;
  if (target === nodes.length) return null;
  return nodes[target]?.dataset.turnId;
}

/** Scroll only the transcript, never the outer window or an adjacent panel. */
export function scrollToPrompt(scroller: HTMLElement, sessionId: string, turnId: string): PromptCursor | null {
  const target = visibleTargets(scroller).find((node) => node.dataset.turnId === turnId);
  if (!target) return null;
  const bounds = scroller.getBoundingClientRect();
  const scale = transcriptScale(scroller, bounds);
  const delta = (target.getBoundingClientRect().top - bounds.top) / scale;
  const position = scroller.scrollTop + delta - 16;
  // WebKit rounds down when applying a fractional scroll offset and again
  // when zoomed out. Round once before handing it a reduced-scale position.
  scroller.scrollTop = scale < 1 ? Math.ceil(position) : position;
  return { sessionId, turnId, scrollTop: scroller.scrollTop };
}
