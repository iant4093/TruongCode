// T22 Side tabs with the sidebar hidden (⇧⌘B): a slim icon rail keeps the
// brand/top-left navigation visible and lets the workbench reclaim the width.
import { Home, Menu, Plus, Search, Settings as SettingsIcon } from 'lucide-react';
import { BRAND_NAME, brandHomeLabel } from '../lib/brand';
import { isTauri } from '../lib/tauri';
import type { AppView } from '../lib/view';
import type { ShellPhase } from './Sidebar';

const nativeMacTitlebar = typeof navigator !== 'undefined' && /Mac/.test(navigator.platform);

export function SidebarRail({
  view,
  phase,
  locked,
  onOpenHome,
  onOpenSearch,
  onNewSession,
  onOpenSettings,
  onShowSidebar,
}: {
  view: AppView;
  phase: ShellPhase;
  locked: boolean;
  onOpenHome: () => void;
  onOpenSearch: () => void;
  onNewSession: () => void;
  onOpenSettings: () => void;
  onShowSidebar: () => void;
}) {
  const ready = phase === 'ready';
  const disabled = !ready || locked;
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
      <nav className="sidebar-rail-nav" aria-label="Primary navigation">
        <button
          type="button"
          className={`sidebar-rail-button${view === 'home' ? ' is-active' : ''}`}
          aria-label="Home"
          aria-current={view === 'home' ? 'page' : undefined}
          title="Home (⌘B)"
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
          title="Search sessions (⇧⌘F)"
          disabled={disabled}
          onClick={onOpenSearch}
        >
          <Search size={16} strokeWidth={1.7} aria-hidden="true" />
        </button>
        <button
          type="button"
          className="sidebar-rail-button"
          aria-label="New session"
          title="New tab (⌘T)"
          disabled={disabled}
          onClick={onNewSession}
        >
          <Plus size={17} strokeWidth={1.8} aria-hidden="true" />
        </button>
        <button
          type="button"
          className={`sidebar-rail-button${view === 'settings' ? ' is-active' : ''}`}
          aria-label="Settings"
          aria-current={view === 'settings' ? 'page' : undefined}
          title="Settings (⌘,)"
          disabled={disabled}
          onClick={onOpenSettings}
        >
          <SettingsIcon size={16} strokeWidth={1.7} aria-hidden="true" />
        </button>
      </nav>
      <div className="sidebar-rail-spacer" />
      <button
        type="button"
        className="sidebar-rail-button"
        aria-label="Show sidebar"
        title="Show sidebar (⇧⌘B)"
        disabled={disabled}
        onClick={onShowSidebar}
      >
        <Menu size={16} strokeWidth={1.7} aria-hidden="true" />
      </button>
    </aside>
  );
}
