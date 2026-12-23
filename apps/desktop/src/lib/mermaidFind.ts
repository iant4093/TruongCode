import type { FileHit } from './fileSearch';
import type { MarkdownIndex } from './markdownFind';

// The renderer already limits Mermaid source to 50,000 characters and 500
// edges. Bound the expanded drawing independently, including generated axes.
const MAX_NODES = 32_768;
const MAX_PARTS = 8192;
const MAX_LABELS = 2048;
const MAX_TEXT = 64 * 1024;
const SVG_NAMESPACE = 'http://www.w3.org/2000/svg';

export interface MermaidSurface {
  root: HTMLDivElement;
  svg: SVGSVGElement;
}

export function renderedDiagram(root: HTMLElement) {
  return root.querySelector<SVGSVGElement>(
    ':scope > figure[data-mermaid-state="ready"] > [data-mermaid-svg] > svg',
  );
}

export function currentDrawing({ root, svg }: MermaidSurface) {
  return root.isConnected && !root.closest('[hidden], [inert]') && renderedDiagram(root) === svg;
}

// Only the document's drawing units can opt into actual size. Never use a
// CSS value or a source-provided string as the width of an app element.
export function naturalDiagramWidth(svg: SVGSVGElement): number | null {
  const box = svg.viewBox?.baseVal;
  if (!box || !Number.isFinite(box.width) || !Number.isFinite(box.height) ||
      box.width < 1 || box.height < 1 || box.width > 32_768 || box.height > 32_768 ||
      box.width * box.height > 32 * 1024 * 1024) return null;
  return Math.ceil(box.width);
}

interface Part {
  node: Text;
  data: string;
  start: number;
  offset: number;
  length: number;
}

function painted(paint: string, opacity: string) {
  return !paint.startsWith('url(') && paint !== 'none' && paint !== 'transparent' &&
    !/^rgba\([^()]*,\s*0(?:\.0+)?\)$/.test(paint) &&
    !/\/\s*0(?:\.0+)?%?\s*\)$/.test(paint) && !(Number.parseFloat(opacity) <= 0);
}

// SVG text has no innerText. Check each branch (including opacity on the
// containing group) and its measured glyphs. A label outside the scrollport
// is still a valid destination, but text outside the drawing is not.
function visibleText(element: Element, svg: SVGSVGElement, allowed: WeakMap<Element, boolean>) {
  const win = element.ownerDocument.defaultView;
  if (!win) return false;
  for (let node: Element | null = element, depth = 0; node; node = node.parentElement) {
    if (++depth > 64) return false;
    if (!allowed.has(node)) {
      const style = win.getComputedStyle(node);
      allowed.set(node, node.namespaceURI === SVG_NAMESPACE &&
        /^(?:svg|g|a|text|tspan|textPath)$/.test(node.localName) &&
        !node.matches('[hidden], [inert], [aria-hidden="true" i], .sr-only, .visually-hidden') &&
        style.display !== 'none' && style.visibility !== 'hidden' && style.visibility !== 'collapse' &&
        style.contentVisibility !== 'hidden' && style.opacity !== '0' && style.fontSize !== '0px' &&
        (!style.clipPath || style.clipPath === 'none') && (!style.maskImage || style.maskImage === 'none') &&
        (!style.filter || style.filter === 'none'));
    }
    if (!allowed.get(node)) return false;
    if (node === svg) {
      const style = win.getComputedStyle(element);
      return painted(style.fill, style.fillOpacity) ||
        (Number.parseFloat(style.strokeWidth) > 0 && painted(style.stroke, style.strokeOpacity));
    }
  }
  return false;
}

function at(parts: Part[], offset: number) {
  let low = 0;
  let high = parts.length;
  while (low < high) {
    const mid = (low + high) >>> 1;
    if (parts[mid].start <= offset) low = mid + 1;
    else high = mid;
  }
  return parts[low - 1];
}

/** Index the mounted, sanitized SVG only. Each text element owns a label.
 * Mermaid can wrap words into adjacent rows without a literal space. Keep
 * those breaks searchable without joining separate nodes in the diagram. */
