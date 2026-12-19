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
  rects: FindOverlayRect[];
  previews: FindPreview[];
}

export const FIND_PREVIEW_LIMIT = 7;
export const FIND_HIGHLIGHT_LIMIT = 512;

const SKIP_SELECTOR =
  'button, input, textarea, select, script, style, [hidden], [aria-hidden="true"], .sr-only, .find-overlay';

function shouldSkip(node: Node, root: HTMLElement): boolean {
  let element = node.parentElement;
  while (element && element !== root) {
    if (element.matches(SKIP_SELECTOR) || element.style?.display === 'none' || element.style?.visibility === 'hidden') {
      return true;
    }
    if (element.tagName === 'DETAILS' && !element.hasAttribute('open') &&
        !element.querySelector(':scope > summary')?.contains(node)) return true;
    element = element.parentElement;
  }
  return false;
}

function sourceFor(node: Text): FindPreview['source'] {
  const parent = node.parentElement;
  if (parent?.closest('.turn-bubble')) return 'Prompt';
  if (parent?.closest('.tool-row, .tool-card, .tool-timeline, .tool-result')) return 'Tool';
  return parent?.closest('.turn-feed') ? 'Reply' : 'Message';
}

type Matches = { node: Text; offsets: number[]; first: number };

export function createTranscriptScanner(query: string) {
  const needle = query.trim();
  const find = compileLiteralSearch(needle);
  const cache = new WeakMap<Text, { text: string; offsets: number[] }>();

  return (content: HTMLElement, scroller: HTMLElement, current: number, preview: boolean): TranscriptFindScan => {
    const results: TranscriptFindScan = { total: 0, rects: [], previews: [] };
    if (!needle) return results;
    const tree = document.createTreeWalker(content, NodeFilter.SHOW_TEXT);
    const blocks: Matches[] = [];
    for (let item = tree.nextNode(); item; item = tree.nextNode()) {
      const node = item as Text;
      if (!node.length || shouldSkip(node, content)) continue;
      let cached = cache.get(node);
      if (!cached || cached.text !== node.data) {
        const offsets: number[] = [];
        find(node.data, (start, end) => offsets.push(start, end));
        cached = { text: node.data, offsets };
        cache.set(node, cached);
      }
      if (!cached.offsets.length) continue;
      blocks.push({ node, offsets: cached.offsets, first: results.total });
      results.total += cached.offsets.length / 2;
    }
    if (!results.total) return results;

    // A broad search can have hundreds of thousands of matches. The total and
    // navigation stay exact while layout and preview work follow a small window.
    const active = Math.max(0, Math.min(current, results.total - 1));
    const first = (limit: number) => Math.max(0,
      Math.min(results.total - limit, active - Math.floor(limit / 2)));
    const markFrom = first(FIND_HIGHLIGHT_LIMIT);
    const previewFrom = first(FIND_PREVIEW_LIMIT);
    const bounds = scroller.getBoundingClientRect();
    const scale = scroller.clientWidth > 0 ? bounds.width / scroller.clientWidth : 1;
    const zoom = scale > 0.1 ? scale : 1;
    const range = document.createRange();
    for (const { node, offsets, first: base } of blocks) {
      if (base >= markFrom + FIND_HIGHLIGHT_LIMIT) break;
      const through = Math.min(base + offsets.length / 2, markFrom + FIND_HIGHLIGHT_LIMIT);
      for (let index = Math.max(markFrom, base); index < through; index++) {
        const offset = (index - base) * 2;
        const start = offsets[offset]!;
        const end = offsets[offset + 1]!;
        if (preview && index >= previewFrom && index < previewFrom + FIND_PREVIEW_LIMIT) {
          results.previews.push({ index, source: sourceFor(node), ...findSnippet(node.data, start, end) });
        }
        range.setStart(node, start);
        range.setEnd(node, end);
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
    return results;
  };
}
