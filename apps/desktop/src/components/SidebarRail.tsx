// T22 Side tabs with the sidebar hidden (⇧⌘B): a slim icon rail keeps the
// brand/top-left navigation visible and lets the workbench reclaim the width.
import { ApplicationMenuButton } from './ApplicationMenu';
import { Home, PanelLeft, PanelLeftOpen, Plus, Search, Settings as SettingsIcon } from 'lucide-react';
import { BRAND_NAME, brandHomeLabel } from '../lib/brand';
import { closedSearchTrigger, type ShowClosedSearch } from '../lib/closedTabs';
import type { SidebarActivity } from '../lib/tabActivity';
import type { useSidebarPeek } from '../lib/sidebarPeek';
import { isTauri } from '../lib/tauri';
import type { AppView, ShortcutAria, ShortcutHints } from '../lib/view';
import type { ShellPhase } from './Sidebar';

const nativeMacTitlebar = typeof navigator !== 'undefined' && /Mac/.test(navigator.platform);

export function SidebarRail({
  hints,
  ariaShortcuts,
  view,
  phase,
  locked,
  onOpenHome,
  onOpenSearch,
  onNewSession,
  onSearchClosedTabs,
  onOpenSettings,
  onShowSidebar,
  peek,
  activity,
}: {
  activity?: SidebarActivity;
  peek?: ReturnType<typeof useSidebarPeek>;
  /** T50: effective shortcut hints (follows user rebinds). */
  hints?: ShortcutHints;
  /** T50: effective `aria-keyshortcuts` per editable action (unbound omitted). */
  ariaShortcuts?: ShortcutAria;
  view: AppView;
  phase: ShellPhase;
  locked: boolean;
  onOpenHome: () => void;
  onOpenSearch: () => void;
  onNewSession: () => void;
  onSearchClosedTabs?: ShowClosedSearch;
  onOpenSettings: () => void;
  onShowSidebar: () => void;
}) {
  const ready = phase === 'ready';
  const disabled = !ready || locked;
  const mark = ready && !peek?.visible ? activity : undefined;
  const detail = mark === 'failed' ? 'Unread chat with a failed turn' : mark === 'unread' ? 'Unread chat' : undefined;
  const show = hints?.toggleSidebar ? `Show sidebar (${hints.toggleSidebar})` : 'Show sidebar';
  return (
    <aside className="sidebar-rail" aria-label="Navigation rail">
      {isTauri() && nativeMacTitlebar && (
        <div className="sidebar-titlebar sidebar-rail-titlebar" data-tauri-drag-region />
      )}
      <button
        type="button"
        className="sidebar-rail-brand"
        aria-label={brandHomeLabel()}
        title={`${BRAND_NAME} — Home`}
        disabled={disabled}
        onClick={onOpenHome}
      >
        <img src="/app-icon.png" width={24} height={24} alt="" draggable={false} />
      </button>
      <ApplicationMenuButton />
      <nav className="sidebar-rail-nav" aria-label="Primary navigation">
        <button
          type="button"
          className={`sidebar-rail-button${view === 'home' ? ' is-active' : ''}`}
          aria-label="Home"
          aria-current={view === 'home' ? 'page' : undefined}
          aria-keyshortcuts={ariaShortcuts?.toggleHome}
          title={hints && hints.home ? `Home (${hints.home})` : 'Home'}
          disabled={disabled}
          onClick={onOpenHome}
        >
          <Home size={16} strokeWidth={1.7} aria-hidden="true" />
        </button>
        <button
          type="button"
          className={`sidebar-rail-button${view === 'search' ? ' is-active' : ''}`}
          aria-label="Search sessions"
          aria-current={view === 'search' ? 'page' : undefined}
          aria-keyshortcuts={ariaShortcuts?.searchSessions}
          title={hints && hints.search ? `Search sessions (${hints.search})` : 'Search sessions'}
          disabled={disabled}
          onClick={onOpenSearch}
        >
          <Search size={16} strokeWidth={1.7} aria-hidden="true" />
        </button>
        <button
          type="button"
          className="sidebar-rail-button"
          aria-label="New session"
          aria-keyshortcuts={ariaShortcuts?.newSession}
          title={hints && hints.newSession ? `New tab (${hints.newSession})` : 'New tab'}
          disabled={disabled}
          onClick={onNewSession}
          {...closedSearchTrigger(onSearchClosedTabs)}
        >
          <Plus size={17} strokeWidth={1.8} aria-hidden="true" />
        </button>
        <button
          type="button"
          className={`sidebar-rail-button${view === 'settings' ? ' is-active' : ''}`}
          aria-label="Settings"
          aria-current={view === 'settings' ? 'page' : undefined}
          aria-keyshortcuts={ariaShortcuts?.openSettings}
          title={hints && hints.settings ? `Settings (${hints.settings})` : 'Settings'}
          disabled={disabled}
          onClick={onOpenSettings}
        >
          <SettingsIcon size={16} strokeWidth={1.7} aria-hidden="true" />
        </button>
      </nav>
      <div className="sidebar-rail-spacer" />
      {peek && ready && (
        <button
          type="button"
          className={peek.visible ? 'sidebar-rail-button is-active' : 'sidebar-rail-button'}
          aria-label="Preview sidebar"
          aria-expanded={peek.visible}
          aria-controls={peek.visible ? 'app-sidebar' : undefined}
          title={peek.visible ? 'Close sidebar preview' : 'Preview sidebar'}
          disabled={disabled || !peek.enabled}
          data-sidebar-preview-trigger
          onClick={peek.toggle}
        >
          <PanelLeftOpen size={16} strokeWidth={1.7} aria-hidden="true" />
        </button>
      )}
      <button
        type="button"
        className="sidebar-rail-button sidebar-rail-toggle"
        aria-label="Show sidebar"
        aria-description={detail}
        aria-keyshortcuts={ariaShortcuts?.toggleSidebar}
        title={detail ? `${show} · ${detail}` : show}
        disabled={disabled}
        onClick={onShowSidebar}
      >
        <PanelLeft size={16} strokeWidth={1.7} aria-hidden="true" />
        {mark && <span className="sidebar-rail-mark" data-sidebar-activity={mark} aria-hidden="true" />}
      </button>
    </aside>
  );
}
