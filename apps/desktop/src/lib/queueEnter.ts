/** The keyboard shortcut can ask the current queue for a preview, never
 * confirm a send or choose a substitute for a missing first prompt. */
export type ReviewFirstQueued = (field: HTMLTextAreaElement) => void;

export function queueEnterKey(event: KeyboardEvent) {
  return event.key === 'Enter' && (event.code === 'Enter' || event.code === 'NumpadEnter') &&
    !event.repeat && !event.isComposing && event.keyCode !== 229 && !event.altKey &&
    !event.metaKey && !event.ctrlKey && !event.shiftKey && !event.getModifierState('AltGraph');
}

export function canReviewFromField(field: HTMLTextAreaElement) {
  if (field.value || field.disabled || field.readOnly || field.dataset.composing || !field.isConnected ||
      document.hidden || !document.hasFocus() || field.closest('[inert],[hidden],[aria-hidden="true"]') ||
      field.checkVisibility?.({ visibilityProperty: true, opacityProperty: true }) === false ||
      document.querySelector('[aria-modal="true"], [role="menu"]')) return false;
  // An editor can retain keyboard focus beneath an expanded panel. Require
  // the visible input itself before opening a different prompt for review.
  if (!document.elementFromPoint) return true;
  const box = field.getBoundingClientRect();
  return box.width > 0 && box.height > 0 &&
    document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2) === field;
}
