import { useLayoutEffect, useRef } from 'react';
import { EllipsisVertical } from 'lucide-react';
import { getContextMenuRequest, hideContextMenu, useActiveContextMenu } from './ContextMenu';

export const HEADER_MENU_ID = 'workspace-header-menu';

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
      onClick={(event) => open ? hideContextMenu() : onOpen(event.currentTarget)}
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
