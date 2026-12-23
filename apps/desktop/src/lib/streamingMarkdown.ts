import { Marked, type Token } from 'marked';
import { UiOutline, maxOutlineBytes } from './uiOutline';
import { drawUiPreview, drawUiPart } from './uiPreview';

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

// Only recognize fences at a known top-level boundary. An arbitrary example
// inside a list, quote, code block or raw Markdown tail stays ordinary text.
function uiOpening(source: string, start: number) {
  const line = source.slice(start, start + 96);
  const match = /^(\x60{3,}|~{3,})[ \t]*ui[ \t]*\r?\n/.exec(line);
  if (match) return { delimiter: match[1], end: start + match[0].length };
  if (line.length < 96 && /^(?:\x60+|~+)[ \t]*(?:u|ui)?[ \t]*\r?$/.test(line)) return 'partial';
  return null;
}

class LiveSketch {
  private readonly outline = new UiOutline();
  private readonly parents: HTMLElement[];
  private readonly card: HTMLElement;
  private searched: number;
  private shown = false;
  private invalid = false;
  private separator = 0;

  constructor(readonly start: number, private cursor: number, private delimiter: string, doc: Document) {
    this.searched = cursor;
    this.card = doc.createElement('div');
    this.card.className = 'md-ui md-code';
    const header = doc.createElement('div');
    header.className = 'md-code-head';
    const label = doc.createElement('span');
    label.className = 'md-code-lang';
    label.textContent = 'UI mockup';
    header.append(label);
    const art = drawUiPreview(doc, []);
    this.parents = [art];
    this.card.append(header, art);
  }

  advance(source: string, tail: Text, selected: (node: Text) => boolean) {
    if (this.invalid) return this.revert(source, tail, selected);
    // The cursor points just beyond the last completed line. A partial
    // line never becomes a part and its bytes are searched just once.
    while (this.cursor <= this.start + maxOutlineBytes + 96) {
      const newline = source.indexOf('\n', this.searched);
      if (newline < 0) {
        this.searched = source.length;
        if (source.length - this.cursor > 2049) return this.revert(source, tail, selected);
        if (this.shown) tail.deleteData(0, tail.length);
        return 'more';
      }
      if (newline - this.cursor > 2049) break;
      const cr = source[newline - 1] === '\r';
      const line = source.slice(this.cursor, cr ? newline - 1 : newline);
      this.searched = this.cursor = newline + 1;
      if (/^ {0,3}(?:\x60+|~+)[ \t]*$/.test(line) && line.trimStart().startsWith(this.delimiter)) {
        if (!this.shown) break;
        tail.data = source.slice(this.cursor);
        return 'closed';
      }
      const result = this.outline.push(line, this.separator);
      this.separator = cr ? 2 : 1;
      if (!result) break;
      if (result === 'blank') continue;
      if (!this.shown) {
        this.shown = true;
        tail.before(this.card);
      }
      const { part, depth } = result;
      this.parents.length = depth + 1;
      this.parents.push(drawUiPart(this.parents[depth], part));
    }
    return this.revert(source, tail, selected);
  }

  private revert(source: string, tail: Text, selected: (node: Text) => boolean) {
    this.invalid = true;
    if (this.shown) {
      const walker = this.card.ownerDocument.createTreeWalker(this.card, NodeFilter.SHOW_TEXT);
      for (let node = walker.nextNode(); node; node = walker.nextNode()) {
        if (selected(node as Text)) return 'selected';
      }
      this.card.remove();
      tail.data = source.slice(this.start);
    }
    return 'raw';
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

  private live?: LiveSketch;
  private previewCount = 0;

  constructor(readonly root: HTMLElement, readonly uiPreviews = false) {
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
    if (this.frozen) return true;
    if (this.live) return this.progress(selected);
    if (this.tail.length < 4) return true;
    const doc = this.root.ownerDocument;
    const start = this.source.length - this.tail.length;
    let cursor = start;
    const gap = /\r?\n\r?\n/g;
    while (cursor < this.source.length) {
      if (this.uiPreviews && this.previewCount < 8 && cursor <= MAX_PREFIX) {
        const opening = uiOpening(this.source, cursor);
        if (opening === 'partial') break;
        if (opening) {
          if (selected(this.tail)) return false;
          if (cursor > start) this.tail.deleteData(0, cursor - start);
          this.live = new LiveSketch(cursor, opening.end, opening.delimiter, doc);
          return this.progress(selected);
        }
      }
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
      const possibleSketch = this.uiPreviews && uiOpening(this.source, gap.lastIndex);
      const block = (ambiguous && !possibleSketch) || --this.budget.left < 0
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

  private progress(selected: (node: Text) => boolean): boolean {
    if (!this.live || selected(this.tail)) return false;
    const status = this.live.advance(this.source, this.tail, selected);
    if (status === 'selected') return false;
    if (status === 'more') return true;
    this.live = undefined;
    if (status === 'raw') {
      this.frozen = true;
      return true;
    }
    this.previewCount++;
    this.prefix = undefined;
    return this.promote(selected);
  }
}
