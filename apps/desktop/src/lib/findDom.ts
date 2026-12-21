// Measure the rendered transcript without changing its nodes or selection.
// Unchanged text nodes reuse their original offsets as replies stream in.
// Only the active query owns this cache. Closing Find releases all of it.
import { findSnippet } from './find';
import { compileLiteralSearch } from './textSearch';

export interface FindOverlayRect {
  left: number;
  top: number;
  width: number;
  height: number;
  /** Zero-based match ordinal (a match may span several line rects). */
  index: number;
}

export interface FindPreview {
  index: number;
  source: 'Prompt' | 'Reply' | 'Tool' | 'Message';
  before: string;
  match: string;
  after: string;
}

export interface TranscriptFindScan {
  total: number;
  /** Only set when a requested message has a visible matching text run. */
  targetIndex?: number;
  rects: FindOverlayRect[];
  previews: FindPreview[];
}

export const FIND_PREVIEW_LIMIT = 7;
export const FIND_HIGHLIGHT_LIMIT = 512;

const SKIP_SELECTOR =
  'button, input, textarea, select, script, style, [hidden], [aria-hidden="true"], .sr-only, .find-overlay';

function sourceFor(node: Text): FindPreview['source'] {
  const parent = node.parentElement;
  if (parent?.closest('.turn-bubble')) return 'Prompt';
  if (parent?.closest('.tool-row, .tool-card, .tool-timeline, .tool-result')) return 'Tool';
  return parent?.closest('.turn-feed') ? 'Reply' : 'Message';
}

// Consecutive inline fragments belong to the same displayed phrase. Never
// synthesize matches across paragraphs, hidden regions or interactive controls.
const INLINE = new Set([
  'A', 'ABBR', 'B', 'BDI', 'BDO', 'CITE', 'CODE', 'DEL', 'EM', 'I', 'INS', 'KBD', 'MARK',
  'Q', 'S', 'SAMP', 'SMALL', 'SPAN', 'STRONG', 'SUB', 'SUP', 'TIME', 'U', 'VAR', 'WBR',
]);

interface Piece { node: Text; from: number }
type Matches = { pieces: Piece[]; text: string; offsets: number[]; first: number };
type Index = { root: HTMLElement; blocks: Matches[]; total: number };

function walkRuns(root: HTMLElement, visit: (pieces: Piece[], text: string) => void) {
  let pieces: Piece[] = [];
  let text = '';
  const flush = () => {
    if (!pieces.length) return;
    visit(pieces, text);
    pieces = [];
    text = '';
  };
  // A null entry ends a block. Walk iteratively even for deeply nested HTML.
  const stack: (Node | null)[] = [root];
  while (stack.length) {
    const node = stack.pop();
    if (!node) {
      flush();
      continue;
    }
    if (node.nodeType === Node.TEXT_NODE) {
      const part = node as Text;
      if (!part.length) continue;
      pieces.push({ node: part, from: text.length });
      text += part.data;
      continue;
    }
    if (node.nodeType !== Node.ELEMENT_NODE) continue;
    const element = node as HTMLElement;
    if (element !== root) {
      if (element.matches(SKIP_SELECTOR) || element.style?.display === 'none' || element.style?.visibility === 'hidden') {
        flush();
        continue;
      }
      if (!INLINE.has(element.tagName)) {
        flush();
        stack.push(null);
      }
      if (element.tagName === 'DETAILS' && !element.hasAttribute('open')) {
        const summary = element.querySelector(':scope > summary');
        if (summary) stack.push(summary);
        continue;
      }
    }
    for (let child = element.lastChild; child; child = child.previousSibling) stack.push(child);
  }
  flush();
}

function pieceAt(pieces: Piece[], offset: number): Piece {
  let lo = 0;
  let hi = pieces.length;
  while (lo + 1 < hi) {
    const mid = (lo + hi) >>> 1;
    if (pieces[mid]!.from <= offset) lo = mid;
    else hi = mid;
  }
  return pieces[lo]!;
}

