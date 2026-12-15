// Quiet per-row session actions menu (T6.2): a compact fixed-position portal
// anchored to the row's ⋯ button with Rename / Fork session / Delete session…,
// an explicit "Current" marker for the active thread, keyboard navigation
// (ArrowUp/Down/Home/End, Enter/Space, Esc, Tab), click-away/focus-out dismissal
// and aria menu semantics. Rename/Fork/Delete are handled by App, which
// restores focus to the anchor on dismiss and hands focus to the chosen action.
import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import type { CSSProperties, KeyboardEvent as ReactKeyboardEvent } from 'react';
import { createPortal } from 'react-dom';
import { GitFork, Pencil, Trash2 } from 'lucide-react';
import type { SessionDto } from '../contract';
import { placePopover } from '../lib/popover';
import { SESSION_ACTION_ITEMS, type SessionActionId } from '../lib/sessionActions';
import { sessionTitle } from '../lib/sessions';
import { sessionMeta } from '../lib/view';

export const SESSION_MENU_ID = 'session-actions-menu';

const ACTION_ICONS: Record<SessionActionId, typeof Pencil> = {
  rename: Pencil,
  fork: GitFork,
  delete: Trash2,
};

export function SessionMenu({
  anchor,
  session,
  isActive,
  onClose,
  onAction,
}: {
  /** The row's ⋯ button; focus returns here when the menu is dismissed. */
  anchor: HTMLElement;
  session: SessionDto;
  isActive: boolean;
  /** `restoreFocus` true for Esc/Tab (restore the anchor), false for click-away. */
  onClose: (restoreFocus: boolean) => void;
  onAction: (action: SessionActionId) => void;
}) {
  const menuRef = useRef<HTMLDivElement>(null);
  const itemRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const callbacks = useRef({ onClose });
  callbacks.current.onClose = onClose;
  const [position, setPosition] = useState<CSSProperties>({});
  const title = sessionTitle(session);

  useLayoutEffect(() => {
    const place = () => {
      if (!anchor.isConnected) {
        callbacks.current.onClose(false);
        return;
      }
      const placement = placePopover(
        anchor.getBoundingClientRect(),
        { width: window.innerWidth, height: window.innerHeight },
        { minWidth: 258, preferredWidth: 276, maxHeight: 280, estimatedHeight: 200 },
      );
      setPosition({
        left: placement.left,
        width: placement.width,
        maxHeight: placement.maxHeight,
        ...(placement.side === 'up' ? { bottom: placement.bottom } : { top: placement.top }),
      });
    };
    place();
    window.addEventListener('resize', place);
    window.addEventListener('scroll', place, true);
    return () => {
      window.removeEventListener('resize', place);
      window.removeEventListener('scroll', place, true);
    };
  }, [anchor]);

  useEffect(() => {
    itemRefs.current[0]?.focus();
  }, []);

  useEffect(() => {
    const isInside = (target: EventTarget | null): boolean => {
      if (!(target instanceof Node)) return false;
      return Boolean(menuRef.current?.contains(target) || anchor.contains(target));
    };
    const onPointerDown = (event: PointerEvent) => {
      if (!isInside(event.target)) callbacks.current.onClose(false);
    };
    const onFocusIn = (event: FocusEvent) => {
      if (!isInside(event.target)) callbacks.current.onClose(false);
    };
    const onKeyDown = (event: globalThis.KeyboardEvent) => {
      if (event.key !== 'Escape' || event.defaultPrevented) return;
      event.preventDefault();
      event.stopPropagation();
      callbacks.current.onClose(true);
    };
    document.addEventListener('pointerdown', onPointerDown, true);
    document.addEventListener('focusin', onFocusIn, true);
    document.addEventListener('keydown', onKeyDown, true);
    return () => {
      document.removeEventListener('pointerdown', onPointerDown, true);
      document.removeEventListener('focusin', onFocusIn, true);
      document.removeEventListener('keydown', onKeyDown, true);
    };
  }, [anchor]);

  function handleMenuKeyDown(event: ReactKeyboardEvent<HTMLDivElement>) {
    const items = itemRefs.current.filter(
      (item): item is HTMLButtonElement => item !== null && !item.disabled,
    );
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault();
      if (items.length === 0) return;
      const active =
        document.activeElement instanceof HTMLButtonElement
          ? items.indexOf(document.activeElement)
          : -1;
      const step = event.key === 'ArrowDown' ? 1 : -1;
      const next = active < 0 ? 0 : (active + step + items.length) % items.length;
      items[next]?.focus();
      return;
    }
    if (event.key === 'Home' || event.key === 'End') {
      event.preventDefault();
      const target = event.key === 'Home' ? items[0] : items[items.length - 1];
      target?.focus();
      return;
    }
    if (event.key === 'Tab') {
      event.preventDefault();
      callbacks.current.onClose(true);
    }
  }

  return createPortal(
    <div
      ref={menuRef}
      id={SESSION_MENU_ID}
      className="project-menu session-menu"
      role="menu"
      aria-label={`Session actions for ${title}`}
      tabIndex={-1}
      style={position}
      onKeyDown={handleMenuKeyDown}
    >
      <div className="session-menu-head" role="presentation">
        <span className="session-menu-title-row">
          <span className="session-menu-title">{title}</span>
          {isActive && <span className="project-menu-current">Current</span>}
        </span>
        <span className="session-menu-meta">{sessionMeta(session)}</span>
      </div>
      <div className="project-menu-separator" role="separator" />
      {SESSION_ACTION_ITEMS.map((item, index) => {
        const Icon = ACTION_ICONS[item.id];
        return (
          <button
            key={item.id}
            ref={(node) => {
              itemRefs.current[index] = node;
            }}
            type="button"
            role="menuitem"
            className={`project-menu-item session-menu-item${item.danger ? ' is-danger' : ''}`}
            title={item.description}
            tabIndex={-1}
            onClick={() => onAction(item.id)}
          >
            <span className="project-menu-item-icon" aria-hidden="true">
              <Icon size={15} strokeWidth={1.7} />
            </span>
            <span className="project-menu-item-copy">
              <span className="project-menu-name">{item.label}</span>
              <span className="project-menu-path">{item.description}</span>
            </span>
          </button>
        );
      })}
    </div>,
    document.body,
  );
}
