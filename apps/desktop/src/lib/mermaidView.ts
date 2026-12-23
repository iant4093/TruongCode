import { naturalDiagramWidth } from './mermaidFind';

export interface DiagramSize {
  width: number;
  height: number;
}

export function diagramSize(svg: SVGSVGElement | null): DiagramSize | null {
  if (!svg || naturalDiagramWidth(svg) === null) return null;
  const { width, height } = svg.viewBox.baseVal;
  return { width, height };
}

/** Preserve the renderer's dimension and area bounds at every magnification.
 * Fit can shrink a very large graph below the ordinary zoom-out limit. */
export function diagramScales(size: DiagramSize, viewport: DiagramSize) {
  const maximum = Math.min(8, 32_768 / size.width, 32_768 / size.height,
    Math.sqrt((32 * 1024 * 1024) / (size.width * size.height)));
  const fit = Math.min(1, Math.max(1, viewport.width - 2) / size.width,
    Math.max(1, viewport.height - 2) / size.height);
  return { minimum: Math.min(0.2, fit), fit, maximum };
}

/** Keep the point under the cursor or at the viewport centre fixed across
 * a zoom, including when the old diagram was centred on just one axis. */
export function diagramPan(offset: number, viewport: number, point: number, before: number, after: number) {
  const fraction = (point + offset - Math.max(0, (viewport - before) / 2)) / before;
  return Math.min(Math.max(0, after - viewport), Math.max(0, fraction * after - point));
}

// The file viewer handles keys in window capture, before React can stop them.
// Only defer to a portal that belongs to that exact viewer and current target.
const origins = new WeakMap<Element, HTMLElement>();
export function registerDiagram(dialog: HTMLElement, origin: HTMLElement) {
  origins.set(dialog, origin);
  return () => { origins.delete(dialog); };
}

export function ownsDiagramKey(panel: HTMLElement | null, event: KeyboardEvent) {
  if (!panel?.isConnected || !(event.target instanceof Element)) return false;
  const dialog = event.target.closest('[data-mermaid-lightbox]');
  if (!dialog?.isConnected) return false;
  const origin = origins.get(dialog);
  return !!origin && panel.contains(origin);
}
