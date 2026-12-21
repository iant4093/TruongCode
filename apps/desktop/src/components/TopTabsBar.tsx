// T22 OpenCode-style Top tabs layout: a compact top bar (no sidebar) with the
// TruongCode brand/Home on the left, the horizontal tab strip (titles, active
// highlight, busy dot on the active/background running tab, unread dot, pin
// mark, close X, middle-click close), a New tab + button, a tab-actions menu
// (new / reopen / duplicate / close / close others / close all) and
// Search/Settings shortcuts. Rendered only in the Top tabs interface layout;
// Side tabs keeps the sidebar (no Open-tabs section, T73) and shows the slim
// SessionTabsStrip inside the workbench instead. Both strips share the same
// auto-managed tab model (LRU eviction, protected pinned/running/active tabs).
import { useEffect, useRef, useState } from 'react';
import { closedSearchTrigger, type ShowClosedSearch } from '../lib/closedTabs';
import {
  ChevronDown,
  Clock3,
  Copy,
  Home,
  MoreHorizontal,
  Pin,
  Plus,
  RotateCcw,
  Search,
  Settings as SettingsIcon,
  Square,
  X,
} from 'lucide-react';
import {
  shortcutTitle,
  type AppView,
  type ShortcutAria,
  type ShortcutHints,
} from '../lib/view';
import { BRAND_NAME, brandHomeLabel } from '../lib/brand';
import { MAX_OPEN_TABS } from '../lib/tabs';
import type { PrepareTabMove } from '../lib/tabDrag';
import { useTabHints } from './TabHints';
import { useTabRename, type PrepareTabRename } from '../lib/sessionTabs';
import { TAB_MOVE_HINT, useTabDrag } from './TabDrag';
import { GroupSelected, sectionTabs, type TabSectionControls } from './TabSections';
import { useSessionTabPreview, type SessionPreviewTab } from './SessionTabPreview';
import type { ContextMenuPoint } from '../lib/contextMenu';
import { pointFromElement } from '../lib/fieldEdit';

