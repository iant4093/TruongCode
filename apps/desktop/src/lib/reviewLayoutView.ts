import { useEffect, useLayoutEffect, useRef, useState, type RefObject } from 'react';
import {
  readReviewLayout, readReviewWrap, REVIEW_LAYOUT_KEY, REVIEW_WRAP_KEY,
  reviewWidth, saveReviewLayout, saveReviewWrap, type ReviewWidth,
} from './reviewLayout';
import { clearTranscriptSelection } from './messageQuotesDom';
import { emitToast } from './toastBus';
import { windowVisible } from './visibility';
import { getContextMenuRequest } from '../components/ContextMenu';

const source = '.diff-text, .diff-nonl, .diff-hunk-head, .diff-raw';

export function hasCodeSelection(pane: HTMLElement | null): boolean {
  const selection = window.getSelection();
  if (!selection || selection.isCollapsed || !pane) return false;
  return [selection.anchorNode, selection.focusNode].some((node) => {
    const element = node instanceof Element ? node : node?.parentElement;
    return element && pane.contains(element) && element.closest(source);
  });
}

// Preserve the visible selection endpoint on reflow without measuring a
// potentially huge multi-line selection. A single unwrapped source line can
// be shown as a whole when the selected span fits in the hunk.
export function reviewSelectionAnchor(pane: HTMLElement, wrapped: boolean) {
  const selection = pane.ownerDocument.getSelection();
  if (!selection || selection.isCollapsed || selection.rangeCount !== 1 ||
      !pane.contains(selection.anchorNode) || !pane.contains(selection.focusNode)) return;
  const node = selection.focusNode;
  const hit = (node instanceof Element ? node : node?.parentElement)?.closest<HTMLElement>(source);
  if (!hit) return;
  const range = selection.getRangeAt(0);
  if (!wrapped && !hit.matches('.diff-raw') && hit.contains(range.commonAncestorContainer)) {
    const bounds = range.getBoundingClientRect?.();
    if (bounds?.height && bounds.width <= pane.getBoundingClientRect().width) return { hit, bounds, range };
  }
  const caret = range.cloneRange();
  caret.collapse(node === range.startContainer && selection.focusOffset === range.startOffset);
  const bounds = caret.getBoundingClientRect?.();
  if (bounds?.height) return { hit, bounds, range: caret };
}

interface ReviewViewport {
  visible?: boolean;
  startVisible?: () => boolean;
  resize?: () => void;
  endpoint?: () => DOMRect | undefined;
}

// Sample a single collapsed range even for a selection spanning a large
// patch. Never move the native range, reverse its direction or change focus.
function trackReviewSelection(pane: HTMLElement, viewport: ReviewViewport) {
  const doc = pane.ownerDocument;
  const owner = doc.activeElement;
  const path = pane.dataset.reviewPath;
  if (owner !== doc.body && !pane.contains(owner)) return;
  const selection = doc.getSelection();
  const anchor = reviewSelectionAnchor(pane, true);
  if (!selection || !anchor) return;
  const { anchorNode, anchorOffset, focusNode, focusOffset } = selection;
  viewport.visible = false;
  viewport.endpoint = () => {
    const live = doc.getSelection();
    if (doc.activeElement !== owner || pane.dataset.reviewPath !== path || !live || live.rangeCount !== 1 ||
        live.anchorNode !== anchorNode || live.focusNode !== focusNode ||
        live.anchorOffset !== anchorOffset || live.focusOffset !== focusOffset) return;
    const rect = anchor.range.getBoundingClientRect?.();
    if (rect?.height) return rect;
  };
  const stop = positionReviewHit(pane, anchor.hit, undefined, viewport);
  const release = () => {
    doc.removeEventListener('focusin', release);
    stop?.();
    viewport.visible = undefined;
    viewport.endpoint = undefined;
  };
  doc.addEventListener('focusin', release);
  return release;
}

