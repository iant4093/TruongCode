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
  offsets?: number[];
}

export interface MarkdownIndex {
  root: HTMLElement;
  lines: readonly string[];
  partial: boolean;
  range: (hit: FileHit) => Range | null;
}

// Keep UTF-16 offsets for collapsed HTML whitespace. Code fences preserve
// their original spaces, tabs and line breaks.
function collapse(text: string, block: Block) {
  if (!/[\t\n\r\f]|^ | $|  /.test(text)) return text;
  const offsets: number[] = [];
  let visible = '';
  let space = -1;
  for (let i = 0; i < text.length; i++) {
    if (/[\t\n\r\f ]/.test(text[i])) {
      if (space < 0) space = i;
      continue;
    }
    if (space >= 0 && visible) {
      offsets.push(space);
      visible += ' ';
    }
    space = -1;
    offsets.push(i);
    visible += text[i];
  }
  offsets.push(space < 0 ? text.length : space);
  block.offsets = offsets;
  return visible;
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
    const block = { parts };
    const raw = parts.map((part) => part.data).join('');
    const text = parent?.tagName === 'PRE' ? raw : collapse(raw, block);
    if (text) {
      lines.push(text);
      blocks.push(block);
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
      const start = block.offsets?.[hit.start] ?? hit.start;
      const end = block.offsets?.[hit.end] ?? hit.end;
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
