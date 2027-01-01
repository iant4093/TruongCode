import { useLayoutEffect, useRef, type KeyboardEvent } from 'react';
import { ChevronDown, EllipsisVertical } from 'lucide-react';
import { getContextMenuRequest, hideContextMenu, useActiveContextMenu } from './ContextMenu';

export const HEADER_MENU_ID = 'workspace-header-menu';

function toggleHeaderMenu(open: boolean, button: HTMLButtonElement, onOpen: (anchor: HTMLButtonElement) => void) {
  if (!open) return onOpen(button);
  hideContextMenu();
  button.focus({ preventScroll: true });
}

/** Subscribe only this button to the shared menu host. A chat switch must
 * retire the previous menu even if React reuses the same toolbar element. */
export function HeaderActions({ owner, details, attention, onOpen }: {
  owner: number;
  details: string;
  attention: boolean;
  onOpen: (anchor: HTMLButtonElement) => void;
}) {
  const button = useRef<HTMLButtonElement>(null);
  const open = useActiveContextMenu()?.menuId === HEADER_MENU_ID;
  useLayoutEffect(() => {
    const anchor = button.current;
    return () => {
      if (anchor && getContextMenuRequest()?.anchor === anchor) hideContextMenu();
    };
  }, [owner]);
  return (
    <button ref={button} type="button" className="icon-button topbar-action header-more"
      aria-label="More workspace actions" aria-expanded={open} aria-haspopup="menu"
      aria-controls={open ? HEADER_MENU_ID : undefined}
      title={['More workspace actions', details].filter(Boolean).join('\n')}
      onClick={(event) => toggleHeaderMenu(open, event.currentTarget, onOpen)}
      onKeyDown={(event) => {
        if (event.key !== 'ArrowDown') return;
        event.preventDefault();
        if (!open) onOpen(event.currentTarget);
      }}>
      <EllipsisVertical size={16} aria-hidden="true" />
      {attention && <span className="topbar-action-dot" aria-hidden="true" />}
    </button>
  );
}

export const PANEL_LAYOUT_MENU_ID = 'panel-layout-menu';

export function panelMenuKey(event: KeyboardEvent<HTMLButtonElement>) {
  if (event.defaultPrevented || event.repeat || event.nativeEvent.isComposing || event.keyCode === 229 ||
      event.altKey || event.ctrlKey || event.metaKey) return false;
  return event.shiftKey ? event.key === 'F10' : event.key === 'ArrowDown' || event.key === 'ContextMenu';
}

export function PanelLayoutButton({ owner, hint, disabled, onOpen }: {
  owner: number;
  hint: string;
  disabled: boolean;
  onOpen: (anchor: HTMLButtonElement) => void;
}) {
  const open = useActiveContextMenu()?.menuId === PANEL_LAYOUT_MENU_ID;
  useLayoutEffect(() => {
    return () => {
      // Right-click on the neighboring dock toggle opens the same menu.
      const menu = getContextMenuRequest();
      if (menu?.menuId !== PANEL_LAYOUT_MENU_ID) return;
      // A compact layout can unmount this button before window.resize runs.
      const owned = menu.toggleAnchor && document.activeElement?.closest('#' + PANEL_LAYOUT_MENU_ID);
      hideContextMenu();
      if (owned) menu.returnOnResize?.();
    };
  }, [owner, disabled]);
  return (
    <button type="button" className="icon-button topbar-action panel-layout-button"
      aria-label="Panel layout" aria-haspopup="menu" aria-expanded={open}
      aria-controls={open ? PANEL_LAYOUT_MENU_ID : undefined} disabled={disabled}
      title={'Panel layout\n' + hint} onClick={event => toggleHeaderMenu(open, event.currentTarget, onOpen)}
      onContextMenu={event => {
        event.preventDefault();
        if (!open) onOpen(event.currentTarget);
      }}
      onKeyDown={event => {
        if (!panelMenuKey(event)) return;
        event.preventDefault();
        if (!open) onOpen(event.currentTarget);
      }}>
      <ChevronDown size={14} aria-hidden="true" />
    </button>
  );
}

/** Dock width may have changed since it was opened. Return to a visible
 * control, preferring the original trigger over its compact substitute. */
export function focusHeaderAction(anchor: HTMLElement | null, direct = anchor) {
  if (!anchor?.isConnected) return;
  const header = anchor.closest('.session-panel-header');
  const more = header?.querySelector<HTMLButtonElement>('.header-more');
  const target = header && !anchor.getClientRects().length
    ? [direct, more].find((control) => control?.isConnected && control.getClientRects().length)
    : null;
  (target ?? anchor).focus({ preventScroll: true });
}
