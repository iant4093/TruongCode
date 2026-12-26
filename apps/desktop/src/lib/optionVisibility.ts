/** Scrolling out of view must not restore a default action for Enter. */
export const SCROLLED_AWAY = Symbol('scrolled away');

/** A keyboard action requires a visible option inside its own listbox.
 * Compare viewport coordinates so non-default UI zoom and clipped panes
 * use the same units. Allow one pixel for fractional scroll positions. */
export function optionInView(row: Element | null | undefined, selected = false, pane?: Element | null) {
  const list = row?.closest('[role="listbox"]');
  if (!row?.isConnected || !list || document.hidden || row.closest('[hidden],[inert],[aria-hidden="true"],[aria-disabled="true"]') ||
      (selected && row.getAttribute('aria-selected') !== 'true')) return false;
  const box = row.getBoundingClientRect();
  const view = list.getBoundingClientRect();
  const clip = pane?.getBoundingClientRect();
  return box.top >= Math.max(0, view.top, clip?.top ?? 0) - 1 &&
    box.bottom <= Math.min(window.innerHeight, view.bottom, clip?.bottom ?? window.innerHeight) + 1;
}
