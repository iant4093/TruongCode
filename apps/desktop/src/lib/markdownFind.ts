import type { FileHit } from './fileSearch';
import { MARKDOWN_BLOCK, MARKDOWN_IGNORED } from './markdownQuote';

const MAX_NODES = 32_768;
const MAX_TEXT = 512 * 1024;

interface Part {
  node: Text;
  start: number;
  data: string;
}

interface Block {
  parts: Part[];
  source?: (position: number) => number;
}

export interface MarkdownIndex {
  root: HTMLElement;
  lines: readonly string[];
  partial: boolean;
  range: (hit: FileHit) => Range | null;
}

// Map HTML whitespace in prose across emphasis and other inline boundaries.
// Keep preformatted text literal, including inline code and formulas. Store
// only changes in UTF-16 offsets instead of one entry per source character.
export function markdownWhitespace(
  raw: string, parts: readonly { node: Text }[], transcript = false,
) {
  if (!/[\t\n\r\f]|^ | $|  /.test(raw)) return;
  const first = parts[0]?.node.parentElement;
  if (first?.closest('pre') || (transcript && !first?.closest('.md-body'))) return;
  const shifts: number[] = [];
  let visible = '';
  let cursor = 0;
  let space = -1;
  const flush = (end: number) => {
    if (space < 0) return;
    const replacement = space && end < raw.length ? ' ' : '';
    if (end !== space + 1 || raw[space] !== replacement) {
      visible += raw.slice(cursor, space) + replacement;
      cursor = end;
      // At a trimmed end, the final offset precedes the trailing spaces.
      if (end < raw.length && end - visible.length !== (shifts.at(-1) ?? 0)) {
        shifts.push(visible.length, end - visible.length);
      }
    }
    space = -1;
  };
  let offset = 0;
  for (const { node } of parts) {
    const end = offset + node.length;
    if (node.parentElement?.closest('code, .md-formula')) {
      flush(offset);
      offset = end;
      continue;
    }
    for (; offset < end; offset++) {
      if (/[\t\n\r\f ]/.test(raw[offset])) {
        if (space < 0) space = offset;
      } else if (space >= 0) flush(offset);
    }
  }
  flush(raw.length);
  if (!cursor) return;
  return {
    text: visible + raw.slice(cursor),
    source(position: number) {
      let lo = 0;
      let hi = shifts.length / 2;
      while (lo < hi) {
        const mid = (lo + hi) >>> 1;
        if (shifts[mid * 2] <= position) lo = mid + 1;
        else hi = mid;
      }
      return lo ? position + shifts[lo * 2 - 1] : position;
    },
  };
}

function partAt(parts: Part[], offset: number) {
  let low = 0;
  let high = parts.length;
  while (low < high) {
    const mid = (low + high) >>> 1;
    if (parts[mid].start <= offset) low = mid + 1;
    else high = mid;
  }
  return parts[low - 1];
}

/** Build only while Find has a query, from committed visible Markdown.
 * Text is contiguous through inline formatting but not controls, paragraph
 * boundaries or table cells. No URLs, Markdown syntax or synthetic labels. */
export function indexMarkdown(root: HTMLElement, previous?: MarkdownIndex): MarkdownIndex {
  const blocks: Block[] = [];
  const lines: string[] = [];
  let parts: Part[] = [];
  let parent: Element | null = null;
  let size = 0;
  let remaining = MAX_TEXT;
  let visited = 0;
  let partial = false;
  const flush = () => {
    if (!parts.length) return;
    const raw = parts.map((part) => part.data).join('');
    const collapsed = markdownWhitespace(raw, parts);
    const text = collapsed?.text ?? raw;
    if (text) {
      lines.push(text);
      blocks.push({ parts, source: collapsed?.source });
    }
    parts = [];
    size = 0;
  };

  // Iterative traversal and hard visit limit even for deeply nested lists.
  let node: Node | null = root;
  while (node) {
    if (++visited > MAX_NODES) {
      partial = true;
      break;
    }
    let skip = false;
    if (node instanceof Element) {
      if (node.matches(MARKDOWN_IGNORED) || node.tagName === 'BR') skip = true;
      else {
        const style: CSSStyleDeclaration | undefined = node.ownerDocument.defaultView?.getComputedStyle(node);
        skip = style?.display === 'none' || style?.visibility === 'hidden' || style?.visibility === 'collapse' ||
          style?.contentVisibility === 'hidden' || style?.opacity === '0';
      }
      if (skip || node.matches(MARKDOWN_BLOCK)) flush();
    } else if (node instanceof Text && node.length) {
      if (node.length > remaining) {
        partial = true;
        break;
      }
      const block = node.parentElement?.closest(MARKDOWN_BLOCK) ?? null;
      if (block !== parent) flush();
      parent = block;
      parts.push({ node, start: size, data: node.data });
      size += node.length;
      remaining -= node.length;
    }
    if (!skip && node.firstChild) node = node.firstChild;
    else {
      while (node && node !== root && !node.nextSibling) node = node.parentNode;
      node = node === root ? null : node?.nextSibling ?? null;
    }
  }
  flush();

  const unchanged = previous?.root === root && previous.lines.length === lines.length &&
    lines.every((line, i) => line === previous.lines[i]);
  return {
    root, partial, lines: unchanged ? previous.lines : lines,
    range(hit) {
      const block = blocks[hit.line - 1];
      if (!block || !root.isConnected || hit.start < 0 || hit.end <= hit.start || hit.end > lines[hit.line - 1].length) {
        return null;
      }
      const start = block.source?.(hit.start) ?? hit.start;
      const end = block.source?.(hit.end) ?? hit.end;
      const from = partAt(block.parts, start);
      const to = partAt(block.parts, end - 1);
      if (!from || !to || !root.contains(from.node) || !root.contains(to.node) ||
          from.node.data !== from.data || to.node.data !== to.data) return null;
      const range = root.ownerDocument.createRange();
      range.setStart(from.node, start - from.start);
      range.setEnd(to.node, end - to.start);
      return range;
    },
  };
}
