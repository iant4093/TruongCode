import { useEffect, useLayoutEffect, useState, type RefObject } from 'react';
import { readReviewLayout, REVIEW_LAYOUT_KEY, reviewWidth, saveReviewLayout, type ReviewWidth } from './reviewLayout';
import { clearTranscriptSelection } from './messageQuotesDom';
import { emitToast } from './toastBus';

function hasCodeSelection(pane: HTMLElement | null): boolean {
  const selection = window.getSelection();
  if (!selection || selection.isCollapsed || !pane) return false;
  return [selection.anchorNode, selection.focusNode].some((node) => {
    const element = node instanceof Element ? node : node?.parentElement;
    return element && pane.contains(element) && element.closest('.diff-text, .diff-nonl, .diff-hunk-head');
  });
}

export function useReviewLayout(pane: RefObject<HTMLElement | null>, active: boolean) {
  const [preference, setPreference] = useState(readReviewLayout);
  const [band, setBand] = useState<ReviewWidth>('unknown');
  useEffect(() => {
    const read = (event: StorageEvent) => {
      // Remote settings must never reinterpret an active range as the opposite column.
      if ((event.key === REVIEW_LAYOUT_KEY || event.key === null) && !hasCodeSelection(pane.current)) {
        setPreference(readReviewLayout());
      }
    };
    window.addEventListener('storage', read);
    return () => window.removeEventListener('storage', read);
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
  return { preferred: preference === 'split', split: preference === 'split' && band === 'wide', toggle };
}
