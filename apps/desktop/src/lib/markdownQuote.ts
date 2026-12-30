import {
  MAX_FILE_CONTEXT_CHARS, MAX_QUOTE_DETAIL_CHARS, normalizeQuotePassage, type QuoteDraft,
} from './messageQuotes';

export const MARKDOWN_IGNORED = [
  'button', 'input', 'select', 'textarea', 'img', 'svg', 'canvas', 'iframe', 'script', 'style', 'template',
  '[hidden]', '[inert]', '[aria-hidden="true" i]', '[contenteditable]:not([contenteditable="false"])',
  '[role="button"]', '[role="menu"]', '[role="toolbar"]', '[data-code-copy]', '[data-quote-ignore]',
  '.md-code-head', '.md-mermaid', '.sr-only', '.visually-hidden',
].join(',');
export const MARKDOWN_BLOCK = 'p,li,pre,blockquote,td,th,h1,h2,h3,h4,h5,h6,[data-markdown-properties] dt';
const TOO_LONG = 'Select up to 12,000 characters.';

export interface MarkdownSelection {
  start: Node;
  end: Node;
  from: number;
  to: number;
  text: string;
  problem?: string;
}

/** Only read selected, rendered text nodes. Range.toString() can include
 * hidden controls and merges adjacent blocks. Cloning a range also copies
 * attributes (including link destinations) and may reload resources. */
export function selectedMarkdown(root: HTMLElement): MarkdownSelection | null {
  return renderedPassage(root, false);
}

/** Copy preserves code indentation, blank lines and literal whitespace.
 * It never expands folded sections or borrows the underlying file bytes. */
export function renderedCopy(root: HTMLElement) {
  return renderedPassage(root, true)?.text;
}

const MAX_COPY = 512 * 1024;

function renderedPassage(root: HTMLElement, literal: boolean): MarkdownSelection | null {
  if (!root.isConnected || root.closest(MARKDOWN_IGNORED)) return null;
  const doc = root.ownerDocument;
  const selection = doc.getSelection();
  if (!selection || selection.isCollapsed || selection.rangeCount !== 1) return null;
  const range = selection.getRangeAt(0);
  const start = range.startContainer, end = range.endContainer;
  if (!root.contains(start) || !root.contains(end)) return null;
  const from = range.startOffset, to = range.endOffset;
  const bounds = { start, end, from, to };
  const cache = new Map<Element, boolean>();
  function hidden(element: Element) {
    const known = cache.get(element);
    if (known !== undefined) return known;
    const style = doc.defaultView?.getComputedStyle(element);
    const result = element.matches(MARKDOWN_IGNORED) ||
      (literal && element.matches('details:not([open]) > :not(summary)')) ||
      style?.display === 'none' || style?.visibility === 'hidden' ||
      style?.visibility === 'collapse' || style?.opacity === '0' || style?.contentVisibility === 'hidden';
    cache.set(element, result);
    return result;
  }
  for (let ancestor = root.parentElement; ancestor; ancestor = ancestor.parentElement) {
    if (hidden(ancestor)) return null;
  }
  // A walker starts at the common ancestor. Check its parents and both
  // endpoints as well, including selections wholly within one hidden span.
  for (const node of [start, end]) {
    let el: Element | null = node instanceof Element ? node : node.parentElement;
    while (el) {
      if (hidden(el)) return null;
      if (el === root) break;
      el = el.parentElement;
    }
  }

  const common = range.commonAncestorContainer;
  let exhausted = false;
  const walker = doc.createTreeWalker(common, NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT, {
    acceptNode(node) {
      if (exhausted) return NodeFilter.FILTER_REJECT;
      if (!range.intersectsNode(node)) return NodeFilter.FILTER_REJECT;
      if (!(node instanceof Element)) return NodeFilter.FILTER_ACCEPT;
      // Bound style and layout probes for a pathological nested document.
      if (cache.size >= (literal ? 32768 : 8192)) {
        exhausted = true;
        return NodeFilter.FILTER_REJECT;
      }
      if (hidden(node)) return NodeFilter.FILTER_REJECT;
      return node.tagName === 'BR' ? NodeFilter.FILTER_ACCEPT : NodeFilter.FILTER_SKIP;
    },
  });
  let block: Element | null = null;
  let raw = '';
  let node: Node | null = common.nodeType === Node.TEXT_NODE ? common : walker.nextNode();
  while (node) {
    if (node instanceof Element) raw += '\n';
    else {
      const text = literal && node.parentElement?.matches('details:not([open])') ? ''
        : (node.nodeValue ?? '').slice(node === start ? from : 0, node === end ? to : undefined);
      const parent = node.parentElement?.closest(MARKDOWN_BLOCK) ?? null;
      if (text && (parent || text.trim())) {
        if (parent !== block && raw && !raw.endsWith('\n')) {
          const cell = parent?.matches('th,td') && parent.parentElement === block?.parentElement;
          const property = block?.tagName === 'DT' && parent?.parentElement?.previousElementSibling === block;
          raw += cell || property ? '\t' : '\n';
        }
        block = parent;
        raw += text;
      }
    }
    // Leave room for surrogate pairs. No unbounded buffer for a select-all
    // on a large file. Never turn an oversized selection into a partial quote.
    if (raw.length > (literal ? MAX_COPY : 2 * MAX_FILE_CONTEXT_CHARS)) return { ...bounds, text: '', problem: TOO_LONG };
    node = walker.nextNode();
  }
  if (exhausted) return { ...bounds, text: '', problem: 'Select a smaller part of this preview.' };
  if (literal) {
    if (!raw || /[\0\p{Cs}]/u.test(raw) || new TextEncoder().encode(raw).length > MAX_COPY) return null;
    return { ...bounds, text: raw };
  }
  const text = normalizeQuotePassage(raw);
  if (!text.trim()) return null;
  if (Array.from(text).length > MAX_FILE_CONTEXT_CHARS) return { ...bounds, text: '', problem: TOO_LONG };
  return { ...bounds, text };
}

export function sameMarkdownSelection(a: MarkdownSelection | null, b: MarkdownSelection | null) {
  return a === b || !!a && !!b && a.start === b.start && a.from === b.from && a.end === b.end &&
    a.to === b.to && a.text === b.text && a.problem === b.problem;
}

export function markdownQuoteDraft(path: string, selection: MarkdownSelection): QuoteDraft {
  const suffix = ' · Preview';
  const budget = MAX_QUOTE_DETAIL_CHARS - suffix.length;
  const name = Array.from(path);
  const detail = (name.length > budget ? '…' + name.slice(1 - budget).join('') : path) + suffix;
  return { role: 'file', detail, text: selection.text, turnId: '', messageId: null };
}
