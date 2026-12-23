import { useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent } from 'react';
import { Maximize2, Minimize2 } from 'lucide-react';
import type { WorkspaceFileContent } from '../contract';
import { currentDrawing, naturalDiagramWidth, renderedDiagram, type MermaidSurface } from '../lib/mermaidFind';
import { markdownRects, type MarkdownFindPosition } from '../lib/markdownFindLayout';
import type { FindOverlayRect } from '../lib/findDom';
import { MermaidDiagram } from './MermaidDiagram';

// Observe only the standalone figure. Theme changes and retries can replace
// that SVG without changing the file or the parent viewer. Search and sizing
// never touch the renderer or mutate the sanitized drawing.
export function useMermaidSurface(file: WorkspaceFileContent | null) {
  const root = useRef<HTMLDivElement>(null);
  const [mounted, setMounted] = useState<{ file: WorkspaceFileContent; drawing: MermaidSurface } | null>(null);
  useLayoutEffect(() => {
    const host = root.current;
    if (!file || !host) {
      setMounted(null);
      return;
    }
    const read = () => {
      const svg = renderedDiagram(host);
      setMounted(svg ? { file, drawing: { root: host, svg } } : null);
    };
    read();
    const observer = new MutationObserver(read);
    observer.observe(host, { childList: true, subtree: true, characterData: true, attributes: true });
    return () => observer.disconnect();
  }, [file]);
  return { root, drawing: mounted?.file === file ? mounted.drawing : null };
}

function DiagramHighlights({ find, actual, ready }: {
  find: MarkdownFindPosition;
  actual: boolean;
  ready: () => boolean;
}) {
  const [rects, setRects] = useState<FindOverlayRect[]>([]);
  const live = useRef(ready);
  live.current = ready;
  useLayoutEffect(() => {
    const surface = find.index.root;
    const viewport = surface.parentElement?.parentElement;
    const match = find.hits.at(find.current);
    if (!viewport || !match) return;
    function draw() {
      if (!viewport || !match || !live.current() || !surface.isConnected) {
        setRects([]);
        return;
      }
      // The shared overlay reveals vertically. At actual size the diagram
      // itself is wider than the pane, so reveal its horizontal axis first.
      const active = find.index.range(match);
      const first = active?.getClientRects?.()[0];
      if (first && viewport.scrollWidth > viewport.clientWidth) {
        const bounds = viewport.getBoundingClientRect();
        const scale = viewport.currentCSSZoom || (viewport.offsetWidth && bounds.width / viewport.offsetWidth) || 1;
        if (first.left < bounds.left + 6 || first.right > bounds.right - 6) {
          viewport.scrollLeft += (first.left - bounds.left - Math.max(6, (bounds.width - first.width) / 2)) / scale;
        }
      }
      const marks = markdownRects(find, true);
      if (active && first?.width && !first.height && !marks.some((mark) => mark.index === find.current)) {
        // Keep the selected glyph visible at Fit even when a native Range
        // has rounded its height to zero (see indexMermaid). Actual size
        // will measure the original range again at full precision.
        const box = active.startContainer.parentElement?.getBoundingClientRect();
        const origin = surface.parentElement?.getBoundingClientRect();
        const scale = surface.currentCSSZoom || (surface.offsetWidth && origin && origin.width / surface.offsetWidth) || 1;
        if (box && origin && box.height > 0 && box.height < 1) {
          marks.unshift({ index: find.current, left: (first.left - origin.left) / scale,
            top: (box.top - origin.top) / scale, width: first.width / scale, height: box.height / scale });
        }
      }
      setRects(marks);
    }
    draw();
    // A label can move on resize. Scroll alone never moves the overlay
    // relative to the figure and must not snap a manual pan back to a hit.
    const observer = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(draw);
    observer?.observe(viewport);
    observer?.observe(surface);
    return () => observer?.disconnect();
  }, [find, actual]);
  return <div className="file-find-highlights" aria-hidden="true">
    {rects.map(({ index, left, top, width, height }, i) => (
      <span key={i} className={'find-match' + (find.current === index ? ' is-current' : '')}
        data-file-match={index} style={{ left, top, width, height }} />
    ))}
  </div>;
}

export function MermaidPreview({ stage, code, label, find, ready, enabled }: {
  stage: ReturnType<typeof useMermaidSurface>;
  code: string;
  label: string;
  find: MarkdownFindPosition | null;
  ready: () => boolean;
  enabled: boolean;
}) {
  const { root, drawing } = stage;
  const viewport = useRef<HTMLDivElement>(null);
  const [actual, setActual] = useState(false);
  const [fits, setFits] = useState(true);
  const width = drawing ? naturalDiagramWidth(drawing.svg) : null;
  const chart = useMemo(() => <MermaidDiagram code={code} label={label} />, [code, label]);

  useLayoutEffect(() => {
    setActual(false);
    const pane = viewport.current;
    if (!drawing || !pane || !width) return;
    // 16 px padding and 1 px border on both sides of the figure.
    const measure = () => {
      const style = getComputedStyle(pane);
      const available = pane.clientWidth - (parseFloat(style.paddingLeft) || 0) - (parseFloat(style.paddingRight) || 0);
      setFits(width + 34 <= Math.min(1080, available));
    };
    measure();
    const observer = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(measure);
    observer?.observe(pane);
    return () => observer?.disconnect();
  }, [drawing, width]);

  function pan(event: KeyboardEvent<HTMLDivElement>) {
    if (event.target !== event.currentTarget || event.defaultPrevented || event.nativeEvent.isComposing ||
        event.shiftKey || event.metaKey || event.altKey || event.ctrlKey || !enabled || !ready()) return;
    const x = event.key === 'ArrowLeft' ? -1 : event.key === 'ArrowRight' ? 1 : 0;
    const y = event.key === 'ArrowUp' ? -1 : event.key === 'ArrowDown' ? 1 : 0;
    if (!x && !y) return;
    event.preventDefault();
    event.stopPropagation();
    if (x) event.currentTarget.scrollLeft += x * 56;
    if (y) event.currentTarget.scrollTop += y * 56;
  }
  return <>
    {drawing && !!width && (!fits || actual) && (
      <div className="mermaid-view-tools">
        {/* WebKit can skip buttons without an explicit tab stop. */}
        <button type="button" className="button button-quiet" disabled={!enabled} tabIndex={enabled ? 0 : undefined}
          data-diagram-size={actual ? 'actual' : 'fit'}
          onClick={() => {
            if (currentDrawing(drawing) && ready()) setActual(!actual);
          }}>
          {actual ? <Minimize2 size={13} aria-hidden /> : <Maximize2 size={13} aria-hidden />}
          {actual ? 'Fit to width' : 'Actual size'}
        </button>
      </div>
    )}
    <div ref={viewport} className="file-preview-scroll file-preview-mermaid-scroll"
      tabIndex={enabled ? 0 : undefined} role="region" aria-label="Diagram" onKeyDown={pan}>
      <div className="file-preview-mermaid" data-mermaid-preview
        style={actual && width ? { width: width + 34, maxWidth: 'none' } : undefined}>
        <div ref={root} data-mermaid-surface>{chart}</div>
        {find && <DiagramHighlights find={find} actual={actual} ready={ready} />}
      </div>
    </div>
  </>;
}
