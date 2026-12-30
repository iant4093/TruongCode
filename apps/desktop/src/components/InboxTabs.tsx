import { useCallback, useLayoutEffect, useRef } from 'react';
import { Check, Clock3, Ellipsis, PanelsTopLeft, RotateCcw, Search } from 'lucide-react';
import { estimateContextMenuHeight } from '../lib/contextMenu';
import { pointFromElement } from '../lib/fieldEdit';
import type { InboxTabRow } from '../lib/inboxTabs';
import { PREFS_STORAGE_KEY } from '../lib/preferences';
import { SESSION_STATE_STORAGE_KEY } from '../lib/sessionState';
import type { TabDestination } from '../lib/tabNavigation';
import {
  getContextMenuRequest, hideContextMenu, showContextMenu, useActiveContextMenu,
  type ContextMenuSection,
} from './ContextMenu';

const MENU_ID = 'inbox-open-tabs';

export interface InboxTabsMenu {
  rows: readonly InboxTabRow[];
  current: () => boolean;
  select: (target: TabDestination) => void;
  actions: (tabId: string) => void;
  reopen?: () => void;
  reopenHint: string;
  search: () => void;
  snoozed?: () => void;
}

type Open = (anchor: HTMLButtonElement) => void;

/** Use the shared keyboard, focus restoration and placement host. A menu can
 * outlive its chat or project, including the second-level tab actions. */
export function useInboxTabsMenu(prepare: (anchor: HTMLButtonElement) => InboxTabsMenu | undefined): Open {
  const latest = useRef(prepare);
  const opened = useRef<{ anchor: HTMLButtonElement; current: () => boolean } | null>(null);
  useLayoutEffect(() => {
    latest.current = prepare;
    const previous = opened.current;
    if (!previous) return;
    if (getContextMenuRequest()?.anchor !== previous.anchor) opened.current = null;
    else if (!previous.current()) {
      opened.current = null;
      hideContextMenu();
    }
  });

  return useCallback((anchor) => {
    const menu = latest.current(anchor);
    if (!menu || !menu.current()) return;
    opened.current = { anchor, current: menu.current };
    const active = menu.rows.find(row => row.current)?.destination;
    const sections: ContextMenuSection[] = [{
      id: 'views', label: 'Open tabs',
      items: menu.rows.length ? menu.rows.map(({ label, shortcut, destination, current }, index) => ({
        id: 'view-' + index, label, shortcut, description: label, enabled: !!destination,
        icon: current ? Check : undefined,
        onSelect: () => {
          if (!destination || !menu.current()) return;
          // The dismissed menu item can still own focus until React commits.
          // Start the ordinary tab handoff from the stable button instead.
          anchor.focus({ preventScroll: true });
          menu.select(destination);
        },
      })) : [{ id: 'none', label: 'No open tabs', enabled: false, onSelect: () => {} }],
    }, {
      id: 'actions',
      items: [
        { id: 'actions', label: 'Current tab actions…', icon: Ellipsis, enabled: !!active,
          onSelect: () => { if (active && menu.current()) menu.actions(active.id); } },
        { id: 'reopen', label: 'Reopen closed tab', icon: RotateCcw, shortcut: menu.reopenHint,
          enabled: !!menu.reopen, onSelect: () => { if (menu.current()) menu.reopen?.(); } },
        { id: 'search', label: 'Search recently closed…', icon: Search,
          onSelect: () => { if (menu.current()) menu.search(); } },
      ],
    }];
    if (menu.snoozed) sections[1]!.items.push({
      id: 'snoozed', label: 'Snoozed tabs…', icon: Clock3,
      onSelect: () => { if (menu.current()) menu.snoozed?.(); },
    });
    showContextMenu({ ...pointFromElement(anchor), menuId: MENU_ID, label: 'Open tabs',
      anchor, sections, width: 360, estimatedHeight: estimateContextMenuHeight(sections) });
  }, []);
}

export function InboxTabsButton({ disabled, onOpen }: { disabled: boolean; onOpen: Open }) {
  const button = useRef<HTMLButtonElement>(null);
  const request = useActiveContextMenu();
  const expanded = !!request && request.anchor === button.current;
  const toggling = useRef(false);
  useLayoutEffect(() => {
    const anchor = button.current;
    const hide = () => { if (anchor && getContextMenuRequest()?.anchor === anchor) hideContextMenu(); };
    const changed = (event: StorageEvent) => {
      if (!event.key || event.key === PREFS_STORAGE_KEY || event.key === SESSION_STATE_STORAGE_KEY) hide();
    };
    // The menu host closes on document pointerdown, before button click.
    const pointer = (event: PointerEvent) => {
      toggling.current = event.target instanceof Node && !!anchor?.contains(event.target) &&
        getContextMenuRequest()?.anchor === anchor;
    };
    window.addEventListener('pointerdown', pointer, true);
    window.addEventListener('storage', changed);
    return () => {
      window.removeEventListener('pointerdown', pointer, true);
      window.removeEventListener('storage', changed);
      hide();
    };
  }, []);
  return <button ref={button} type="button" className="icon-button inbox-open-tabs" disabled={disabled}
    aria-label="Open tabs" aria-haspopup="menu" aria-expanded={expanded}
    aria-controls={expanded ? request.menuId : undefined}
    title="Open tabs · Switch views, manage the current tab or reopen a closed tab"
    onClick={event => {
      if (expanded || (event.detail && toggling.current)) hideContextMenu();
      else onOpen(event.currentTarget);
    }}
    onKeyDown={event => {
      if (event.key !== 'ArrowDown' || event.ctrlKey || event.metaKey || event.altKey || event.shiftKey ||
          event.isDefaultPrevented() || event.nativeEvent.isComposing || event.keyCode === 229) return;
      event.preventDefault();
      if (!event.repeat && !expanded) onOpen(event.currentTarget);
    }}>
    <PanelsTopLeft size={15} aria-hidden="true" />
  </button>;
}