// Reveal an explicit destination immediately. For a live Find hit or selection,
// remember whether it was still in view before a resize or layout change.
// An explicit scroll away must win until the user navigates again.
export function positionReviewHit(
  pane: HTMLElement, hit: HTMLElement, selection?: DOMRect,
  follow?: ReviewViewport,
  onStartVisible?: (visible: boolean) => void,
) {
  const panel = pane.closest<HTMLElement>('.review-panel');
  const heading = pane.querySelector<HTMLElement>('.review-diff-head');
  const bar = panel?.querySelector<HTMLElement>('.review-find-bar');
  const lines = hit.closest<HTMLElement>('.diff-lines, .diff-hunk-head, .diff-raw');
  const read = follow?.endpoint ?? (() => selection ?? hit.getClientRects()[0] ?? hit.getBoundingClientRect());
  let live = true;
  let previous: {
    frame: HTMLElement; width: number; height: number; top: number; scale: number; lineWidth: number;
  } | undefined;
  const row = onStartVisible && hit.closest('[data-review-anchor]');
  const measure = (scroll: boolean) => {
    if (!live || !pane.isConnected) return false;
    if (!pane.contains(hit)) {
      // A late syntax pass can split the occurrence across new token spans.
      const mark = row?.querySelector<HTMLElement>('[data-review-current]');
      if (!mark || !pane.contains(mark)) return false;
      hit = mark;
    }
    // Compact Review scrolls the entire panel under two sticky headers.
    // Switching to that layout can also clamp the old scroller before
    // the resize notification, so compare geometry on scroll as well.
    const short = getComputedStyle(pane).overflowY === 'visible';
    const frame = short ? panel : pane;
    if (!frame) return false;
    const area = frame.getBoundingClientRect();
    const scale = area.height / frame.offsetHeight || 1;
    const top = (heading?.offsetHeight ?? 0) + (short ? bar?.offsetHeight ?? 0 : 0);
    const start = area.top + top * scale;
    const viewport = lines?.getBoundingClientRect() ?? area;
    const resized = previous?.frame !== frame || previous.width !== area.width || previous.height !== area.height ||
      previous.scale !== scale || previous.top !== top || previous.lineWidth !== viewport.width;
    if (scroll && resized) previous = { frame, width: area.width, height: area.height, top, scale, lineWidth: viewport.width };
    let bounds = read();
    if (!bounds) {
      if (follow && scroll) follow.visible = false;
      return false;
    }
    const explicit = follow?.visible === undefined;
    const reveal = explicit || (resized && follow.visible && windowVisible() && !getContextMenuRequest() &&
      !pane.closest('[hidden], [inert], [aria-hidden="true"]') && !document.querySelector('[aria-modal="true"], dialog[open]') &&
      (follow.endpoint !== undefined || document.getSelection()?.isCollapsed !== false));
    if (scroll && reveal) {
      if ((explicit && hit.hasAttribute('data-review-current')) || bounds.top < start || bounds.bottom > area.bottom) {
        frame.scrollTop += (bounds.top - start) / scale -
          Math.max(0, frame.clientHeight - top - bounds.height / scale) / 2;
      }
      if (lines && lines.scrollWidth > lines.clientWidth && (bounds.left < viewport.left || bounds.right > viewport.right)) {
        lines.scrollLeft += (bounds.left - viewport.left - Math.max(8, (viewport.width - bounds.width) / 2)) / scale;
      }
      if (follow) bounds = read() ?? bounds;
    }
    const visible = (!!follow?.endpoint || bounds.width > 0) && bounds.height > 0 && bounds.bottom > start &&
      bounds.top < area.bottom && bounds.left < viewport.right && bounds.right > viewport.left;
    if (follow && scroll) follow.visible = visible;
    // A tail of a clipped match can still be visible. Only the start of
    // the current occurrence identifies an exact source column.
    return visible && bounds.left >= viewport.left && bounds.left >= area.left && bounds.left < area.right;
  };
  let last: boolean | undefined;
  const update = () => {
    const visible = measure(true);
    if (visible !== last) onStartVisible?.(visible);
    last = visible;
  };
  update();
  if (!follow || !panel) return;
  if (onStartVisible) follow.startVisible = () => measure(false);
  // Share the layout observer for the pane. The scrolling parent and the
  // sticky controls can also resize independently of the pane itself.
  follow.resize = update;
  const observer = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(update);
  for (const node of [panel, heading, bar, lines]) if (node) observer?.observe(node);
  panel.addEventListener('scroll', update);
  pane.addEventListener('scroll', update);
  lines?.addEventListener('scroll', update);
  return () => {
    if (!live) return;
    live = false;
    follow.resize = undefined;
    follow.startVisible = undefined;
    observer?.disconnect();
    panel.removeEventListener('scroll', update);
    pane.removeEventListener('scroll', update);
    lines?.removeEventListener('scroll', update);
  };
}

