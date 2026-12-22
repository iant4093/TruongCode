import type { MouseEvent } from 'react';

/**
 * A search row also contains independent buttons, so it can't itself be a
 * label. Only the frame and its decorations act like one. Leaving the input's
 * own mouse events alone keeps native caret placement and drag selection.
 */
export function focusFilterField(event: MouseEvent<HTMLDivElement>) {
  if (event.defaultPrevented || event.button !== 0 || event.ctrlKey || event.altKey || event.metaKey || event.shiftKey) return;
  const frame = event.currentTarget;
  const target = event.target;
  if (target !== frame && (!(target instanceof Element) ||
      target.closest('svg[aria-hidden="true"], kbd[aria-hidden="true"], .palette-scope')?.parentElement !== frame)) return;
  const field = frame.querySelector<HTMLInputElement>(':scope > input:enabled');
  if (!field || field.closest('[inert], [hidden], [aria-hidden="true"], [aria-disabled="true"]')) return;
  // Prevent the default mousedown blur even if focus is already here. A
  // blur would end IME composition and cancel a shortcut being recorded.
  if (field.ownerDocument.activeElement === field) {
    event.preventDefault();
  } else if (!field.readOnly) {
    event.preventDefault();
    field.focus({ preventScroll: true });
  }
}
