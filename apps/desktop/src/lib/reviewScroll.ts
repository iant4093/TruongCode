/** Test a scrollable review whose last child contains its final text.
 * At fractional zoom, scrollHeight and clientHeight round to integers
 * independently of scrollTop. Chromium can stop 1.5 CSS pixels short.
 * Accept that last fraction only if the final content is actually visible. */
export function reviewAtEnd(node: HTMLElement | null): boolean {
  if (!node) return false;
  const remaining = node.scrollHeight - node.clientHeight - node.scrollTop;
  if (remaining <= 1) return true;
  if (!(remaining < 2) || node.scrollTop <= 0 || node.clientHeight <= 0) return false;

  const zoom = node.currentCSSZoom ||
    Number(node.ownerDocument.documentElement.style.getPropertyValue('--ui-zoom')) || 1;
  if (Number.isInteger(zoom) && Number.isInteger(node.ownerDocument.defaultView?.devicePixelRatio ?? 1)) return false;
  const tail = node.lastElementChild;
  if (!(tail instanceof HTMLElement) || !tail.isConnected || tail.closest('[hidden],[inert],[aria-hidden="true"]') ||
      tail.scrollHeight > tail.clientHeight || tail.checkVisibility?.({ checkOpacity: true, checkVisibilityCSS: true }) === false) {
    return false;
  }

  const frame = node.getBoundingClientRect();
  const content = tail.getBoundingClientRect();
  const bottom = Math.min(frame.bottom, frame.top + (node.clientTop + node.clientHeight) * zoom);
  return frame.width > 0 && content.width > 0 && content.height > 0 &&
    content.right > frame.left && content.left < frame.right &&
    content.bottom > frame.top + node.clientTop * zoom && content.bottom <= bottom;
}