// Keep a real line near the top of a scrolled diff at its current height.
// At most three hit tests, even for a very large review. A private range
// also follows the same character into or out of a long wrapped line.
function rememberWrapLine(pane: HTMLDivElement | null) {
  if (!pane?.isConnected || hasCodeSelection(pane) || pane.querySelector('[data-review-current]') ||
      (document.activeElement instanceof HTMLTextAreaElement && pane.contains(document.activeElement))) return;
  const doc = pane.ownerDocument;
  const frame = getComputedStyle(pane).overflowY === 'visible' ? pane.closest<HTMLElement>('.review-panel') : pane;
  if (!frame || !doc.elementFromPoint || doc.hidden) return;
  const view = frame.getBoundingClientRect();
  const rect = pane.getBoundingClientRect();
  const top = Math.max(view.top, rect.top, pane.querySelector('.review-diff-head')?.getBoundingClientRect().bottom ?? 0);
  const x = rect.left + rect.width * .45;
  for (const inset of [8, 32, 60]) {
    const y = top + inset;
    if (y >= Math.min(view.bottom, rect.bottom)) break;
    const hit = doc.elementFromPoint(x, y)?.closest<HTMLElement>('.diff-line, .diff-raw, .diff-nonl');
    if (!hit || !pane.contains(hit)) continue;
    const lines = hit.closest<HTMLElement>('.diff-lines, .diff-raw');
    if (!frame.scrollTop && !lines?.scrollLeft) return;
    const caret = doc.caretPositionFromPoint?.(x, y);
    let range: Range | null | undefined;
    if (caret) {
      range = doc.createRange();
      range.setStart(caret.offsetNode, caret.offset);
      range.collapse(true);
    } else {
      const webkit = doc as Document & { caretRangeFromPoint?: (x: number, y: number) => Range | null };
      range = webkit.caretRangeFromPoint?.(x, y);
    }
    const bounds = () => {
      const point = range && hit.contains(range.startContainer) && range.getBoundingClientRect?.();
      return point && point.height ? point : hit.getBoundingClientRect();
    };
    const offset = bounds().top - view.top;
    const subject = pane.getAttribute('aria-label');
    return () => {
      if (!pane.isConnected || !pane.contains(hit) || pane.getAttribute('aria-label') !== subject) return;
      const area = frame.getBoundingClientRect();
      const scale = area.height / frame.offsetHeight || 1;
      const now = bounds();
      frame.scrollTop += (now.top - area.top - offset) / scale;
      if (range && lines && lines.scrollWidth > lines.clientWidth) {
        const box = lines.getBoundingClientRect();
        if (now.left < box.left || now.right > box.right) lines.scrollLeft += (now.left - x) / scale;
      }
    };
  }
}

