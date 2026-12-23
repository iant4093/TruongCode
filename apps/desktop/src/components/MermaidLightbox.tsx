import { useLayoutEffect, useRef, useState, type KeyboardEvent, type ReactNode, type RefObject } from 'react';
import { createPortal } from 'react-dom';
import { Expand, Minus, Plus, X } from 'lucide-react';
import { diagramPan, diagramScales, diagramSize, registerDiagram, type DiagramSize } from '../lib/mermaidView';

interface Drawing {
  svg: SVGSVGElement;
  origin: HTMLButtonElement;
  size: DiagramSize;
}

function current({ origin, svg }: Drawing) {
  return origin.isConnected && svg.isConnected &&
    !origin.closest('[inert],[hidden],[aria-hidden="true"],details:not([open])') &&
    origin.closest('[data-md-mermaid]')?.querySelector('[data-mermaid-svg] > svg') === svg;
}

// Focusing a button in WebKit clears a read-only text selection. Carry
// only the exact live Markdown range through this synchronous focus call.
function focusItem(drawing: Drawing, item: HTMLElement | undefined) {
  if (!item || !current(drawing)) return;
  const root = drawing.origin.closest('.md-body');
  const selection = document.getSelection();
  if (!root || !selection || selection.isCollapsed || selection.rangeCount !== 1) {
    item.focus({ preventScroll: true });
    return;
  }
  const { anchorNode, anchorOffset, focusNode, focusOffset } = selection;
  item.focus({ preventScroll: true });
  const reset = !selection.rangeCount ||
    (selection.isCollapsed && selection.anchorNode === item && selection.anchorOffset === 0);
  if (reset && item === document.activeElement && current(drawing) &&
      root.contains(drawing.origin) && anchorNode && focusNode &&
      root.contains(anchorNode) && root.contains(focusNode)) {
    selection.setBaseAndExtent(anchorNode, anchorOffset, focusNode, focusOffset);
  }
}

export function MermaidLightbox({ canvas, children }: {
  canvas: RefObject<HTMLDivElement | null>;
  children: ReactNode;
}) {
  const [available, setAvailable] = useState(false);
  const [drawing, setDrawing] = useState<Drawing | null>(null);
  useLayoutEffect(() => {
    const svg = canvas.current?.querySelector('svg') ?? null;
    setAvailable(!!diagramSize(svg));
    if (drawing && svg !== drawing.svg) setDrawing(null);
  }, [canvas, drawing, children]);

  function open(origin: HTMLButtonElement) {
    const svg = canvas.current?.querySelector('svg') ?? null;
    const size = diagramSize(svg);
    if (!size || !svg || drawing || document.querySelector('[data-mermaid-lightbox]')) return;
    const next = { svg, size, origin };
    if (current(next) && ![...document.querySelectorAll('[aria-modal="true"]')].some(
      element => !element.contains(origin) && !element.closest('[inert],[hidden]'),
    )) setDrawing(next);
  }

  if (!available) return null;
  return (
    <>
      <button type="button" className="button button-quiet mermaid-expand" tabIndex={0}
        aria-label="Expand diagram" title="Expand diagram" aria-haspopup="dialog"
        onMouseDown={event => event.preventDefault()}
        onClick={event => { event.stopPropagation(); open(event.currentTarget); }}>
        <Expand size={15} aria-hidden="true" />
      </button>
      {drawing && createPortal(
        <DiagramDialog drawing={drawing} dismiss={setDrawing}>{children}</DiagramDialog>,
        document.body,
      )}
    </>
  );
}

