import { useLayoutEffect, useRef, useState, type MouseEvent } from 'react';
import type { WorkspaceFileMatch } from '../contract';
import { matchesFileLabel } from './filePathCopy';
import { validTabPath } from './fileTabs';

export function validFileResults(rows: WorkspaceFileMatch[], limit: number) {
  return Array.isArray(rows) && rows.length <= limit &&
    rows.every(row => matchesFileLabel(row) && validTabPath(row.path)) &&
    new Set(rows.map(row => row.path)).size === rows.length;
}

function current(item: HTMLElement, path: string) {
  return item.isConnected && !document.hidden &&
    !item.closest('[hidden],[inert],[aria-disabled="true"],[aria-busy="true"]') &&
    item.getAttribute('aria-selected') === 'true' && (item.dataset.filterPath ?? item.dataset.path) === path;
}

function visible(list: HTMLElement, row: HTMLElement) {
  const view = list.getBoundingClientRect();
  const box = row.getBoundingClientRect();
  return box.top >= Math.max(0, view.top) - 1 && box.bottom <= Math.min(window.innerHeight, view.bottom) + 1;
}

/**
 * A new search starts at the first file. After that follow the exact path,
 * even when the first row was selected implicitly. A removed or scrolled-away
 * selection stays empty until a deliberate move, click or search edit.
 */
export function useFileFilterNavigation(owner: object, files: readonly WorkspaceFileMatch[], ready: boolean) {
  const list = useRef<HTMLDivElement>(null);
  const fit = useRef<(() => boolean) | null>(null);
  const pointer = useRef<{ x: number; y: number } | null>(null);
  const [choice, setChoice] = useState<{ owner: object; path: string | null }>();
  const prior = choice?.owner === owner ? choice.path : undefined;
  const index = !ready || !files.length ? -1 : prior === undefined ? 0 :
    files.findIndex(file => file.path === prior);
  const path = files[index]?.path;

  useLayoutEffect(() => {
    if (!ready) return;
    if (prior !== path && prior !== null) setChoice({ owner, path: path ?? null });
  }, [owner, prior, path, ready]);

  useLayoutEffect(() => {
    const view = list.current;
    const item = view?.children[index];
    if (!path || !view || !(item instanceof HTMLElement)) return;
    item.scrollIntoView?.({ block: 'nearest' });

    // The first saved tab can shorten the list while its viewer has focus.
    // Keep a previously visible choice only if the scroll position is still
    // ours. A wheel can move it before React receives the scroll event.
    let height = 0;
    let top = 0;
    const adjust = () => {
      if (fit.current !== adjust || view.children[index] !== item) return false;
      const next = view.clientHeight;
      const shrink = next > 0 && next < height && view.scrollTop === top;
      height = 0;
      if (!current(item, path)) return false;
      if (shrink) {
        const bounds = view.getBoundingClientRect();
        const row = item.getBoundingClientRect();
        if (row.height > 0 && row.height <= bounds.height && row.bottom > bounds.bottom + 1) {
          const scale = view.currentCSSZoom || bounds.height / next;
          view.scrollTop += Math.ceil((row.bottom - bounds.bottom) / scale);
        }
      }
      if (!visible(view, item)) return false;
      height = next;
      top = view.scrollTop;
      return true;
    };
    fit.current = adjust;
    adjust();
    const observer = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(adjust);
    observer?.observe(view);
    return () => {
      fit.current = null;
      observer?.disconnect();
    };
  }, [index, path, owner]);

  function select(i: number) {
    if (ready && files[i] && files[i].path !== prior) setChoice({ owner, path: files[i].path });
  }

  function hovered(event: MouseEvent, i: number) {
    // WebKit can fire mousemove under a stationary pointer when the list
    // scrolls. A wheel or a fresh search result is not a new selection.
    if (pointer.current?.x === event.clientX && pointer.current.y === event.clientY) return;
    pointer.current = { x: event.clientX, y: event.clientY };
    select(i);
  }

  function move(key: string) {
    const view = list.current;
    if (!ready || !view || !files.length) return;
    const down = key === 'ArrowDown' || key === 'PageDown';
    const page = key === 'PageDown' || key === 'PageUp';
    if (index < 0 || page) {
      const shown: number[] = [];
      for (let i = 0; i < view.children.length; i++) {
        const item = view.children[i];
        if (item instanceof HTMLElement && visible(view, item)) shown.push(i);
      }
      if (index < 0) {
        const first = shown[0] ?? 0;
        const last = shown.at(-1) ?? files.length - 1;
        select(key === 'PageDown' || key === 'ArrowUp' ? last : first);
      } else {
        const step = Math.max(1, shown.length - 1);
        const next = Math.min(files.length - 1, Math.max(0, index + (down ? step : -step)));
        // Keep the selected row at its viewport offset when paging. Both
        // offsets use the same CSS scale as scrollTop at non-default zoom.
        const from = view.children[index];
        const to = view.children[next];
        if (from instanceof HTMLElement && to instanceof HTMLElement && shown.includes(index)) {
          view.scrollTop += to.offsetTop - from.offsetTop;
        }
        select(next);
      }
    } else select((index + (down ? 1 : -1) + files.length) % files.length);
  }

  function target() {
    const view = list.current;
    const item = view?.children[index];
    if (!view || !path || !(item instanceof HTMLElement) || !current(item, path)) return null;
    // A keyboard activation can also beat the resize notification.
    if (fit.current ? fit.current() : visible(view, item)) return item;
    setChoice({ owner, path: null });
    return null;
  }

  return { list, index, select, move, target, hovered, onScroll: () => { target(); } };
}