export function useReviewLayout(
  pane: RefObject<HTMLDivElement | null>, active: boolean, unifiedOnly: boolean, revision: symbol,
) {
  const [preference, setPreference] = useState(readReviewLayout);
  const [wrap, setWrap] = useState(readReviewWrap);
  const pendingWrap = useRef(false);
  const findViewport = useRef<ReviewViewport>({});
  const selectionViewport = useRef<ReviewViewport>({});
  const [band, setBand] = useState<ReviewWidth>('unknown');
  const split = !unifiedOnly && preference === 'split' && band === 'wide';
  const restore = useRef<ReturnType<typeof rememberWrapLine>>(undefined);
  function changeWrap(next: boolean) {
    restore.current = !split && next !== wrap ? rememberWrapLine(pane.current) : undefined;
    setWrap(next);
  }
  useLayoutEffect(() => {
    const reveal = restore.current;
    restore.current = undefined;
    reveal?.();
  }, [wrap, pane]);
  useEffect(() => {
    let drag: Element | null = null;
    const applyWrap = () => {
      if (pendingWrap.current && !drag?.isConnected && !hasCodeSelection(pane.current)) {
        pendingWrap.current = false;
        changeWrap(readReviewWrap());
      }
    };
    let stopSelection: (() => void) | undefined;
    const clearSelectionTracking = () => {
      stopSelection?.();
      stopSelection = undefined;
    };
    const selectionChanged = () => {
      clearSelectionTracking();
      applyWrap();
      if (active && pane.current && !drag?.isConnected) {
        stopSelection = trackReviewSelection(pane.current, selectionViewport.current);
      }
    };
    const down = (event: PointerEvent) => {
      if (event.button === 0 && event.target instanceof Element && pane.current?.contains(event.target)) {
        drag = event.target.closest(source);
        if (drag) clearSelectionTracking();
      }
    };
    const release = (event: Event) => {
      const wasDragging = !!drag;
      drag = null;
      if (wasDragging && event.type === 'pointerup') selectionChanged();
      else {
        if (event.type !== 'pointerup') clearSelectionTracking();
        applyWrap();
      }
    };
    const read = (event: StorageEvent) => {
      if (event.key === REVIEW_WRAP_KEY || event.key === null) {
        // Don't move code under a drag in this window.
        pendingWrap.current = true;
        applyWrap();
      }
      // Remote settings must never reinterpret an active range as the opposite column.
      if ((event.key === REVIEW_LAYOUT_KEY || event.key === null) && !hasCodeSelection(pane.current)) {
        setPreference(readReviewLayout());
      }
    };
    selectionChanged();
    window.addEventListener('storage', read);
    window.addEventListener('pointerdown', down, true);
    window.addEventListener('pointerup', release, true);
    window.addEventListener('pointercancel', release, true);
    window.addEventListener('blur', release);
    document.addEventListener('selectionchange', selectionChanged);
    return () => {
      window.removeEventListener('storage', read);
      window.removeEventListener('pointerdown', down, true);
      window.removeEventListener('pointerup', release, true);
      window.removeEventListener('pointercancel', release, true);
      window.removeEventListener('blur', release);
      document.removeEventListener('selectionchange', selectionChanged);
      clearSelectionTracking();
    };
  }, [active, pane, wrap, split, revision]);

  useLayoutEffect(() => {
    const node = pane.current;
    if (!active || !node) return;
    let live = true;
    let deferred: number | null = null;
    let frame: number | null = null;
    const measure = (width: number) => {
      if (!live) return;
      findViewport.current.resize?.();
      selectionViewport.current.resize?.();
      if (node.closest('.is-dock-resizing') || hasCodeSelection(node)) {
        deferred = width;
        return;
      }
      deferred = null;
      setBand((previous) => reviewWidth(previous, width));
    };
    const resize = () => measure(node.clientWidth);
    const settle = () => {
      if (deferred === null) return;
      // The dock clears its drag flag in its own pointerup listener, which
      // may run after this listener's microtasks in native pointer dispatch.
      const flush = () => { if (deferred !== null) measure(deferred); };
      if (node.closest('.is-dock-resizing') && typeof requestAnimationFrame !== 'undefined') {
        if (frame !== null) cancelAnimationFrame(frame);
        frame = requestAnimationFrame(() => { frame = null; flush(); });
      } else queueMicrotask(flush);
    };
    resize();
    const observer = typeof ResizeObserver === 'undefined' ? null :
      new ResizeObserver(([entry]) => { if (entry?.target === node) measure(entry.contentRect.width); });
    observer?.observe(node);
    if (!observer) window.addEventListener('resize', resize);
    window.addEventListener('pointerup', settle);
    window.addEventListener('pointercancel', settle);
    document.addEventListener('selectionchange', settle);
    return () => {
      live = false;
      if (frame !== null) cancelAnimationFrame(frame);
      observer?.disconnect();
      window.removeEventListener('resize', resize);
      window.removeEventListener('pointerup', settle);
      window.removeEventListener('pointercancel', settle);
      document.removeEventListener('selectionchange', settle);
    };
  }, [active, pane]);

  const toggle = () => {
    // An explicit mode change can remove mirrored context nodes. Never
    // quote a former one-column range as a mixture of old and new text.
    if (hasCodeSelection(pane.current)) clearTranscriptSelection();
    const next = preference === 'split' ? 'unified' : 'split';
    setPreference(next);
    if (!saveReviewLayout(next)) emitToast('info', 'Could not remember the diff layout. This view still changed.');
  };
  const toggleWrap = () => {
    if (split) return;
    pendingWrap.current = false;
    changeWrap(!wrap);
    if (!saveReviewWrap(!wrap)) emitToast('info', 'Could not remember line wrapping. This view still changed.');
  };
  return {
    pane, findViewport, selectionViewport, preferred: preference === 'split', split, toggle,
    wrapped: split || wrap, toggleWrap,
  };
}
