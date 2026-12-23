import { useEffect, useLayoutEffect, useRef, useState, type RefObject } from 'react';
import {
  readReviewLayout, readReviewWrap, REVIEW_LAYOUT_KEY, REVIEW_WRAP_KEY,
  reviewWidth, saveReviewLayout, saveReviewWrap, type ReviewWidth,
} from './reviewLayout';
import { clearTranscriptSelection } from './messageQuotesDom';
import { emitToast } from './toastBus';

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
    if (bounds?.height && bounds.width <= pane.getBoundingClientRect().width) return { hit, bounds };
  }
  const caret = range.cloneRange();
  caret.collapse(node === range.startContainer && selection.focusOffset === range.startOffset);
  const bounds = caret.getBoundingClientRect?.();
  if (bounds?.height) return { hit, bounds };
}

export function useReviewLayout(pane: RefObject<HTMLElement | null>, active: boolean) {
  const [preference, setPreference] = useState(readReviewLayout);
  const [wrap, setWrap] = useState(readReviewWrap);
  const pendingWrap = useRef(false);
  const [band, setBand] = useState<ReviewWidth>('unknown');
  useEffect(() => {
    const applyWrap = () => {
      if (pendingWrap.current && !hasCodeSelection(pane.current)) {
        pendingWrap.current = false;
        setWrap(readReviewWrap());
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
    window.addEventListener('storage', read);
    document.addEventListener('selectionchange', applyWrap);
    return () => {
      window.removeEventListener('storage', read);
      document.removeEventListener('selectionchange', applyWrap);
    };
  }, [pane]);

  useLayoutEffect(() => {
    const node = pane.current;
    if (!active || !node) return;
    let live = true;
    let deferred: number | null = null;
    let frame: number | null = null;
    const measure = (width: number) => {
      if (!live) return;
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
  const split = preference === 'split' && band === 'wide';
  const toggleWrap = () => {
    if (split) return;
    pendingWrap.current = false;
    setWrap(!wrap);
    if (!saveReviewWrap(!wrap)) emitToast('info', 'Could not remember line wrapping. This view still changed.');
  };
  return { preferred: preference === 'split', split, toggle, wrapped: split || wrap, toggleWrap };
}
