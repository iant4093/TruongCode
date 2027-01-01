import { useLayoutEffect, useRef, type RefObject } from 'react';
import { sourceRow } from './sourceRanges';

export interface SourceLayout { width: number; height: number; scale: number; wrap: boolean }

function measure(code: HTMLElement, frame: HTMLElement) {
  const view = frame.getBoundingClientRect();
  const scale = frame.currentCSSZoom || (frame.offsetWidth && view.width / frame.offsetWidth) || 1;
  const width = frame.clientWidth * scale || view.width;
  const height = frame.clientHeight * scale || view.height;
  const wrap = code.classList.contains('is-wrapped');
  return { view, layout: { width, height, scale, wrap } };
}

function changed(a: SourceLayout, b: SourceLayout) {
  return a.width !== b.width || a.height !== b.height || a.scale !== b.scale || a.wrap !== b.wrap;
}

/** Remember geometry only if the user left the marker visible. */
export function sourceLayout(code: HTMLElement, line: number) {
  const frame = code.parentElement;
  const row = sourceRow(code, line);
  if (!frame || !row || !code.isConnected || !row.hasAttribute('data-jump')) return;
  const { view, layout } = measure(code, frame);
  const at = row.getBoundingClientRect();
  if (layout.height && at.height && at.top >= view.top - 1 && at.top < view.top + layout.height) return layout;
}

/** Cancel a pending viewport correction as soon as the user moves on,
 * even if the read fingerprint resolves after a second input. */
export function pendingSourceReturn(code: HTMLElement) {
  const doc = code.ownerDocument;
  const controller = new AbortController();
  const options = { capture: true, passive: true, signal: controller.signal };
  const cancel = () => controller.abort();
  for (const name of ['wheel', 'pointerdown', 'keydown', 'touchstart']) doc.addEventListener(name, cancel, options);
  window.addEventListener('blur', cancel, { signal: controller.signal });
  return {
    cancel,
    restore(line: number, before: SourceLayout, position: { top: number; left: number }) {
      if (controller.signal.aborted) return;
      cancel();
      const frame = code.parentElement;
      const panel = code.closest('.file-viewer-panel');
      const row = sourceRow(code, line);
      if (!frame || !row || !panel || !doc.hasFocus() || !row.hasAttribute('data-jump') ||
          !doc.activeElement?.matches('.file-tab-label[aria-selected="true"]') || !panel.contains(doc.activeElement) ||
          panel.querySelector('.file-find-bar, .file-outline, [data-source-editor]') ||
          doc.getSelection()?.isCollapsed === false) return;
      // FileViewer has already restored the ordinary scroll offset. Respect
      // any later native scrolling, including a drag of the scrollbar.
      const top = Math.min(position.top, Math.max(0, frame.scrollHeight - frame.clientHeight));
      const left = Math.min(position.left, Math.max(0, frame.scrollWidth - frame.clientWidth));
      if (Math.abs(frame.scrollTop - top) > 1 || Math.abs(frame.scrollLeft - left) > 1) return;
      const { view, layout } = measure(code, frame);
      if (!layout.height || !changed(before, layout)) return;
      const at = row.getBoundingClientRect();
      if (at.height && (at.top >= view.top + layout.height || at.bottom <= view.top)) {
        frame.scrollTop += (at.top - view.top - Math.max(0, (layout.height - at.height) / 2)) / layout.scale;
      }
    },
  };
}

// Preserve just the focus endpoint, even across thousands of selected lines.
// Its private collapsed range never replaces or changes the user's selection.
function sourceEndpoint(code: HTMLElement) {
  const doc = code.ownerDocument;
  const owner = doc.activeElement;
  const selection = doc.getSelection();
  // Follow the focused number, not every row in a selected range. The
  // sticky gutter never owns the horizontal position of a long line.
  if (owner instanceof HTMLButtonElement && owner.classList.contains('file-viewer-ln') &&
      code.contains(owner) && selection?.isCollapsed !== false) {
    return {
      button: owner, gutter: null,
      bounds: () => owner.getBoundingClientRect(),
      current: () => owner.isConnected && doc.activeElement === owner && code.contains(owner) &&
        doc.getSelection()?.isCollapsed !== false,
    };
  }
  if (owner !== code && owner !== doc.body) return;
  if (!selection || selection.isCollapsed || selection.rangeCount !== 1) return;
  const { anchorNode, anchorOffset, focusNode, focusOffset } = selection;
  const cell = (node: Node | null) =>
    (node instanceof Element ? node : node?.parentElement)?.closest('.file-viewer-text');
  const target = cell(focusNode);
  if (!target || !cell(anchorNode) || !code.contains(focusNode) || !code.contains(anchorNode)) return;
  const caret = selection.getRangeAt(0).cloneRange();
  caret.collapse(caret.startContainer === focusNode && caret.startOffset === focusOffset);
  return {
    button: undefined, gutter: target.previousElementSibling,
    bounds: () => caret.getBoundingClientRect?.(),
    current() {
      const live = doc.getSelection();
      return code.isConnected && doc.activeElement === owner && live?.rangeCount === 1 &&
        live.anchorNode === anchorNode && live.anchorOffset === anchorOffset &&
        live.focusNode === focusNode && live.focusOffset === focusOffset &&
        code.contains(anchorNode) && code.contains(focusNode);
    },
  };
}

