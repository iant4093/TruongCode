// Quiet per-row session actions menu (T6.2, extended T20 + T31): a compact
// fixed-position portal anchored to the row's ⋯ button with grouped real
// actions — Rename / Fork / Pin / Archive, Mark unread/read, Mute/Unmute,
// Hide/Unhide, Copy session ID / title / project path, Save session JSON…
// (native save dialog → Rust atomic write) and Delete session… with undoable
// confirmation. The active thread is marked "Current" and the header carries
// state flags (Archived / Unread / Muted / Hidden); keyboard
// navigation (ArrowUp/Down/Home/End, Enter/Space, Esc, Tab), click-away and
// focus-out dismissal and aria menu semantics all match the original menu.
// App owns the handlers and restores focus to the anchor on dismiss.
import { Fragment, useEffect, useLayoutEffect, useRef, useState } from 'react';
import type { CSSProperties, KeyboardEvent as ReactKeyboardEvent } from 'react';
import { createPortal } from 'react-dom';
import {
  AppWindow,
  PanelsTopLeft,
  Archive,
  ArchiveRestore,
  ArrowUpRight,
  ArrowDown,
  ArrowUp,
  Bell,
  BellOff,
  Eye,
  EyeOff,
  FileDown,
  FileJson,
  FileText,
  FileUp,
  Folder,
  FolderInput,
  FolderPlus,
  GitFork,
  Hash,
  Mail,
  MailOpen,
  Pencil,
  Pin,
  PinOff,
  RotateCcw,
  ShieldCheck,
  Square,
  Trash2,
  Type,
} from 'lucide-react';
import type { SessionDto } from '../contract';
import { dismissOnMenuScroll } from './ContextMenu';
import { placePopover } from '../lib/popover';
import { placeContextMenu, type ContextMenuPoint } from '../lib/contextMenu';
import {
  CROSS_PROJECT_MENU_NOTE,
  sessionCopyTitle,
  sessionMenuSections,
  type SessionActionId,
  type SessionMenuOptions,
} from '../lib/sessionActions';
import { sessionTitle } from '../lib/sessions';
import { guardStopKey } from '../lib/sessionStop';
import { sessionMeta } from '../lib/view';

export const SESSION_MENU_ID = 'session-actions-menu';

const ACTION_ICONS: Record<SessionActionId, typeof Pencil> = {
  open: ArrowUpRight,
  'background-tab': PanelsTopLeft,
  'chat-window': AppWindow,
  stop: Square,
  rename: Pencil,
  fork: GitFork,
  move: FolderInput,
  pin: Pin,
  section: FolderPlus,
  'pin-folder': FolderPlus,
  'pin-up': ArrowUp,
  'pin-down': ArrowDown,
  'pin-newest': RotateCcw,
  archive: Archive,
  unread: Mail,
  mute: BellOff,
  hide: EyeOff,
  'copy-id': Hash,
  'copy-title': Type,
  'copy-project': Folder,
  'copy-summary': ShieldCheck,
  'save-json': FileDown,
  'save-markdown': FileText,
  'save-opencode': FileJson,
  'import-json': FileUp,
  delete: Trash2,
};

interface ToggleStates {
  pinned: boolean;
  archived: boolean;
  unread: boolean;
  muted: boolean;
  hidden: boolean;
}

/** State-dependent icon for the toggle actions (icon shows the action's result). */
function actionIcon(id: SessionActionId, state: ToggleStates) {
  if (id === 'pin') return state.pinned ? PinOff : Pin;
  if (id === 'archive') return state.archived ? ArchiveRestore : Archive;
  if (id === 'unread') return state.unread ? MailOpen : Mail;
  if (id === 'mute') return state.muted ? Bell : BellOff;
  if (id === 'hide') return state.hidden ? Eye : EyeOff;
  return ACTION_ICONS[id];
}