export function createTranscriptScanner(query: string) {
  const needle = query.trim();
  const find = compileLiteralSearch(needle);
  const cache = new WeakMap<Text, { text: string; offsets: number[] }>();
  let index: Index | undefined;

  function collect(root: HTMLElement): Index {
    const blocks: Matches[] = [];
    let total = 0;
    walkRuns(root, (pieces, text) => {
      const first = pieces[0]!.node;
      let cached = cache.get(first);
      if (!cached || cached.text !== text) {
        const offsets: number[] = [];
        find(text, (start, end) => offsets.push(start, end));
        cached = { text, offsets };
        cache.set(first, cached);
      }
      if (!cached.offsets.length) return;
      blocks.push({ pieces, text, offsets: cached.offsets, first: total });
      total += cached.offsets.length / 2;
    });
    return { root, blocks, total };
  }

  // Only reuse the projection when the caller has checked for DOM mutations.
  // Re-measure the active window so nested scrolling, line wrapping and zoom
  // remain accurate without retaining stale client rectangles.
  return (
    content: HTMLElement, scroller: HTMLElement, current: number, preview: boolean,
    mode: 'refresh' | 'navigate' = 'refresh',
    targetMessage?: string,
  ): TranscriptFindScan => {
    const results: TranscriptFindScan = { total: 0, rects: [], previews: [] };
    if (!needle) return results;
    if (mode !== 'navigate' || index?.root !== content) index = collect(content);
    const { blocks, total } = index;
    results.total = total;
    if (!results.total) return results;

    // A broad search can have hundreds of thousands of matches. The total and
    // navigation stay exact while layout and preview work follow a small window.
    if (targetMessage) {
      const target = blocks.find(({ pieces }) =>
        pieces[0]?.node.parentElement?.closest<HTMLElement>('[data-find-message-id]')?.dataset.findMessageId === targetMessage);
      if (!target) return results;
      results.targetIndex = target.first;
    }
    const active = results.targetIndex ?? Math.max(0, Math.min(current, results.total - 1));
    const first = (limit: number) => Math.max(0,
      Math.min(results.total - limit, active - Math.floor(limit / 2)));
    const markFrom = first(FIND_HIGHLIGHT_LIMIT);
    const previewFrom = first(FIND_PREVIEW_LIMIT);
    const bounds = scroller.getBoundingClientRect();
    const scale = scroller.clientWidth > 0 ? bounds.width / scroller.clientWidth : 1;
    const zoom = scale > 0.1 ? scale : 1;
    const range = document.createRange();
    for (const { pieces, text, offsets, first: base } of blocks) {
      if (base >= markFrom + FIND_HIGHLIGHT_LIMIT) break;
      const through = Math.min(base + offsets.length / 2, markFrom + FIND_HIGHLIGHT_LIMIT);
      for (let index = Math.max(markFrom, base); index < through; index++) {
        const offset = (index - base) * 2;
        const start = offsets[offset]!;
        const end = offsets[offset + 1]!;
        const left = pieceAt(pieces, start);
        const right = pieceAt(pieces, end - 1);
        if (preview && index >= previewFrom && index < previewFrom + FIND_PREVIEW_LIMIT) {
          results.previews.push({ index, source: sourceFor(left.node), ...findSnippet(text, start, end) });
        }
        range.setStart(left.node, start - left.from);
        range.setEnd(right.node, end - right.from);
        const boxes = range.getClientRects?.();
        if (!boxes) continue;
        const limit = index === active ? 24 : 4;
        for (let i = 0; i < boxes.length && i < limit; i++) {
          const rect = boxes[i]!;
          if (rect.width <= 0.5 || rect.height <= 0.5) continue;
          results.rects.push({
            left: (rect.left - bounds.left) / zoom + scroller.scrollLeft,
            top: (rect.top - bounds.top) / zoom + scroller.scrollTop,
            width: rect.width / zoom, height: rect.height / zoom, index,
          });
        }
      }
    }
    // A CSS-hidden block can still have text. Don't jump to another
    // message when the requested text has no visible rectangle.
    if (targetMessage && typeof range.getClientRects === 'function' && !results.rects.some((rect) => rect.index === active)) {
      delete results.targetIndex;
    }
    return results;
  };
}
