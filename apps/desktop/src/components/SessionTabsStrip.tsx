// T73: compact, auto-managed open-session tab strip for the Side tabs layout.
//
// It replaces the old dedicated "Open tabs" sidebar section (which ate sidebar
// space and pushed sessions around): the strip is a single slim row at the top
// of the workbench only — it never touches the sidebar list. It shows the
// auto-managed open tabs (truncated title, active highlight, running spinner,
// unread dot, pin mark, close ×, horizontal overflow), a New tab + button and
// a Tab actions ⋯ menu (new / reopen closed / duplicate / close / close others
// / close all). Top tabs keeps its own full-width TopTabsBar; Inbox hides tabs
// entirely while still tracking the auto-open model for when a tabbed layout
// is selected again.
//
// Auto-management lives in lib/tabs.ts: opening a session auto-adopts a tab,
// and tabs beyond the small cap are LRU-evicted unless pinned, running or
// active. Closing a tab here is a user close, so it lands on the ⇧⌘T stack.
import { useEffect, useRef, useState } from 'react';
import { closedSearchTrigger, type ShowClosedSearch } from '../lib/closedTabs';
import {
  ChevronDown,
  Clock3,
  Copy,
  Loader2,
  MoreHorizontal,
  Pin,
  Plus,
  RotateCcw,
  Search,
  Square,
  X,
} from 'lucide-react';
import { MAX_OPEN_TABS } from '../lib/tabs';
import type { PrepareTabMove } from '../lib/tabDrag';
import { useTabHints } from './TabHints';
import { useTabRename, type PrepareTabRename } from '../lib/sessionTabs';
import { TAB_MOVE_HINT, useTabDrag } from './TabDrag';
import { GroupSelected, sectionTabs, type TabSectionControls } from './TabSections';
import { useSessionTabPreview, type SessionPreviewTab } from './SessionTabPreview';
import {
  shortcutTitle,
  type ShortcutAria,
  type ShortcutHints,
} from '../lib/view';
import type { ContextMenuPoint } from '../lib/contextMenu';
import { pointFromElement } from '../lib/fieldEdit';

const STRIP_NOTE = `Auto-managed: up to ${MAX_OPEN_TABS} tabs, least-recently-used tabs close first. Pinned, running and active tabs stay open.`;

