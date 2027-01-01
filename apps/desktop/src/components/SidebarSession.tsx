import { memo, type ReactNode, type RefObject } from 'react';
import { BellOff, CornerDownRight, Loader2, MessageSquare, MoreHorizontal, Pin } from 'lucide-react';
import type { ContextMenuPoint } from '../lib/contextMenu';
import { middleClose, type DismissRow } from '../lib/sessionTabs';
import { pointFromElement } from '../lib/fieldEdit';
import { SESSION_MENU_ID } from './SessionMenu';
import type { SectionRowProps } from './TabSections';
import { SidebarRename, type useSidebarRename } from './SidebarRename';

export interface SidebarSessionActions {
  handlers: ReadonlyMap<string, SectionRowProps['handle']>;
  rename: ReturnType<typeof useSidebarRename>;
  openMenu: (id: string, movable: boolean, anchor: HTMLElement, point?: ContextMenuPoint) => void;
  select: (id: string) => void;
  dismiss?: DismissRow;
}

type Props = SectionRowProps['attributes'] & {
  identity: string;
  editing?: SidebarSessionActions['rename']['editing'];
  digit?: string;
  shortcut?: string;
  createdAt: number;
  actions: RefObject<SidebarSessionActions | null>;
  id: string;
  path: string;
  title: string;
  detail: string;
  child: boolean;
  depth?: number;
  active: boolean;
  loading: boolean;
  disabled: boolean;
  menuOpen: boolean;
  pinned: boolean;
  movable?: boolean;
  muted: boolean;
  unread: boolean;
  running: boolean;
  stopping: boolean;
  mark: ReactNode;
  'data-moving-pin'?: boolean;
  'data-pin-drop'?: 'above' | 'below';
};

// React compares all displayed fields, including the section description,
// relative time and drag feedback. Event handlers read the current controls
// only when invoked, even after a parent-only update.
export const SidebarSession = memo(function SidebarSession({
  identity, digit, shortcut, createdAt, actions, id, path, title, detail, child, depth, active, loading, disabled,
  menuOpen, pinned, movable, muted, unread, running, stopping, mark, editing,
  'data-moving-pin': dragging, 'data-pin-drop': drop, ...section
}: Props) {
  function openMenu(anchor: HTMLElement, point?: ContextMenuPoint) {
    const current = actions.current;
    if (current?.handlers.has(identity)) current.openMenu(id, !!movable, anchor, point);
  }
  if (editing) return (
    <div className="session-row-wrap" data-session-id={id} data-session-owner={identity} data-project-path={path}>
      <SidebarRename edit={editing} />
    </div>
  );
  return (
    <div
      className={`session-row-wrap${menuOpen ? ' is-menu-open' : ''}`}
      data-session-id={id}
      data-session-owner={identity}
      data-project-path={path}
      data-moving-pin={dragging}
      data-pin-drop={drop}
      onClickCapture={event => actions.current?.rename.repeat(event)}
      onDoubleClick={event => actions.current?.rename.repeat(event)}
      onContextMenu={(event) => {
        event.preventDefault();
        event.stopPropagation();
        const rowButton =
          event.currentTarget.querySelector<HTMLElement>('.session-row') ?? event.currentTarget;
        openMenu(rowButton, {
          x: event.clientX,
          y: event.clientY,
        });
      }}
    >
      <button
        type="button"
        className={`nav-item session-row${active ? ' is-active' : ''}${
          child ? ' is-child' : ''
        }${loading ? ' is-loading' : ''}${unread ? ' is-unread' : ''}${
          muted ? ' is-muted' : ''
        }${running ? ' is-running' : ''}${stopping ? ' is-stopping' : ''}`}
        aria-current={active ? 'true' : undefined}
        aria-keyshortcuts={shortcut}
        data-worker-depth={child ? depth : undefined}
        data-pin-move={movable || undefined}
        data-session-id={id}
        data-project-path={path}
        data-unread={unread ? 'true' : undefined}
        data-muted={muted ? 'true' : undefined}
        data-running={running ? 'true' : undefined}
        data-stopping={stopping ? 'true' : undefined}
        title={`${title}${pinned ? ' · Pinned' : ''}${unread ? ' · Unread' : ''}${
          muted ? ' · Muted' : ''
        }${running ? (stopping ? ' · Stopping…' : ' · Running') : ''} — ${detail}`}
        disabled={disabled}
        {...section}
        {...middleClose(identity, disabled || child || dragging || menuOpen ? undefined : () => {
          const current = actions.current;
          if (current?.handlers.has(identity)) current.dismiss?.({ id, workspace: path, createdAt });
        })}
        onClick={(event) => {
          const current = actions.current;
          const handle = current?.handlers.get(identity);
          if (!current || !handle || handle(event)) return;
          if (!disabled && !child && !running && !dragging && !menuOpen &&
              current.rename.start(event, { id, workspace: path, createdAt, label: title })) return;
          current.select(id);
        }}
        onKeyDown={(event) => {
          const current = actions.current;
          const handle = current?.handlers.get(identity);
          if (!handle || handle(event)) return;
          if (event.key === 'ContextMenu' || (event.shiftKey && event.key === 'F10')) {
            event.preventDefault();
            event.stopPropagation();
            openMenu(event.currentTarget, pointFromElement(event.currentTarget));
          }
        }}
      >
        <span className="session-row-icon" aria-hidden="true">
          {loading ? (
            <Loader2 size={14} className="spin" />
          ) : digit ? (
            <span className="session-row-digit">{digit}</span>
          ) : child ? (
            <CornerDownRight size={14} />
          ) : (
            <MessageSquare size={14} />
          )}
        </span>
        {running && !loading && (
          <span
            className={`session-row-running${stopping ? ' is-stopping' : ''}`}
            data-testid={`session-running-${id}`}
            data-stopping={stopping ? 'true' : undefined}
            title={stopping ? 'Stopping…' : 'Turn running'}
          >
            <Loader2 size={12} className="spin" aria-hidden="true" />
            <span className="sr-only">{stopping ? 'Stopping…' : 'Running'}</span>
            {stopping && (
              <span
                className="session-row-stopping-label"
                data-testid={`session-stopping-${id}`}
              >
                Stopping…
              </span>
            )}
          </span>
        )}
        {unread && (
          <span
            className="session-row-unread-dot"
            data-testid={`session-unread-dot-${id}`}
            aria-hidden="true"
          />
        )}
        {mark}
        <span className="session-row-title">{title}</span>
        {pinned && (
          <span className="session-row-pin" aria-hidden="true"
            title={movable ? 'Drag to reorder, or move this pin from Session actions' : 'Pinned'}>
            <Pin size={11} strokeWidth={1.8} />
          </span>
        )}
        {muted && (
          <span
            className="session-row-muted"
            data-testid={`session-muted-icon-${id}`}
            aria-hidden="true"
            title="Muted"
          >
            <BellOff size={11} strokeWidth={1.8} />
          </span>
        )}
      </button>
      <button
        type="button"
        className="icon-button session-row-actions"
        aria-label={`Session actions for ${title}`}
        aria-haspopup="menu"
        aria-expanded={menuOpen}
        aria-controls={menuOpen ? SESSION_MENU_ID : undefined}
        title="Session actions"
        disabled={disabled}
        onClick={(event) => {
          event.stopPropagation();
          openMenu(event.currentTarget);
        }}
      >
        <MoreHorizontal size={14} aria-hidden="true" />
      </button>
    </div>
  );
});
