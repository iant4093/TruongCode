import { Copy } from 'lucide-react';
import { useLayoutEffect, useRef, useState, type KeyboardEvent, type RefObject } from 'react';
import { findScale } from '../lib/findDom';
import { cellCopyPolicy, tableCellValue } from '../lib/tableCell';
import { getContextMenuRequest, useActiveContextMenu } from './ContextMenu';
import type { useTableCellMenu } from './TableCellMenu';

type Action = NonNullable<ReturnType<typeof useTableCellMenu>['direct']>;
const cellSelector = 'td, th';

function available(region: HTMLElement, action: Action) {
  return region.isConnected && !region.closest('[hidden], [inert], [aria-hidden="true"]') &&
    !document.hidden && document.hasFocus() && !getContextMenuRequest() && action.current();
}

function bounds(region: HTMLElement, table: HTMLTableElement) {
  const rect = region.getBoundingClientRect();
  const scale = findScale(region, rect);
  const sticky = region.hasAttribute('data-scroll-header') ? 0 : table.tHead?.getBoundingClientRect().height ?? 0;
  return { top: rect.top, bottom: rect.top + region.clientHeight * scale, left: rect.left,
    right: rect.left + region.clientWidth * scale, sticky, scale };
}

// Use the decoded cell only to choose the label and policy. The action goes
// through the same owner, exact value, clipping and clipboard checks as the
// context menu. No button or event handler is needed in individual cells.
function locate(region: HTMLElement, action: Action, cell: HTMLTableCellElement, keyboard: boolean) {
  const table = region.firstElementChild;
  const parent = region.parentElement;
  if (!(table instanceof HTMLTableElement) || !(cell.parentElement instanceof HTMLTableRowElement) ||
      !parent || !available(region, action)) return null;
  const row = cell.parentElement.rowIndex;
  const column = cell.cellIndex;
  if (table.rows[row]?.cells[column] !== cell) return null;
  const number = row ? row + action.offset : 0;
  const value = tableCellValue(action.view, number, column);
  if (!value && !keyboard) return null;
  const policy = value && cellCopyPolicy(value);
  const blocked = !policy ? 'Empty cell' : policy === 'large' ? 'Cell exceeds 32 KiB' :
    policy === 'invalid' ? 'Cannot copy cell' : null;
  const label = (blocked ?? (policy === 'confirm' ? 'Confirm literal copy' : 'Copy cell text')) +
    ', ' + (number ? 'row ' + number : 'header') + ', column ' + (column + 1);
  const area = bounds(region, table);
  const { scale } = area;
  const top = area.top + (row ? area.sticky : 0);
  let rect = cell.getBoundingClientRect();
  if (keyboard) {
    // Move just this preview. Keep the action in the reserved right gutter
    // of a wrapped, very wide or partly horizontal-scrolled cell.
    if (rect.left < area.left && rect.width <= area.right - area.left) {
      region.scrollLeft += Math.floor((rect.left - area.left) / scale);
    } else if (rect.right > area.right || rect.right - 30 * scale < area.left) {
      region.scrollLeft += Math.ceil((rect.right - area.right) / scale);
    }
    if (rect.top < top || rect.bottom > area.bottom) {
      region.scrollTop += (rect.top - top) / scale;
    }
    rect = cell.getBoundingClientRect();
  }
  const first = Math.max(top, rect.top);
  const last = Math.min(area.bottom, rect.bottom);
  // WebKit rounds zoomed scroll positions to integral device pixels. Check
  // the inset button itself, with two pixels to spare at the right edge.
  if (rect.right - 2 * scale > area.right || rect.right - 26 * scale < area.left || last - first < 22 * scale) return null;
  const origin = parent.getBoundingClientRect();
  const x = (rect.right - origin.left) / scale - 26;
  const y = (first - origin.top) / scale + Math.min(5, ((last - first) / scale - 22) / 2);
  const { scrollLeft, scrollTop } = region;
  return {
    owner: action.owner, cell, keyboard, row, column, x, y, label, blocked,
    stable() {
      if (!region.isConnected || region.scrollTop !== scrollTop || region.scrollLeft !== scrollLeft ||
          table.rows[row]?.cells[column] !== cell) return false;
      const now = cell.getBoundingClientRect();
      return now.top === rect.top && now.bottom === rect.bottom && now.left === rect.left && now.right === rect.right;
    },
  };
}

