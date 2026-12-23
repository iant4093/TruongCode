import { useLayoutEffect, useState, type RefObject } from 'react';
import { terminalHeightLimit } from './terminal';

function measuredBounds(panel: HTMLElement | null, shell?: HTMLElement | null) {
  const doc = panel?.ownerDocument ?? (typeof document === 'undefined' ? undefined : document);
  const scale = panel?.currentCSSZoom || Number(doc?.documentElement.style.getPropertyValue('--ui-zoom'));
  const zoom = Number.isFinite(scale) && scale > 0 ? scale : 1;
  const viewport = (doc?.defaultView?.innerHeight ?? 900) / zoom;
  // The terminal and workbench share a column. Their combined height
  // excludes the title bar and tabs and doesn't change as the handle moves.
  const room = shell && panel
    ? Math.round((shell.getBoundingClientRect().height + panel.getBoundingClientRect().height) / zoom)
    : undefined;
  const finding = !!shell?.querySelector('.workbench-scroll-wrap > .session-find-bar');
  return { zoom, max: terminalHeightLimit(viewport, room, finding) };
}

/** Shared by the startup/error placeholder and the deferred live PTY. */
export function useTerminalBounds(panel: RefObject<HTMLElement | null>, shown: boolean) {
  const [bounds, setBounds] = useState(() => measuredBounds(null));
  useLayoutEffect(() => {
    const element = panel.current;
    if (!shown || !element) return;
    const shell = element.parentElement?.querySelector<HTMLElement>('.workbench-shell');
    const measure = () => {
      const next = measuredBounds(element, shell);
      setBounds(old => old.max === next.max && old.zoom === next.zoom ? old : next);
    };
    const sizes = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(measure);
    if (shell) sizes?.observe(shell);
    if (element.parentElement) sizes?.observe(element.parentElement);

    // Observe only the immediate layout children. Streaming a reply or
    // writing to a PTY must not cause a layout probe per token.
    const changes = new MutationObserver((records) => {
      if (records.some(record => record.target === shell)) watch();
      measure();
    });
    function watch() {
      changes.disconnect();
      changes.observe(document.documentElement, { attributeFilter: ['data-zoom'] });
      if (shell) {
        changes.observe(shell, { childList: true });
        const wrap = shell.querySelector('.workbench-scroll-wrap');
        if (wrap) changes.observe(wrap, { childList: true });
      }
    }
    watch();
    measure();
    window.addEventListener('resize', measure);
    return () => {
      changes.disconnect();
      sizes?.disconnect();
      window.removeEventListener('resize', measure);
    };
  }, [panel, shown]);
  return bounds;
}