function DiagramDialog({ drawing, children, dismiss }: {
  drawing: Drawing;
  children: ReactNode;
  dismiss: (value: null) => void;
}) {
  const { origin, size } = drawing;
  const panel = useRef<HTMLDivElement>(null);
  const view = useRef<HTMLDivElement>(null);
  const drag = useRef<{ id: number; x: number; y: number } | null>(null);
  const scrim = useRef(false);
  const pending = useRef<{ left: number; top: number } | null>(null);
  const [viewport, setViewport] = useState(size);
  const [level, setLevel] = useState<number | 'fit'>(1);
  const { fit, maximum, minimum } = diagramScales(size, viewport);
  const scale = level === 'fit' ? fit : level;

  useLayoutEffect(() => {
    const dialog = panel.current!, stage = view.current!;
    const unregister = registerDiagram(dialog, origin);
    const resize = () => {
      if (stage.clientWidth && stage.clientHeight) {
        setViewport({ width: stage.clientWidth, height: stage.clientHeight });
      }
    };
    const observer = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(resize);
    observer?.observe(stage);
    resize();
    function check() {
      if (!current(drawing)) dismiss(null);
    }
    const visibility = new MutationObserver(check);
    for (let parent: HTMLElement | null = origin; parent; parent = parent.parentElement) {
      visibility.observe(parent, { attributes: true, attributeFilter: ['hidden', 'inert', 'aria-hidden', 'open'] });
    }
    // The source may be recycled by the virtualized transcript. Never send
    // focus back to a different message, a suspended viewer or a new modal.
    if (drawing.svg.parentElement) visibility.observe(drawing.svg.parentElement, { childList: true });
    const leave = (event: FocusEvent) => {
      if (event.target instanceof Element && !dialog.contains(event.target)) dismiss(null);
    };
    document.addEventListener('focusin', leave);
    if (current(drawing)) focusItem(drawing, stage);
    else dismiss(null);
    return () => {
      document.removeEventListener('focusin', leave);
      unregister();
      observer?.disconnect();
      visibility.disconnect();
    };
  }, [drawing, dismiss, origin]);

  function close() {
    const focused = document.activeElement;
    dismiss(null);
    if ((panel.current?.contains(focused) || focused === document.body) && current(drawing)) {
      focusItem(drawing, origin);
    }
  }

  function zoom(value: number | 'fit', clientX?: number, clientY?: number) {
    const stage = view.current!;
    const next = value === 'fit' ? fit : Math.max(minimum, Math.min(maximum, value));
    if (scale !== next) {
      const bounds = stage.getBoundingClientRect();
      const x = clientX == null ? stage.clientWidth / 2 : (clientX - bounds.left) * stage.offsetWidth / bounds.width;
      const y = clientY == null ? stage.clientHeight / 2 : (clientY - bounds.top) * stage.offsetHeight / bounds.height;
      pending.current = {
        left: diagramPan(stage.scrollLeft, stage.clientWidth, x, size.width * scale, size.width * next),
        top: diagramPan(stage.scrollTop, stage.clientHeight, y, size.height * scale, size.height * next),
      };
    }
    setLevel(value === 'fit' ? value : next);
  }

  useLayoutEffect(() => {
    const position = pending.current;
    pending.current = null;
    if (position && view.current) {
      view.current.scrollLeft = position.left;
      view.current.scrollTop = position.top;
    }
  }, [scale]);

  useLayoutEffect(() => {
    const stage = view.current!;
    function wheel(event: WheelEvent) {
      if (!event.ctrlKey && !event.metaKey) return;
      event.preventDefault();
      event.stopPropagation();
      if (event.deltaY) zoom(scale * (event.deltaY < 0 ? 1.2 : 1 / 1.2), event.clientX, event.clientY);
    }
    stage.addEventListener('wheel', wheel, { passive: false });
    return () => stage.removeEventListener('wheel', wheel);
  });

  function keyboard(event: KeyboardEvent<HTMLDivElement>) {
    event.stopPropagation();
    if (event.defaultPrevented || event.nativeEvent.isComposing || event.keyCode === 229) return;
    const stage = view.current!;
    const key = event.key;
    if (key === 'Tab') {
      const items = [...panel.current!.querySelectorAll<HTMLElement>('button:not(:disabled),[tabindex="0"]')];
      const index = items.findIndex(item => item === document.activeElement);
      focusItem(drawing, items[(index + (event.shiftKey ? -1 : 1) + items.length) % items.length]);
    } else if (key === 'Escape') {
      if (!event.repeat) close();
    } else if (key === '+' || key === '=') zoom(scale * 1.25);
    else if (key === '-') zoom(scale / 1.25);
    else if (key === '0') zoom('fit');
    else if (event.metaKey || event.ctrlKey) {
      if (key.toLowerCase() === 'c') return;
    } else if (event.target !== stage || event.altKey) return;
    else if (key === 'ArrowRight') stage.scrollLeft += 64;
    else if (key === 'ArrowLeft') stage.scrollLeft -= 64;
    else if (key === 'ArrowDown') stage.scrollTop += 64;
    else if (key === 'ArrowUp') stage.scrollTop -= 64;
    else if (key === 'Home' || key === 'End') {
      stage.scrollTop = key === 'Home' ? 0 : stage.scrollHeight;
      stage.scrollLeft = key === 'Home' ? 0 : stage.scrollWidth;
    } else return;
    event.preventDefault();
  }

  return (
    <div ref={panel} className="image-lightbox-backdrop mermaid-lightbox-backdrop"
      data-mermaid-lightbox role="dialog" aria-modal="true" aria-label="Diagram preview"
      onKeyDown={keyboard}
      onMouseDown={event => event.preventDefault()}
      onPointerDown={event => { scrim.current = event.button === 0 && event.currentTarget === event.target; }}
      onClick={event => {
        event.stopPropagation();
        if (scrim.current && event.currentTarget === event.target) close();
        scrim.current = false;
      }}
      onAuxClick={event => event.stopPropagation()}
      onContextMenu={event => { event.preventDefault(); event.stopPropagation(); }}>
      <div className="mermaid-lightbox">
        <div className="mermaid-lightbox-tools">
          <button type="button" className="button button-quiet" aria-label="Zoom out" title="Zoom out (−)"
            aria-disabled={scale <= minimum}
            onClick={() => { if (scale > minimum) zoom(scale / 1.25); }}><Minus size={15} /></button>
          <output aria-label="Diagram zoom">{Math.round(scale * 1000) / 10}%</output>
          <button type="button" className="button button-quiet" aria-label="Zoom in" title="Zoom in (+)"
            aria-disabled={scale >= maximum}
            onClick={() => { if (scale < maximum) zoom(scale * 1.25); }}><Plus size={15} /></button>
          <button type="button" className="button button-quiet" title="Fit diagram (0)"
            onClick={() => zoom('fit')}>Fit</button>
          <button type="button" className="button button-quiet" onClick={() => zoom(1)}>Actual size</button>
          <button type="button" className="button button-quiet" aria-label="Close diagram" title="Close diagram (Esc)"
            onClick={close}><X size={16} /></button>
        </div>
        <div ref={view} className="mermaid-lightbox-view" tabIndex={0} role="region"
          aria-label="Diagram. Drag or use arrow keys to pan. Plus and minus zoom. Zero fits the diagram."
          onPointerDown={event => {
            const stage = event.currentTarget;
            if (event.pointerType === 'touch' || event.button !== 0 || event.target === stage) return;
            stage.setPointerCapture(event.pointerId);
            drag.current = { id: event.pointerId, x: event.clientX, y: event.clientY };
            focusItem(drawing, stage);
          }}
          onPointerMove={event => {
            const last = drag.current, stage = event.currentTarget;
            if (!last || last.id !== event.pointerId || !stage.hasPointerCapture(last.id)) return;
            const bounds = stage.getBoundingClientRect();
            stage.scrollLeft += (last.x - event.clientX) * stage.offsetWidth / bounds.width;
            stage.scrollTop += (last.y - event.clientY) * stage.offsetHeight / bounds.height;
            last.x = event.clientX;
            last.y = event.clientY;
          }}
          onLostPointerCapture={() => { drag.current = null; }}>
          <div className="mermaid-lightbox-center">
            <div className="mermaid-lightbox-size" style={{ width: size.width * scale, height: size.height * scale }}>
              {children}
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}
