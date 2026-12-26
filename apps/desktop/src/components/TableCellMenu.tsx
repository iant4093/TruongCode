import { Copy } from 'lucide-react';
import { useEffect, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent, type MouseEvent, type RefObject } from 'react';
import type { WorkspaceFileContent } from '../contract';
import { copyToClipboard } from '../lib/clipboard';
import { completeFileText } from '../lib/filePathCopy';
import { cellCopyPolicy, tableCellValue } from '../lib/tableCell';
import { localTableRow } from '../lib/tablePages';
import type { TableFindPosition, TableFindScope } from '../lib/tableFind';
import { emitToast } from '../lib/toastBus';
import { getContextMenuRequest, hideContextMenu, openGenericContextMenu, showContextMenu } from './ContextMenu';

type Options = {
  viewport: RefObject<HTMLDivElement | null>;
  view: TableFindScope | null;
  match: TableFindPosition | null;
  offset?: number;
  file: WorkspaceFileContent | null;
  source: object | null;
  current: () => boolean;
  selection: () => (() => void) | undefined;
};

function sameBounds(node: HTMLElement, opening: DOMRect) {
  const now = node.getBoundingClientRect();
  return opening.x === now.x && opening.y === now.y && opening.width === now.width && opening.height === now.height;
}

function visible(viewport: HTMLElement, table: HTMLTableElement, cell: HTMLTableCellElement) {
  if (!viewport.isConnected || viewport.firstElementChild !== table ||
      cell.closest('[hidden], [inert], [aria-hidden="true"]') ||
      getComputedStyle(cell).visibility !== 'visible') return false;
  const bounds = viewport.getBoundingClientRect();
  const rect = cell.getBoundingClientRect();
  const sticky = cell.tagName === 'TD' && !viewport.hasAttribute('data-scroll-header');
  const top = bounds.top + (sticky ? table.tHead?.getBoundingClientRect().height ?? 0 : 0);
  return Math.min(bounds.right, rect.right) > Math.max(bounds.left, rect.left) &&
    Math.min(bounds.bottom, rect.bottom) > Math.max(top, rect.top);
}

/** One delegated action for the table, with keyboard access from the
 * current Find result. The menu never retains a DOM-derived clipboard value. */
