import { Marked, type Token } from 'marked';

// Only promote complete, independent paragraphs. A reference definition,
// fence, list continuation or HTML block could affect later blank lines.
// Stop at the first uncertain block and let the final renderer own the rest.
const markdown = new Marked({ gfm: true, breaks: false });
// Bound the one-time lexer work per paragraph, overall prefix length
// (both in UTF-16 code units), and the size of the formatting tree.
const MAX_PARAGRAPH = 4096;
const MAX_PREFIX = 64 * 1024;
const MAX_TOKENS = 2048;

function prose(doc: Document, source: string, budget: { left: number }): HTMLElement | null {
  // References can bind to definitions not yet received. Entities and
  // embedded content also belong to the full Markdown rendering path.
  if (/^\s|[\u0000<>\[\]]|\r(?!\n)|@session:|\$\$|&(?:#[\da-fx]+|[a-z][\da-z]*);/i.test(source)) return null;
  const paragraph = doc.createElement('p');
  function inline(parent: HTMLElement, tokens: Token[], depth: number): boolean {
    if (depth > 12) return false;
    for (const token of tokens) {
      if (--budget.left < 0) return false;
      switch (token.type) {
        case 'text':
        case 'escape':
          parent.append(token.text);
          break;
        case 'codespan': {
          const code = doc.createElement('code');
          code.textContent = token.text;
          parent.append(code);
          break;
        }
        case 'br':
          parent.append(doc.createElement('br'));
          break;
        case 'em':
        case 'strong':
        case 'del': {
          const child = doc.createElement(token.type);
          if (!token.tokens || !inline(child, token.tokens, depth + 1)) return false;
          parent.append(child);
          break;
        }
        default:
          return false;
      }
    }
    return true;
  }
  try {
    const blocks = markdown.lexer(source);
    const block = blocks[0];
    return blocks.length === 1 && block?.type === 'paragraph' && block.tokens &&
      inline(paragraph, block.tokens, 0) ? paragraph : null;
  } catch {
    return null;
  }
}

/** One append-only preview. The prefix owns inert DOM nodes, never HTML,
 * event handlers, resources, or data from a previous response. */
export class StreamingMarkdown {
  readonly tail: Text;
  private prefix?: HTMLDivElement;
  private source = '';
  private run?: symbol;
  private frozen = false;
  private readonly budget = { left: MAX_TOKENS };

  constructor(readonly root: HTMLElement) {
    this.tail = root.ownerDocument.createTextNode('');
    root.replaceChildren(this.tail);
  }

  append(text: string, run?: symbol): boolean {
    // A snapshot replacement, a fork, or an out-of-order render must not
    // borrow an unrelated response's prefix, formatting or selection.
    if (text.length < this.source.length ||
        ((!run || run !== this.run) && !text.startsWith(this.source))) return false;
    this.run = run;
    if (text.length > this.source.length) this.tail.appendData(text.slice(this.source.length));
    this.source = text;
    return true;
  }

  /** Only a selection blocking the raw tail returns false. A boundary at
   * the very end stays raw until we can distinguish prose from a fence. */
  promote(selected: (node: Text) => boolean): boolean {
    if (this.frozen || this.tail.length < 4) return true;
    const doc = this.root.ownerDocument;
    const start = this.source.length - this.tail.length;
    let cursor = start;
    const gap = /\r?\n\r?\n/g;
    while (cursor < this.source.length) {
      gap.lastIndex = cursor;
      const boundary = gap.exec(this.source);
      const end = boundary?.index ?? this.source.length;
      if (end - cursor > MAX_PARAGRAPH || end > MAX_PREFIX) {
        this.frozen = true;
        break;
      }
      if (!boundary || gap.lastIndex === this.source.length) break;
      if (cursor === start && selected(this.tail)) return false;
      // Wait for the full renderer at indentation or a potential fence.
      const ambiguous = /[\s`~]/.test(this.source[gap.lastIndex]);
      const block = ambiguous || --this.budget.left < 0
        ? null : prose(doc, this.source.slice(cursor, end), this.budget);
      if (!block) {
        this.frozen = true;
        break;
      }
      if (!this.prefix) {
        this.prefix = doc.createElement('div');
        this.prefix.className = 'md-body';
        this.root.insertBefore(this.prefix, this.tail);
      }
      this.prefix.append(block);
      cursor = gap.lastIndex;
    }
    if (cursor > start) this.tail.deleteData(0, cursor - start);
    return true;
  }
}
