// T17 DOM scanner for in-session find. Non-destructive: it never wraps or
// mutates transcript DOM (React owns it); instead it measures Range rectangles
// for every occurrence and returns overlay coordinates in the transcript
// scroller's content space. Matching covers every visible text node inside the
// rendered transcript (user/assistant text, markdown, code blocks, tool
// names/targets/output), skipping buttons (Copy), aria-hidden icons and
// scripts/styles.

import { findMatches } from './find';

export interface FindOverlayRect {
  left: number;
  top: number;
  width: number;
  height: number;
  /** Zero-based match ordinal (a match may span several line rects). */
  index: number;
}

export interface TranscriptFindScan {
  total: number;
  rects: FindOverlayRect[];
}

const SKIP_SELECTOR = 'button, script, style, [aria-hidden="true"], .find-overlay';

function shouldSkip(node: Node, root: HTMLElement): boolean {
  let element = node.parentElement;
  while (element && element !== root) {
    if (element.matches(SKIP_SELECTOR)) return true;
    element = element.parentElement;
  }
  return false;
}

/**
 * Scan `contentRoot` (the rendered transcript content) for `query` and return
 * match count + overlay rectangles positioned in `scroller`'s scroll-content
 * coordinate space (CSS pixels, compensating for UI zoom).
 */
export function scanTranscriptFind(
  contentRoot: HTMLElement,
  scroller: HTMLElement,
  query: string,
): TranscriptFindScan {
  const needle = query.trim().toLowerCase();
  if (needle.length === 0 || contentRoot.childNodes.length === 0) {
    return { total: 0, rects: [] };
  }
  const scrollerRect = scroller.getBoundingClientRect();
  // CSS `zoom` (Appearance zoom) scales the frame; scroller.scrollTop/Left stay
  // in layout pixels while getBoundingClientRect is visual. Compensate so the
  // overlay lines up at 90/110/120%.
  const scale = scroller.clientWidth > 0 ? scrollerRect.width / scroller.clientWidth : 1;
  const safeScale = scale > 0.1 ? scale : 1;

  const walker = document.createTreeWalker(contentRoot, NodeFilter.SHOW_TEXT);
  const textNodes: Text[] = [];
  let node = walker.nextNode();
  while (node !== null) {
    if (node.nodeValue !== null && node.nodeValue.length > 0 && !shouldSkip(node, contentRoot)) {
      textNodes.push(node as Text);
    }
    node = walker.nextNode();
  }

  const rects: FindOverlayRect[] = [];
  let total = 0;
  for (const textNode of textNodes) {
    const value = textNode.nodeValue ?? '';
    const matches = findMatches(value, needle);
    if (matches.length === 0) continue;
    for (const match of matches) {
      const matchIndex = total;
      total += 1;
      const range = document.createRange();
      range.setStart(textNode, match.start);
      range.setEnd(textNode, match.end);
      for (const rect of Array.from(range.getClientRects())) {
        if (rect.width <= 0.5 || rect.height <= 0.5) continue;
        rects.push({
          left: (rect.left - scrollerRect.left) / safeScale + scroller.scrollLeft,
          top: (rect.top - scrollerRect.top) / safeScale + scroller.scrollTop,
          width: rect.width / safeScale,
          height: rect.height / safeScale,
          index: matchIndex,
        });
      }
      range.detach?.();
    }
  }
  return { total, rects };
}