export function useTableCellMenu({ viewport, view, match, offset = 0, file, source, current, selection }: Options) {
  const menu = useRef<number | null>(null);
  const directId = useRef(0);
  const owner = useMemo(() => Symbol(), [file, view, match, source, offset]);
  const table = !!view;
  const available = useMemo(() => table && file && source && completeFileText(file, 'table') !== null,
    [table, file, source]);
  const trigger = useRef<TableFindPosition | null>(null);
  const [copied, setCopied] = useState<number | null>(null);
  useEffect(() => {
    if (copied === null) return;
    const timer = window.setTimeout(() => setCopied(null), 1600);
    return () => window.clearTimeout(timer);
  }, [copied]);
  useLayoutEffect(() => {
    setCopied(null);
    return () => {
      if (getContextMenuRequest()?.id === menu.current) hideContextMenu();
      menu.current = null;
      trigger.current = null;
    };
  }, [file, view, match, source, offset]);

  const { content, path, mtime_ms, size } = file ?? {};
  function open(anchor: HTMLElement, target: Element, point?: { x: number; y: number }, direct?: () => boolean) {
    const region = viewport.current;
    const table = region?.firstElementChild;
    if (!region || !(table instanceof HTMLTableElement) || !view || !file || !source || !content ||
        !current() || getContextMenuRequest() || completeFileText(file, 'table') !== content) return false;
    const hit = match?.hits.at(match.current);
    const found = hit && match?.index.cells[hit.line - 1];
    const local = found && localTableRow(found.row, offset, table.rows.length - 1);
    const cell = target.closest('td, th') ??
      (found && local != null && table.rows[local]?.cells[found.column]);
    if (!(cell instanceof HTMLTableCellElement) || !(cell.parentElement instanceof HTMLTableRowElement)) return false;
    const row = cell.parentElement.rowIndex;
    const column = cell.cellIndex;
    const resultRow = row === 0 ? 0 : row + offset;
    const value = tableCellValue(view, resultRow, column);
    if (!value) return false;
    const text = value;
    const rect = anchor.getBoundingClientRect();
    const cellRect = cell.getBoundingClientRect();
    const { scrollLeft, scrollTop } = region;
    const valid = () => current() && (!direct || (direct() && !document.hidden && document.hasFocus())) &&
      file.content === content && file.path === path && file.mtime_ms === mtime_ms &&
      file.size === size && !file.binary && !file.truncated && !file.office &&
      anchor.isConnected && !anchor.closest('[hidden], [inert]') &&
      viewport.current === region && table.rows[row]?.cells[column] === cell &&
      scrollTop === region.scrollTop && scrollLeft === region.scrollLeft &&
      sameBounds(anchor, rect) && sameBounds(cell, cellRect) &&
      tableCellValue(view, resultRow, column) === text && cell.textContent === text && visible(region, table, cell);
    if (!valid()) return false;

    const pos = point ?? { x: Math.round(rect.left), y: Math.round(rect.bottom) };
    const restore = selection();
    const policy = cellCopyPolicy(text);
    let id: number;
    const sameTablePosition = (scroller: HTMLElement, opener: HTMLElement) =>
      scroller === region && opener === anchor && menu.current === id && getContextMenuRequest()?.id === id && valid();
    const active = () => menu.current === id && !getContextMenuRequest() && valid();
    const dispatch = (name: string) =>
      document.activeElement?.closest('[data-context-menu]')?.id === name && active();
    const focus = () => {
      if (!active()) return;
      anchor.focus({ preventScroll: true });
      restore?.();
    };
    async function copy() {
      focus();
      const stillCurrent = (area?: HTMLTextAreaElement) => document.activeElement === (area ?? anchor) && active();
      const ok = await copyToClipboard(text, stillCurrent, anchor, { exact: true });
      if (!stillCurrent()) return;
      restore?.();
      // A full-width success toast covers the next cell in a narrow preview.
      if (ok) setCopied(id);
      else emitToast('error', 'Could not copy the cell.');
    }
    function activate() {
      if (policy === 'copy') return copy();
      if (policy !== 'confirm') return;
      let used = false;
      id = menu.current = showContextMenu({
        ...pos, anchor, width: 246, estimatedHeight: 138, menuId: 'table-cell-confirm',
        label: 'A spreadsheet may run a formula. Copy literal text?',
        header: { title: 'Spreadsheet formula risk', meta: 'Paste only into a plain text editor.' },
        restoreFocus: focus, sameTablePosition,
        sections: [{ id: 'confirm', items: [
          { id: 'cancel', label: 'Cancel', onSelect: focus },
          { id: 'confirm-copy-cell', label: 'Copy literal text', danger: true, icon: Copy, onSelect: () => {
            if (used || !dispatch('table-cell-confirm')) return;
            used = true;
            return copy();
          } },
        ] }],
      });
    }
    let selected = false;
    const blocked = policy === 'large' ? 'Cell exceeds 32 KiB' : policy === 'invalid' ? 'Cannot copy cell' : null;
    if (direct) {
      if (blocked) return false;
      // ContextMenu IDs are positive. Supersede any prior write, including
      // a pending fallback from another cell at the same screen position.
      id = menu.current = --directId.current;
      void activate();
      return true;
    }
    id = menu.current = openGenericContextMenu(pos, anchor, {
      id: 'copy-table-cell', icon: Copy, enabled: !blocked,
      label: blocked ?? (policy === 'confirm' ? 'Copy cell text…' : 'Copy cell text'),
      onSelect: () => {
        if (selected || blocked || !dispatch('page-context-menu')) return;
        selected = true;
        return activate();
      },
    }, undefined, sameTablePosition);
    return true;
  }

  function atMatch(event: MouseEvent<HTMLButtonElement>) {
    event.preventDefault();
    event.stopPropagation();
    if (event.detail && trigger.current !== match) return;
    if (!open(event.currentTarget, event.currentTarget) && current()) {
      emitToast('error', 'Bring the matching cell into view to copy it.');
    }
  }
  function anchorFor(target: Element) {
    return target.closest<HTMLButtonElement>('[data-table-sort], [data-table-cell-actions]') ?? viewport.current;
  }
  return {
    copied,
    direct: available && view ? {
      owner, view, offset, current,
      activate(button: HTMLButtonElement, cell: HTMLTableCellElement, keyboardOwner?: () => boolean) {
        const anchor = keyboardOwner ? button : viewport.current;
        const bounds = button.getBoundingClientRect();
        return !!anchor && open(anchor, cell, { x: bounds.left, y: bounds.bottom }, keyboardOwner ?? current);
      },
    } : null,
    onPointerDown: () => { trigger.current = match; },
    atMatch,
    onContextMenu(event: MouseEvent<HTMLElement>) {
      if (!(event.target instanceof Element) || !event.target.closest('td, th, [data-table-cell-actions]')) return;
      const anchor = anchorFor(event.target);
      const point = event.clientX || event.clientY ? { x: event.clientX, y: event.clientY } : undefined;
      if (!anchor || !open(anchor, event.target, point)) return;
      event.preventDefault();
      event.stopPropagation();
    },
    onKeyDown(event: KeyboardEvent<HTMLElement>) {
      if (event.defaultPrevented || event.nativeEvent.isComposing || event.altKey || event.ctrlKey || event.metaKey ||
          (event.key !== 'ContextMenu' && !(event.key === 'F10' && event.shiftKey)) ||
          !(event.target instanceof Element)) return;
      const anchor = anchorFor(event.target);
      if (!anchor || !anchor.contains(event.target) || !open(anchor, event.target)) return;
      event.preventDefault();
      event.stopPropagation();
    },
  };
}
