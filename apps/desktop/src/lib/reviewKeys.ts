import type { KeyboardEvent } from 'react';
import { getContextMenuRequest } from '../components/ContextMenu';
import { resolveKeymapAction, type EffectiveKeymap } from './keymap';
import type { HunkStep } from './reviewHunks';

export function canStepReview(pane: HTMLElement | null) {
  if (!pane?.isConnected || pane.ownerDocument.hidden || pane.isContentEditable ||
      pane.closest('[hidden], [inert], [aria-hidden="true"]') || getContextMenuRequest() ||
      pane.ownerDocument.querySelector('[aria-modal="true"], dialog[open]')) return false;
  const selection = pane.ownerDocument.getSelection();
  return !selection || selection.isCollapsed;
}

function ownsKey(event: KeyboardEvent<HTMLElement>, pane: HTMLElement, keymap?: EffectiveKeymap) {
  return event.target === pane && pane.ownerDocument.activeElement === pane &&
    !event.defaultPrevented && !event.altKey && !event.ctrlKey && !event.metaKey &&
    !event.nativeEvent.isComposing && event.keyCode !== 229 && !event.getModifierState?.('AltGraph') &&
    !event.nativeEvent.getModifierState?.('OS') && !event.nativeEvent.getModifierState?.('Super') &&
    !event.nativeEvent.getModifierState?.('Hyper') && canStepReview(pane) &&
    !(keymap && resolveKeymapAction(event, keymap));
}

/** Shifted bracket keys can produce braces on US layouts. Never claim a
 * bare brace on a different keyboard or another control's keypress. */
export function stepReviewHunk(
  event: KeyboardEvent<HTMLElement>,
  pane: HTMLElement | null,
  keymap: EffectiveKeymap | undefined,
  step: HunkStep | null,
): boolean {
  if (!step || !event.shiftKey || event.repeat || !pane) return false;
  const right = event.key === ']' || event.key === '}';
  if ((!right && event.key !== '[' && event.key !== '{') || !ownsKey(event, pane, keymap) || !step(right)) return false;
  event.preventDefault();
  event.stopPropagation();
  return true;
}

export const reviewFileKeys = {
  'aria-keyshortcuts': 'ArrowLeft ArrowRight [ ]',
  'aria-description': 'Use the left or right square bracket key for the previous or next file. Left and Right Arrow also work when the diff fits horizontally.',
};

// Preserve arrow scrolling at either edge of a wide diff. A held key used
// to read code must never carry through to a different file.
function horizontallyScrollable(pane: HTMLElement): boolean {
  // WebKit can round a fitted 519px pane to a 520px scrollWidth at
  // fractional app zoom. A real scroll offset always takes priority.
  const zoom = pane.ownerDocument.documentElement.dataset.zoom;
  const rounding = zoom && zoom !== '100' ? 1 : 0;
  const scrolls = (box: HTMLElement) =>
    box.scrollLeft !== 0 || box.scrollWidth > box.clientWidth + rounding;
  if (scrolls(pane)) return true;
  for (const box of pane.querySelectorAll<HTMLElement>('.diff-lines, .diff-hunk-head, .diff-raw')) {
    if (scrolls(box)) return true;
  }
  return false;
}

/** The surrounding panel owns scope, data freshness and open controls.
 * Only the focused diff itself can claim an ordinary file-step key. */
export function stepReviewFile(
  event: KeyboardEvent<HTMLElement>,
  pane: HTMLElement | null,
  keymap: EffectiveKeymap | undefined,
  step: (forward: boolean) => void,
): boolean {
  const bracket = event.key === '[' || event.key === ']';
  if (!bracket && event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return false;
  if (!pane || event.shiftKey || (bracket && event.repeat) || !ownsKey(event, pane, keymap)) return false;
  if (!bracket && horizontallyScrollable(pane)) return false;
  // Brackets are literal previous/next commands. Only physical arrows
  // follow the reading direction of the pane.
  const forward = bracket
    ? event.key === ']'
    : (event.key === 'ArrowRight') !== (getComputedStyle(pane).direction === 'rtl');
  event.preventDefault();
  event.stopPropagation();
  step(forward);
  return true;
}
