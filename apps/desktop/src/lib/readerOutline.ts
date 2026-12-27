import { focusReaderHeading } from './markdownHeadings';
import type { MarkdownFindPosition } from './markdownFindLayout';
import { MARKDOWN_BLOCK, MARKDOWN_IGNORED } from './markdownQuote';

const HEADINGS = 'h1,h2,h3,h4,h5,h6';
const SKIP = MARKDOWN_IGNORED + ',[data-md-mermaid],pre,code';
const MAX_HEADINGS = 1024;
const MAX_LABEL = 320;
const MAX_VISITS = 65_536;

export interface ReaderHeading {
  element: HTMLElement;
  number: number;
  level: number;
  label: string;
}

function labelOf(element: HTMLElement) {
  // textContent on the whole heading could include copy actions, rendered
  // formula controls or a hidden link destination. Never index attributes.
  const walk = element.ownerDocument.createTreeWalker(element, NodeFilter.SHOW_TEXT);
  let text = '';
  for (let node = walk.nextNode(); node; node = walk.nextNode()) {
    if (node.parentElement?.closest(MARKDOWN_IGNORED)) continue;
    text += (node.nodeValue ?? '').slice(0, MAX_LABEL + 1);
    if (text.length > MAX_LABEL) break;
  }
  const label = text.trim().replace(/\s+/g, ' ');
  return label.length <= MAX_LABEL ? label : label.slice(0, MAX_LABEL).replace(/[\ud800-\udbff]$/, '') + '…';
}

/** Only this committed, inert reader, never the underlying HTML, Markdown
 * syntax, a workspace search, or a sandboxed frame's document. */
export function readerHeadings(root: HTMLElement) {
  const rows: ReaderHeading[] = [];
  if (!root.isConnected || !root.matches('[data-markdown-preview],[data-html-reader]') ||
      root.closest(MARKDOWN_IGNORED)) return { rows, truncated: false };
  const walker = root.ownerDocument.createTreeWalker(root, NodeFilter.SHOW_ELEMENT);
  let visits = 0;
  for (let el = walker.nextNode(); el; el = walker.nextNode()) {
    if (++visits > MAX_VISITS) return { rows, truncated: true };
    if (!(el instanceof HTMLElement) || !el.matches(HEADINGS) || el.closest(SKIP)) continue;
    if (rows.length === MAX_HEADINGS) return { rows, truncated: true };
    const label = labelOf(el);
    if (label) rows.push({ element: el, number: rows.length + 1, level: Number(el.tagName[1]), label });
  }
  return { rows, truncated: false };
}

export function sameReaderHeading(previous: ReaderHeading | undefined, current: ReaderHeading) {
  return previous?.element === current.element && previous.number === current.number &&
    previous.level === current.level && previous.label === current.label;
}

export function jumpToReaderHeading(root: HTMLElement, row: ReaderHeading): boolean {
  // A key or click can land before a queued MutationObserver refresh, even
  // when the element still exists and only an earlier heading has moved.
  return root.contains(row.element) && sameReaderHeading(readerHeadings(root).rows[row.number - 1], row) &&
    focusReaderHeading(root, row.element);
}

function caretAt(doc: Document, x: number, y: number) {
  const caret = doc.caretPositionFromPoint?.(x, y);
  if (caret) {
    const range = doc.createRange();
    range.setStart(caret.offsetNode, caret.offset);
    return range;
  }
  // Older WebKit exposes only this version.
  const webkit = doc as Document & { caretRangeFromPoint?: (x: number, y: number) => Range | null };
  return webkit.caretRangeFromPoint?.(x, y);
}

// A full-width paragraph can quadruple in height on return to the column.
// Keep the actual match visible, unless the user already scrolled past it.
function visibleHit(root: HTMLElement, bounds: DOMRect, match?: MarkdownFindPosition | null) {
  if (match?.index.root.parentElement !== root) return;
  const hit = match.hits.at(match.current);
  const range = hit && match.index.range(hit);
  const rect = range?.getBoundingClientRect?.();
  if (range && rect?.height && rect.bottom > bounds.top && rect.top < bounds.bottom &&
      rect.right > bounds.left && rect.left < bounds.right && root.contains(range.commonAncestorContainer)) return range;
}

/** Retain a real line near the top, including inside long paragraphs.
 * A private DOM range never changes the user's selection or scrolls a parent. */
export function rememberReadingPoint(root: HTMLElement, match?: MarkdownFindPosition | null) {
  const viewport = root.parentElement;
  if (!root.isConnected || !viewport?.classList.contains('file-preview-scroll')) return;
  const bounds = viewport.getBoundingClientRect();
  const article = root.getBoundingClientRect();
  const x = article.left + Math.min(article.width * 0.25, 96);
  const y = bounds.top + Math.min(bounds.height * 0.3, 60);
  const atStart = viewport.scrollTop <= 1;
  const atEnd = viewport.scrollTop >= viewport.scrollHeight - viewport.clientHeight - 1;
  const ratio = viewport.scrollTop / Math.max(1, viewport.scrollHeight - viewport.clientHeight);
  const active = visibleHit(root, bounds, match);
  const range = active ?? caretAt(root.ownerDocument, x, y);
  const block = root.ownerDocument.elementFromPoint?.(x, y)?.closest(MARKDOWN_BLOCK + ',table');
  const node = range?.startContainer;
  const text = range && node instanceof Text && root.contains(node) &&
    !node.parentElement?.closest(MARKDOWN_IGNORED) && range.getBoundingClientRect().height ? range : null;
  const point = active ?? text ?? (block && root.contains(block) ? block : null);
  const target = active || text ? node : block;
  const inset = point && point.getBoundingClientRect().top - bounds.top;
  return () => {
    if (!root.isConnected || root.parentElement !== viewport || root.closest('[inert],[hidden]') ||
        (active && !root.contains(target ?? null))) return;
    if (!active && atStart) viewport.scrollTop = 0;
    else if (!active && atEnd) viewport.scrollTop = Math.max(0, viewport.scrollHeight - viewport.clientHeight);
    else if (point && inset !== null && root.contains(target ?? null)) {
      const next = viewport.getBoundingClientRect();
      const zoom = viewport.currentCSSZoom || (viewport.offsetWidth && next.width / viewport.offsetWidth) || 1;
      const rect = point.getBoundingClientRect();
      const offset = active ? Math.max(0, Math.min(inset, next.height - rect.height)) : inset;
      viewport.scrollTop += (rect.top - next.top - offset) / zoom;
    } else viewport.scrollTop = ratio * Math.max(0, viewport.scrollHeight - viewport.clientHeight);
  };
}