export function SessionMenu({
  sectionLabel,
  pinFolder,
  pinMove,
  anchor,
  point,
  session,
  isActive,
  pinned,
  archived,
  unread,
  muted,
  hidden,
  chatWindow,
  openCodeExport,
  backgroundTab,
  crossProject = false,
  running = false,
  stopping = false,
  onClose,
  onAction,
}: {
  /** The row's ⋯ button (or the row/tab itself for right-click); focus returns here. */
  anchor: HTMLElement;
  /** T27: right-click pointer position — place the menu at the pointer instead
   *  of anchoring to the ⋯ button (same items and handlers as the ⋯ menu). */
  point?: ContextMenuPoint;
  session: SessionDto;
  sectionLabel?: string;
  pinFolder?: boolean;
  pinMove?: SessionMenuOptions['pinMove'];
  chatWindow?: { blocked?: string };
  openCodeExport?: { blocked?: string };
  isActive: boolean;
  /** True when the session is currently pinned (label flips to Unpin from top). */
  pinned: boolean;
  /** True when the session is currently archived (label flips to Unarchive session). */
  archived: boolean;
  /** T31: true when the session carries an unread mark (label flips to Mark as read). */
  unread: boolean;
  /** T31: true when the session is muted (label flips to Unmute). */
  muted: boolean;
  /** T31: true when the session is hidden (label flips to Unhide). */
  hidden: boolean;
  /** T62: the row lives in another project (not the active workspace board);
   *  adds `Open session` first and the open-first note for backend actions. */
  crossProject?: boolean;
  backgroundTab?: boolean;
  /** T78: the session owns a running/starting turn, so the menu offers Stop. */
  running?: boolean;
  /** T78: a targeted Stop is in flight; the Stop item reads `Stopping…`. */
  stopping?: boolean;
  /** `restoreFocus` true for Esc/Tab (restore the anchor), false for click-away. */
  onClose: (restoreFocus: boolean) => void;
  onAction: (action: SessionActionId) => void;
}) {
  const menuRef = useRef<HTMLDivElement>(null);
  const itemRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const callbacks = useRef({ onClose });
  useLayoutEffect(() => { callbacks.current.onClose = onClose; }, [onClose]);

  // Search can replace its own keyed results independently of the shell.
  // Watch only the anchor's ancestor chain, never the streaming transcript.
  useLayoutEffect(() => {
    if (!anchor.isConnected) {
      callbacks.current.onClose(false);
      return;
    }
    const observer = new MutationObserver(() => {
      if (!anchor.isConnected) callbacks.current.onClose(false);
    });
    for (let node = anchor.parentElement; node; node = node.parentElement) {
      observer.observe(node, { childList: true });
    }
    return () => observer.disconnect();
  }, [anchor]);
  const [position, setPosition] = useState<CSSProperties>({});
  const title = sessionTitle(session);
  const canCopyTitle = sessionCopyTitle(session.title, session.created_at, session.parent_id !== null) !== null;
  const focusedTitle = useRef(false);
  useLayoutEffect(() => {
    // A live refresh can remove the focused button. Keep arrows and Escape
    // here without redirecting a held Enter to a different menu action.
    if (!canCopyTitle && focusedTitle.current && document.activeElement === document.body) {
      menuRef.current?.focus({ preventScroll: true });
    }
  }, [canCopyTitle]);
  const sections = sessionMenuSections({
    canCopyTitle,
    sectionLabel,
    pinFolder,
    pinMove,
    chatWindow: isActive ? chatWindow : undefined,
    openCodeExport: isActive ? openCodeExport : undefined,
    pinned,
    archived,
    unread,
    muted,
    hidden,
    isChild: session.parent_id !== null,
    crossProject,
    backgroundTab,
    running,
    stopping,
  });
  const toggleStates: ToggleStates = { pinned, archived, unread, muted, hidden };
  const flatItems = sections.flatMap((section) => section.items);
  const indexById = new Map(flatItems.map((item, index) => [item.id, index]));

  useLayoutEffect(() => {
    if (point) {
      // T27 pointer mode: place at the right-click point, clamp/flip inside
      // the viewport (using the measured height once mounted) and dismiss on
      // scroll/resize/blur so the menu never detaches from the pointer.
      const place = () => {
        const measured = menuRef.current?.getBoundingClientRect().height ?? 0;
        const placement = placeContextMenu(
          point,
          { width: window.innerWidth, height: window.innerHeight },
          {
            width: 280,
            minWidth: 258,
            maxHeight: 520,
            estimatedHeight: measured > 0 ? measured : 500,
          },
        );
        setPosition({
          left: placement.left,
          top: placement.top,
          width: placement.width,
          maxHeight: placement.maxHeight,
        });
      };
      place();
      const close = () => callbacks.current.onClose(false);
      const onScroll = (event: Event) => {
        if (dismissOnMenuScroll(event, menuRef.current, anchor)) close();
      };
      window.addEventListener('resize', close);
      window.addEventListener('scroll', onScroll, true);
      window.addEventListener('wheel', onScroll, { capture: true, passive: true });
      window.addEventListener('blur', close);
      return () => {
        window.removeEventListener('resize', close);
        window.removeEventListener('scroll', onScroll, true);
        window.removeEventListener('wheel', onScroll, true);
        window.removeEventListener('blur', close);
      };
    }
    const place = () => {
      if (!anchor.isConnected) {
        callbacks.current.onClose(false);
        return;
      }
      const placement = placePopover(
        anchor.getBoundingClientRect(),
        { width: window.innerWidth, height: window.innerHeight },
        { minWidth: 258, preferredWidth: 280, maxHeight: 520, estimatedHeight: 500 },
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
  }, [anchor, point?.x, point?.y]);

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
    if (event.key === 'Tab' || event.key === 'ArrowLeft') {
      event.preventDefault();
      event.stopPropagation();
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
      data-context-menu={point ? 'session' : undefined}
      data-pointer-mode={point ? 'true' : undefined}
      onFocusCapture={event => { focusedTitle.current = event.target.dataset.sessionAction === 'copy-title'; }}
      onKeyDown={handleMenuKeyDown}
      onContextMenu={(event) => {
        event.preventDefault();
        event.stopPropagation();
      }}
    >
      <div className="session-menu-head" role="presentation">
        <span className="session-menu-title-row">
          <span className="session-menu-title">{title}</span>
          {isActive && <span className="project-menu-current">Current</span>}
          {archived && <span className="session-menu-flag">Archived</span>}
          {unread && <span className="session-menu-flag">Unread</span>}
          {muted && <span className="session-menu-flag">Muted</span>}
          {hidden && <span className="session-menu-flag">Hidden</span>}
          {stopping && <span className="session-menu-flag">Stopping…</span>}
        </span>
        <span className="session-menu-meta">{sessionMeta(session)}</span>
      </div>
      {crossProject && (
        <p className="session-menu-note" role="note">
          {CROSS_PROJECT_MENU_NOTE}
        </p>
      )}
      {sections.map((section, sectionIndex) => (
        <Fragment key={section.id}>
          {sectionIndex > 0 && <div className="project-menu-separator" role="separator" />}
          {section.label && (
            <div className="project-menu-label session-menu-label" role="presentation">
              {section.label}
            </div>
          )}
          {section.items.map((item) => {
            const Icon = actionIcon(item.id, toggleStates);
            const index = indexById.get(item.id) ?? 0;
            return (
              <button
                key={item.id}
                ref={(node) => {
                  itemRefs.current[index] = node;
                }}
                type="button"
                role="menuitem"
                className={`project-menu-item session-menu-item${item.danger ? ' is-danger' : ''}${
                  item.disabled === true ? ' is-disabled' : ''
                }`}
                title={item.hint ?? item.description}
                data-session-action={item.id}
                onKeyDown={item.id === 'stop' || item.id === 'save-opencode' || item.id === 'copy-title' ? guardStopKey : undefined}
                disabled={item.disabled === true}
                aria-disabled={item.disabled === true ? 'true' : undefined}
                tabIndex={-1}
                onClick={() => {
                  if (anchor.isConnected) onAction(item.id);
                  else onClose(false);
                }}
              >
                <span className="project-menu-item-icon" aria-hidden="true">
                  <Icon size={15} strokeWidth={1.7} />
                </span>
                <span className="session-menu-item-body">
                  <span className="project-menu-name">{item.label}</span>
                  {item.disabled === true && item.hint !== undefined && (
                    <span className="session-menu-hint">{item.hint}</span>
                  )}
                </span>
              </button>
            );
          })}
        </Fragment>
      ))}
    </div>,
    document.body,
  );
}
