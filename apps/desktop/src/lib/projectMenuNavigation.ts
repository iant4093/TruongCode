import { useLayoutEffect, useRef, type FocusEvent, type KeyboardEvent, type MouseEvent, type RefObject } from 'react';

type Item = HTMLButtonElement;

// Checkouts have a scrollable list *inside* a scrollable popover. Account
// for both clips and the viewport, including after a resize or wheel scroll.
function bounds(list: HTMLElement) {
  const box = list.getBoundingClientRect();
  const outer = list.parentElement?.closest('.project-menu')?.getBoundingClientRect() ?? box;
  return { top: Math.max(0, box.top, outer.top), bottom: Math.min(window.innerHeight, box.bottom, outer.bottom) };
}

function reveal(item: Item) {
  item.focus({ preventScroll: true });
  item.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
}

function recoverHidden(list: HTMLElement, item: Item) {
  const { top, bottom } = bounds(list);
  const row = item.getBoundingClientRect();
  // Allow a CSS pixel of rounding at fractional zoom. A sliver of a nested
  // list peeking past the outer popover is not a visible checkout.
  if (row.top >= top - 1 && row.bottom <= bottom + 1) return false;
  reveal(item);
  return true;
}

function page(list: HTMLElement, items: Item[], active: number, step: 1 | -1) {
  if (active < 0) return step > 0 ? items[0] : items[items.length - 1];
  const { top, bottom } = bounds(list);
  const row = items[active].getBoundingClientRect();
  const y = Math.min(bottom, Math.max(top, row.top));
  const goal = y + step * Math.max(0, bottom - top - row.height);
  let next = active;
  let distance = Infinity;
  // Rows can differ in height or be separated by headers and disabled rows.
  for (let i = active + step; items[i]; i += step) {
    const delta = Math.abs(items[i].getBoundingClientRect().top - goal);
    if (delta >= distance) break;
    distance = delta;
    next = i;
  }
  return items[next];
}

function fold(value: string) {
  return value.normalize().toLowerCase().replaceAll('\\', '/');
}

function match(items: Item[], start: number, prefix: string) {
  let pathMatch: Item | undefined;
  for (let i = 0; i < items.length; i++) {
    const item = items[(i + start) % items.length];
    const path = item.dataset.projectPath ?? item.dataset.worktreePath;
    if (!path) continue; // Skip scope and action buttons.
    const name = item.querySelector('.project-menu-name')?.textContent ?? '';
    if (fold(name).startsWith(prefix)) return item;
    const full = fold(path);
    if (full.startsWith(prefix) || full.includes('/' + prefix)) pathMatch ??= item;
  }
  return pathMatch;
}

/** Attach only to the project menu or the checkout list, never the worktree form. */
export function useProjectMenuNavigation(
  listRef: RefObject<HTMLDivElement | null>,
  rows: readonly unknown[] | undefined,
  locked: boolean,
) {
  const typed = useRef({ at: 0, text: '' });
  const focused = useRef<HTMLElement | null>(null);

  // Reordering keyed rows can drop focus to the document. Restore only
  // that exact item. A withdrawn row must never pass Enter to its neighbor.
  useLayoutEffect(() => {
    typed.current.text = '';
    const list = listRef.current;
    const item = focused.current;
    if (!list || !item || document.activeElement !== document.body) return;
    const target = !locked && list.contains(item) && !item.matches(':disabled') ? item : list;
    target.focus({ preventScroll: true });
  }, [listRef, rows, locked]);

  function onFocus(event: FocusEvent<HTMLDivElement>) {
    focused.current = event.target;
  }

  function onBlur(event: FocusEvent<HTMLDivElement>) {
    if (event.relatedTarget instanceof Node && !event.currentTarget.contains(event.relatedTarget)) {
      focused.current = null;
      typed.current.text = '';
    }
  }

  function typeahead(list: HTMLElement, target: EventTarget, key: string) {
    const at = performance.now();
    const previous = at - typed.current.at < 800 ? typed.current.text : '';
    const extend = previous.length > 0 && previous.length < 128;
    // Space normally activates a button, but typing "River Docs" should
    // never open the first "River" checkout partway through the name.
    if (key === ' ' && !extend) return false;
    const items = Array.from(list.querySelectorAll<Item>('button:enabled'));
    const active = target instanceof HTMLButtonElement ? items.indexOf(target) : -1;
    const letter = fold(key);
    let text = extend ? fold(previous + letter) : letter;
    let next = match(items, extend ? Math.max(0, active) : active + 1, text);
    if (!next && previous === letter) {
      // Repeating an initial cycles matches unless it spells a real prefix.
      text = letter;
      next = match(items, active + 1, text);
    }
    typed.current = { at, text: next ? text : '' };
    if (next) reveal(next);
    return !!next || key !== ' ';
  }

  function onKeyDown(event: KeyboardEvent<HTMLDivElement>) {
    if (event.defaultPrevented || event.nativeEvent.isComposing || event.keyCode === 229) return;
    const { currentTarget: list, target, key } = event;
    const modified = event.ctrlKey || event.metaKey || event.altKey || event.getModifierState('AltGraph');
    if (!modified && [...key].length === 1 && (event.repeat || typeahead(list, target, key))) {
      event.preventDefault();
      event.stopPropagation();
      return;
    }
    if (key === 'Enter' || key === ' ') {
      typed.current.text = '';
      // A wheel scroll or a reordered list can leave the focused workspace
      // offscreen. Reveal that exact row first and require a fresh keypress.
      if (event.repeat || !(target instanceof HTMLButtonElement) || recoverHidden(list, target)) {
        event.preventDefault();
        event.stopPropagation();
      }
      return;
    }
    if (modified || event.shiftKey ||
        !['ArrowDown', 'ArrowUp', 'Home', 'End', 'PageUp', 'PageDown'].includes(key)) return;
    event.preventDefault();
    event.stopPropagation();
    typed.current.text = '';
    const items = Array.from(list.querySelectorAll<Item>('button:enabled'));
    if (!items.length) return;
    const active = target instanceof HTMLButtonElement ? items.indexOf(target) : -1;
    const step = key === 'ArrowDown' || key === 'PageDown' ? 1 : -1;
    if (key === 'PageDown' || key === 'PageUp') reveal(page(list, items, active, step));
    else if (key === 'Home' || key === 'End') reveal(items[key === 'Home' ? 0 : items.length - 1]);
    else if (active < 0) reveal(items[step > 0 ? 0 : items.length - 1]);
    else reveal(items[(active + step + items.length) % items.length]);
  }

  function onClickCapture(event: MouseEvent<HTMLDivElement>) {
    typed.current.text = '';
    // Space dispatches its click on keyup. Recheck after the intervening
    // scroll or layout change, without blocking a visible pointer target.
    if (!event.detail && event.target instanceof HTMLButtonElement && recoverHidden(event.currentTarget, event.target)) {
      event.preventDefault();
      event.stopPropagation();
    }
  }

  return { onFocus, onBlur, onKeyDown, onClickCapture };
}