type Endpoint = NonNullable<ReturnType<typeof sourceEndpoint>>;

function observeEndpoint(code: HTMLElement, point: Endpoint, available: () => boolean) {
  const frame = code.parentElement;
  if (!frame) return;
  let live = true;
  let visible = false;
  let prior: SourceLayout | undefined;
  const update = () => {
    if (!live || !point.current()) return;
    const { view, layout } = measure(code, frame);
    const { scale, width, height, wrap } = layout;
    const resized = prior && changed(prior, layout);
    prior = layout;
    // Only an unwrapped source can have code behind its sticky numbers.
    const left = view.left + (wrap ? 0 : point.gutter?.getBoundingClientRect().width ?? 0);
    const right = view.left + width;
    const bottom = view.top + height;
    let at = point.bounds();
    if (resized && visible && at?.height && available()) {
      if (at.top < view.top || at.bottom > bottom) {
        frame.scrollTop += (at.top - view.top - Math.max(0, (height - at.height) / 2)) / scale;
      }
      if (!point.button && !wrap && (at.left < left || at.right > right)) {
        frame.scrollLeft += (at.left - left - Math.max(0, (right - left - at.width) / 2)) / scale;
      }
      at = point.bounds();
    }
    // Ordinary scrolling only updates visibility. Once the endpoint leaves
    // the viewport a later resize must not jump back to it.
    visible = !!at?.height && at.top < bottom && at.bottom > view.top && at.left <= right && at.right >= left;
  };
  update();
  const observer = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(update);
  observer?.observe(frame);
  frame.addEventListener('scroll', update);
  return {
    update, current: point.current,
    stop() {
      live = false;
      observer?.disconnect();
      frame.removeEventListener('scroll', update);
    },
  };
}

export function useSourceViewport(
  root: RefObject<HTMLDivElement | null>, read: symbol, active: boolean, wrapped: boolean,
  available: (button?: HTMLButtonElement) => boolean,
) {
  const allowed = useRef(available);
  const tracked = useRef<ReturnType<typeof observeEndpoint>>(undefined);
  useLayoutEffect(() => { allowed.current = available; });
  useLayoutEffect(() => {
    const code = root.current;
    if (!code || !active) return;
    const doc = code.ownerDocument;
    let dragging = false;
    const clear = () => {
      tracked.current?.stop();
      tracked.current = undefined;
    };
    const select = () => {
      if (dragging || tracked.current?.current()) return;
      clear();
      const point = sourceEndpoint(code);
      if (point && allowed.current(point.button)) {
        tracked.current = observeEndpoint(code, point, () => allowed.current(point.button));
      }
    };
    const focus = () => {
      clear();
      if (doc.activeElement instanceof HTMLButtonElement && code.contains(doc.activeElement)) select();
    };
    const down = (event: PointerEvent) => {
      if (event.button !== 0) return;
      dragging = true;
      clear();
    };
    const release = () => {
      if (!dragging) return;
      dragging = false;
      select();
    };
    const cancel = () => { dragging = false; clear(); };
    doc.addEventListener('selectionchange', select);
    doc.addEventListener('focusin', focus);
    code.addEventListener('pointerdown', down, true);
    window.addEventListener('pointerup', release, true);
    window.addEventListener('pointercancel', cancel, true);
    window.addEventListener('blur', cancel);
    return () => {
      clear();
      doc.removeEventListener('selectionchange', select);
      doc.removeEventListener('focusin', focus);
      code.removeEventListener('pointerdown', down, true);
      window.removeEventListener('pointerup', release, true);
      window.removeEventListener('pointercancel', cancel, true);
      window.removeEventListener('blur', cancel);
    };
  }, [root, read, active]);
  // A wrap toggle can change line positions without resizing the frame.
  useLayoutEffect(() => { tracked.current?.update(); }, [wrapped]);
}
