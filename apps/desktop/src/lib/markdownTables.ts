interface Scrollport {
  table: HTMLTableElement;
  extent: number;
  width: number;
  rtl: boolean;
}

function edges({ table, extent, rtl }: Scrollport) {
  if (!extent) return;
  const x = (rtl ? extent : 0) + table.scrollLeft;
  const hint = x <= 1 ? 'right' : x >= extent - 1 ? 'left' : 'both';
  if (table.dataset.tableFade !== hint) table.dataset.tableFade = hint;
}

function measure(table: HTMLTableElement): Scrollport {
  const width = table.clientWidth;
  const overflow = table.scrollWidth - width;
  // At fractional zoom the rounded scroll and client boxes can disagree.
  const extent = width && overflow > 1 ? overflow : 0;
  return { table, width, extent, rtl: !!extent && getComputedStyle(table).direction === 'rtl' };
}

function apply(port: Scrollport) {
  const { table, extent } = port;
  if (extent) {
    if (table.tabIndex !== 0) {
      table.tabIndex = 0;
      table.setAttribute('aria-keyshortcuts', 'ArrowLeft ArrowRight Home End');
      table.setAttribute('aria-description', 'Scroll with Left and Right. Home and End jump to the first and last columns.');
    }
    edges(port);
  } else if (table.hasAttribute('tabindex')) {
    // Removing focusability under a reader can drop focus back to the body.
    if (table === table.ownerDocument.activeElement) table.tabIndex = -1;
    else table.removeAttribute('tabindex');
    table.removeAttribute('aria-keyshortcuts');
    table.removeAttribute('aria-description');
    delete table.dataset.tableFade;
  }
}

/** The native table stays the scrollport used by Find and text selection.
 * Observe the header too, since its intrinsic width can change with fonts. */
export function observeMarkdownTables(root: HTMLElement) {
  const tables = [...root.querySelectorAll('table')];
  if (!tables.length) return;
  const ports = new Map<HTMLTableElement, Scrollport>();
  const controller = new AbortController();
  const { signal } = controller;
  function resize() {
    if (signal.aborted) return;
    for (const port of tables.map(measure)) {
      ports.set(port.table, port);
      apply(port);
    }
  }
  const observer = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(resize);
  for (const table of tables) {
    observer?.observe(table);
    if (table.tHead) observer?.observe(table.tHead);
  }
  if (!observer) {
    window.addEventListener('resize', resize, { signal });
    resize();
  }
  root.addEventListener('scroll', (event) => {
    const port = event.target instanceof HTMLTableElement && ports.get(event.target);
    if (port) edges(port);
  }, { capture: true, passive: true, signal });
  root.addEventListener('focusout', (event) => {
    const table = event.target;
    if (table instanceof HTMLTableElement && table.getAttribute('tabindex') === '-1') {
      table.removeAttribute('tabindex');
    }
  }, { signal });
  root.addEventListener('keydown', (event) => {
    const table = event.target;
    if (!(table instanceof HTMLTableElement) || table !== table.ownerDocument.activeElement ||
        event.defaultPrevented || event.isComposing || event.keyCode === 229 ||
        event.altKey || event.ctrlKey || event.metaKey || event.shiftKey ||
        table.ownerDocument.getSelection()?.isCollapsed === false) return;
    const port = ports.get(table);
    if (!port?.extent) return;
    const { width, extent, rtl } = port;
    const step = Math.ceil(width * 0.75);
    let next: number;
    switch (event.key) {
      case 'Home': next = 0; break;
      case 'End': next = rtl ? -extent : extent; break;
      case 'ArrowLeft': next = table.scrollLeft - step; break;
      case 'ArrowRight': next = table.scrollLeft + step; break;
      default: return;
    }
    event.preventDefault();
    event.stopPropagation();
    table.scrollLeft = Math.max(rtl ? -extent : 0, Math.min(rtl ? 0 : extent, next));
  }, { signal });
  return () => {
    controller.abort();
    observer?.disconnect();
  };
}
