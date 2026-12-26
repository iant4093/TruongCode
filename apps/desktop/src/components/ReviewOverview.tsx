import { useLayoutEffect, useRef, useState, type KeyboardEvent, type PointerEvent } from 'react';
import { measureOverview, overviewKey, overviewScroll, overviewThumb,
  type ReviewOverviewModel } from '../lib/reviewOverview';
import { getContextMenuRequest } from './ContextMenu';

const label = {
  add: 'Added lines', remove: 'Removed lines', mixed: 'Changed lines',
  comment: 'Line comment', match: 'Find match', current: 'Current Find match',
};
const instructions = 'Up and Down jump between change bands. Page Up and Page Down scroll. Home and End go to the edges.';

export function ReviewOverview({ revision, path, truncated, comments, disabled }: {
  revision: symbol;
  path: string;
  truncated: boolean;
  comments: boolean;
  disabled: boolean;
}) {
  const host = useRef<HTMLDivElement>(null);
  const track = useRef<HTMLDivElement>(null);
  const thumb = useRef<HTMLSpanElement>(null);
  const drag = useRef<{ id: number; offset: number } | null>(null);
  const [model, setModel] = useState<ReviewOverviewModel | null>(null);
  const title = (truncated ? 'Truncated diff' : 'Displayed diff') +
    ' · Changes' + (comments ? ', line comments' : '') + ' and highlighted Find matches in this file';

  useLayoutEffect(() => {
    // A non-overlay scrollbar occupies layout space. Keep the same logical
    // pane width when replacing it, even right at the split threshold.
    const pane = host.current?.parentElement;
    if (!pane) return;
    const gutter = pane.offsetWidth - pane.clientWidth;
    if (gutter <= 0) return;
    pane.style.setProperty('--review-scrollbar-width', Math.min(18, gutter) + 'px');
    return () => { pane.style.removeProperty('--review-scrollbar-width'); };
  }, []);

  // A new file may have the same path or line numbers. Never carry a drag
  // or its destinations through a refresh, context or layout change.
  useLayoutEffect(() => {
    const pane = host.current?.parentElement;
    if (!pane || pane.dataset.reviewPath !== path) {
      setModel(null);
      return;
    }
    const parts = [...pane.children].filter(child => child !== host.current);
    let measured = '';
    let frame: number | undefined;
    function measure() {
      if (!pane?.isConnected || pane.dataset.reviewPath !== path) return;
      // A new ResizeObserver also announces its initial dimensions. Do not
      // break a drag or walk the rows again when nothing changed.
      const shape = [pane.clientWidth, pane.clientHeight, pane.scrollHeight, getComputedStyle(pane).overflowY,
        ...parts.map(node => node.clientHeight)].join('/');
      if (shape === measured) return;
      measured = shape;
      setModel(measureOverview(pane, comments));
    }
    function resize() {
      if (frame !== undefined || typeof requestAnimationFrame !== 'function') return;
      frame = requestAnimationFrame(() => {
        frame = undefined;
        measure();
      });
    }
    measure();
    const observer = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(resize);
    observer?.observe(pane);
    for (const node of parts) observer?.observe(node);
    window.addEventListener('resize', resize);
    return () => {
      if (frame !== undefined) cancelAnimationFrame(frame);
      observer?.disconnect();
      window.removeEventListener('resize', resize);
    };
  }, [revision, path, comments]);

  function release() {
    const active = drag.current;
    drag.current = null;
    if (active && track.current?.hasPointerCapture(active.id)) track.current.releasePointerCapture(active.id);
  }

  useLayoutEffect(() => {
    const pane = host.current?.parentElement;
    const element = track.current;
    const lens = thumb.current;
    if (!pane || !model || !element || !lens) return;
    const sync = () => {
      const y = overviewThumb(model, pane.scrollTop);
      lens.style.transform = 'translateY(' + y + 'px)';
      const percent = Math.round(100 * y / (model.height - model.thumb));
      element.setAttribute('aria-valuenow', String(percent));
      element.setAttribute('aria-valuetext', percent + '% through the ' + (truncated ? 'truncated' : 'displayed') + ' diff');
    };
    sync();
    pane.addEventListener('scroll', sync, { passive: true });
    window.addEventListener('blur', release);
    document.addEventListener('visibilitychange', release);
    return () => {
      release();
      pane.removeEventListener('scroll', sync);
      window.removeEventListener('blur', release);
      document.removeEventListener('visibilitychange', release);
    };
  }, [model, revision, disabled, truncated]);

  function current() {
    const pane = host.current?.parentElement;
    if (disabled || !model || !pane?.isConnected || pane.dataset.reviewPath !== path ||
        pane.closest('[inert], [hidden], [aria-hidden="true"]') || document.hidden || !document.hasFocus() ||
        getContextMenuRequest() || document.querySelector('[aria-modal="true"], dialog[open], [role="menu"]') ||
        getComputedStyle(pane).overflowY === 'visible') return;
    return pane;
  }

  function position(event: PointerEvent<HTMLDivElement>) {
    const bounds = event.currentTarget.getBoundingClientRect();
    return bounds.height && model ? (event.clientY - bounds.top) / bounds.height * model.height : 0;
  }

  function begin(event: PointerEvent<HTMLDivElement>) {
    if (!model || !event.isPrimary || event.button !== 0 || event.defaultPrevented ||
        event.metaKey || event.altKey || event.ctrlKey || event.shiftKey || drag.current) return;
    const pane = current();
    if (!pane) return;
    event.preventDefault();
    event.stopPropagation();
    const y = position(event);
    const top = overviewThumb(model, pane.scrollTop);
    const inThumb = top <= y && y <= top + model.thumb;
    const mark = event.target instanceof HTMLElement ? model.marks[Number(event.target.dataset.marker)] : undefined;
    if (!inThumb) {
      // Tiny ticks can cover several lines. Use their exact anchor, while
      // large bands and empty track can be scrubbed at any point.
      pane.scrollTop = mark && (mark.to - mark.from) * model.height <= 6
        ? mark.anchor - model.height / 2 : overviewScroll(model, y - model.thumb / 2);
    }
    event.currentTarget.focus({ preventScroll: true });
    if (document.activeElement !== event.currentTarget) return;
    try {
      event.currentTarget.setPointerCapture(event.pointerId);
      drag.current = { id: event.pointerId, offset: inThumb ? y - top : model.thumb / 2 };
    } catch { /* A released pointer is a single jump. */ }
  }

  function move(event: PointerEvent<HTMLDivElement>) {
    const active = drag.current;
    if (!model || !active || active.id !== event.pointerId) return;
    const pane = current();
    if (!pane || document.activeElement !== event.currentTarget || !(event.buttons & 1)) return release();
    event.preventDefault();
    pane.scrollTop = overviewScroll(model, position(event) - active.offset);
  }

  function end(event: PointerEvent<HTMLDivElement>) {
    if (drag.current?.id === event.pointerId) release();
  }

  function key(event: KeyboardEvent<HTMLDivElement>) {
    if (!model || event.defaultPrevented || event.nativeEvent.isComposing || event.keyCode === 229 ||
        event.metaKey || event.altKey || event.ctrlKey || event.shiftKey || event.target !== document.activeElement) return;
    const pane = current();
    if (!pane) return;
    const next = overviewKey(model, pane.scrollTop, event.key);
    if (next === undefined && !(event.key === 'Escape' && drag.current)) return;
    event.preventDefault();
    event.stopPropagation();
    release();
    if (next !== undefined) pane.scrollTop = next;
  }

  return <div className="review-overview-host" ref={host} data-quote-ignore style={{ top: model?.header }}>
    {model && <div ref={track} role="scrollbar" data-review-overview aria-controls="review-diff-body"
      tabIndex={disabled ? -1 : 0} aria-disabled={disabled || undefined} aria-label={title} aria-description={instructions}
      aria-orientation="vertical" aria-valuemin={0} aria-valuemax={100} aria-valuenow={0}
      style={{ height: model.height }} title={title + '. ' + instructions}
      onKeyDown={key} onPointerDown={begin} onPointerMove={move} onPointerUp={end}
      onLostPointerCapture={end} onPointerCancel={end} onBlur={release}>
      {model.marks.map((mark, index) => <span key={index} aria-hidden data-marker={index}
        data-kind={mark.kind} title={label[mark.kind] + ' · ' + title}
        style={{ top: Math.min(model.height - 3, model.height * mark.from),
          height: Math.max(3, model.height * (mark.to - mark.from)) }} />)}
      <span ref={thumb} aria-hidden className="review-overview-thumb" style={{ height: model.thumb }} />
    </div>}
  </div>;
}