export function indexMermaid(surface: MermaidSurface): MarkdownIndex {
  const { root, svg } = surface;
  const doc = root.ownerDocument;
  const bounds = svg.getBoundingClientRect();
  if (!currentDrawing(surface) || !(bounds.width > 0 && bounds.height > 0)) {
    return { root, lines: [], partial: false, range: () => null };
  }
  const lines: string[] = [];
  const labels: Part[][] = [];
  const allowed = new WeakMap<Element, boolean>();
  const seen = new Set<string>();
  let partial = false;
  let budget = MAX_TEXT;
  let visited = 0;
  let chunks = 0;
  let parts: Part[] = [];
  let text = '';
  let label: Element | null = null;
  let row: Element | null = null;
  let gap: Part | null = null;
  function flush() {
    if (text && label) {
      const box = label.getBoundingClientRect();
      const key = [box.x, box.y, box.width, box.height, text].join('\n');
      if (!seen.has(key)) {
        seen.add(key);
        labels.push(parts);
        lines.push(text);
      }
    }
    parts = [];
    text = '';
    gap = null;
    row = null;
  }

  const walker = doc.createTreeWalker(svg);
  const probe = doc.createRange();
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    if (++visited > MAX_NODES) { partial = true; break; }
    if (!(node instanceof Text) || !node.length) continue;
    const parent = node.parentElement;
    if (!parent || !/^(?:text|tspan|textPath)$/.test(parent.localName)) continue;
    if (++chunks > MAX_PARTS) { partial = true; break; }
    const owner = parent.closest('text');
    if (owner !== label) { flush(); label = owner; }
    if (lines.length >= MAX_LABELS) { partial = true; break; }
    if (!owner || !visibleText(parent, svg, allowed)) { flush(); continue; }
    if ((budget -= node.length) < 0) { partial = true; break; }
    const data = node.data;
    if (!data.trim()) {
      gap = { node, data, start: text.length, offset: 0, length: 1 };
      continue;
    }
    probe.selectNodeContents(node);
    let rect = probe.getBoundingClientRect?.();
    // At a very small Fit scale Chromium rounds a text range's height to
    // zero while the individual SVG span still has subpixel geometry.
    if (rect?.width && !rect.height) {
      const glyph = parent.getBoundingClientRect();
      if (glyph.height < 1) rect = glyph;
    }
    if (!rect || !(rect.width > 0 && rect.height > 0 && rect.right > bounds.left && rect.left < bounds.right &&
        rect.bottom > bounds.top && rect.top < bounds.bottom)) { flush(); continue; }

    const current = parent.closest('tspan.text-outer-tspan, tspan[x]');
    let wrap = current && current !== row;
    row = current;
    let offset = 0;
    for (const word of data.matchAll(/\S+/g)) {
      if (text && (gap || word.index > offset || wrap)) {
        // A real space has its own glyph. For a soft wrap with no space
        // in the SVG, map the break to the start of the next word.
        parts.push(gap ?? { node, data, start: text.length, offset, length: 1 });
        text += ' ';
      }
      parts.push({ node, data, start: text.length, offset: word.index, length: word[0].length });
      offset = word.index + word[0].length;
      text += word[0];
      gap = null;
      wrap = false;
    }
    if (offset < data.length) gap = { node, data, start: text.length, offset, length: 1 };
  }
  flush();

  return {
    root, lines, partial,
    range(hit: FileHit) {
      const spans = labels[hit.line - 1];
      if (!spans || hit.start < 0 || hit.end <= hit.start || hit.end > lines[hit.line - 1].length ||
          !root.isConnected || !root.contains(svg)) return null;
      const first = at(spans, hit.start);
      const last = at(spans, hit.end - 1);
      if (!first || !last || first.node.data !== first.data || last.node.data !== last.data ||
          !svg.contains(first.node) || !svg.contains(last.node)) return null;
      const range = doc.createRange();
      range.setStart(first.node, first.offset + Math.min(first.length, hit.start - first.start));
      range.setEnd(last.node, last.offset + Math.min(last.length, hit.end - last.start));
      return range;
    },
  };
}
