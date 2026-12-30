import { useLayoutEffect, useMemo, useState, type PointerEvent as ReactPointerEvent, type RefObject } from 'react';

interface Press {
  events: AbortController;
  release: AbortController;
}

const presses = new WeakMap<HTMLElement, Press>();

/** A source change discards its wait without painting into the new owner. */
export function discardSyntaxPointer(node: HTMLElement | null) {
  if (!node) return;
  const press = presses.get(node);
  presses.delete(node);
  press?.events.abort();
}

/** Before a native drag starts, the browser has only a collapsed caret.
 * Preserve its actual node. Never capture the pointer or store offsets. */
export function beginSyntaxPointer(event: ReactPointerEvent<HTMLElement>) {
  if (event.button !== 0 || !event.isPrimary) return;
  const { currentTarget: node, pointerId } = event;
  const doc = node.ownerDocument;
  const win = doc.defaultView;
  const hidden = () => !node.isConnected || doc.hidden || node.closest('[hidden], [inert], [aria-hidden="true"]');
  if (!win || hidden()) return;
  const previous = presses.get(node);
  const press = { events: new AbortController(), release: new AbortController() };
  presses.set(node, press);
  previous?.events.abort();
  previous?.release.abort();

  const end = () => {
    if (presses.get(node) !== press) return;
    discardSyntaxPointer(node);
    press.release.abort();
  };
  const finish = (e: PointerEvent) => { if (e.pointerId === pointerId) end(); };
  const { signal } = press.events;
  const options = { capture: true, signal };
  win.addEventListener('pointerdown', finish, options);
  win.addEventListener('pointerup', finish, options);
  win.addEventListener('pointercancel', finish, options);
  win.addEventListener('lostpointercapture', finish, options);
  win.addEventListener('pointerout', e => { if (!e.relatedTarget) finish(e); }, options);
  win.addEventListener('pointerleave', e => {
    if (!e.relatedTarget && (e.target === win || e.target === doc || e.target === doc.documentElement)) finish(e);
  }, options);
  win.addEventListener('pointermove', e => { if (!(e.buttons & 1)) finish(e); }, options);
  win.addEventListener('blur', end, { signal });
  win.addEventListener('pagehide', end, { signal });
  const check = () => { if (hidden()) end(); };
  doc.addEventListener('visibilitychange', check, { signal });
  // A panel can close without blur or a pointerup inside the window.
  const visibility = new MutationObserver(check);
  for (let el: HTMLElement | null = node; el; el = el.parentElement) {
    visibility.observe(el, { attributeFilter: ['hidden', 'inert', 'aria-hidden'] });
  }
  signal.addEventListener('abort', () => visibility.disconnect(), { once: true });
}

export function syntaxPointer(node: HTMLElement) {
  return presses.get(node)?.release.signal;
}

/** Await only a readiness/appearance revision, never the source itself.
 * FileSource can restore a completed selection across a paint. Review must
 * leave the selected DOM in place for its copy and quote controls. */
export function useSyntaxPaint(
  view: RefObject<HTMLDivElement | null>, source: symbol | null, ready: boolean, tick: number,
  keep: 'press' | 'selection',
) {
  const next = useMemo(() => ({ source, ready, tick }), [source, ready, tick]);
  const [paint, setPaint] = useState(next);
  useLayoutEffect(() => {
    const node = view.current;
    return () => discardSyntaxPointer(node);
  }, [view, source]);
  useLayoutEffect(() => {
    if (paint === next) return;
    const node = view.current;
    if (!node || !source || paint.source !== source) {
      setPaint(next);
      return;
    }
    const doc = node.ownerDocument;
    const listeners = new AbortController();
    const { signal } = listeners;
    const settle = () => {
      const pointer = syntaxPointer(node);
      if (pointer) {
        pointer.addEventListener('abort', settle, { once: true, signal });
        return;
      }
      const selection = keep === 'selection' && doc.getSelection();
      if (selection && !selection.isCollapsed) {
        for (let i = 0; i < selection.rangeCount; i++) {
          if (selection.getRangeAt(i).intersectsNode(node)) return;
        }
      }
      listeners.abort();
      setPaint(next);
    };
    if (keep === 'selection') doc.addEventListener('selectionchange', settle, { signal });
    settle();
    return () => listeners.abort();
  }, [view, paint, next, source, keep]);
  return paint.source === source ? paint : next;
}
