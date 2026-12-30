import { useLayoutEffect, useState, type RefObject } from 'react';

type Rail = 'sidebar' | 'preview' | 'dock';

function windowWidth() {
  return typeof window === 'undefined' || !Number.isFinite(window.innerWidth) ? 1440 : window.innerWidth;
}

/**
 * Pointer coordinates are in viewport pixels. The grid and both stored
 * widths are in logical CSS pixels inside the zoomed app frame. Measure the
 * available column instead of guessing the cost of captions, gutters or the
 * current sidebar. The overlay breakpoint still uses the window's width.
 */
export function useWorkspaceDockLayout(ref: RefObject<HTMLElement | null>, rail: Rail, active: boolean) {
  const [layout, setLayout] = useState(() => ({ viewport: windowWidth(), room: windowWidth(), scale: 1, height: 0 }));
  useLayoutEffect(() => {
    const element = ref.current;
    if (!element) return;
    const frame = element.closest<HTMLElement>('.app-window-frame');
    const column = element.closest<HTMLElement>('.workspace-body');
    const dock = rail === 'dock' ? element.querySelector<HTMLElement>('.workspace-dock-body') : null;
    let disposed = false;
    const measure = () => {
      if (disposed) return;
      const viewport = windowWidth();
      const root = frame ?? element;
      const scale = root.currentCSSZoom ||
        (root.offsetWidth && root.getBoundingClientRect().width / root.offsetWidth) || 1;
      // The sidebar also exists before the chat mounts, and survives when
      // switching views. Never hold the previous view's column across resizes.
      const body = column ?? frame?.querySelector<HTMLElement>('.workspace-body');
      const available = body?.getBoundingClientRect().width;
      // Include the actual rail when computing its own maximum so dragging
      // it cannot feed its changing width back into that maximum.
      const width = available && rail !== 'preview'
        ? available + (rail === 'sidebar' ? element.getBoundingClientRect().width : 0)
        : frame?.getBoundingClientRect().width || viewport;
      const room = Math.floor(width / scale + 0.001);
      const height = dock?.clientHeight ?? 0;
      setLayout((last) => last.viewport === viewport && last.room === room && last.scale === scale && last.height === height
        ? last : { viewport, room, scale, height });
    };
    const observer = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(measure);
    // Reading the hidden dock here can force a second layout of the entire
    // transcript. Its first observer delivery is sufficient until it opens.
    if (rail !== 'dock' || active || !observer) measure();
    if (frame) observer?.observe(frame);
    if (column) observer?.observe(column);
    if (dock) observer?.observe(dock);
    window.addEventListener('resize', measure);
    return () => {
      disposed = true;
      observer?.disconnect();
      window.removeEventListener('resize', measure);
    };
  }, [ref, rail, active]);
  return layout;
}
