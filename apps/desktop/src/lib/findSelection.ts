import type { FindPoint } from './findDom';
import { findResultRange } from './findPosition';
import { clusterAt, graphemes } from './grapheme';
import { MAX_QUOTE_CHARS } from './messageQuotes';

// Only the mounted session Find field registers this action. Opening the
// menu captures a specific result, never a callback to select a later one.
type Prepare = () => (() => void) | undefined;
const actions = new WeakMap<HTMLElement, Prepare>();

export function bindFindSelection(input: HTMLInputElement, prepare: Prepare) {
  actions.set(input, prepare);
  return () => { if (actions.get(input) === prepare) actions.delete(input); };
}

export function prepareFindSelection(field: HTMLElement) {
  const prepare = actions.get(field);
  const select = prepare?.();
  if (select) return () => { if (actions.get(field) === prepare) select(); };
}

const excluded = '[hidden], [inert], [aria-hidden="true"], .is-folded, .sr-only, details:not([open]), ' +
  '[data-quote-ignore], button, textarea, select, input, [contenteditable], [data-md-mermaid]';

function displayed(node: Element) {
  return !node.closest(excluded) &&
    node.checkVisibility?.({ checkOpacity: true, checkVisibilityCSS: true }) !== false;
}

/** Check grapheme boundaries across adjacent highlighting/formatting spans.
 * Only inspect one bounded block, and retain just the selected fragments. */
function passage(body: HTMLElement, range: Range) {
  const block = range.startContainer.parentElement?.closest(
    'p, pre, li, h1, h2, h3, h4, h5, h6, th, td, .md-body, .turn-bubble-text',
  );
  if (!block || !body.contains(block) || !block.contains(range.endContainer)) return;
  const walker = body.ownerDocument.createTreeWalker(block, NodeFilter.SHOW_TEXT);
  const nodes: Node[] = [];
  let from = -1, to = -1, count = 0, text = '';
  for (let part = walker.nextNode(); part; part = walker.nextNode()) {
    const chunk = part as Text;
    if (++count > 512 || text.length + chunk.length > 65_536) return;
    if (part === range.startContainer) from = text.length + range.startOffset;
    if (from >= 0 && to < 0) {
      if (!part.parentElement || !displayed(part.parentElement)) return;
      nodes.push(part);
    }
    if (part === range.endContainer) to = text.length + range.endOffset;
    text += chunk.data;
  }
  if (from < 0 || to <= from || to - from > MAX_QUOTE_CHARS * 2) return;
  const raw = text.slice(from, to);
  if (!raw.trim() || Array.from(raw).length > MAX_QUOTE_CHARS || /[\uD800-\uDFFF]/u.test(raw)) return;
  const parts = graphemes?.segment(text);
  if (clusterAt(parts, text, from)?.index !== from ||
      (to < text.length && clusterAt(parts, text, to)?.index !== to)) return;
  return { nodes, raw };
}

function inside(box: DOMRect, port: DOMRect, tolerance = 0.5) {
  return box.left >= port.left - tolerance && box.top >= port.top - tolerance &&
    box.right <= port.right + tolerance && box.bottom <= port.bottom + tolerance;
}

/** Unlike navigation, selecting text requires every fragment to have
 * actually been painted, including horizontally clipped code and tables. */
export function findSelection(scroller: HTMLElement, start: FindPoint | undefined, end: FindPoint | undefined, index: number) {
  const hit = findResultRange(scroller, start, end);
  if (!hit || !hit.sameRange() || !start || !end) return;
  const { section, range, turnId, prompt } = hit;
  const selector = prompt ? '.turn-bubble > .turn-bubble-text' : '.turn-feed > .md-body';
  const body = start.node.parentElement?.closest<HTMLElement>(selector);
  const owner = body?.parentElement;
  const id = body?.dataset.findMessageId;
  if (!body || !owner || !id) return;
  const doc = scroller.ownerDocument;
  if (typeof doc.elementsFromPoint !== 'function') return;
  const marks = () => scroller.querySelectorAll<HTMLElement>(
    ':scope > [data-find-overlay] > [data-find-current="true"]',
  );
  const original = marks();
  const source = passage(body, range);
  if (!source) return;
  const valid = (open: boolean) => {
    if (!hit.current() || !hit.sameRange() || !section.contains(owner) || body.parentElement !== owner ||
        body.dataset.findMessageId !== id || owner.dataset.quoteMessageId !== id ||
        owner.dataset.quoteRole !== (prompt ? 'user' : 'assistant') ||
        start.node.parentElement?.closest(selector) !== body || end.node.parentElement?.closest(selector) !== body) return false;
    const live = passage(body, range);
    if (!live || live.raw !== source.raw || live.nodes.length !== source.nodes.length ||
        live.nodes.some((node, i) => node !== source.nodes[i])) return false;
    const rects = range.getClientRects?.();
    if (!rects?.length || rects.length > 24) return false;
    const boxes = Array.from(rects).filter(box => box.width > 0.5 && box.height > 0.5);
    const paint = marks();
    if (!boxes.length || (open && paint.length !== boxes.length)) return false;
    if (!open && scroller.querySelector(':scope > [data-find-overlay]')) return false;
    const viewport = scroller.getBoundingClientRect();
    const bar = scroller.previousElementSibling;
    const header = bar?.matches('.find-bar') ? bar.getBoundingClientRect() : null;
    const clip = start.node.parentElement?.closest('.md-body table, .md-body pre')?.getBoundingClientRect();
    return boxes.every((box, i) => {
      if (!inside(box, viewport) || (clip && !inside(box, clip)) ||
          (header && box.left < header.right && box.right > header.left &&
            box.top < header.bottom && box.bottom > header.top)) return false;
      if (open) {
        const mark = paint[i];
        if (!mark || mark !== original[i] || mark.dataset.findMatch !== String(index) ||
            !mark.matches('.find-match.is-current') || mark.closest('[hidden], [inert]') ||
            mark.checkVisibility?.({ checkOpacity: true, checkVisibilityCSS: true }) === false) return false;
        const painted = mark.getBoundingClientRect();
        // WebKit can round the overlay's scroll origin separately at UI
        // zoom. Allow one pixel for paint only, never for the clip check.
        if (!inside(box, painted, 1) || !inside(painted, box, 1)) return false;
      }
      // The triggering edit menu can still be mounted during activation.
      const line = box.top + box.height / 2;
      const inset = Math.min(1, box.width / 2);
      return [box.left + inset, box.left + box.width / 2, box.right - inset].every(x => {
        const top = doc.elementsFromPoint(x, line).find(el => !open || !el.closest('#edit-context-menu'));
        return !!top && body.contains(top);
      });
    });
  };
  if (!valid(true)) return;
  return {
    turnId, prompt, id,
    painted: () => valid(true),
    select(current: () => boolean) {
      if (!current()) return;
      if (!valid(false)) {
        // A revealed prompt may fold back to its preview. Keep the reader
        // in the same transcript without selecting the replacement text.
        if (prompt && hit.current() && doc.activeElement === doc.body &&
            section.querySelector('.turn-bubble-text.is-folded')) scroller.focus({ preventScroll: true });
        return;
      }
      scroller.focus({ preventScroll: true });
      // Focusing can synchronously change the active owner or target.
      const selection = doc.getSelection();
      if (!selection || doc.activeElement !== scroller || !current() || !valid(false)) return;
      selection.setBaseAndExtent(start.node, start.offset, end.node, end.offset);
      if (selection.toString() !== source.raw) selection.removeAllRanges();
    },
  };
}
