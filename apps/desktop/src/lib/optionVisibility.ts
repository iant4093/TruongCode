/** Scrolling out of view must not restore a default action for Enter. */
export const SCROLLED_AWAY = Symbol('scrolled away');

/** A keyboard action requires a visible option inside its own listbox.
 * Compare viewport coordinates so non-default UI zoom and clipped panes
 * use the same units. Allow one pixel for fractional scroll positions. */
export function optionInView(row: Element | null | undefined, selected = false, pane?: Element | null,
  footerTop?: number) {
  const list = row?.closest('[role="listbox"]');
  if (!row?.isConnected || !list || document.hidden || row.closest('[hidden],[inert],[aria-hidden="true"],[aria-disabled="true"]') ||
      (selected && row.getAttribute('aria-selected') !== 'true')) return false;
  const box = row.getBoundingClientRect();
  const view = list.getBoundingClientRect();
  const clip = pane?.getBoundingClientRect();
  return box.top >= Math.max(0, view.top, clip?.top ?? 0) - 1 &&
    box.bottom <= Math.min(window.innerHeight, view.bottom, clip?.bottom ?? Infinity, footerTop ?? Infinity) + 1;
}

/** Re-enter a manually scrolled list at the near edge of the visible rows.
 * Use the logical index across groups and virtual windows, never the DOM
 * position. This only moves the cursor. Activation checks the choice again. */
export function visibleOptionAtEdge(list: HTMLElement | null, step: 1 | -1, footerTop?: number, pane?: Element | null): number {
  if (!list) return -1;
  const rows = list.querySelectorAll<HTMLElement>('[role="option"][data-choice-index]');
  for (let i = step === 1 ? 0 : rows.length - 1; i >= 0 && i < rows.length; i += step) {
    const row = rows[i];
    const index = Number(row.dataset.choiceIndex);
    if (Number.isSafeInteger(index) && index >= 0 && row.closest('[role="listbox"]') === list &&
        optionInView(row, false, pane, footerTop)) {
      return index;
    }
  }
  return -1;
}
