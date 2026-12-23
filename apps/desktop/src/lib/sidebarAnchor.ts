/** Keep a visible session in the same place across a single list update.
 * Layout reads are limited to a visible control, the hovered row, or up to
 * five points inside the scroller. No offscreen history walk on a poll. */
const row = '.session-row-wrap[data-session-owner]';
const unavailable = '[hidden], [inert], [aria-hidden="true"], [data-pin-dragging]';
const primary = ':scope > button[data-session-id]';
const actions = ':scope > button.session-row-actions';

// Integer-only scroll positions must not compound a subpixel error on every
// insertion. A user scroll or larger geometry change starts a fresh offset.
const alignment = new WeakMap<HTMLElement, { scrollTop: number; offset: number }>();

interface Place {
  node: HTMLElement;
  owner: string;
  offset: number;
  target: number;
}

export interface SidebarPlace {
  list: HTMLElement;
  points: Place[];
  control?: typeof primary | typeof actions;
}

function visible(node: HTMLElement) {
  return !node.closest(unavailable) && (!node.checkVisibility || node.checkVisibility({ checkVisibilityCSS: true }));
}

export function readSidebarPlace(list: HTMLElement): SidebarPlace | null {
  const doc = list.ownerDocument;
  if (doc.hidden || !list.isConnected || !visible(list)) return null;
  const viewport = list.getBoundingClientRect();
  if (!viewport.height || !viewport.width) return null;
  const points: Place[] = [];
  function capture(element: Element | null) {
    const node = element?.closest<HTMLElement>(row);
    if (!node || !list.contains(node) || !node.dataset.sessionOwner ||
        points.some(p => p.node === node) || !visible(node)) return false;
    const rect = node.getBoundingClientRect();
    if (!rect.height || rect.bottom <= viewport.top || rect.top >= viewport.bottom) return false;
    const offset = rect.top - viewport.top;
    const previous = alignment.get(node);
    const target = previous?.scrollTop === list.scrollTop && Math.abs(previous.offset - offset) <= 2
      ? previous.offset : offset;
    points.push({ node, owner: node.dataset.sessionOwner, offset, target });
    return true;
  }
  const focus = doc.activeElement;
  if (focus instanceof HTMLButtonElement && list.contains(focus) && capture(focus)) {
    const control = focus.classList.contains('session-row-actions') ? actions : primary;
    return { list, points, control };
  }
  if (capture(list.querySelector(row + ':hover'))) return { list, points };
  if (list.scrollTop <= 0 || !doc.elementFromPoint) return null;
  const x = viewport.left + viewport.width / 2;
  for (const fraction of [0.1, 0.3, 0.5, 0.7, 0.9]) {
    capture(doc.elementFromPoint(x, viewport.top + viewport.height * fraction));
  }
  return points.length ? { list, points } : null;
}

export function restoreSidebarPlace(place: SidebarPlace, restoreFocus: boolean) {
  const { list, points, control } = place;
  const doc = list.ownerDocument;
  if (doc.hidden || !list.isConnected || !visible(list)) return;
  const viewport = list.getBoundingClientRect();
  if (!viewport.height || !viewport.width) return;
  const offsets: number[] = [];
  let button: HTMLButtonElement | null = null;
  let remounted: HTMLElement[] | undefined;
  for (const { node, owner, offset, target } of points) {
    let current = node;
    if (!list.contains(node)) {
      // Section moves remount the row. Refuse ambiguous or reused ids.
      remounted ??= [...list.querySelectorAll<HTMLElement>(row)];
      const matches = remounted.filter(el => el.dataset.sessionOwner === owner);
      if (matches.length !== 1) continue;
      current = matches[0];
    }
    if (current.dataset.sessionOwner !== owner || !visible(current)) continue;
    const rect = current.getBoundingClientRect();
    if (!rect.height) continue;
    const next = rect.top - viewport.top;
    offsets.push(next === offset ? 0 : next - target);
    if (control) button = current.querySelector<HTMLButtonElement>(control);
  }
  if (!offsets.length) return;
  // A single row promoted out of the middle of a viewport must not yank
  // the list to its new section. Use the median of the surviving points.
  offsets.sort((a, b) => a - b);
  const middle = Math.floor(offsets.length / 2);
  const delta = offsets.length % 2 ? offsets[middle]
    : Math.abs(offsets[middle]) <= Math.abs(offsets[middle - 1]) ? offsets[middle] : offsets[middle - 1];
  const zoom = list.currentCSSZoom || (list.offsetHeight && viewport.height / list.offsetHeight) || 1;
  if (Math.abs(delta / zoom) >= 0.5) {
    const limit = Math.max(0, list.scrollHeight - list.clientHeight);
    // WebKit truncates fractional offsets rather than rounding. A 48 px
    // row at 120% zoom can measure 47.98 layout pixels after scaling back.
    const next = Math.max(0, Math.min(limit, Math.round(list.scrollTop + delta / zoom)));
    list.scrollTop = next;
    // At reduced zoom, WebKit can round down again on conversion to a
    // physical pixel. Correct a missed whole layout pixel synchronously.
    if (zoom < 1 && next - list.scrollTop >= 1 && next < limit) list.scrollTop = next + 1;
    const top = list.scrollTop;
    for (const point of points) alignment.set(point.node, { scrollTop: top, offset: point.target });
  }
  if (restoreFocus && button && !button.disabled && doc.activeElement === doc.body &&
      doc.hasFocus() && visible(button) && !doc.querySelector('[aria-modal="true"], [role="menu"], dialog[open]')) {
    button.focus({ preventScroll: true });
  }
}
