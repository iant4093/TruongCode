import { useLayoutEffect, useRef, type KeyboardEvent, type RefObject } from 'react';
import { getContextMenuRequest } from '../components/ContextMenu';
import { findScale } from './findDom';
import { resolveKeymapAction, type EffectiveKeymap } from './keymap';
import type { HunkStep } from './reviewHunks';

/** Only a range wholly inside this mounted diff can drive its toolbar or be
 * cleared here. Leave native selections in comments and other panes alone. */
export function reviewTextSelection(pane: HTMLElement | null): Selection | null {
  if (!pane?.isConnected || pane.closest('[hidden], [inert], [aria-hidden="true"]')) return null;
  const selection = pane.ownerDocument.getSelection();
  if (!selection || selection.rangeCount !== 1 || selection.isCollapsed) return null;
  // Split context is visible on both sides. Its duplicate old column is
  // aria-hidden so screen readers encounter only the shared anchor.
  for (const node of [selection.anchorNode, selection.focusNode]) {
    const element = node instanceof Element ? node : node?.parentElement;
    if (!element || element.closest('[data-review-diff]') !== pane ||
        !element.closest('.diff-view, .diff-raw') ||
        element.closest('[data-review-comment-ui], [hidden], [inert]')) return null;
  }
  return selection;
}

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

const lineButton = 'button[data-review-comment-button]';
type Line = HTMLButtonElement;
type Row = { old?: Line; new?: Line };

// A split hunk's removals precede its additions in the DOM. Navigate the
// displayed grid, skipping notes, missing-newline markers and hunk headers.
function indexLines(view: HTMLElement, split: boolean): Row[] {
  if (!split) return Array.from(view.querySelectorAll<Line>(lineButton), button => ({ new: button }));
  const rows: Row[] = [];
  for (const hunk of view.querySelectorAll('.diff-lines')) {
    const group = new Map<number, Row>();
    for (const button of hunk.querySelectorAll<Line>(lineButton)) {
      const line = button.parentElement!;
      const position = Number(line.style.gridRow) || group.size + 1;
      const row = group.get(position) ?? {};
      if (line.dataset.reviewColumn === 'old') row.old = button;
      else row.new = button;
      group.set(position, row);
    }
    for (const [, row] of [...group].sort(([a], [b]) => a - b)) rows.push(row);
  }
  return rows;
}

function revealLine(button: Line) {
  const pane = button.closest<HTMLElement>('[data-review-diff]');
  if (!pane) return;
  // At low heights the panel scrolls as a whole. Native nearest scrolling
  // doesn't account for the sticky file heading above the first visible row.
  button.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
  const frame = getComputedStyle(pane).overflowY === 'visible' ? pane.closest<HTMLElement>('.review-panel') : pane;
  if (!frame) return;
  const heading = pane.querySelector('.review-diff-head')?.getBoundingClientRect();
  const top = button.getBoundingClientRect().top;
  if (heading && top < heading.bottom) {
    frame.scrollTop -= Math.ceil((heading.bottom - top) / findScale(frame, frame.getBoundingClientRect()));
  }
}

/** One Tab stop per displayed patch. Moving it must not re-render thousands
 * of tokenized lines. Build a row index only on the first navigation key. */
export function useReviewLines(view: RefObject<HTMLElement | null>, owner: symbol, split: boolean) {
  const cursor = useRef<Line | null>(null);
  const rows = useRef<Row[] | null>(null);
  useLayoutEffect(() => { rows.current = null; }, [owner, split]);
  useLayoutEffect(() => {
    const first = view.current?.querySelector<Line>(lineButton);
    if (!first) return;
    first.tabIndex = 0;
    cursor.current = first;
    return () => {
      const active = cursor.current;
      cursor.current = null;
      if (!active) return;
      active.tabIndex = -1;
      if (active === active.ownerDocument.activeElement) active.blur();
    };
  }, [owner, view]);
  return {
    focus(button: Line) {
      if (cursor.current !== button) {
        if (cursor.current) cursor.current.tabIndex = -1;
        cursor.current = button;
        button.tabIndex = 0;
      }
      revealLine(button);
    },
    key(event: KeyboardEvent<Line>, enabled: boolean, keymap?: EffectiveKeymap) {
      const button = event.currentTarget;
      const { key } = event;
      if (!enabled || event.shiftKey || !view.current || button !== cursor.current || !ownsKey(event, button, keymap)) return;
      const comment = key === 'c' || key === 'C' || key === 'Enter';
      const horizontal = split && (key === 'ArrowLeft' || key === 'ArrowRight');
      if (!comment && !horizontal && !['Home', 'End', 'PageUp', 'PageDown', 'ArrowUp', 'ArrowDown'].includes(key)) return;
      event.preventDefault();
      event.stopPropagation();
      if (comment) {
        if (!event.repeat) button.click();
        return;
      }
      const list = rows.current ??= indexLines(view.current, split);
      const at = list.findIndex(row => row.old === button || row.new === button);
      if (at < 0) return;
      const current = list[at];
      const old = horizontal ? (key === 'ArrowLeft') !== (getComputedStyle(button).direction === 'rtl') : current.old === button;
      const step = key === 'PageUp' ? -20 : key === 'PageDown' ? 20 : key === 'ArrowUp' ? -1 : 1;
      const target = horizontal ? current : key === 'Home' ? list[0] : key === 'End' ? list[list.length - 1]
        : list[Math.max(0, Math.min(list.length - 1, at + step))];
      const next = old ? target.old ?? target.new : target.new ?? target.old;
      if (next && next !== button && view.current.contains(next)) next.focus({ preventScroll: true });
    },
  };
}

// WebKit can skip native buttons when tabbing. Enter from the focused diff
// enters line navigation, separate from Enter to start a comment.
export function enterReviewLines(event: KeyboardEvent<HTMLElement>, pane: HTMLElement, keymap?: EffectiveKeymap) {
  if (event.key !== 'Enter' || event.repeat || event.shiftKey || !ownsKey(event, pane, keymap)) return false;
  const cursor = pane.querySelector<Line>(lineButton + '[tabindex="0"]');
  // An explicit hunk jump may have left the cursor behind in an earlier
  // hunk. Enter the displayed hunk without undoing that navigation.
  const hunk = pane.querySelector('.diff-hunk-head[data-review-hunk-current]')?.parentElement;
  const button = hunk && !hunk.contains(cursor) ? hunk.querySelector<Line>(lineButton) : cursor;
  if (!button) return false;
  event.preventDefault();
  event.stopPropagation();
  button.focus({ preventScroll: true });
  return true;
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