export function TopTabsBar({
  hints,
  ariaShortcuts,
  tabs,
  tabSections,
  numberedTabs,
  view,
  nativeTitlebar,
  canReopen,
  disabled,
  onHome,
  onSearch,
  onSettings,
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
  /** T50: effective shortcut hints (follows user rebinds). */
  hints?: ShortcutHints;
  /** T50: effective `aria-keyshortcuts` per editable action (unbound omitted). */
  ariaShortcuts?: ShortcutAria;
  tabs: readonly SessionPreviewTab[];
  tabSections?: TabSectionControls;
  numberedTabs?: readonly { id: string }[];
  view: AppView;
  nativeTitlebar: boolean;
  canReopen: boolean;
  disabled: boolean;
  onHome: () => void;
  onSearch: () => void;
  onSettings: () => void;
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
  const activeTab = tabs.find((tab) => tab.active) ?? null;
  const drag = useTabDrag(onPrepareTabMove, disabled || menuOpen || !!tabSections?.blocked);
  const preview = useSessionTabPreview(tabs, disabled || menuOpen || drag.active);
  const numbers = useTabHints(numberedTabs, tabSections?.isMac, disabled || menuOpen || drag.active);
  const rename = useTabRename(onPrepareTabRename, disabled || menuOpen || drag.active || !!tabSections?.selection);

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

  function run(action: () => void) {
    setMenuOpen(false);
    action();
  }

  return (
    <header className="top-tabs-bar" aria-label="Tabs and navigation">
      {nativeTitlebar && <div className="top-tabs-titlebar" data-tauri-drag-region />}
      <div className="top-tabs-row">
        <button
          type="button"
          className="top-tabs-brand"
          aria-label={brandHomeLabel()}
          title={`${BRAND_NAME} — Home`}
          disabled={disabled}
          onClick={onHome}
        >
          <img src="/app-icon.png" width={18} height={18} alt="" draggable={false} />
          <span>{BRAND_NAME}</span>
        </button>
        <div className="top-tabs-nav" role="group" aria-label="Views">
          <button
            type="button"
            className={`top-tabs-icon-button${view === 'home' ? ' is-active' : ''}`}
            aria-label="Home"
            aria-current={view === 'home' ? 'page' : undefined}
            aria-keyshortcuts={ariaShortcuts?.toggleHome}
            title={shortcutTitle('Home', hints?.home ?? '')}
            disabled={disabled}
            onClick={onHome}
          >
            <Home size={15} strokeWidth={1.7} aria-hidden="true" />
          </button>
          <button
            type="button"
            className={`top-tabs-icon-button${view === 'search' ? ' is-active' : ''}`}
            aria-label="Search sessions"
            aria-current={view === 'search' ? 'page' : undefined}
            aria-keyshortcuts={ariaShortcuts?.searchSessions}
            title={shortcutTitle('Search sessions', hints?.search ?? '')}
            disabled={disabled}
            onClick={onSearch}
          >
            <Search size={15} strokeWidth={1.7} aria-hidden="true" />
          </button>
        </div>

        <div className="top-tabs-strip-wrap">
          <div className="top-tabs-scroll" role="tablist" aria-label="Open tabs"
            aria-description={onPrepareTabMove && TAB_MOVE_HINT} {...drag.stripProps}>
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
                className={`top-tab${tab.active ? ' is-active' : ''}${tab.busy ? ' is-busy' : ''}${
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
                    className={`top-tab-busy${tab.stopping ? ' is-stopping' : ''}`}
                    aria-label={tab.stopping ? 'Stopping…' : 'Turn running'}
                    title={tab.stopping ? 'Stopping…' : 'Turn running'}
                    data-testid={`tab-busy-${tab.sessionId}`}
                  />
                )}
                {tab.unread && !tab.busy && (
                  <span
                    className="tab-unread-dot top-tab-unread"
                    data-testid={`tab-unread-${tab.sessionId}`}
                    aria-label="Unread"
                    title="Unread"
                  />
                )}
                {tab.pinned && <Pin size={10} className="top-tab-pin" aria-hidden="true" />}
                {pick.mark}
                <span className="top-tab-title">{tab.title}</span>
                <button
                  type="button"
                  className="top-tab-close"
                  aria-label={`Close ${tab.title}`}
                  aria-keyshortcuts={tab.active ? ariaShortcuts?.closeSessionTab : undefined}
                  title={shortcutTitle('Close session tab', tab.active ? hints?.closeSessionTab ?? '' : '')}
                  onClick={(event) => {
                    event.stopPropagation();
                    onCloseTab(tab.id);
                  }}
                >
                  <X size={12} aria-hidden="true" />
                  {numbers.badge(tab.id)}
                </button>
              </div>
            ))}
          </div>
          <GroupSelected controls={tabSections} surface="tabs" />
          <button
            type="button"
            className="top-tabs-add"
            aria-label="New tab"
            aria-keyshortcuts={ariaShortcuts?.newSession}
            title={shortcutTitle('New tab', hints?.newSession ?? '')}
            disabled={disabled}
            onClick={onNewTab}
            {...closedSearchTrigger(onSearchClosedTabs)}
          >
            <Plus size={15} aria-hidden="true" />
          </button>
        </div>

        <div className="top-tabs-actions" ref={menuWrapRef}>
          <button
            type="button"
            className="top-tabs-icon-button top-tabs-menu-trigger"
            aria-label="Tab actions"
            aria-haspopup="menu"
            aria-expanded={menuOpen}
            title="Tab actions"
            disabled={disabled}
            onClick={() => setMenuOpen((open) => !open)}
          >
            <MoreHorizontal size={16} aria-hidden="true" />
            <ChevronDown size={11} aria-hidden="true" />
          </button>
          {menuOpen && (
            <div className="top-tabs-menu" role="menu" aria-label="Tab actions">
              <button type="button" role="menuitem" className="top-tabs-menu-item" onClick={() => run(onNewTab)}>
                <Plus size={13} aria-hidden="true" /> New tab
              </button>
              <button
                type="button"
                role="menuitem"
                className="top-tabs-menu-item"
                disabled={!canReopen}
                onClick={() => run(onReopenTab)}
              >
                <RotateCcw size={13} aria-hidden="true" /> Reopen closed tab
              </button>
              {onSnoozedTabs && (
                <button type="button" role="menuitem" className="top-tabs-menu-item"
                  onClick={() => run(() => onSnoozedTabs(menuWrapRef.current?.querySelector('button') ?? null))}>
                  <Clock3 size={13} aria-hidden="true" /> Snoozed tabs…
                </button>
              )}
              {onSearchClosedTabs && (
                <button type="button" role="menuitem" className="top-tabs-menu-item"
                  onClick={() => run(() => onSearchClosedTabs(menuWrapRef.current?.querySelector('button') ?? undefined))}>
                  <Search size={13} aria-hidden="true" /> Search recently closed…
                </button>
              )}
              <button
                type="button"
                role="menuitem"
                className="top-tabs-menu-item"
                disabled={activeTab === null}
                onClick={() => run(onDuplicateTab)}
              >
                <Copy size={13} aria-hidden="true" /> Duplicate tab
              </button>
              {activeTab?.busy === true && onStopTabTurn !== undefined && (
                <button
                  type="button"
                  role="menuitem"
                  className="top-tabs-menu-item"
                  data-testid="top-tabs-stop-turn"
                  onClick={() => run(() => onStopTabTurn(activeTab.sessionId))}
                >
                  <Square size={13} aria-hidden="true" />{' '}
                  {activeTab.stopping === true ? 'Stopping…' : 'Stop turn'}
                </button>
              )}
              <div className="top-tabs-menu-sep" role="separator" />
              <button
                type="button"
                role="menuitem"
                className="top-tabs-menu-item"
                disabled={activeTab === null}
                onClick={() => (activeTab ? run(() => onCloseTab(activeTab.id)) : undefined)}
              >
                <X size={13} aria-hidden="true" /> Close tab
              </button>
              <button
                type="button"
                role="menuitem"
                className="top-tabs-menu-item"
                disabled={tabs.length <= 1}
                onClick={() => run(onCloseOthers)}
              >
                Close others
              </button>
              <button
                type="button"
                role="menuitem"
                className="top-tabs-menu-item"
                disabled={tabs.length === 0}
                onClick={() => run(onCloseAll)}
              >
                Close all tabs
              </button>
              <div className="tabs-menu-note">
                Auto-managed: up to {MAX_OPEN_TABS} tabs, least-recently-used tabs close first.
                Pinned, running and active tabs stay open. {onPrepareTabMove && TAB_MOVE_HINT}
              </div>
            </div>
          )}
        </div>

        <button
          type="button"
          className={`top-tabs-icon-button${view === 'settings' ? ' is-active' : ''}`}
          aria-label="Settings"
          aria-current={view === 'settings' ? 'page' : undefined}
          aria-keyshortcuts={ariaShortcuts?.openSettings}
          title={shortcutTitle('Settings', hints?.settings ?? '')}
          disabled={disabled}
          onClick={onSettings}
        >
          <SettingsIcon size={15} strokeWidth={1.7} aria-hidden="true" />
        </button>
      </div>
      {preview.card}
    </header>
  );
}
