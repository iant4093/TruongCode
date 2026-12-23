// HTML Reader has no rendering document. The fragment belongs to a detached
// template's inert owner document. Never append, adopt, clone or serialize
// those nodes. Only decoded text and a small set of block kinds leave here.
const MAX_BYTES = 512 * 1024;
const MAX_NODES = 32_768;
const MAX_DEPTH = 96;
const MAX_RUNS = 4096;
const MAX_ROWS = 512;
const MAX_COLUMNS = 32;

type Prose = 'p' | 'pre' | 'blockquote' | 'li' | 'numbered' | 'h1' | 'h2' | 'h3' | 'h4' | 'h5' | 'h6';
interface Cell { header: boolean; text: string }
export type HtmlBlock = { tag: Prose; text: string } | { tag: 'table'; rows: Cell[][] };
export interface HtmlArticle {
  blocks: HtmlBlock[];
  problem?: string;
}

const skip = new Set([
  'readerhead', 'head', 'style', 'script', 'title', 'meta', 'link', 'base', 'template', 'noscript',
  'textarea', 'select', 'option', 'datalist', 'input', 'button', 'output', 'form', 'fieldset',
  'img', 'picture', 'video', 'audio', 'source', 'track', 'map', 'canvas', 'embed', 'object',
  'frame', 'frameset', 'iframe', 'noframes', 'portal', 'xmp', 'plaintext',
]);
const paragraphs = new Set([
  'address', 'article', 'aside', 'caption', 'dd', 'div', 'dl', 'dt', 'figcaption', 'figure', 'footer',
  'header', 'hr', 'main', 'nav', 'ol', 'section', 'summary', 'details', 'ul', 'readerbody',
]);

function omitted(element: HTMLElement) {
  if (skip.has(element.localName) || element.hasAttribute('hidden') || element.hasAttribute('inert') ||
      element.hasAttribute('popover') || element.hasAttribute('contenteditable') ||
      (element.localName === 'dialog' && !element.hasAttribute('open')) ||
      element.getAttribute('aria-hidden')?.trim().toLowerCase() === 'true' ||
      /(?:^|\s)(?:hidden|sr-only|visually-hidden|d-none)(?:\s|$)/i.test(element.className)) return true;
  // Read parsed inline declarations only. Never install a stylesheet, follow
  // imports, run arbitrary selectors or claim computed visibility.
  if (!element.hasAttribute('style')) return false;
  const style = element.style;
  return style.display === 'none' || style.visibility === 'hidden' || style.visibility === 'collapse' ||
    style.getPropertyValue('content-visibility') === 'hidden' || Number.parseFloat(style.opacity) <= 0;
}

function paragraph(tag: string): Prose | null {
  switch (tag) {
    case 'pre': case 'blockquote': case 'li': case 'h1': case 'h2': case 'h3':
    case 'h4': case 'h5': case 'h6': case 'p': return tag;
    default: return paragraphs.has(tag) ? 'p' : null;
  }
}

function project(fragment: DocumentFragment, encoder: TextEncoder): HtmlBlock[] {
  const blocks: HtmlBlock[] = [];
  let remaining = MAX_BYTES;
  let runs = MAX_RUNS;
  let visits = MAX_NODES;
  let parts: string[] = [];
  function take(pre: boolean) {
    let text = parts.join('');
    parts = [];
    if (!pre) text = text.replace(/[\t\r\n\f ]+/g, ' ').replace(/^ | $/g, '');
    if (text && (--runs < 0 || (remaining -= encoder.encode(text).length) < 0)) throw new RangeError();
    return text;
  }
  function flush(tag: Prose) {
    const text = take(tag === 'pre');
    if (text) blocks.push({ tag, text });
  }

  let rows: Cell[][] | null = null;
  function visit(node: Node, depth: number, parent: Prose, cell = false) {
    if (depth > MAX_DEPTH || --visits < 0) throw new RangeError();
    if (node.nodeType === Node.TEXT_NODE) {
      parts.push(node.nodeValue ?? '');
      return;
    }
    if (!(node instanceof HTMLElement) || node instanceof HTMLFormElement || omitted(node)) return;
    const tag = node.localName;
    if (tag === 'br') {
      if (parent === 'pre') parts.push('\n');
      else if (cell) parts.push(' ');
      else flush(parent);
      return;
    }
    if (tag === 'details' && !node.hasAttribute('open')) {
      const summary = node.querySelector(':scope > summary');
      if (summary) visit(summary, depth + 1, parent, cell);
      return;
    }
    const table = tag === 'table';
    if (table && rows) throw new RangeError();
    if (table) {
      flush(parent);
      rows = [];
    }
    if (rows && tag === 'tr') {
      if (rows.length >= MAX_ROWS) throw new RangeError();
      rows.push([]);
    }
    const row = rows?.at(-1);
    const inCell = !!row && (tag === 'td' || tag === 'th');
    const block = parent === 'pre' ? null :
      tag === 'li' && node.parentElement?.localName === 'ol' ? 'numbered' : paragraph(tag);
    if (cell && block) parts.push(' ');
    else if (block || inCell) flush(parent);

    for (let child = node.firstChild; child; child = child.nextSibling) {
      visit(child, depth + 1, block ?? parent, cell || inCell);
    }
    if (inCell) {
      if (row.length >= MAX_COLUMNS) throw new RangeError();
      row.push({ header: tag === 'th', text: take(false) });
    } else if (table && rows) {
      flush(parent);
      const visible = rows.filter((cells) => cells.some((item) => item.text));
      if (visible.length) blocks.push({ tag: 'table', rows: visible });
      rows = null;
    } else if (block) {
      if (cell) parts.push(' ');
      else flush(block);
    }
  }
  for (let node = fragment.firstChild; node; node = node.nextSibling) visit(node, 1, 'p');
  flush('p');
  return blocks;
}

export function readHtml(content: string, truncated: boolean): HtmlArticle {
  if (truncated) return { blocks: [], problem: 'Only part of this file is loaded. Use Source to inspect it.' };
  const limit = { blocks: [], problem: 'This document exceeds Reader limits. Use Source to search the HTML.' };
  const encoder = new TextEncoder();
  if (content.length > MAX_BYTES || encoder.encode(content).length > MAX_BYTES) return limit;
  let tags = 0;
  for (let pos = 0; pos < content.length; pos++) if (content[pos] === '<' && ++tags > MAX_NODES) return limit;
  try {
    const template = document.createElement('template');
    const inert = template.content.ownerDocument;
    if (inert === document || inert.defaultView) throw new Error();
    // Fragment parsing drops the document wrappers and their hidden flags.
    // Keep those as inert containers, including the non-displayed head.
    template.innerHTML = content.replace(/<(\/?)(html|head|body)(?=[\t\n\f\r />])/gi, '<$1reader$2');
    const blocks = project(template.content, encoder);
    return blocks.length ? { blocks } : { blocks, problem: 'No readable text found. Try Source.' };
  } catch (error) {
    return error instanceof RangeError ? limit : { blocks: [], problem: 'Reader is unavailable. Try Source.' };
  }
}