export function SessionTabsStrip({
  hints,
  ariaShortcuts,
  tabs,
  tabSections,
  numberedTabs,
  canReopen,
  disabled,
  onNewTab,
  onSearchClosedTabs,
  onSnoozedTabs,
  onSelectTab,
  onPrepareTabMove,
  onPrepareTabRename,
  onCloseTab,
  onDuplicateTab,
  onReopenTab,
  onCloseOthers,
  onCloseAll,
  onOpenTabMenu,
  onStopTabTurn,
}: {
  hints?: ShortcutHints;
  ariaShortcuts?: ShortcutAria;
  tabs: readonly SessionPreviewTab[];
  tabSections?: TabSectionControls;
  numberedTabs?: readonly { id: string }[];
  canReopen: boolean;
  disabled: boolean;
  onNewTab: () => void;
  onSearchClosedTabs?: ShowClosedSearch;
  onSnoozedTabs?: (anchor: HTMLElement | null) => void;
  onSelectTab: (tabId: string) => void;
  onPrepareTabMove?: PrepareTabMove;
  onPrepareTabRename?: PrepareTabRename;
  onCloseTab: (tabId: string) => void;
  onDuplicateTab: () => void;
  onReopenTab: () => void;
  onCloseOthers: () => void;
  onCloseAll: () => void;
  /** T27: open the tab context menu at the pointer (or from the keyboard). */
  onOpenTabMenu?: (tabId: string, anchor: HTMLElement, point: ContextMenuPoint) => void;
  /** T78: Stop the active running tab's turn (targeted background Stop). */
  onStopTabTurn?: (sessionId: string) => void;
}) {
  const [menuOpen, setMenuOpen] = useState(false);
  const menuWrapRef = useRef<HTMLDivElement>(null);
  const scrollRef = useRef<HTMLDivElement>(null);
  const activeTab = tabs.find((tab) => tab.active) ?? null;
  const drag = useTabDrag(onPrepareTabMove, disabled || menuOpen || !!tabSections?.blocked);
  const preview = useSessionTabPreview(tabs, disabled || menuOpen || drag.active);
  const numbers = useTabHints(numberedTabs, tabSections?.isMac, disabled || menuOpen || drag.active);
  const rename = useTabRename(onPrepareTabRename, disabled || menuOpen || drag.active || !!tabSections?.selection);

  // Keep the active tab visible when the strip overflows (e.g. 940×640).
  useEffect(() => {
    const scroller = scrollRef.current;
    if (!scroller || typeof scroller.scrollTo !== 'function') return;
    const element = scroller.querySelector<HTMLElement>('.session-tab.is-active');
    if (!element) return;
    const left = element.offsetLeft;
    const right = left + element.offsetWidth;
    if (left < scroller.scrollLeft) {
      scroller.scrollTo({ left: Math.max(0, left - 6), behavior: 'smooth' });
    } else if (right > scroller.scrollLeft + scroller.clientWidth) {
      scroller.scrollTo({
        left: Math.max(0, right - scroller.clientWidth + 6),
        behavior: 'smooth',
      });
    }
  }, [activeTab?.id, tabs.length]);

  useEffect(() => {
    if (!menuOpen) return;
    const onPointerDown = (event: MouseEvent) => {
      if (menuWrapRef.current && !menuWrapRef.current.contains(event.target as Node)) {
        setMenuOpen(false);
      }
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
        setMenuOpen(false);
      }
    };
    document.addEventListener('mousedown', onPointerDown);
    window.addEventListener('keydown', onKeyDown, true);
    return () => {
      document.removeEventListener('mousedown', onPointerDown);
      window.removeEventListener('keydown', onKeyDown, true);
    };
  }, [menuOpen]);

  if (tabs.length === 0) return null;

  function run(action: () => void) {
    setMenuOpen(false);
    action();
  }

  return (
    <div
      className="session-tabs-strip"
      data-testid="session-tabs-strip"
      aria-label="Open tabs"
    >
      <div
        className="session-tabs-scroll"
        role="tablist"
        aria-label="Open tabs"
        ref={scrollRef}
        aria-description={onPrepareTabMove && TAB_MOVE_HINT}
        {...drag.stripProps}
      >
        {sectionTabs(tabs, tabSections, (tab, pick) => (
          <div
            key={tab.id}
            role="tab"
            aria-selected={tab.active}
            aria-keyshortcuts={numbers.shortcut(tab.id)}
            tabIndex={tab.active ? 0 : -1}
            {...preview.tabProps(tab)}
            {...drag.tabProps(tab.id)}
            {...pick.attributes}
            aria-description={[tab.workspacePath, pick.attributes['aria-description']].filter(Boolean).join(' · ') || undefined}
            data-tab-id={tab.id}
            data-session-id={tab.sessionId}
            data-busy={tab.busy ? 'true' : undefined}
            data-stopping={tab.stopping ? 'true' : undefined}
            data-unread={tab.unread ? 'true' : undefined}
            data-pinned={tab.pinned ? 'true' : undefined}
            className={`session-tab${tab.active ? ' is-active' : ''}${tab.busy ? ' is-busy' : ''}${
              tab.unread ? ' is-unread' : ''
            }${tab.pinned ? ' is-pinned' : ''}`}
            {...rename.props}
            onClick={(event) => {
              if (!pick.handle(event) && !rename.select(event, tab.id)) onSelectTab(tab.id);
            }}
            onAuxClick={(event) => {
              if (event.button === 1) {
                event.preventDefault();
                onCloseTab(tab.id);
              }
            }}
            onContextMenu={(event) => {
              event.preventDefault();
              event.stopPropagation();
              onOpenTabMenu?.(tab.id, event.currentTarget, {
                x: event.clientX,
                y: event.clientY,
              });
            }}
            onKeyDown={(event) => {
              if (event.target !== event.currentTarget || pick.handle(event)) return;
              if (event.key === 'Enter' || event.key === ' ') {
                event.preventDefault();
                onSelectTab(tab.id);
              } else if (
                event.key === 'ContextMenu' ||
                (event.shiftKey && event.key === 'F10')
              ) {
                event.preventDefault();
                event.stopPropagation();
                onOpenTabMenu?.(tab.id, event.currentTarget, pointFromElement(event.currentTarget));
              }
            }}
          >
            {tab.busy && (
              <span
                className={`session-tab-busy${tab.stopping ? ' is-stopping' : ''}`}
                role="img"
                aria-label={tab.stopping ? 'Stopping…' : 'Turn running'}
                title={tab.stopping ? 'Stopping…' : 'Turn running'}
                data-testid={`tab-busy-${tab.sessionId}`}
              >
                <Loader2 size={11} className="spin" aria-hidden="true" />
              </span>
            )}
            {tab.unread && !tab.busy && (
              <span
                className="tab-unread-dot session-tab-unread"
                data-testid={`tab-unread-${tab.sessionId}`}
                aria-label="Unread"
                title="Unread"
              />
            )}
            {tab.pinned && (
              <Pin size={10} className="session-tab-pin" aria-hidden="true" />
            )}
            {pick.mark}
            <span className="session-tab-title">{tab.title}</span>
            <button
              type="button"
              className="session-tab-close"
              aria-label={`Close ${tab.title}`}
              aria-keyshortcuts={tab.active ? ariaShortcuts?.closeSessionTab : undefined}
              title={shortcutTitle('Close session tab', tab.active ? hints?.closeSessionTab ?? '' : '')}
              onClick={(event) => {
                event.stopPropagation();
                onCloseTab(tab.id);
              }}
            >
              <X size={11} aria-hidden="true" />
              {numbers.badge(tab.id)}
            </button>
          </div>
        ))}
      </div>
      <GroupSelected controls={tabSections} surface="tabs" />
      <button
        type="button"
        className="session-tabs-add"
        aria-label="New tab"
        aria-keyshortcuts={ariaShortcuts?.newSession}
        title={shortcutTitle('New tab', hints?.newSession ?? '')}
        disabled={disabled}
        onClick={onNewTab}
        {...closedSearchTrigger(onSearchClosedTabs)}
      >
        <Plus size={14} aria-hidden="true" />
      </button>
      <div className="session-tabs-actions" ref={menuWrapRef}>
        <button
          type="button"
          className="session-tabs-menu-trigger"
          aria-label="Tab actions"
          aria-haspopup="menu"
          aria-expanded={menuOpen}
          title="Tab actions"
          disabled={disabled}
          onClick={() => setMenuOpen((open) => !open)}
        >
          <MoreHorizontal size={15} aria-hidden="true" />
          <ChevronDown size={10} aria-hidden="true" />
        </button>
        {menuOpen && (
          <div className="session-tabs-menu" role="menu" aria-label="Tab actions">
            <button
              type="button"
              role="menuitem"
              className="session-tabs-menu-item"
              onClick={() => run(onNewTab)}
            >
              <Plus size={13} aria-hidden="true" /> New tab
            </button>
            <button
              type="button"
              role="menuitem"
              className="session-tabs-menu-item"
              disabled={!canReopen}
              onClick={() => run(onReopenTab)}
            >
              <RotateCcw size={13} aria-hidden="true" /> Reopen closed tab
            </button>
            {onSnoozedTabs && (
              <button type="button" role="menuitem" className="session-tabs-menu-item"
                onClick={() => run(() => onSnoozedTabs(menuWrapRef.current?.querySelector('button') ?? null))}>
                <Clock3 size={13} aria-hidden="true" /> Snoozed tabs…
              </button>
            )}
            {onSearchClosedTabs && (
              <button type="button" role="menuitem" className="session-tabs-menu-item"
                onClick={() => run(() => onSearchClosedTabs(menuWrapRef.current?.querySelector('button') ?? undefined))}>
                <Search size={13} aria-hidden="true" /> Search recently closed…
              </button>
            )}
            <button
              type="button"
              role="menuitem"
              className="session-tabs-menu-item"
              disabled={activeTab === null}
              onClick={() => run(onDuplicateTab)}
            >
              <Copy size={13} aria-hidden="true" /> Duplicate tab
            </button>
            {activeTab?.busy === true && onStopTabTurn !== undefined && (
              <button
                type="button"
                role="menuitem"
                className="session-tabs-menu-item"
                data-testid="side-tabs-stop-turn"
                onClick={() => run(() => onStopTabTurn(activeTab.sessionId))}
              >
                <Square size={13} aria-hidden="true" />{' '}
                {activeTab.stopping === true ? 'Stopping…' : 'Stop turn'}
              </button>
            )}
            <div className="session-tabs-menu-sep" role="separator" />
            <button
              type="button"
              role="menuitem"
              className="session-tabs-menu-item"
              disabled={activeTab === null}
              onClick={() => (activeTab ? run(() => onCloseTab(activeTab.id)) : undefined)}
            >
              <X size={13} aria-hidden="true" /> Close tab
            </button>
            <button
              type="button"
              role="menuitem"
              className="session-tabs-menu-item"
              disabled={tabs.length <= 1}
              onClick={() => run(onCloseOthers)}
            >
              Close others
            </button>
            <button
              type="button"
              role="menuitem"
              className="session-tabs-menu-item"
              disabled={tabs.length === 0}
              onClick={() => run(onCloseAll)}
            >
              Close all tabs
            </button>
            <div className="tabs-menu-note">{STRIP_NOTE} {onPrepareTabMove && TAB_MOVE_HINT}</div>
          </div>
        )}
      </div>
      {preview.card}
    </div>
  );
}
