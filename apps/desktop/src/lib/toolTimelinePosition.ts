function zoomOf(scroller: HTMLElement, viewport: DOMRect) {
  return scroller.currentCSSZoom || (scroller.offsetWidth && viewport.width / scroller.offsetWidth) || 1;
}

// Browsers may count a control under a sticky row as visible when tabbing
// backwards. Correct only that overlap, never subsequent manual scrolling.
export function revealFocusedTool(steps: HTMLElement, control: HTMLElement) {
  const heading = steps.previousElementSibling;
  if (!heading || !control.matches(':focus-visible') || !steps.contains(control) ||
      getComputedStyle(heading).position !== 'sticky') return;
  const scroller = steps.closest<HTMLElement>('.workbench-scroll');
  if (!scroller || scroller.closest('[inert], [hidden]')) return;
  const row = heading.getBoundingClientRect();
  const focus = control.getBoundingClientRect();
  if (focus.bottom <= row.top || focus.top >= row.bottom) return;
  const scale = zoomOf(scroller, scroller.getBoundingClientRect());
  scroller.scrollTop -= (row.bottom - focus.top) / scale + 4;
}

export function pinnedToolRow(button: HTMLButtonElement) {
  const heading = button.closest<HTMLElement>('.tool-summary-row');
  const group = heading?.parentElement;
  const scroller = group?.closest<HTMLElement>('.workbench-scroll');
  if (!heading || !group || !scroller || getComputedStyle(heading).position !== 'sticky') return null;
  const viewport = scroller.getBoundingClientRect();
  const row = heading.getBoundingClientRect();
  if (group.getBoundingClientRect().top >= row.top || row.bottom <= viewport.top || row.top >= viewport.bottom) {
    return null;
  }
  return { scroller, viewport, heading, group, row };
}

/**
 * Keep a manually collapsed, pinned group at the same place in the transcript.
 * Ordinary scrolling is entirely CSS-driven. Capture the actual heading (not
 * the off-screen start of the group) before its details leave the DOM.
 */
export function pinnedToolHeading(button: HTMLButtonElement): (() => void) | null {
  const pinned = pinnedToolRow(button);
  if (!pinned) return null;
  const { scroller, viewport, heading, group, row } = pinned;
  // When the heading is on its way out, keep the whole control reachable.
  const offset = Math.max(0, row.top - viewport.top);
  return () => {
    if (!button.isConnected || button.getAttribute('aria-expanded') !== 'false' ||
        !scroller.contains(group) || !group.contains(button) || button.closest('[inert], [hidden]')) return;
    const next = scroller.getBoundingClientRect();
    const after = heading.getBoundingClientRect();
    if (!next.height || !after.height) return;
    scroller.scrollTop += (after.top - next.top - offset) / zoomOf(scroller, next);
  };
}