type Target = NonNullable<ReturnType<typeof locate>>;

export function TableCellAction({ viewport, action }: {
  viewport: RefObject<HTMLDivElement | null>;
  action: Action;
}) {
  const [target, setTarget] = useState<Target | null>(null);
  const menu = useActiveContextMenu();
  const active = target?.owner === action.owner ? target : null;
  const button = useRef<HTMLButtonElement>(null);
  const press = useRef<Target | null>(null);
  const latest = useRef({ active, action });
  useLayoutEffect(() => { latest.current = { active, action }; });
  useLayoutEffect(() => {
    if (!active?.keyboard || !button.current) return;
    if (document.activeElement === viewport.current) button.current.focus({ preventScroll: true });
    active.cell.dataset.tableCopyActive = '';
    return () => { delete active.cell.dataset.tableCopyActive; };
  }, [active, viewport]);
  useLayoutEffect(() => {
    // The confirmation temporarily owns keyboard focus. A click outside
    // dismisses it without restoring the opener or firing another blur.
    if (active && (menu ? menu.anchor !== button.current :
        active.keyboard && document.activeElement !== button.current)) setTarget(null);
  }, [active, menu]);

  useLayoutEffect(() => {
    setTarget(previous => previous?.owner === action.owner ? previous : null);
    const region = viewport.current;
    const table = region?.firstElementChild;
    if (!region || !(table instanceof HTMLTableElement)) return;
    let timer: number | undefined;
    function cancel() {
      clearTimeout(timer);
      timer = undefined;
    }
    function leave() {
      cancel();
      if (!latest.current.active?.keyboard) setTarget(null);
    }
    const enter = (event: PointerEvent) => {
      if (latest.current.active?.keyboard || event.pointerType === 'touch' || event.buttons) return;
      const cell = event.target instanceof Element ? event.target.closest(cellSelector) : null;
      if (!(cell instanceof HTMLTableCellElement)) return leave();
      if (cell === latest.current.active?.cell) return;
      leave();
      const { scrollLeft, scrollTop } = region;
      timer = window.setTimeout(() => {
        if (region.scrollLeft !== scrollLeft || region.scrollTop !== scrollTop) return;
        setTarget(locate(region, latest.current.action, cell, false));
      }, 120);
    };
    const exit = (event: PointerEvent) => {
      if (event.relatedTarget instanceof Node && (region.contains(event.relatedTarget) ||
          button.current?.contains(event.relatedTarget))) return;
      leave();
    };
    const begin = (event: globalThis.KeyboardEvent) => {
      if (event.target !== region || document.activeElement !== region || event.key !== 'Enter' ||
          event.altKey || event.ctrlKey || event.metaKey || event.shiftKey || event.isComposing ||
          event.keyCode === 229 || event.defaultPrevented || event.repeat) return;
      cancel();
      const area = bounds(region, table);
      const first = document.elementFromPoint?.(area.left + 12 * area.scale,
        Math.min(area.bottom - 2, area.top + area.sticky + 12 * area.scale))?.closest(cellSelector);
      const cell = first instanceof HTMLTableCellElement && table.contains(first)
        ? first : (table.rows[1] ?? table.rows[0])?.cells[0];
      const next = cell && locate(region, latest.current.action, cell, true);
      if (!next) return;
      event.preventDefault();
      event.stopPropagation();
      setTarget(next);
    };
    function clear() {
      cancel();
      press.current = null;
      setTarget(null);
    }
    function check() {
      const now = latest.current.active;
      if (!now || now.stable()) return;
      if (document.activeElement === button.current && !getContextMenuRequest()) region?.focus({ preventScroll: true });
      clear();
    }
    const resize = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(check);
    resize?.observe(region);
    resize?.observe(table);
    region.addEventListener('keydown', begin);
    region.addEventListener('pointerover', enter);
    region.addEventListener('pointerout', exit);
    region.addEventListener('pointerdown', leave);
    region.addEventListener('scroll', check, { passive: true });
    window.addEventListener('blur', clear);
    document.addEventListener('visibilitychange', clear);
    return () => {
      cancel();
      press.current = null;
      resize?.disconnect();
      region.removeEventListener('keydown', begin);
      region.removeEventListener('pointerover', enter);
      region.removeEventListener('pointerout', exit);
      region.removeEventListener('pointerdown', leave);
      region.removeEventListener('scroll', check);
      window.removeEventListener('blur', clear);
      document.removeEventListener('visibilitychange', clear);
    };
  }, [viewport, action.owner]);

  if (!active) return null;
  function activate() {
    const region = viewport.current;
    if (!active || active.blocked || !button.current || !region || !available(region, action) || !active.stable()) return;
    action.activate(button.current, active.cell, active.keyboard ? () => latest.current.active === active : undefined);
  }
  function key(event: KeyboardEvent<HTMLButtonElement>) {
    if (!active?.keyboard || document.activeElement !== button.current || event.defaultPrevented ||
        event.nativeEvent.isComposing || event.keyCode === 229 || event.ctrlKey || event.altKey ||
        event.shiftKey || event.metaKey) return;
    if (event.key === 'Enter' || event.key === ' ') {
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat) activate();
      return;
    }
    const region = viewport.current;
    const table = region?.firstElementChild;
    if (!region || !(table instanceof HTMLTableElement) || !active.stable()) return;
    const { row, column } = active;
    const destination = event.key === 'ArrowDown' ? table.rows[row + 1]?.cells[column] :
      event.key === 'ArrowUp' ? table.rows[row - 1]?.cells[column] :
      event.key === 'ArrowLeft' ? table.rows[row].cells[column - 1] :
      event.key === 'ArrowRight' ? table.rows[row].cells[column + 1] :
      event.key === 'Home' ? table.rows[row].cells[0] :
      event.key === 'End' ? table.rows[row].cells[table.rows[row].cells.length - 1] : null;
    if (destination === null) return;
    event.preventDefault();
    event.stopPropagation();
    if (destination) setTarget(locate(region, action, destination, true));
  }
  return <button type="button" ref={button} data-table-cell-copy className="icon-button" data-quote-ignore
    style={{ left: active.x, top: active.y }} aria-label={active.label} title={active.label}
    aria-description="Arrow keys move between cells. Enter copies. Escape returns to the table."
    aria-disabled={!!active.blocked} tabIndex={active.keyboard ? 0 : -1}
    onKeyDown={key}
    onPointerLeave={() => { if (!active.keyboard) setTarget(null); }}
    onPointerDown={event => {
      event.preventDefault();
      press.current = null;
      if (event.button === 0 && event.isPrimary && !event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey) {
        press.current = active;
      }
    }}
    onPointerCancel={() => { press.current = null; }}
    onClick={event => {
      const armed = press.current === active;
      press.current = null;
      if (event.defaultPrevented || event.button !== 0 || event.detail > 1 || event.metaKey || event.altKey ||
          event.ctrlKey || event.shiftKey || (event.detail ? !armed : document.activeElement !== event.currentTarget)) return;
      activate();
    }}
    onBlur={() => queueMicrotask(() => {
      if (button.current && latest.current.active === active && document.activeElement !== button.current &&
          !getContextMenuRequest()) setTarget(null);
    })}>
    <Copy size={13} aria-hidden />
  </button>;
}
